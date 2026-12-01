//! Read-only access to folders the user approved in Settings.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

const MAX_FILE_BYTES: u64 = 256 * 1024;
const MAX_ENTRIES: usize = 500;

/// Approved folders, symlinks resolved. Missing folders are dropped.
pub fn canonical_roots(folders: &[PathBuf]) -> Vec<PathBuf> {
    folders.iter().filter_map(|f| std::fs::canonicalize(f).ok()).collect()
}

/// Resolves `path` (following symlinks and `..`) and requires it to sit inside
/// an approved root. The target must exist.
pub fn resolve(roots: &[PathBuf], path: &str) -> Result<PathBuf, String> {
    if roots.is_empty() {
        return Err("no folders are approved; the user can add one in Settings".into());
    }
    let requested = Path::new(path);
    if !requested.is_absolute() {
        return Err(format!("use an absolute path inside an approved folder: {}", list_roots(roots)));
    }
    let real = std::fs::canonicalize(requested).map_err(|e| format!("{path}: {e}"))?;
    if roots.iter().any(|r| real.starts_with(r)) {
        Ok(real)
    } else {
        Err(format!("{path} is outside the approved folders: {}", list_roots(roots)))
    }
}

fn list_roots(roots: &[PathBuf]) -> String {
    roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ")
}

pub struct ListFiles {
    pub roots: Arc<Vec<PathBuf>>,
}

impl Tool for ListFiles {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "list_files",
            "List a folder's entries (folders end with /). Without `path`, lists the approved root folders.",
            json!({
                "type": "object",
                "properties": { "path": { "type": "string", "description": "Absolute folder path" } }
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let Some(path) = args.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) else {
                return if self.roots.is_empty() {
                    Err("no folders are approved; the user can add one in Settings".into())
                } else {
                    Ok(self.roots.iter().map(|r| format!("{}/", r.display())).collect::<Vec<_>>().join("\n"))
                };
            };
            let dir = resolve(&self.roots, path)?;
            let mut entries = tokio::fs::read_dir(&dir).await.map_err(|e| format!("{path}: {e}"))?;
            let mut names = Vec::new();
            while let Some(e) = entries.next_entry().await.map_err(|e| e.to_string())? {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let is_dir = e.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
                names.push(if is_dir { format!("{name}/") } else { name });
            }
            names.sort();
            let total = names.len();
            names.truncate(MAX_ENTRIES);
            let mut out = names.join("\n");
            if total > MAX_ENTRIES {
                out.push_str(&format!("\n[{} more entries not shown]", total - MAX_ENTRIES));
            }
            Ok(if out.is_empty() { "(empty folder)".into() } else { out })
        }
        .boxed()
    }
}

pub struct ReadFile {
    pub roots: Arc<Vec<PathBuf>>,
}

impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "read_file",
            "Read a UTF-8 text file inside an approved folder (up to 256 KB).",
            json!({
                "type": "object",
                "properties": { "path": { "type": "string", "description": "Absolute file path" } },
                "required": ["path"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let path = arg(&args, "path")?;
            let file = resolve(&self.roots, path)?;
            let meta = tokio::fs::metadata(&file).await.map_err(|e| e.to_string())?;
            if meta.is_dir() {
                return Err(format!("{path} is a folder; use list_files"));
            }
            if meta.len() > MAX_FILE_BYTES {
                return Err(format!("{path} is {} KB, over the 256 KB limit", meta.len() / 1024));
            }
            let bytes = tokio::fs::read(&file).await.map_err(|e| e.to_string())?;
            if bytes[..bytes.len().min(8192)].contains(&0) {
                return Err(format!("{path} looks like a binary file"));
            }
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_stays_inside_roots() {
        let base = std::env::temp_dir().join(format!("archer-files-{}", std::process::id()));
        let approved = base.join("approved");
        let outside = base.join("outside");
        std::fs::create_dir_all(&approved).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(approved.join("a.txt"), "hi").unwrap();
        std::fs::write(outside.join("secret.txt"), "no").unwrap();
        let roots = canonical_roots(&[approved.clone()]);

        assert!(resolve(&roots, approved.join("a.txt").to_str().unwrap()).is_ok());
        assert!(resolve(&roots, outside.join("secret.txt").to_str().unwrap()).is_err());
        assert!(resolve(&roots, approved.join("../outside/secret.txt").to_str().unwrap()).is_err(), "dot-dot escape");
        assert!(resolve(&roots, "a.txt").is_err(), "relative path");
        assert!(resolve(&[], approved.join("a.txt").to_str().unwrap()).is_err(), "no roots");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.join("secret.txt"), approved.join("link.txt")).unwrap();
            assert!(resolve(&roots, approved.join("link.txt").to_str().unwrap()).is_err(), "symlink escape");
        }
        std::fs::remove_dir_all(&base).unwrap();
    }
}
