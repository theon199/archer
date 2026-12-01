//! End to end: the model reads an approved file, saves a note, then answers.

use archer_core::agent::{AgentEvent, run_agent};
use archer_core::llm::{ChatClient, Endpoint, Message, Role};
use archer_core::tools::{Registry, ToolConfig};
use serde_json::json;
use std::future::{pending, ready};
use wiremock::matchers::{body_string_contains, method};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sse(chunks: &[serde_json::Value]) -> ResponseTemplate {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    ResponseTemplate::new(200).insert_header("content-type", "text/event-stream").set_body_string(body)
}

fn tool_call(id: &str, name: &str, args: serde_json::Value) -> serde_json::Value {
    json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": id, "type": "function",
        "function": {"name": name, "arguments": args.to_string()}}]}}]})
}

fn text(t: &str) -> serde_json::Value {
    json!({"choices": [{"delta": {"content": t}}]})
}

struct Fixture {
    _server: MockServer,
    client: ChatClient,
    registry: Registry,
    dir: std::path::PathBuf,
}

async fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("archer-agent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join("docs/plan.txt"), "Ship the desktop app in Q1.").unwrap();
    let file = dir.join("docs/plan.txt").canonicalize().unwrap();

    let server = MockServer::start().await;
    // Most specific state first: after the note is saved, answer in text.
    Mock::given(method("POST"))
        .and(body_string_contains("Saved note"))
        .respond_with(sse(&[text("Done: I saved a note.")]))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_string_contains("Ship the desktop app"))
        .respond_with(sse(&[tool_call("c2", "create_note", json!({"title": "Plan", "content": "Ship in Q1"}))]))
        .with_priority(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(sse(&[text("Let me look. "), tool_call("c1", "read_file", json!({"path": file}))]))
        .with_priority(3)
        .mount(&server)
        .await;

    let client = ChatClient::new(Endpoint { base_url: format!("{}/v1", server.uri()), api_key: None, model: "m".into() });
    let registry = Registry::new(&ToolConfig {
        enabled: vec!["files".into(), "notes".into()],
        approved_folders: vec![dir.join("docs")],
        notes_dir: dir.join("notes"),
        ..Default::default()
    }, vec![]);
    Fixture { _server: server, client, registry, dir }
}

#[tokio::test]
async fn reads_file_saves_note_and_answers() {
    let f = fixture("ok").await;
    let mut events = vec![];
    let out = run_agent(&f.client, &f.registry, vec![Message::user("Summarise my plan into a note")], pending(), |e| events.push(e)).await;

    assert_eq!(out.error, None);
    let roles: Vec<Role> = out.messages.iter().map(|p| p.message.role).collect();
    assert_eq!(roles, [Role::Assistant, Role::Tool, Role::Assistant, Role::Tool, Role::Assistant]);
    assert_eq!(out.messages[0].message.content, "Let me look. ");
    assert_eq!(out.messages[0].message.tool_calls[0].function.name, "read_file");
    assert_eq!(out.messages[1].message.content, "Ship the desktop app in Q1.");
    assert_eq!(out.messages[4].message.content, "Done: I saved a note.");

    let note = std::fs::read_to_string(f.dir.join("notes/plan.md")).unwrap();
    assert_eq!(note, "# Plan\n\nShip in Q1\n");
    assert!(events.contains(&AgentEvent::ToolResult { id: "c1".into(), output: "Ship the desktop app in Q1.".into(), is_error: false }));
    std::fs::remove_dir_all(&f.dir).unwrap();
}

#[tokio::test]
async fn disabled_tool_is_reported_to_the_model_not_run() {
    let mut f = fixture("disabled").await;
    f.registry = Registry::new(
        &ToolConfig { enabled: vec![], approved_folders: vec![], notes_dir: f.dir.join("notes"), ..Default::default() },
        vec![],
    );
    let mut results = vec![];
    run_agent(&f.client, &f.registry, vec![Message::user("hi")], pending(), |e| {
        if let AgentEvent::ToolResult { output, is_error, .. } = e {
            results.push((output, is_error));
        }
    })
    .await;
    assert_eq!(results[0], ("Error: unknown or disabled tool: read_file".to_string(), true));
    std::fs::remove_dir_all(&f.dir).unwrap();
}

#[tokio::test]
async fn cancel_before_reply_saves_nothing() {
    let f = fixture("cancel").await;
    let out = run_agent(&f.client, &f.registry, vec![Message::user("hi")], ready(()), |_| {}).await;
    assert!(out.stopped && out.messages.is_empty());
    std::fs::remove_dir_all(&f.dir).unwrap();
}

/// Answers every approval with a fixed reply and records what it was shown.
struct FakeHost {
    reply: &'static str,
    seen: std::sync::Mutex<Vec<AgentEvent>>,
}

impl archer_core::tools::safety::Host for FakeHost {
    fn ask(&self, _id: &str, event: AgentEvent) -> futures_util::future::BoxFuture<'static, Option<serde_json::Value>> {
        self.seen.lock().unwrap().push(event);
        let reply = self.reply;
        Box::pin(async move { Some(json!(reply)) })
    }
    fn notify(&self, event: AgentEvent) {
        self.seen.lock().unwrap().push(event);
    }
}

#[tokio::test]
async fn writes_and_commands_need_approval_and_are_journaled() {
    use archer_core::store::Store;
    use std::sync::{Arc, Mutex};
    let dir = std::env::temp_dir().join(format!("archer-approve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let conv = store.lock().unwrap().create_conversation("x").unwrap().id;
    let registry = |reply: &'static str| {
        let host = Arc::new(FakeHost { reply, seen: Default::default() });
        let r = Registry::new(
            &ToolConfig {
                enabled: vec!["files".into(), "terminal".into()],
                writable_folders: vec![dir.clone()],
                denied_patterns: vec!["rm -rf /".into()],
                store: Some(store.clone()),
                host: Some(host.clone()),
                conversation_id: Some(conv),
                ..Default::default()
            },
            vec![],
        );
        (r, host)
    };
    let file = dir.join("a.txt");
    let args = json!({"path": file, "content": "hello"}).to_string();

    let (r, host) = registry("deny");
    assert!(r.call("write_file", &args).await.is_error);
    assert!(!file.exists());
    assert!(matches!(&host.seen.lock().unwrap()[0], AgentEvent::Approval { request, .. } if request.kind == "write"));

    let (r, _) = registry("once");
    assert!(!r.call("write_file", &args).await.is_error);
    let patch = json!({"path": file, "old_string": "hello", "new_string": "bye"}).to_string();
    assert!(!r.call("patch", &patch).await.is_error);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "bye");
    let out = r.call("terminal", &json!({"command": "cat a.txt", "cwd": dir}).to_string()).await;
    assert!(out.text.contains("exit code: 0") && out.text.contains("bye"), "{}", out.text);
    assert!(r.call("terminal", &json!({"command": "sudo rm -rf /", "cwd": dir}).to_string()).await.is_error);
    let escape = json!({"path": dir.join("../escape.txt"), "content": "x"}).to_string();
    assert!(r.call("write_file", &escape).await.is_error);

    let decisions: Vec<String> = store.lock().unwrap().decisions(10).unwrap().into_iter().map(|d| d.decision).collect();
    assert_eq!(decisions, ["refused by deny list: rm -rf /", "approved once", "approved once", "approved once", "denied"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn before_tool_hook_blocks_a_call() {
    use archer_core::hooks::Hook;
    let dir = std::env::temp_dir().join(format!("archer-hook-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "secret plans").unwrap();
    let hook = |command: &str| Hook { event: "before_tool".into(), command: command.into(), timeout_secs: 5 };
    let config = |hooks: Vec<Hook>| ToolConfig {
        enabled: vec!["files".into()],
        approved_folders: vec![dir.clone()],
        hooks,
        ..Default::default()
    };
    let args = json!({"path": dir.join("a.txt")}).to_string();
    // The hook sees the call as JSON on stdin and refuses reads of a.txt.
    let blocking = Registry::new(&config(vec![hook("if grep -q a.txt; then echo 'a.txt is off limits' >&2; exit 1; fi")]), vec![]);
    let out = blocking.call("read_file", &args).await;
    assert!(out.is_error);
    assert!(out.text.contains("a.txt is off limits"), "{}", out.text);
    let passing = Registry::new(&config(vec![hook("cat > /dev/null")]), vec![]);
    let out = passing.call("read_file", &args).await;
    assert_eq!((out.is_error, out.text.as_str()), (false, "secret plans"));
    std::fs::remove_dir_all(&dir).unwrap();
}
