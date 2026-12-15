//! Commands for the memory library and low-priority background work.
use crate::chat::{ChatState, check_folder, db, load_settings};
use archer_core::{
    config, embedding, learning,
    llm::{ChatClient, Role},
    memory_runtime::{self, Usage},
    store::{MemoryDraft, MemoryStatus, Store, now},
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State};

#[tauri::command]
pub fn save_fact(
    state: State<ChatState>,
    id: Option<i64>,
    draft: MemoryDraft,
    approve: bool,
) -> Result<(), String> {
    if draft.content.trim().is_empty() || draft.content.chars().count() > 500 {
        return Err("Use 1 to 500 characters for a memory.".into());
    }
    let store = state.store.lock().unwrap();
    let status = if approve {
        MemoryStatus::Active
    } else {
        MemoryStatus::Pending
    };
    if let Some(id) = id {
        if !db(store.edit_fact(id, &draft, status))? {
            return Err("Memory no longer available.".into());
        }
    } else {
        db(store.save_fact(&draft, status))?;
    }
    Ok(())
}

#[tauri::command]
pub fn memory_history(state: State<ChatState>, id: i64) -> Result<Vec<String>, String> {
    db(state.store.lock().unwrap().memory_history(id))
}
#[tauri::command]
pub fn memory_source(state: State<ChatState>, id: i64) -> Result<Option<String>, String> {
    db(state.store.lock().unwrap().memory_source_text(id))
}
#[tauri::command]
pub fn merge_memories(state: State<ChatState>, keep: i64, remove: i64) -> Result<(), String> {
    if !db(state.store.lock().unwrap().merge_memories(keep, remove))? {
        return Err("Choose two current memories in the same workspace.".into());
    }
    Ok(())
}
#[tauri::command]
pub fn memory_badge(state: State<ChatState>) -> Result<i64, String> {
    db(state.store.lock().unwrap().memory_badge())
}
#[tauri::command]
pub fn memory_preferences(state: State<ChatState>) -> Result<bool, String> {
    db(state.store.lock().unwrap().approval_only())
}
#[tauri::command]
pub fn set_memory_preferences(state: State<ChatState>, approval_only: bool) -> Result<(), String> {
    db(state.store.lock().unwrap().set_approval_only(approval_only))
}
#[tauri::command]
pub fn temporary_memory(state: State<ChatState>, conversation_id: i64) -> Result<bool, String> {
    db(state.store.lock().unwrap().memory_paused(conversation_id))
}
#[tauri::command]
pub fn set_temporary_memory(
    state: State<ChatState>,
    conversation_id: i64,
    temporary: bool,
) -> Result<(), String> {
    db(state
        .store
        .lock()
        .unwrap()
        .pause_memory(conversation_id, temporary))
}
#[tauri::command]
pub fn learning_receipts(
    state: State<ChatState>,
    conversation_id: i64,
) -> Result<std::collections::HashMap<i64, String>, String> {
    db(state.store.lock().unwrap().learning_receipts(conversation_id))
}
#[tauri::command]
pub fn memories_used(state: State<ChatState>, conversation_id: i64) -> Result<Vec<Usage>, String> {
    db(state.store.lock().unwrap().usage(conversation_id))
}
#[tauri::command]
pub async fn import_memories(
    app: AppHandle,
    state: State<'_, ChatState>,
    conversation_id: i64,
) -> Result<usize, String> {
    let settings = load_settings(&app)?;
    if settings.model.is_empty() {
        return Err("Choose a model in Settings before importing.".into());
    }
    let client = ChatClient::new(settings.endpoint(config::load_api_key()?));
    let (conversation, messages) = {
        let store = state.store.lock().unwrap();
        let c = db(store.conversation(conversation_id))?.ok_or("Chat no longer available")?;
        if c.kind != "chat" || db(store.memory_paused(c.id))? {
            return Err("Choose a personal chat with memory enabled.".into());
        }
        (c, db(store.messages(conversation_id))?)
    };
    let scope = conversation
        .working_folder
        .as_deref()
        .map(|p| check_folder(&settings, p))
        .transpose()?;
    let eligible: Vec<_> = {
        let store = state.store.lock().unwrap();
        messages
            .into_iter()
            .filter(|m| m.role == Role::User && !store.excluded(m.id).unwrap_or(true))
            .map(|m| {
                (
                    m.id,
                    m.content
                        .split("\n\n<attachment ref=")
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_owned(),
                )
            })
            .filter(|(_, text)| learning::candidate(text))
            .collect()
    };
    let mut total = 0;
    for chunk in eligible.chunks(10) {
        let _permit = LEARN.acquire().await.map_err(|e| e.to_string())?;
        total += learning::consolidate(
            state.store.clone(),
            &client,
            chunk,
            scope.as_deref().and_then(|p| p.to_str()),
            true,
        )
        .await?;
        let _ = app.emit("memory-updated", ());
    }
    Ok(total)
}

#[tauri::command]
pub fn learning_status(
    state: State<ChatState>,
) -> Result<archer_core::consolidation::LearningStatus, String> {
    db(state.store.lock().unwrap().learning_status())
}
#[tauri::command]
pub fn consolidate_now(app: AppHandle, state: State<ChatState>) -> Result<(), String> {
    let settings = load_settings(&app)?;
    if !settings.enabled_tools.iter().any(|g| g == "memory") || settings.model.is_empty() {
        return Err("Choose a model and enable memory in Settings.".into());
    }
    let store = state.store.lock().unwrap();
    db(store.flush_learning())?;
    if db(store.learning_status())?.queued > 0
        && db(store.next_batch(now(), &settings.base_url))?.is_none()
    {
        return Err("Switch back to the original model endpoint to process these messages.".into());
    }
    WAKE.notify_one();
    Ok(())
}

#[tauri::command]
pub fn rate_memory(state: State<ChatState>, id: i64, rating: i64) -> Result<(), String> {
    db(state.store.lock().unwrap().rate_memory(id, rating))
}

// Imports, Dreams and automatic consolidation share one background slot.
pub(crate) static LEARN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub fn enqueue(
    app: &AppHandle,
    store: &Arc<Mutex<Store>>,
    id: i64,
    scope: Option<&str>,
    url: &str,
) {
    let result = store.lock().unwrap().queue_turn(id, scope, url, now());
    match result {
        Ok(true) => {
            let _ = app.emit("memory-updated", ());
        }
        Ok(false) => (),
        Err(_) => eprintln!("Memory queue unavailable. Chat was saved."),
    }
    WAKE.notify_one();
}

async fn process(app: &AppHandle) -> Result<bool, String> {
    let state = app.state::<ChatState>();
    if !state.active.lock().unwrap().is_empty()
        || !db(state.store.lock().unwrap().ready_learning(now()))?
    {
        return Ok(false);
    }
    let Ok(_permit) = LEARN.try_acquire() else {
        return Ok(false);
    };
    let settings = load_settings(app)?;
    if settings.model.is_empty() || !settings.enabled_tools.iter().any(|g| g == "memory") {
        return Ok(false);
    }
    let Some(batch) = db(state
        .store
        .lock()
        .unwrap()
        .next_batch(now(), &settings.base_url))?
    else {
        return Ok(false);
    };
    let result = async {
        // If approval of a workspace is revoked, don't turn its backlog into personal facts.
        if let Some(dir) = &batch.scope {
            if check_folder(&settings, dir)?.to_str() != Some(dir.as_str()) {
                return Err("Folder changed".to_owned());
            }
        }
        let client = ChatClient::new(settings.endpoint(config::load_api_key()?));
        learning::consolidate(
            state.store.clone(),
            &client,
            &batch.turns,
            batch.scope.as_deref(),
            batch.review,
        )
        .await
    }
    .await;
    db(state
        .store
        .lock()
        .unwrap()
        .finish_batch(&batch, result.is_ok(), now()))?;
    let _ = app.emit("memory-updated", ());
    Ok(true)
}

async fn drain(app: AppHandle) {
    loop {
        // A new owner turn takes priority over processing another background batch.
        tokio::time::sleep(Duration::from_millis(350)).await;
        if !process(&app).await.unwrap_or(false) {
            let _ = tokio::time::timeout(Duration::from_secs(10), WAKE.notified()).await;
        }
    }
}

pub fn start(app: AppHandle, store: Arc<Mutex<Store>>) {
    tauri::async_runtime::spawn(drain(app.clone()));
    if let Ok(dir) = app.path().resource_dir() {
        embedding::configure(dir.join("embeddings"));
    }
    tauri::async_runtime::spawn(async move {
        loop {
            let idle = app.state::<ChatState>().active.lock().unwrap().is_empty();
            let mut delay = 5;
            if idle {
                let db = store.clone();
                if let Ok(Ok(16)) =
                    tokio::task::spawn_blocking(move || memory_runtime::index_batch(&db)).await
                {
                    delay = 1;
                }
            }
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }
    });
}
