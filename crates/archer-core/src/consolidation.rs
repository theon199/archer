//! Durable intake for deferred learning. Work is addressed by source message,
//! never a copied transcript. One desktop worker drains the queue serially.
use crate::{
    learning,
    store::{Result, Store},
};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::hash::{DefaultHasher, Hash, Hasher};

const IDLE: i64 = 15 * 60 * 1000;
const LIMIT: i64 = 10;

#[derive(Serialize, Debug)]
pub struct LearningStatus {
    pub queued: i64,
    pub conversations: i64,
    pub retrying: i64,
}

pub struct Batch {
    pub turns: Vec<(i64, String)>,
    pub scope: Option<String>,
    pub review: bool,
    pub conversation_id: i64,
    pub urgent: bool,
}

// Bind queued messages to their original model host. Never persist URLs
// containing API credentials, or silently submit a backlog to a new provider.
fn endpoint_key(url: &str) -> String {
    let mut h = DefaultHasher::new();
    url.trim_end_matches('/').hash(&mut h);
    format!("{:016x}", h.finish())
}

fn urgent(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    [
        "remember ",
        "please remember ",
        "remember:",
        "correction",
        "actually,",
        "actually ",
        "from now on ",
        "i now ",
        "we now ",
        "i switched ",
        "we switched ",
        "i changed ",
        "my new ",
    ]
    .iter()
    .any(|p| text.starts_with(p))
        || (text.len() <= 120
            && !text.contains(['?', '\n'])
            && ["i like ", "i love ", "i prefer "]
                .iter()
                .any(|p| text.starts_with(p)))
        || text.contains(" instead of ")
        || text.contains(" no longer ")
}

fn boundary(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "new topic",
        "switching gears",
        "on another note",
        "unrelated question",
        "different topic",
        "moving on",
        "let's switch",
    ]
    .iter()
    .any(|p| t.trim_start().starts_with(p))
}

fn follow_up(text: &str) -> bool {
    let t = text.to_lowercase();
    text.split_whitespace().count() <= 12
        && ([
            "continue",
            "go on",
            "what next",
            "what about",
            "why?",
            "tell me more",
            "keep going",
            "how so",
            "how much",
        ]
        .iter()
        .any(|prefix| t.starts_with(prefix))
            || t.split(|c: char| !c.is_alphanumeric()).any(|w| {
                matches!(
                    w,
                    "that" | "it" | "those" | "them" | "this" | "there" | "its"
                )
            }))
}

impl Store {
    /// Use recent owner context only as a local search cue. It is never promoted
    /// into the system prompt or treated as a durable fact.
    pub fn working_query(
        &self,
        chat: i64,
        scope: Option<&str>,
        query: &str,
        at: i64,
    ) -> Result<String> {
        if !follow_up(query) || urgent(query) || boundary(query) {
            return Ok(query.to_owned());
        }
        let prior=self.db.query_row("SELECT substr(m.content,1,250),f.touched FROM memory_focus f JOIN messages m ON m.id=f.message_id
            WHERE f.conversation_id=?1 AND f.scope IS ?2 AND f.touched>?3 AND m.role='user'",
            params![chat,scope,at-2*86_400_000],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?))).optional()?;
        if let Some((topic, when)) = prior {
            let len = if at - when > 86_400_000 { 6 } else { 16 };
            let words = topic
                .split("\n\n<attachment ref=")
                .next()
                .unwrap_or("")
                .split_whitespace()
                .take(len)
                .collect::<Vec<_>>()
                .join(" ");
            return Ok(format!("{query} {words}"));
        }
        Ok(query.to_owned())
    }

    pub fn learning_status(&self) -> Result<LearningStatus> {
        self.db.query_row("SELECT count(*),count(DISTINCT conversation_id),count(*) FILTER (WHERE attempts>0) FROM learning_queue",[],|r|Ok(LearningStatus{queued:r.get(0)?,conversations:r.get(1)?,retrying:r.get(2)?}))
    }
    pub fn flush_learning(&self) -> Result<()> {
        self.db
            .execute("UPDATE learning_queue SET due_at=0,retry_at=0", [])?;
        Ok(())
    }
    pub fn queue_turn(&self, id: i64, scope: Option<&str>, url: &str, at: i64) -> Result<bool> {
        let Some((chat,raw))=self.db.query_row(
            "SELECT c.id,m.content FROM messages m JOIN conversations c ON c.id=m.conversation_id
             WHERE m.id=?1 AND m.role='user' AND c.kind='chat'
             AND NOT EXISTS(SELECT 1 FROM memory_paused WHERE conversation_id=c.id)
             AND NOT EXISTS(SELECT 1 FROM memory_excluded_messages WHERE message_id=m.id)",
            [id],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional()? else{return Ok(false)};
        let text = raw
            .split("\n\n<attachment ref=")
            .next()
            .unwrap_or("")
            .trim();
        let endpoint = endpoint_key(url);
        let review = self.approval_only()?;
        let tx = self.db.unchecked_transaction()?;
        // Once ready, a batch cannot be postponed by additional turns.
        tx.execute("UPDATE learning_queue SET due_at=?1 WHERE conversation_id=?2 AND scope IS ?3 AND endpoint=?4 AND urgent=0 AND due_at>?5",
            params![if boundary(text){at}else{at+IDLE},chat,scope,endpoint,at])?;
        if !learning::candidate(text) {
            tx.commit()?;
            return Ok(false);
        }
        if boundary(text) || !follow_up(text) || text.split_whitespace().count() > 8 {
            tx.execute(
                "INSERT OR REPLACE INTO memory_focus VALUES(?1,?2,?3,?4)",
                params![chat, id, scope, at],
            )?;
        }
        let priority = urgent(text);
        let inserted=tx.execute("INSERT OR IGNORE INTO learning_queue(message_id,conversation_id,scope,endpoint,urgent,review,queued_at,due_at)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![id,chat,scope,endpoint,priority,review,at,if priority{at}else{at+IDLE}])?;
        if !priority {
            let n:i64=tx.query_row("SELECT count(*) FROM learning_queue WHERE conversation_id=?1 AND scope IS ?2 AND endpoint=?3 AND urgent=0 AND due_at>?4",
                 params![chat,scope,endpoint,at],|r|r.get(0))?;
            if n >= LIMIT {
                tx.execute("UPDATE learning_queue SET due_at=?4 WHERE conversation_id=?1 AND scope IS ?2 AND endpoint=?3 AND urgent=0 AND due_at>?4",params![chat,scope,endpoint,at])?;
            }
        }
        tx.commit()?;
        Ok(inserted > 0)
    }

    pub fn ready_learning(&self, at: i64) -> Result<bool> {
        self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM learning_queue WHERE due_at<=?1 AND retry_at<=?1)",
            [at],
            |r| r.get(0),
        )
    }

    pub fn next_batch(&self, at: i64, url: &str) -> Result<Option<Batch>> {
        let endpoint = endpoint_key(url);
        let head = self
            .db
            .query_row(
                "SELECT conversation_id,scope,urgent,due_at FROM learning_queue
              WHERE due_at<=?1 AND retry_at<=?1 AND endpoint=?2
              ORDER BY urgent DESC, message_id LIMIT 1",
                params![at, endpoint],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, bool>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((conversation_id, scope, urgent, due)) = head else {
            return Ok(None);
        };
        let mut q=self.db.prepare("SELECT q.message_id,m.content,q.review FROM learning_queue q JOIN messages m ON m.id=q.message_id
            WHERE q.conversation_id=?1 AND q.scope IS ?2 AND q.endpoint=?3 AND q.urgent=?4 AND q.due_at=?5 AND q.retry_at<=?6
            ORDER BY q.message_id LIMIT ?7")?;
        let mut rows = q.query(params![
            conversation_id,
            scope,
            endpoint,
            urgent,
            due,
            at,
            if urgent { 1 } else { LIMIT }
        ])?;
        let mut turns = vec![];
        let mut review = self.approval_only()?;
        let mut bytes = 0;
        while let Some(row) = rows.next()? {
            let raw: String = row.get(1)?;
            let text = raw
                .split("\n\n<attachment ref=")
                .next()
                .unwrap_or("")
                .trim();
            if !turns.is_empty() && bytes + text.len() > 12000 {
                break;
            }
            bytes += text.len();
            turns.push((row.get(0)?, text.to_owned()));
            review |= row.get::<_, bool>(2)?;
        }
        Ok(Some(Batch {
            turns,
            scope,
            review,
            conversation_id,
            urgent,
        }))
    }
    pub fn finish_batch(&self, batch: &Batch, success: bool, at: i64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        for (id, _) in &batch.turns {
            if success {
                tx.execute(
                    "DELETE FROM learning_queue WHERE message_id=?1 AND conversation_id=?2",
                    params![id, batch.conversation_id],
                )?;
            } else {
                tx.execute("UPDATE learning_queue SET retry_at=?1+min(3600000,30000*(1 << min(attempts,7))),attempts=attempts+1
                      WHERE message_id=?2 AND conversation_id=?3",params![at,id,batch.conversation_id])?;
            }
        }
        tx.commit()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Message;
    const URL: &str = "http://spark/v1";
    fn submit(s: &Store, chat: i64, text: &str, at: i64) {
        let m = s.add_message(chat, &Message::user(text), "").unwrap();
        assert!(s.queue_turn(m.id, None, URL, at).unwrap());
    }
    #[test]
    fn working_context_follows_only_the_current_topic_and_scope() {
        let s = Store::open_in_memory().unwrap();
        let c = s.create_conversation("test").unwrap().id;
        submit(&s, c, "We use the Orion scheduler.", 1);
        let ask = |scope, at| {
            s.working_query(c, scope, "How much does it cost?", at)
                .unwrap()
        };
        assert!(ask(None, 10).contains("Orion"));
        assert!(!ask(Some("/elsewhere"), 10).contains("Orion"));
        assert!(!ask(None, 3 * 86_400_000).contains("Orion"));
        submit(&s, c, "New topic: camera choices.", 100);
        assert!(ask(None, 110).contains("camera"));
        assert_eq!(s.next_batch(110, URL).unwrap().unwrap().turns.len(), 1);
        s.pause_memory(c, true).unwrap();
        assert!(!ask(None, 110).contains("camera"));
    }
    #[test]
    fn short_preferences_do_not_wait_for_idle() {
        let s = Store::open_in_memory().unwrap();
        let c = s.create_conversation("test").unwrap().id;
        submit(&s, c, "The project is underway.", 1);
        for text in ["i like owls", "I LOVE tea", "I prefer plain text."] {
            submit(&s, c, text, 2);
            let batch = s.next_batch(2, URL).unwrap().unwrap();
            assert!(batch.urgent);
            assert_eq!(batch.turns[0].1, text);
            s.finish_batch(&batch, true, 2).unwrap();
        }
        assert!(s.next_batch(3, URL).unwrap().is_none());
    }

    #[test]
    fn bounded_batches_priority_and_idle() {
        let s = Store::open_in_memory().unwrap();
        let c = s.create_conversation("test").unwrap().id;
        for i in 1..10 {
            submit(&s, c, &format!("The tea blend number is {i}."), i);
        }
        assert!(s.next_batch(10, URL).unwrap().is_none());
        submit(&s, c, "Remember that I prefer quiet rooms.", 11);
        let priority = s.next_batch(12, URL).unwrap().unwrap();
        assert!(priority.urgent && priority.turns.len() == 1);
        s.finish_batch(&priority, true, 12).unwrap();
        submit(&s, c, "The local inference server is ready.", 13);
        let b = s.next_batch(13, URL).unwrap().unwrap();
        assert_eq!(b.turns.len(), 10);
        s.finish_batch(&b, true, 13).unwrap();
        submit(
            &s,
            c,
            "The tea is green.\n\n<attachment ref=\"x\">private</attachment>",
            14,
        );
        assert!(s.next_batch(13 + IDLE, URL).unwrap().is_none());
        let b = s.next_batch(14 + IDLE, URL).unwrap().unwrap();
        assert_eq!(b.turns[0].1, "The tea is green.");
    }
    #[test]
    fn persistence_review_backoff_and_privacy() {
        let path = std::env::temp_dir().join(format!(
            "archer-queue-{}-{}.db",
            std::process::id(),
            crate::store::now()
        ));
        let s = Store::open(&path).unwrap();
        let c = s.create_conversation("test").unwrap().id;
        submit(&s, c, "I prefer plain text.", 1);
        s.set_approval_only(true).unwrap();
        s.set_approval_only(false).unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        assert!(
            s.next_batch(IDLE + 1, "https://different")
                .unwrap()
                .is_none()
        );
        let b = s.next_batch(IDLE + 1, URL).unwrap().unwrap();
        assert!(b.review);
        s.finish_batch(&b, false, IDLE + 1).unwrap();
        assert!(!s.ready_learning(IDLE + 2).unwrap());
        assert_eq!(s.learning_status().unwrap().retrying, 1);
        s.flush_learning().unwrap();
        assert!(s.ready_learning(IDLE + 2).unwrap());
        s.pause_memory(c, true).unwrap();
        assert_eq!(s.learning_status().unwrap().queued, 0);
        s.pause_memory(c, false).unwrap();
        submit(&s, c, "I prefer local inference.", 2);
        s.delete_conversation(c).unwrap();
        assert_eq!(s.learning_status().unwrap().queued, 0);
        drop(s);
        std::fs::remove_file(path).unwrap();
    }
}
