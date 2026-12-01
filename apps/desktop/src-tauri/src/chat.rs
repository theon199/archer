//! Chat commands: history from the store, replies streamed over a Tauri channel.

use std::collections::HashMap;
use std::sync::Mutex;

use archer_core::chat::run_turn;
use archer_core::config::{self, Settings};
use archer_core::llm::{ChatClient, Delta, Role};
use archer_core::store::{Conversation, Store, StoredMessage};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tokio::sync::oneshot;

use crate::config_dir;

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
    /// `None` when the model produced nothing (stopped early or failed).
    message: Option<StoredMessage>,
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
    let message = db(store.add_message(conversation.id, Role::User, content, ""))?;
    Ok(Sent { conversation, message })
}

/// Streams the assistant's reply to the conversation so far. With
/// `regenerate`, the previous assistant reply is replaced.
#[tauri::command]
pub async fn generate(
    app: AppHandle,
    state: State<'_, ChatState>,
    request_id: String,
    conversation_id: i64,
    regenerate: bool,
    on_delta: Channel<Delta>,
) -> Result<TurnResult, String> {
    let settings = Settings::load(&config_dir(&app)?).map_err(|e| format!("could not read settings: {e}"))?;
    if settings.model.is_empty() {
        return Err("Choose a model in Settings first.".into());
    }
    let client = ChatClient::new(settings.endpoint(config::load_api_key()?));

    let history: Vec<_> = {
        let store = state.store.lock().unwrap();
        if regenerate {
            db(store.delete_last_assistant(conversation_id))?;
        }
        db(store.messages(conversation_id))?.iter().map(StoredMessage::to_message).collect()
    };

    let (stop_tx, stop_rx) = oneshot::channel();
    state.active.lock().unwrap().insert(request_id.clone(), stop_tx);
    let cancel = async {
        let _ = stop_rx.await;
    };
    // A closed channel means the window went away; the turn still finishes and saves.
    let outcome = run_turn(&client, &history, cancel, |d| {
        let _ = on_delta.send(d.clone());
    })
    .await;
    state.active.lock().unwrap().remove(&request_id);

    let message = if outcome.is_empty() {
        None
    } else {
        let store = state.store.lock().unwrap();
        Some(db(store.add_message(conversation_id, Role::Assistant, &outcome.content, &outcome.reasoning))?)
    };
    Ok(TurnResult { message, error: outcome.error, stopped: outcome.stopped })
}

#[tauri::command]
pub fn stop_generation(state: State<ChatState>, request_id: String) {
    if let Some(tx) = state.active.lock().unwrap().remove(&request_id) {
        let _ = tx.send(());
    }
}
