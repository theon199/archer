//! Notes as Markdown files in one folder, so they stay readable outside Archer.

use std::path::{Path, PathBuf};

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

const MAX_RESULTS: usize = 10;
const PREVIEW_CHARS: usize = 1500;

pub struct CreateNote {
    pub dir: PathBuf,
}

impl Tool for CreateNote {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "create_note",
            "Save a new Markdown note for the user.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "content": { "type": "string", "description": "Markdown body" }
                },
                "required": ["title", "content"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let title = arg(&args, "title")?.trim();
            let content = arg(&args, "content")?;
            if title.is_empty() {
                return Err("title is empty".into());
            }
            tokio::fs::create_dir_all(&self.dir).await.map_err(|e| e.to_string())?;
            let path = free_path(&self.dir, &slug(title));
            tokio::fs::write(&path, format!("# {title}\n\n{}\n", content.trim()))
                .await
                .map_err(|e| e.to_string())?;
            Ok(format!("Saved note \"{title}\" to {}", path.display()))
        }
        .boxed()
    }
}

pub struct SearchNotes {
    pub dir: PathBuf,
}

impl Tool for SearchNotes {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "search_notes",
            "Find the user's notes containing every word of `query` (case-insensitive). An empty query lists the most recent notes.",
            json!({
                "type": "object",
                "properties": { "query": { "type": "string" } }
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let query = args.get("query").and_then(Value::as_str).unwrap_or("").to_lowercase();
            let words: Vec<&str> = query.split_whitespace().collect();
            // ponytail: full scan per search; add an index if notes reach the thousands.
            let mut notes = Vec::new();
            let Ok(mut entries) = tokio::fs::read_dir(&self.dir).await else {
                return Ok("No notes yet.".into());
            };
            while let Some(e) = entries.next_entry().await.map_err(|e| e.to_string())? {
                let path = e.path();
                if path.extension().is_some_and(|x| x == "md") {
                    let modified = e.metadata().await.and_then(|m| m.modified()).ok();
                    if let Ok(text) = tokio::fs::read_to_string(&path).await {
                        let lower = text.to_lowercase();
                        if words.iter().all(|w| lower.contains(w)) {
                            notes.push((modified, path, text));
                        }
                    }
                }
            }
            if notes.is_empty() {
                return Ok(if words.is_empty() { "No notes yet.".into() } else { format!("No notes match \"{query}\".") });
            }
            notes.sort_by(|a, b| b.0.cmp(&a.0));
            Ok(notes
                .iter()
                .take(MAX_RESULTS)
                .map(|(_, path, text)| {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let preview: String = text.chars().take(PREVIEW_CHARS).collect();
                    let more = if text.chars().count() > PREVIEW_CHARS { "\n…" } else { "" };
                    format!("--- {name}\n{preview}{more}")
                })
                .collect::<Vec<_>>()
                .join("\n\n"))
        }
        .boxed()
    }
}

/// File-name-safe version of a title.
fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(60).collect();
    if out.is_empty() { "note".into() } else { out }
}

/// `name.md`, or `name-2.md` and so on if taken.
fn free_path(dir: &Path, name: &str) -> PathBuf {
    let mut path = dir.join(format!("{name}.md"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{name}-{n}.md"));
        n += 1;
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn create_then_search() {
        let dir = std::env::temp_dir().join(format!("archer-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let create = CreateNote { dir: dir.clone() };
        let search = SearchNotes { dir: dir.clone() };

        assert_eq!(search.call(json!({})).await.unwrap(), "No notes yet.");
        create.call(json!({"title": "Trip: Tokyo / Kyoto", "content": "Book the rail pass"})).await.unwrap();
        create.call(json!({"title": "Trip: Tokyo / Kyoto", "content": "Second"})).await.unwrap();
        assert!(dir.join("trip-tokyo-kyoto.md").exists() && dir.join("trip-tokyo-kyoto-2.md").exists());

        let hit = search.call(json!({"query": "RAIL tokyo"})).await.unwrap();
        assert!(hit.contains("Book the rail pass") && !hit.contains("Second"));
        assert!(search.call(json!({"query": "paris"})).await.unwrap().starts_with("No notes match"));
        assert!(create.call(json!({"title": " ", "content": "x"})).await.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
