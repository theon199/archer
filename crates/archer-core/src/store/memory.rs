//! Structured long-term memory. All writes, including derived indexes and
//! supersession, commit as one unit. Sources are references, never chat copies.
use super::{Connection, Error, MemoryStatus, OptionalExtension, Result, Store, now, params, status_name};
use serde::{Deserialize, Serialize};

pub const MEMORY_CATEGORIES: [&str; 9] = [
    "About Me",
    "Preferences",
    "Projects",
    "Decisions",
    "People",
    "Goals",
    "Workflows",
    "Knowledge",
    "Experiences",
];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Memory {
    pub id: i64,
    pub content: String,
    pub status: MemoryStatus,
    pub created_at: i64,
    pub category: String,
    pub tags: Vec<String>,
    pub entities: Vec<String>,
    pub subject: String,
    pub predicate: String,
    pub value: String,
    pub scope: Option<String>,
    pub pinned: bool,
    pub confirmed_at: i64,
    pub evidence_count: i64,
    pub source_message_id: Option<i64>,
    pub superseded_by: Option<i64>,
    pub replaces: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryDraft {
    pub content: String,
    pub category: String,
    pub tags: Vec<String>,
    pub entities: Vec<String>,
    pub subject: String,
    pub predicate: String,
    pub value: String,
    pub scope: Option<String>,
    pub pinned: bool,
    pub source_message_id: Option<i64>,
    pub replaces: Option<i64>,
}

impl From<&Memory> for MemoryDraft {
    fn from(m: &Memory) -> Self {
        Self {
            content: m.content.clone(),
            category: m.category.clone(),
            tags: m.tags.clone(),
            entities: m.entities.clone(),
            subject: m.subject.clone(),
            predicate: m.predicate.clone(),
            value: m.value.clone(),
            scope: m.scope.clone(),
            pinned: m.pinned,
            source_message_id: m.source_message_id,
            replaces: m.replaces,
        }
    }
}

pub(crate) const MEMORY_COLUMNS: &str = "id,content,status,created_at,category,tags,entities,subject,predicate,value,scope,pinned,confirmed_at,evidence_count,source_message_id,superseded_by,replaces";

pub(crate) fn memory_row(row: &rusqlite::Row<'_>) -> Result<Memory> {
    let array = |i: usize| -> Result<Vec<String>> {
        serde_json::from_str(&row.get::<_, String>(i)?)
            .map_err(|e| Error::FromSqlConversionFailure(i, rusqlite::types::Type::Text, Box::new(e)))
    };
    Ok(Memory {
        id: row.get(0)?,
        content: row.get(1)?,
        status: if row.get::<_, String>(2)? == "active" {
            MemoryStatus::Active
        } else {
            MemoryStatus::Pending
        },
        created_at: row.get(3)?,
        category: row.get(4)?,
        tags: array(5)?,
        entities: array(6)?,
        subject: row.get(7)?,
        predicate: row.get(8)?,
        value: row.get(9)?,
        scope: row.get(10)?,
        pinned: row.get(11)?,
        confirmed_at: row.get(12)?,
        evidence_count: row.get(13)?,
        source_message_id: row.get(14)?,
        superseded_by: row.get(15)?,
        replaces: row.get(16)?,
    })
}

// VACUUM INTO includes the committed WAL. Never reuse an earlier backup file.
pub(super) fn backup(db: &Connection) -> Result<()> {
    let path: String = db.query_row("SELECT file FROM pragma_database_list WHERE name='main'", [], |r| r.get(0))?;
    if path.is_empty() {
        return Ok(());
    }
    let name = format!("{path}.before-memory-{}.bak", now());
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&name).map_err(|e| Error::ToSqlConversionFailure(Box::new(e)))?;
    db.execute("VACUUM INTO ?1", [&name])?;
    Ok(())
}

pub(super) fn backfill(db: &Connection) -> Result<()> {
    let mut q = db.prepare("SELECT id,content FROM memories")?;
    let rows = q
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>>>()?;
    for (id, content) in rows {
        db.execute(
            "UPDATE memories SET category=?2,normalized=?3,confirmed_at=CASE WHEN status='active' THEN created_at ELSE 0 END WHERE id=?1",
            params![id, classify(&content), normalize(&content)],
        )?;
    }
    Ok(())
}

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches('.')
        .to_lowercase()
}

fn classify(text: &str) -> &'static str {
    let text = normalize(text);
    for (category, hints) in [
        ("Decisions", &["decided", "chose ", "switched to", "selected "][..]),
        ("Goals", &["goal", "aim to", "plan to", "want to", "working towards"]),
        (
            "Preferences",
            &["prefer", "like ", "love ", "dislike", "favorite", "favourite", "avoid "],
        ),
        (
            "People",
            &["friend ", "colleague", "partner ", "manager ", "brother", "sister", "spouse"],
        ),
        (
            "Workflows",
            &["always ", "usually ", "workflow", "every day", "when working", "before "],
        ),
        ("Projects", &["project", "repository", "codebase", "working on", "building "]),
        ("Experiences", &["visited ", "last year", "learned ", "tried ", "previously "]),
        ("About Me", &["my name", "i am ", "i'm ", "live in", "lives in", "work at", "born "]),
    ] {
        if hints.iter().any(|h| text.contains(h)) {
            return category;
        }
    }
    "Knowledge"
}

fn clean_list(items: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    for item in items.iter_mut() {
        *item = item.trim().chars().take(128).collect();
    }
    items.retain(|s| !s.is_empty() && seen.insert(s.to_lowercase()));
    items.truncate(32);
}

fn validated(db: &Connection, draft: &MemoryDraft) -> Result<MemoryDraft> {
    let mut d = draft.clone();
    d.content = d.content.trim().to_owned();
    if d.content.is_empty() || d.content.chars().count() > 4096 || d.content.contains('\0') {
        return Err(Error::InvalidParameterName("Memory must contain 1–4096 characters".into()));
    }
    // All writers pass here, including legacy IPC, imports and confirmed dreams.
    // Check fields too, so tags and structured values cannot hide a credential.
    // The approved working folder can itself resemble a long base64 token.
    let fields = [&d.content, &d.category, &d.subject, &d.predicate, &d.value];
    if fields
        .into_iter()
        .chain(&d.tags)
        .chain(&d.entities)
        .any(|s| crate::learning::contains_credentials(s))
    {
        return Err(Error::InvalidParameterName(
            "Remove credentials or private access codes before saving".into(),
        ));
    }
    if !MEMORY_CATEGORIES.contains(&d.category.as_str()) {
        d.category = classify(&d.content).into();
    }
    clean_list(&mut d.tags);
    if !d.subject.trim().is_empty() && !d.subject.trim().eq_ignore_ascii_case("owner") {
        d.entities.push(d.subject.clone());
    }
    clean_list(&mut d.entities);
    d.scope = d.scope.filter(|s| !s.trim().is_empty());
    if let Some(id) = d.source_message_id {
        db.query_row(
            "SELECT 1 FROM messages WHERE id=?1 AND role='user'
                      AND NOT EXISTS (SELECT 1 FROM memory_excluded_messages WHERE message_id=?1)",
            [id],
            |_| Ok(()),
        )?;
    }
    Ok(d)
}

fn fetch(db: &Connection, id: i64) -> Result<Option<Memory>> {
    db.prepare_cached(&format!("SELECT {MEMORY_COLUMNS} FROM memories WHERE id=?1"))?
        .query_row([id], memory_row)
        .optional()
}

fn evidence(db: &Connection, id: i64, source: Option<i64>) -> Result<bool> {
    if let Some(source) = source {
        return Ok(db.execute(
            "INSERT OR IGNORE INTO memory_evidence(memory_id,message_id,observed_at) VALUES(?1,?2,?3)",
            params![id, source, now()],
        )? > 0);
    }
    Ok(false)
}

fn replace(db: &Connection, id: i64, draft: &MemoryDraft, status: MemoryStatus) -> Result<()> {
    if let Some(old) = draft.replaces {
        if old == id {
            return Err(Error::InvalidParameterName("A memory cannot replace itself".into()));
        }
        db.query_row(
            "SELECT 1 FROM memories WHERE id=?1 AND scope IS ?2 AND status='active' AND (superseded_by IS NULL OR superseded_by=?3)",
            params![old, draft.scope, id],
            |_| Ok(()),
        )?;
        if status == MemoryStatus::Active {
            db.execute("UPDATE memories SET superseded_by=?2 WHERE id=?1", params![old, id])?;
        }
    }
    Ok(())
}

fn write(db: &Connection, id: i64, d: &MemoryDraft, status: MemoryStatus) -> Result<()> {
    replace(db, id, d, status)?;
    db.execute(
        "UPDATE memories SET content=?2,status=?3,category=?4,tags=?5,entities=?6,subject=?7,predicate=?8,value=?9,scope=?10,pinned=?11,
        source_message_id=?12,replaces=?13,normalized=?14,confirmed_at=?15 WHERE id=?1",
        params![
            id,
            d.content,
            status_name(status),
            d.category,
            serde_json::json!(d.tags).to_string(),
            serde_json::json!(d.entities).to_string(),
            d.subject,
            d.predicate,
            d.value,
            d.scope,
            d.pinned,
            d.source_message_id,
            d.replaces,
            normalize(&d.content),
            if status == MemoryStatus::Active { now() } else { 0 }
        ],
    )?;
    evidence(db, id, d.source_message_id)?;
    Ok(())
}

pub(crate) fn save(db: &Connection, draft: &MemoryDraft, status: MemoryStatus) -> Result<Memory> {
    let d = validated(db, draft)?;
    let current: Option<(i64, String)> = db
        .query_row(
            "SELECT id,status FROM memories WHERE normalized=?1 AND scope IS ?2 AND superseded_by IS NULL ORDER BY status,id LIMIT 1",
            params![normalize(&d.content), d.scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let id = match current {
        Some((id, old_status)) => {
            if old_status == "pending" && status == MemoryStatus::Active {
                write(db, id, &d, status)?;
            } else if old_status == status_name(status) && evidence(db, id, d.source_message_id)? {
                db.execute(
                    "UPDATE memories SET evidence_count=evidence_count+1,source_message_id=?2,
                    confirmed_at=CASE WHEN status='active' THEN ?3 ELSE 0 END WHERE id=?1",
                    params![id, d.source_message_id, now()],
                )?;
            }
            id
        }
        None => {
            db.execute(
                "INSERT INTO memories(content,status,created_at) VALUES(?1,?2,?3)",
                params![d.content, status_name(status), now()],
            )?;
            let id = db.last_insert_rowid();
            write(db, id, &d, status)?;
            id
        }
    };
    fetch(db, id)?.ok_or(Error::QueryReturnedNoRows)
}

impl Store {
    pub fn memories(&self) -> Result<Vec<Memory>> {
        let mut stmt = self
            .db
            .prepare(&format!("SELECT {MEMORY_COLUMNS} FROM memories ORDER BY status DESC,id DESC"))?;
        stmt.query_map([], memory_row)?.collect()
    }

    pub fn active_memories(&self) -> Result<Vec<String>> {
        let mut q = self
            .db
            .prepare("SELECT content FROM memories WHERE status='active' AND superseded_by IS NULL ORDER BY id")?;
        q.query_map([], |r| r.get(0))?.collect()
    }

    pub fn memory(&self, id: i64) -> Result<Option<Memory>> {
        fetch(&self.db, id)
    }

    pub fn save_fact(&self, draft: &MemoryDraft, status: MemoryStatus) -> Result<Memory> {
        let tx = self.db.unchecked_transaction()?;
        let m = save(&tx, draft, status)?;
        tx.commit()?;
        Ok(m)
    }

    pub fn add_memory(&self, content: &str, status: MemoryStatus) -> Result<Memory> {
        self.save_fact(
            &MemoryDraft {
                content: content.into(),
                ..Default::default()
            },
            status,
        )
    }

    pub fn edit_fact(&self, id: i64, draft: &MemoryDraft, status: MemoryStatus) -> Result<bool> {
        let tx = self.db.unchecked_transaction()?;
        let Some(old) = fetch(&tx, id)? else { return Ok(false) };
        if old.superseded_by.is_some() {
            return Ok(false);
        }
        let d = validated(&tx, draft)?;
        let duplicate: Option<i64> = tx
            .query_row(
                "SELECT id FROM memories WHERE normalized=?1 AND scope IS ?2 AND id<>?3
             AND superseded_by IS NULL AND status='active' LIMIT 1",
                params![normalize(&d.content), d.scope, id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(other) = duplicate {
            if old.status == MemoryStatus::Pending && status == MemoryStatus::Active {
                tx.execute(
                    "INSERT OR IGNORE INTO memory_evidence SELECT ?1,message_id,observed_at FROM memory_evidence WHERE memory_id=?2",
                    params![other, id],
                )?;
                tx.execute("DELETE FROM memories WHERE id=?1", [id])?;
                tx.commit()?;
                return Ok(true);
            }
            return Err(Error::InvalidParameterName(
                "An identical memory already exists in this scope".into(),
            ));
        }
        if old.content != d.content {
            tx.execute(
                "INSERT INTO memory_revisions(memory_id,content,revised_at) VALUES(?1,?2,?3)",
                params![id, old.content, now()],
            )?;
        }
        write(&tx, id, &d, status)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn update_memory(&self, id: i64, content: &str, status: MemoryStatus) -> Result<bool> {
        let Some(old) = self.memory(id)? else { return Ok(false) };
        let mut draft = MemoryDraft::from(&old);
        if content != old.content {
            draft.content = content.into();
            draft.subject.clear();
            draft.predicate.clear();
            draft.value.clear();
            draft.entities.clear();
        }
        self.edit_fact(id, &draft, status)
    }

    pub fn delete_memory(&self, id: i64) -> Result<()> {
        self.db.execute("DELETE FROM memories WHERE id=?1", [id]).map(drop)
    }

    pub fn memory_history(&self, id: i64) -> Result<Vec<String>> {
        let mut q = self.db.prepare(
            "WITH RECURSIVE chain(id) AS (
            SELECT ?1 UNION SELECT m.id FROM memories m JOIN chain c ON m.superseded_by=c.id)
            SELECT content FROM (
              SELECT r.content,r.revised_at AS at FROM memory_revisions r JOIN chain c ON r.memory_id=c.id
              UNION ALL SELECT m.content,m.confirmed_at FROM memories m JOIN chain c ON m.id=c.id WHERE m.id<>?1
            ) ORDER BY at DESC",
        )?;
        q.query_map([id], |r| r.get(0))?.collect()
    }

    /// User-selected duplicates only. Never move pending or unrelated project facts into active recall.
    pub fn merge_memories(&self, keep: i64, remove: i64) -> Result<bool> {
        if keep == remove {
            return Ok(false);
        }
        let tx = self.db.unchecked_transaction()?;
        let (Some(a), Some(b)) = (fetch(&tx, keep)?, fetch(&tx, remove)?) else {
            return Ok(false);
        };
        if a.scope != b.scope || a.status != b.status || a.superseded_by.is_some() || b.superseded_by.is_some() {
            return Ok(false);
        }
        let mut draft = MemoryDraft::from(&a);
        draft.tags.extend(b.tags);
        draft.entities.extend(b.entities);
        draft.pinned |= b.pinned;
        draft.source_message_id = draft.source_message_id.or(b.source_message_id);
        let draft = validated(&tx, &draft)?;
        write(&tx, keep, &draft, a.status)?;
        tx.execute("UPDATE memories SET superseded_by=?1 WHERE superseded_by=?2", params![keep, remove])?;
        tx.execute("UPDATE memories SET replaces=?1 WHERE replaces=?2", params![keep, remove])?;
        tx.execute("UPDATE memory_revisions SET memory_id=?1 WHERE memory_id=?2", params![keep, remove])?;
        tx.execute(
            "INSERT INTO memory_revisions(memory_id,content,revised_at) VALUES(?1,?2,?3)",
            params![keep, b.content, now()],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO memory_evidence SELECT ?1,message_id,observed_at FROM memory_evidence WHERE memory_id=?2",
            params![keep, remove],
        )?;
        tx.execute(
            "UPDATE memories SET evidence_count=MAX(evidence_count, (SELECT count(*) FROM memory_evidence WHERE memory_id=?1)) WHERE id=?1",
            [keep],
        )?;
        tx.execute("DELETE FROM memories WHERE id=?1", [remove])?;
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::MIGRATIONS;
    use super::*;
    use crate::llm::Message;
    use MemoryStatus::{Active, Pending};

    #[test]
    fn legacy_backup_and_backfill() {
        let dir = std::env::temp_dir().join(format!("archer-upgrade-{}-{}", std::process::id(), now()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("archer.db");
        let db = Connection::open(&path).unwrap();
        for sql in &MIGRATIONS[..8] {
            db.execute_batch(sql).unwrap();
        }
        db.execute_batch("PRAGMA user_version=8; INSERT INTO memories VALUES (21,'I prefer tea','active',43),(22,'Coffee','pending',44);")
            .unwrap();
        drop(db);
        let s = Store::open(&path).unwrap();
        let m = s.memory(21).unwrap().unwrap();
        assert_eq!(m.category, "Preferences");
        assert_eq!(m.confirmed_at, 43);
        assert_eq!(s.memory(22).unwrap().unwrap().status, Pending);
        assert_eq!(
            s.db.query_row("SELECT rowid FROM memory_fts WHERE memory_fts MATCH 'tea'", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            21
        );
        drop(s);
        drop(Store::open(&path).unwrap());
        let backups: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "bak"))
            .collect();
        assert_eq!(backups.len(), 1);
        let db = Connection::open(&backups[0]).unwrap();
        assert_eq!(db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 8);
        assert_eq!(
            db.query_row("SELECT count(*) FROM memories", [], |r| r.get::<_, i64>(0)).unwrap(),
            2
        );
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_credentials_in_every_write_path() {
        let mut s = Store::open_in_memory().unwrap();
        let secret = "my API key is an example";
        assert!(s.add_memory(secret, Pending).is_err());
        let m = s.add_memory("I prefer tea", Active).unwrap();
        assert!(s.update_memory(m.id, secret, Active).is_err());
        let mut draft = MemoryDraft::from(&m);
        draft.scope = Some("/Users/owner/Desktop/some-very-long-working-folder/workspace".into());
        assert!(s.edit_fact(m.id, &draft, Active).unwrap());
        draft.value = secret.into();
        assert!(s.edit_fact(m.id, &draft, Active).is_err());
        s.add_dream("guess", secret).unwrap();
        let dream = s.dreams().unwrap().remove(0);
        assert!(s.answer_dream(dream.id, "confirmed").is_err());
        assert_eq!(s.dreams().unwrap()[0].status, "new");
        assert_eq!(s.active_memories().unwrap(), ["I prefer tea"]);
    }

    #[test]
    fn scoped_dedup_and_evidence_survive_source_deletion() {
        let s = Store::open_in_memory().unwrap();
        let c = s.create_conversation("chat").unwrap();
        let first = s.add_message(c.id, &Message::user("tea"), "").unwrap();
        let other = s.add_message(c.id, &Message::user("tea again"), "").unwrap();
        let bot = s.add_message(c.id, &Message::assistant("coffee"), "").unwrap();
        let mut d = MemoryDraft {
            content: "I prefer tea".into(),
            source_message_id: Some(first.id),
            ..Default::default()
        };
        let m = s.save_fact(&d, Pending).unwrap();
        assert!(s.active_memories().unwrap().is_empty());
        d.content = "i  prefer Tea.".into();
        assert_eq!(s.save_fact(&d, Active).unwrap().id, m.id);
        assert_eq!(s.save_fact(&d, Active).unwrap().evidence_count, 1);
        d.source_message_id = Some(other.id);
        assert_eq!(s.save_fact(&d, Pending).unwrap().evidence_count, 1);
        assert_eq!(s.save_fact(&d, Active).unwrap().evidence_count, 2);
        d.scope = Some("/project".into());
        assert_ne!(s.save_fact(&d, Active).unwrap().id, m.id);
        d.source_message_id = Some(bot.id);
        assert!(s.save_fact(&d, Active).is_err());
        s.delete_conversation(c.id).unwrap();
        assert!(s.memory(m.id).unwrap().unwrap().source_message_id.is_none());
        assert_eq!(s.memories().unwrap().len(), 2);
    }

    #[test]
    fn supersession_is_atomic_and_forgetting_never_revives_an_old_fact() {
        let s = Store::open_in_memory().unwrap();
        let m = s.add_memory("Server runs A", Active).unwrap();
        let mut d = MemoryDraft {
            content: "Server runs B".into(),
            replaces: Some(m.id),
            scope: Some("other".into()),
            ..Default::default()
        };
        assert!(s.save_fact(&d, Active).is_err());
        assert_eq!(s.memories().unwrap().len(), 1);
        d.scope = None;
        let new = s.save_fact(&d, Pending).unwrap();
        assert_eq!(s.active_memories().unwrap(), ["Server runs A"]);
        s.edit_fact(new.id, &d, Active).unwrap();
        assert_eq!(s.active_memories().unwrap(), ["Server runs B"]);
        assert_eq!(s.memory_history(new.id).unwrap(), ["Server runs A"]);
        assert!(!s.update_memory(m.id, "x", Active).unwrap());
        s.delete_memory(new.id).unwrap();
        assert!(s.memories().unwrap().is_empty());
        assert_eq!(
            s.db.query_row("SELECT count(*) FROM memory_fts", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn indexes_and_revisions_follow_changes() {
        let s = Store::open_in_memory().unwrap();
        let m = s
            .save_fact(
                &MemoryDraft {
                    content: "Cobalt".into(),
                    entities: vec!["Blue".into(), "blue".into()],
                    ..Default::default()
                },
                Active,
            )
            .unwrap();
        assert_eq!(m.entities, ["Blue"]);
        s.db.execute("INSERT INTO memory_embeddings VALUES(?1,'test',x'0000')", [m.id])
            .unwrap();
        s.update_memory(m.id, "Scarlet", Active).unwrap();
        assert_eq!(s.memory_history(m.id).unwrap(), ["Cobalt"]);
        for query in [
            "SELECT count(*) FROM memory_fts WHERE memory_fts MATCH 'cobalt'",
            "SELECT count(*) FROM memory_embeddings",
            "SELECT count(*) FROM memory_entities",
        ] {
            assert_eq!(s.db.query_row(query, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
        let b = s.add_memory("Red", Pending).unwrap();
        assert!(!s.merge_memories(m.id, b.id).unwrap());
        s.update_memory(b.id, "Red", Active).unwrap();
        assert!(s.merge_memories(m.id, b.id).unwrap());
        assert_eq!(s.active_memories().unwrap(), ["Scarlet"]);
        assert!(s.memory_history(m.id).unwrap().contains(&"Red".into()));
        s.delete_memory(m.id).unwrap();
        assert!(s.memory_history(m.id).unwrap().is_empty());
    }
}
