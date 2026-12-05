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

/// An existing entry to delete or move, *without* following a final symlink
/// (so deleting a link never touches its target). The parent is resolved and
/// must sit inside a root, and the entry may not be a root itself.
pub fn resolve_entry(roots: &[PathBuf], path: &str) -> Result<PathBuf, String> {
    if roots.is_empty() {
        return Err("no folders are writable; the owner can add one in Settings".into());
    }
    let requested = Path::new(path);
    if !requested.is_absolute() {
        return Err(format!("use an absolute path inside a writable folder: {}", list_roots(roots)));
    }
    if requested.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("{path}: `..` is not allowed here"));
    }
    std::fs::symlink_metadata(requested).map_err(|e| format!("{path}: {e}"))?;
    let (Some(parent), Some(name)) = (requested.parent(), requested.file_name()) else {
        return Err(format!("{path} can't be changed"));
    };
    let real = std::fs::canonicalize(parent).map_err(|e| format!("{path}: {e}"))?.join(name);
    if roots.iter().any(|r| real == *r || std::fs::canonicalize(&real).is_ok_and(|c| c == *r)) {
        return Err(format!("{path} is a writable folder itself; remove it from Settings instead"));
    }
    if roots.iter().any(|r| real.starts_with(r)) {
        Ok(real)
    } else {
        Err(format!("{path} is outside the writable folders: {}", list_roots(roots)))
    }
}

/// `to` itself, or `to/<name of from>` when `to` is an existing folder. Must not exist yet.
fn destination(roots: &[PathBuf], from: &Path, to: &str) -> Result<PathBuf, String> {
    let mut dest = resolve_for_write(roots, to)?;
    if dest.is_dir() {
        dest.push(from.file_name().ok_or("source has no name")?);
    }
    if std::fs::symlink_metadata(&dest).is_ok() {
        return Err(format!("{} already exists; delete it first or pick another name", dest.display()));
    }
    if dest.starts_with(from) {
        return Err("can't put a folder inside itself".into());
    }
    Ok(dest)
}

/// "file, 4 KB" or "folder with 132 files, 18 MB" for approval cards. Counting stops at 10,000 entries.
fn describe(path: &Path) -> String {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return "missing".into() };
    if meta.file_type().is_symlink() {
        return "symlink (only the link is changed)".into();
    }
    if !meta.is_dir() {
        return format!("file, {}", size(meta.len()));
    }
    let (mut files, mut bytes, mut stack) = (0u64, 0u64, vec![path.to_path_buf()]);
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if files >= 10_000 {
                return format!("folder with over 10,000 files, over {}", size(bytes));
            }
            if m.is_dir() && !e.file_type().is_ok_and(|t| t.is_symlink()) {
                stack.push(e.path());
            } else {
                files += 1;
                bytes += m.len();
            }
        }
    }
    format!("folder with {files} file{}, {}", if files == 1 { "" } else { "s" }, size(bytes))
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} bytes"),
        b if b < 1024 * 1024 => format!("{} KB", b / 1024),
        b if b < 1024 * 1024 * 1024 => format!("{:.1} MB", b as f64 / 1048576.0),
        b => format!("{:.1} GB", b as f64 / 1073741824.0),
    }
}

/// Copies a file or folder tree. Symlinks are recreated as links, never followed.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
        return Ok(());
    }
    if !meta.is_dir() {
        return std::fs::copy(from, to).map(drop);
    }
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        copy_tree(&e.path(), &to.join(e.file_name()))?;
    }
    Ok(())
}

fn is_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

pub struct DeletePath {
    pub roots: Arc<Vec<PathBuf>>,
    pub guard: Arc<Guard>,
}

impl Tool for DeletePath {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "delete_path",
            "Delete a file or folder inside a writable folder. By default it goes to the Trash, so the owner can get it back. \
             Set `permanent` only when the owner explicitly asks to delete permanently; that always asks the owner first.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute path of the file or folder" },
                    "permanent": { "type": "boolean", "description": "Skip the Trash. Can't be undone for folders." }
                },
                "required": ["path"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let path = arg(&args, "path")?;
            let permanent = args.get("permanent").and_then(Value::as_bool).unwrap_or(false);
            let target = resolve_entry(&self.roots, path)?;
            let what = describe(&target);
            let folder = target.parent().unwrap_or(&target).to_path_buf();
            let subject = target.display().to_string();
            if permanent {
                let file = is_file(&target);
                let detail = if file { format!("{what}. It can be restored with this turn's roll back.") } else { format!("{what}. This can't be undone.") };
                let snapshot: &[&Path] = if file { &[&target] } else { &[] };
                self.guard.check_change("delete_path", "delete_permanent", &folder, &subject, &detail, true, snapshot).await?;
                let t = target.clone();
                tokio::task::spawn_blocking(move || if std::fs::symlink_metadata(&t)?.is_dir() { std::fs::remove_dir_all(&t) } else { std::fs::remove_file(&t) })
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| format!("{path}: {e}"))?;
                Ok(format!("Permanently deleted {subject} ({what})"))
            } else {
                self.guard.check_change("delete_path", "delete", &folder, &subject, &format!("{what}. It goes to the Trash."), false, &[]).await?;
                let t = target.clone();
                tokio::task::spawn_blocking(move || move_to_trash(&t)).await.map_err(|e| e.to_string())?.map_err(|e| format!("{path}: could not move to the Trash: {e}"))?;
                Ok(format!("Moved {subject} to the Trash ({what})"))
            }
        }
        .boxed()
    }
}

pub struct MovePath {
    pub roots: Arc<Vec<PathBuf>>,
    pub guard: Arc<Guard>,
}

impl Tool for MovePath {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "move_path",
            "Move or rename a file or folder; both places must be inside writable folders. If `to` is an existing folder, \
             the item moves into it. Never overwrites: fails if the destination exists.",
            json!({
                "type": "object",
                "properties": {
                    "from": { "type": "string", "description": "Absolute path to move" },
                    "to": { "type": "string", "description": "Absolute new path, or an existing folder to move into" }
                },
                "required": ["from", "to"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let from = resolve_entry(&self.roots, arg(&args, "from")?)?;
            let to = destination(&self.roots, &from, arg(&args, "to")?)?;
            let subject = format!("{} → {}", from.display(), to.display());
            let file = is_file(&from);
            let snapshot: Vec<&Path> = if file { vec![&from, &to] } else { vec![] };
            let folder = from.parent().unwrap_or(&from).to_path_buf();
            self.guard.check_change("move_path", "move", &folder, &subject, &describe(&from), false, &snapshot).await?;
            let (f, t) = (from.clone(), to.clone());
            tokio::task::spawn_blocking(move || {
                if let Some(parent) = t.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                match std::fs::rename(&f, &t) {
                    // Another disk: copy, then remove the original.
                    Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
                        copy_tree(&f, &t)?;
                        if std::fs::symlink_metadata(&f)?.is_dir() { std::fs::remove_dir_all(&f) } else { std::fs::remove_file(&f) }
                    }
                    other => other,
                }
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("could not move: {e}"))?;
            Ok(format!("Moved {subject}"))
        }
        .boxed()
    }
}

pub struct CopyPath {
    /// Readable roots (the source).
    pub read: Arc<Vec<PathBuf>>,
    /// Writable roots (the destination).
    pub write: Arc<Vec<PathBuf>>,
    pub guard: Arc<Guard>,
}

impl Tool for CopyPath {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "copy_path",
            "Copy a file or folder from an approved folder into a writable folder. If `to` is an existing folder, the copy \
             goes inside it. Never overwrites: fails if the destination exists.",
            json!({
                "type": "object",
                "properties": {
                    "from": { "type": "string", "description": "Absolute path to copy" },
                    "to": { "type": "string", "description": "Absolute new path, or an existing folder to copy into" }
                },
                "required": ["from", "to"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let from = resolve(&self.read, arg(&args, "from")?)?;
            let to = destination(&self.write, &from, arg(&args, "to")?)?;
            let subject = format!("{} → {}", from.display(), to.display());
            let snapshot: Vec<&Path> = if is_file(&from) { vec![&to] } else { vec![] };
            let folder = to.parent().unwrap_or(&to).to_path_buf();
            self.guard.check_change("copy_path", "copy", &folder, &subject, &describe(&from), false, &snapshot).await?;
            let (f, t) = (from.clone(), to.clone());
            tokio::task::spawn_blocking(move || {
                if let Some(parent) = t.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                copy_tree(&f, &t)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("could not copy: {e}"))?;
            Ok(format!("Copied {subject}"))
        }
        .boxed()
    }
}

pub struct MakeFolder {
    pub roots: Arc<Vec<PathBuf>>,
    pub guard: Arc<Guard>,
}

impl Tool for MakeFolder {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "make_folder",
            "Create a folder (and any missing parents) inside a writable folder.",
            json!({
                "type": "object",
                "properties": { "path": { "type": "string", "description": "Absolute folder path" } },
                "required": ["path"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let path = arg(&args, "path")?;
            let dir = resolve_for_write(&self.roots, path)?;
            if dir.is_dir() {
                return Ok(format!("{} already exists", dir.display()));
            }
            let subject = dir.display().to_string();
            let folder = dir.parent().unwrap_or(&dir).to_path_buf();
            self.guard.check_change("make_folder", "mkdir", &folder, &subject, "New empty folder.", false, &[]).await?;
            tokio::fs::create_dir_all(&dir).await.map_err(|e| format!("{path}: {e}"))?;
            Ok(format!("Created folder {subject}"))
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

    #[tokio::test]
    async fn file_ops_follow_permission_mode_and_stay_inside_roots() {
        use super::super::safety::PermissionMode;
        let base = std::env::temp_dir().join(format!("archer-ops-{}", std::process::id()));
        let w = base.join("w");
        std::fs::create_dir_all(w.join("sub")).unwrap();
        std::fs::write(w.join("a.txt"), "a").unwrap();
        std::fs::write(base.join("outside.txt"), "keep").unwrap();
        let roots = Arc::new(canonical_roots(&[w.clone()]));
        let rw = roots.first().unwrap().clone();
        let p = |s: &str| rw.join(s).to_string_lossy().into_owned();
        let guard = |mode| Arc::new(Guard { mode, ..Guard::default() });

        // Ask mode with nobody to answer: nothing changes.
        let mv = MovePath { roots: roots.clone(), guard: guard(PermissionMode::Ask) };
        assert!(mv.call(json!({ "from": p("a.txt"), "to": p("b.txt") })).await.is_err());
        assert!(rw.join("a.txt").exists());

        // Auto-approve edits: move into a folder, copy, new folder apply directly.
        let auto = guard(PermissionMode::AutoEdits);
        let mv = MovePath { roots: roots.clone(), guard: auto.clone() };
        mv.call(json!({ "from": p("a.txt"), "to": p("sub") })).await.unwrap();
        assert!(rw.join("sub/a.txt").exists() && !rw.join("a.txt").exists());
        let cp = CopyPath { read: roots.clone(), write: roots.clone(), guard: auto.clone() };
        cp.call(json!({ "from": p("sub"), "to": p("copy") })).await.unwrap();
        assert_eq!(std::fs::read_to_string(rw.join("copy/a.txt")).unwrap(), "a");
        assert!(cp.call(json!({ "from": p("sub"), "to": p("copy") })).await.is_ok(), "existing folder: copies inside it");
        assert!(cp.call(json!({ "from": p("sub"), "to": p("copy") })).await.unwrap_err().contains("already exists"), "never overwrites");
        assert!(mv.call(json!({ "from": p("sub"), "to": p("sub/inner") })).await.is_err(), "folder into itself");
        let mk = MakeFolder { roots: roots.clone(), guard: auto.clone() };
        mk.call(json!({ "path": p("new/deep") })).await.unwrap();
        assert!(rw.join("new/deep").is_dir());

        // Permanent deletes ask even in full access; with nobody to answer they don't happen.
        let del = DeletePath { roots: roots.clone(), guard: guard(PermissionMode::Full) };
        assert!(del.call(json!({ "path": p("copy"), "permanent": true })).await.is_err());
        assert!(rw.join("copy").exists());

        // Roots themselves, paths outside, `..` and symlink targets are off limits.
        assert!(resolve_entry(&roots, rw.to_str().unwrap()).unwrap_err().contains("writable folder itself"));
        assert!(resolve_entry(&roots, base.join("outside.txt").to_str().unwrap()).is_err());
        assert!(resolve_entry(&roots, &format!("{}/sub/../a.txt", rw.display())).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.join("outside.txt"), rw.join("link")).unwrap();
            assert_eq!(resolve_entry(&roots, &p("link")).unwrap(), rw.join("link"), "the link itself, not its target");
            assert!(mv.call(json!({ "from": base.join("outside.txt").to_string_lossy(), "to": p("x") })).await.is_err());
        }
        assert_eq!(std::fs::read_to_string(base.join("outside.txt")).unwrap(), "keep");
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

#[cfg(not(target_os = "ios"))]
fn move_to_trash(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| e.to_string())
}

// ponytail: iOS has no Trash; files there live in the app's own sandbox.
#[cfg(target_os = "ios")]
fn move_to_trash(_: &Path) -> Result<(), String> {
    Err("there is no Trash on iOS; use permanent delete".into())
}
