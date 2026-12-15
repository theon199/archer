//! Tools the model can call. Each tool is a JSON-Schema spec plus an async
//! function from arguments to text. Permission is per group: a disabled
//! group's tools are never offered to the model.

pub mod browser;
pub mod code;
#[cfg(not(target_os = "ios"))]
pub mod computer;
pub mod files;
pub mod git;
pub mod memory;
pub mod notes;
pub mod safety;
pub mod search;
pub mod session;
pub mod terminal;
pub mod vision;
pub mod voice;
pub mod web;
pub mod xsearch;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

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
    ("files", "Read and search files in approved folders; create, edit, move, copy and delete them in writable folders; read git status, diffs and logs"),
    ("terminal", "Run commands and scripts, read the terminal pane and use the preview pane (you approve each command)"),
    ("notes", "Create and search notes"),
    ("web", "Search the web and fetch public pages"),
    ("memory", "Learn from your messages and search saved memories"),
    ("history", "Search past chats"),
    ("mcp", "Use tools from MCP servers"),
    ("browser", "Drive a local Chrome, Chromium, Brave or Edge (you approve submit or purchase clicks and scripts)"),
    ("vision", "Look at images with the vision model and capture the screen (you approve each capture)"),
    ("voice", "Save speech to audio files with text_to_speech (needs spoken replies set up below)"),
    ("computer", "Control the mouse, keyboard and apps on this computer (you approve each action; off until you turn it on)"),
];

/// Groups that need other programs or a desktop, which the iPhone app can't run.
/// Files needs approved folders, which iOS has no way to pick.
pub const DESKTOP_ONLY: &[&str] = &["files", "terminal", "browser", "computer"];

/// The groups this build can offer.
pub fn available_groups() -> Vec<(&'static str, &'static str)> {
    let ios = cfg!(target_os = "ios");
    GROUPS
        .iter()
        .filter(|(id, _)| !(ios && DESKTOP_ONLY.contains(id)))
        // iOS can't capture the screen, so vision is images only there.
        .map(|&(id, label)| (id, if ios && id == "vision" { "Look at images with the vision model" } else { label }))
        .collect()
}

/// Groups that start off on a new install: they act outside the app.
pub const DEFAULT_OFF: &[&str] = &["computer"];

#[derive(Default)]
pub struct ToolConfig {
    /// Group ids from [`GROUPS`].
    pub enabled: Vec<String>,
    /// Readable folders.
    pub approved_folders: Vec<PathBuf>,
    /// Folders `write_file` and `patch` may change. Also readable.
    pub writable_folders: Vec<PathBuf>,
    pub allowed_commands: Vec<safety::AllowRule>,
    pub denied_patterns: Vec<String>,
    pub notes_dir: PathBuf,
    /// Search backends that are set up (keys, SearXNG URL); the browser is added here when its group is on.
    pub search: search::Available,
    /// Backend ids for `web_search`, in the order to try them (see `search::BACKENDS`).
    pub search_order: Vec<String>,
    /// Enables `remember`, `session_search`, `todo` and the decision journal.
    pub store: Option<Arc<Mutex<Store>>>,
    /// Shows approvals and questions to the owner. Without one, anything that
    /// needs approval is refused and `clarify` is not offered.
    pub host: Option<Arc<dyn safety::Host>>,
    pub conversation_id: Option<i64>,
    /// Default folder for `terminal`.
    pub working_folder: Option<PathBuf>,
    /// Where "Always allow" rules are saved.
    pub settings_dir: Option<PathBuf>,
    pub processes: Option<Arc<terminal::ProcessManager>>,
    /// Snapshots files before this turn's first change to each.
    pub checkpoint: Option<Arc<crate::checkpoint::Checkpoint>>,
    /// Shell commands run before and after each tool call.
    pub hooks: Vec<crate::hooks::Hook>,
    /// Enables `skill_view` (and `skill_manage` with a host).
    pub skills_dir: Option<PathBuf>,
    pub disabled_skills: Vec<String>,
    /// Enables `delegate_task`. Left out for subagents, so they can't start their own.
    pub subagents: Option<Arc<crate::subagents::Subagents>>,
    /// Enables the `schedule` tool (with a store and a host).
    pub runner: Option<Arc<dyn crate::subagents::Runner>>,
    /// Enables the browser tools (with the `browser` group).
    pub browser: Option<Arc<browser::Browser>>,
    pub browser_settings: browser::BrowserSettings,
    /// Enables `vision_analyze`: the main client when the model accepts images, or a separate vision endpoint.
    pub vision_client: Option<crate::llm::ChatClient>,
    /// Where screenshots are saved. Enables `screenshot` (with a host).
    pub captures_dir: Option<PathBuf>,
    /// Coding harness: a tight toolset (no scripts, skills or questions) and,
    /// with `auto_write_root`, edits inside the project apply without a card.
    pub coding: bool,
    pub auto_write_root: Option<PathBuf>,
    /// Coding mode with Docker running: terminal commands in the project run in a container.
    pub sandbox: Option<terminal::Sandbox>,
    /// Enables `text_to_speech` (with the `voice` group), saving into the folder.
    pub tts: Option<(voice::Tts, PathBuf)>,
    /// Enables `x_search` (with the `web` group): xAI key and model.
    pub xai: Option<(String, String)>,
    /// Enables the `computer` group's tools.
    #[cfg(not(target_os = "ios"))]
    pub computer: Option<Arc<dyn computer::Driver>>,
    /// Chats where desktop control was allowed for the rest of the chat.
    pub computer_allowed: Arc<Mutex<std::collections::HashSet<i64>>>,
    /// How much file changes, commands and scripts ask first.
    pub permission_mode: safety::PermissionMode,
}

impl ToolConfig {
    pub fn enabled(&self, group: &str) -> bool {
        !(cfg!(target_os = "ios") && DESKTOP_ONLY.contains(&group)) && self.enabled.iter().any(|g| g == group)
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
    hooks: Vec<crate::hooks::Hook>,
    store: Option<Arc<Mutex<Store>>>,
    conversation_id: Option<i64>,
    working_folder: Option<PathBuf>,
}

impl Registry {
    /// `extra` are tools from outside the built-in set (MCP); the caller
    /// decides whether they are allowed.
    pub fn new(config: &ToolConfig, extra: Vec<Box<dyn Tool>>) -> Self {
        let on = |group: &str| config.enabled(group);
        let mut tools: Vec<Box<dyn Tool>> = Vec::new();
        let readable: Vec<PathBuf> = config.approved_folders.iter().chain(&config.writable_folders).cloned().collect();
        let roots = Arc::new(files::canonical_roots(&readable));
        let writable = Arc::new(files::canonical_roots(&config.writable_folders));
        let guard = Arc::new(safety::Guard {
            denied: config.denied_patterns.clone(),
            allowed: Mutex::new(config.allowed_commands.clone()),
            host: config.host.clone(),
            store: config.store.clone(),
            conversation_id: config.conversation_id,
            settings_dir: config.settings_dir.clone(),
            checkpoint: config.checkpoint.clone(),
            auto_write_root: config.auto_write_root.clone(),
            mode: config.permission_mode,
        });
        if let Some(dir) = &config.skills_dir {
            if !crate::skills::index(dir, &config.disabled_skills).is_empty() {
                tools.push(Box::new(crate::skills::SkillView { dir: dir.clone(), disabled: config.disabled_skills.clone() }));
            }
            if config.host.is_some() {
                tools.push(Box::new(crate::skills::SkillManage { dir: dir.clone(), guard: guard.clone() }));
            }
        }
        if let (Some(agents), Some(id)) = (&config.subagents, config.conversation_id) {
            tools.push(Box::new(crate::subagents::DelegateTask {
                agents: agents.clone(),
                parent_id: id,
                groups: config.enabled.clone(),
                roots: roots.clone(),
            }));
        }
        if let (Some(runner), Some(store), Some(_)) = (&config.runner, &config.store, &config.host) {
            tools.push(Box::new(crate::schedule::ScheduleTool {
                store: store.clone(),
                runner: runner.clone(),
                guard: guard.clone(),
                skills_dir: config.skills_dir.clone().unwrap_or_default(),
                disabled_skills: config.disabled_skills.clone(),
            }));
        }
        if on("files") {
            tools.push(Box::new(files::ListFiles { roots: roots.clone() }));
            tools.push(Box::new(files::ReadFile { roots: roots.clone() }));
            tools.push(Box::new(files::SearchFiles { roots: roots.clone() }));
            tools.push(Box::new(files::WriteFile { roots: writable.clone(), guard: guard.clone() }));
            tools.push(Box::new(files::Patch { roots: writable.clone(), guard: guard.clone() }));
            tools.push(Box::new(files::DeletePath { roots: writable.clone(), guard: guard.clone() }));
            tools.push(Box::new(files::MovePath { roots: writable.clone(), guard: guard.clone() }));
            tools.push(Box::new(files::CopyPath { read: roots.clone(), write: writable.clone(), guard: guard.clone() }));
            tools.push(Box::new(files::MakeFolder { roots: writable, guard: guard.clone() }));
            for kind in [git::Kind::Status, git::Kind::Diff, git::Kind::Log] {
                tools.push(Box::new(git::Git { kind, roots: roots.clone(), working_folder: config.working_folder.clone() }));
            }
        }
        if on("terminal") {
            if let Some((program, lang)) = code::detect().filter(|_| !config.coding) {
                // The script sees the same read-only tools the model has.
                let mut helpers: Vec<Box<dyn Tool>> = Vec::new();
                if on("files") {
                    helpers.push(Box::new(files::ListFiles { roots: roots.clone() }));
                    helpers.push(Box::new(files::ReadFile { roots: roots.clone() }));
                    helpers.push(Box::new(files::SearchFiles { roots: roots.clone() }));
                    for kind in [git::Kind::Status, git::Kind::Diff, git::Kind::Log] {
                        helpers.push(Box::new(git::Git { kind, roots: roots.clone(), working_folder: config.working_folder.clone() }));
                    }
                }
                tools.push(Box::new(code::ExecuteCode { program, lang, guard: guard.clone(), helpers: Arc::new(helpers) }));
            }
            tools.push(Box::new(terminal::Terminal {
                roots: roots.clone(),
                guard: guard.clone(),
                working_folder: config.working_folder.clone(),
                processes: config.processes.clone(),
                sandbox: config.sandbox.clone(),
            }));
            if let Some(pm) = &config.processes {
                tools.push(Box::new(terminal::Process { processes: pm.clone() }));
            }
        }
        if on("browser") {
            if let Some(b) = &config.browser {
                for kind in browser::KINDS {
                    tools.push(Box::new(browser::BrowserTool { kind, browser: b.clone(), settings: config.browser_settings.clone(), guard: guard.clone() }));
                }
            }
        }
        if on("vision") {
            if let (Some(client), Some(dir)) = (&config.vision_client, &config.captures_dir) {
                tools.push(Box::new(vision::VisionAnalyze {
                    client: client.clone(),
                    roots: roots.clone(),
                    captures_dir: dir.clone(),
                    store: config.store.clone(),
                    conversation_id: config.conversation_id,
                }));
            }
            // ponytail: iOS apps can't capture the screen; photos come in through the composer.
            if let (Some(_), Some(dir), false) = (&config.host, &config.captures_dir, cfg!(target_os = "ios")) {
                tools.push(Box::new(vision::Screenshot { guard: guard.clone(), captures_dir: dir.clone() }));
            }
        }
        if on("voice") {
            if let Some((tts, dir)) = &config.tts {
                tools.push(Box::new(voice::TextToSpeech { tts: tts.clone(), dir: dir.clone() }));
            }
        }
        #[cfg(not(target_os = "ios"))]
        if on("computer") {
            if let (Some(driver), Some(dir), Some(_)) = (&config.computer, &config.captures_dir, &config.host) {
                for kind in computer::KINDS {
                    tools.push(Box::new(computer::ComputerTool {
                        kind,
                        guard: guard.clone(),
                        captures_dir: dir.clone(),
                        allowed_chats: config.computer_allowed.clone(),
                        conversation_id: config.conversation_id,
                        driver: driver.clone(),
                    }));
                }
            }
        }
        if on("notes") {
            tools.push(Box::new(notes::CreateNote { dir: config.notes_dir.clone() }));
            tools.push(Box::new(notes::SearchNotes { dir: config.notes_dir.clone() }));
        }
        if on("web") {
            let browser = config.browser.clone().filter(|_| on("browser")).map(|b| (b, config.browser_settings.clone()));
            tools.push(Box::new(web::WebFetch { browser: browser.clone() }));
            let available = search::Available { browser, ..config.search.clone() };
            let backends = search::backends(&config.search_order, &available);
            if !backends.is_empty() {
                tools.push(Box::new(search::WebSearch { backends }));
            }
            if let Some((key, model)) = config.xai.clone() {
                tools.push(Box::new(xsearch::XSearch { api_key: key, model, endpoint: xsearch::XAI_URL.into() }));
            }
        }
        if let Some(store) = &config.store {
            if on("memory") {
                tools.push(Box::new(memory::Remember { store: store.clone() }));
            }
            if on("history") {
                tools.push(Box::new(session::SessionSearch { store: store.clone() }));
            }
            // Todo and clarify only touch this chat and the owner, so they need no permission group.
            if let Some(id) = config.conversation_id {
                tools.push(Box::new(session::Todo { store: store.clone(), conversation_id: id, host: config.host.clone() }));
            }
        }
        if let Some(host) = config.host.as_ref().filter(|_| !config.coding) {
            tools.push(Box::new(session::Clarify { host: host.clone() }));
        }
        tools.extend(extra);
        // First wins on a name clash, so a server can't shadow a built-in tool.
        let mut seen = std::collections::HashSet::new();
        Self {
            tools: tools.into_iter().map(|t| (t.spec(), t)).filter(|(s, _)| seen.insert(s.function.name.clone())).collect(),
            hooks: config.hooks.clone(),
            store: config.store.clone(),
            conversation_id: config.conversation_id,
            working_folder: config.working_folder.clone(),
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
        let cwd = self.working_folder.as_deref();
        let payload = |event: &str| json!({ "event": event, "conversation_id": self.conversation_id, "tool": name, "arguments": args });
        if let Err(reason) = crate::hooks::run(&self.hooks, "before_tool", &payload("before_tool"), cwd).await {
            if let Some(store) = &self.store {
                let _ = store.lock().unwrap().add_decision(self.conversation_id, name, &args.to_string(), &format!("blocked by hook: {reason}"));
            }
            return error(format!("blocked by the owner's before_tool hook: {reason}"));
        }
        let out = match tool.call(args.clone()).await {
            Ok(text) => ToolOutput { text: truncate(text), is_error: false },
            Err(e) => error(e),
        };
        if self.hooks.iter().any(|h| h.event == "after_tool") {
            let mut p = payload("after_tool");
            p["result"] = Value::String(out.text.chars().take(4000).collect());
            p["is_error"] = Value::Bool(out.is_error);
            // ponytail: after_tool hooks observe; their exit status is ignored.
            let _ = crate::hooks::run(&self.hooks, "after_tool", &p, cwd).await;
        }
        out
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
pub fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| format!("missing string argument `{key}`"))
}
