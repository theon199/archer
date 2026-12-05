//! The preview pane: a child webview beside the chat that shows a localhost
//! URL or a local HTML file. Local files are served by a tiny HTTP server on
//! 127.0.0.1 under a random path, because WebKit will not load `file://` in a
//! child webview. Preview pages never get Tauri IPC: they are a remote origin.
//! The model drives it with `preview_open`, `preview_close` and `preview_read`.
//! Mobile has one webview per window, so there the pane is refused.
#![cfg_attr(mobile, allow(unused_imports, unused_variables, unused_mut, unreachable_code))]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use archer_core::llm::ToolSpec;
use archer_core::tools::files::resolve;
use archer_core::tools::{Tool, ToolResult, arg};
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tauri::webview::{PageLoadEvent, WebviewBuilder};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, State, Url, WebviewUrl};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{oneshot, watch};

const LABEL: &str = "preview";

pub struct PreviewState {
    url: Mutex<Option<String>>,
    /// Logical x, y, width, height of the pane, reported by the UI.
    bounds: Mutex<(f64, f64, f64, f64)>,
    /// Bumped on every finished page load.
    loads: watch::Sender<u64>,
    /// Folder served for local files and its random path prefix.
    files: Mutex<Option<(PathBuf, String)>>,
    port: Mutex<Option<u16>>,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            url: Mutex::new(None),
            bounds: Mutex::new((600.0, 44.0, 500.0, 700.0)),
            loads: watch::channel(0).0,
            files: Mutex::new(None),
            port: Mutex::new(None),
        }
    }
}

/// Only local addresses: the preview is for the owner's own dev servers.
fn is_local(url: &Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]" | "0.0.0.0")) || url.host_str().is_some_and(|h| h.ends_with(".localhost"))
}

/// What to show for `target`: an http(s) localhost URL, or an HTML file
/// (`file://` or an absolute path). With `roots`, a file must sit inside them.
fn parse_target(target: &str, roots: Option<&[PathBuf]>) -> Result<Result<Url, PathBuf>, String> {
    let target = target.trim();
    if target.starts_with("http://") || target.starts_with("https://") {
        let url = Url::parse(target).map_err(|e| format!("bad URL: {e}"))?;
        return if is_local(&url) { Ok(Ok(url)) } else { Err("the preview only opens localhost URLs and local HTML files".into()) };
    }
    let path = match target.strip_prefix("file://") {
        Some(_) => Url::parse(target).ok().and_then(|u| u.to_file_path().ok()).ok_or("bad file URL")?,
        None => PathBuf::from(target),
    };
    let path = match roots {
        Some(r) => resolve(r, &path.to_string_lossy())?,
        None => std::fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?,
    };
    if !path.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    Ok(Err(path))
}

/// Serves `file`'s folder (once per app run, new folder each open) and returns its URL.
async fn serve_file(app: &AppHandle, file: &Path) -> Result<Url, String> {
    let state = app.state::<PreviewState>();
    let dir = file.parent().ok_or("file has no folder")?.to_path_buf();
    let token = format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    *state.files.lock().unwrap() = Some((dir, token.clone()));
    let port = *state.port.lock().unwrap();
    let port = match port {
        Some(p) => p,
        None => {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
            let p = listener.local_addr().map_err(|e| e.to_string())?.port();
            *state.port.lock().unwrap() = Some(p);
            tauri::async_runtime::spawn(file_server(listener, app.clone()));
            p
        }
    };
    let name = file.file_name().ok_or("file has no name")?.to_string_lossy().into_owned();
    Url::parse(&format!("http://127.0.0.1:{port}/{token}/")).and_then(|u| u.join(&name)).map_err(|e| e.to_string())
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// GET `/<token>/<path>` from the served folder; anything else is a 404.
async fn file_server(listener: tokio::net::TcpListener, app: AppHandle) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let mut head = vec![0u8; 8192];
            let n = stream.read(&mut head).await.unwrap_or(0);
            let line = String::from_utf8_lossy(&head[..n]).lines().next().unwrap_or("").to_string();
            let path = line.strip_prefix("GET ").and_then(|r| r.split(' ').next()).unwrap_or("");
            let path = path.split(['?', '#']).next().unwrap_or("");
            let served = app.state::<PreviewState>().files.lock().unwrap().clone();
            let file = served.and_then(|(dir, token)| {
                let rest = percent_decode(path.strip_prefix(&format!("/{token}/"))?);
                let rest = if rest.is_empty() || rest.ends_with('/') { format!("{rest}index.html") } else { rest };
                let real = std::fs::canonicalize(dir.join(rest)).ok()?;
                (real.starts_with(&dir) && real.is_file()).then_some(real)
            });
            let reply = match file.and_then(|f| std::fs::read(&f).ok().map(|b| (content_type(&f), b))) {
                Some((ct, body)) => [format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len()).into_bytes(), body].concat(),
                None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found".to_vec(),
            };
            let _ = stream.write_all(&reply).await;
        });
    }
}

/// Shows `target` in the pane and waits (up to 10 s) for the page to load.
async fn open(app: &AppHandle, target: &str, roots: Option<&[PathBuf]>) -> Result<String, String> {
    let url = match parse_target(target, roots)? {
        Ok(url) => url,
        Err(file) => serve_file(app, &file).await?,
    };
    let state = app.state::<PreviewState>();
    let mut loaded = state.loads.subscribe();
    loaded.mark_unchanged();
    #[cfg(mobile)]
    return Err(format!("the preview pane is only in the desktop app; open {url} in a browser instead"));
    #[cfg(desktop)]
    if let Some(view) = app.get_webview(LABEL) {
        view.navigate(url.clone()).map_err(|e| e.to_string())?;
        let _ = view.show();
    } else {
        let window = app.get_window("main").ok_or("main window not found")?;
        let (x, y, w, h) = *state.bounds.lock().unwrap();
        let loads = state.loads.clone();
        let builder = WebviewBuilder::new(LABEL, WebviewUrl::External(url.clone())).on_page_load(move |_, p| {
            if p.event() == PageLoadEvent::Finished {
                loads.send_modify(|n| *n += 1);
            }
        });
        window.add_child(builder, LogicalPosition::new(x, y), LogicalSize::new(w.max(50.0), h.max(50.0))).map_err(|e| e.to_string())?;
    }
    *state.url.lock().unwrap() = Some(url.to_string());
    let _ = app.emit("preview-changed", Some(url.to_string()));
    let _ = tokio::time::timeout(Duration::from_secs(10), loaded.changed()).await;
    Ok(url.to_string())
}

fn close(app: &AppHandle) {
    #[cfg(desktop)]
    if let Some(view) = app.get_webview(LABEL) {
        let _ = view.close();
    }
    *app.state::<PreviewState>().url.lock().unwrap() = None;
    let _ = app.emit("preview-changed", None::<String>);
}

async fn read(app: &AppHandle) -> Result<String, String> {
    let view = app.get_webview(LABEL).ok_or("the preview is not open; use preview_open first")?;
    let (tx, rx) = oneshot::channel();
    let tx = Mutex::new(Some(tx));
    let js = "(() => { try { return location.href + '\\n' + (document.title ? '# ' + document.title + '\\n\\n' : '\\n') + (document.body ? document.body.innerText : '') } catch (e) { return 'error: ' + e } })()";
    view.eval_with_callback(js, move |result| {
        if let Some(tx) = tx.lock().unwrap().take() {
            let _ = tx.send(result);
        }
    })
    .map_err(|e| e.to_string())?;
    let raw = tokio::time::timeout(Duration::from_secs(10), rx).await.map_err(|_| "the page did not answer in 10 s")?.map_err(|e| e.to_string())?;
    // The callback gets the result as JSON.
    Ok(serde_json::from_str::<String>(&raw).unwrap_or(raw))
}

/// Owner's own open: any local HTML file is fine.
#[tauri::command]
pub async fn preview_open(app: AppHandle, target: String) -> Result<String, String> {
    open(&app, &target, None).await
}

#[tauri::command]
pub fn preview_close(app: AppHandle) {
    close(&app);
}

#[tauri::command]
pub fn preview_current(state: State<PreviewState>) -> Option<String> {
    state.url.lock().unwrap().clone()
}

#[tauri::command]
pub async fn preview_reload(app: AppHandle) -> Result<(), String> {
    let view = app.get_webview(LABEL).ok_or("the preview is not open")?;
    view.eval("location.reload()").map_err(|e| e.to_string())
}

/// The UI reports where the pane sits so the webview can cover it. Zero size hides it.
#[tauri::command]
pub async fn preview_bounds(app: AppHandle, x: f64, y: f64, width: f64, height: f64) -> Result<(), String> {
    *app.state::<PreviewState>().bounds.lock().unwrap() = (x, y, width, height);
    #[cfg(desktop)]
    if let Some(view) = app.get_webview(LABEL) {
        if width < 1.0 || height < 1.0 {
            let _ = view.hide();
        } else {
            view.set_position(LogicalPosition::new(x, y)).map_err(|e| e.to_string())?;
            view.set_size(LogicalSize::new(width, height)).map_err(|e| e.to_string())?;
            let _ = view.show();
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub enum Kind {
    Open,
    Close,
    Read,
}

pub struct Preview {
    pub kind: Kind,
    pub app: AppHandle,
    pub roots: Arc<Vec<PathBuf>>,
}

impl Tool for Preview {
    fn spec(&self) -> ToolSpec {
        match self.kind {
            Kind::Open => ToolSpec::function(
                "preview_open",
                "Open a localhost URL (for example a dev server started with `terminal` in the background) or a local HTML \
                 file in the preview pane beside the chat. Waits for the page to load.",
                json!({ "type": "object", "properties": { "target": { "type": "string", "description": "http://localhost:PORT/... or an absolute .html path in an approved folder" } }, "required": ["target"] }),
            ),
            Kind::Close => ToolSpec::function("preview_close", "Close the preview pane.", json!({ "type": "object", "properties": {} })),
            Kind::Read => ToolSpec::function(
                "preview_read",
                "Read the visible text of the page in the preview pane (URL, title, body text) to check a result.",
                json!({ "type": "object", "properties": {} }),
            ),
        }
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            match self.kind {
                Kind::Open => {
                    let url = open(&self.app, arg(&args, "target")?, Some(&self.roots)).await?;
                    Ok(format!("Opened {url} in the preview pane. Use preview_read to see its text."))
                }
                Kind::Close => {
                    close(&self.app);
                    Ok("Closed the preview.".into())
                }
                Kind::Read => read(&self.app).await,
            }
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_localhost_or_files() {
        assert!(parse_target("http://localhost:5173/", None).unwrap().is_ok());
        assert!(parse_target("http://127.0.0.1:8000/x?y", None).unwrap().is_ok());
        assert!(parse_target("https://example.com", None).is_err());
        assert!(parse_target("/definitely/not/here.html", None).is_err());
        assert_eq!(percent_decode("a%20b%2Fc%zz"), "a b/c%zz");
    }
}
