mod chat;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use archer_core::config::{self, Settings};
use archer_core::llm::ChatClient;
use archer_core::store::Store;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

/// What the UI sees. The key itself never leaves Rust; only whether one is stored.
#[derive(Serialize)]
struct SettingsView {
    base_url: String,
    model: String,
    has_api_key: bool,
}

/// `api_key`: absent keeps the stored key, empty string removes it.
#[derive(Deserialize)]
struct SettingsInput {
    base_url: String,
    model: String,
    api_key: Option<String>,
}

#[derive(Serialize)]
struct ConnectionReport {
    models: Vec<String>,
    /// `None` when no model is entered yet.
    model_found: Option<bool>,
}

pub(crate) fn config_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_config_dir().map_err(|e| e.to_string())
}

fn view(settings: Settings) -> Result<SettingsView, String> {
    Ok(SettingsView {
        has_api_key: config::load_api_key()?.is_some(),
        base_url: settings.base_url,
        model: settings.model,
    })
}

#[tauri::command]
fn get_settings(app: AppHandle) -> Result<SettingsView, String> {
    view(Settings::load(&config_dir(&app)?).map_err(|e| format!("could not read settings: {e}"))?)
}

#[tauri::command]
fn save_settings(app: AppHandle, input: SettingsInput) -> Result<SettingsView, String> {
    let settings = Settings { base_url: input.base_url, model: input.model }.normalized()?;
    if let Some(key) = &input.api_key {
        config::store_api_key(key)?;
    }
    settings.save(&config_dir(&app)?).map_err(|e| format!("could not save settings: {e}"))?;
    view(settings)
}

/// Checks the values in the form, saved or not.
#[tauri::command]
async fn test_connection(input: SettingsInput) -> Result<ConnectionReport, String> {
    let settings = Settings { base_url: input.base_url, model: input.model }.normalized()?;
    let api_key = match input.api_key {
        Some(k) => Some(k).filter(|k| !k.trim().is_empty()),
        None => config::load_api_key()?,
    };
    let models = ChatClient::new(settings.endpoint(api_key)).list_models().await.map_err(|e| e.to_string())?;
    let model_found = (!settings.model.is_empty()).then(|| models.contains(&settings.model));
    Ok(ConnectionReport { models, model_found })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let store = Store::open(&dir.join("archer.db"))?;
            app.manage(chat::ChatState { store: Mutex::new(store), active: Mutex::new(HashMap::new()) });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            test_connection,
            chat::list_conversations,
            chat::get_messages,
            chat::delete_conversation,
            chat::send_message,
            chat::generate,
            chat::stop_generation,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Archer");
}
