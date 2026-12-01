//! File access in folders the owner approved in Settings: reading and
//! searching in readable folders, writing and patching only in writable
//! ones (and only after the owner approves each change).

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::safety::Guard;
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

/// Like [`resolve`], for a file that may not exist yet. The deepest existing
/// ancestor is resolved (following symlinks) and must sit inside a root; the
/// missing rest is appended as plain names. `..` is refused outright.
pub fn resolve_for_write(roots: &[PathBuf], path: &str) -> Result<PathBuf, String> {
    if roots.is_empty() {
        return Err("no folders are writable; the owner can add one in Settings".into());
    }
    let requested = Path::new(path);
    if !requested.is_absolute() {
        return Err(format!("use an absolute path inside a writable folder: {}", list_roots(roots)));
    }
    if requested.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("{path}: `..` is not allowed in a path to write"));
    }
    let mut existing = requested;
    let mut rest = Vec::new();
    while std::fs::symlink_metadata(existing).is_err() {
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                existing = parent;
            }
            _ => return Err(format!("{path}: no existing parent folder")),
        }
    }
    let mut real = std::fs::canonicalize(existing).map_err(|e| format!("{path}: {e}"))?;
    real.extend(rest.iter().rev());
    if roots.iter().any(|r| real.starts_with(r)) {
        Ok(real)
    } else {
        Err(format!("{path} is outside the writable folders: {}", list_roots(roots)))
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

const MAX_WRITE_BYTES: usize = 1024 * 1024;

/// First lines of `text` for an approval preview.
fn preview(text: &str, lines: usize) -> String {
    let mut out: String = text.lines().take(lines).collect::<Vec<_>>().join("\n");
    let total = text.lines().count();
    if total > lines {
        out.push_str(&format!("\n[{} more lines]", total - lines));
    }
    out
}

pub struct WriteFile {
    pub roots: Arc<Vec<PathBuf>>,
    pub guard: Arc<Guard>,
}

impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "write_file",
            "Create or overwrite a text file inside a writable folder. Missing parent folders are created. \
             The owner approves each write. Prefer `patch` for small edits to existing files.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute file path" },
                    "content": { "type": "string", "description": "Full new file content" }
                },
                "required": ["path", "content"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let path = arg(&args, "path")?;
            let content = arg(&args, "content")?;
            if content.len() > MAX_WRITE_BYTES {
                return Err("content is over the 1 MB limit".into());
            }
            let file = resolve_for_write(&self.roots, path)?;
            if file.is_dir() {
                return Err(format!("{path} is a folder"));
            }
            let existed = file.exists();
            self.guard.check_write("write_file", "write", &file, preview(content, 40)).await?;
            if let Some(parent) = file.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|e| e.to_string())?;
            }
            tokio::fs::write(&file, content).await.map_err(|e| format!("{path}: {e}"))?;
            let verb = if existed { "Overwrote" } else { "Created" };
            Ok(format!("{verb} {} ({} bytes)", file.display(), content.len()))
        }
        .boxed()
    }
}

/// Replaces the single exact occurrence of `old` with `new`.
pub fn apply_patch(text: &str, old: &str, new: &str) -> Result<String, String> {
    if old.is_empty() {
        return Err("old_string is empty".into());
    }
    match text.matches(old).count() {
        0 => Err("old_string was not found; read the file again and copy the text exactly, whitespace included".into()),
        1 => Ok(text.replacen(old, new, 1)),
        n => Err(format!("old_string appears {n} times; include more surrounding lines so it matches exactly once")),
    }
}

pub struct Patch {
    pub roots: Arc<Vec<PathBuf>>,
    pub guard: Arc<Guard>,
}

impl Tool for Patch {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "patch",
            "Edit a file in a writable folder by replacing one exact piece of text. `old_string` must match \
             exactly once (whitespace included); add surrounding lines to make it unique. The owner approves each edit.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute file path" },
                    "old_string": { "type": "string", "description": "Exact text to replace" },
                    "new_string": { "type": "string", "description": "Replacement text" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let path = arg(&args, "path")?;
            let (old, new) = (arg(&args, "old_string")?, arg(&args, "new_string")?);
            let file = resolve_for_write(&self.roots, path)?;
            let text = tokio::fs::read_to_string(&file).await.map_err(|e| format!("{path}: {e}"))?;
            let patched = apply_patch(&text, old, new)?;
            let detail = format!("--- before\n{}\n+++ after\n{}", preview(old, 30), preview(new, 30));
            self.guard.check_write("patch", "patch", &file, detail).await?;
            tokio::fs::write(&file, patched).await.map_err(|e| format!("{path}: {e}"))?;
            Ok(format!("Edited {}", file.display()))
        }
        .boxed()
    }
}

const MAX_MATCHES: usize = 200;
const MAX_SEARCH_FILE_BYTES: u64 = 1024 * 1024;
/// Folders that are almost never what the owner means to search.
const SKIP_DIRS: &[&str] = &["node_modules", "target", "dist", "build", "__pycache__", "venv"];

pub struct SearchFiles {
    pub roots: Arc<Vec<PathBuf>>,
}

impl Tool for SearchFiles {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "search_files",
            "Search text files in approved folders for a substring (default) or a regex. Returns `path:line: text`, \
             at most 200 matches. Hidden folders, node_modules and target are skipped.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "regex": { "type": "boolean", "description": "Treat query as a regular expression" },
                    "path": { "type": "string", "description": "Absolute folder to search; defaults to all approved folders" }
                },
                "required": ["query"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let query = arg(&args, "query")?.to_string();
            if query.is_empty() {
                return Err("query is empty".into());
            }
            let pattern = if args.get("regex").and_then(Value::as_bool).unwrap_or(false) {
                regex::Regex::new(&query).map_err(|e| format!("invalid regex: {e}"))?
            } else {
                regex::Regex::new(&regex::escape(&query)).expect("escaped pattern is valid")
            };
            let starts = match args.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) {
                Some(p) => vec![resolve(&self.roots, p)?],
                None if self.roots.is_empty() => return Err("no folders are approved; the owner can add one in Settings".into()),
                None => self.roots.to_vec(),
            };
            let found = tokio::task::spawn_blocking(move || search(&starts, &pattern)).await.map_err(|e| e.to_string())?;
            Ok(if found.is_empty() { "No matches.".into() } else { found.join("\n") })
        }
        .boxed()
    }
}

/// Depth-first walk that never follows symlinks, so it can't leave the roots.
fn search(starts: &[PathBuf], pattern: &regex::Regex) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = starts.iter().rev().cloned().collect();
    while let Some(path) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.is_dir() {
            let Ok(entries) = std::fs::read_dir(&path) else { continue };
            let mut children: Vec<PathBuf> = entries
                .filter_map(|e| e.ok())
                .filter(|e| {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_ref())
                })
                .map(|e| e.path())
                .collect();
            children.sort();
            stack.extend(children.into_iter().rev());
        } else if meta.is_file() && meta.len() <= MAX_SEARCH_FILE_BYTES {
            let Ok(bytes) = std::fs::read(&path) else { continue };
            if bytes[..bytes.len().min(8192)].contains(&0) {
                continue;
            }
            for (i, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
                if pattern.is_match(line) {
                    let line: String = line.trim().chars().take(300).collect();
                    out.push(format!("{}:{}: {line}", path.display(), i + 1));
                    if out.len() >= MAX_MATCHES {
                        out.push(format!("[stopped at {MAX_MATCHES} matches; narrow the query or path]"));
                        return out;
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_needs_exactly_one_match() {
        assert_eq!(apply_patch("a b c", "b", "B").unwrap(), "a B c");
        assert!(apply_patch("a b c", "x", "y").unwrap_err().contains("not found"));
        assert!(apply_patch("b b", "b", "y").unwrap_err().contains("2 times"));
        assert!(apply_patch("abc", "", "y").is_err());
    }

    #[test]
    fn write_paths_stay_inside_writable_roots() {
        let base = std::env::temp_dir().join(format!("archer-write-{}", std::process::id()));
        let writable = base.join("w");
        let outside = base.join("out");
        std::fs::create_dir_all(&writable).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let roots = canonical_roots(&[writable.clone()]);
        let w = |p: &Path| resolve_for_write(&roots, p.to_str().unwrap());

        assert!(w(&writable.join("new/deep/file.txt")).unwrap().ends_with("new/deep/file.txt"), "new nested file");
        assert!(w(&outside.join("x.txt")).is_err(), "outside");
        assert!(w(&writable.join("../out/x.txt")).is_err(), "dot-dot through an existing folder");
        assert!(w(&writable.join("new/../../out/x.txt")).is_err(), "dot-dot through a missing folder");
        assert!(resolve_for_write(&roots, "rel.txt").is_err(), "relative");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, writable.join("escape")).unwrap();
            assert!(w(&writable.join("escape/x.txt")).is_err(), "symlinked folder");
            std::fs::write(outside.join("t.txt"), "").unwrap();
            std::os::unix::fs::symlink(outside.join("t.txt"), writable.join("t.txt")).unwrap();
            assert!(w(&writable.join("t.txt")).is_err(), "symlinked file");
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn search_finds_lines_and_skips_hidden() {
        let base = std::env::temp_dir().join(format!("archer-search-{}", std::process::id()));
        std::fs::create_dir_all(base.join(".git")).unwrap();
        std::fs::write(base.join("a.rs"), "fn main() {}\nlet todo = 1;\n").unwrap();
        std::fs::write(base.join(".git/x"), "todo").unwrap();
        let hits = search(&[base.clone()], &regex::Regex::new("todo").unwrap());
        assert_eq!(hits.len(), 1);
        assert!(hits[0].ends_with("a.rs:2: let todo = 1;"));
        std::fs::remove_dir_all(&base).unwrap();
    }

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
