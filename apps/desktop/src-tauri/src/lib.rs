mod chat;
mod mcp;
mod pane;
mod preview;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use archer_core::config::{self, Settings};
use archer_core::llm::ChatClient;
use archer_core::store::Store;
use archer_core::tools::GROUPS;
use archer_core::tools::terminal::ProcessManager;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, RunEvent};

/// What the UI sees. The key itself never leaves Rust; only whether one is stored.
#[derive(Serialize)]
struct SettingsView {
    #[serde(flatten)]
    settings: Settings,
    has_api_key: bool,
    has_tavily_key: bool,
    /// Every tool group, for the toggles: (id, label).
    tool_groups: &'static [(&'static str, &'static str)],
    notes_dir: PathBuf,
}

/// `api_key`: absent keeps the stored key, empty string removes it.
#[derive(Deserialize)]
struct SettingsInput {
    #[serde(flatten)]
    settings: Settings,
    api_key: Option<String>,
    /// Same convention as `api_key`.
    #[serde(default)]
    tavily_key: Option<String>,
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

pub(crate) fn notes_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("notes"))
}

fn view(app: &AppHandle, settings: Settings) -> Result<SettingsView, String> {
    Ok(SettingsView {
        settings,
        has_api_key: config::load_api_key()?.is_some(),
        has_tavily_key: config::load_tavily_key()?.is_some(),
        tool_groups: GROUPS,
        notes_dir: notes_dir(app)?,
    })
}

#[tauri::command]
fn get_settings(app: AppHandle) -> Result<SettingsView, String> {
    let settings = Settings::load(&config_dir(&app)?).map_err(|e| format!("could not read settings: {e}"))?;
    view(&app, settings)
}

#[tauri::command]
fn save_settings(app: AppHandle, input: SettingsInput) -> Result<SettingsView, String> {
    let settings = input.settings.normalized()?;
    if let Some(key) = &input.api_key {
        config::store_api_key(key)?;
    }
    if let Some(key) = &input.tavily_key {
        config::store_tavily_key(key)?;
    }
    settings.save(&config_dir(&app)?).map_err(|e| format!("could not save settings: {e}"))?;
    mcp::apply(&app, settings.enabled_tools.iter().any(|t| t == "mcp"), &settings.mcp_servers);
    view(&app, settings)
}

/// Checks the values in the form, saved or not.
#[tauri::command]
async fn test_connection(input: SettingsInput) -> Result<ConnectionReport, String> {
    let settings = input.settings.normalized()?;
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
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let store = Store::open(&dir.join("archer.db"))?;
            let checkpoints = dir.join("checkpoints");
            archer_core::checkpoint::prune(&checkpoints, archer_core::checkpoint::MAX_AGE);
            app.manage(Arc::new(pane::Panes::default()));
            app.manage(preview::PreviewState::default());
            app.manage(chat::ChatState {
                checkpoints,
                store: Arc::new(Mutex::new(store)),
                active: Mutex::new(HashMap::new()),
                pending: Default::default(),
                processes: Arc::new(ProcessManager::default()),
            });
            app.manage(mcp::McpState::default());
            // A broken settings file shouldn't stop the app; Settings will show the error.
            if let Ok(settings) = Settings::load(&config_dir(app.handle())?) {
                mcp::apply(app.handle(), settings.enabled_tools.iter().any(|t| t == "mcp"), &settings.mcp_servers);
            }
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
            chat::list_memories,
            chat::add_memory,
            chat::update_memory,
            chat::delete_memory,
            chat::journal,
            chat::set_working_folder,
            chat::context_files,
            chat::get_todos,
            chat::respond,
            chat::complete_path,
            chat::search_messages,
            chat::decisions,
            chat::list_checkpoints,
            chat::rollback_turn,
            chat::git_summary,
            chat::git_diff,
            chat::list_models,
            chat::set_model,
            pane::pane_list,
            pane::shell_open,
            pane::shell_write,
            pane::shell_resize,
            pane::shell_snapshot,
            pane::shell_kill,
            pane::process_output,
            pane::process_kill,
            preview::preview_open,
            preview::preview_close,
            preview::preview_current,
            preview::preview_reload,
            preview::preview_bounds,
            mcp::mcp_status,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Archer")
        .run(|app, event| {
            // Background commands must not outlive the app.
            if let RunEvent::Exit = event {
                app.state::<chat::ChatState>().processes.kill_all();
                app.state::<Arc<pane::Panes>>().kill_all();
            }
        });
}
