//! `execute_code`: runs a short Python (or Node, when Python is missing)
//! script in a fresh temp folder with a timeout, an output cap and a scrubbed
//! environment. The script can call Archer's read-only tools through a tiny
//! helper module (`archer`) that talks to a token-guarded socket on
//! 127.0.0.1, so it can loop over files or filter big outputs before they
//! reach the model. The owner approves every run, like a terminal command.
//!
//! ponytail: the approval card is the control, not a sandbox. The script
//! runs with the owner's permissions; only the environment is cleaned.

use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command;

use super::safety::Guard;
use super::terminal::{kill_tree, tail};
use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_SECS: u64 = 300;
const MAX_STREAM_CHARS: usize = 8_000;
const MAX_CODE_BYTES: usize = 100 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Lang {
    Python,
    Node,
}

impl Lang {
    fn label(self) -> &'static str {
        match self {
            Lang::Python => "Python",
            Lang::Node => "Node.js",
        }
    }
}

/// The interpreter to use: `python3`, then `python`, then `node`. Looked up once.
pub fn detect() -> Option<(&'static str, Lang)> {
    static FOUND: OnceLock<Option<(&'static str, Lang)>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let works = |p: &str| std::process::Command::new(p).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        [("python3", Lang::Python), ("python", Lang::Python), ("node", Lang::Node)].into_iter().find(|(p, _)| works(p))
    })
}

const PY_HELPER: &str = r#""""Archer's read-only tools. Call any of them by name with keyword arguments,
for example archer.read_file(path="/abs/file") or archer.search_files(query="TODO").
Errors raise RuntimeError."""
import json, os, socket

def call(tool, **args):
    with socket.create_connection(("127.0.0.1", int(os.environ["ARCHER_PORT"]))) as s:
        f = s.makefile("rw", encoding="utf-8")
        f.write(json.dumps({"token": os.environ["ARCHER_TOKEN"], "tool": tool, "args": args}) + "\n")
        f.flush()
        reply = json.loads(f.readline())
    if not reply["ok"]:
        raise RuntimeError(reply["result"])
    return reply["result"]

def __getattr__(name):
    if name.startswith("__"):
        raise AttributeError(name)
    return lambda **args: call(name, **args)
"#;

const JS_HELPER: &str = r#"// Archer's read-only tools: `await archer.read_file({ path: '/abs/file' })`. Errors reject.
import net from 'node:net'
export function call(tool, args = {}) {
  return new Promise((resolve, reject) => {
    const s = net.connect(Number(process.env.ARCHER_PORT), '127.0.0.1')
    let buf = ''
    s.setEncoding('utf8')
    s.on('data', (d) => {
      buf += d
      const i = buf.indexOf('\n')
      if (i < 0) return
      s.end()
      const r = JSON.parse(buf.slice(0, i))
      r.ok ? resolve(r.result) : reject(new Error(r.result))
    })
    s.on('error', reject)
    s.write(JSON.stringify({ token: process.env.ARCHER_TOKEN, tool, args }) + '\n')
  })
}
export default new Proxy({ call }, { get: (t, name) => t[name] ?? ((args) => call(name, args)) })
"#;

static NEXT_RUN: AtomicU32 = AtomicU32::new(0);

/// Unguessable enough for a socket only this machine can reach.
fn token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut a = std::collections::hash_map::RandomState::new().build_hasher();
    a.write_u128(nanos);
    let mut b = std::collections::hash_map::RandomState::new().build_hasher();
    b.write_u64(a.finish() ^ std::process::id() as u64);
    format!("{:016x}{:016x}", a.finish(), b.finish())
}

/// Variables passed through; everything else (API keys, tokens) is dropped.
const KEEP_ENV: &[&str] = &["PATH", "SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT"];

/// Runs `code` with `program`. Ok is the exit code and both output streams.
pub async fn run(program: &str, lang: Lang, code: &str, timeout: Duration, helpers: Arc<Vec<Box<dyn Tool>>>) -> Result<String, String> {
    let dir = std::env::temp_dir().join(format!("archer-code-{}-{}", std::process::id(), NEXT_RUN.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make a temp folder: {e}"))?;
    let result = run_in(&dir, program, lang, code, timeout, helpers).await;
    let _ = std::fs::remove_dir_all(&dir);
    result
}

async fn run_in(dir: &Path, program: &str, lang: Lang, code: &str, timeout: Duration, helpers: Arc<Vec<Box<dyn Tool>>>) -> Result<String, String> {
    let (script, helper, helper_text) = match lang {
        Lang::Python => ("main.py", "archer.py", PY_HELPER),
        Lang::Node => ("main.mjs", "archer.mjs", JS_HELPER),
    };
    std::fs::write(dir.join(helper), helper_text).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(script), code).map_err(|e| e.to_string())?;

    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| format!("could not open the helper socket: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let token = token();
    let server = tokio::spawn(serve(listener, token.clone(), helpers));

    let mut cmd = Command::new(program);
    cmd.arg(script).current_dir(dir).env_clear();
    for key in KEEP_ENV {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
    let tmp: &Path = dir;
    cmd.envs([("HOME", tmp), ("USERPROFILE", tmp), ("TMPDIR", tmp), ("TEMP", tmp), ("TMP", tmp)])
        .env("LANG", "C.UTF-8")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("ARCHER_PORT", port.to_string())
        .env("ARCHER_TOKEN", &token)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd.spawn().map_err(|e| format!("could not start {program}: {e}"));
    let result = match child {
        Err(e) => Err(e),
        Ok(child) => {
            let pid = child.id();
            match tokio::time::timeout(timeout, child.wait_with_output()).await {
                Ok(Ok(out)) => Ok(format!(
                    "exit code: {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
                    out.status.code().map_or("killed by a signal".into(), |c| c.to_string()),
                    tail(&out.stdout, MAX_STREAM_CHARS),
                    tail(&out.stderr, MAX_STREAM_CHARS),
                )),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => {
                    kill_tree(pid);
                    Err(format!("timed out after {}s and was stopped", timeout.as_secs()))
                }
            }
        }
    };
    server.abort();
    result
}

/// Answers one JSON line per connection: `{token, tool, args}` -> `{ok, result}`.
async fn serve(listener: TcpListener, token: String, helpers: Arc<Vec<Box<dyn Tool>>>) {
    while let Ok((stream, _)) = listener.accept().await {
        let (token, helpers) = (token.clone(), helpers.clone());
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            if BufReader::new(read).read_line(&mut line).await.is_err() {
                return;
            }
            let reply = match handle(&line, &token, &helpers).await {
                Ok(r) => json!({ "ok": true, "result": r }),
                Err(e) => json!({ "ok": false, "result": e }),
            };
            let _ = write.write_all(format!("{reply}\n").as_bytes()).await;
        });
    }
}

async fn handle(line: &str, token: &str, helpers: &[Box<dyn Tool>]) -> Result<String, String> {
    let req: Value = serde_json::from_str(line).map_err(|e| format!("bad request: {e}"))?;
    if req.get("token").and_then(Value::as_str) != Some(token) {
        return Err("bad token".into());
    }
    let name = arg(&req, "tool")?;
    let tool = helpers.iter().find(|t| t.spec().function.name == name).ok_or_else(|| {
        let names: Vec<String> = helpers.iter().map(|t| t.spec().function.name).collect();
        format!("no read-only tool `{name}`; available: {}", names.join(", "))
    })?;
    tool.call(req.get("args").cloned().unwrap_or(json!({}))).await
}

pub struct ExecuteCode {
    pub program: &'static str,
    pub lang: Lang,
    pub guard: Arc<Guard>,
    /// Read-only tools the script may call.
    pub helpers: Arc<Vec<Box<dyn Tool>>>,
}

impl Tool for ExecuteCode {
    fn spec(&self) -> ToolSpec {
        let names: Vec<String> = self.helpers.iter().map(|t| t.spec().function.name).collect();
        let usage = match self.lang {
            Lang::Python => "`import archer` then e.g. `archer.read_file(path=...)` (keyword arguments, returns the tool's text)",
            Lang::Node => "the script is an ES module; `import archer from './archer.mjs'` then e.g. `await archer.read_file({ path })`",
        };
        ToolSpec::function(
            "execute_code",
            &format!(
                "Run a {} script in an empty temp folder and return its exit code and output. Use it to loop over many files \
                 or filter large output before reading it. No environment secrets; the owner approves each run. \
                 Read-only Archer tools are available: {usage}. Tools: {}.",
                self.lang.label(),
                if names.is_empty() { "none enabled".into() } else { names.join(", ") }
            ),
            json!({
                "type": "object",
                "properties": {
                    "code": { "type": "string", "description": "The script; print what you want back" },
                    "timeout_secs": { "type": "integer", "description": "Default 30, at most 300" }
                },
                "required": ["code"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let code = arg(&args, "code")?;
            if code.trim().is_empty() {
                return Err("code is empty".into());
            }
            if code.len() > MAX_CODE_BYTES {
                return Err("code is over the 100 KB limit".into());
            }
            self.guard.check_code("execute_code", self.lang.label(), code).await?;
            let secs = args.get("timeout_secs").and_then(Value::as_u64).unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, MAX_TIMEOUT_SECS);
            run(self.program, self.lang, code, Duration::from_secs(secs), self.helpers.clone()).await
        }
        .boxed()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    struct Echo;
    impl Tool for Echo {
        fn spec(&self) -> ToolSpec {
            ToolSpec::function("echo", "", json!({}))
        }
        fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
            async move { Ok(format!("echo:{}", args["word"].as_str().unwrap_or(""))) }.boxed()
        }
    }

    fn script(lang: Lang, py: &str, js: &str) -> String {
        if lang == Lang::Python { py.into() } else { js.into() }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn times_out_scrubs_env_and_reaches_helpers() {
        let Some((program, lang)) = detect() else { return };
        let helpers: Arc<Vec<Box<dyn Tool>>> = Arc::new(vec![Box::new(Echo)]);

        let spin = script(lang, "import time\nwhile True: time.sleep(0.05)\n", "setInterval(() => {}, 1000)\n");
        let started = std::time::Instant::now();
        let err = run(program, lang, &spin, Duration::from_secs(1), helpers.clone()).await.unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));

        // SAFETY: tests in this module do not read the environment concurrently.
        unsafe { std::env::set_var("ARCHER_TEST_SECRET", "hunter2") };
        let env = script(lang, "import os\nprint(sorted(os.environ.items()))\n", "console.log(JSON.stringify(process.env))\n");
        let out = run(program, lang, &env, Duration::from_secs(20), helpers.clone()).await.unwrap();
        assert!(out.contains("exit code: 0") && out.contains("ARCHER_PORT"), "{out}");
        assert!(!out.contains("hunter2") && !out.contains("ARCHER_TEST_SECRET"), "secret leaked: {out}");

        let call = script(
            lang,
            "import archer\nprint(archer.echo(word='hi'))\ntry:\n    archer.nope()\nexcept RuntimeError as e:\n    print('err', e)\n",
            "import archer from './archer.mjs'\nconsole.log(await archer.echo({ word: 'hi' }))\ntry { await archer.nope() } catch (e) { console.log('err', e.message) }\n",
        );
        let out = run(program, lang, &call, Duration::from_secs(20), helpers).await.unwrap();
        assert!(out.contains("echo:hi") && out.contains("err no read-only tool `nope`"), "{out}");
    }
}
