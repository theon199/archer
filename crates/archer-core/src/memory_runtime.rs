//! Conversation isolation, provenance, and a rebuildable embedding cache.
use crate::recall::RecallHit;
use crate::store::{Result, Store};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::sync::{Arc, Mutex};

const MODEL: &str = "bge-small-en-v1.5";

#[derive(Serialize)]
pub struct Usage {
    pub message_id: i64,
    pub memory_id: i64,
    pub content: String,
    pub reason: String,
}

pub fn historical_question(query: &str) -> bool {
    let lower = query.to_lowercase();
    [
        "used to",
        "previously",
        "before i",
        "previous ",
        "my old ",
        "in the past",
        "formerly",
        "back then",
        "history of",
        "what was",
        "what did i use",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

impl Store {
    pub fn memory_badge(&self) -> Result<i64> {
        self.db.query_row("SELECT (SELECT count(*) FROM memories WHERE status='pending') + (SELECT count(*) FROM dreams WHERE status='new')",[],|r|r.get(0))
    }
    pub fn approval_only(&self) -> Result<bool> {
        self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM kv WHERE key='memory_approval' AND value='1')",
            [],
            |r| r.get(0),
        )
    }
    pub fn set_approval_only(&self, value: bool) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO kv(key,value) VALUES ('memory_approval',?1)",
            [if value { "1" } else { "0" }],
        )?;
        Ok(())
    }
    pub fn memory_paused(&self, id: i64) -> Result<bool> {
        self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM memory_paused WHERE conversation_id=?1)",
            [id],
            |r| r.get(0),
        )
    }
    pub fn pause_memory(&self, id: i64, paused: bool) -> Result<()> {
        self.db.execute(
            if paused {
                "INSERT OR IGNORE INTO memory_paused VALUES(?1)"
            } else {
                "DELETE FROM memory_paused WHERE conversation_id=?1"
            },
            [id],
        )?;
        Ok(())
    }
    pub fn excluded(&self, id: i64) -> Result<bool> {
        self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM memory_excluded_messages WHERE message_id=?1)",
            [id],
            |r| r.get(0),
        )
    }
    pub fn exclude_message(&self, id: i64) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO memory_excluded_messages VALUES(?1)",
            [id],
        )?;
        Ok(())
    }
    pub fn remember_usage(&self, id: i64, hits: &[RecallHit]) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM memory_usage WHERE message_id=?1", [id])?;
        for hit in hits {
            tx.execute(
                "INSERT OR IGNORE INTO memory_usage VALUES(?1,?2,?3)",
                params![id, hit.memory.id, hit.reason],
            )?;
        }
        tx.commit()
    }
    /// Derive chat receipts from live evidence. Forgetting or replacing a
    /// record also removes its receipt. Never expose pending content here.
    pub fn learning_receipts(
        &self,
        conversation: i64,
    ) -> Result<std::collections::HashMap<i64, String>> {
        let mut q = self.db.prepare(
            "SELECT t.id, group_concat(DISTINCT CASE WHEN m.status='active'
                    THEN 'Saved to ' || m.category ELSE 'Needs review' END)
             FROM messages t JOIN memory_evidence e ON e.message_id=t.id
             JOIN memories m ON m.id=e.memory_id
             WHERE t.conversation_id=?1 AND m.superseded_by IS NULL
               AND m.status IN ('active','pending')
             GROUP BY t.id",
        )?;
        let mut receipts = q
            .query_map([conversation], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<std::collections::HashMap<i64, String>>>()?;
        let mut queued = self.db.prepare(
            "SELECT message_id, attempts FROM learning_queue WHERE conversation_id=?1 AND urgent=1",
        )?;
        for row in queued.query_map([conversation], |r| Ok((r.get(0)?, r.get::<_, i64>(1)?)))? {
            let (id, attempts) = row?;
            receipts.entry(id).or_insert_with(|| {
                if attempts > 0 {
                    "Memory will retry".into()
                } else {
                    "Queued for memory".into()
                }
            });
        }
        Ok(receipts)
    }

    pub fn usage(&self, conversation: i64) -> Result<Vec<Usage>> {
        let mut q=self.db.prepare("SELECT u.message_id,u.memory_id,m.content,u.reason FROM memory_usage u
        JOIN messages t ON t.id=u.message_id JOIN memories m ON u.memory_id=m.id WHERE t.conversation_id=?1 AND m.status='active' ORDER BY u.message_id")?;
        q.query_map([conversation], |r| {
            Ok(Usage {
                message_id: r.get(0)?,
                memory_id: r.get(1)?,
                content: r.get(2)?,
                reason: r.get(3)?,
            })
        })?
        .collect()
    }
    pub fn memory_source_text(&self, id: i64) -> Result<Option<String>> {
        self.db.query_row("SELECT substr(t.content,1,500) FROM messages t JOIN memories m ON m.source_message_id=t.id WHERE m.id=?1 AND t.role='user'",[id],|r|r.get::<_,String>(0)).optional().map(|s|s.map(|v|v.split("\n\n<attachment").next().unwrap_or("").to_owned()))
    }
    pub fn have_vectors(&self) -> Result<bool> {
        self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM memory_embeddings WHERE model=?1)",
            [MODEL],
            |r| r.get(0),
        )
    }
    pub fn dream_batch(&self) -> Result<Vec<String>> {
        let mut q=self.db.prepare("SELECT substr(content,1,500) FROM memories WHERE status='active' AND superseded_by IS NULL AND scope IS NULL ORDER BY confirmed_at DESC,id DESC LIMIT 60")?;
        q.query_map([], |r| r.get(0))?.collect()
    }
    fn unindexed(&self) -> Result<Vec<(i64, String)>> {
        let mut q=self.db.prepare("SELECT m.id,m.content FROM memories m LEFT JOIN memory_embeddings e ON m.id=e.memory_id
            WHERE m.status='active' AND (e.model IS NULL OR e.model!=?1) ORDER BY m.confirmed_at DESC LIMIT 16")?;
        q.query_map([MODEL], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }
    fn cache_vector(&self, id: i64, text: &str, vector: &[f32]) -> Result<usize> {
        if vector.len() != 384 || !vector.iter().all(|x| x.is_finite()) {
            return Ok(0);
        }
        let data: Vec<_> = vector.iter().flat_map(|x| x.to_le_bytes()).collect();
        self.db.execute(
            "INSERT OR REPLACE INTO memory_embeddings(memory_id,model,vector)
          SELECT id,?1,?2 FROM memories WHERE id=?3 AND content=?4 AND status='active'",
            params![MODEL, data, id, text],
        )
    }
}

/// Called on a blocking worker. Never hold the shared connection during inference.
pub fn index_batch(store: &Arc<Mutex<Store>>) -> Result<usize> {
    let pending = store.lock().unwrap().unindexed()?;
    let mut n = 0;
    for (id, text) in pending {
        let Some(vector) = crate::embedding::embed(&text, false) else {
            break;
        };
        n += store.lock().unwrap().cache_vector(id, &text, &vector)?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Message;
    use crate::store::MemoryStatus;
    #[test]
    fn receipts_require_real_evidence_and_follow_deletion() {
        let s = Store::open_in_memory().unwrap();
        let c = s.create_conversation("preferences").unwrap();
        let msg = s
            .add_message(c.id, &Message::user("i like owls"), "")
            .unwrap();
        s.queue_turn(msg.id, None, "http://spark", 10).unwrap();
        assert_eq!(
            s.learning_receipts(c.id).unwrap()[&msg.id],
            "Queued for memory"
        );
        let b = s.next_batch(10, "http://spark").unwrap().unwrap();
        s.finish_batch(&b, true, 10).unwrap();
        assert!(s.learning_receipts(c.id).unwrap().is_empty());
        let draft = crate::store::MemoryDraft {
            source_message_id: Some(msg.id),
            category: "Preferences".into(),
            content: "i like owls".into(),
            ..Default::default()
        };
        let m = s.save_fact(&draft, MemoryStatus::Pending).unwrap();
        assert_eq!(s.learning_receipts(c.id).unwrap()[&msg.id], "Needs review");
        s.edit_fact(m.id, &draft, MemoryStatus::Active).unwrap();
        assert_eq!(
            s.learning_receipts(c.id).unwrap()[&msg.id],
            "Saved to Preferences"
        );
        s.delete_memory(m.id).unwrap();
        assert!(s.learning_receipts(c.id).unwrap().is_empty());
    }

    #[test]
    fn private_turns_and_usage_follow_source_lifetime() {
        let s = Store::open_in_memory().unwrap();
        let c = s.create_conversation("tea").unwrap();
        let t = s.add_message(c.id, &Message::user("tea"), "").unwrap();
        s.pause_memory(c.id, true).unwrap();
        s.exclude_message(t.id).unwrap();
        s.pause_memory(c.id, false).unwrap();
        assert!(s.excluded(t.id).unwrap());
        let m = s
            .add_memory("Prefers green tea", MemoryStatus::Active)
            .unwrap();
        let hits = s.recall("green tea", None, None, false).unwrap();
        s.remember_usage(t.id, &hits).unwrap();
        assert_eq!(s.usage(c.id).unwrap().len(), 1);
        assert_eq!(s.cache_vector(m.id, "stale", &[0.; 384]).unwrap(), 0);
        s.cache_vector(m.id, &m.content, &[0.; 384]).unwrap();
        assert!(s.have_vectors().unwrap());
        s.delete_memory(m.id).unwrap();
        assert!(!s.have_vectors().unwrap());
        assert!(s.usage(c.id).unwrap().is_empty());
    }
}
