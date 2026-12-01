//! Persisted app settings. Plain values live in `settings.json` in a directory
//! the caller chooses; the API key lives in the OS credential store
//! (macOS Keychain, Windows Credential Manager, Linux Secret Service).

use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::llm::Endpoint;
use crate::mcp::McpConfig;
use crate::tools::safety::{AllowRule, DEFAULT_DENIED};
use crate::tools::{GROUPS, ToolConfig};

const FILE: &str = "settings.json";
const KEYRING_SERVICE: &str = "dev.archer.desktop";
const KEYRING_USER: &str = "api-key";
const TAVILY_USER: &str = "tavily-api-key";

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
        let url = reqwest::Url::parse(&self.base_url).map_err(|e| format!("Base URL is not valid: {e}"))?;
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return Err("Base URL must start with http:// or https:// and include a host".into());
        }
        Ok(self)
    }

    pub fn tool_config(&self, notes_dir: PathBuf) -> ToolConfig {
        ToolConfig {
            enabled: self.enabled_tools.clone(),
            approved_folders: self.approved_folders.clone(),
            writable_folders: self.writable_folders.clone(),
            allowed_commands: self.allowed_commands.clone(),
            denied_patterns: self.denied_patterns.clone(),
            notes_dir,
            ..ToolConfig::default()
        }
    }

    pub fn endpoint(&self, api_key: Option<String>) -> Endpoint {
        Endpoint { base_url: self.base_url.clone(), api_key, model: self.model.clone() }
    }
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
