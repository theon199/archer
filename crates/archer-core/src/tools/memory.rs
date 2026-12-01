//! Long-term memory. The model may only *suggest* memories; nothing it
//! suggests is used until the user approves it, so text from a web page or
//! file can't plant instructions that persist across chats.

use std::sync::{Arc, Mutex};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Tool, ToolResult, arg};
use crate::llm::{Message, ToolSpec};
use crate::store::{MemoryStatus, Store};

pub struct Remember {
    pub store: Arc<Mutex<Store>>,
}

impl Tool for Remember {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "remember",
            "Suggest a lasting fact or preference about the user to remember in future chats. \
             Only for things the user said about themselves. The user must approve it before it is used.",
            json!({
                "type": "object",
                "properties": { "fact": { "type": "string", "description": "One short sentence" } },
                "required": ["fact"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let fact = arg(&args, "fact")?.trim();
            if fact.is_empty() || fact.chars().count() > 500 {
                return Err("fact must be 1 to 500 characters".into());
            }
            self.store.lock().unwrap().add_memory(fact, MemoryStatus::Pending).map_err(|e| e.to_string())?;
            Ok("Suggested to the user. It will be used once they approve it in the Memory panel.".into())
        }
        .boxed()
    }
}

/// System message carrying approved memories, or `None` when there are none.
pub fn system_message(memories: &[String]) -> Option<Message> {
    if memories.is_empty() {
        return None;
    }
    let list: String = memories.iter().map(|m| format!("- {m}\n")).collect();
    Some(Message::system(format!(
        "You are Archer, the user's private assistant.\n\nThings the user has asked you to remember:\n{list}"
    )))
}
