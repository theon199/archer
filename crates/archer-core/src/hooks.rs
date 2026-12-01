//! Owner-defined shell commands run at points in a turn. Each gets a JSON
//! payload on stdin. A `before_tool` hook that exits non-zero (or times out)
//! blocks the tool call, and its output is shown as the reason.

use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Hook points, in the order a turn meets them.
pub const EVENTS: &[&str] = &["session_start", "before_tool", "after_tool", "turn_end"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Hook {
    /// One of [`EVENTS`].
    pub event: String,
    /// Run by `sh -c` (`cmd /C` on Windows) in the chat's working folder when it has one.
    pub command: String,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}

fn default_timeout() -> u64 {
    10
}

/// Runs every hook for `event` in order. `Err` carries the reason from the
/// first hook that failed; only `before_tool` callers act on it.
pub async fn run(hooks: &[Hook], event: &str, payload: &Value, cwd: Option<&std::path::Path>) -> Result<(), String> {
    for hook in hooks.iter().filter(|h| h.event == event && !h.command.trim().is_empty()) {
        run_one(hook, payload, cwd).await?;
    }
    Ok(())
}

async fn run_one(hook: &Hook, payload: &Value, cwd: Option<&std::path::Path>) -> Result<(), String> {
    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(&hook.command);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(&hook.command);
        c
    };
    if let Some(dir) = cwd.filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("hook `{}` could not start: {e}", hook.command))?;
    let input = payload.to_string();
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let work = async {
        if let Some(s) = stdin.as_mut() {
            // A hook that ignores stdin closes the pipe early; that is fine.
            let _ = s.write_all(input.as_bytes()).await;
        }
        drop(stdin.take());
        let (mut out, mut err) = (String::new(), String::new());
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_string(&mut out).await;
        }
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_string(&mut err).await;
        }
        (child.wait().await, out, err)
    };
    let secs = hook.timeout_secs.clamp(1, 600);
    match tokio::time::timeout(Duration::from_secs(secs), work).await {
        Err(_) => Err(format!("hook `{}` timed out after {secs} s", hook.command)),
        Ok((Err(e), _, _)) => Err(format!("hook `{}` failed: {e}", hook.command)),
        Ok((Ok(status), out, err)) if !status.success() => {
            let reason = if err.trim().is_empty() { out.trim() } else { err.trim() };
            let reason: String = reason.chars().take(1000).collect();
            Err(if reason.is_empty() { format!("hook `{}` exited with {status}", hook.command) } else { reason })
        }
        Ok(_) => Ok(()),
    }
}

/// Trims and drops hooks with an unknown event or no command.
pub fn normalize(hooks: &mut Vec<Hook>) {
    for h in hooks.iter_mut() {
        h.command = h.command.trim().to_string();
        h.timeout_secs = h.timeout_secs.clamp(1, 600);
    }
    hooks.retain(|h| !h.command.is_empty() && EVENTS.contains(&h.event.as_str()));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_payload_and_reports_failures() {
        let hook = |event: &str, command: &str| Hook { event: event.into(), command: command.into(), timeout_secs: 2 };
        let payload = serde_json::json!({"tool": "terminal"});
        // Exit status follows whether the payload arrived on stdin.
        let ok = [hook("before_tool", "grep -q terminal")];
        assert_eq!(run(&ok, "before_tool", &payload, None).await, Ok(()));
        assert_eq!(run(&ok, "after_tool", &serde_json::json!({}), None).await, Ok(()), "other events skipped");

        let block = [hook("before_tool", "echo 'no shell today' >&2; exit 3")];
        assert_eq!(run(&block, "before_tool", &payload, None).await, Err("no shell today".into()));
        let slow = [Hook { timeout_secs: 1, ..hook("before_tool", "sleep 5") }];
        assert!(run(&slow, "before_tool", &payload, None).await.unwrap_err().contains("timed out"));

        let mut list = vec![hook("bogus", "x"), hook("turn_end", "  "), hook("turn_end", " true ")];
        normalize(&mut list);
        assert_eq!(list, [hook("turn_end", "true")]);
    }
}
