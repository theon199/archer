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

/// What goes into the system prompt besides the fixed introduction.
#[derive(Default)]
pub struct PromptContext<'a> {
    pub about_me: &'a str,
    pub memories: &'a [String],
    pub working_folder: Option<&'a std::path::Path>,
    /// (path, content) of project instruction files.
    pub context_files: &'a [(std::path::PathBuf, String)],
    /// `PERSONA.md` from the app config folder.
    pub persona_file: &'a str,
    /// The chosen persona's prompt block.
    pub persona: Option<&'a str>,
    /// Enabled skills as (name, description).
    pub skills: &'a [(String, String)],
    /// Extra framing for chats the app started (subagents, scheduled runs).
    pub role_note: Option<&'a str>,
}

/// The system message for a turn: who the owner is, approved memories, and
/// the working folder with its instruction files.
pub fn system_message(ctx: &PromptContext) -> Message {
    // ponytail: date only, so the prompt stays the same (and cacheable) all day.
    let mut text = format!(
        "You are Archer, the owner's private assistant, running on their own computer. Today is {}.",
        chrono::Local::now().format("%A, %B %-d, %Y")
    );
    for block in [Some(ctx.persona_file), ctx.persona].into_iter().flatten().map(str::trim).filter(|b| !b.is_empty()) {
        text.push_str(&format!("\n\n{block}"));
    }
    if let Some(note) = ctx.role_note {
        text.push_str(&format!("\n\n{note}"));
    }
    let about = ctx.about_me.trim();
    if !about.is_empty() {
        text.push_str(&format!("\n\nAbout the owner, in their own words:\n{about}"));
    }
    if !ctx.memories.is_empty() {
        let list: String = ctx.memories.iter().map(|m| format!("- {m}\n")).collect();
        text.push_str(&format!("\n\nThings the owner has asked you to remember:\n{list}"));
    }
    if let Some(dir) = ctx.working_folder {
        text.push_str(&format!(
            "\n\nThis chat's working folder is {}. Relative paths and commands refer to it.",
            dir.display()
        ));
    }
    for (path, content) in ctx.context_files {
        text.push_str(&format!("\n\nProject instructions from {}:\n{}", path.display(), content.trim()));
    }
    if !ctx.skills.is_empty() {
        let list: String = ctx.skills.iter().map(|(n, d)| format!("- {n}: {d}\n")).collect();
        text.push_str(&format!(
            "\n\nSkills the owner keeps (load one with skill_view before following it):\n{list}"
        ));
    }
    Message::system(text)
}
