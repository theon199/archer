//! Chat commands: history from the store, agent progress streamed over a Tauri channel.

use std::collections::HashMap;
use std::sync::Mutex;

use archer_core::agent::{AgentEvent, run_agent};
use archer_core::config::{self, Settings};
use archer_core::llm::{ChatClient, Message};
use archer_core::tools::Registry;
use archer_core::store::{Conversation, Store, StoredMessage};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tokio::sync::oneshot;

use crate::{config_dir, notes_dir};

pub struct ChatState {
    pub store: Mutex<Store>,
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
    let tools = Registry::new(&settings.tool_config(notes_dir(&app)?));

    let history: Vec<_> = {
        let store = state.store.lock().unwrap();
        if regenerate {
            db(store.truncate_after_last_user(conversation_id))?;
        }
        db(store.messages(conversation_id))?.iter().map(StoredMessage::to_message).collect()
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
