//! Tools the model can call. Each tool is a JSON-Schema spec plus an async
//! function from arguments to text. Permission is per group: a disabled
//! group's tools are never offered to the model.

pub mod files;
pub mod memory;
pub mod notes;
pub mod web;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::llm::ToolSpec;
use crate::store::Store;

/// Ok is shown to the model as the result; Err as an error message it can react to.
pub type ToolResult = Result<String, String>;

pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult>;
}

/// Permission groups as shown in Settings: (id, label).
pub const GROUPS: &[(&str, &str)] = &[
    ("files", "Read files in approved folders"),
    ("notes", "Create and search notes"),
    ("web", "Search the web and fetch public pages"),
    ("memory", "Suggest memories (you approve each one)"),
    ("mcp", "Use tools from MCP servers"),
];

pub struct ToolConfig {
    /// Group ids from [`GROUPS`].
    pub enabled: Vec<String>,
    pub approved_folders: Vec<PathBuf>,
    pub notes_dir: PathBuf,
    /// Enables `web_search` when set.
    pub tavily_key: Option<String>,
    /// Enables `remember` when set.
    pub memory_store: Option<Arc<Mutex<Store>>>,
}

impl ToolConfig {
    pub fn enabled(&self, group: &str) -> bool {
        self.enabled.iter().any(|g| g == group)
    }
}

/// Results longer than this are cut so one tool call can't flood the context.
const MAX_OUTPUT_CHARS: usize = 16_000;

pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
}

pub struct Registry {
    tools: Vec<(ToolSpec, Box<dyn Tool>)>,
}

impl Registry {
    /// `extra` are tools from outside the built-in set (MCP); the caller
    /// decides whether they are allowed.
    pub fn new(config: &ToolConfig, extra: Vec<Box<dyn Tool>>) -> Self {
        let on = |group: &str| config.enabled(group);
        let mut tools: Vec<Box<dyn Tool>> = Vec::new();
        if on("files") {
            let roots = Arc::new(files::canonical_roots(&config.approved_folders));
            tools.push(Box::new(files::ListFiles { roots: roots.clone() }));
            tools.push(Box::new(files::ReadFile { roots }));
        }
        if on("notes") {
            tools.push(Box::new(notes::CreateNote { dir: config.notes_dir.clone() }));
            tools.push(Box::new(notes::SearchNotes { dir: config.notes_dir.clone() }));
        }
        if on("web") {
            tools.push(Box::new(web::WebFetch));
            if let Some(key) = config.tavily_key.clone() {
                tools.push(Box::new(web::WebSearch { api_key: key, endpoint: web::TAVILY_URL.into() }));
            }
        }
        if let (true, Some(store)) = (on("memory"), &config.memory_store) {
            tools.push(Box::new(memory::Remember { store: store.clone() }));
        }
        tools.extend(extra);
        // First wins on a name clash, so a server can't shadow a built-in tool.
        let mut seen = std::collections::HashSet::new();
        Self {
            tools: tools.into_iter().map(|t| (t.spec(), t)).filter(|(s, _)| seen.insert(s.function.name.clone())).collect(),
        }
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools.iter().map(|(s, _)| s.clone()).collect()
    }

    /// Never fails: bad names and arguments come back as error text for the model.
    pub async fn call(&self, name: &str, arguments: &str) -> ToolOutput {
        let Some((_, tool)) = self.tools.iter().find(|(s, _)| s.function.name == name) else {
            return error(format!("unknown or disabled tool: {name}"));
        };
        let args = if arguments.trim().is_empty() { Ok(Value::Object(Default::default())) } else { serde_json::from_str(arguments) };
        let args = match args {
            Ok(v) => v,
            Err(e) => return error(format!("arguments are not valid JSON: {e}")),
        };
        match tool.call(args).await {
            Ok(text) => ToolOutput { text: truncate(text), is_error: false },
            Err(e) => error(e),
        }
    }
}

fn error(text: String) -> ToolOutput {
    ToolOutput { text, is_error: true }
}

fn truncate(text: String) -> String {
    match text.char_indices().nth(MAX_OUTPUT_CHARS) {
        Some((cut, _)) => format!("{}\n\n[truncated: output exceeded {MAX_OUTPUT_CHARS} characters]", &text[..cut]),
        None => text,
    }
}

/// Pull a required string argument.
fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("missing string argument `{key}`"))
}
