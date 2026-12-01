//! Tools about the chat itself: a todo list the model keeps for the current
//! chat, questions it can put to the owner, and search over past chats.

use std::sync::{Arc, Mutex};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::safety::{Host, prompt_id};
use super::{Tool, ToolResult, arg};
use crate::agent::AgentEvent;
use crate::llm::ToolSpec;
use crate::store::Store;

const MAX_TODOS: usize = 20;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Done,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TodoItem {
    pub text: String,
    pub status: TodoStatus,
}

pub struct Todo {
    pub store: Arc<Mutex<Store>>,
    pub conversation_id: i64,
    pub host: Option<Arc<dyn Host>>,
}

fn render(items: &[TodoItem]) -> String {
    if items.is_empty() {
        return "The todo list is empty.".into();
    }
    items
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let mark = match t.status {
                TodoStatus::Pending => " ",
                TodoStatus::InProgress => "~",
                TodoStatus::Done => "x",
            };
            format!("{}. [{mark}] {}", i + 1, t.text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Tool for Todo {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "todo",
            "Keep a short task list for this chat, shown to the owner above the message box. Use it for multi-step work: \
             add the steps, mark each in_progress then done as you go.",
            json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["add", "update", "clear", "list"] },
                    "items": { "type": "array", "items": { "type": "string" }, "description": "For add: new task texts" },
                    "number": { "type": "integer", "description": "For update: 1-based task number" },
                    "status": { "type": "string", "enum": ["pending", "in_progress", "done"] }
                },
                "required": ["action"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let db = |e: crate::store::Error| e.to_string();
            let mut items = self.store.lock().unwrap().todos(self.conversation_id).map_err(db)?;
            match arg(&args, "action")? {
                "list" => return Ok(render(&items)),
                "clear" => items.clear(),
                "add" => {
                    let new = args.get("items").and_then(Value::as_array).ok_or("missing array argument `items`")?;
                    for text in new.iter().filter_map(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                        if items.len() >= MAX_TODOS {
                            return Err(format!("the list holds at most {MAX_TODOS} tasks"));
                        }
                        items.push(TodoItem { text: text.chars().take(200).collect(), status: TodoStatus::Pending });
                    }
                }
                "update" => {
                    let n = args.get("number").and_then(Value::as_u64).ok_or("missing integer argument `number`")? as usize;
                    let status: TodoStatus = serde_json::from_value(args.get("status").cloned().unwrap_or(Value::Null))
                        .map_err(|_| "status must be pending, in_progress or done")?;
                    items.get_mut(n.wrapping_sub(1)).ok_or_else(|| format!("no task number {n}"))?.status = status;
                }
                other => return Err(format!("unknown action `{other}`")),
            }
            self.store.lock().unwrap().set_todos(self.conversation_id, &items).map_err(db)?;
            if let Some(host) = &self.host {
                host.notify(AgentEvent::Todo { items: items.clone() });
            }
            Ok(render(&items))
        }
        .boxed()
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Question {
    pub question: String,
    /// `single`, `multi` or `text`.
    pub kind: String,
    pub options: Vec<String>,
}

pub struct Clarify {
    pub host: Arc<dyn Host>,
}

impl Tool for Clarify {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "clarify",
            "Ask the owner one question and wait for the answer. Use only when you can't proceed sensibly without it. \
             `single` and `multi` need 2 to 8 options; `text` is free-form.",
            json!({
                "type": "object",
                "properties": {
                    "question": { "type": "string" },
                    "kind": { "type": "string", "enum": ["single", "multi", "text"] },
                    "options": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["question", "kind"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let question = arg(&args, "question")?.trim().to_string();
            let kind = arg(&args, "kind")?.to_string();
            let options: Vec<String> = args
                .get("options")
                .and_then(Value::as_array)
                .map(|o| o.iter().filter_map(Value::as_str).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            match kind.as_str() {
                "single" | "multi" if !(2..=8).contains(&options.len()) => return Err("give 2 to 8 options".into()),
                "single" | "multi" | "text" => {}
                _ => return Err("kind must be single, multi or text".into()),
            }
            if question.is_empty() {
                return Err("question is empty".into());
            }
            let id = prompt_id();
            let q = Question { question, kind, options };
            let answer = self.host.ask(&id, AgentEvent::Question { id: id.clone(), question: q }).await;
            match answer {
                Some(Value::String(s)) if !s.trim().is_empty() => Ok(format!("The owner answered: {s}")),
                Some(Value::Array(a)) => {
                    let picked: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
                    Ok(format!("The owner picked: {}", if picked.is_empty() { "nothing".into() } else { picked.join(", ") }))
                }
                _ => Err("the owner did not answer".into()),
            }
        }
        .boxed()
    }
}

pub struct SessionSearch {
    pub store: Arc<Mutex<Store>>,
}

impl Tool for SessionSearch {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "session_search",
            "Search the owner's earlier chats by keywords. Returns matching snippets with chat titles and dates.",
            json!({
                "type": "object",
                "properties": { "query": { "type": "string", "description": "Keywords" } },
                "required": ["query"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let hits = self.store.lock().unwrap().search_messages(arg(&args, "query")?, 10).map_err(|e| e.to_string())?;
            if hits.is_empty() {
                return Ok("No earlier messages match.".into());
            }
            Ok(hits
                .iter()
                .map(|h| format!("- \"{}\" (chat {}, {}): {}", h.conversation_title, h.conversation_id, day(h.created_at), h.snippet))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        .boxed()
    }
}

/// `YYYY-MM-DD` (UTC) from epoch milliseconds.
fn day(ms: i64) -> String {
    // Civil-from-days (Howard Hinnant), to avoid a date dependency for one label.
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn day_formats_utc_dates() {
        assert_eq!(super::day(0), "1970-01-01");
        assert_eq!(super::day(1_764_547_200_000), "2025-12-01");
    }
}
