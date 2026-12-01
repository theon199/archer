//! Keeps the configured MCP servers running and restarts them when the
//! config changes. Starting can take seconds, so it happens in the background.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use archer_core::mcp::{McpConfig, McpHub, ServerStatus};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

#[derive(Default)]
pub struct McpState {
    hub: Mutex<Arc<McpHub>>,
    /// What the running hub was started from (`None` = nothing yet).
    applied: Mutex<Option<McpConfig>>,
    /// Bumped per restart; a slow start that was superseded is discarded.
    generation: AtomicU64,
    /// Generation currently being started, or 0.
    starting: AtomicU64,
}

impl McpState {
    pub fn hub(&self) -> Arc<McpHub> {
        self.hub.lock().unwrap().clone()
    }
}

/// Starts the servers in `config` (empty when MCP is off) unless that is
/// already what's running.
pub fn apply(app: &AppHandle, enabled: bool, config: &McpConfig) {
    let target = if enabled { config.clone() } else { McpConfig::new() };
    let state = app.state::<McpState>();
    {
        let mut applied = state.applied.lock().unwrap();
        if applied.as_ref() == Some(&target) {
            return;
        }
        *applied = Some(target.clone());
    }
    let generation = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    state.starting.store(generation, Ordering::SeqCst);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let hub = Arc::new(McpHub::start(&target).await);
        let state = app.state::<McpState>();
        if state.generation.load(Ordering::SeqCst) == generation {
            // Dropping the previous hub stops its servers.
            *state.hub.lock().unwrap() = hub;
            let _ = state.starting.compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst);
        }
    });
}

#[derive(Serialize)]
pub struct McpStatus {
    starting: bool,
    servers: Vec<ServerStatus>,
}

#[tauri::command]
pub fn mcp_status(state: State<McpState>) -> McpStatus {
    McpStatus { starting: state.starting.load(Ordering::SeqCst) != 0, servers: state.hub().status().to_vec() }
}
