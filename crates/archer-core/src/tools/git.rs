//! Read-only git: `git_status`, `git_diff` and `git_log` in an approved
//! folder. Anything that changes the repo (commit, push, checkout) goes
//! through `terminal` and its approval card instead.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Value, json};

use super::terminal::folder_arg;
use super::{Tool, ToolResult};
use crate::llm::ToolSpec;

/// Runs git without touching the index lock or using colour. Ok is stdout.
pub async fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = tokio::process::Command::new("git")
        .args(["-c", "color.ui=never", "-c", "core.quotepath=off"])
        .args(args)
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("could not run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Status {
    /// `None` on a detached HEAD.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// (two-letter porcelain code, path); `??` is untracked.
    pub files: Vec<(String, String)>,
}

/// Parses `git status --porcelain=v1 --branch`.
pub fn parse_status(out: &str) -> Status {
    let mut s = Status::default();
    for line in out.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            let (names, counts) = head.split_once(" [").unwrap_or((head, ""));
            let names = names.strip_prefix("No commits yet on ").or(names.strip_prefix("Initial commit on ")).unwrap_or(names);
            let (branch, upstream) = names.split_once("...").map_or((names, None), |(b, u)| (b, Some(u.to_string())));
            s.branch = (!branch.starts_with("HEAD (")).then(|| branch.to_string());
            s.upstream = upstream;
            for part in counts.trim_end_matches(']').split(", ") {
                if let Some(n) = part.strip_prefix("ahead ") {
                    s.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = part.strip_prefix("behind ") {
                    s.behind = n.parse().unwrap_or(0);
                }
            }
        } else if line.len() > 3 {
            s.files.push((line[..2].to_string(), line[3..].to_string()));
        }
    }
    s
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Commit {
    pub hash: String,
    pub author: String,
    pub date: String,
    pub subject: String,
}

/// Field separator in [`LOG_FORMAT`]; never appears in normal commit text.
const SEP: char = '\u{1f}';
const LOG_FORMAT: &str = "--format=%h%x1f%an%x1f%ad%x1f%s";

pub fn parse_log(out: &str) -> Vec<Commit> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.splitn(4, SEP);
            Some(Commit { hash: f.next()?.into(), author: f.next()?.into(), date: f.next()?.into(), subject: f.next()?.into() })
        })
        .collect()
}

/// Branch and changed-file count for the chat header; `None` outside a repo.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub branch: Option<String>,
    pub dirty: usize,
    pub ahead: u32,
    pub behind: u32,
}

pub async fn summary(dir: &Path) -> Option<Summary> {
    let s = parse_status(&git(dir, &["status", "--porcelain=v1", "--branch"]).await.ok()?);
    Some(Summary { branch: s.branch, dirty: s.files.len(), ahead: s.ahead, behind: s.behind })
}

/// Uncommitted changes against HEAD (staged included); plain `git diff` in a repo with no commits.
pub async fn diff(dir: &Path, path: Option<&str>) -> Result<String, String> {
    let mut args = vec!["diff", "HEAD"];
    if let Some(p) = path {
        args.extend(["--", p]);
    }
    match git(dir, &args).await {
        Ok(d) => Ok(d),
        Err(_) => {
            args.remove(1);
            git(dir, &args).await
        }
    }
}

fn format_status(s: &Status) -> String {
    let mut out = match &s.branch {
        Some(b) => format!("On branch {b}"),
        None => "HEAD is detached".into(),
    };
    if let Some(u) = &s.upstream {
        out.push_str(&format!(" (tracking {u}, {} ahead, {} behind)", s.ahead, s.behind));
    }
    if s.files.is_empty() {
        out.push_str("\nWorking tree clean.");
    } else {
        out.push_str(&format!("\n{} changed files (XY: X = staged, Y = unstaged, ?? = untracked):", s.files.len()));
        for (code, path) in &s.files {
            out.push_str(&format!("\n{code} {path}"));
        }
    }
    out
}

/// Which git tool a [`Git`] value is.
#[derive(Clone, Copy)]
pub enum Kind {
    Status,
    Diff,
    Log,
}

pub struct Git {
    pub kind: Kind,
    pub roots: Arc<Vec<PathBuf>>,
    pub working_folder: Option<PathBuf>,
}

impl Tool for Git {
    fn spec(&self) -> ToolSpec {
        let cwd = json!({ "type": "string", "description": "Absolute folder inside the repo; defaults to the chat's working folder" });
        match self.kind {
            Kind::Status => ToolSpec::function(
                "git_status",
                "Show the current branch, upstream ahead/behind counts and changed files of a git repo.",
                json!({ "type": "object", "properties": { "cwd": cwd } }),
            ),
            Kind::Diff => ToolSpec::function(
                "git_diff",
                "Show uncommitted changes (staged and unstaged) against HEAD, optionally for one path. Untracked files are not included; see git_status.",
                json!({ "type": "object", "properties": { "cwd": cwd, "path": { "type": "string", "description": "File or folder, relative to cwd or absolute" } } }),
            ),
            Kind::Log => ToolSpec::function(
                "git_log",
                "Show recent commits: short hash, author, date and subject.",
                json!({ "type": "object", "properties": { "cwd": cwd, "limit": { "type": "integer", "description": "Default 20, at most 200" } } }),
            ),
        }
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let dir = folder_arg(&self.roots, self.working_folder.as_deref(), &args)?;
            match self.kind {
                Kind::Status => Ok(format_status(&parse_status(&git(&dir, &["status", "--porcelain=v1", "--branch"]).await?))),
                Kind::Diff => {
                    let path = args.get("path").and_then(Value::as_str).filter(|p| !p.is_empty());
                    let d = diff(&dir, path).await?;
                    Ok(if d.trim().is_empty() { "No uncommitted changes.".into() } else { d })
                }
                Kind::Log => {
                    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 200).to_string();
                    let out = git(&dir, &["log", "-n", &limit, "--date=short", LOG_FORMAT]).await?;
                    let commits = parse_log(&out);
                    if commits.is_empty() {
                        return Ok("No commits yet.".into());
                    }
                    Ok(commits.iter().map(|c| format!("{} {} {}: {}", c.hash, c.date, c.author, c.subject)).collect::<Vec<_>>().join("\n"))
                }
            }
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_headers_and_files() {
        let s = parse_status("## main...origin/main [ahead 2, behind 1]\n M src/lib.rs\nA  new.rs\n?? notes.txt\nR  old.rs -> moved.rs\n");
        assert_eq!(s.branch.as_deref(), Some("main"));
        assert_eq!(s.upstream.as_deref(), Some("origin/main"));
        assert_eq!((s.ahead, s.behind), (2, 1));
        assert_eq!(s.files.len(), 4);
        assert_eq!(s.files[0], (" M".into(), "src/lib.rs".into()));
        assert_eq!(s.files[3].1, "old.rs -> moved.rs");

        let s = parse_status("## No commits yet on trunk\n?? a\n");
        assert_eq!((s.branch.as_deref(), s.upstream, s.files.len()), (Some("trunk"), None, 1));
        let s = parse_status("## HEAD (no branch)\n");
        assert_eq!(s.branch, None);
        let s = parse_status("## feature/x...origin/feature/x [behind 3]\n");
        assert_eq!((s.branch.as_deref(), s.ahead, s.behind), (Some("feature/x"), 0, 3));
        assert!(format_status(&parse_status("## dev\n")).ends_with("Working tree clean."));
    }

    #[test]
    fn parses_log_lines() {
        let out = "abc1234\u{1f}Ada\u{1f}2026-12-01\u{1f}fix: keep a | in the subject\nbad line\n";
        let c = parse_log(out);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0], Commit { hash: "abc1234".into(), author: "Ada".into(), date: "2026-12-01".into(), subject: "fix: keep a | in the subject".into() });
    }

    #[tokio::test(flavor = "current_thread")]
    async fn status_and_log_on_a_real_repo() {
        let dir = std::env::temp_dir().join(format!("archer-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        if git(&dir, &["init", "-q", "-b", "main"]).await.is_err() {
            return; // no git on this machine
        }
        std::fs::write(dir.join("a.txt"), "1\n").unwrap();
        let s = summary(&dir).await.unwrap();
        assert_eq!((s.branch.as_deref(), s.dirty), (Some("main"), 1));
        git(&dir, &["add", "."]).await.unwrap();
        git(&dir, &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-qm", "first"]).await.unwrap();
        std::fs::write(dir.join("a.txt"), "2\n").unwrap();
        assert!(diff(&dir, Some("a.txt")).await.unwrap().contains("+2"));
        let log = parse_log(&git(&dir, &["log", LOG_FORMAT]).await.unwrap());
        assert_eq!(log[0].subject, "first");
        assert!(summary(&std::env::temp_dir().join("archer-no-such-dir")).await.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
