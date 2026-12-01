//! Conversation history in a local SQLite file.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::llm::{Message, Role, ToolCall};
use crate::tools::session::TodoItem;

pub use rusqlite::Error;
pub type Result<T> = rusqlite::Result<T>;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Conversation {
    pub id: i64,
    pub title: String,
    pub updated_at: i64,
    /// Folder the chat works in: project instructions, relative `@` paths, default terminal folder.
    pub working_folder: Option<String>,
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
    // 3: long-term memory. `pending` = suggested by the model, unused until approved.
    "CREATE TABLE memories (
         id INTEGER PRIMARY KEY,
         content TEXT NOT NULL,
         status TEXT NOT NULL CHECK (status IN ('pending', 'active')),
         created_at INTEGER NOT NULL
     );",
    // 4: working folder and todos per chat, approval decisions, full-text search.
    // The index holds user and assistant text only (attachments stripped), not tool output.
    "ALTER TABLE conversations ADD COLUMN working_folder TEXT;
     ALTER TABLE conversations ADD COLUMN todos TEXT NOT NULL DEFAULT '[]';
     CREATE TABLE decisions (
         id INTEGER PRIMARY KEY,
         conversation_id INTEGER REFERENCES conversations(id) ON DELETE CASCADE,
         tool TEXT NOT NULL,
         subject TEXT NOT NULL,
         decision TEXT NOT NULL,
         created_at INTEGER NOT NULL
     );
     CREATE VIRTUAL TABLE messages_fts USING fts5(content, tokenize = 'porter unicode61');
     CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages
     WHEN new.role IN ('user', 'assistant') AND new.content != '' BEGIN
         INSERT INTO messages_fts (rowid, content) VALUES (new.id,
             CASE WHEN instr(new.content, char(10, 10) || '<attachment ref=') > 0
                  THEN substr(new.content, 1, instr(new.content, char(10, 10) || '<attachment ref=') - 1)
                  ELSE new.content END);
     END;
     CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages BEGIN
         DELETE FROM messages_fts WHERE rowid = old.id;
     END;
     INSERT INTO messages_fts (rowid, content)
         SELECT id, content FROM messages WHERE role IN ('user', 'assistant') AND content != '';",
];

#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MemoryStatus {
    Pending,
    Active,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Memory {
    pub id: i64,
    pub content: String,
    pub status: MemoryStatus,
    pub created_at: i64,
}

/// An approval decision (or automatic allow/refuse) for the action journal.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Decision {
    pub conversation_id: Option<i64>,
    pub conversation_title: Option<String>,
    pub created_at: i64,
    pub tool: String,
    pub subject: String,
    pub decision: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SearchHit {
    pub conversation_id: i64,
    pub conversation_title: String,
    pub message_id: i64,
    /// Matched words wrapped in `[` and `]`.
    pub snippet: String,
    pub created_at: i64,
}

/// Words of a free-text query as an FTS5 prefix query (`"word"*` ANDed), so
/// owner or model input can never be a syntax error.
fn fts_query(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One tool call the assistant made, with its result, for the action journal.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct JournalEntry {
    pub conversation_id: i64,
    pub conversation_title: String,
    pub created_at: i64,
    pub call: ToolCall,
    /// `None` if the turn ended before the tool answered.
    pub result: Option<String>,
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
        let mut q = self
            .db
            .prepare("SELECT id, title, updated_at, working_folder FROM conversations ORDER BY updated_at DESC, id DESC")?;
        q.query_map([], |r| Ok(Conversation { id: r.get(0)?, title: r.get(1)?, updated_at: r.get(2)?, working_folder: r.get(3)? }))?
            .collect()
    }

    /// Title is derived from the opening message.
    pub fn create_conversation(&self, first_message: &str) -> Result<Conversation> {
        let now = now();
        let title = title_from(first_message);
        self.db.execute(
            "INSERT INTO conversations (title, created_at, updated_at) VALUES (?1, ?2, ?2)",
            params![title, now],
        )?;
        Ok(Conversation { id: self.db.last_insert_rowid(), title, updated_at: now, working_folder: None })
    }

    pub fn set_working_folder(&self, id: i64, folder: Option<&str>) -> Result<()> {
        self.db.execute("UPDATE conversations SET working_folder = ?2 WHERE id = ?1", params![id, folder]).map(drop)
    }

    pub fn todos(&self, id: i64) -> Result<Vec<TodoItem>> {
        let json: Option<String> = self.db.query_row("SELECT todos FROM conversations WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default())
    }

    pub fn set_todos(&self, id: i64, items: &[TodoItem]) -> Result<()> {
        let json = serde_json::to_string(items).expect("todos serialize");
        self.db.execute("UPDATE conversations SET todos = ?2 WHERE id = ?1", params![id, json]).map(drop)
    }

    /// Best matches first.
    pub fn search_messages(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let q = fts_query(query);
        if q.is_empty() {
            return Ok(vec![]);
        }
        let mut stmt = self.db.prepare(
            "SELECT m.conversation_id, c.title, m.id, snippet(messages_fts, 0, '[', ']', '…', 12), m.created_at
             FROM messages_fts
             JOIN messages m ON m.id = messages_fts.rowid
             JOIN conversations c ON c.id = m.conversation_id
             WHERE messages_fts MATCH ?1
             ORDER BY rank LIMIT ?2",
        )?;
        stmt.query_map(params![q, limit as i64], |r| {
            Ok(SearchHit {
                conversation_id: r.get(0)?,
                conversation_title: r.get(1)?,
                message_id: r.get(2)?,
                snippet: r.get(3)?,
                created_at: r.get(4)?,
            })
        })?
        .collect()
    }

    pub fn add_decision(&self, conversation_id: Option<i64>, tool: &str, subject: &str, decision: &str) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO decisions (conversation_id, tool, subject, decision, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![conversation_id, tool, subject, decision, now()],
            )
            .map(drop)
    }

    /// Newest first.
    pub fn decisions(&self, limit: usize) -> Result<Vec<Decision>> {
        let mut q = self.db.prepare(
            "SELECT d.conversation_id, c.title, d.created_at, d.tool, d.subject, d.decision
             FROM decisions d LEFT JOIN conversations c ON c.id = d.conversation_id
             ORDER BY d.id DESC LIMIT ?1",
        )?;
        q.query_map([limit as i64], |r| {
            Ok(Decision {
                conversation_id: r.get(0)?,
                conversation_title: r.get(1)?,
                created_at: r.get(2)?,
                tool: r.get(3)?,
                subject: r.get(4)?,
                decision: r.get(5)?,
            })
        })?
        .collect()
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

impl Store {
    pub fn memories(&self) -> Result<Vec<Memory>> {
        let mut q = self.db.prepare("SELECT id, content, status, created_at FROM memories ORDER BY status DESC, id DESC")?;
        q.query_map([], |r| {
            let status = if r.get::<_, String>(2)? == "active" { MemoryStatus::Active } else { MemoryStatus::Pending };
            Ok(Memory { id: r.get(0)?, content: r.get(1)?, status, created_at: r.get(3)? })
        })?
        .collect()
    }

    pub fn active_memories(&self) -> Result<Vec<String>> {
        let mut q = self.db.prepare("SELECT content FROM memories WHERE status = 'active' ORDER BY id")?;
        q.query_map([], |r| r.get(0))?.collect()
    }

    pub fn add_memory(&self, content: &str, status: MemoryStatus) -> Result<Memory> {
        let now = now();
        self.db.execute(
            "INSERT INTO memories (content, status, created_at) VALUES (?1, ?2, ?3)",
            params![content, status_name(status), now],
        )?;
        Ok(Memory { id: self.db.last_insert_rowid(), content: content.into(), status, created_at: now })
    }

    /// Edit text and/or approve. Returns false if the memory no longer exists.
    pub fn update_memory(&self, id: i64, content: &str, status: MemoryStatus) -> Result<bool> {
        let n = self.db.execute(
            "UPDATE memories SET content = ?2, status = ?3 WHERE id = ?1",
            params![id, content, status_name(status)],
        )?;
        Ok(n > 0)
    }

    pub fn delete_memory(&self, id: i64) -> Result<()> {
        self.db.execute("DELETE FROM memories WHERE id = ?1", [id]).map(drop)
    }

    /// Newest first. Built from saved tool calls, so it covers every chat
    /// that still exists; deleting a chat removes its entries too.
    pub fn journal(&self, limit: usize) -> Result<Vec<JournalEntry>> {
        let mut q = self.db.prepare(
            "SELECT m.conversation_id, c.title, m.created_at, j.value,
                    (SELECT t.content FROM messages t
                      WHERE t.conversation_id = m.conversation_id AND t.role = 'tool'
                        AND t.tool_call_id = j.value ->> 'id' AND t.id > m.id
                      ORDER BY t.id LIMIT 1)
             FROM messages m
             JOIN conversations c ON c.id = m.conversation_id,
                  json_each(m.tool_calls) j
             WHERE m.role = 'assistant' AND m.tool_calls != '[]'
             ORDER BY m.id DESC, j.key DESC
             LIMIT ?1",
        )?;
        q.query_map([limit as i64], |r| {
            let call: String = r.get(3)?;
            Ok(JournalEntry {
                conversation_id: r.get(0)?,
                conversation_title: r.get(1)?,
                created_at: r.get(2)?,
                call: serde_json::from_str(&call).unwrap_or_else(|_| ToolCall::new("", "unknown", "")),
                result: r.get(4)?,
            })
        })?
        .collect()
    }
}

fn status_name(status: MemoryStatus) -> &'static str {
    match status {
        MemoryStatus::Pending => "pending",
        MemoryStatus::Active => "active",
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
    fn memories_and_journal() {
        let s = Store::open_in_memory().unwrap();
        let m = s.add_memory("Prefers metric units", MemoryStatus::Pending).unwrap();
        s.add_memory("Lives in Seattle", MemoryStatus::Active).unwrap();
        assert_eq!(s.active_memories().unwrap(), ["Lives in Seattle"], "pending is not used");
        assert!(s.update_memory(m.id, "Prefers metric", MemoryStatus::Active).unwrap());
        assert_eq!(s.active_memories().unwrap().len(), 2);
        s.delete_memory(m.id).unwrap();
        assert_eq!(s.memories().unwrap().len(), 1);
        assert!(!s.update_memory(m.id, "x", MemoryStatus::Active).unwrap());

        let c = s.create_conversation("hi").unwrap();
        s.add_message(c.id, &Message::user("hi"), "").unwrap();
        let (a, b) = (ToolCall::new("a", "read_file", "{}"), ToolCall::new("b", "web_fetch", "{}"));
        s.add_message(c.id, &Message { tool_calls: vec![a.clone(), b.clone()], ..Message::assistant("") }, "").unwrap();
        s.add_message(c.id, &Message::tool_result("a", "file text"), "").unwrap();
        // `b` never answered (turn stopped). A later turn reuses id `a`; it must not steal the old result.
        s.add_message(c.id, &Message { tool_calls: vec![a.clone()], ..Message::assistant("") }, "").unwrap();
        s.add_message(c.id, &Message::tool_result("a", "second"), "").unwrap();

        let j = s.journal(10).unwrap();
        let summary: Vec<(&str, Option<&str>)> = j.iter().map(|e| (e.call.function.name.as_str(), e.result.as_deref())).collect();
        assert_eq!(summary, [("read_file", Some("second")), ("web_fetch", None), ("read_file", Some("file text"))]);
        assert_eq!(j[0].conversation_title, "hi");
    }

    #[test]
    fn full_text_search_backfills_and_tracks_messages() {
        let path = std::env::temp_dir().join(format!("archer-fts-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            // A v3 database with history, as before this feature.
            let db = Connection::open(&path).unwrap();
            for m in &MIGRATIONS[..3] {
                db.execute_batch(m).unwrap();
            }
            db.execute_batch(
                "PRAGMA user_version = 3;
                 INSERT INTO conversations VALUES (1, 'Trip', 1, 1);
                 INSERT INTO messages (conversation_id, role, content, created_at) VALUES (1, 'user', 'Book trains to Kyoto', 1);
                 INSERT INTO messages (conversation_id, role, content, created_at) VALUES (1, 'tool', 'kyoto timetable', 1);",
            )
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        let hits = s.search_messages("kyoto", 10).unwrap();
        assert_eq!(hits.len(), 1, "backfilled, tool output not indexed");
        assert_eq!((hits[0].conversation_title.as_str(), hits[0].snippet.as_str()), ("Trip", "Book trains to [Kyoto]"));

        let c = s.create_conversation("rust").unwrap();
        s.add_message(c.id, &Message::user("Explain borrowing\n\n<attachment ref=\"a.rs\">\nkyoto\n</attachment>"), "").unwrap();
        s.add_message(c.id, &Message::assistant("Borrowing lends a reference."), "").unwrap();
        assert_eq!(s.search_messages("borrow", 10).unwrap().len(), 2, "porter stemming and prefix");
        assert_eq!(s.search_messages("kyoto", 10).unwrap().len(), 1, "attachments not indexed");
        assert!(s.search_messages("\"unbalanced AND (", 10).is_ok(), "query syntax can't break it");
        s.delete_conversation(c.id).unwrap();
        assert!(s.search_messages("borrow", 10).unwrap().is_empty(), "cascade delete clears the index");

        s.set_todos(1, &[TodoItem { text: "a".into(), status: crate::tools::session::TodoStatus::Done }]).unwrap();
        assert_eq!(s.todos(1).unwrap().len(), 1);
        s.add_decision(Some(1), "terminal", "ls", "approved once").unwrap();
        assert_eq!(s.decisions(5).unwrap()[0].conversation_title.as_deref(), Some("Trip"));
        drop(s);
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", path.display()));
        }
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
