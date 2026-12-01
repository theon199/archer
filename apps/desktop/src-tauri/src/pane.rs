//! The terminal pane: interactive shells on a PTY that the owner types into,
//! plus read-only tabs for background commands the `process` tool started.
//! The model reads either kind with `read_terminal`. Closing a tab in the UI
//! only hides it; processes stop when the owner kills them or the app quits.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use archer_core::llm::ToolSpec;
use archer_core::tools::terminal::{ProcessManager, last_lines, plain_text};
use archer_core::tools::{Tool, ToolResult};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::chat::ChatState;

/// Raw output kept per shell for `read_terminal` and for redrawing a reopened tab.
const MAX_BUFFER: usize = 256 * 1024;

struct Shell {
    id: u32,
    title: String,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl Shell {
    fn running(&self) -> bool {
        matches!(self.child.lock().unwrap().try_wait(), Ok(None))
    }
}

#[derive(Default)]
pub struct Panes {
    shells: Mutex<Vec<Arc<Shell>>>,
    next: AtomicU32,
}

#[derive(Clone, Serialize)]
struct Output {
    id: String,
    data: String,
}

/// Decodes as much of `pending` as is complete UTF-8, keeping a split character for the next read.
fn take_utf8(pending: &mut Vec<u8>) -> String {
    let valid = match std::str::from_utf8(pending) {
        Ok(_) => pending.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        Err(_) => pending.len(),
    };
    let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
    pending.drain(..valid);
    text
}

impl Panes {
    /// `on_event(id, Some(text))` for output, `on_event(id, None)` once the shell exits.
    fn open(&self, cwd: PathBuf, rows: u16, cols: u16, on_event: impl Fn(u32, Option<String>) + Send + 'static) -> Result<u32, String> {
        let size = PtySize { rows: rows.max(2), cols: cols.max(10), pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).map_err(|e| format!("could not open a terminal: {e}"))?;
        let mut cmd = CommandBuilder::new_default_prog();
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(cmd).map_err(|e| format!("could not start the shell: {e}"))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let title = cwd.file_name().map_or_else(|| cwd.display().to_string(), |n| n.to_string_lossy().into_owned());
        self.shells.lock().unwrap().push(Arc::new(Shell {
            id,
            title,
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child: Mutex::new(child),
            buffer: buffer.clone(),
        }));
        // The PTY reader blocks, so it gets a thread of its own.
        std::thread::spawn(move || {
            let (mut chunk, mut pending) = ([0u8; 8192], Vec::new());
            while let Ok(n) = reader.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                {
                    let mut b = buffer.lock().unwrap();
                    b.extend_from_slice(&chunk[..n]);
                    if b.len() > MAX_BUFFER {
                        let cut = b.len() - MAX_BUFFER;
                        b.drain(..cut);
                    }
                }
                pending.extend_from_slice(&chunk[..n]);
                let data = take_utf8(&mut pending);
                if !data.is_empty() {
                    on_event(id, Some(data));
                }
            }
            on_event(id, None);
        });
        Ok(id)
    }

    fn get(&self, id: u32) -> Result<Arc<Shell>, String> {
        self.shells.lock().unwrap().iter().find(|s| s.id == id).cloned().ok_or_else(|| format!("no terminal shell-{id}"))
    }

    fn text(&self, id: u32) -> Result<String, String> {
        let shell = self.get(id)?;
        let raw = shell.buffer.lock().unwrap().clone();
        Ok(plain_text(&String::from_utf8_lossy(&raw)))
    }

    pub fn kill_all(&self) {
        for s in self.shells.lock().unwrap().drain(..) {
            let _ = s.child.lock().unwrap().kill();
        }
    }
}

#[derive(Serialize)]
pub struct PaneInfo {
    /// `shell-N` or `process-N`.
    id: String,
    kind: &'static str,
    title: String,
    running: bool,
}

fn list(panes: &Panes, processes: &ProcessManager) -> Vec<PaneInfo> {
    let shells = panes.shells.lock().unwrap().iter().map(|s| PaneInfo {
        id: format!("shell-{}", s.id),
        kind: "shell",
        title: s.title.clone(),
        running: s.running(),
    }).collect::<Vec<_>>();
    let procs = processes.list().into_iter().map(|(id, command, running)| PaneInfo {
        id: format!("process-{id}"),
        kind: "process",
        title: command,
        running,
    });
    shells.into_iter().chain(procs).collect()
}

/// Splits `shell-3` into ("shell", 3).
fn parse_id(id: &str) -> Result<(&str, u32), String> {
    let (kind, n) = id.rsplit_once('-').ok_or_else(|| format!("bad pane id `{id}`; use one from the list"))?;
    let n = n.parse().map_err(|_| format!("bad pane id `{id}`"))?;
    match kind {
        "shell" | "process" => Ok((kind, n)),
        _ => Err(format!("bad pane id `{id}`; use shell-N or process-N")),
    }
}

#[tauri::command]
pub fn pane_list(panes: State<Arc<Panes>>, chat: State<ChatState>) -> Vec<PaneInfo> {
    list(&panes, &chat.processes)
}

/// Starts the owner's default shell in `cwd` (their home folder when absent).
#[tauri::command]
pub fn shell_open(app: AppHandle, panes: State<Arc<Panes>>, cwd: Option<String>, rows: u16, cols: u16) -> Result<String, String> {
    let dir = match cwd.filter(|c| !c.is_empty()) {
        Some(c) => PathBuf::from(c),
        None => app.path().home_dir().map_err(|e| e.to_string())?,
    };
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    let id = panes.open(dir, rows, cols, move |id, data| {
        let _ = match data {
            Some(data) => app.emit("pane-output", Output { id: format!("shell-{id}"), data }),
            None => app.emit("pane-exit", format!("shell-{id}")),
        };
    })?;
    Ok(format!("shell-{id}"))
}

#[tauri::command]
pub fn shell_write(panes: State<Arc<Panes>>, id: u32, data: String) -> Result<(), String> {
    let shell = panes.get(id)?;
    let mut w = shell.writer.lock().unwrap();
    w.write_all(data.as_bytes()).and_then(|_| w.flush()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn shell_resize(panes: State<Arc<Panes>>, id: u32, rows: u16, cols: u16) -> Result<(), String> {
    let size = PtySize { rows: rows.max(2), cols: cols.max(10), pixel_width: 0, pixel_height: 0 };
    panes.get(id)?.master.lock().unwrap().resize(size).map_err(|e| e.to_string())
}

/// Raw output so far, to redraw a tab that was hidden or remounted.
#[tauri::command]
pub fn shell_snapshot(panes: State<Arc<Panes>>, id: u32) -> Result<String, String> {
    let shell = panes.get(id)?;
    let raw = shell.buffer.lock().unwrap().clone();
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

#[tauri::command]
pub fn shell_kill(panes: State<Arc<Panes>>, id: u32) -> Result<(), String> {
    let shell = panes.get(id)?;
    let _ = shell.child.lock().unwrap().kill();
    panes.shells.lock().unwrap().retain(|s| s.id != id);
    Ok(())
}

#[derive(Serialize)]
pub struct ProcessOutput {
    data: String,
    /// Pass back as `from` next time.
    next: usize,
    running: bool,
}

#[tauri::command]
pub fn process_output(chat: State<ChatState>, id: u32, from: usize) -> Result<ProcessOutput, String> {
    let (data, next, running) = chat.processes.output(id, from)?;
    Ok(ProcessOutput { data, next, running })
}

#[tauri::command]
pub fn process_kill(chat: State<ChatState>, id: u32) -> Result<(), String> {
    chat.processes.kill(id)
}

pub struct ReadTerminal {
    pub panes: Arc<Panes>,
    pub processes: Arc<ProcessManager>,
}

impl Tool for ReadTerminal {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "read_terminal",
            "Read the last lines of a tab in the owner's terminal pane: an interactive shell (shell-N) or a background \
             command started with `terminal` (process-N). Without `pane`, lists the tabs.",
            json!({
                "type": "object",
                "properties": {
                    "pane": { "type": "string", "description": "Tab id such as shell-1 or process-2" },
                    "lines": { "type": "integer", "description": "Default 50, at most 500" }
                }
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let Some(pane) = args.get("pane").and_then(Value::as_str).filter(|p| !p.is_empty()) else {
                let tabs = list(&self.panes, &self.processes);
                if tabs.is_empty() {
                    return Ok("The terminal pane has no tabs. The owner can open a shell there.".into());
                }
                return Ok(tabs
                    .iter()
                    .map(|t| format!("{}: {} [{}]", t.id, t.title, if t.running { "running" } else { "exited" }))
                    .collect::<Vec<_>>()
                    .join("\n"));
            };
            let n = args.get("lines").and_then(Value::as_u64).unwrap_or(50).clamp(1, 500) as usize;
            let text = match parse_id(pane)? {
                ("shell", id) => self.panes.text(id)?,
                (_, id) => plain_text(&self.processes.output(id, 0)?.0),
            };
            let out = last_lines(&text, n);
            Ok(if out.is_empty() { "(no output yet)".into() } else { out })
        }
        .boxed()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn shell_runs_input_and_text_is_readable() {
        let panes = Panes::default();
        let id = panes.open(std::env::temp_dir(), 24, 80, |_, _| {}).unwrap();
        let shell = panes.get(id).unwrap();
        shell.writer.lock().unwrap().write_all(b"echo archer-$((40+2))\n").unwrap();
        let mut text = String::new();
        for _ in 0..100 {
            text = panes.text(id).unwrap();
            if text.contains("archer-42") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(text.contains("archer-42"), "{text}");
        assert!(!text.contains('\x1b'));
        assert_eq!(parse_id("process-3").unwrap(), ("process", 3));
        assert!(parse_id("bogus").is_err());
        panes.kill_all();
    }

    #[test]
    fn utf8_split_across_reads_is_kept() {
        let mut pending = "a\u{e9}".as_bytes()[..2].to_vec();
        assert_eq!(take_utf8(&mut pending), "a");
        pending.extend_from_slice(&"\u{e9}".as_bytes()[1..]);
        assert_eq!(take_utf8(&mut pending), "\u{e9}");
    }
}
