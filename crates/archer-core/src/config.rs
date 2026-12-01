//! Persisted app settings. Plain values live in `settings.json` in a directory
//! the caller chooses; the API key lives in the OS credential store
//! (macOS Keychain, Windows Credential Manager, Linux Secret Service).

use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::hooks::Hook;
use crate::llm::{ChatClient, Endpoint};
use crate::mcp::McpConfig;
use crate::tools::safety::{AllowRule, DEFAULT_DENIED};
use crate::tools::{GROUPS, ToolConfig};

const FILE: &str = "settings.json";
const KEYRING_SERVICE: &str = "dev.archer.desktop";
const KEYRING_USER: &str = "api-key";
const TAVILY_USER: &str = "tavily-api-key";
const VISION_USER: &str = "vision-api-key";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub base_url: String,
    pub model: String,
    /// Tool group ids the model may use (see `tools::GROUPS`).
    pub enabled_tools: Vec<String>,
    /// Folders the file tools may read.
    pub approved_folders: Vec<PathBuf>,
    /// Folders the model may write to (after approval). Separate from `approved_folders`.
    pub writable_folders: Vec<PathBuf>,
    /// Command prefixes that run without asking.
    pub allowed_commands: Vec<AllowRule>,
    /// Command patterns that are always refused.
    pub denied_patterns: Vec<String>,
    /// The owner's "About me" text, always in the system prompt.
    pub about_me: String,
    /// MCP servers in the standard `mcpServers` shape.
    pub mcp_servers: McpConfig,
    /// Tried in order when the main endpoint fails. Keys live in the keychain by `id`.
    pub fallback_endpoints: Vec<FallbackEndpoint>,
    /// Named system prompt blocks the owner can switch between.
    pub personas: Vec<Persona>,
    /// Persona name used by chats that have not picked one; empty for none.
    pub default_persona: String,
    /// Shell commands run at points in a turn.
    pub hooks: Vec<Hook>,
    /// Skill folder names the model is not told about.
    pub disabled_skills: Vec<String>,
    /// The main model accepts images (pasted images go to it as content parts).
    pub vision: bool,
    /// A separate endpoint for `vision_analyze`; empty uses the main model when `vision` is on.
    pub vision_base_url: String,
    /// Model for the vision endpoint; empty uses the main model's name.
    pub vision_model: String,
    /// Attach the browser tools to this DevTools URL (`http://127.0.0.1:9222`) instead of launching one.
    pub browser_cdp_url: String,
    /// Browser executable to launch; empty finds Chrome, Chromium, Brave or Edge.
    pub browser_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FallbackEndpoint {
    /// Stable id for the keychain entry, so reordering keeps keys attached.
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Persona {
    pub name: String,
    pub prompt: String,
}

fn default_personas() -> Vec<Persona> {
    let p = |name: &str, prompt: &str| Persona { name: name.into(), prompt: prompt.into() };
    vec![
        p(
            "Concise engineer",
            "Answer like a senior engineer in a hurry: lead with the answer, keep prose short, show code over explanation, and say plainly when something is a bad idea.",
        ),
        p(
            "Teacher",
            "Explain like a patient teacher: start from what the owner already knows, build up in small steps, use a concrete example for each idea, and end with a short check of understanding.",
        ),
    ]
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:8080/v1".into(),
            model: String::new(),
            // File tools are inert until a folder is approved, so all groups start on.
            enabled_tools: GROUPS.iter().map(|(id, _)| id.to_string()).collect(),
            approved_folders: Vec::new(),
            writable_folders: Vec::new(),
            allowed_commands: Vec::new(),
            denied_patterns: DEFAULT_DENIED.iter().map(|p| p.to_string()).collect(),
            about_me: String::new(),
            mcp_servers: McpConfig::new(),
            fallback_endpoints: Vec::new(),
            personas: default_personas(),
            default_persona: String::new(),
            hooks: Vec::new(),
            disabled_skills: Vec::new(),
            vision: false,
            vision_base_url: String::new(),
            vision_model: String::new(),
            browser_cdp_url: String::new(),
            browser_path: String::new(),
        }
    }
}

impl Settings {
    /// Missing file means first run: defaults.
    pub fn load(dir: &Path) -> io::Result<Self> {
        match fs::read(dir.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Write to a temp file then rename, so a crash never leaves half a file.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("{FILE}.tmp"));
        fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(io::Error::other)?)?;
        fs::rename(tmp, dir.join(FILE))
    }

    /// Trims fields and checks the URL is http(s). Model may be empty until the
    /// user picks one.
    pub fn normalized(mut self) -> Result<Self, String> {
        self.base_url = self.base_url.trim().trim_end_matches('/').to_string();
        self.model = self.model.trim().to_string();
        self.enabled_tools.retain(|t| GROUPS.iter().any(|(id, _)| id == t));
        self.enabled_tools.dedup();
        let mut seen = std::collections::HashSet::new();
        self.approved_folders.retain(|f| seen.insert(f.clone()));
        let mut seen = std::collections::HashSet::new();
        self.writable_folders.retain(|f| seen.insert(f.clone()));
        self.allowed_commands.retain(|r| !r.prefix.trim().is_empty());
        for r in &mut self.allowed_commands {
            r.prefix = r.prefix.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        self.denied_patterns = self.denied_patterns.iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        check_url(&self.base_url, "Base URL")?;
        for f in &mut self.fallback_endpoints {
            f.name = f.name.trim().to_string();
            f.base_url = f.base_url.trim().trim_end_matches('/').to_string();
            f.model = f.model.trim().to_string();
            if f.name.is_empty() {
                f.name = f.base_url.clone();
            }
            check_url(&f.base_url, &format!("Fallback \"{}\"", f.name))?;
            if f.id.trim().is_empty() {
                return Err(format!("Fallback \"{}\" has no id", f.name));
            }
        }
        for p in &mut self.personas {
            p.name = p.name.trim().to_string();
            p.prompt = p.prompt.trim().to_string();
        }
        let mut seen = std::collections::HashSet::new();
        self.personas.retain(|p| !p.name.is_empty() && seen.insert(p.name.to_lowercase()));
        self.default_persona = self.default_persona.trim().to_string();
        if self.persona(&self.default_persona).is_none() {
            self.default_persona.clear();
        }
        crate::hooks::normalize(&mut self.hooks);
        self.vision_base_url = self.vision_base_url.trim().trim_end_matches('/').to_string();
        self.vision_model = self.vision_model.trim().to_string();
        if !self.vision_base_url.is_empty() {
            check_url(&self.vision_base_url, "Vision endpoint")?;
        }
        self.browser_cdp_url = self.browser_cdp_url.trim().to_string();
        self.browser_path = self.browser_path.trim().to_string();
        Ok(self)
    }

    /// Case-insensitive lookup; empty name finds nothing.
    pub fn persona(&self, name: &str) -> Option<&Persona> {
        let name = name.trim();
        (!name.is_empty()).then(|| self.personas.iter().find(|p| p.name.eq_ignore_ascii_case(name))).flatten()
    }

    /// The main endpoint followed by the fallbacks, with their keychain keys.
    pub fn client(&self, api_key: Option<String>) -> Result<ChatClient, String> {
        let mut endpoints = vec![(self.base_url.clone(), self.endpoint(api_key))];
        for f in &self.fallback_endpoints {
            let model = if f.model.is_empty() { self.model.clone() } else { f.model.clone() };
            let api_key = load_secret(&endpoint_key_user(&f.id))?;
            endpoints.push((f.name.clone(), Endpoint { base_url: f.base_url.clone(), api_key, model }));
        }
        Ok(ChatClient::with_fallbacks(endpoints))
    }

    /// The client for `vision_analyze`: the separate vision endpoint when set,
    /// else the main one when its model accepts images, else none.
    pub fn vision_client(&self, main_key: Option<String>) -> Result<Option<ChatClient>, String> {
        if !self.vision_base_url.is_empty() {
            let model = if self.vision_model.is_empty() { self.model.clone() } else { self.vision_model.clone() };
            let api_key = load_secret(VISION_USER)?;
            return Ok(Some(ChatClient::new(Endpoint { base_url: self.vision_base_url.clone(), api_key, model })));
        }
        Ok(self.vision.then(|| ChatClient::new(self.endpoint(main_key))))
    }

    /// Images can be sent at all: the main model sees them, or `vision_analyze` can.
    pub fn accepts_images(&self) -> bool {
        self.vision || !self.vision_base_url.is_empty()
    }

    pub fn tool_config(&self, notes_dir: PathBuf) -> ToolConfig {
        ToolConfig {
            enabled: self.enabled_tools.clone(),
            approved_folders: self.approved_folders.clone(),
            writable_folders: self.writable_folders.clone(),
            allowed_commands: self.allowed_commands.clone(),
            denied_patterns: self.denied_patterns.clone(),
            notes_dir,
            browser_settings: crate::tools::browser::BrowserSettings { cdp_url: self.browser_cdp_url.clone(), path: self.browser_path.clone() },
            ..ToolConfig::default()
        }
    }

    pub fn endpoint(&self, api_key: Option<String>) -> Endpoint {
        Endpoint { base_url: self.base_url.clone(), api_key, model: self.model.clone() }
    }
}

fn check_url(url: &str, label: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("{label} is not valid: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(format!("{label} must start with http:// or https:// and include a host"));
    }
    Ok(())
}

fn endpoint_key_user(id: &str) -> String {
    format!("api-key-{id}")
}

pub fn load_endpoint_key(id: &str) -> Result<Option<String>, String> {
    load_secret(&endpoint_key_user(id))
}

/// Empty or whitespace removes the stored key. Several keys may be separated by commas.
pub fn store_endpoint_key(id: &str, key: &str) -> Result<(), String> {
    store_secret(&endpoint_key_user(id), key)
}

fn key_entry(user: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, user).map_err(|e| format!("credential store unavailable: {e}"))
}

fn load_secret(user: &str) -> Result<Option<String>, String> {
    match key_entry(user)?.get_password() {
        Ok(k) => Ok(Some(k)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(format!("could not read {user}: {e}")),
    }
}

pub fn load_api_key() -> Result<Option<String>, String> {
    load_secret(KEYRING_USER)
}

pub fn load_tavily_key() -> Result<Option<String>, String> {
    load_secret(TAVILY_USER)
}

/// Empty or whitespace removes the stored key.
pub fn store_api_key(key: &str) -> Result<(), String> {
    store_secret(KEYRING_USER, key)
}

pub fn load_vision_key() -> Result<Option<String>, String> {
    load_secret(VISION_USER)
}

pub fn store_vision_key(key: &str) -> Result<(), String> {
    store_secret(VISION_USER, key)
}

pub fn store_tavily_key(key: &str) -> Result<(), String> {
    store_secret(TAVILY_USER, key)
}

fn store_secret(user: &str, key: &str) -> Result<(), String> {
    let entry = key_entry(user)?;
    let key = key.trim();
    let result = if key.is_empty() {
        match entry.delete_credential() {
            Err(keyring::Error::NoEntry) => Ok(()),
            other => other,
        }
    } else {
        entry.set_password(key)
    };
    result.map_err(|e| format!("could not save {user}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_loads_defaults_and_save_round_trips() {
        let dir = std::env::temp_dir().join(format!("archer-config-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(Settings::load(&dir).unwrap(), Settings::default());

        let s = Settings { base_url: "http://dgx:8080/v1".into(), model: "qwen".into(), ..Settings::default() };
        s.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir).unwrap(), s);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn normalized_trims_and_rejects_bad_urls() {
        let s = Settings {
            base_url: "  http://dgx:8080/v1/ ".into(),
            model: " m ".into(),
            enabled_tools: vec!["web".into(), "bogus".into()],
            ..Settings::default()
        }
        .normalized()
        .unwrap();
        assert_eq!(s.enabled_tools, ["web"]);
        assert_eq!((s.base_url.as_str(), s.model.as_str()), ("http://dgx:8080/v1", "m"));

        for bad in ["", "dgx:8080", "ftp://dgx/v1", "http://"] {
            let s = Settings { base_url: bad.into(), ..Settings::default() };
            assert!(s.normalized().is_err(), "accepted {bad:?}");
        }
    }
}
