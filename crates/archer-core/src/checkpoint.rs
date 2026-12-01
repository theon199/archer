//! Per-turn file checkpoints. Before a turn first changes a file, its original
//! bytes (or the fact that it did not exist) are saved under
//! `<root>/<conversation>/<turn>/`, outside the owner's repo. Rolling a turn
//! back writes those bytes back and deletes files the turn created.
//!
//! ponytail: only changes made through `write_file` and `patch` are captured.
//! Files a shell command or script edits are not, since there is no cheap way
//! to know which files a command will touch.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{fs, io};

use serde::{Deserialize, Serialize};

const MANIFEST: &str = "manifest.json";
/// Checkpoints older than this are removed by [`prune`].
pub const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Files bigger than this are diffed as "changed" without a line diff.
const MAX_DIFF_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Entry {
    path: PathBuf,
    /// False when the turn created the file. Blob `<index>.bin` holds the
    /// original bytes when true.
    existed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Manifest {
    conversation_id: i64,
    /// The user message this turn answered; the UI shows the summary under that turn.
    user_message_id: i64,
    /// Unix milliseconds.
    created_at: i64,
    rolled_back: bool,
    entries: Vec<Entry>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The checkpoint of one running turn. Nothing touches disk until the first save.
pub struct Checkpoint {
    dir: PathBuf,
    manifest: Mutex<Manifest>,
}

impl Checkpoint {
    pub fn new(root: &Path, conversation_id: i64, user_message_id: i64) -> Self {
        let created_at = now_ms();
        Self {
            dir: root.join(conversation_id.to_string()).join(format!("{user_message_id}-{created_at}")),
            manifest: Mutex::new(Manifest { conversation_id, user_message_id, created_at, rolled_back: false, entries: vec![] }),
        }
    }

    /// Records `path` as it is now, unless this turn already saved it.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut m = self.manifest.lock().unwrap();
        if m.entries.iter().any(|e| e.path == path) {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let existed = match fs::read(path) {
            Ok(bytes) => {
                fs::write(self.dir.join(format!("{}.bin", m.entries.len())), bytes)?;
                true
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        m.entries.push(Entry { path: path.to_path_buf(), existed });
        write_manifest(&self.dir, &m)
    }
}

fn write_manifest(dir: &Path, m: &Manifest) -> io::Result<()> {
    let tmp = dir.join(format!("{MANIFEST}.tmp"));
    fs::write(&tmp, serde_json::to_vec_pretty(m).map_err(io::Error::other)?)?;
    fs::rename(tmp, dir.join(MANIFEST))
}

fn read_manifest(dir: &Path) -> io::Result<Manifest> {
    serde_json::from_slice(&fs::read(dir.join(MANIFEST))?).map_err(io::Error::other)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileChange {
    pub path: String,
    /// `created`, `modified`, `deleted` or `unchanged`, comparing the saved copy with the file now.
    pub status: &'static str,
    /// Unified diff from the saved copy to the file now.
    pub diff: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TurnSummary {
    /// Folder name; pass to [`rollback`].
    pub id: String,
    pub user_message_id: i64,
    pub created_at: i64,
    pub rolled_back: bool,
    /// Empty once rolled back.
    pub files: Vec<FileChange>,
}

/// Every checkpoint of a conversation, oldest first.
pub fn list(root: &Path, conversation_id: i64) -> Vec<TurnSummary> {
    let Ok(entries) = fs::read_dir(root.join(conversation_id.to_string())) else { return vec![] };
    let mut out: Vec<TurnSummary> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let dir = e.path();
            let m = read_manifest(&dir).ok()?;
            let files = if m.rolled_back { vec![] } else { m.entries.iter().enumerate().map(|(i, en)| change(&dir, i, en)).collect() };
            Some(TurnSummary {
                id: e.file_name().to_string_lossy().into_owned(),
                user_message_id: m.user_message_id,
                created_at: m.created_at,
                rolled_back: m.rolled_back,
                files,
            })
        })
        .collect();
    out.sort_by_key(|t| t.created_at);
    out
}

fn change(dir: &Path, index: usize, e: &Entry) -> FileChange {
    let before = if e.existed { fs::read(dir.join(format!("{index}.bin"))).ok() } else { None };
    let now = fs::read(&e.path).ok();
    let status = match (&before, &now) {
        (None, Some(_)) => "created",
        (Some(_), None) => "deleted",
        (Some(a), Some(b)) if a != b => "modified",
        _ => "unchanged",
    };
    let text = |b: &Option<Vec<u8>>| b.as_deref().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
    let binary = |b: &Option<Vec<u8>>| b.as_deref().is_some_and(|b| b[..b.len().min(8192)].contains(&0) || b.len() > MAX_DIFF_BYTES);
    let diff = if status == "unchanged" {
        String::new()
    } else if binary(&before) || binary(&now) {
        "(binary or large file; no line diff)".into()
    } else {
        unified_diff(&text(&before), &text(&now))
    };
    FileChange { path: e.path.display().to_string(), status, diff }
}

/// Restores every file the turn saved and marks it rolled back. Returns the paths it restored.
pub fn rollback(root: &Path, conversation_id: i64, turn_id: &str) -> Result<Vec<String>, String> {
    if turn_id.contains(['/', '\\']) || turn_id.starts_with('.') {
        return Err("bad checkpoint id".into());
    }
    let dir = root.join(conversation_id.to_string()).join(turn_id);
    let mut m = read_manifest(&dir).map_err(|e| format!("checkpoint not found: {e}"))?;
    if m.rolled_back {
        return Err("this turn was already rolled back".into());
    }
    let mut done = Vec::new();
    // Newest first, so a file saved twice (cannot happen today) ends at its oldest copy.
    for (i, e) in m.entries.iter().enumerate().rev() {
        let r = if e.existed {
            let bytes = fs::read(dir.join(format!("{i}.bin"))).map_err(|err| format!("{}: {err}", e.path.display()))?;
            e.path.parent().map(fs::create_dir_all).transpose().and_then(|_| fs::write(&e.path, bytes))
        } else {
            match fs::remove_file(&e.path) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        };
        r.map_err(|err| format!("{}: {err}", e.path.display()))?;
        done.push(e.path.display().to_string());
    }
    m.rolled_back = true;
    write_manifest(&dir, &m).map_err(|e| e.to_string())?;
    done.reverse();
    Ok(done)
}

/// The newest checkpoint of a conversation that changed files and is not rolled back yet.
pub fn latest(root: &Path, conversation_id: i64) -> Option<String> {
    list(root, conversation_id).into_iter().rev().find(|t| !t.rolled_back && !t.files.is_empty()).map(|t| t.id)
}

/// Deletes checkpoints older than `max_age`. Returns how many were removed.
pub fn prune(root: &Path, max_age: Duration) -> usize {
    let cutoff = now_ms() - max_age.as_millis() as i64;
    let mut removed = 0;
    for conv in fs::read_dir(root).into_iter().flatten().filter_map(|e| e.ok()) {
        for turn in fs::read_dir(conv.path()).into_iter().flatten().filter_map(|e| e.ok()) {
            // Unreadable manifests are leftovers from a crash; old enough by mtime counts too.
            let created = read_manifest(&turn.path()).map(|m| m.created_at).ok().or_else(|| {
                let t = turn.metadata().ok()?.modified().ok()?;
                Some(t.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64)
            });
            if created.is_some_and(|c| c < cutoff) && fs::remove_dir_all(turn.path()).is_ok() {
                removed += 1;
            }
        }
        let _ = fs::remove_dir(conv.path()); // only succeeds when empty
    }
    removed
}

/// Line diff with three lines of context, in unified format without file headers.
pub fn unified_diff(before: &str, after: &str) -> String {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let ops = diff_lines(&a, &b);
    const CONTEXT: usize = 3;
    let mut out = String::new();
    let mut i = 0;
    while i < ops.len() {
        if ops[i].0 == ' ' {
            i += 1;
            continue;
        }
        // A hunk: back up for context, then run until CONTEXT*2 unchanged lines in a row.
        let start = i.saturating_sub(CONTEXT);
        let mut end = i;
        let mut quiet = 0;
        while end < ops.len() && quiet <= CONTEXT * 2 {
            quiet = if ops[end].0 == ' ' { quiet + 1 } else { 0 };
            end += 1;
        }
        let end = (end - quiet.saturating_sub(CONTEXT)).min(ops.len());
        let (la, lb) = (ops[start].1, ops[start].2);
        let (na, nb) = ops[start..end].iter().fold((0, 0), |(x, y), o| (x + (o.0 != '+') as usize, y + (o.0 != '-') as usize));
        out.push_str(&format!("@@ -{},{na} +{},{nb} @@\n", la + 1, lb + 1));
        for (kind, ia, ib) in &ops[start..end] {
            let line = if *kind == '+' { b[*ib] } else { a[*ia] };
            out.push(*kind);
            out.push_str(line);
            out.push('\n');
        }
        i = end;
    }
    out
}

/// (kind, index in a, index in b) per line; kind is ' ', '-' or '+'.
/// Common prefix and suffix are trimmed before an LCS table on the middle.
///
/// ponytail: O(n*m) LCS; past ~4M cells it falls back to "all removed, all
/// added". Myers' algorithm if big rewrites of big files ever matter.
fn diff_lines(a: &[&str], b: &[&str]) -> Vec<(char, usize, usize)> {
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..].iter().rev().zip(b[pre..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (ma, mb) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let mut ops: Vec<(char, usize, usize)> = (0..pre).map(|k| (' ', k, k)).collect();
    if ma.len() * mb.len() > 4_000_000 {
        ops.extend((0..ma.len()).map(|k| ('-', pre + k, pre)));
        ops.extend((0..mb.len()).map(|k| ('+', pre + ma.len(), pre + k)));
    } else {
        let (n, m) = (ma.len(), mb.len());
        let mut t = vec![0u32; (n + 1) * (m + 1)];
        for x in (0..n).rev() {
            for y in (0..m).rev() {
                t[x * (m + 1) + y] =
                    if ma[x] == mb[y] { t[(x + 1) * (m + 1) + y + 1] + 1 } else { t[(x + 1) * (m + 1) + y].max(t[x * (m + 1) + y + 1]) };
            }
        }
        let (mut x, mut y) = (0, 0);
        while x < n || y < m {
            if x < n && y < m && ma[x] == mb[y] {
                ops.push((' ', pre + x, pre + y));
                x += 1;
                y += 1;
            } else if y < m && (x == n || t[x * (m + 1) + y + 1] > t[(x + 1) * (m + 1) + y]) {
                ops.push(('+', pre + x, pre + y));
                y += 1;
            } else {
                ops.push(('-', pre + x, pre + y));
                x += 1;
            }
        }
    }
    let (ea, eb) = (a.len() - suf, b.len() - suf);
    ops.extend((0..suf).map(|k| (' ', ea + k, eb + k)));
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("archer-cp-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn save_and_restore_modified_created_and_deleted_files() {
        let base = temp("restore");
        let (root, work) = (base.join("checkpoints"), base.join("work"));
        fs::create_dir_all(&work).unwrap();
        let (edited, created, deleted) = (work.join("a.txt"), work.join("new/b.txt"), work.join("c.txt"));
        fs::write(&edited, "one\ntwo\n").unwrap();
        fs::write(&deleted, "keep me").unwrap();

        let cp = Checkpoint::new(&root, 7, 42);
        for p in [&edited, &created, &deleted] {
            cp.save(p).unwrap();
        }
        fs::write(&edited, "one\nTWO\n").unwrap();
        cp.save(&edited).unwrap(); // second save in the same turn keeps the original
        fs::create_dir_all(created.parent().unwrap()).unwrap();
        fs::write(&created, "fresh").unwrap();
        fs::write(&edited, "one\nTWO\nthree\n").unwrap();
        fs::remove_file(&deleted).unwrap();

        let turns = list(&root, 7);
        assert_eq!(turns.len(), 1);
        let statuses: Vec<_> = turns[0].files.iter().map(|f| f.status).collect();
        assert_eq!(statuses, ["modified", "created", "deleted"]);
        assert!(turns[0].files[0].diff.contains("-two\n+TWO\n+three\n"), "{}", turns[0].files[0].diff);
        assert_eq!(turns[0].user_message_id, 42);
        assert_eq!(latest(&root, 7).as_deref(), Some(turns[0].id.as_str()));

        let restored = rollback(&root, 7, &turns[0].id).unwrap();
        assert_eq!(restored.len(), 3);
        assert_eq!(fs::read_to_string(&edited).unwrap(), "one\ntwo\n");
        assert!(!created.exists(), "created file is deleted");
        assert_eq!(fs::read_to_string(&deleted).unwrap(), "keep me");
        assert!(list(&root, 7)[0].rolled_back);
        assert!(rollback(&root, 7, &turns[0].id).is_err(), "twice");
        assert_eq!(latest(&root, 7), None);
        assert!(rollback(&root, 7, "../x").is_err());

        // Untouched checkpoints survive pruning; anything older than the cutoff goes.
        assert_eq!(prune(&root, MAX_AGE), 0);
        assert_eq!(prune(&root, Duration::ZERO), 1);
        assert!(list(&root, 7).is_empty());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn diff_has_hunks_with_context() {
        let a = (1..=20).map(|i| format!("l{i}\n")).collect::<String>();
        let b = a.replace("l3\n", "x3\n").replace("l18\n", "");
        let d = unified_diff(&a, &b);
        assert_eq!(d.matches("@@").count(), 4, "two hunks: {d}");
        assert!(d.starts_with("@@ -1,6 +1,6 @@\n l1\n l2\n-l3\n+x3\n l4\n"), "{d}");
        assert!(d.contains("-l18\n"));
        assert_eq!(unified_diff("same\n", "same\n"), "");
        assert_eq!(unified_diff("", "new\n"), "@@ -1,0 +1,1 @@\n+new\n");
    }
}
