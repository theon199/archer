//! Approval gate for anything that changes the machine: file writes, patches
//! and shell commands. Deny-list matches are always refused, allowlisted
//! command prefixes run without asking, and everything else waits for the
//! owner's answer in the chat. Every decision is written to the journal.
//!
//! ponytail: the deny list is a guard rail against obvious accidents, not a
//! sandbox. A determined command can always be phrased around a pattern;
//! the approval card is the real control.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::AgentEvent;
use crate::config::Settings;
use crate::store::Store;

/// The UI side of a turn: shows prompts and returns the owner's answers.
pub trait Host: Send + Sync {
    /// Shows `event` (an approval or question carrying `id`) and waits for the
    /// reply. `None` means no answer is coming (turn stopped, window closed).
    fn ask(&self, id: &str, event: AgentEvent) -> BoxFuture<'static, Option<Value>>;
    /// Fire-and-forget UI update, such as a changed todo list.
    fn notify(&self, event: AgentEvent);
}

/// A command prefix that runs without asking, optionally only inside one folder.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AllowRule {
    pub prefix: String,
    #[serde(default)]
    pub folder: Option<PathBuf>,
}

/// Seed for Settings. Matched on whole words, `*` matches anything.
pub const DEFAULT_DENIED: &[&str] = &[
    "rm -rf /",
    "rm -fr /",
    "rm -rf ~",
    "rm -rf ~/",
    "rm *--no-preserve-root*",
    "mkfs*",
    "dd *of=/dev/*",
    "> /dev/sd*",
    "chmod -r 777 /",
    "diskutil erase*",
    "shutdown*",
    "reboot",
];

/// How much the owner wants to be asked, set in Settings. Deny-list matches
/// are refused in every mode, and permanent deletes always ask.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Every change and command waits for the owner's click.
    #[default]
    Ask,
    /// File changes inside writable folders (write, patch, trash, move, copy,
    /// new folder) apply directly; commands and scripts still ask.
    AutoEdits,
    /// File changes, commands and scripts all run without asking.
    Full,
}

impl PermissionMode {
    fn label(self) -> &'static str {
        match self {
            Self::Ask => "approved",
            Self::AutoEdits => "auto-approved (auto-approve edits)",
            Self::Full => "auto-approved (full access)",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ApprovalRequest {
    /// `command`, `code`, `write`, `patch`, `delete`, `delete_permanent`, `move`,
    /// `copy`, `mkdir`, `skill`, `schedule`, `browser`, `browser_eval` or `screenshot`.
    pub kind: &'static str,
    pub folder: String,
    pub subject: String,
    pub detail: String,
    pub prefix: Option<String>,
}

#[derive(Default)]
pub struct Guard {
    pub denied: Vec<String>,
    pub allowed: Mutex<Vec<AllowRule>>,
    pub host: Option<Arc<dyn Host>>,
    pub store: Option<Arc<Mutex<Store>>>,
    pub conversation_id: Option<i64>,
    /// Where "Always allow" rules are saved.
    pub settings_dir: Option<PathBuf>,
    /// Saves each file's original bytes before the turn first changes it.
    pub checkpoint: Option<Arc<crate::checkpoint::Checkpoint>>,
    /// Coding mode: writes and patches inside this (canonical) project folder apply
    /// without a card. The checkpoint is still taken, so the turn can be rolled back.
    pub auto_write_root: Option<PathBuf>,
    pub mode: PermissionMode,
}

/// What a scheduled run's host answers for an approval kind the owner
/// pre-approved for that task. Journaled as such, never as the owner's click.
pub const PREAPPROVED: &str = "preapproved";

fn approved_label(answer: &str) -> &'static str {
    if answer == PREAPPROVED { "pre-approved for this scheduled task" } else { "approved once" }
}

static NEXT_PROMPT: AtomicU64 = AtomicU64::new(1);

/// Unique id for a prompt shown to the owner.
pub fn prompt_id() -> String {
    format!("prompt-{}-{}", std::process::id(), NEXT_PROMPT.fetch_add(1, Ordering::Relaxed))
}

impl Guard {
    /// Ok to run `command` in `cwd`, or an error the model sees.
    pub async fn check_command(&self, tool: &str, command: &str, cwd: &Path) -> Result<(), String> {
        if let Some(p) = deny_match(&self.denied, command) {
            self.record(tool, command, &format!("refused by deny list: {p}"));
            return Err(format!("refused: the command matches the blocked pattern `{p}`"));
        }
        let rule = allow_match(&self.allowed.lock().unwrap(), command, cwd).map(|r| r.prefix.clone());
        if let Some(prefix) = rule {
            self.record(tool, command, &format!("auto-allowed: {prefix}"));
            return Ok(());
        }
        if self.mode == PermissionMode::Full {
            self.record(tool, command, self.mode.label());
            return Ok(());
        }
        let prefix = suggest_prefix(command);
        let request = ApprovalRequest {
            kind: "command",
            folder: cwd.display().to_string(),
            subject: command.into(),
            detail: String::new(),
            prefix: Some(prefix.clone()).filter(|p| !p.is_empty()),
        };
        match self.ask(request).await.as_deref() {
            Some("once") => {
                self.record(tool, command, "approved once");
                Ok(())
            }
            Some(PREAPPROVED) => {
                self.record(tool, command, "pre-approved for this scheduled task");
                Ok(())
            }
            Some("always") if !prefix.is_empty() => {
                let rule = AllowRule { prefix: prefix.clone(), folder: Some(cwd.to_path_buf()) };
                self.allowed.lock().unwrap().push(rule.clone());
                if let Err(e) = self.persist(rule) {
                    self.record(tool, command, &format!("always allowed: {prefix} (not saved: {e})"));
                } else {
                    self.record(tool, command, &format!("always allowed: {prefix}"));
                }
                Ok(())
            }
            answer => self.denied(tool, command, answer.is_none()),
        }
    }

    /// A command for the Docker sandbox: the deny list still applies, no card.
    pub fn check_sandboxed(&self, tool: &str, command: &str, image: &str) -> Result<(), String> {
        if let Some(p) = deny_match(&self.denied, command) {
            self.record(tool, command, &format!("refused by deny list: {p}"));
            return Err(format!("refused: the command matches the blocked pattern `{p}`"));
        }
        self.record(tool, command, &format!("ran in the Docker sandbox ({image})"));
        Ok(())
    }

    /// Writes and patches ask, except inside coding mode's project folder.
    pub async fn check_write(&self, tool: &str, kind: &'static str, path: &Path, detail: String) -> Result<(), String> {
        let subject = path.display().to_string();
        if self.auto_write_root.as_ref().is_some_and(|root| path.starts_with(root)) {
            self.record(tool, &subject, "applied directly (coding mode)");
            if let Some(cp) = &self.checkpoint {
                cp.save(path).map_err(|e| format!("could not save a checkpoint before writing: {e}"))?;
            }
            return Ok(());
        }
        if self.mode != PermissionMode::Ask {
            self.record(tool, &subject, self.mode.label());
            if let Some(cp) = &self.checkpoint {
                cp.save(path).map_err(|e| format!("could not save a checkpoint before writing: {e}"))?;
            }
            return Ok(());
        }
        let folder = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
        let request = ApprovalRequest { kind, folder, subject: subject.clone(), detail, prefix: None };
        match self.ask(request).await.as_deref() {
            Some(answer @ ("once" | "always" | PREAPPROVED)) => {
                self.record(tool, &subject, approved_label(answer));
                if let Some(cp) = &self.checkpoint {
                    // No checkpoint, no write: an edit that can't be rolled back must not happen silently.
                    cp.save(path).map_err(|e| format!("could not save a checkpoint before writing: {e}"))?;
                }
                Ok(())
            }
            answer => self.denied(tool, &subject, answer.is_none()),
        }
    }

    /// Scripts always ask; the card shows the whole script.
    pub async fn check_code(&self, tool: &str, language: &str, code: &str) -> Result<(), String> {
        let subject = format!("{language} script, {} lines", code.lines().count());
        if self.mode == PermissionMode::Full {
            self.record(tool, &subject, self.mode.label());
            return Ok(());
        }
        self.confirm(tool, "code", "a new temporary folder", &subject, code).await
    }

    /// Trash, move, copy and new-folder changes. They ask in Ask mode and apply
    /// directly in the auto modes (and in coding mode's project folder);
    /// `always_ask` (permanent deletes) asks in every mode. `snapshot` lists
    /// single files to checkpoint first, so the turn can be rolled back.
    pub async fn check_change(
        &self,
        tool: &str,
        kind: &'static str,
        folder: &Path,
        subject: &str,
        detail: &str,
        always_ask: bool,
        snapshot: &[&Path],
    ) -> Result<(), String> {
        let in_project = self.auto_write_root.as_ref().is_some_and(|root| folder.starts_with(root));
        if always_ask || (self.mode == PermissionMode::Ask && !in_project) {
            self.confirm(tool, kind, &folder.display().to_string(), subject, detail).await?;
        } else {
            self.record(tool, subject, if in_project { "applied directly (coding mode)" } else { self.mode.label() });
        }
        if let Some(cp) = &self.checkpoint {
            for path in snapshot {
                cp.save(path).map_err(|e| format!("could not save a checkpoint first: {e}"))?;
            }
        }
        Ok(())
    }

    /// Any other change that always asks (saving a skill, creating a scheduled
    /// task); the card shows `detail` in full.
    pub async fn confirm(&self, tool: &str, kind: &'static str, folder: &str, subject: &str, detail: &str) -> Result<(), String> {
        self.confirm_answer(tool, kind, folder, subject, detail).await.map(drop)
    }

    /// Like [`Guard::confirm`], returning the approving answer (`once`, `always` or [`PREAPPROVED`]).
    pub async fn confirm_answer(&self, tool: &str, kind: &'static str, folder: &str, subject: &str, detail: &str) -> Result<String, String> {
        let request =
            ApprovalRequest { kind, folder: folder.into(), subject: subject.into(), detail: detail.into(), prefix: None };
        match self.ask(request).await.as_deref() {
            Some(answer @ ("once" | "always" | PREAPPROVED)) => {
                self.record(tool, subject, approved_label(answer));
                Ok(answer.to_string())
            }
            answer => self.denied(tool, subject, answer.is_none()).map(|_| String::new()),
        }
    }

    fn denied(&self, tool: &str, subject: &str, unanswered: bool) -> Result<(), String> {
        if unanswered {
            self.record(tool, subject, "not answered");
            Err("no answer from the owner, so this did not run".into())
        } else {
            self.record(tool, subject, "denied");
            Err("the owner denied this; do not retry it unless they ask".into())
        }
    }

    async fn ask(&self, request: ApprovalRequest) -> Option<String> {
        let host = self.host.as_ref()?;
        let id = prompt_id();
        let reply = host.ask(&id, AgentEvent::Approval { id: id.clone(), request }).await?;
        reply.as_str().map(String::from)
    }

    /// Writes one line to the decision journal.
    pub fn record(&self, tool: &str, subject: &str, decision: &str) {
        if let Some(store) = &self.store {
            // ponytail: a failed journal write must not block the action itself.
            let _ = store.lock().unwrap().add_decision(self.conversation_id, tool, subject, decision);
        }
    }

    fn persist(&self, rule: AllowRule) -> Result<(), String> {
        let Some(dir) = &self.settings_dir else { return Ok(()) };
        let mut settings = Settings::load(dir).map_err(|e| e.to_string())?;
        if !settings.allowed_commands.contains(&rule) {
            settings.allowed_commands.push(rule);
        }
        settings.save(dir).map_err(|e| e.to_string())
    }
}

/// Lowercased words with quotes removed, so `RM -rf "/"` reads as `rm -rf /`.
fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(|w| w.replace(['"', '\''], "").to_lowercase()).filter(|w| !w.is_empty()).collect()
}

/// First pattern that matches a run of whole words in any part of the
/// command (parts are split on `;`, `|`, `&` and newlines).
pub fn deny_match<'a>(patterns: &'a [String], command: &str) -> Option<&'a str> {
    let patterns: Vec<(&str, String)> =
        patterns.iter().map(|p| (p.as_str(), words(p).join(" "))).filter(|(_, n)| !n.is_empty()).collect();
    for part in command.split([';', '|', '&', '\n']) {
        let w = words(part);
        for start in 0..w.len() {
            for end in start + 1..=w.len() {
                let run = w[start..end].join(" ");
                if let Some((raw, _)) = patterns.iter().find(|(_, p)| glob(p, &run)) {
                    return Some(raw);
                }
            }
        }
    }
    None
}

/// `*` matches any run of characters, everything else is literal.
fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] != '*' && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Characters that chain, substitute or redirect. Commands containing any of
/// these never match the allowlist, so `git status; rm -rf ~` still asks.
const SHELL_META: &[char] = &[';', '&', '|', '`', '$', '<', '>', '\n', '(', ')'];

pub fn allow_match<'a>(rules: &'a [AllowRule], command: &str, cwd: &Path) -> Option<&'a AllowRule> {
    if command.contains(SHELL_META) {
        return None;
    }
    let cmd: Vec<&str> = command.split_whitespace().collect();
    let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    rules.iter().find(|r| {
        let prefix: Vec<&str> = r.prefix.split_whitespace().collect();
        let folder_ok = r.folder.as_ref().is_none_or(|f| cwd.starts_with(std::fs::canonicalize(f).unwrap_or_else(|_| f.clone())));
        !prefix.is_empty() && cmd.starts_with(&prefix) && folder_ok
    })
}

/// Tools whose second word is a subcommand worth keeping (`cargo test`, not `cargo`).
const SUBCOMMAND_TOOLS: &[&str] =
    &["git", "cargo", "npm", "pnpm", "yarn", "bun", "go", "make", "docker", "kubectl", "uv", "pip", "brew", "python", "python3"];

/// What "Always allow" offers: the program, plus its subcommand for common tools.
pub fn suggest_prefix(command: &str) -> String {
    if command.contains(SHELL_META) {
        return String::new();
    }
    let mut w = command.split_whitespace();
    match (w.next(), w.next()) {
        (Some(p), Some(sub)) if SUBCOMMAND_TOOLS.contains(&p) && !sub.starts_with('-') => format!("{p} {sub}"),
        (Some(p), _) => p.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_list_matches_whole_words() {
        let deny: Vec<String> = DEFAULT_DENIED.iter().map(|s| s.to_string()).collect();
        for bad in [
            "rm -rf /",
            "sudo rm -rf /",
            "cd /tmp && rm -rf / ",
            "RM -RF \"/\"",
            "rm -rf / --no-preserve-root",
            "mkfs.ext4 /dev/sdb1",
            "dd if=image.iso of=/dev/disk2 bs=4m",
            "echo hi > /dev/sda",
            "ls; shutdown -h now",
        ] {
            assert!(deny_match(&deny, bad).is_some(), "should block {bad:?}");
        }
        for ok in ["rm -rf /tmp/build", "rm -rf ./target", "dd if=a of=b.img", "echo /dev/sda", "cargo test", "git rebase"] {
            assert_eq!(deny_match(&deny, ok), None, "should allow {ok:?}");
        }
        assert!(glob("a*c", "abbbc") && glob("*", "") && !glob("a*c", "abd"));
    }

    #[tokio::test]
    async fn full_access_runs_commands_but_never_deny_listed_ones() {
        let cwd = std::env::temp_dir();
        let guard = |mode| Guard { mode, denied: vec!["rm -rf /".into()], ..Guard::default() };
        assert!(guard(PermissionMode::Ask).check_command("terminal", "ls", &cwd).await.is_err(), "ask: no host, no run");
        assert!(guard(PermissionMode::AutoEdits).check_command("terminal", "ls", &cwd).await.is_err(), "auto edits: commands still ask");
        assert!(guard(PermissionMode::Full).check_command("terminal", "ls", &cwd).await.is_ok());
        assert!(guard(PermissionMode::Full).check_command("terminal", "sudo rm -rf /", &cwd).await.is_err());
        assert!(guard(PermissionMode::AutoEdits).check_code("execute_code", "python", "print(1)").await.is_err());
        assert!(guard(PermissionMode::Full).check_code("execute_code", "python", "print(1)").await.is_ok());
        assert_eq!(serde_json::to_string(&PermissionMode::AutoEdits).unwrap(), "\"auto_edits\"");
    }

    #[test]
    fn allowlist_needs_plain_command_and_folder() {
        let dir = std::env::temp_dir();
        let rules = vec![
            AllowRule { prefix: "cargo test".into(), folder: Some(dir.clone()) },
            AllowRule { prefix: "ls".into(), folder: None },
        ];
        assert!(allow_match(&rules, "cargo test --workspace", &dir).is_some());
        assert!(allow_match(&rules, "cargo testx", &dir).is_none(), "whole words only");
        assert!(allow_match(&rules, "cargo test; rm -rf ~", &dir).is_none(), "chained");
        assert!(allow_match(&rules, "cargo test > out.txt", &dir).is_none(), "redirect");
        assert!(allow_match(&rules, "cargo test", Path::new("/")).is_none(), "other folder");
        assert!(allow_match(&rules, "ls -la", Path::new("/")).is_some(), "any folder");
        assert_eq!(suggest_prefix("cargo test --workspace"), "cargo test");
        assert_eq!(suggest_prefix("ls -la src"), "ls");
        assert_eq!(suggest_prefix("git status | head"), "");
    }
}
