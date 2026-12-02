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

/// Coding mode's Docker sandbox: commands inside `project` run in a throwaway
/// container that only has the project folder mounted, so they need no approval.
#[derive(Debug, Clone, PartialEq)]
pub struct Sandbox {
    pub image: String,
    /// Resolved (canonical) project folder.
    pub project: PathBuf,
}

static NEXT_CONTAINER: AtomicU32 = AtomicU32::new(1);

impl Sandbox {
    /// `docker` arguments that run `command` in `cwd` inside a container named
    /// `name`, or `None` when `cwd` is outside the project (it then runs on the host).
    pub fn argv(&self, command: &str, cwd: &Path, name: &str, stdin: bool) -> Option<Vec<String>> {
        let rel = cwd.strip_prefix(&self.project).ok()?;
        let mut workdir = String::from("/workspace");
        for part in rel.components() {
            workdir.push('/');
            workdir.push_str(&part.as_os_str().to_string_lossy());
        }
        let mut a: Vec<String> = ["run", "--rm", "--init", "--name", name, "--label", "dev.archer.sandbox=1"].map(String::from).into();
        if stdin {
            a.push("-i".into());
        }
        // Docker Desktop maps file ownership itself; on Linux run as the folder's owner so
        // files the command creates are not owned by root.
        #[cfg(target_os = "linux")]
        if let Ok(meta) = std::fs::metadata(&self.project) {
            use std::os::unix::fs::MetadataExt;
            a.extend(["--user".into(), format!("{}:{}", meta.uid(), meta.gid()), "-e".into(), "HOME=/tmp".into()]);
        }
        a.extend(["-v".into(), format!("{}:/workspace", self.project.display()), "-w".into(), workdir, self.image.clone()]);
        a.extend(["sh".into(), "-c".into(), command.into()]);
        Some(a)
    }
}

/// A unique container name for one sandboxed command.
fn container_name() -> String {
    format!("archer-{}-{}", std::process::id(), NEXT_CONTAINER.fetch_add(1, Ordering::Relaxed))
}

/// `Ok(server version)` when Docker is installed and its daemon answers, else
/// what to install or start.
pub async fn docker_status() -> Result<String, String> {
    let out = Command::new("docker").args(["info", "--format", "{{.ServerVersion}}"]).stdin(Stdio::null()).kill_on_drop(true).output();
    match tokio::time::timeout(Duration::from_secs(8), out).await {
        Ok(Ok(o)) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        Ok(Ok(_)) | Err(_) => Err("Docker is installed but not running. Start Docker Desktop (or the docker service on Linux).".into()),
        Ok(Err(_)) => Err(DOCKER_INSTALL_HINT.into()),
    }
}

pub const DOCKER_INSTALL_HINT: &str = "Docker is not installed. Install Docker Desktop (macOS, Windows: \
     https://www.docker.com/products/docker-desktop/) or Docker Engine (Linux: https://docs.docker.com/engine/install/), then start it.";

/// Removes a sandbox container; killing the `docker run` client alone leaves it running.
fn remove_container(name: Option<&str>) {
    if let Some(name) = name {
        let _ = std::process::Command::new("docker").args(["rm", "-f", name]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// The process to spawn: the shell on the host, or `docker run` when sandboxed.
fn command_for(command: &str, sandbox: Option<&Sandbox>, cwd: &Path, stdin: bool) -> (Command, Option<String>) {
    let Some((argv, name)) = sandbox.and_then(|s| {
        let name = container_name();
        s.argv(command, cwd, &name, stdin).map(|a| (a, name))
    }) else {
        return (shell(command), None);
    };
    let mut c = Command::new("docker");
    c.args(argv);
    #[cfg(not(windows))]
    c.process_group(0);
    c.kill_on_drop(true);
    (c, Some(name))
}

/// Stops the process and everything it started.
pub(crate) fn kill_tree(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).status();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("kill").args(["-KILL", &format!("-{pid}")]).status();
}

pub(crate) fn tail(bytes: &[u8], max: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let count = text.chars().count();
    if count <= max {
        return text.trim_end().to_string();
    }
    let cut: String = text.chars().skip(count - max).collect();
    format!("[{} earlier characters cut]\n{}", count - max, cut.trim_end())
}

/// Terminal output as plain text: escape sequences removed, and a carriage
/// return keeps only what was printed after it (progress bars, prompts).
pub fn plain_text(raw: &str) -> String {
    static ESC: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let esc = ESC.get_or_init(|| {
        regex::Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][0-9A-Za-z]|\x1b[@-Z\\-_=>]").unwrap()
    });
    esc.replace_all(raw, "")
        .split('\n')
        .map(|line| {
            let line = line.trim_end_matches('\r');
            let line = line.rsplit('\r').next().unwrap_or(line);
            line.chars().filter(|c| *c == '\t' || !c.is_control()).collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The last `n` lines of `text`.
pub fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

pub struct Terminal {
    pub roots: Arc<Vec<PathBuf>>,
    pub guard: Arc<Guard>,
    pub working_folder: Option<PathBuf>,
    pub processes: Option<Arc<ProcessManager>>,
    /// Coding mode with Docker: commands inside the project run there without approval.
    pub sandbox: Option<Sandbox>,
}

/// The `cwd` argument, else the chat's working folder; either must sit inside an approved folder.
pub(crate) fn folder_arg(roots: &[PathBuf], working_folder: Option<&Path>, args: &Value) -> Result<PathBuf, String> {
    let dir = match (args.get("cwd").and_then(Value::as_str).filter(|c| !c.is_empty()), working_folder) {
        (Some(c), _) => resolve(roots, c)?,
        (None, Some(w)) => resolve(roots, &w.to_string_lossy())?,
        (None, None) => return Err("give `cwd`: an absolute folder inside an approved folder".into()),
    };
    if dir.is_dir() { Ok(dir) } else { Err(format!("{} is not a folder", dir.display())) }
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
            let cwd = folder_arg(&self.roots, self.working_folder.as_deref(), &args)?;
            let background = args.get("background").and_then(Value::as_bool).unwrap_or(false);
            if background && self.processes.is_none() {
                return Err("background processes are not available here".into());
            }
            let sandbox = self.sandbox.as_ref().filter(|s| cwd.starts_with(&s.project));
            match sandbox {
                Some(s) => self.guard.check_sandboxed("terminal", command, &s.image)?,
                None => self.guard.check_command("terminal", command, &cwd).await?,
            }

            if let (true, Some(pm)) = (background, &self.processes) {
                let id = pm.start(command, &cwd, sandbox)?;
                return Ok(format!("Started process {id} in {}. Use `process` with action poll, log, wait, write or kill.", cwd.display()));
            }
            let secs = args.get("timeout_secs").and_then(Value::as_u64).unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, MAX_TIMEOUT_SECS);
            let (mut cmd, container) = command_for(command, sandbox, &cwd, false);
            let child = cmd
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
                    remove_container(container.as_deref());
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
    /// Sandbox container to remove when killed.
    container: Option<String>,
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

    fn kill(&self) {
        if self.running() {
            kill_tree(self.child.lock().unwrap().id());
            remove_container(self.container.as_deref());
        }
    }
}

/// Background processes for the whole app; outlives single chat turns.
#[derive(Default)]
pub struct ProcessManager {
    procs: Mutex<Vec<Arc<Proc>>>,
    next: AtomicU32,
}

impl ProcessManager {
    fn start(&self, command: &str, cwd: &Path, sandbox: Option<&Sandbox>) -> Result<u32, String> {
        let (mut cmd, container) = command_for(command, sandbox, cwd, true);
        let mut child = cmd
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
        let proc = Proc { id, command: command.into(), cwd: cwd.into(), child: Mutex::new(child), stdin, log, container };
        self.procs.lock().unwrap().push(Arc::new(proc));
        Ok(id)
    }

    /// (id, command, running) for every process, for the terminal pane's tabs.
    pub fn list(&self) -> Vec<(u32, String, bool)> {
        self.procs.lock().unwrap().iter().map(|p| (p.id, p.command.clone(), p.running())).collect()
    }

    /// Output from byte offset `from` (clamped to what is still kept), the
    /// new offset to pass next time, and whether it still runs.
    pub fn output(&self, id: u32, from: usize) -> Result<(String, usize, bool), String> {
        let p = self.get(id)?;
        let log = p.log.lock().unwrap();
        let start = log.total - log.bytes.len();
        let text = String::from_utf8_lossy(&log.bytes[from.clamp(start, log.total) - start..]).into_owned();
        Ok((text, log.total, p.running()))
    }

    pub fn kill(&self, id: u32) -> Result<(), String> {
        self.get(id)?.kill();
        Ok(())
    }

    fn get(&self, id: u32) -> Result<Arc<Proc>, String> {
        self.procs.lock().unwrap().iter().find(|p| p.id == id).cloned().ok_or_else(|| format!("no process with id {id}"))
    }

    /// Called when the app quits.
    pub fn kill_all(&self) {
        for p in self.procs.lock().unwrap().drain(..) {
            p.kill();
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
                    p.kill();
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

#[cfg(test)]
mod text_tests {
    use super::*;

    #[test]
    fn sandbox_mounts_only_the_project_and_maps_the_folder() {
        let s = Sandbox { image: "rust:1".into(), project: PathBuf::from("/home/me/proj") };
        let a = s.argv("cargo test", Path::new("/home/me/proj/crates/core"), "archer-1-1", false).unwrap();
        let joined = a.join(" ");
        assert!(joined.starts_with("run --rm --init --name archer-1-1"), "{joined}");
        assert!(joined.contains("-v /home/me/proj:/workspace -w /workspace/crates/core rust:1 sh -c"), "{joined}");
        assert_eq!(a.last().unwrap(), "cargo test", "the command stays one argument, unquoted");
        assert!(!a.contains(&"-i".to_string()));
        assert!(s.argv("ls", Path::new("/home/me/proj"), "n", true).unwrap().contains(&"-i".to_string()));
        assert_eq!(s.argv("ls", Path::new("/home/me/proj/"), "n", false).unwrap().iter().filter(|x| *x == "/workspace").count(), 1);
        assert!(s.argv("ls", Path::new("/home/me/other"), "n", false).is_none(), "outside the project runs on the host");
        assert!(s.argv("ls", Path::new("/home/me/proj-evil"), "n", false).is_none(), "sibling folder with a shared prefix");
    }

    #[test]
    fn plain_text_strips_escapes_and_overwrites() {
        let raw = "\x1b[1;32m$\x1b[0m ls\r\nfile.txt\r\n10%\r50%\r100%\r\n\x1b]0;title\x07done\x1b[K";
        assert_eq!(plain_text(raw), "$ ls\nfile.txt\n100%\ndone");
        assert_eq!(last_lines("a\nb\nc\n", 2), "b\nc");
        assert_eq!(last_lines("a", 5), "a");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn background_process_poll_write_kill() {
        let pm = Arc::new(ProcessManager::default());
        let id = pm.start("read line; echo got $line; sleep 30", &std::env::temp_dir(), None).unwrap();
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
