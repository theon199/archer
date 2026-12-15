mod background;
mod chat;
mod mcp;
mod memory;
mod pane;
mod preview;
mod voice;
mod wake;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use archer_core::config::{self, Settings};
use archer_core::llm::ChatClient;
use archer_core::store::Store;
use archer_core::tools::available_groups;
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
    has_vision_key: bool,
    has_xai_key: bool,
    has_speech_key: bool,
    has_brave_key: bool,
    /// Every web search backend: (id, label).
    search_backend_list: &'static [(&'static str, &'static str)],
    /// One-click cloud endpoints: (id, name, base URL, suggested model).
    cloud_presets: &'static [(&'static str, &'static str, &'static str, &'static str)],
    /// Every tool group, for the toggles: (id, label).
    tool_groups: Vec<(&'static str, &'static str)>,
    notes_dir: PathBuf,
    /// Ids of fallback endpoints that have a key stored.
    fallback_keys: Vec<String>,
    hook_events: &'static [&'static str],
    /// Where an optional `PERSONA.md` is read from, and whether it exists.
    persona_file: PathBuf,
    has_persona_file: bool,
    skills_dir: PathBuf,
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
    /// Key for the separate vision endpoint; same convention as `api_key`.
    #[serde(default)]
    vision_key: Option<String>,
    /// Same convention as `api_key`.
    #[serde(default)]
    xai_key: Option<String>,
    #[serde(default)]
    speech_key: Option<String>,
    #[serde(default)]
    brave_key: Option<String>,
    /// Fallback endpoint id to key; same convention as `api_key` per entry.
    #[serde(default)]
    fallback_keys: HashMap<String, String>,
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

pub(crate) fn skills_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("skills"))
}

pub(crate) fn notes_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("notes"))
}

fn view(app: &AppHandle, settings: Settings) -> Result<SettingsView, String> {
    let mut fallback_keys = Vec::new();
    for f in &settings.fallback_endpoints {
        if config::load_endpoint_key(&f.id)?.is_some() {
            fallback_keys.push(f.id.clone());
        }
    }
    let persona_file = config_dir(app)?.join("PERSONA.md");
    Ok(SettingsView {
        settings,
        has_api_key: config::load_api_key()?.is_some(),
        has_tavily_key: config::load_tavily_key()?.is_some(),
        has_vision_key: config::load_vision_key()?.is_some(),
        has_xai_key: config::load_secret(config::XAI_USER)?.is_some(),
        has_speech_key: config::load_secret(config::SPEECH_USER)?.is_some(),
        has_brave_key: config::load_secret(config::BRAVE_USER)?.is_some(),
        search_backend_list: archer_core::tools::search::BACKENDS,
        cloud_presets: config::CLOUD_PRESETS,
        tool_groups: available_groups(),
        notes_dir: notes_dir(app)?,
        fallback_keys,
        hook_events: archer_core::hooks::EVENTS,
        has_persona_file: persona_file.is_file(),
        persona_file,
        skills_dir: skills_dir(app)?,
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
    if let Some(key) = &input.vision_key {
        config::store_vision_key(key)?;
    }
    if let Some(key) = &input.xai_key {
        config::store_secret(config::XAI_USER, key)?;
    }
    if let Some(key) = &input.speech_key {
        config::store_secret(config::SPEECH_USER, key)?;
    }
    if let Some(key) = &input.brave_key {
        config::store_secret(config::BRAVE_USER, key)?;
    }
    for (id, key) in &input.fallback_keys {
        if settings.fallback_endpoints.iter().any(|f| f.id == *id) {
            config::store_endpoint_key(id, key)?;
        }
    }
    // Keys of removed fallbacks don't linger in the keychain.
    let old = Settings::load(&config_dir(&app)?).unwrap_or_default();
    for f in old.fallback_endpoints.iter().filter(|f| !settings.fallback_endpoints.iter().any(|n| n.id == f.id)) {
        let _ = config::store_endpoint_key(&f.id, "");
    }
    settings.save(&config_dir(&app)?).map_err(|e| format!("could not save settings: {e}"))?;
    mcp::apply(&app, settings.enabled_tools.iter().any(|t| t == "mcp"), &settings.mcp_servers);
    let old_wake = (old.wake_word, &old.wake_word_model, old.wake_word_threshold);
    if old_wake != (settings.wake_word, &settings.wake_word_model, settings.wake_word_threshold) {
        wake::apply(&app, &settings);
    }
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
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init());
    // App Store builds update through the store.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build()).plugin(tauri_plugin_process::init());
    builder
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let store = Store::open(&dir.join("archer.db"))?;
            let checkpoints = dir.join("checkpoints");
            archer_core::checkpoint::prune(&checkpoints, archer_core::checkpoint::MAX_AGE);
            app.manage(Arc::new(pane::Panes::default()));
            app.manage(preview::PreviewState::default());
            let store = Arc::new(Mutex::new(store));
            app.manage(chat::ChatState {
                checkpoints,
                store: store.clone(),
                active: Mutex::new(HashMap::new()),
                pending: Default::default(),
                processes: Arc::new(ProcessManager::default()),
                prompts: Default::default(),
                activity: Default::default(),
                computer_allowed: Default::default(),
            });
            memory::start(app.handle().clone(), store.clone());
            let runner = Arc::new(background::DesktopRunner { app: app.handle().clone() });
            app.manage(archer_core::subagents::Subagents::new(store, runner));
            background::start_scheduler(app.handle().clone());
            background::start_dreamer(app.handle().clone());
            app.manage(mcp::McpState::default());
            app.manage(Arc::new(archer_core::tools::browser::Browser::new(dir.join("browser-profile"), dir.join("captures"))));
            // A broken settings file shouldn't stop the app; Settings will show the error.
            app.manage(wake::WakeState::default());
            if let Ok(settings) = Settings::load(&config_dir(app.handle())?) {
                mcp::apply(app.handle(), settings.enabled_tools.iter().any(|t| t == "mcp"), &settings.mcp_servers);
                wake::apply(app.handle(), &settings);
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
            memory::save_fact,
            memory::memory_history,
            memory::memory_source,
            memory::merge_memories,
            memory::memory_badge,
            memory::learning_status,
            memory::consolidate_now,
            memory::rate_memory,
            memory::memory_preferences,
            memory::set_memory_preferences,
            memory::temporary_memory,
            memory::set_temporary_memory,
            memory::memories_used,
            memory::learning_receipts,
            memory::import_memories,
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
            chat::capture_screen,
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
            chat::set_persona,
            background::subagent_list,
            background::subagent_status,
            background::subagent_stop,
            background::subagent_message,
            background::background_prompts,
            background::list_schedules,
            background::save_schedule,
            background::delete_schedule,
            background::run_schedule_now,
            background::preview_schedule,
            background::list_skills,
            background::save_skill,
            background::delete_skill,
            background::set_skill_enabled,
            background::export_chats,
            background::list_dreams,
            background::dream_now,
            background::answer_dream,
            chat::set_mode,
            chat::coding_status,
            chat::computer_permissions,
            chat::open_privacy_pane,
            voice::voice_status,
            voice::transcribe,
            voice::speak,
            wake::wake_status,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Archer")
        .run(|app, event| {
            // Background commands must not outlive the app.
            if let RunEvent::Exit = event {
                app.state::<chat::ChatState>().processes.kill_all();
                app.state::<Arc<pane::Panes>>().kill_all();
                app.state::<Arc<archer_core::tools::browser::Browser>>().shutdown();
                wake::stop(app);
            }
        });
}
