//! Subagents: a chat can hand a task brief to an isolated child agent with
//! its own conversation. The child runs through the same turn code as any
//! chat (see [`Runner`]), so the same tools, approvals and deny list apply.
//! Children never get `delegate_task` themselves, so there are no grandchildren.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::llm::{Message, ToolSpec};
use crate::store::{NewConversation, Schedule, Store};
use crate::tools::{GROUPS, Tool, ToolResult, arg, files};

/// Subagents running at once, across all chats.
pub const MAX_RUNNING: usize = 3;

/// How a turn the app ran in the background ended.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnEnd {
    pub error: Option<String>,
    pub stopped: bool,
}

/// Runs agent turns outside a chat window: subagents and scheduled tasks.
/// The desktop app implements it with the same setup `generate` uses.
pub trait Runner: Send + Sync {
    /// Runs one turn on a saved conversation whose last message is the
    /// owner's (or the parent's), and saves what it produces.
    fn run_turn(&self, conversation_id: i64, cancel: BoxFuture<'static, ()>) -> BoxFuture<'static, TurnEnd>;
    /// A scheduled run ended, for an optional notification.
    fn schedule_finished(&self, _schedule: &Schedule, _conversation_id: i64, _end: &TurnEnd) {}
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChildStatus {
    pub id: i64,
    pub title: String,
    /// `running`, `done`, `failed`, `stopped` or `idle` (from an earlier app session).
    pub status: String,
    pub error: Option<String>,
    /// Latest answer, once there is one.
    pub answer: Option<String>,
}

struct Child {
    status: &'static str,
    error: Option<String>,
    /// Owner or parent messages that arrived mid-turn; sent when the turn ends.
    queued: Vec<String>,
    cancel: watch::Sender<bool>,
    running: watch::Sender<bool>,
}

pub struct Subagents {
    store: Arc<Mutex<Store>>,
    runner: Arc<dyn Runner>,
    children: Mutex<HashMap<i64, Child>>,
}

impl Subagents {
    pub fn new(store: Arc<Mutex<Store>>, runner: Arc<dyn Runner>) -> Arc<Self> {
        Arc::new(Self { store, runner, children: Mutex::new(HashMap::new()) })
    }

    fn running_count(&self) -> usize {
        self.children.lock().unwrap().values().filter(|c| c.status == "running").count()
    }

    /// Creates the child chat with `brief` as its first message and starts it.
    pub fn start(self: &Arc<Self>, parent: i64, brief: &str, groups: Option<&[String]>, folder: Option<&str>) -> Result<i64, String> {
        let brief = brief.trim();
        if brief.is_empty() {
            return Err("the brief is empty".into());
        }
        if self.running_count() >= MAX_RUNNING {
            return Err(format!("{MAX_RUNNING} subagents are already running; wait for one to finish or stop one"));
        }
        let id = {
            let store = self.store.lock().unwrap();
            let c = store
                .create_special(&NewConversation {
                    title: brief,
                    kind: "subagent",
                    parent_id: Some(parent),
                    working_folder: folder,
                    tool_groups: groups,
                    preapproved: &[],
                })
                .map_err(|e| e.to_string())?;
            store.add_message(c.id, &Message::user(brief), "").map_err(|e| e.to_string())?;
            c.id
        };
        self.spawn(id);
        Ok(id)
    }

    fn spawn(self: &Arc<Self>, id: i64) {
        let (cancel, cancel_rx) = watch::channel(false);
        let (running, _) = watch::channel(true);
        self.children.lock().unwrap().insert(id, Child { status: "running", error: None, queued: vec![], cancel, running });
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                let mut rx = cancel_rx.clone();
                let cancel = async move {
                    let _ = rx.wait_for(|stop| *stop).await;
                }
                .boxed();
                let end = me.runner.run_turn(id, cancel).await;
                // Lock order is store then children elsewhere, so never hold children while taking store.
                let queued = {
                    let mut children = me.children.lock().unwrap();
                    let Some(child) = children.get_mut(&id) else { return };
                    let stopped = end.stopped || *child.cancel.borrow();
                    if !stopped && !child.queued.is_empty() {
                        std::mem::take(&mut child.queued)
                    } else {
                        child.queued.clear();
                        (child.status, child.error) = match (stopped, end.error) {
                            (true, _) => ("stopped", None),
                            (false, Some(e)) => ("failed", Some(e)),
                            (false, None) => ("done", None),
                        };
                        child.running.send_replace(false);
                        return;
                    }
                };
                let store = me.store.lock().unwrap();
                for text in queued {
                    let _ = store.add_message(id, &Message::user(text), "");
                }
            }
        });
    }

    pub fn status(&self, id: i64) -> Result<ChildStatus, String> {
        let store = self.store.lock().unwrap();
        let c = store.conversation(id).map_err(|e| e.to_string())?.filter(|c| c.kind == "subagent").ok_or(format!("no subagent {id}"))?;
        let answer = store.last_answer(id).map_err(|e| e.to_string())?;
        let children = self.children.lock().unwrap();
        let (status, error) = children.get(&id).map_or(("idle", None), |ch| (ch.status, ch.error.clone()));
        Ok(ChildStatus { id, title: c.title, status: status.into(), error, answer })
    }

    /// Every subagent `parent` started, oldest first.
    pub fn list(&self, parent: i64) -> Vec<ChildStatus> {
        let ids: Vec<i64> = self.store.lock().unwrap().children(parent).unwrap_or_default().into_iter().map(|c| c.id).collect();
        ids.into_iter().filter_map(|id| self.status(id).ok()).collect()
    }

    /// Steers a running child (delivered when its current turn ends) or wakes a finished one.
    pub fn message(self: &Arc<Self>, id: i64, text: &str) -> Result<String, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("the message is empty".into());
        }
        self.status(id)?;
        {
            let mut children = self.children.lock().unwrap();
            if let Some(child) = children.get_mut(&id).filter(|c| c.status == "running") {
                child.queued.push(text.into());
                return Ok(format!("Subagent {id} gets this when its current step ends."));
            }
        }
        if self.running_count() >= MAX_RUNNING {
            return Err(format!("{MAX_RUNNING} subagents are already running; wait for one to finish or stop one"));
        }
        self.store.lock().unwrap().add_message(id, &Message::user(text), "").map_err(|e| e.to_string())?;
        self.spawn(id);
        Ok(format!("Subagent {id} is working on it."))
    }

    pub fn stop(&self, id: i64) -> Result<(), String> {
        match self.children.lock().unwrap().get(&id) {
            Some(c) if c.status == "running" => {
                c.cancel.send_replace(true);
                Ok(())
            }
            _ => Err(format!("subagent {id} is not running")),
        }
    }

    /// Waits up to `wait` for the child to finish, then reports.
    pub async fn result(&self, id: i64, wait: Duration) -> Result<ChildStatus, String> {
        let rx = self.children.lock().unwrap().get(&id).map(|c| c.running.subscribe());
        if let Some(mut rx) = rx {
            let _ = tokio::time::timeout(wait, rx.wait_for(|running| !*running)).await;
        }
        self.status(id)
    }
}

pub struct DelegateTask {
    pub agents: Arc<Subagents>,
    pub parent_id: i64,
    /// The parent's enabled tool groups; a child may get a subset, never more.
    pub groups: Vec<String>,
    /// Approved and writable folders, canonical.
    pub roots: Arc<Vec<PathBuf>>,
}

fn render(s: &ChildStatus) -> String {
    let mut line = format!("Subagent {} ({}): {}", s.id, s.title, s.status);
    if let Some(e) = &s.error {
        line.push_str(&format!("\nError: {e}"));
    }
    if let Some(a) = &s.answer {
        line.push_str(&format!("\nLatest answer:\n{a}"));
    }
    line
}

impl Tool for DelegateTask {
    fn spec(&self) -> ToolSpec {
        let groups: Vec<&str> = GROUPS.iter().map(|(id, _)| *id).collect();
        ToolSpec::function(
            "delegate_task",
            "Hand a self-contained task to a subagent: a separate agent with its own conversation that sees only your brief. \
             Use it to split independent work; up to 3 run at once. `start` returns an id; `result` waits for the answer \
             (default 300 s); `message` steers it; `status` with no id lists all of this chat's subagents.",
            json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["start", "status", "message", "stop", "result"] },
                    "brief": { "type": "string", "description": "For start: everything the subagent needs to know" },
                    "tool_groups": { "type": "array", "items": { "type": "string", "enum": groups }, "description": "For start: limit its tools" },
                    "working_folder": { "type": "string", "description": "For start: an approved folder to work in" },
                    "id": { "type": "integer" },
                    "text": { "type": "string", "description": "For message" },
                    "wait_seconds": { "type": "integer", "description": "For result: how long to wait, up to 1800" }
                },
                "required": ["action"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let id = || args.get("id").and_then(Value::as_i64).ok_or("missing integer argument `id`");
            let mine = |id: i64| -> Result<(), String> {
                if self.agents.list(self.parent_id).iter().any(|c| c.id == id) { Ok(()) } else { Err(format!("subagent {id} was not started by this chat")) }
            };
            match arg(&args, "action")? {
                "start" => {
                    let groups: Option<Vec<String>> = args
                        .get("tool_groups")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect());
                    if let Some(g) = &groups {
                        if let Some(bad) = g.iter().find(|g| !self.groups.contains(g)) {
                            return Err(format!("tool group `{bad}` is not enabled for this chat"));
                        }
                    }
                    let folder = match args.get("working_folder").and_then(Value::as_str).filter(|f| !f.trim().is_empty()) {
                        Some(f) => {
                            let dir = files::resolve(&self.roots, f)?;
                            if !dir.is_dir() {
                                return Err(format!("{f} is not a folder"));
                            }
                            Some(dir.to_string_lossy().into_owned())
                        }
                        None => None,
                    };
                    let id = self.agents.start(self.parent_id, arg(&args, "brief")?, groups.as_deref(), folder.as_deref())?;
                    Ok(format!("Started subagent {id}. Call result with id {id} to wait for its answer."))
                }
                "status" => match args.get("id").and_then(Value::as_i64) {
                    Some(id) => {
                        mine(id)?;
                        Ok(render(&self.agents.status(id)?))
                    }
                    None => {
                        let all = self.agents.list(self.parent_id);
                        Ok(if all.is_empty() { "No subagents yet.".into() } else { all.iter().map(render).collect::<Vec<_>>().join("\n\n") })
                    }
                },
                "message" => {
                    let id = id()?;
                    mine(id)?;
                    self.agents.message(id, arg(&args, "text")?)
                }
                "stop" => {
                    let id = id()?;
                    mine(id)?;
                    self.agents.stop(id).map(|_| format!("Stopping subagent {id}."))
                }
                "result" => {
                    let id = id()?;
                    mine(id)?;
                    let wait = args.get("wait_seconds").and_then(Value::as_u64).unwrap_or(300).min(1800);
                    let s = self.agents.result(id, Duration::from_secs(wait)).await?;
                    Ok(if s.status == "running" { format!("{}\n(still running after {wait} s)", render(&s)) } else { render(&s) })
                }
                other => Err(format!("unknown action `{other}`")),
            }
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers each turn with "echo: <last user message>" after `delay`.
    struct Echo {
        store: Arc<Mutex<Store>>,
        delay: Duration,
    }

    impl Runner for Echo {
        fn run_turn(&self, id: i64, cancel: BoxFuture<'static, ()>) -> BoxFuture<'static, TurnEnd> {
            let (store, delay) = (self.store.clone(), self.delay);
            async move {
                tokio::select! {
                    _ = cancel => TurnEnd { stopped: true, ..Default::default() },
                    _ = tokio::time::sleep(delay) => {
                        let s = store.lock().unwrap();
                        let last = s.messages(id).unwrap().into_iter().rev().find(|m| m.role == crate::llm::Role::User).unwrap();
                        s.add_message(id, &Message::assistant(format!("echo: {}", last.content)), "").unwrap();
                        TurnEnd::default()
                    }
                }
            }
            .boxed()
        }
    }

    #[tokio::test]
    async fn runs_steers_limits_and_stops_children() {
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let parent = store.lock().unwrap().create_conversation("parent").unwrap().id;
        let agents = Subagents::new(store.clone(), Arc::new(Echo { store: store.clone(), delay: Duration::from_millis(50) }));
        let tool = DelegateTask { agents: agents.clone(), parent_id: parent, groups: vec!["web".into()], roots: Arc::new(vec![]) };
        let call = |v: Value| tool.call(v);

        let started = call(json!({"action": "start", "brief": "count to 3"})).await.unwrap();
        let id: i64 = started.split_whitespace().nth(2).unwrap().trim_end_matches('.').parse().unwrap();
        // Steering mid-turn is queued and answered in a second turn.
        call(json!({"action": "message", "id": id, "text": "now to 4"})).await.unwrap();
        let r = call(json!({"action": "result", "id": id, "wait_seconds": 5})).await.unwrap();
        assert!(r.contains(": done") && r.contains("echo: now to 4"), "{r}");
        let c = store.lock().unwrap().conversation(id).unwrap().unwrap();
        assert_eq!((c.kind.as_str(), c.parent_id), ("subagent", Some(parent)));

        assert!(call(json!({"action": "start", "brief": "x", "tool_groups": ["terminal"]})).await.is_err(), "no wider than parent");
        for _ in 0..MAX_RUNNING {
            call(json!({"action": "start", "brief": "slow", "tool_groups": ["web"]})).await.unwrap();
        }
        assert!(call(json!({"action": "start", "brief": "one too many"})).await.unwrap_err().contains("already running"));

        let last = agents.list(parent).last().unwrap().id;
        call(json!({"action": "stop", "id": last})).await.unwrap();
        let s = agents.result(last, Duration::from_secs(5)).await.unwrap();
        assert_eq!(s.status, "stopped");
        assert_eq!(store.lock().unwrap().conversation(last).unwrap().unwrap().tool_groups, Some(vec!["web".to_string()]));

        let other = store.lock().unwrap().create_conversation("other").unwrap().id;
        let stranger = DelegateTask { agents: agents.clone(), parent_id: other, groups: vec![], roots: Arc::new(vec![]) };
        assert!(stranger.call(json!({"action": "result", "id": id})).await.is_err(), "only the parent's children");
    }
}
