//! MCP servers over stdio. Config uses the common `mcpServers` shape
//! (Claude Desktop, Cursor), so entries can be pasted from a server's README.
//! Each server tool becomes an Archer tool named `<server>__<tool>`.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, join_all};
use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::service::RunningService;
use rmcp::transport::TokioChildProcess;
use rmcp::{RoleClient, ServiceExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::llm::ToolSpec;
use crate::tools::{Tool, ToolResult};

const START_TIMEOUT: Duration = Duration::from_secs(30);
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub disabled: bool,
}

/// Server name to config.
pub type McpConfig = BTreeMap<String, ServerConfig>;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ServerStatus {
    pub name: String,
    /// Tool names as the model sees them; empty on failure.
    pub tools: Vec<String>,
    pub error: Option<String>,
}

struct Server {
    service: RunningService<RoleClient, ()>,
}

/// Running servers and their tools. Dropping it stops the servers.
#[derive(Default)]
pub struct McpHub {
    tools: Vec<(ToolSpec, String, Arc<Server>)>,
    status: Vec<ServerStatus>,
}

impl McpHub {
    /// Starts every enabled server concurrently. Failures are recorded in
    /// [`McpHub::status`] rather than aborting the others.
    pub async fn start(config: &McpConfig) -> Self {
        let started = join_all(config.iter().filter(|(_, c)| !c.disabled).map(|(name, cfg)| async move {
            let result = tokio::time::timeout(START_TIMEOUT, connect(cfg))
                .await
                .unwrap_or_else(|_| Err(format!("did not start within {}s", START_TIMEOUT.as_secs())));
            (name.clone(), result)
        }))
        .await;

        let mut hub = McpHub::default();
        for (name, result) in started {
            match result {
                Ok((server, tools)) => {
                    let server = Arc::new(server);
                    let mut names = Vec::new();
                    for tool in tools {
                        let exposed = exposed_name(&name, &tool.name);
                        let description = tool.description.as_deref().unwrap_or("").to_string();
                        let spec = ToolSpec::function(
                            exposed.clone(),
                            format!("[{name} MCP] {description}"),
                            Value::Object((*tool.input_schema).clone()),
                        );
                        hub.tools.push((spec, tool.name.to_string(), server.clone()));
                        names.push(exposed);
                    }
                    hub.status.push(ServerStatus { name, tools: names, error: None });
                }
                Err(error) => hub.status.push(ServerStatus { name, tools: vec![], error: Some(error) }),
            }
        }
        hub
    }

    pub fn status(&self) -> &[ServerStatus] {
        &self.status
    }

    /// Tools for one turn's registry. Cheap: servers are shared.
    pub fn tools(&self) -> Vec<Box<dyn Tool>> {
        self.tools
            .iter()
            .map(|(spec, name, server)| Box::new(McpTool { spec: spec.clone(), name: name.clone(), server: server.clone() }) as Box<dyn Tool>)
            .collect()
    }
}

async fn connect(cfg: &ServerConfig) -> Result<(Server, Vec<rmcp::model::Tool>), String> {
    let mut cmd = if cfg!(windows) {
        // npx, uvx and friends are .cmd shims on Windows; cmd resolves them.
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/c").arg(&cfg.command);
        c
    } else {
        tokio::process::Command::new(&cfg.command)
    };
    cmd.args(&cfg.args).envs(&cfg.env);
    if let Some(path) = login_path() {
        cmd.env("PATH", path);
    }
    let (transport, _) = TokioChildProcess::builder(cmd)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not run `{}`: {e}", cfg.command))?;
    let service = ().serve(transport).await.map_err(|e| format!("handshake failed: {e}"))?;
    let tools = service.list_all_tools().await.map_err(|e| format!("could not list tools: {e}"))?;
    Ok((Server { service }, tools))
}

/// Apps launched from the macOS Finder get a bare PATH without Homebrew,
/// nvm or uv, so `npx`/`uvx` wouldn't be found. Ask the login shell once.
fn login_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        if cfg!(windows) {
            return None;
        }
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let out = std::process::Command::new(shell).args(["-l", "-c", "printf %s \"$PATH\""]).stdin(Stdio::null()).output().ok()?;
        let path = String::from_utf8(out.stdout).ok()?;
        (out.status.success() && !path.is_empty()).then_some(path)
    })
    .as_deref()
}

/// `<server>__<tool>`, limited to the characters and length OpenAI-style APIs accept.
fn exposed_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>();
    format!("{}__{}", clean(server), clean(tool)).chars().take(64).collect()
}

struct McpTool {
    spec: ToolSpec,
    name: String,
    server: Arc<Server>,
}

impl Tool for McpTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let Value::Object(args) = args else {
                return Err("arguments must be a JSON object".into());
            };
            let request = CallToolRequestParams::new(self.name.clone()).with_arguments(args);
            let result = tokio::time::timeout(CALL_TIMEOUT, self.server.service.call_tool(request))
                .await
                .map_err(|_| format!("no answer within {}s", CALL_TIMEOUT.as_secs()))?
                .map_err(|e| format!("MCP error: {e}"))?;
            let mut text: Vec<String> = result
                .content
                .iter()
                .map(|c| match c {
                    ContentBlock::Text(t) => t.text.clone(),
                    other => format!("[non-text content: {}]", serde_json::to_value(other).ok().and_then(|v| v.get("type").cloned()).unwrap_or_default()),
                })
                .collect();
            if text.is_empty() {
                if let Some(structured) = result.structured_content {
                    text.push(structured.to_string());
                }
            }
            let text = text.join("\n");
            if result.is_error == Some(true) { Err(text) } else { Ok(text) }
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposed_names_are_api_safe() {
        assert_eq!(exposed_name("git hub", "create.issue"), "git_hub__create_issue");
        assert_eq!(exposed_name(&"s".repeat(40), &"t".repeat(40)).len(), 64);
    }

    #[test]
    fn parses_standard_config_shape() {
        let cfg: McpConfig = serde_json::from_value(serde_json::json!({
            "time": { "command": "uvx", "args": ["mcp-server-time"] },
            "off": { "command": "x", "disabled": true }
        }))
        .unwrap();
        assert_eq!(cfg["time"].args, ["mcp-server-time"]);
        assert!(cfg["off"].disabled && cfg["time"].env.is_empty());
    }

    #[tokio::test]
    async fn missing_command_is_reported_not_fatal() {
        let cfg: McpConfig = [("ghost".to_string(), ServerConfig {
            command: "definitely-not-a-real-command-archer".into(),
            args: vec![],
            env: BTreeMap::new(),
            disabled: false,
        })]
        .into();
        let hub = McpHub::start(&cfg).await;
        assert!(hub.tools().is_empty());
        assert!(hub.status()[0].error.is_some());
    }
}
