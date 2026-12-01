//! Conversation history in a local SQLite file.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::llm::{Message, Role};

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
    pub created_at: i64,
}

impl StoredMessage {
    pub fn to_message(&self) -> Message {
        Message { role: self.role, content: self.content.clone() }
    }
}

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

    fn init(db: Connection) -> Result<Self> {
        // ponytail: CREATE IF NOT EXISTS; add a user_version migration step when the schema first changes.
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS conversations (
                 id INTEGER PRIMARY KEY,
                 title TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS messages (
                 id INTEGER PRIMARY KEY,
                 conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                 role TEXT NOT NULL CHECK (role IN ('system', 'user', 'assistant')),
                 content TEXT NOT NULL,
                 reasoning TEXT NOT NULL DEFAULT '',
                 created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS messages_by_conversation ON messages(conversation_id, id);",
        )?;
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
            "SELECT id, role, content, reasoning, created_at FROM messages WHERE conversation_id = ?1 ORDER BY id",
        )?;
        q.query_map([conversation_id], |r| {
            Ok(StoredMessage {
                id: r.get(0)?,
                role: role_from(&r.get::<_, String>(1)?),
                content: r.get(2)?,
                reasoning: r.get(3)?,
                created_at: r.get(4)?,
            })
        })?
        .collect()
    }

    pub fn add_message(&self, conversation_id: i64, role: Role, content: &str, reasoning: &str) -> Result<StoredMessage> {
        let now = now();
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO messages (conversation_id, role, content, reasoning, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![conversation_id, role_name(role), content, reasoning, now],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute("UPDATE conversations SET updated_at = ?2 WHERE id = ?1", params![conversation_id, now])?;
        tx.commit()?;
        Ok(StoredMessage { id, role, content: content.into(), reasoning: reasoning.into(), created_at: now })
    }

    /// For Regenerate: drops the final message if the assistant wrote it.
    /// Returns whether one was removed.
    pub fn delete_last_assistant(&self, conversation_id: i64) -> Result<bool> {
        let last: Option<(i64, String)> = self
            .db
            .query_row(
                "SELECT id, role FROM messages WHERE conversation_id = ?1 ORDER BY id DESC LIMIT 1",
                [conversation_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match last {
            Some((id, role)) if role == "assistant" => {
                self.db.execute("DELETE FROM messages WHERE id = ?1", [id])?;
                Ok(true)
            }
            _ => Ok(false),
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
    }
}

fn role_from(name: &str) -> Role {
    match name {
        "system" => Role::System,
        "user" => Role::User,
        _ => Role::Assistant, // CHECK constraint keeps this to the three values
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
        s.add_message(a.id, Role::User, "What is SSE?", "").unwrap();
        s.add_message(a.id, Role::Assistant, "Server-Sent Events.", "think").unwrap();
        // Activity in `a` moves it to the top even though `b` is newer.
        assert_eq!(s.conversations().unwrap()[0].id, a.id);

        let msgs = s.messages(a.id).unwrap();
        assert_eq!(msgs.iter().map(|m| m.role).collect::<Vec<_>>(), [Role::User, Role::Assistant]);
        assert_eq!(msgs[1].reasoning, "think");

        assert!(s.delete_last_assistant(a.id).unwrap());
        assert!(!s.delete_last_assistant(a.id).unwrap(), "last message is now the user's");
        assert_eq!(s.messages(a.id).unwrap().len(), 1);

        s.delete_conversation(a.id).unwrap();
        assert!(s.messages(a.id).unwrap().is_empty(), "messages cascade");
        assert_eq!(s.conversations().unwrap().len(), 1);
    }
}
