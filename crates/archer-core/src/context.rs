//! Context the owner brings into a chat: project instruction files from the
//! working folder, and `@` references in a message (files, folders, the git
//! diff, web pages) expanded into attachments.

use std::path::{Path, PathBuf};

use crate::tools::files::resolve;

/// Instruction files loaded from the working folder, in prompt order.
pub const CONTEXT_FILES: &[&str] = &["ARCHER.md", "AGENTS.md", "CLAUDE.md", ".cursorrules"];
const MAX_CONTEXT_BYTES: usize = 32 * 1024;
const MAX_ATTACHMENT_BYTES: usize = 128 * 1024;
const MAX_TREE_ENTRIES: usize = 300;
const TREE_SKIP: &[&str] = &["node_modules", "target", "dist", "build", "__pycache__", "venv"];

fn cut(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut at = max;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        text.truncate(at);
        text.push_str(&format!("\n[cut at {} KB]", max / 1024));
    }
    text
}

/// For each name in [`CONTEXT_FILES`], the nearest copy found walking up from
/// `folder` without leaving the approved root that contains it.
pub fn load_context_files(folder: &Path, roots: &[PathBuf]) -> Vec<(PathBuf, String)> {
    let Ok(start) = resolve(roots, &folder.to_string_lossy()) else { return vec![] };
    let Some(root) = roots.iter().filter(|r| start.starts_with(r)).max_by_key(|r| r.as_os_str().len()) else { return vec![] };
    let mut out = Vec::new();
    for name in CONTEXT_FILES {
        let mut dir = start.as_path();
        loop {
            let candidate = dir.join(name);
            // resolve() again so a symlinked file can't pull in something outside the roots.
            if let Ok(real) = resolve(roots, &candidate.to_string_lossy()) {
                if real.is_file() {
                    if let Ok(text) = std::fs::read_to_string(&real) {
                        out.push((candidate, cut(text, MAX_CONTEXT_BYTES)));
                    }
                    break;
                }
            }
            match dir.parent() {
                Some(parent) if dir != root.as_path() => dir = parent,
                _ => break,
            }
        }
    }
    out
}

/// `@` references in a message: whitespace-separated words starting with `@`,
/// trailing punctuation trimmed, that are `diff`, an http(s) URL, or contain
/// `/` or `.` (so `@alex` stays plain text). Mirrored by `parseRefs` in the UI.
pub fn parse_refs(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let Some(r) = word.strip_prefix('@') else { continue };
        let r = r.trim_end_matches(['.', ',', ';', ':', '!', '?', ')']);
        let ok = r == "diff" || r.starts_with("http://") || r.starts_with("https://") || r.contains(['/', '.']);
        if ok && !out.iter().any(|o| o == r) {
            out.push(r.to_string());
        }
    }
    out
}

/// Turns a relative reference into an absolute path using the working folder.
fn absolute(r: &str, working_folder: Option<&Path>) -> Result<String, String> {
    if Path::new(r).is_absolute() {
        return Ok(r.to_string());
    }
    let base = working_folder.ok_or("set a working folder for this chat to use relative paths")?;
    Ok(base.join(r).to_string_lossy().into_owned())
}

/// Appends each reference's content to `text` as `<attachment ref="...">`
/// blocks. Fails on the first reference that can't be read, so the owner can
/// fix or remove it before sending.
pub async fn expand_refs(text: &str, roots: &[PathBuf], working_folder: Option<&Path>) -> Result<String, String> {
    let mut out = text.to_string();
    for r in parse_refs(text) {
        let body = attachment(&r, roots, working_folder).await.map_err(|e| format!("Could not attach @{r}: {e}"))?;
        out.push_str(&format!("\n\n<attachment ref=\"{r}\">\n{}\n</attachment>", body.trim_end()));
    }
    Ok(out)
}

async fn attachment(r: &str, roots: &[PathBuf], working_folder: Option<&Path>) -> Result<String, String> {
    if r.starts_with("http://") || r.starts_with("https://") {
        return crate::tools::web::fetch(r).await.map(|t| cut(t, MAX_ATTACHMENT_BYTES));
    }
    if r == "diff" {
        let dir = working_folder.ok_or("set a working folder for this chat first")?;
        let dir = resolve(roots, &dir.to_string_lossy())?;
        return git_diff(&dir).await;
    }
    let path = resolve(roots, &absolute(r, working_folder)?)?;
    if path.is_dir() {
        let root = path.clone();
        let lines = tokio::task::spawn_blocking(move || tree(&root)).await.map_err(|e| e.to_string())?;
        return Ok(format!("{}/\n{}", path.display(), lines.join("\n")));
    }
    let bytes = tokio::fs::read(&path).await.map_err(|e| e.to_string())?;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return Err("looks like a binary file".into());
    }
    Ok(cut(String::from_utf8_lossy(&bytes).into_owned(), MAX_ATTACHMENT_BYTES))
}

async fn git_diff(dir: &Path) -> Result<String, String> {
    let run = |args: &'static [&'static str]| tokio::process::Command::new("git").args(args).current_dir(dir).output();
    // `HEAD` includes staged changes; a repo with no commits yet has no HEAD.
    let mut out = run(&["diff", "HEAD"]).await.map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        out = run(&["diff"]).await.map_err(|e| format!("could not run git: {e}"))?;
    }
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let diff = String::from_utf8_lossy(&out.stdout).into_owned();
    Ok(if diff.trim().is_empty() { "(no uncommitted changes)".into() } else { cut(diff, MAX_ATTACHMENT_BYTES) })
}

/// Indented listing, hidden and build folders skipped, symlinks not followed.
fn tree(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs = Vec::new();
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if name.starts_with('.') || (is_dir && TREE_SKIP.contains(&name.as_str())) {
                continue;
            }
            if out.len() >= MAX_TREE_ENTRIES {
                out.push(format!("[stopped at {MAX_TREE_ENTRIES} entries]"));
                return out;
            }
            let rel = e.path().strip_prefix(root).map(|p| p.to_string_lossy().into_owned()).unwrap_or(name);
            out.push(if is_dir { format!("{rel}/") } else { rel });
            if is_dir && depth < 3 {
                subdirs.push((e.path(), depth + 1));
            }
        }
        stack.extend(subdirs.into_iter().rev());
    }
    out
}

/// Up to 20 completions for a partly typed `@` path. Folders end with `/`.
/// Relative input completes against the working folder.
pub fn complete_path(roots: &[PathBuf], working_folder: Option<&Path>, typed: &str) -> Vec<String> {
    let (dir_part, name_part) = match typed.rfind('/') {
        Some(i) => (&typed[..=i], &typed[i + 1..]),
        None => ("", typed),
    };
    let dir = if dir_part.is_empty() {
        match working_folder {
            Some(w) => w.to_string_lossy().into_owned(),
            None => return vec![],
        }
    } else {
        match absolute(dir_part, working_folder) {
            Ok(d) => d,
            Err(_) => return vec![],
        }
    };
    let Ok(dir) = resolve(roots, &dir) else { return vec![] };
    let Ok(entries) = std::fs::read_dir(&dir) else { return vec![] };
    let mut out: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let hidden_ok = name_part.starts_with('.') || !name.starts_with('.');
            if !hidden_ok || !name.to_lowercase().starts_with(&name_part.to_lowercase()) {
                return None;
            }
            let slash = if e.path().is_dir() { "/" } else { "" };
            Some(format!("{dir_part}{name}{slash}"))
        })
        .collect();
    out.sort();
    out.truncate(20);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_at_references() {
        let refs = parse_refs("look at @src/main.rs, @README.md. and @docs/ plus @diff; ask @alex or me@mail.com @https://x.dev/a?b=1");
        assert_eq!(refs, ["src/main.rs", "README.md", "docs/", "diff", "https://x.dev/a?b=1"]);
        assert_eq!(parse_refs("@a.txt @a.txt"), ["a.txt"], "deduplicated");
        assert!(parse_refs("email@example.com @ @x").is_empty());
    }

    #[tokio::test]
    async fn expands_files_and_folders_inside_roots_only() {
        let base = std::env::temp_dir().join(format!("archer-refs-{}", std::process::id()));
        std::fs::create_dir_all(base.join("proj/src")).unwrap();
        std::fs::write(base.join("proj/src/lib.rs"), "pub fn x() {}").unwrap();
        std::fs::write(base.join("proj/AGENTS.md"), "Be brief.").unwrap();
        std::fs::write(base.join("secret.txt"), "no").unwrap();
        let roots = crate::tools::files::canonical_roots(&[base.join("proj")]);
        let wf = roots[0].clone();

        let out = expand_refs("see @src/lib.rs and @src/", &roots, Some(&wf)).await.unwrap();
        assert!(out.starts_with("see @src/lib.rs and @src/\n\n<attachment ref=\"src/lib.rs\">\npub fn x() {}\n</attachment>"));
        assert!(out.contains("<attachment ref=\"src/\">") && out.contains("\nlib.rs\n"));
        assert!(expand_refs("@../secret.txt", &roots, Some(&wf)).await.is_err(), "escape");
        assert!(expand_refs("@src/lib.rs", &roots, None).await.is_err(), "relative without a working folder");

        let ctx = load_context_files(&wf.join("src"), &roots);
        assert_eq!(ctx.len(), 1, "AGENTS.md found walking up");
        assert_eq!(ctx[0].1, "Be brief.");
        assert_eq!(complete_path(&roots, Some(&wf), "sr"), ["src/"]);
        assert_eq!(complete_path(&roots, Some(&wf), "src/l"), ["src/lib.rs"]);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
