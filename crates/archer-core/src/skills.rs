//! Skills: reusable procedures the owner keeps as folders in the app data
//! `skills/` directory. Each folder holds a `SKILL.md`:
//!
//! ```text
//! ---
//! name: weekly-report
//! description: Summarise the week's git activity into a short report
//! ---
//! Instructions for the model...
//! ```
//!
//! plus any scripts or templates the instructions mention. Only names and
//! descriptions go in the system prompt; `skill_view` loads the rest.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Value, json};

use crate::llm::ToolSpec;
use crate::tools::safety::Guard;
use crate::tools::{Tool, ToolResult, arg};

pub const FILE: &str = "SKILL.md";
const MAX_SKILL_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Skill {
    /// Folder name, also the `name` in the frontmatter.
    pub name: String,
    pub description: String,
    /// Instructions: the frontmatter `instructions` (if any) followed by the body.
    pub body: String,
    pub enabled: bool,
    /// Other files in the folder, relative paths.
    pub files: Vec<String>,
    /// The whole `SKILL.md`, for editing.
    pub text: String,
}

/// Splits `SKILL.md` into (name, description, instructions). Frontmatter is
/// `key: value` lines between `---` fences; values may be quoted, and indented
/// lines continue the previous value.
pub fn parse(text: &str) -> Result<(String, String, String), String> {
    let text = text.trim_start_matches('\u{feff}');
    let rest = text.strip_prefix("---").ok_or("SKILL.md must start with a --- frontmatter block")?;
    let end = rest.find("\n---").ok_or("the frontmatter block has no closing ---")?;
    let (front, body) = (&rest[..end], &rest[end + 4..]);
    let body = body.split_once('\n').map_or("", |(_, b)| b);
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in front.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            if let Some((_, v)) = fields.last_mut() {
                v.push(' ');
                v.push_str(line.trim());
            }
            continue;
        }
        let (k, v) = line.split_once(':').ok_or_else(|| format!("frontmatter line is not `key: value`: {line}"))?;
        fields.push((k.trim().to_lowercase(), v.trim().to_string()));
    }
    let get = |key: &str| {
        fields.iter().find(|(k, _)| k == key).map(|(_, v)| {
            let v = v.trim_start_matches(['|', '>']).trim();
            let quoted = v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')));
            if quoted { v[1..v.len() - 1].to_string() } else { v.to_string() }
        })
    };
    let name = get("name").filter(|n| !n.is_empty()).ok_or("frontmatter needs a `name`")?;
    check_name(&name)?;
    let description = get("description").filter(|d| !d.is_empty()).ok_or("frontmatter needs a `description`")?;
    let instructions = match get("instructions").filter(|i| !i.is_empty()) {
        Some(i) => format!("{i}\n\n{}", body.trim()),
        None => body.trim().to_string(),
    };
    Ok((name, description, instructions.trim().to_string()))
}

/// Lowercase letters, digits, `-` and `_`, up to 64 characters.
pub fn check_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if ok { Ok(()) } else { Err(format!("skill name `{name}` must be 1 to 64 lowercase letters, digits, - or _")) }
}

pub fn render(name: &str, description: &str, instructions: &str) -> String {
    format!("---\nname: {name}\ndescription: {}\n---\n{}\n", description.replace('\n', " ").trim(), instructions.trim())
}

/// Every folder with a readable, valid `SKILL.md`, sorted by name.
pub fn list(dir: &Path, disabled: &[String]) -> Vec<Skill> {
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    let mut out: Vec<Skill> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| load(dir, &e.file_name().to_string_lossy(), disabled).ok())
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn load(dir: &Path, name: &str, disabled: &[String]) -> Result<Skill, String> {
    check_name(name)?;
    let folder = dir.join(name);
    let text = std::fs::read_to_string(folder.join(FILE)).map_err(|_| format!("no skill named `{name}`"))?;
    let (_, description, body) = parse(&text)?;
    let mut files = Vec::new();
    collect_files(&folder, &folder, &mut files);
    files.retain(|f| f != FILE);
    files.sort();
    Ok(Skill { name: name.into(), description, body, enabled: !disabled.iter().any(|d| d == name), files, text })
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.filter_map(|e| e.ok()) {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() && out.len() < 200 {
            collect_files(root, &e.path(), out);
        } else if kind.is_file() {
            out.push(e.path().strip_prefix(root).unwrap_or(&e.path()).to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Validates `text` and writes it as `<dir>/<name>/SKILL.md`. Returns the name.
pub fn save(dir: &Path, text: &str) -> Result<String, String> {
    if text.len() > MAX_SKILL_BYTES {
        return Err(format!("SKILL.md is over {} KB", MAX_SKILL_BYTES / 1024));
    }
    let (name, _, _) = parse(text)?;
    let folder = dir.join(&name);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    std::fs::write(folder.join(FILE), text).map_err(|e| e.to_string())?;
    Ok(name)
}

pub fn delete(dir: &Path, name: &str) -> Result<(), String> {
    check_name(name)?;
    std::fs::remove_dir_all(dir.join(name)).map_err(|e| e.to_string())
}

/// Enabled skills as (name, description) for the system prompt.
pub fn index(dir: &Path, disabled: &[String]) -> Vec<(String, String)> {
    list(dir, disabled).into_iter().filter(|s| s.enabled).map(|s| (s.name, s.description)).collect()
}

pub struct SkillView {
    pub dir: PathBuf,
    pub disabled: Vec<String>,
}

impl Tool for SkillView {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "skill_view",
            "Load a skill listed in the system prompt: its full instructions and the files it comes with. \
             Pass `file` to read one of those files.",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "file": { "type": "string", "description": "Optional: a file in the skill's folder" }
                },
                "required": ["name"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let skill = load(&self.dir, arg(&args, "name")?, &self.disabled)?;
            if !skill.enabled {
                return Err(format!("the skill `{}` is turned off", skill.name));
            }
            if let Some(file) = args.get("file").and_then(Value::as_str) {
                if !skill.files.iter().any(|f| f == file) {
                    return Err(format!("`{file}` is not one of this skill's files: {}", skill.files.join(", ")));
                }
                return std::fs::read_to_string(self.dir.join(&skill.name).join(file)).map_err(|e| e.to_string());
            }
            let files = if skill.files.is_empty() { String::new() } else { format!("\n\nFiles: {}", skill.files.join(", ")) };
            Ok(format!("# {}\n{}\n\n{}{files}", skill.name, skill.description, skill.body))
        }
        .boxed()
    }
}

pub struct SkillManage {
    pub dir: PathBuf,
    pub guard: Arc<Guard>,
}

impl Tool for SkillManage {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "skill_manage",
            "Save a reusable procedure as a skill after finishing a task worth repeating, or improve an existing one. \
             The owner sees the full text and must approve it.",
            json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "update"] },
                    "name": { "type": "string", "description": "lowercase-with-dashes" },
                    "description": { "type": "string", "description": "One line: when to use it" },
                    "instructions": { "type": "string", "description": "Markdown steps to follow" }
                },
                "required": ["action", "name", "description", "instructions"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let name = arg(&args, "name")?.trim();
            check_name(name)?;
            let exists = self.dir.join(name).join(FILE).is_file();
            match arg(&args, "action")? {
                "create" if exists => return Err(format!("a skill named `{name}` exists; use update")),
                "update" if !exists => return Err(format!("no skill named `{name}`; use create")),
                "create" | "update" => {}
                other => return Err(format!("unknown action `{other}`")),
            }
            let text = render(name, arg(&args, "description")?, arg(&args, "instructions")?);
            parse(&text)?;
            let folder = self.dir.join(name);
            self.guard.confirm("skill_manage", "skill", &folder.display().to_string(), name, &text).await?;
            save(&self.dir, &text)?;
            Ok(format!("Saved the skill `{name}`."))
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter() {
        let text = "---\nname: weekly-report\ndescription: \"Summarise the week\"\n  in git\n# comment\ninstructions: Be brief.\n---\nStep 1\n";
        let (name, desc, body) = parse(text).unwrap();
        assert_eq!((name.as_str(), desc.as_str(), body.as_str()), ("weekly-report", "\"Summarise the week\" in git", "Be brief.\n\nStep 1"));
        assert_eq!(parse("---\nname: x\ndescription: 'quoted'\n---\nbody").unwrap().1, "quoted");
        assert_eq!(parse(&render("a-b", "d\nmore", "do it")).unwrap(), ("a-b".into(), "d more".into(), "do it".into()));

        for bad in ["no frontmatter", "---\nname: x\n", "---\ndescription: d\n---\n", "---\nname: Bad Name\ndescription: d\n---\n", "---\nname: x\n---\n"] {
            assert!(parse(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn saves_lists_and_deletes() {
        let dir = std::env::temp_dir().join(format!("archer-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save(&dir, &render("deploy", "Ship it", "Run make")).unwrap();
        std::fs::create_dir_all(dir.join("deploy/scripts")).unwrap();
        std::fs::write(dir.join("deploy/scripts/go.sh"), "make").unwrap();
        std::fs::create_dir_all(dir.join("broken")).unwrap(); // no SKILL.md: skipped
        let all = list(&dir, &["deploy".into()]);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].enabled, all[0].files.as_slice()), (false, &["scripts/go.sh".to_string()][..]));
        assert!(index(&dir, &["deploy".into()]).is_empty());
        assert_eq!(index(&dir, &[]), [("deploy".to_string(), "Ship it".to_string())]);
        delete(&dir, "deploy").unwrap();
        assert!(list(&dir, &[]).is_empty());
        assert!(delete(&dir, "../x").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
