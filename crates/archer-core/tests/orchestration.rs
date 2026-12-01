//! End to end against a mock model server: a chat delegates to a subagent and
//! reads its answer, and scheduled runs go through the normal approval guard.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use archer_core::agent::{AgentEvent, run_agent};
use archer_core::llm::{ChatClient, Endpoint};
use archer_core::schedule::{self, run_task};
use archer_core::store::{Schedule, Store, now};
use archer_core::subagents::{Runner, Subagents, TurnEnd};
use archer_core::tools::safety::{Host, PREAPPROVED};
use archer_core::tools::{Registry, ToolConfig};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, method};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn sse(chunks: &[Value]) -> ResponseTemplate {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    ResponseTemplate::new(200).insert_header("content-type", "text/event-stream").set_body_string(body)
}

fn call(name: &str, args: Value) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": format!("c-{name}"), "type": "function",
        "function": {"name": name, "arguments": args.to_string()}}]}}]})
}

fn text(t: &str) -> Value {
    json!({"choices": [{"delta": {"content": t}}]})
}

/// Answers like the desktop app's scheduled host: only pre-approved kinds pass.
struct Scheduled(Vec<String>);
impl Host for Scheduled {
    fn ask(&self, _: &str, event: AgentEvent) -> BoxFuture<'static, Option<Value>> {
        let ok = matches!(&event, AgentEvent::Approval { request, .. } if self.0.iter().any(|k| k == request.kind));
        async move { ok.then(|| Value::from(PREAPPROVED)) }.boxed()
    }
    fn notify(&self, _: AgentEvent) {}
}

/// Runs a saved conversation through the real agent loop, as the desktop app does.
struct LoopRunner {
    store: Arc<Mutex<Store>>,
    client: ChatClient,
    folder: std::path::PathBuf,
}

impl Runner for LoopRunner {
    fn run_turn(&self, id: i64, cancel: BoxFuture<'static, ()>) -> BoxFuture<'static, TurnEnd> {
        let (store, client, folder) = (self.store.clone(), self.client.clone(), self.folder.clone());
        async move {
            let (history, convo) = {
                let s = store.lock().unwrap();
                (s.messages(id).unwrap().iter().map(|m| m.to_message()).collect(), s.conversation(id).unwrap().unwrap())
            };
            let host: Option<Arc<dyn Host>> = (convo.kind == "scheduled").then(|| Arc::new(Scheduled(convo.preapproved.clone())) as _);
            let registry = Registry::new(
                &ToolConfig {
                    enabled: vec!["terminal".into()],
                    approved_folders: vec![folder.clone()],
                    working_folder: Some(folder.canonicalize().unwrap()),
                    store: Some(store.clone()),
                    conversation_id: Some(id),
                    host,
                    ..Default::default()
                },
                vec![],
            );
            let out = run_agent(&client, &registry, history, cancel, |_| {}).await;
            let s = store.lock().unwrap();
            for p in &out.messages {
                s.add_message(id, &p.message, &p.reasoning).unwrap();
            }
            TurnEnd { error: out.error, stopped: out.stopped }
        }
        .boxed()
    }
}

#[tokio::test]
async fn chat_delegates_and_reads_the_answer() {
    let server = MockServer::start().await;
    let is_child = |r: &Request| {
        let b = String::from_utf8_lossy(&r.body);
        b.contains("capital of France") && !b.contains("Plan my trip")
    };
    Mock::given(method("POST")).and(is_child).respond_with(sse(&[text("Paris.")])).with_priority(1).mount(&server).await;
    Mock::given(method("POST"))
        .and(body_string_contains("Latest answer"))
        .respond_with(sse(&[text("Your subagent says Paris.")]))
        .with_priority(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_string_contains("Started subagent"))
        .respond_with(sse(&[call("delegate_task", json!({"action": "result", "id": 2, "wait_seconds": 10}))]))
        .with_priority(3)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(sse(&[call("delegate_task", json!({"action": "start", "brief": "Find the capital of France"}))]))
        .with_priority(4)
        .mount(&server)
        .await;

    let client = ChatClient::new(Endpoint { base_url: format!("{}/v1", server.uri()), api_key: None, model: "m".into() });
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let parent = store.lock().unwrap().create_conversation("Plan my trip").unwrap().id;
    let runner = Arc::new(LoopRunner { store: store.clone(), client: client.clone(), folder: std::env::temp_dir() });
    let agents = Subagents::new(store.clone(), runner);
    let registry = Registry::new(
        &ToolConfig { store: Some(store.clone()), conversation_id: Some(parent), subagents: Some(agents.clone()), ..Default::default() },
        vec![],
    );
    let out = run_agent(&client, &registry, vec![archer_core::llm::Message::user("Plan my trip")], std::future::pending(), |_| {}).await;

    assert_eq!(out.error, None);
    assert_eq!(out.messages.last().unwrap().message.content, "Your subagent says Paris.");
    let children = agents.list(parent);
    assert_eq!(children.len(), 1);
    assert_eq!((children[0].id, children[0].status.as_str(), children[0].answer.as_deref()), (2, "done", Some("Paris.")));
}

#[tokio::test]
async fn scheduled_runs_use_the_normal_approval_guard() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_string_contains("\"role\":\"tool\""))
        .respond_with(sse(&[text("Report written.")]))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(sse(&[call("terminal", json!({"command": "echo scheduled-ok"}))]))
        .with_priority(2)
        .mount(&server)
        .await;
    let client = ChatClient::new(Endpoint { base_url: format!("{}/v1", server.uri()), api_key: None, model: "m".into() });
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let runner: Arc<dyn Runner> = Arc::new(LoopRunner { store: store.clone(), client, folder: std::env::temp_dir() });

    let mut results = vec![];
    for preapproved in [vec![], vec!["command".to_string()]] {
        let task = Schedule { name: "Nightly".into(), prompt: "Write the report".into(), spec: "daily".into(), enabled: true, preapproved, ..Default::default() };
        let task = store.lock().unwrap().save_schedule(&schedule::prepare(task, now()).unwrap()).unwrap();
        let id = tokio::time::timeout(Duration::from_secs(20), run_task(store.clone(), runner.clone(), task, "/none".into(), vec![]))
            .await
            .unwrap()
            .unwrap();
        let s = store.lock().unwrap();
        let tool_result = s.messages(id).unwrap().into_iter().find(|m| m.role == archer_core::llm::Role::Tool).unwrap().content;
        results.push(tool_result);
        assert_eq!(s.conversation(id).unwrap().unwrap().kind, "scheduled");
    }
    assert!(results[0].contains("no answer from the owner"), "refused without pre-approval: {}", results[0]);
    assert!(results[1].contains("scheduled-ok"), "ran when pre-approved: {}", results[1]);
    let decisions: Vec<String> = store.lock().unwrap().decisions(10).unwrap().into_iter().map(|d| d.decision).collect();
    assert!(decisions.contains(&"not answered".to_string()) && decisions.contains(&"pre-approved for this scheduled task".to_string()), "{decisions:?}");
}
