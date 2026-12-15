//! Turns that run without a chat window waiting on them (subagents and
//! scheduled tasks), plus the Schedules, Skills and export commands.
//! Background turns go through `chat::run_turn` like any chat; only the
//! host that shows approvals differs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use archer_core::agent::AgentEvent;
use archer_core::config::Settings;
use archer_core::store::{Schedule, now};
use archer_core::subagents::{ChildStatus, Runner, Subagents, TurnEnd};
use archer_core::tools::safety::{Host, PREAPPROVED};
use archer_core::{dream, export, schedule, skills};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::oneshot;

use crate::chat::{ChatState, check_folder, db, load_settings, run_turn};
use archer_core::config;
use archer_core::store::Dream;
use crate::{config_dir, skills_dir};

/// Open prompts from background turns: prompt id to (conversation, event).
pub type Prompts = Arc<Mutex<HashMap<String, (i64, AgentEvent)>>>;

/// Shows a subagent's approvals and questions wherever its parent chat or its
/// own chat is open (the UI polls `background_prompts`), and waits for
/// `respond` exactly as a chat window would.
struct BackgroundHost {
    conversation_id: i64,
    state_pending: Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>,
    prompts: Prompts,
}

impl Host for BackgroundHost {
    fn ask(&self, id: &str, event: AgentEvent) -> BoxFuture<'static, Option<Value>> {
        let (tx, rx) = oneshot::channel();
        self.state_pending.lock().unwrap().insert(id.to_string(), tx);
        self.prompts.lock().unwrap().insert(id.to_string(), (self.conversation_id, event));
        let (pending, prompts, id) = (self.state_pending.clone(), self.prompts.clone(), id.to_string());
        async move {
            // Dropping this future (the turn was stopped) leaves the entries; `forget` below cleans up.
            let answer = rx.await.ok();
            pending.lock().unwrap().remove(&id);
            prompts.lock().unwrap().remove(&id);
            answer
        }
        .boxed()
    }

    fn notify(&self, _event: AgentEvent) {}
}

/// A scheduled run has nobody to ask: approval kinds the owner pre-approved
/// for the task answer `preapproved` (journaled as such); everything else,
/// questions included, gets no answer and is refused by the usual guard.
struct ScheduledHost {
    preapproved: Vec<String>,
}

impl Host for ScheduledHost {
    fn ask(&self, _id: &str, event: AgentEvent) -> BoxFuture<'static, Option<Value>> {
        let answer = match event {
            AgentEvent::Approval { request, .. } if self.preapproved.iter().any(|k| k == request.kind) => Some(Value::from(PREAPPROVED)),
            _ => None,
        };
        async move { answer }.boxed()
    }

    fn notify(&self, _event: AgentEvent) {}
}

/// One-line summary of what a background turn is doing, for its card.
fn activity_line(event: &AgentEvent) -> Option<String> {
    match event {
        AgentEvent::ToolCall { call } => Some(format!("Using {}", call.function.name)),
        AgentEvent::Content { .. } => Some("Writing the answer".into()),
        AgentEvent::Reasoning { .. } => Some("Thinking".into()),
        AgentEvent::Approval { .. } => Some("Waiting for your approval".into()),
        AgentEvent::Question { .. } => Some("Waiting for your answer".into()),
        AgentEvent::Notice { text } => Some(text.clone()),
        _ => None,
    }
}

pub struct DesktopRunner {
    pub app: AppHandle,
}

impl Runner for DesktopRunner {
    fn run_turn(&self, conversation_id: i64, cancel: BoxFuture<'static, ()>) -> BoxFuture<'static, TurnEnd> {
        let app = self.app.clone();
        async move {
            let state = app.state::<ChatState>();
            let kind = state.store.lock().unwrap().conversation(conversation_id).ok().flatten();
            let host: Arc<dyn Host> = match kind {
                Some(c) if c.kind == "scheduled" => Arc::new(ScheduledHost { preapproved: c.preapproved }),
                _ => Arc::new(BackgroundHost {
                    conversation_id,
                    state_pending: state.pending.clone(),
                    prompts: state.prompts.clone(),
                }),
            };
            let activity = state.activity.clone();
            let result = run_turn(&app, conversation_id, false, Some(host), cancel, |e| {
                if let Some(line) = activity_line(&e) {
                    activity.lock().unwrap().insert(conversation_id, line);
                }
            })
            .await;
            activity.lock().unwrap().remove(&conversation_id);
            // Prompts a stopped turn left unanswered.
            let pending = state.pending.clone();
            state.prompts.lock().unwrap().retain(|id, (c, _)| *c != conversation_id || pending.lock().unwrap().contains_key(id));
            match result {
                Ok(r) => TurnEnd { error: r.error, stopped: r.stopped },
                Err(e) => TurnEnd { error: Some(e), stopped: false },
            }
        }
        .boxed()
    }

    fn schedule_finished(&self, s: &Schedule, _conversation_id: i64, end: &TurnEnd) {
        if !s.notify {
            return;
        }
        let body = match (&end.error, end.stopped) {
            (_, true) => "Stopped.".to_string(),
            (Some(e), _) => format!("Failed: {e}"),
            (None, false) => "Finished. Open Archer to read the result.".to_string(),
        };
        let _ = self.app.notification().builder().title(format!("Archer: {}", s.name)).body(body).show();
    }
}

/// Runs due tasks every 20 seconds while the app is open. The first check
/// happens right away, so runs missed while the app was closed go once now.
pub fn start_scheduler(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            let state = app.state::<ChatState>();
            for task in schedule::take_due(&state.store, now()) {
                spawn_task(&app, task);
            }
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        }
    });
}

/// Checks every 10 minutes whether the left brain should dream (see `dream::due`).
pub fn start_dreamer(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(600)).await;
            let due = dream::due_now(&app.state::<ChatState>().store.lock().unwrap());
            if due && app.state::<ChatState>().active.lock().unwrap().is_empty() {
                // ponytail: a failed dream waits for the next night; the error is only visible via Dream now.
                let _ = dream_once(&app).await;
            }
        }
    });
}

async fn dream_once(app: &AppHandle) -> Result<usize, String> {
    let _permit = crate::memory::LEARN.acquire().await.map_err(|e| e.to_string())?;
    let settings = load_settings(app)?;
    if settings.model.is_empty() {
        return Err("Choose a model in Settings first.".into());
    }
    let client = settings.client(config::load_api_key()?)?;
    dream::run(&app.state::<ChatState>().store, &client).await
}

#[derive(Serialize)]
pub struct DreamsView {
    dreams: Vec<Dream>,
    last_dream: i64,
    min_memories: usize,
}

#[tauri::command]
pub fn list_dreams(state: State<ChatState>) -> Result<DreamsView, String> {
    let store = state.store.lock().unwrap();
    Ok(DreamsView { dreams: db(store.dreams())?, last_dream: db(store.last_dream())?, min_memories: dream::MIN_MEMORIES })
}

/// Dream right away, whatever the hour or memory count. Returns how many new dreams came back.
#[tauri::command]
pub async fn dream_now(app: AppHandle) -> Result<usize, String> {
    dream_once(&app).await
}

/// kept or dismissed for any dream; confirmed (saved as a memory) or rejected for a guess.
#[tauri::command]
pub fn answer_dream(state: State<ChatState>, id: i64, status: String) -> Result<(), String> {
    match db(state.store.lock().unwrap().answer_dream(id, &status))? {
        true => Ok(()),
        false => Err("that dream no longer exists".into()),
    }
}

fn spawn_task(app: &AppHandle, task: Schedule) {
    let state = app.state::<ChatState>();
    let disabled = load_settings(app).map(|s| s.disabled_skills).unwrap_or_default();
    let (Ok(dir), store) = (skills_dir(app), state.store.clone()) else { return };
    let runner: Arc<dyn Runner> = Arc::new(DesktopRunner { app: app.clone() });
    tauri::async_runtime::spawn(schedule::run_task(store, runner, task, dir, disabled));
}

#[derive(Serialize)]
pub struct PromptView {
    id: String,
    event: AgentEvent,
}

#[derive(Serialize)]
pub struct SubagentView {
    #[serde(flatten)]
    status: ChildStatus,
    activity: Option<String>,
    prompts: Vec<PromptView>,
}

fn prompts_for(state: &ChatState, conversation_id: i64) -> Vec<PromptView> {
    let mut out: Vec<PromptView> = state
        .prompts
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, (c, _))| *c == conversation_id)
        .map(|(id, (_, e))| PromptView { id: id.clone(), event: e.clone() })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// The subagents a chat started, with live status and any prompts waiting on the owner.
#[tauri::command]
pub fn subagent_list(state: State<ChatState>, agents: State<Arc<Subagents>>, parent_id: i64) -> Vec<SubagentView> {
    agents
        .list(parent_id)
        .into_iter()
        .map(|status| SubagentView {
            activity: state.activity.lock().unwrap().get(&status.id).cloned(),
            prompts: prompts_for(&state, status.id),
            status,
        })
        .collect()
}

/// Status of one subagent chat, for its own chat view.
#[tauri::command]
pub fn subagent_status(state: State<ChatState>, agents: State<Arc<Subagents>>, id: i64) -> Result<SubagentView, String> {
    let status = agents.status(id)?;
    Ok(SubagentView { activity: state.activity.lock().unwrap().get(&id).cloned(), prompts: prompts_for(&state, id), status })
}

#[tauri::command]
pub fn subagent_stop(agents: State<Arc<Subagents>>, id: i64) -> Result<(), String> {
    agents.stop(id)
}

/// The owner steers a subagent from its chat.
#[tauri::command]
pub fn subagent_message(agents: State<Arc<Subagents>>, id: i64, text: String) -> Result<String, String> {
    agents.inner().message(id, &text)
}

#[tauri::command]
pub fn list_schedules(state: State<ChatState>) -> Result<Vec<Schedule>, String> {
    db(state.store.lock().unwrap().schedules())
}

/// Creates (id 0) or updates a task from the Schedules page. Only the owner
/// can set pre-approvals; the `schedule` tool never does.
#[tauri::command]
pub fn save_schedule(app: AppHandle, state: State<ChatState>, task: Schedule) -> Result<Schedule, String> {
    let settings = load_settings(&app)?;
    let mut task = schedule::prepare(task, now())?;
    if let Some(f) = task.working_folder.as_deref().filter(|f| !f.is_empty()) {
        check_folder(&settings, f)?;
    } else {
        task.working_folder = None;
    }
    if let Some(k) = &task.skill {
        skills::load(&skills_dir(&app)?, k, &settings.disabled_skills)?;
    }
    db(state.store.lock().unwrap().save_schedule(&task))
}

#[tauri::command]
pub fn delete_schedule(state: State<ChatState>, id: i64) -> Result<(), String> {
    db(state.store.lock().unwrap().delete_schedule(id)).map(drop)
}

#[tauri::command]
pub fn run_schedule_now(app: AppHandle, state: State<ChatState>, id: i64) -> Result<(), String> {
    let task = db(state.store.lock().unwrap().schedule(id))?.ok_or("that task no longer exists")?;
    spawn_task(&app, task);
    Ok(())
}

/// The next three runs (epoch ms) for a schedule as typed, or why it is not valid.
#[tauri::command]
pub fn preview_schedule(spec: String) -> Result<Vec<i64>, String> {
    let cron = schedule::parse(&spec)?;
    let mut out = Vec::new();
    let mut t = now();
    while out.len() < 3 {
        match cron.next_run(t) {
            Some(n) => {
                out.push(n);
                t = n;
            }
            None if out.is_empty() => return Err("that schedule never runs".into()),
            None => break,
        }
    }
    Ok(out)
}

#[tauri::command]
pub fn list_skills(app: AppHandle) -> Result<Vec<skills::Skill>, String> {
    let settings = load_settings(&app)?;
    Ok(skills::list(&skills_dir(&app)?, &settings.disabled_skills))
}

/// Saves a whole `SKILL.md`. When the name changed from `previous`, the old folder is renamed.
#[tauri::command]
pub fn save_skill(app: AppHandle, text: String, previous: Option<String>) -> Result<String, String> {
    let dir = skills_dir(&app)?;
    let (name, _, _) = skills::parse(&text)?;
    if let Some(old) = previous.filter(|p| *p != name) {
        skills::check_name(&old)?;
        if dir.join(&name).exists() {
            return Err(format!("a skill named `{name}` already exists"));
        }
        if dir.join(&old).exists() {
            std::fs::rename(dir.join(&old), dir.join(&name)).map_err(|e| e.to_string())?;
        }
    }
    skills::save(&dir, &text)
}

#[tauri::command]
pub fn delete_skill(app: AppHandle, name: String) -> Result<(), String> {
    skills::delete(&skills_dir(&app)?, &name)
}

#[tauri::command]
pub fn set_skill_enabled(app: AppHandle, name: String, enabled: bool) -> Result<(), String> {
    let dir = config_dir(&app)?;
    let mut settings = Settings::load(&dir).map_err(|e| e.to_string())?;
    settings.disabled_skills.retain(|n| *n != name);
    if !enabled {
        settings.disabled_skills.push(name);
    }
    settings.save(&dir).map_err(|e| format!("could not save settings: {e}"))
}

/// Writes one chat (or all, newest first) to `path` as `markdown` or `jsonl`.
/// Returns how many chats were written.
#[tauri::command]
pub fn export_chats(state: State<ChatState>, conversation_id: Option<i64>, format: String, path: String) -> Result<usize, String> {
    let store = state.store.lock().unwrap();
    let chats = match conversation_id {
        Some(id) => vec![db(store.conversation(id))?.ok_or("conversation no longer exists")?],
        None => db(store.conversations())?,
    };
    let mut out = String::new();
    for c in &chats {
        let messages = db(store.messages(c.id))?;
        match format.as_str() {
            "markdown" => {
                if !out.is_empty() {
                    out.push_str("\n---\n\n");
                }
                out.push_str(&export::markdown(c, &messages));
            }
            "jsonl" => out.push_str(&export::jsonl(c, &messages)),
            other => return Err(format!("unknown format {other}")),
        }
    }
    std::fs::write(&path, out).map_err(|e| format!("could not write {path}: {e}"))?;
    Ok(chats.len())
}

/// Open prompts for one conversation (a subagent's own chat view).
#[tauri::command]
pub fn background_prompts(state: State<ChatState>, conversation_id: i64) -> Vec<PromptView> {
    prompts_for(&state, conversation_id)
}
