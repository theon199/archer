//! Talks to a real stdio MCP server (a stdlib-only Python fixture).

use archer_core::mcp::{McpConfig, McpHub, ServerConfig};
use archer_core::tools::{Registry, ToolConfig};

fn python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
}

#[tokio::test]
async fn lists_and_calls_tools_over_stdio() {
    let Some(py) = python() else {
        eprintln!("skipping: no python on PATH");
        return;
    };
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/echo_mcp.py");
    let config: McpConfig = [("echo srv".to_string(), ServerConfig { command: py.into(), args: vec![fixture.into()], env: Default::default(), disabled: false })].into();

    let hub = McpHub::start(&config).await;
    assert_eq!(hub.status()[0].error, None);
    assert_eq!(hub.status()[0].tools, ["echo_srv__echo", "echo_srv__fail"]);

    let tools = ToolConfig { enabled: vec![], approved_folders: vec![], notes_dir: std::env::temp_dir(), tavily_key: None, memory_store: None };
    let registry = Registry::new(&tools, hub.tools());
    let ok = registry.call("echo_srv__echo", r#"{"text":"hi"}"#).await;
    assert_eq!((ok.text.as_str(), ok.is_error), ("echo: hi", false));
    let bad = registry.call("echo_srv__fail", "{}").await;
    assert_eq!((bad.text.as_str(), bad.is_error), ("it broke", true));
}
