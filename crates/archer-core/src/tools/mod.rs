//! Tools the model can call. Each tool is a JSON-Schema spec plus an async
//! function from arguments to text. Permission is per group: a disabled
//! group's tools are never offered to the model.

pub mod files;
pub mod notes;
pub mod web;

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::llm::ToolSpec;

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
    ("web", "Fetch public web pages"),
];

pub struct ToolConfig {
    /// Group ids from [`GROUPS`].
    pub enabled: Vec<String>,
    pub approved_folders: Vec<PathBuf>,
    pub notes_dir: PathBuf,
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
    pub fn new(config: &ToolConfig) -> Self {
        let on = |group: &str| config.enabled.iter().any(|g| g == group);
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
        }
        Self { tools: tools.into_iter().map(|t| (t.spec(), t)).collect() }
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
