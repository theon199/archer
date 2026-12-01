//! Chat commands: history from the store, agent progress streamed over a Tauri channel.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use archer_core::agent::{AgentEvent, run_agent};
use archer_core::config::{self, Settings};
use archer_core::llm::{ChatClient, Message};
use archer_core::store::{Conversation, JournalEntry, Memory, MemoryStatus, Store, StoredMessage};
use archer_core::tools::Registry;
use archer_core::tools::memory::system_message;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tokio::sync::oneshot;

use crate::mcp::McpState;
use crate::{config_dir, notes_dir};

pub struct ChatState {
    /// Shared with the `remember` tool, which writes while a turn runs.
    pub store: Arc<Mutex<Store>>,
    /// Running replies by client-chosen request id; sending stops one.
    pub active: Mutex<HashMap<String, oneshot::Sender<()>>>,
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

/// Saves the user's message, starting a conversation when `conversation_id` is absent.
#[tauri::command]
pub fn send_message(state: State<ChatState>, conversation_id: Option<i64>, content: String) -> Result<Sent, String> {
    let content = content.trim();
    if content.is_empty() {
        return Err("message is empty".into());
    }
    let store = state.store.lock().unwrap();
    let conversation = match conversation_id {
        Some(id) => db(store.conversations())?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or("conversation no longer exists")?,
        None => db(store.create_conversation(content))?,
    };
    let message = db(store.add_message(conversation.id, &Message::user(content), ""))?;
    Ok(Sent { conversation, message })
}

/// Runs the agent on the conversation so far, streaming progress. With
/// `regenerate`, the previous reply (including its tool rounds) is replaced.
#[tauri::command]
pub async fn generate(
    app: AppHandle,
    state: State<'_, ChatState>,
    mcp: State<'_, McpState>,
    request_id: String,
    conversation_id: i64,
    regenerate: bool,
    on_event: Channel<AgentEvent>,
) -> Result<TurnResult, String> {
    let settings = Settings::load(&config_dir(&app)?).map_err(|e| format!("could not read settings: {e}"))?;
    if settings.model.is_empty() {
        return Err("Choose a model in Settings first.".into());
    }
    let client = ChatClient::new(settings.endpoint(config::load_api_key()?));
    let mut tool_config = settings.tool_config(notes_dir(&app)?);
    tool_config.tavily_key = config::load_tavily_key()?;
    tool_config.memory_store = Some(state.store.clone());
    let mcp_tools = if tool_config.enabled("mcp") { mcp.hub().tools() } else { vec![] };
    let tools = Registry::new(&tool_config, mcp_tools);

    let history: Vec<_> = {
        let store = state.store.lock().unwrap();
        if regenerate {
            db(store.truncate_after_last_user(conversation_id))?;
        }
        // Approved memories ride along as a system message; the model never sees pending ones.
        let system = system_message(&db(store.active_memories())?);
        system.into_iter().chain(db(store.messages(conversation_id))?.iter().map(StoredMessage::to_message)).collect()
    };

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
