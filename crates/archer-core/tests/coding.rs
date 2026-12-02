//! Coding harness mode and the features that stay dormant until configured.

use std::sync::{Arc, Mutex};

use archer_core::agent::AgentEvent;
use archer_core::checkpoint::{self, Checkpoint};
use archer_core::tools::safety::Host;
use archer_core::tools::{GROUPS, Registry, ToolConfig};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

/// Denies every card and counts them.
#[derive(Default)]
struct Denier(Mutex<u32>);

impl Host for Denier {
    fn ask(&self, _: &str, _: AgentEvent) -> BoxFuture<'static, Option<Value>> {
        *self.0.lock().unwrap() += 1;
        async { Some(Value::String("deny".into())) }.boxed()
    }
    fn notify(&self, _: AgentEvent) {}
}

fn names(r: &Registry) -> Vec<String> {
    r.specs().into_iter().map(|s| s.function.name).collect()
}

#[tokio::test]
async fn coding_mode_writes_inside_the_project_only() {
    let base = std::env::temp_dir().join(format!("archer-coding-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (project, other) = (base.join("proj"), base.join("other"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(project.join("a.txt"), "old").unwrap();
    let host = Arc::new(Denier::default());
    let config = ToolConfig {
        enabled: vec!["files".into(), "terminal".into()],
        writable_folders: vec![project.clone(), other.clone()],
        host: Some(host.clone()),
        conversation_id: Some(1),
        coding: true,
        auto_write_root: Some(project.canonicalize().unwrap()),
        checkpoint: Some(Arc::new(Checkpoint::new(&base.join("cp"), 1, 7))),
        ..ToolConfig::default()
    };
    let r = Registry::new(&config, vec![]);

    let inside = r.call("write_file", &json!({"path": project.join("a.txt"), "content": "new"}).to_string()).await;
    assert!(!inside.is_error, "{}", inside.text);
    assert_eq!(std::fs::read_to_string(project.join("a.txt")).unwrap(), "new");
    let patched = r.call("patch", &json!({"path": project.join("a.txt"), "old_string": "new", "new_string": "newer"}).to_string()).await;
    assert!(!patched.is_error, "{}", patched.text);
    assert_eq!(*host.0.lock().unwrap(), 0, "no card inside the project");
    assert_eq!(checkpoint::list(&base.join("cp"), 1)[0].files.len(), 1, "the checkpoint is still the safety net");

    let outside = r.call("write_file", &json!({"path": other.join("b.txt"), "content": "x"}).to_string()).await;
    assert!(outside.is_error && !other.join("b.txt").exists());
    assert_eq!(*host.0.lock().unwrap(), 1, "writable folder outside the project still asks");
    let sibling = base.join("proj-evil");
    std::fs::create_dir_all(&sibling).unwrap();
    let escape = r.call("write_file", &json!({"path": sibling.join("c.txt"), "content": "x"}).to_string()).await;
    assert!(escape.is_error, "not writable at all, so the Goal 1 limit refuses it");

    let tools = names(&r);
    assert!(tools.contains(&"terminal".to_string()) && tools.contains(&"git_diff".to_string()));
    assert!(!tools.iter().any(|t| t == "execute_code" || t == "clarify"), "{tools:?}");
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn new_features_are_dormant_until_configured() {
    let host = Arc::new(Denier::default());
    let config = ToolConfig {
        enabled: GROUPS.iter().map(|(g, _)| g.to_string()).collect(),
        host: Some(host),
        captures_dir: Some(std::env::temp_dir()),
        conversation_id: Some(1),
        ..ToolConfig::default()
    };
    let tools = names(&Registry::new(&config, vec![]));
    for t in ["x_search", "text_to_speech", "computer_click", "computer_screenshot", "web_search"] {
        assert!(!tools.iter().any(|n| n == t), "{t} offered without setup");
    }
    let defaults = archer_core::config::Settings::default();
    assert!(!defaults.enabled_tools.contains(&"computer".to_string()), "desktop control starts off");
    assert!(defaults.stt.is_empty() && defaults.tts.is_empty() && !defaults.wake_word);
}
