//! Drives a local Chromium-family browser (Chrome, Chromium, Brave, Edge)
//! over the Chrome DevTools Protocol. Archer launches the installed browser
//! with its own profile folder and a debugging port on 127.0.0.1, or attaches
//! to a DevTools URL the owner set in Settings. No browser is bundled.
//!
//! Safety: only http(s) pages can be opened, typing into password fields is
//! refused, clicks on submit or purchase-looking buttons and every
//! `browser_eval` wait for the owner's approval, and every action is written
//! to the journal with the page URL.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::{FutureExt, SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::safety::Guard;
use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

/// Longest wait for one DevTools command.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------- discovery

/// Where each OS usually installs a Chromium-family browser, most common first.
/// `env` looks up environment variables (so tests can fake them).
pub fn candidates(os: &str, env: impl Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    match os {
        "macos" => {
            let apps = [
                "Google Chrome.app/Contents/MacOS/Google Chrome",
                "Chromium.app/Contents/MacOS/Chromium",
                "Brave Browser.app/Contents/MacOS/Brave Browser",
                "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            ];
            let mut out: Vec<PathBuf> = apps.iter().map(|a| Path::new("/Applications").join(a)).collect();
            if let Some(home) = env("HOME") {
                out.extend(apps.iter().map(|a| Path::new(&home).join("Applications").join(a)));
            }
            out
        }
        "windows" => {
            let rel = [
                r"Google\Chrome\Application\chrome.exe",
                r"Chromium\Application\chrome.exe",
                r"BraveSoftware\Brave-Browser\Application\brave.exe",
                r"Microsoft\Edge\Application\msedge.exe",
            ];
            ["LOCALAPPDATA", "PROGRAMFILES", "PROGRAMFILES(X86)"]
                .iter()
                .filter_map(|v| env(v))
                .flat_map(|base| rel.iter().map(move |r| Path::new(&base).join(r)))
                .collect()
        }
        _ => {
            let names = [
                "google-chrome",
                "google-chrome-stable",
                "chromium",
                "chromium-browser",
                "brave-browser",
                "brave",
                "microsoft-edge",
                "microsoft-edge-stable",
            ];
            let path = env("PATH").unwrap_or_default();
            let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
            names.iter().flat_map(|n| dirs.iter().map(move |d| d.join(n))).chain([PathBuf::from("/snap/bin/chromium")]).collect()
        }
    }
}

/// The owner's override if set (it must exist), else the first installed candidate.
pub fn find_browser(override_path: &str, candidates: &[PathBuf]) -> Result<PathBuf, String> {
    let o = override_path.trim();
    if !o.is_empty() {
        let p = PathBuf::from(o);
        return if p.is_file() { Ok(p) } else { Err(format!("the browser path in Settings does not exist: {o}")) };
    }
    candidates.iter().find(|p| p.is_file()).cloned().ok_or_else(|| {
        "no Chrome, Chromium, Brave or Edge install was found. Install one, set its path in Settings, or set a DevTools URL to attach to a running browser".into()
    })
}

fn installed_browser(override_path: &str) -> Result<PathBuf, String> {
    find_browser(override_path, &candidates(std::env::consts::OS, |k| std::env::var(k).ok()))
}

// ---------------------------------------------------------------- safety checks

/// Only http and https pages may be opened. A bare host like `example.com`
/// gets `https://` in front.
pub fn check_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let parsed = match url::Url::parse(raw) {
        Ok(u) => u,
        Err(url::ParseError::RelativeUrlWithoutBase) => {
            url::Url::parse(&format!("https://{raw}")).map_err(|e| format!("invalid URL {raw}: {e}"))?
        }
        Err(e) => return Err(format!("invalid URL {raw}: {e}")),
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("refused: only http:// and https:// pages can be opened, not `{}:`", parsed.scheme()));
    }
    Ok(parsed.to_string())
}

/// What the page says about the element a click or typing would hit.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ElementInfo {
    pub tag: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub autocomplete: String,
    pub text: String,
    pub in_form: bool,
    pub x: f64,
    pub y: f64,
}

pub fn is_password_field(e: &ElementInfo) -> bool {
    (e.tag == "input" && e.kind == "password") || e.autocomplete.contains("password")
}

/// Why a click needs approval, or `None` when it can go ahead.
/// ponytail: a word list, not a classifier; the approval card is the real control.
pub fn risky_click(e: &ElementInfo) -> Option<String> {
    let submit = (e.tag == "input" && matches!(e.kind.as_str(), "submit" | "image"))
        || (e.tag == "button" && e.in_form && matches!(e.kind.as_str(), "" | "submit"));
    if submit {
        return Some("it submits a form".into());
    }
    static WORDS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(buy|purchase|pay|payment|checkout|check out|place order|order now|complete order|confirm order|subscribe|donate|add to (cart|bag|basket)|submit|book now)\b",
        )
        .expect("static regex")
    });
    WORDS.find(&e.text).map(|m| format!("its label says \"{}\"", m.as_str()))
}

// ---------------------------------------------------------------- DevTools connection

type Reply = Result<Value, String>;

/// One WebSocket connection to a DevTools target (a tab). Replies are matched
/// to calls by id on a reader task, which also tracks JavaScript dialogs.
pub struct Cdp {
    out: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Reply>>>>,
    /// `Page.javascriptDialogOpening` params while a dialog is open.
    dialog: Arc<Mutex<Option<Value>>>,
    dialog_opened: Arc<Notify>,
    closed: Arc<AtomicBool>,
    next: AtomicU64,
}

impl Cdp {
    pub async fn connect(ws_url: &str) -> Result<Arc<Self>, String> {
        let (ws, _) = tokio_tungstenite::connect_async(ws_url).await.map_err(|e| format!("could not connect to the browser at {ws_url}: {e}"))?;
        let (mut sink, mut stream) = ws.split();
        let (out, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Reply>>>> = Arc::default();
        let dialog: Arc<Mutex<Option<Value>>> = Arc::default();
        let dialog_opened = Arc::new(Notify::new());
        let closed = Arc::new(AtomicBool::new(false));
        tokio::spawn(async move {
            while let Some(text) = rx.recv().await {
                if sink.send(WsMessage::Text(text.into())).await.is_err() {
                    break;
                }
            }
        });
        let (p, d, n, c) = (pending.clone(), dialog.clone(), dialog_opened.clone(), closed.clone());
        tokio::spawn(async move {
            while let Some(Ok(msg)) = stream.next().await {
                let WsMessage::Text(text) = msg else { continue };
                let Ok(v) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                if let Some(id) = v.get("id").and_then(Value::as_u64) {
                    if let Some(tx) = p.lock().unwrap().remove(&id) {
                        let reply = match v.get("error") {
                            Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("DevTools error").to_string()),
                            None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(reply);
                    }
                    continue;
                }
                match v.get("method").and_then(Value::as_str) {
                    Some("Page.javascriptDialogOpening") => {
                        *d.lock().unwrap() = v.get("params").cloned();
                        n.notify_waiters();
                    }
                    Some("Page.javascriptDialogClosed") => *d.lock().unwrap() = None,
                    _ => {}
                }
            }
            c.store(true, Ordering::Relaxed);
            p.lock().unwrap().clear(); // dropping the senders wakes every waiting call
        });
        let cdp = Arc::new(Self { out, pending, dialog, dialog_opened, closed, next: AtomicU64::new(1) });
        // Needed for dialog events.
        cdp.call("Page.enable", json!({})).await?;
        Ok(cdp)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// The open JavaScript dialog, if any.
    pub fn dialog(&self) -> Option<Value> {
        self.dialog.lock().unwrap().clone()
    }

    /// Sends one command and waits for its reply. If a JavaScript dialog opens
    /// meanwhile (a click that triggers `alert`, say), returns early, since the
    /// page is frozen until the dialog is answered.
    pub async fn call(&self, method: &str, params: Value) -> Reply {
        if self.is_closed() {
            return Err("the browser tab was closed".into());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let opened = self.dialog_opened.notified();
        let msg = json!({ "id": id, "method": method, "params": params }).to_string();
        if self.out.send(msg).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err("the browser connection is closed".into());
        }
        let result = tokio::select! {
            r = rx => r.unwrap_or_else(|_| Err("the browser connection closed".into())),
            _ = opened => Err(dialog_message(&self.dialog().unwrap_or_default())),
            _ = tokio::time::sleep(CALL_TIMEOUT) => Err(format!("the browser did not answer {method} within {} seconds", CALL_TIMEOUT.as_secs())),
        };
        self.pending.lock().unwrap().remove(&id);
        result
    }

    /// Runs `expression` in the page and returns its value (promises awaited).
    pub async fn eval(&self, expression: &str) -> Reply {
        let r = self
            .call("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }))
            .await?;
        if let Some(ex) = r.get("exceptionDetails") {
            let text = ex.pointer("/exception/description").or_else(|| ex.get("text")).and_then(Value::as_str).unwrap_or("script error");
            return Err(format!("the script threw: {text}"));
        }
        Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }
}

fn dialog_message(d: &Value) -> String {
    let kind = d.get("type").and_then(Value::as_str).unwrap_or("JavaScript");
    let text = d.get("message").and_then(Value::as_str).unwrap_or("");
    format!("a {kind} dialog is open on the page: \"{text}\". Answer it with browser_dialog before doing anything else.")
}

// ---------------------------------------------------------------- browser session

#[derive(Debug, Clone, Deserialize)]
struct Target {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, rename = "webSocketDebuggerUrl")]
    ws: Option<String>,
}

struct Session {
    /// `http://host:port` of the DevTools HTTP endpoint.
    http: String,
    /// The setting this session was made from, to notice a change.
    source: String,
    page: Option<(String, Arc<Cdp>)>,
    /// The browser Archer launched; killed when the session is dropped.
    _child: Option<tokio::process::Child>,
}

/// Shared by every chat; the browser and its current tab outlive a turn.
pub struct Browser {
    profile_dir: PathBuf,
    /// Where screenshots are saved.
    pub captures_dir: PathBuf,
    session: tokio::sync::Mutex<Option<Session>>,
    http: reqwest::Client,
}

/// From Settings: attach to `cdp_url` when set, else launch the browser at
/// `path` (or the first one found).
#[derive(Debug, Clone, Default)]
pub struct BrowserSettings {
    pub cdp_url: String,
    pub path: String,
}

impl Browser {
    pub fn new(profile_dir: PathBuf, captures_dir: PathBuf) -> Self {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(5)).no_proxy().build().expect("static client config");
        Self { profile_dir, captures_dir, session: tokio::sync::Mutex::new(None), http }
    }

    async fn alive(&self, http: &str) -> bool {
        matches!(self.http.get(format!("{http}/json/version")).send().await, Ok(r) if r.status().is_success())
    }

    async fn targets(&self, http: &str) -> Result<Vec<Target>, String> {
        let res = self.http.get(format!("{http}/json/list")).send().await.map_err(|e| format!("browser not reachable: {e}"))?;
        res.json().await.map_err(|e| format!("unexpected answer from the browser: {e}"))
    }

    async fn new_tab(&self, http: &str) -> Result<Target, String> {
        // Recent Chrome versions require PUT here.
        let res = self.http.put(format!("{http}/json/new?about:blank")).send().await.map_err(|e| format!("could not open a tab: {e}"))?;
        res.json().await.map_err(|e| format!("unexpected answer from the browser: {e}"))
    }

    /// Starts (or reuses) the browser session for these settings.
    async fn ensure<'a>(&self, guard: &'a mut Option<Session>, settings: &BrowserSettings) -> Result<&'a mut Session, String> {
        let source = if settings.cdp_url.trim().is_empty() { format!("launch:{}", settings.path.trim()) } else { format!("cdp:{}", settings.cdp_url.trim()) };
        let reuse = match guard.as_ref() {
            Some(s) => s.source == source && self.alive(&s.http).await,
            None => false,
        };
        if !reuse {
            *guard = None;
            let session = if settings.cdp_url.trim().is_empty() {
                self.launch(&settings.path, source).await?
            } else {
                let http = http_base(&settings.cdp_url)?;
                if !self.alive(&http).await {
                    return Err(format!("no browser answers at the DevTools URL in Settings ({http})"));
                }
                Session { http, source, page: None, _child: None }
            };
            *guard = Some(session);
        }
        Ok(guard.as_mut().expect("just set"))
    }

    async fn launch(&self, path: &str, source: String) -> Result<Session, String> {
        let exe = installed_browser(path)?;
        let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        std::fs::create_dir_all(&self.profile_dir).map_err(|e| format!("could not create the browser profile folder: {e}"))?;
        let child = tokio::process::Command::new(&exe)
            .arg(format!("--remote-debugging-port={port}"))
            .arg("--remote-debugging-address=127.0.0.1")
            .arg(format!("--user-data-dir={}", self.profile_dir.display()))
            .args(["--no-first-run", "--no-default-browser-check", "about:blank"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", exe.display()))?;
        let http = format!("http://127.0.0.1:{port}");
        for _ in 0..60 {
            if self.alive(&http).await {
                return Ok(Session { http, source, page: None, _child: Some(child) });
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Err(format!("{} started but its DevTools port did not answer within 15 seconds", exe.display()))
    }

    /// Closes the browser Archer launched (an attached one is left running).
    pub fn shutdown(&self) {
        if let Ok(mut s) = self.session.try_lock() {
            *s = None;
        }
    }

    /// The current tab, picking the first open one (or opening one) if needed.
    pub async fn page(&self, settings: &BrowserSettings) -> Result<Arc<Cdp>, String> {
        let mut guard = self.session.lock().await;
        let session = self.ensure(&mut guard, settings).await?;
        let targets = self.targets(&session.http).await?;
        if let Some((id, cdp)) = &session.page {
            if !cdp.is_closed() && targets.iter().any(|t| &t.id == id) {
                return Ok(cdp.clone());
            }
        }
        let target = match targets.into_iter().find(|t| t.kind == "page" && t.ws.is_some()) {
            Some(t) => t,
            None => self.new_tab(&session.http).await?,
        };
        let cdp = Cdp::connect(target.ws.as_deref().ok_or("the tab has no DevTools address")?).await?;
        session.page = Some((target.id, cdp.clone()));
        Ok(cdp)
    }

    /// Opens a new tab and makes it the current one.
    pub async fn open_tab(&self, settings: &BrowserSettings) -> Result<Arc<Cdp>, String> {
        let mut guard = self.session.lock().await;
        let session = self.ensure(&mut guard, settings).await?;
        let target = self.new_tab(&session.http).await?;
        let cdp = Cdp::connect(target.ws.as_deref().ok_or("the new tab has no DevTools address")?).await?;
        session.page = Some((target.id, cdp.clone()));
        Ok(cdp)
    }
}

/// A page loaded by the local browser for `web_fetch` and the search fallback.
pub struct Rendered {
    pub url: String,
    pub html: String,
    pub text: String,
}

impl Browser {
    /// Loads `url` in a throwaway tab, gives scripts a moment to run, and
    /// returns the final URL, HTML and visible text. The tab is closed after.
    pub async fn render(&self, settings: &BrowserSettings, url: &str) -> Result<Rendered, String> {
        let (http, target) = {
            let mut guard = self.session.lock().await;
            let session = self.ensure(&mut guard, settings).await?;
            (session.http.clone(), self.new_tab(&session.http).await?)
        };
        let result = async {
            let cdp = Cdp::connect(target.ws.as_deref().ok_or("the new tab has no DevTools address")?).await?;
            navigate(&cdp, url).await?;
            // ponytail: fixed settle time for client-side rendering; wait on network idle if pages come back half-built.
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let v = cdp.eval("({ url: location.href, html: document.documentElement.outerHTML, text: document.body ? document.body.innerText : '' })").await?;
            let field = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
            Ok(Rendered { url: field("url"), html: field("html"), text: field("text") })
        }
        .await;
        let _ = self.http.get(format!("{http}/json/close/{}", target.id)).send().await;
        result
    }
}

/// `http://host:port` from a DevTools URL given as http(s) or ws(s).
fn http_base(raw: &str) -> Result<String, String> {
    let u = url::Url::parse(raw.trim()).map_err(|e| format!("the DevTools URL in Settings is not valid: {e}"))?;
    let scheme = match u.scheme() {
        "http" | "ws" => "http",
        "https" | "wss" => "https",
        s => return Err(format!("the DevTools URL must start with http:// or ws://, not {s}://")),
    };
    let host = u.host_str().ok_or("the DevTools URL has no host")?;
    Ok(match u.port() {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    })
}

// ---------------------------------------------------------------- page scripts

const READ_JS: &str = r#"(() => {
  const sel = 'a[href],button,input,select,textarea,summary,[role=button],[role=link],[role=checkbox],[role=tab],[role=menuitem],[onclick],[contenteditable=""],[contenteditable=true]';
  document.querySelectorAll('[data-archer-id]').forEach(e => e.removeAttribute('data-archer-id'));
  const out = [];
  let n = 0;
  for (const el of document.querySelectorAll(sel)) {
    const r = el.getBoundingClientRect();
    const st = getComputedStyle(el);
    if (r.width === 0 || r.height === 0 || st.visibility === 'hidden' || st.display === 'none' || el.disabled) continue;
    n += 1;
    el.setAttribute('data-archer-id', String(n));
    const value = el.type === 'password' ? '' : (el.value || '');
    const label = (el.getAttribute('aria-label') || el.innerText || value || el.placeholder || el.title || el.name || el.alt || '').trim().replace(/\s+/g, ' ').slice(0, 80);
    let line = `[${n}] ${el.tagName.toLowerCase()}`;
    const type = el.getAttribute('type');
    if (type) line += ` type=${type}`;
    if (label) line += ` "${label}"`;
    if (el.tagName === 'A') line += ` -> ${(el.getAttribute('href') || '').slice(0, 100)}`;
    out.push(line);
    if (n >= 300) break;
  }
  const text = (document.body ? document.body.innerText : '').replace(/\n{3,}/g, '\n\n').slice(0, 10000);
  return { url: location.href, title: document.title, text, elements: out };
})()"#;

/// Info about element `id` (from `browser_read`), the element at x,y, or the
/// focused element when both are null. Scrolls an id'd element into view first.
fn element_js(id: Option<u64>, xy: Option<(f64, f64)>) -> String {
    let id = id.map_or("null".to_string(), |i| i.to_string());
    let (x, y) = xy.unwrap_or((0.0, 0.0));
    let by_point = xy.is_some();
    format!(
        r#"((id, x, y, byPoint) => {{
  const el = id !== null ? document.querySelector(`[data-archer-id="${{id}}"]`) : byPoint ? document.elementFromPoint(x, y) : document.activeElement;
  if (!el) return null;
  if (id !== null) el.scrollIntoView({{ block: 'center', inline: 'center' }});
  const t = el.closest('button,a,input,select,textarea,summary,[role=button],[contenteditable=""],[contenteditable=true]') || el;
  const r = el.getBoundingClientRect();
  const type = (t.getAttribute('type') || '').toLowerCase();
  const value = t.type === 'password' ? '' : (t.value || '');
  return {{
    tag: t.tagName.toLowerCase(), type, autocomplete: (t.getAttribute('autocomplete') || '').toLowerCase(),
    text: (t.innerText || value || t.getAttribute('aria-label') || t.title || '').trim().replace(/\s+/g, ' ').slice(0, 120),
    in_form: !!(t.form || t.closest('form')),
    x: byPoint ? x : r.left + r.width / 2, y: byPoint ? y : r.top + r.height / 2,
  }};
}})({id}, {x}, {y}, {by_point})"#
    )
}

fn focus_js(id: Option<u64>, clear: bool) -> String {
    let id = id.map_or("null".to_string(), |i| i.to_string());
    format!(
        r#"((id, clear) => {{
  const el = id !== null ? document.querySelector(`[data-archer-id="${{id}}"]`) : document.activeElement;
  if (!el) return false;
  el.focus();
  if (clear) {{
    if ('value' in el) {{ el.value = ''; el.dispatchEvent(new Event('input', {{ bubbles: true }})); }}
    else if (el.isContentEditable) document.execCommand('selectAll');
  }}
  return true;
}})({id}, {clear})"#
    )
}

const PAGE_JS: &str = "({ url: location.href, title: document.title })";

// ---------------------------------------------------------------- tools

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Open,
    Navigate,
    Read,
    Click,
    Type,
    Scroll,
    Screenshot,
    Eval,
    Dialog,
}

pub const KINDS: [Kind; 9] =
    [Kind::Open, Kind::Navigate, Kind::Read, Kind::Click, Kind::Type, Kind::Scroll, Kind::Screenshot, Kind::Eval, Kind::Dialog];

pub struct BrowserTool {
    pub kind: Kind,
    pub browser: Arc<Browser>,
    pub settings: BrowserSettings,
    pub guard: Arc<Guard>,
}

impl BrowserTool {
    fn name(&self) -> &'static str {
        match self.kind {
            Kind::Open => "browser_open",
            Kind::Navigate => "browser_navigate",
            Kind::Read => "browser_read",
            Kind::Click => "browser_click",
            Kind::Type => "browser_type",
            Kind::Scroll => "browser_scroll",
            Kind::Screenshot => "browser_screenshot",
            Kind::Eval => "browser_eval",
            Kind::Dialog => "browser_dialog",
        }
    }

    /// The current tab, refusing while a dialog blocks it.
    async fn page(&self) -> Result<Arc<Cdp>, String> {
        let cdp = self.browser.page(&self.settings).await?;
        match cdp.dialog() {
            Some(d) if self.kind != Kind::Dialog => Err(dialog_message(&d)),
            _ => Ok(cdp),
        }
    }

    async fn run(&self, args: &Value) -> Result<(String, String), String> {
        let cdp = match self.kind {
            Kind::Open => {
                let url = check_url(arg(args, "url")?)?;
                let cdp = self.browser.open_tab(&self.settings).await?;
                return Ok((url.clone(), navigate(&cdp, &url).await?));
            }
            _ => self.page().await?,
        };
        // While a dialog is open the page can't run scripts, so take its URL from the dialog.
        let url = match cdp.dialog() {
            Some(d) => d["url"].as_str().unwrap_or("").to_string(),
            None => current_url(&cdp).await,
        };
        let text = match self.kind {
            Kind::Open => unreachable!(),
            Kind::Navigate => {
                let to = check_url(arg(args, "url")?)?;
                let out = navigate(&cdp, &to).await?;
                return Ok((to, out));
            }
            Kind::Read => {
                let v = cdp.eval(READ_JS).await?;
                let elements: Vec<&str> = v["elements"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                format!(
                    "{} ({})\n\nInteractive elements (use the number as `id`):\n{}\n\nPage text:\n{}",
                    v["title"].as_str().unwrap_or(""),
                    v["url"].as_str().unwrap_or(""),
                    if elements.is_empty() { "(none)".to_string() } else { elements.join("\n") },
                    v["text"].as_str().unwrap_or("")
                )
            }
            Kind::Click => {
                let id = args.get("id").and_then(Value::as_u64);
                let xy = match (args.get("x").and_then(Value::as_f64), args.get("y").and_then(Value::as_f64)) {
                    (Some(x), Some(y)) => Some((x, y)),
                    _ => None,
                };
                if id.is_none() && xy.is_none() {
                    return Err("give an element `id` from browser_read, or both `x` and `y`".into());
                }
                let info = element(&cdp, id, xy).await?.ok_or("no element there; call browser_read again, ids change when the page does")?;
                let what = format!("{} \"{}\"", info.tag, info.text);
                if let Some(reason) = risky_click(&info) {
                    let detail = format!("Page: {url}\nElement: {what}\nNeeds approval because {reason}.");
                    self.guard.confirm(self.name(), "browser", &url, &format!("Click {what}"), &detail).await?;
                }
                click(&cdp, info.x, info.y).await?;
                tokio::time::sleep(Duration::from_millis(500)).await;
                format!("Clicked {what}. Now on {}", page_line(&cdp).await)
            }
            Kind::Type => {
                let text = arg(args, "text")?;
                let id = args.get("id").and_then(Value::as_u64);
                let info = element(&cdp, id, None).await?.ok_or("no element to type into; give an `id` from browser_read")?;
                if is_password_field(&info) {
                    return Err("refused: Archer never types into password fields. Ask the owner to enter it themselves.".into());
                }
                let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(true);
                if cdp.eval(&focus_js(id, clear)).await? != Value::Bool(true) {
                    return Err("could not focus that element".into());
                }
                cdp.call("Input.insertText", json!({ "text": text })).await?;
                format!("Typed {} characters into {} \"{}\".", text.chars().count(), info.tag, info.text)
            }
            Kind::Scroll => {
                let js = if let Some(id) = args.get("id").and_then(Value::as_u64) {
                    format!("(() => {{ const el = document.querySelector('[data-archer-id=\"{id}\"]'); if (el) el.scrollIntoView({{block: 'center'}}); return [scrollX, scrollY, document.documentElement.scrollHeight, !!el]; }})()")
                } else {
                    let amount = args.get("amount").and_then(Value::as_f64).unwrap_or(600.0);
                    let (dx, dy) = match args.get("direction").and_then(Value::as_str).unwrap_or("down") {
                        "up" => (0.0, -amount),
                        "left" => (-amount, 0.0),
                        "right" => (amount, 0.0),
                        _ => (0.0, amount),
                    };
                    format!("(() => {{ scrollBy({dx}, {dy}); return [scrollX, scrollY, document.documentElement.scrollHeight, true]; }})()")
                };
                let v = cdp.eval(&js).await?;
                if v[3] == Value::Bool(false) {
                    return Err("no element with that id; call browser_read again".into());
                }
                format!("Scrolled to x={}, y={} of a {} pixel tall page.", v[0], v[1], v[2])
            }
            Kind::Screenshot => {
                use base64::Engine;
                let r = cdp.call("Page.captureScreenshot", json!({ "format": "png" })).await?;
                let data = r["data"].as_str().ok_or("the browser sent no image")?;
                let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
                let path = save_capture(&self.browser.captures_dir, "browser", &bytes)?;
                format!("Saved a screenshot of {url} to {}. Pass this path to vision_analyze to look at it.", path.display())
            }
            Kind::Eval => {
                let code = arg(args, "code")?;
                self.guard.confirm(self.name(), "browser_eval", &url, &format!("Run JavaScript on {url}"), code).await?;
                let v = cdp.eval(code).await?;
                if v.is_null() { "The script returned nothing.".into() } else { serde_json::to_string_pretty(&v).unwrap_or_default() }
            }
            Kind::Dialog => {
                let d = cdp.dialog().ok_or("no dialog is open")?;
                let accept = args.get("accept").and_then(Value::as_bool).unwrap_or(true);
                let mut params = json!({ "accept": accept });
                if let Some(t) = args.get("prompt_text").and_then(Value::as_str) {
                    params["promptText"] = json!(t);
                }
                cdp.call("Page.handleJavaScriptDialog", params).await?;
                *cdp.dialog.lock().unwrap() = None;
                format!(
                    "{} the {} \"{}\".",
                    if accept { "Accepted" } else { "Dismissed" },
                    d["type"].as_str().unwrap_or("dialog"),
                    d["message"].as_str().unwrap_or("")
                )
            }
        };
        Ok((url, text))
    }
}

async fn element(cdp: &Cdp, id: Option<u64>, xy: Option<(f64, f64)>) -> Result<Option<ElementInfo>, String> {
    let v = cdp.eval(&element_js(id, xy)).await?;
    if v.is_null() { Ok(None) } else { serde_json::from_value(v).map(Some).map_err(|e| e.to_string()) }
}

async fn click(cdp: &Cdp, x: f64, y: f64) -> Result<(), String> {
    cdp.call("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": x, "y": y })).await?;
    for kind in ["mousePressed", "mouseReleased"] {
        cdp.call("Input.dispatchMouseEvent", json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 })).await?;
    }
    Ok(())
}

async fn current_url(cdp: &Cdp) -> String {
    cdp.eval("location.href").await.ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

async fn page_line(cdp: &Cdp) -> String {
    match cdp.eval(PAGE_JS).await {
        Ok(v) => format!("{} ({})", v["title"].as_str().unwrap_or(""), v["url"].as_str().unwrap_or("")),
        Err(e) => e,
    }
}

/// Loads `url` and waits (up to 15 seconds) for the document to be ready.
async fn navigate(cdp: &Cdp, url: &str) -> Result<String, String> {
    let r = cdp.call("Page.navigate", json!({ "url": url })).await?;
    if let Some(err) = r.get("errorText").and_then(Value::as_str).filter(|e| !e.is_empty()) {
        return Err(format!("could not load {url}: {err}"));
    }
    for _ in 0..30 {
        if matches!(cdp.eval("document.readyState").await.as_ref().ok().and_then(Value::as_str), Some("complete" | "interactive")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Ok(format!("Opened {}. Call browser_read to see its text and elements.", page_line(cdp).await))
}

/// Saves image bytes as `<prefix>-<timestamp>.png` in `dir`.
pub fn save_capture(dir: &Path, prefix: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%.3f");
    let path = dir.join(format!("{prefix}-{stamp}.png"));
    std::fs::write(&path, bytes).map_err(|e| format!("could not save {}: {e}", path.display()))?;
    Ok(path)
}

impl Tool for BrowserTool {
    fn spec(&self) -> ToolSpec {
        let (description, params) = match self.kind {
            Kind::Open => ("Open an http(s) URL in a new tab of the local browser and make it the current tab.", json!({
                "type": "object", "properties": { "url": { "type": "string" } }, "required": ["url"] })),
            Kind::Navigate => ("Load an http(s) URL in the current browser tab.", json!({
                "type": "object", "properties": { "url": { "type": "string" } }, "required": ["url"] })),
            Kind::Read => ("Read the current tab: title, URL, visible text, and a numbered list of interactive elements. Use the numbers as `id` in browser_click, browser_type and browser_scroll. Read again after the page changes.", json!({
                "type": "object", "properties": {} })),
            Kind::Click => ("Click an element by its `id` from browser_read, or at viewport coordinates `x`,`y`. Submit and purchase buttons need the owner's approval.", json!({
                "type": "object", "properties": {
                    "id": { "type": "integer" }, "x": { "type": "number" }, "y": { "type": "number" } } })),
            Kind::Type => ("Type text into an element by `id` (or the focused element). Clears it first unless `clear` is false. Never works on password fields.", json!({
                "type": "object", "properties": {
                    "text": { "type": "string" }, "id": { "type": "integer" }, "clear": { "type": "boolean" } }, "required": ["text"] })),
            Kind::Scroll => ("Scroll the current tab by `amount` pixels (default 600) in `direction` (up, down, left, right), or bring element `id` into view.", json!({
                "type": "object", "properties": {
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                    "amount": { "type": "number" }, "id": { "type": "integer" } } })),
            Kind::Screenshot => ("Save a PNG screenshot of the current tab and return its path, which vision_analyze accepts.", json!({
                "type": "object", "properties": {} })),
            Kind::Eval => ("Run JavaScript in the current tab and return the result as JSON. The owner approves each script.", json!({
                "type": "object", "properties": { "code": { "type": "string" } }, "required": ["code"] })),
            Kind::Dialog => ("Accept or dismiss the open alert, confirm or prompt dialog. `prompt_text` answers a prompt.", json!({
                "type": "object", "properties": { "accept": { "type": "boolean" }, "prompt_text": { "type": "string" } }, "required": ["accept"] })),
        };
        ToolSpec::function(self.name(), description, params)
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let result = self.run(&args).await;
            let (url, outcome) = match &result {
                Ok((url, _)) => (url.clone(), "done".to_string()),
                Err(e) => (args.get("url").and_then(Value::as_str).unwrap_or("").to_string(), format!("failed: {e}")),
            };
            let mut subject = if url.is_empty() { "(no page)".to_string() } else { url };
            if let Some(what) = ["id", "x", "text", "direction", "accept"].iter().find_map(|k| args.get(*k).map(|v| format!("{k}={v}"))) {
                subject.push_str(&format!(" | {what}"));
            }
            self.guard.record(self.name(), &subject.chars().take(300).collect::<String>(), &outcome.chars().take(300).collect::<String>());
            result.map(|(_, text)| text)
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn finds_override_then_first_installed_candidate() {
        let dir = std::env::temp_dir().join(format!("archer-browser-find-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let brave = dir.join("brave-browser");
        std::fs::write(&brave, "").unwrap();
        let missing = dir.join("google-chrome");
        assert_eq!(find_browser("", &[missing.clone(), brave.clone()]).unwrap(), brave);
        assert!(find_browser("", std::slice::from_ref(&missing)).unwrap_err().contains("no Chrome"));
        assert_eq!(find_browser(brave.to_str().unwrap(), &[]).unwrap(), brave);
        assert!(find_browser(missing.to_str().unwrap(), std::slice::from_ref(&brave)).is_err(), "a wrong override is an error, not ignored");
        std::fs::remove_dir_all(&dir).unwrap();

        let env = |k: &str| match k {
            "HOME" => Some("/Users/me".to_string()),
            "LOCALAPPDATA" => Some(r"C:\Users\me\AppData\Local".to_string()),
            "PATH" => Some("/usr/bin".to_string()),
            _ => None,
        };
        let mac = candidates("macos", env);
        assert_eq!(mac[0], Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
        assert!(mac.contains(&PathBuf::from("/Users/me/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge")));
        assert!(candidates("windows", env).iter().any(|p| p.to_string_lossy().ends_with(r"Google\Chrome\Application\chrome.exe")));
        let linux = candidates("linux", env);
        assert!(linux.contains(&PathBuf::from("/usr/bin/chromium")) && linux.contains(&PathBuf::from("/usr/bin/brave-browser")));
    }

    #[test]
    fn only_http_pages_are_allowed() {
        assert_eq!(check_url("https://example.com/a").unwrap(), "https://example.com/a");
        assert_eq!(check_url("example.com").unwrap(), "https://example.com/");
        for bad in ["file:///etc/passwd", "javascript:alert(1)", "chrome://settings", "data:text/html,hi", "about:blank", "ftp://x"] {
            assert!(check_url(bad).unwrap_err().starts_with("refused"), "{bad}");
        }
        assert_eq!(http_base("ws://127.0.0.1:9222/devtools/browser/abc").unwrap(), "http://127.0.0.1:9222");
    }

    #[test]
    fn password_fields_and_risky_clicks() {
        let el = |tag: &str, kind: &str, text: &str, in_form: bool| ElementInfo {
            tag: tag.into(), kind: kind.into(), text: text.into(), in_form, ..Default::default()
        };
        assert!(is_password_field(&el("input", "password", "", true)));
        assert!(is_password_field(&ElementInfo { autocomplete: "current-password".into(), ..el("input", "text", "", true) }));
        assert!(!is_password_field(&el("input", "email", "", true)));

        assert!(risky_click(&el("input", "submit", "Go", true)).is_some());
        assert!(risky_click(&el("button", "", "Next", true)).is_some(), "a bare button in a form submits it");
        assert!(risky_click(&el("button", "button", "Next", true)).is_none());
        assert!(risky_click(&el("a", "", "Proceed to checkout", false)).is_some());
        assert!(risky_click(&el("div", "", "Buy now", false)).is_some());
        assert!(risky_click(&el("button", "", "Add to Cart", false)).is_some());
        assert!(risky_click(&el("a", "", "Pricing", false)).is_none());
        assert!(risky_click(&el("a", "", "Sort order", false)).is_none());
    }

    /// A fake DevTools target: answers each call by echoing its method, and
    /// opens an alert instead of answering `Input.dispatchMouseEvent`.
    async fn fake_target() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            while let Some(Ok(WsMessage::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                let method = v["method"].as_str().unwrap().to_string();
                let reply = match method.as_str() {
                    "Input.dispatchMouseEvent" => json!({ "method": "Page.javascriptDialogOpening", "params": { "type": "alert", "message": "Hi" } }),
                    "Page.handleJavaScriptDialog" => {
                        ws.send(WsMessage::Text(json!({ "method": "Page.javascriptDialogClosed", "params": {} }).to_string().into())).await.unwrap();
                        json!({ "id": v["id"], "result": {} })
                    }
                    "Runtime.evaluate" if v["params"]["expression"] == "boom" => {
                        json!({ "id": v["id"], "result": { "result": {}, "exceptionDetails": { "text": "Uncaught", "exception": { "description": "Error: boom" } } } })
                    }
                    "Runtime.evaluate" => json!({ "id": v["id"], "result": { "result": { "value": v["params"]["expression"] } } }),
                    "Bad.method" => json!({ "id": v["id"], "error": { "message": "'Bad.method' wasn't found" } }),
                    _ => json!({ "id": v["id"], "result": { "echo": method } }),
                };
                ws.send(WsMessage::Text(reply.to_string().into())).await.unwrap();
            }
        });
        format!("ws://{addr}")
    }

    #[tokio::test]
    async fn cdp_calls_errors_and_dialogs_against_a_fake_server() {
        let cdp = Cdp::connect(&fake_target().await).await.unwrap();
        assert_eq!(cdp.call("Target.getTargets", json!({})).await.unwrap(), json!({ "echo": "Target.getTargets" }));
        assert_eq!(cdp.eval("1 + 1").await.unwrap(), json!("1 + 1"));
        assert_eq!(cdp.eval("boom").await.unwrap_err(), "the script threw: Error: boom");
        assert!(cdp.call("Bad.method", json!({})).await.unwrap_err().contains("wasn't found"));

        // A click that opens an alert returns early instead of hanging.
        let err = click(&cdp, 1.0, 2.0).await.unwrap_err();
        assert!(err.contains("alert dialog") && err.contains("\"Hi\""), "{err}");
        assert_eq!(cdp.dialog().unwrap()["message"], "Hi");
        cdp.call("Page.handleJavaScriptDialog", json!({ "accept": true })).await.unwrap();
        for _ in 0..50 {
            if cdp.dialog().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(cdp.dialog().is_none());
    }
}
