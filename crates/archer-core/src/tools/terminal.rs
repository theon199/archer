//! Shell commands in approved folders. `terminal` runs one command to
//! completion (or starts it in the background); `process` manages the
//! background ones. Every command passes the [`Guard`] first.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};

use super::files::resolve;
use super::safety::Guard;
use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

const DEFAULT_TIMEOUT_SECS: u64 = 60;
const MAX_TIMEOUT_SECS: u64 = 600;
/// Per stream for foreground commands; the tail is kept since errors land at the end.
const MAX_STREAM_CHARS: usize = 7_000;
/// Rolling log kept per background process.
const MAX_LOG_BYTES: usize = 256 * 1024;

fn shell(command: &str) -> Command {
    #[cfg(windows)]
    let mut c = {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        // Own process group, so killing it also stops what the shell started.
        c.process_group(0);
        c
    };
    c.kill_on_drop(true);
    c
}

/// Stops the process and everything it started.
fn kill_tree(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).status();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("kill").args(["-KILL", &format!("-{pid}")]).status();
}

fn tail(bytes: &[u8], max: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let count = text.chars().count();
    if count <= max {
        return text.trim_end().to_string();
    }
    let cut: String = text.chars().skip(count - max).collect();
    format!("[{} earlier characters cut]\n{}", count - max, cut.trim_end())
}

pub struct Terminal {
    pub roots: Arc<Vec<PathBuf>>,
    pub guard: Arc<Guard>,
    pub working_folder: Option<PathBuf>,
    pub processes: Option<Arc<ProcessManager>>,
}

impl Terminal {
    fn cwd(&self, args: &Value) -> Result<PathBuf, String> {
        let dir = match (args.get("cwd").and_then(Value::as_str).filter(|c| !c.is_empty()), &self.working_folder) {
            (Some(c), _) => resolve(&self.roots, c)?,
            (None, Some(w)) => resolve(&self.roots, &w.to_string_lossy())?,
            (None, None) => return Err("give `cwd`: an absolute folder inside an approved folder".into()),
        };
        if dir.is_dir() { Ok(dir) } else { Err(format!("{} is not a folder", dir.display())) }
    }
}

impl Tool for Terminal {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "terminal",
            "Run a shell command in an approved folder and return its exit code, stdout and stderr. The owner approves \
             commands unless they match an allowed prefix. Set `background` for servers and watchers, then use `process`.",
            json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "cwd": { "type": "string", "description": "Absolute folder to run in; defaults to the chat's working folder" },
                    "timeout_secs": { "type": "integer", "description": "Default 60, at most 600" },
                    "background": { "type": "boolean", "description": "Start it and return a process id right away" }
                },
                "required": ["command"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let command = arg(&args, "command")?.trim();
            if command.is_empty() {
                return Err("command is empty".into());
            }
            let cwd = self.cwd(&args)?;
            let background = args.get("background").and_then(Value::as_bool).unwrap_or(false);
            if background && self.processes.is_none() {
                return Err("background processes are not available here".into());
            }
            self.guard.check_command("terminal", command, &cwd).await?;

            if let (true, Some(pm)) = (background, &self.processes) {
                let id = pm.start(command, &cwd)?;
                return Ok(format!("Started process {id} in {}. Use `process` with action poll, log, wait, write or kill.", cwd.display()));
            }
            let secs = args.get("timeout_secs").and_then(Value::as_u64).unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, MAX_TIMEOUT_SECS);
            let child = shell(command)
                .current_dir(&cwd)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("could not start the shell: {e}"))?;
            let pid = child.id();
            match tokio::time::timeout(Duration::from_secs(secs), child.wait_with_output()).await {
                Ok(Ok(out)) => Ok(format!(
                    "exit code: {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
                    out.status.code().map_or("killed by a signal".into(), |c| c.to_string()),
                    tail(&out.stdout, MAX_STREAM_CHARS),
                    tail(&out.stderr, MAX_STREAM_CHARS),
                )),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => {
                    kill_tree(pid);
                    Err(format!("timed out after {secs}s and was stopped; use `background` for long-running commands"))
                }
            }
        }
        .boxed()
    }
}

struct Log {
    bytes: Vec<u8>,
    /// Bytes ever written; `bytes` holds the last `MAX_LOG_BYTES` of them.
    total: usize,
    /// Position in `total` up to which `poll` has returned output.
    polled: usize,
}

impl Log {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        self.total += chunk.len();
        if self.bytes.len() > MAX_LOG_BYTES {
            self.bytes.drain(..self.bytes.len() - MAX_LOG_BYTES);
        }
    }

    /// Output not yet returned by a previous poll.
    fn unread(&mut self) -> String {
        let start = self.total - self.bytes.len();
        let from = self.polled.max(start) - start;
        self.polled = self.total;
        String::from_utf8_lossy(&self.bytes[from..]).into_owned()
    }
}

struct Proc {
    id: u32,
    command: String,
    cwd: PathBuf,
    child: Mutex<Child>,
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    log: Arc<Mutex<Log>>,
}

impl Proc {
    fn status(&self) -> String {
        match self.child.lock().unwrap().try_wait() {
            Ok(None) => "running".into(),
            Ok(Some(s)) => s.code().map_or("exited (signal)".into(), |c| format!("exited with code {c}")),
            Err(e) => format!("unknown ({e})"),
        }
    }

    fn running(&self) -> bool {
        matches!(self.child.lock().unwrap().try_wait(), Ok(None))
    }
}

/// Background processes for the whole app; outlives single chat turns.
#[derive(Default)]
pub struct ProcessManager {
    procs: Mutex<Vec<Arc<Proc>>>,
    next: AtomicU32,
}

impl ProcessManager {
    fn start(&self, command: &str, cwd: &Path) -> Result<u32, String> {
        let mut child = shell(command)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not start the shell: {e}"))?;
        let log = Arc::new(Mutex::new(Log { bytes: Vec::new(), total: 0, polled: 0 }));
        if let Some(out) = child.stdout.take() {
            tokio::spawn(pump(out, log.clone()));
        }
        if let Some(err) = child.stderr.take() {
            tokio::spawn(pump(err, log.clone()));
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let stdin = tokio::sync::Mutex::new(child.stdin.take());
        let proc = Proc { id, command: command.into(), cwd: cwd.into(), child: Mutex::new(child), stdin, log };
        self.procs.lock().unwrap().push(Arc::new(proc));
        Ok(id)
    }

    fn get(&self, id: u32) -> Result<Arc<Proc>, String> {
        self.procs.lock().unwrap().iter().find(|p| p.id == id).cloned().ok_or_else(|| format!("no process with id {id}"))
    }

    /// Called when the app quits.
    pub fn kill_all(&self) {
        for p in self.procs.lock().unwrap().drain(..) {
            if p.running() {
                kill_tree(p.child.lock().unwrap().id());
            }
        }
    }
}

impl Drop for ProcessManager {
    fn drop(&mut self) {
        self.kill_all();
    }
}

async fn pump(mut from: impl AsyncRead + Unpin, log: Arc<Mutex<Log>>) {
    let mut buf = [0u8; 8192];
    while let Ok(n) = from.read(&mut buf).await {
        if n == 0 {
            break;
        }
        log.lock().unwrap().push(&buf[..n]);
    }
}

pub struct Process {
    pub processes: Arc<ProcessManager>,
}

impl Tool for Process {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "process",
            "Manage background commands started with `terminal` and `background: true`. Actions: list; poll (new output \
             since last poll); log (recent output); wait (until exit or timeout); kill; write (send text to stdin).",
            json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "poll", "log", "wait", "kill", "write"] },
                    "id": { "type": "integer" },
                    "input": { "type": "string", "description": "For write: text to send; include \\n to submit a line" },
                    "timeout_secs": { "type": "integer", "description": "For wait: default 30, at most 600" }
                },
                "required": ["action"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let action = arg(&args, "action")?;
            if action == "list" {
                let procs = self.processes.procs.lock().unwrap().clone();
                if procs.is_empty() {
                    return Ok("No background processes.".into());
                }
                return Ok(procs
                    .iter()
                    .map(|p| format!("{}: {} [{}] in {}", p.id, p.command, p.status(), p.cwd.display()))
                    .collect::<Vec<_>>()
                    .join("\n"));
            }
            let id = args.get("id").and_then(Value::as_u64).ok_or("missing integer argument `id`")? as u32;
            let p = self.processes.get(id)?;
            match action {
                "poll" => {
                    let out = p.log.lock().unwrap().unread();
                    Ok(format!("status: {}\n{}", p.status(), if out.is_empty() { "(no new output)".into() } else { tail(out.as_bytes(), 12_000) }))
                }
                "log" => {
                    let bytes = p.log.lock().unwrap().bytes.clone();
                    Ok(format!("status: {}\n{}", p.status(), tail(&bytes, 12_000)))
                }
                "wait" => {
                    let secs = args.get("timeout_secs").and_then(Value::as_u64).unwrap_or(30).clamp(1, MAX_TIMEOUT_SECS);
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
                    // ponytail: polls every 200 ms; a waiter task per process if this ever matters.
                    while p.running() && tokio::time::Instant::now() < deadline {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    let out = p.log.lock().unwrap().unread();
                    Ok(format!("status: {}\n{}", p.status(), tail(out.as_bytes(), 12_000)))
                }
                "kill" => {
                    if p.running() {
                        kill_tree(p.child.lock().unwrap().id());
                    }
                    Ok(format!("Killed process {id}."))
                }
                "write" => {
                    let input = arg(&args, "input")?;
                    let mut stdin = p.stdin.lock().await;
                    let pipe = stdin.as_mut().ok_or("stdin is closed")?;
                    pipe.write_all(input.as_bytes()).await.map_err(|e| e.to_string())?;
                    pipe.flush().await.map_err(|e| e.to_string())?;
                    Ok(format!("Sent {} bytes to process {id}.", input.len()))
                }
                other => Err(format!("unknown action `{other}`")),
            }
        }
        .boxed()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn background_process_poll_write_kill() {
        let pm = Arc::new(ProcessManager::default());
        let id = pm.start("read line; echo got $line; sleep 30", &std::env::temp_dir()).unwrap();
        let tool = Process { processes: pm.clone() };
        let call = |v: Value| tool.call(v);
        call(json!({"action": "write", "id": id, "input": "hi\n"})).await.unwrap();
        let mut out = String::new();
        for _ in 0..50 {
            out = call(json!({"action": "poll", "id": id})).await.unwrap();
            if out.contains("got hi") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(out.contains("got hi") && out.contains("running"), "{out}");
        call(json!({"action": "kill", "id": id})).await.unwrap();
        let done = call(json!({"action": "wait", "id": id, "timeout_secs": 5})).await.unwrap();
        assert!(!done.contains("status: running"), "{done}");
    }
}
