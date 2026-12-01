//! Chat commands: history from the store, agent progress streamed over a Tauri channel.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use archer_core::agent::{AgentEvent, run_agent};
use archer_core::checkpoint::{self, Checkpoint, TurnSummary};
use archer_core::config::{self, Settings};
use archer_core::context;
use archer_core::llm::{ChatClient, Message, Role};
use archer_core::store::{Conversation, Decision, JournalEntry, Memory, MemoryStatus, SearchHit, Store, StoredMessage};
use archer_core::tools::files::{canonical_roots, resolve};
use archer_core::tools::memory::{PromptContext, system_message};
use archer_core::tools::safety::Host;
use archer_core::tools::session::TodoItem;
use archer_core::tools::terminal::ProcessManager;
use archer_core::tools::{Registry, git};
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::Value;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tokio::sync::oneshot;

use crate::mcp::McpState;
use crate::pane::{Panes, ReadTerminal};
use crate::preview;
use crate::{config_dir, notes_dir};

type Pending = Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>;

pub struct ChatState {
    /// Shared with tools that write while a turn runs (`remember`, `todo`, the decision journal).
    pub store: Arc<Mutex<Store>>,
    /// Running replies by client-chosen request id; sending stops one.
    pub active: Mutex<HashMap<String, oneshot::Sender<()>>>,
    /// Approvals and questions waiting for the owner, by prompt id.
    pub pending: Pending,
    /// Background commands; killed when the app quits.
    pub processes: Arc<ProcessManager>,
    /// Per-turn file checkpoints, in the app data folder.
    pub checkpoints: PathBuf,
}

/// Sends prompts to the chat window over the turn's channel and waits for `respond`.
struct WindowHost {
    channel: Channel<AgentEvent>,
    pending: Pending,
}

impl Host for WindowHost {
    fn ask(&self, id: &str, event: AgentEvent) -> BoxFuture<'static, Option<Value>> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.to_string(), tx);
        let sent = self.channel.send(event).is_ok();
        let (pending, id) = (self.pending.clone(), id.to_string());
        Box::pin(async move {
            let answer = if sent { rx.await.ok() } else { None };
            pending.lock().unwrap().remove(&id);
            answer
        })
    }

    fn notify(&self, event: AgentEvent) {
        let _ = self.channel.send(event);
    }
}

/// Approved and writable folders, resolved. These bound every path the UI or model gives.
fn read_roots(settings: &Settings) -> Vec<PathBuf> {
    let all: Vec<PathBuf> = settings.approved_folders.iter().chain(&settings.writable_folders).cloned().collect();
    canonical_roots(&all)
}

fn load_settings(app: &AppHandle) -> Result<Settings, String> {
    Settings::load(&config_dir(app)?).map_err(|e| format!("could not read settings: {e}"))
}

/// A working folder must be an existing folder inside the approved ones.
fn check_folder(settings: &Settings, folder: &str) -> Result<PathBuf, String> {
    let dir = resolve(&read_roots(settings), folder)?;
    if dir.is_dir() { Ok(dir) } else { Err(format!("{folder} is not a folder")) }
}

#[derive(Serialize)]
pub struct Sent {
    conversation: Conversation,
    message: StoredMessage,
}

#[derive(Serialize)]
pub struct TurnResult {
    /// Everything the turn saved: assistant messages, tool calls, tool results.
    messages: Vec<StoredMessage>,
    error: Option<String>,
    stopped: bool,
}

fn db<T>(r: archer_core::store::Result<T>) -> Result<T, String> {
    r.map_err(|e| format!("history database error: {e}"))
}

#[tauri::command]
pub fn list_conversations(state: State<ChatState>) -> Result<Vec<Conversation>, String> {
    db(state.store.lock().unwrap().conversations())
}

#[tauri::command]
pub fn get_messages(state: State<ChatState>, conversation_id: i64) -> Result<Vec<StoredMessage>, String> {
    db(state.store.lock().unwrap().messages(conversation_id))
}

#[tauri::command]
pub fn delete_conversation(state: State<ChatState>, conversation_id: i64) -> Result<(), String> {
    db(state.store.lock().unwrap().delete_conversation(conversation_id))
}

/// Saves the user's message with its `@` references attached, starting a
/// conversation (in `working_folder`) when `conversation_id` is absent.
#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, ChatState>,
    conversation_id: Option<i64>,
    content: String,
    working_folder: Option<String>,
) -> Result<Sent, String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("message is empty".into());
    }
    let settings = load_settings(&app)?;
    let existing = match conversation_id {
        Some(id) => Some(
            db(state.store.lock().unwrap().conversations())?.into_iter().find(|c| c.id == id).ok_or("conversation no longer exists")?,
        ),
        None => None,
    };
    let chosen = existing.as_ref().map_or(working_folder.clone(), |c| c.working_folder.clone()).filter(|f| !f.is_empty());
    let folder = match &chosen {
        Some(f) => Some(check_folder(&settings, f)?),
        None => None,
    };
    let full = context::expand_refs(content, &read_roots(&settings), folder.as_deref()).await?;

    let store = state.store.lock().unwrap();
    let conversation = match existing {
        Some(c) => c,
        None => {
            let mut c = db(store.create_conversation(content))?;
            // Saved as chosen (it matches the Settings entry); checked again on every use.
            if let Some(f) = chosen {
                db(store.set_working_folder(c.id, Some(&f)))?;
                c.working_folder = Some(f);
            }
            c
        }
    };
    let message = db(store.add_message(conversation.id, &Message::user(full), ""))?;
    Ok(Sent { conversation, message })
}

#[tauri::command]
pub fn set_working_folder(
    app: AppHandle,
    state: State<ChatState>,
    conversation_id: i64,
    folder: Option<String>,
) -> Result<Conversation, String> {
    let folder = folder.filter(|f| !f.is_empty());
    if let Some(f) = &folder {
        check_folder(&load_settings(&app)?, f)?;
    }
    let store = state.store.lock().unwrap();
    db(store.set_working_folder(conversation_id, folder.as_deref()))?;
    db(store.conversations())?.into_iter().find(|c| c.id == conversation_id).ok_or_else(|| "conversation no longer exists".into())
}

#[tauri::command]
pub fn context_files(app: AppHandle, folder: String) -> Result<Vec<String>, String> {
    let settings = load_settings(&app)?;
    let dir = check_folder(&settings, &folder)?;
    Ok(context::load_context_files(&dir, &read_roots(&settings)).into_iter().map(|(p, _)| p.display().to_string()).collect())
}

#[tauri::command]
pub fn get_todos(state: State<ChatState>, conversation_id: i64) -> Result<Vec<TodoItem>, String> {
    db(state.store.lock().unwrap().todos(conversation_id))
}

/// Answers an approval or question. Unknown ids (already answered, turn over) are ignored.
#[tauri::command]
pub fn respond(state: State<ChatState>, id: String, value: Value) {
    if let Some(tx) = state.pending.lock().unwrap().remove(&id) {
        let _ = tx.send(value);
    }
}

#[tauri::command]
pub fn complete_path(app: AppHandle, working_folder: Option<String>, prefix: String) -> Result<Vec<String>, String> {
    let settings = load_settings(&app)?;
    let folder = working_folder.and_then(|f| check_folder(&settings, &f).ok());
    Ok(context::complete_path(&read_roots(&settings), folder.as_deref(), &prefix))
}

#[tauri::command]
pub fn search_messages(state: State<ChatState>, query: String) -> Result<Vec<SearchHit>, String> {
    db(state.store.lock().unwrap().search_messages(&query, 30))
}

#[tauri::command]
pub fn decisions(state: State<ChatState>, limit: Option<usize>) -> Result<Vec<Decision>, String> {
    db(state.store.lock().unwrap().decisions(limit.unwrap_or(200).min(1000)))
}

/// Runs the agent on the conversation so far, streaming progress. With
/// `regenerate`, the previous reply (including its tool rounds) is replaced.
#[tauri::command]
pub async fn generate(
    app: AppHandle,
    state: State<'_, ChatState>,
    mcp: State<'_, McpState>,
    panes: State<'_, Arc<Panes>>,
    request_id: String,
    conversation_id: i64,
    regenerate: bool,
    on_event: Channel<AgentEvent>,
) -> Result<TurnResult, String> {
    let settings = load_settings(&app)?;
    if settings.model.is_empty() {
        return Err("Choose a model in Settings first.".into());
    }
    let client = ChatClient::new(settings.endpoint(config::load_api_key()?));
    let roots = read_roots(&settings);
    let conversation = db(state.store.lock().unwrap().conversations())?
        .into_iter()
        .find(|c| c.id == conversation_id)
        .ok_or("conversation no longer exists")?;
    // A folder removed from Settings since is quietly dropped rather than failing the turn.
    let folder = conversation.working_folder.as_deref().and_then(|f| check_folder(&settings, f).ok());
    let context_files = folder.as_deref().map(|f| context::load_context_files(f, &roots)).unwrap_or_default();

    let mut tool_config = settings.tool_config(notes_dir(&app)?);
    tool_config.tavily_key = config::load_tavily_key()?;
    tool_config.store = Some(state.store.clone());
    tool_config.host = Some(Arc::new(WindowHost { channel: on_event.clone(), pending: state.pending.clone() }));
    tool_config.conversation_id = Some(conversation_id);
    tool_config.working_folder = folder.clone();
    tool_config.settings_dir = Some(config_dir(&app)?);
    tool_config.processes = Some(state.processes.clone());
    let mut extra = if tool_config.enabled("mcp") { mcp.hub().tools() } else { vec![] };
    if tool_config.enabled("terminal") {
        let roots = Arc::new(roots.clone());
        extra.push(Box::new(ReadTerminal { panes: panes.inner().clone(), processes: state.processes.clone() }));
        for kind in [preview::Kind::Open, preview::Kind::Close, preview::Kind::Read] {
            extra.push(Box::new(preview::Preview { kind, app: app.clone(), roots: roots.clone() }));
        }
    }

    let history: Vec<_> = {
        let store = state.store.lock().unwrap();
        if regenerate {
            db(store.truncate_after_last_user(conversation_id))?;
        }
        let saved = db(store.messages(conversation_id))?;
        // Files this turn changes are snapshotted under the user message it answers.
        let user_message_id = saved.iter().rev().find(|m| m.role == Role::User).map_or(0, |m| m.id);
        tool_config.checkpoint = Some(Arc::new(Checkpoint::new(&state.checkpoints, conversation_id, user_message_id)));
        // Approved memories ride along in the system message; the model never sees pending ones.
        let memories = db(store.active_memories())?;
        let system = system_message(&PromptContext {
            about_me: &settings.about_me,
            memories: &memories,
            working_folder: folder.as_deref(),
            context_files: &context_files,
        });
        std::iter::once(system).chain(saved.iter().map(StoredMessage::to_message)).collect()
    };
    let tools = Registry::new(&tool_config, extra);

    let (stop_tx, stop_rx) = oneshot::channel();
    state.active.lock().unwrap().insert(request_id.clone(), stop_tx);
    let cancel = async {
        let _ = stop_rx.await;
    };
    // A closed channel means the window went away; the turn still finishes and saves.
    let outcome = run_agent(&client, &tools, history, cancel, |e| {
        let _ = on_event.send(e);
    })
    .await;
    state.active.lock().unwrap().remove(&request_id);
    // Prompts dropped by Stop never got an answer; forget them.
    state.pending.lock().unwrap().retain(|_, tx| !tx.is_closed());

    // ponytail: saved once the turn ends; a crash mid-turn loses that turn only.
    let store = state.store.lock().unwrap();
    let messages = outcome
        .messages
        .iter()
        .map(|p| db(store.add_message(conversation_id, &p.message, &p.reasoning)))
        .collect::<Result<_, _>>()?;
    Ok(TurnResult { messages, error: outcome.error, stopped: outcome.stopped })
}

#[tauri::command]
pub fn stop_generation(state: State<ChatState>, request_id: String) {
    if let Some(tx) = state.active.lock().unwrap().remove(&request_id) {
        let _ = tx.send(());
    }
}

#[tauri::command]
pub fn list_memories(state: State<ChatState>) -> Result<Vec<Memory>, String> {
    db(state.store.lock().unwrap().memories())
}

/// Memories the user writes themselves are active straight away.
#[tauri::command]
pub fn add_memory(state: State<ChatState>, content: String) -> Result<Memory, String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("memory is empty".into());
    }
    db(state.store.lock().unwrap().add_memory(content, MemoryStatus::Active))
}

/// Edit and/or approve.
#[tauri::command]
pub fn update_memory(state: State<ChatState>, id: i64, content: String, status: MemoryStatus) -> Result<(), String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("memory is empty".into());
    }
    match db(state.store.lock().unwrap().update_memory(id, content, status))? {
        true => Ok(()),
        false => Err("that memory no longer exists".into()),
    }
}

#[tauri::command]
pub fn delete_memory(state: State<ChatState>, id: i64) -> Result<(), String> {
    db(state.store.lock().unwrap().delete_memory(id))
}

#[tauri::command]
pub fn journal(state: State<ChatState>, limit: Option<usize>) -> Result<Vec<JournalEntry>, String> {
    db(state.store.lock().unwrap().journal(limit.unwrap_or(200).min(1000)))
}

#[tauri::command]
pub fn list_checkpoints(state: State<ChatState>, conversation_id: i64) -> Vec<TurnSummary> {
    checkpoint::list(&state.checkpoints, conversation_id)
}

/// Restores the files a turn changed; without `turn_id`, the latest turn that changed any.
#[tauri::command]
pub fn rollback_turn(state: State<ChatState>, conversation_id: i64, turn_id: Option<String>) -> Result<Vec<String>, String> {
    let id = match turn_id {
        Some(id) => id,
        None => checkpoint::latest(&state.checkpoints, conversation_id).ok_or("no file changes in this chat to roll back")?,
    };
    let restored = checkpoint::rollback(&state.checkpoints, conversation_id, &id)?;
    let _ = state.store.lock().unwrap().add_decision(Some(conversation_id), "rollback", &restored.join(", "), "rolled back by the owner");
    Ok(restored)
}

/// Branch and dirty-file count for the header; `None` when the folder is not a git repo.
#[tauri::command]
pub async fn git_summary(app: AppHandle, folder: String) -> Result<Option<git::Summary>, String> {
    let dir = check_folder(&load_settings(&app)?, &folder)?;
    Ok(git::summary(&dir).await)
}

/// Uncommitted changes in the working folder, for `/diff`.
#[tauri::command]
pub async fn git_diff(app: AppHandle, folder: String) -> Result<String, String> {
    let dir = check_folder(&load_settings(&app)?, &folder)?;
    let mut out = git::diff(&dir, None).await?;
    let status = git::parse_status(&git::git(&dir, &["status", "--porcelain=v1"]).await?);
    let untracked: Vec<_> = status.files.iter().filter(|(c, _)| c == "??").map(|(_, p)| p.as_str()).collect();
    if !untracked.is_empty() {
        out.push_str(&format!("\nUntracked files:\n{}\n", untracked.join("\n")));
    }
    Ok(out)
}

#[tauri::command]
pub async fn list_models(app: AppHandle) -> Result<Vec<String>, String> {
    let settings = load_settings(&app)?;
    ChatClient::new(settings.endpoint(config::load_api_key()?)).list_models().await.map_err(|e| e.to_string())
}

/// Switches the model for the next turns (the `/model` command).
#[tauri::command]
pub fn set_model(app: AppHandle, model: String) -> Result<(), String> {
    let model = model.trim();
    if model.is_empty() {
        return Err("model is empty".into());
    }
    let dir = config_dir(&app)?;
    let mut settings = load_settings(&app)?;
    settings.model = model.to_string();
    settings.save(&dir).map_err(|e| format!("could not save settings: {e}"))
}
