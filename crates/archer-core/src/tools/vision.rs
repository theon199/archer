//! Looking at images with a vision-capable model, and capturing the screen.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::safety::Guard;
use super::{Tool, ToolResult, arg};
use crate::llm::{ChatClient, Message, ToolSpec, image_data_url};
use crate::store::Store;

/// `vision_analyze`: one image plus a question, answered by the vision model.
pub struct VisionAnalyze {
    pub client: ChatClient,
    /// Approved folders; image paths must be inside one or in `captures_dir`.
    pub roots: Arc<Vec<PathBuf>>,
    pub captures_dir: PathBuf,
    pub store: Option<Arc<Mutex<Store>>>,
    pub conversation_id: Option<i64>,
}

/// The images pasted into a conversation, oldest first. `attachment:N` is the Nth.
pub fn conversation_images(store: &Store, conversation_id: i64) -> Vec<String> {
    store.messages(conversation_id).unwrap_or_default().into_iter().flat_map(|m| m.images).collect()
}

impl VisionAnalyze {
    fn load(&self, source: &str) -> Result<String, String> {
        if let Some(n) = source.strip_prefix("attachment:") {
            let n: usize = n.trim().parse().map_err(|_| "use attachment:1 for the first pasted image")?;
            let (Some(store), Some(id)) = (&self.store, self.conversation_id) else {
                return Err("no chat to take attachments from".into());
            };
            let images = conversation_images(&store.lock().unwrap(), id);
            return images.get(n.wrapping_sub(1)).cloned().ok_or_else(|| format!("this chat has {} pasted image(s)", images.len()));
        }
        let mut roots: Vec<PathBuf> = self.roots.to_vec();
        roots.extend(std::fs::canonicalize(&self.captures_dir).ok());
        let path = super::files::resolve(&roots, source)?;
        image_data_url(&std::fs::read(&path).map_err(|e| format!("{source}: {e}"))?)
    }
}

impl Tool for VisionAnalyze {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "vision_analyze",
            "Ask the vision model a question about one image. `image` is an absolute path (in an approved folder, or a path \
             returned by browser_screenshot or screenshot), or `attachment:N` for the Nth image the owner pasted in this chat.",
            json!({
                "type": "object",
                "properties": { "image": { "type": "string" }, "question": { "type": "string" } },
                "required": ["image", "question"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let image = self.load(arg(&args, "image")?.trim())?;
            let question = arg(&args, "question")?;
            self.client.complete(&[Message::user_with_images(question, vec![image])]).await.map_err(|e| format!("vision model: {e}"))
        }
        .boxed()
    }
}

/// `screenshot`: captures the screen or a window after the owner approves.
pub struct Screenshot {
    pub guard: Arc<Guard>,
    pub captures_dir: PathBuf,
}

impl Tool for Screenshot {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "screenshot",
            "Capture the owner's screen (or a window they pick) as a PNG after they approve, and return its path for vision_analyze.",
            json!({
                "type": "object",
                "properties": { "target": { "type": "string", "enum": ["screen", "window"] } }
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let window = args.get("target").and_then(Value::as_str) == Some("window");
            let subject = if window { "Capture a window you pick" } else { "Capture the whole screen" };
            self.guard.confirm("screenshot", "screenshot", "", subject, "").await?;
            let path = capture(&self.captures_dir, window).await?;
            self.guard.record("screenshot", &path.display().to_string(), "captured");
            Ok(format!("Saved the capture to {}. Pass this path to vision_analyze to look at it.", path.display()))
        }
        .boxed()
    }
}

/// Captures the screen (or a window the owner clicks) with the OS's own tool
/// into a new PNG in `dir`.
pub async fn capture(dir: &Path, window: bool) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%.3f");
    let path = dir.join(format!("screen-{stamp}.png"));
    let p = path.display().to_string();
    let attempts: Vec<Vec<String>> = match std::env::consts::OS {
        // -x: no shutter sound; -w: click a window; -o: no window shadow.
        "macos" => vec![if window { vec!["screencapture".into(), "-x".into(), "-o".into(), "-w".into(), p.clone()] } else { vec!["screencapture".into(), "-x".into(), p.clone()] }],
        "windows" => {
            if window {
                return Err("window capture is not supported on Windows yet; capture the screen instead".into());
            }
            let script = format!(
                "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $b=[System.Windows.Forms.SystemInformation]::VirtualScreen; \
                 $bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height; $g=[System.Drawing.Graphics]::FromImage($bmp); \
                 $g.CopyFromScreen($b.Left,$b.Top,0,0,$bmp.Size); $bmp.Save('{}',[System.Drawing.Imaging.ImageFormat]::Png)",
                p.replace('\'', "''")
            );
            vec![vec!["powershell".into(), "-NoProfile".into(), "-Command".into(), script]]
        }
        _ => {
            let s = |a: &[&str]| a.iter().map(|x| x.to_string()).chain([p.clone()]).collect::<Vec<_>>();
            if window {
                vec![s(&["gnome-screenshot", "-w", "-f"]), s(&["spectacle", "-b", "-n", "-a", "-o"]), s(&["scrot", "-u", "-o"])]
            } else {
                vec![s(&["grim"]), s(&["gnome-screenshot", "-f"]), s(&["spectacle", "-b", "-n", "-f", "-o"]), s(&["scrot", "-o"]), s(&["import", "-window", "root"])]
            }
        }
    };
    let mut tried = vec![];
    for a in &attempts {
        let status = tokio::process::Command::new(&a[0]).args(&a[1..]).status().await;
        if matches!(status, Ok(s) if s.success()) && path.is_file() {
            return Ok(path);
        }
        tried.push(a[0].clone());
    }
    let hint = match std::env::consts::OS {
        "macos" => " On macOS, allow Screen Recording for Archer in System Settings, Privacy and Security. A window capture is cancelled by pressing Escape.",
        "linux" => " Install grim (Wayland), gnome-screenshot, spectacle or scrot.",
        _ => "",
    };
    Err(format!("screen capture failed (tried {}).{hint}", tried.join(", ")))
}
