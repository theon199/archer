//! Conversation history in a local SQLite file.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::llm::{Message, Role, ToolCall};

pub use rusqlite::Error;
pub type Result<T> = rusqlite::Result<T>;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Conversation {
    pub id: i64,
    pub title: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StoredMessage {
    pub id: i64,
    pub role: Role,
    pub content: String,
    /// Thinking text from reasoning models; empty for most messages.
    pub reasoning: String,
    /// Assistant messages that asked for tools.
    pub tool_calls: Vec<ToolCall>,
    /// Tool results: which call this answers.
    pub tool_call_id: Option<String>,
    pub created_at: i64,
}

impl StoredMessage {
    pub fn to_message(&self) -> Message {
        Message {
            role: self.role,
            content: self.content.clone(),
            tool_calls: self.tool_calls.clone(),
            tool_call_id: self.tool_call_id.clone(),
        }
    }
}

/// Each entry upgrades the schema by one version (`PRAGMA user_version`).
/// Append only; never edit a shipped step.
const MIGRATIONS: &[&str] = &[
    // 1: initial schema
    "CREATE TABLE conversations (
         id INTEGER PRIMARY KEY,
         title TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         updated_at INTEGER NOT NULL
     );
     CREATE TABLE messages (
         id INTEGER PRIMARY KEY,
         conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
         role TEXT NOT NULL CHECK (role IN ('system', 'user', 'assistant')),
         content TEXT NOT NULL,
         reasoning TEXT NOT NULL DEFAULT '',
         created_at INTEGER NOT NULL
     );
     CREATE INDEX messages_by_conversation ON messages(conversation_id, id);",
    // 2: tool calls and results (SQLite can't alter a CHECK, so rebuild the table)
    "CREATE TABLE messages_new (
         id INTEGER PRIMARY KEY,
         conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
         role TEXT NOT NULL CHECK (role IN ('system', 'user', 'assistant', 'tool')),
         content TEXT NOT NULL,
         reasoning TEXT NOT NULL DEFAULT '',
         tool_calls TEXT NOT NULL DEFAULT '[]',
         tool_call_id TEXT,
         created_at INTEGER NOT NULL
     );
     INSERT INTO messages_new (id, conversation_id, role, content, reasoning, created_at)
         SELECT id, conversation_id, role, content, reasoning, created_at FROM messages;
     DROP TABLE messages;
     ALTER TABLE messages_new RENAME TO messages;
     CREATE INDEX messages_by_conversation ON messages(conversation_id, id);",
];

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut db: Connection) -> Result<Self> {
        db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        let mut version = db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
        // Databases from before versioning have tables but version 0.
        if version == 0 && db.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'messages'", [], |r| r.get::<_, i64>(0))? > 0 {
            version = 1;
        }
        for (i, step) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = db.transaction()?;
            tx.execute_batch(step)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(Self { db })
    }

    /// Most recently active first.
    pub fn conversations(&self) -> Result<Vec<Conversation>> {
        let mut q = self.db.prepare("SELECT id, title, updated_at FROM conversations ORDER BY updated_at DESC, id DESC")?;
        q.query_map([], |r| Ok(Conversation { id: r.get(0)?, title: r.get(1)?, updated_at: r.get(2)? }))?.collect()
    }

    /// Title is derived from the opening message.
    pub fn create_conversation(&self, first_message: &str) -> Result<Conversation> {
        let now = now();
        let title = title_from(first_message);
        self.db.execute(
            "INSERT INTO conversations (title, created_at, updated_at) VALUES (?1, ?2, ?2)",
            params![title, now],
        )?;
        Ok(Conversation { id: self.db.last_insert_rowid(), title, updated_at: now })
    }

    pub fn delete_conversation(&self, id: i64) -> Result<()> {
        self.db.execute("DELETE FROM conversations WHERE id = ?1", [id]).map(drop)
    }

    pub fn messages(&self, conversation_id: i64) -> Result<Vec<StoredMessage>> {
        let mut q = self.db.prepare(
            "SELECT id, role, content, reasoning, tool_calls, tool_call_id, created_at
             FROM messages WHERE conversation_id = ?1 ORDER BY id",
        )?;
        q.query_map([conversation_id], |r| {
            let calls: String = r.get(4)?;
            Ok(StoredMessage {
                id: r.get(0)?,
                role: role_from(&r.get::<_, String>(1)?),
                content: r.get(2)?,
                reasoning: r.get(3)?,
                tool_calls: serde_json::from_str(&calls).unwrap_or_default(),
                tool_call_id: r.get(5)?,
                created_at: r.get(6)?,
            })
        })?
        .collect()
    }

    pub fn add_message(&self, conversation_id: i64, message: &Message, reasoning: &str) -> Result<StoredMessage> {
        let now = now();
        let calls = serde_json::to_string(&message.tool_calls).expect("tool calls serialize");
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO messages (conversation_id, role, content, reasoning, tool_calls, tool_call_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![conversation_id, role_name(message.role), message.content, reasoning, calls, message.tool_call_id, now],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute("UPDATE conversations SET updated_at = ?2 WHERE id = ?1", params![conversation_id, now])?;
        tx.commit()?;
        Ok(StoredMessage {
            id,
            role: message.role,
            content: message.content.clone(),
            reasoning: reasoning.into(),
            tool_calls: message.tool_calls.clone(),
            tool_call_id: message.tool_call_id.clone(),
            created_at: now,
        })
    }

    /// For Regenerate: removes everything after the last user message (the
    /// whole previous reply, tool rounds included). Returns how many went.
    pub fn truncate_after_last_user(&self, conversation_id: i64) -> Result<usize> {
        let last_user: Option<i64> = self
            .db
            .query_row(
                "SELECT max(id) FROM messages WHERE conversation_id = ?1 AND role = 'user'",
                [conversation_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        match last_user {
            Some(id) => self.db.execute("DELETE FROM messages WHERE conversation_id = ?1 AND id > ?2", params![conversation_id, id]),
            None => Ok(0),
        }
    }
}

fn title_from(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title = format!("{}…", title.trim_end());
    }
    if title.is_empty() { "New chat".into() } else { title }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn role_from(name: &str) -> Role {
    match name {
        "system" => Role::System,
        "user" => Role::User,
        "tool" => Role::Tool,
        _ => Role::Assistant, // CHECK constraint keeps this to the four values
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_lifecycle() {
        let s = Store::open_in_memory().unwrap();
        let a = s.create_conversation("  What   is\nSSE?  ").unwrap();
        assert_eq!(a.title, "What is SSE?");
        let b = s.create_conversation(&"x".repeat(80)).unwrap();
        assert!(b.title.ends_with('…') && b.title.chars().count() == 61);

        std::thread::sleep(std::time::Duration::from_millis(2)); // timestamps are ms
        s.add_message(a.id, &Message::user("What is SSE?"), "").unwrap();
        let call = ToolCall::new("c1", "web_fetch", r#"{"url":"https://x.dev"}"#);
        s.add_message(a.id, &Message { tool_calls: vec![call.clone()], ..Message::assistant("") }, "think").unwrap();
        s.add_message(a.id, &Message::tool_result("c1", "page text"), "").unwrap();
        s.add_message(a.id, &Message::assistant("Server-Sent Events."), "").unwrap();
        // Activity in `a` moves it to the top even though `b` is newer.
        assert_eq!(s.conversations().unwrap()[0].id, a.id);

        let msgs = s.messages(a.id).unwrap();
        assert_eq!(msgs.iter().map(|m| m.role).collect::<Vec<_>>(), [Role::User, Role::Assistant, Role::Tool, Role::Assistant]);
        assert_eq!((msgs[1].tool_calls.as_slice(), msgs[1].reasoning.as_str()), (&[call][..], "think"));
        assert_eq!(msgs[2].to_message(), Message::tool_result("c1", "page text"));

        assert_eq!(s.truncate_after_last_user(a.id).unwrap(), 3, "whole reply incl. tool round");
        assert_eq!(s.truncate_after_last_user(a.id).unwrap(), 0);

        s.delete_conversation(a.id).unwrap();
        assert!(s.messages(a.id).unwrap().is_empty(), "messages cascade");
        assert_eq!(s.conversations().unwrap().len(), 1);
    }

    #[test]
    fn upgrades_an_unversioned_phase3_database() {
        let path = std::env::temp_dir().join(format!("archer-migrate-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(MIGRATIONS[0]).unwrap(); // version stays 0, like Phase 3 builds
            db.execute_batch(
                "INSERT INTO conversations VALUES (1, 'old', 1, 1);
                 INSERT INTO messages (conversation_id, role, content, reasoning, created_at) VALUES (1, 'user', 'hi', '', 1);",
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.messages(1).unwrap()[0].content, "hi");
        s.add_message(1, &Message::tool_result("c", "ok"), "").unwrap();
        drop(s);
        let s = Store::open(&path).unwrap(); // reopening at v2 is a no-op
        assert_eq!(s.messages(1).unwrap().len(), 2);
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
        }
    }
}
