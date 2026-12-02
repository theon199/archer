//! Manual check against a real installed Chrome, Chromium, Brave or Edge.
//! Run with `cargo test -p archer-core --test browser -- --ignored`.
//! Ignored by default because CI machines may have no browser.

use std::sync::{Arc, Mutex};

use archer_core::agent::AgentEvent;
use archer_core::store::Store;
use archer_core::tools::Tool;
use archer_core::tools::browser::{Browser, BrowserSettings, BrowserTool, Kind};
use archer_core::tools::safety::{Guard, Host};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PAGE: &str = r#"<!doctype html><title>Archer test</title>
<form onsubmit="event.preventDefault(); document.title = 'submitted:' + document.getElementById('q').value">
  <input id="q" placeholder="Search box"> <input type="password" autocomplete="current-password" placeholder="Secret">
  <button>Send it</button>
</form>
<button type="button" onclick="alert('hello')">Alert me</button>"#;

/// Approves everything and remembers what it was asked.
struct Approver(Mutex<Vec<String>>);

impl Host for Approver {
    fn ask(&self, _id: &str, event: AgentEvent) -> BoxFuture<'static, Option<Value>> {
        if let AgentEvent::Approval { request, .. } = event {
            self.0.lock().unwrap().push(format!("{}: {}", request.kind, request.subject));
        }
        Box::pin(async { Some(json!("once")) })
    }
    fn notify(&self, _: AgentEvent) {}
}

async fn serve_page() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = listener.accept().await else { break };
            let mut buf = [0u8; 4096];
            let _ = tcp.read(&mut buf).await;
            let res = format!("HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{PAGE}", PAGE.len());
            let _ = tcp.write_all(res.as_bytes()).await;
        }
    });
    format!("http://{addr}/")
}

fn id_of(read: &str, label: &str) -> u64 {
    let line = read.lines().find(|l| l.contains(label)).unwrap_or_else(|| panic!("no element {label} in:\n{read}"));
    line[1..line.find(']').unwrap()].parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed Chromium-family browser"]
async fn drives_a_real_browser() {
    let tmp = std::env::temp_dir().join(format!("archer-real-browser-{}", std::process::id()));
    let browser = Arc::new(Browser::new(tmp.join("profile"), tmp.join("captures")));
    let host = Arc::new(Approver(Mutex::default()));
    let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let guard = Arc::new(Guard {
        denied: vec![],
        allowed: Mutex::default(),
        host: Some(host.clone()),
        store: Some(store.clone()),
        conversation_id: None,
        settings_dir: None,
        checkpoint: None,
        auto_write_root: None,
        mode: Default::default(),
    });
    let tool = |kind| BrowserTool { kind, browser: browser.clone(), settings: BrowserSettings::default(), guard: guard.clone() };
    let url = serve_page().await;

    assert!(tool(Kind::Open).call(json!({ "url": "file:///etc/passwd" })).await.unwrap_err().starts_with("refused"));
    let opened = tool(Kind::Open).call(json!({ "url": url })).await.unwrap();
    assert!(opened.contains("Archer test"), "{opened}");

    let read = tool(Kind::Read).call(json!({})).await.unwrap();
    let (search, secret, send, alert) = (id_of(&read, "Search box"), id_of(&read, "Secret"), id_of(&read, "Send it"), id_of(&read, "Alert me"));

    tool(Kind::Type).call(json!({ "id": search, "text": "rust" })).await.unwrap();
    let refused = tool(Kind::Type).call(json!({ "id": secret, "text": "hunter2" })).await.unwrap_err();
    assert!(refused.contains("password"), "{refused}");

    let clicked = tool(Kind::Click).call(json!({ "id": send })).await.unwrap();
    assert!(clicked.contains("submitted:rust"), "{clicked}");
    assert!(host.0.lock().unwrap().iter().any(|a| a.starts_with("browser: Click button")), "submit click was not approved first");

    let err = tool(Kind::Click).call(json!({ "id": alert })).await.unwrap_err();
    assert!(err.contains("alert dialog") && err.contains("hello"), "{err}");
    assert!(tool(Kind::Read).call(json!({})).await.unwrap_err().contains("browser_dialog"));
    assert!(tool(Kind::Dialog).call(json!({ "accept": true })).await.unwrap().contains("Accepted the alert"));

    let shot = tool(Kind::Screenshot).call(json!({})).await.unwrap();
    let path = shot.split(" to ").nth(1).unwrap().split(". Pass").next().unwrap();
    assert!(std::fs::read(path).unwrap().starts_with(b"\x89PNG"));

    let title = tool(Kind::Eval).call(json!({ "code": "document.title" })).await.unwrap();
    assert_eq!(title, "\"submitted:rust\"");
    assert!(host.0.lock().unwrap().iter().any(|a| a.starts_with("browser_eval")));

    let journal = store.lock().unwrap().decisions(100).unwrap();
    assert!(journal.iter().filter(|d| d.subject.starts_with(&url)).count() >= 6, "{journal:#?}");

    browser.shutdown();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let _ = std::fs::remove_dir_all(&tmp);
}
