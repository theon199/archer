//! The `make setup` walkthrough. It reads and writes the same settings file and
//! keychain entries as the app, changes only what the owner changes, and never
//! prints a key. Safe to run again at any time.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use archer_core::config::{self, BRAVE_USER, CLOUD_PRESETS, DEFAULT_DOCKER_IMAGE, FallbackEndpoint, SPEECH_USER, Settings, TAVILY_USER, XAI_USER};

/// Keychain entry for the main model key, as `config::load_api_key` uses it.
pub const MODEL_KEY_USER: &str = "api-key";

/// Keychain access and hidden input, faked in tests.
pub trait Secrets {
    fn get(&self, user: &str) -> Option<String>;
    /// Empty removes the entry.
    fn set(&mut self, user: &str, value: &str) -> Result<(), String>;
    /// Reads a line without echoing it.
    fn hidden(&mut self, prompt: &str) -> String;
}

/// The OS keychain under the app's service name, and `rpassword` for input.
pub struct Keychain;

impl Secrets for Keychain {
    fn get(&self, user: &str) -> Option<String> {
        config::load_secret(user).ok().flatten()
    }
    fn set(&mut self, user: &str, value: &str) -> Result<(), String> {
        config::store_secret(user, value)
    }
    fn hidden(&mut self, prompt: &str) -> String {
        rpassword::prompt_password(prompt).unwrap_or_default()
    }
}

/// Endpoints used to check keys; tests point them at a mock server.
#[derive(Clone)]
pub struct Urls {
    pub tavily: String,
    pub brave: String,
    pub xai: String,
    pub openrouter: String,
    pub openai: String,
    pub anthropic: String,
}

impl Default for Urls {
    fn default() -> Self {
        Self {
            tavily: "https://api.tavily.com/usage".into(),
            brave: "https://api.search.brave.com/res/v1/web/search?q=archer&count=1".into(),
            xai: "https://api.x.ai/v1/models".into(),
            openrouter: "https://openrouter.ai/api/v1/key".into(),
            openai: "https://api.openai.com/v1/models".into(),
            anthropic: "https://api.anthropic.com/v1/models".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Configured,
    Skipped,
    Attention,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Setup,
    Keep,
    Skip,
    Later,
}

/// How a key check went: `Ok(true)` valid, `Ok(false)` rejected, `Err` could not tell.
pub type Check = Result<bool, String>;

/// One cheap authenticated request. 401 and 403 mean the key is wrong.
pub async fn check_key(url: &str, headers: &[(&str, &str)]) -> Check {
    let mut req = reqwest::Client::new().get(url).timeout(Duration::from_secs(15));
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = req.send().await.map_err(|e| format!("could not reach {url}: {e}"))?;
    match res.status().as_u16() {
        401 | 403 => Ok(false),
        s if (200..300).contains(&s) => Ok(true),
        s => Err(format!("{url} answered {s}")),
    }
}

pub fn bearer(key: &str) -> String {
    format!("Bearer {key}")
}

/// The app's config folder (Tauri `app_config_dir` for `dev.archer.desktop`).
pub fn default_config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("dev.archer.desktop")
}

pub fn models_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("dev.archer.desktop").join("models")
}

/// A model file Archer can offer to download: (label, url, size in bytes).
pub struct Download {
    pub label: &'static str,
    pub url: &'static str,
    pub bytes: u64,
}

pub const WHISPER_MODELS: &[Download] = &[
    Download { label: "base.en (good default)", url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin", bytes: 147_964_211 },
    Download { label: "tiny.en (fastest)", url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.en.bin", bytes: 77_704_715 },
    Download { label: "small.en (most accurate, slower)", url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.en.bin", bytes: 487_614_201 },
];
pub const PIPER_VOICE: Download = Download {
    label: "en_US lessac medium",
    url: "https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium.onnx",
    bytes: 63_201_294,
};
pub const WAKE_MODEL: Download = Download {
    label: "\"Hey Jarvis\" (stock stand-in until you train \"Hey Archer\")",
    url: "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/hey_jarvis_v0.1.onnx",
    bytes: 1_271_370,
};

fn mb(bytes: u64) -> String {
    format!("{} MB", (bytes + 500_000) / 1_000_000)
}

/// A program found on PATH (or the given path, if it is a file).
pub fn find_program(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let exts: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd"] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| exts.iter().map(move |e| dir.join(format!("{name}{e}"))))
        .find(|c| c.is_file())
}

/// Adds or removes a cloud preset in the fallback list, and its keychain entry.
pub fn set_preset(settings: &mut Settings, secrets: &mut impl Secrets, id: &str, key: Option<&str>) -> Result<(), String> {
    let Some((id, name, base_url, model)) = CLOUD_PRESETS.iter().find(|p| p.0 == id) else {
        return Err(format!("unknown preset {id}"));
    };
    settings.fallback_endpoints.retain(|f| f.id != *id);
    match key {
        Some(k) => {
            settings.fallback_endpoints.push(FallbackEndpoint { id: id.to_string(), name: name.to_string(), base_url: base_url.to_string(), model: model.to_string() });
            secrets.set(&format!("api-key-{id}"), k)
        }
        None => secrets.set(&format!("api-key-{id}"), ""),
    }
}

fn enable_group(settings: &mut Settings, group: &str) {
    if !settings.enabled_tools.iter().any(|g| g == group) {
        settings.enabled_tools.push(group.into());
    }
}

/// The interactive walkthrough over any input and output.
pub struct Setup<'a, R: BufRead, W: Write, S: Secrets> {
    pub input: R,
    pub out: W,
    pub secrets: &'a mut S,
    pub settings: Settings,
    pub urls: Urls,
    /// Runs the async checks; `None` skips network calls (tests).
    pub rt: Option<tokio::runtime::Runtime>,
    pub summary: Vec<(&'static str, Status, String)>,
}

impl<'a, R: BufRead, W: Write, S: Secrets> Setup<'a, R, W, S> {
    pub fn new(input: R, out: W, secrets: &'a mut S, settings: Settings, rt: Option<tokio::runtime::Runtime>) -> Self {
        Self { input, out, secrets, settings, urls: Urls::default(), rt, summary: Vec::new() }
    }

    fn say(&mut self, text: impl AsRef<str>) {
        let _ = writeln!(self.out, "{}", text.as_ref());
    }

    fn line(&mut self, prompt: &str) -> String {
        let _ = write!(self.out, "{prompt}");
        let _ = self.out.flush();
        let mut s = String::new();
        let _ = self.input.read_line(&mut s);
        s.trim().to_string()
    }

    /// A value with the current one as the default.
    fn ask(&mut self, prompt: &str, current: &str) -> String {
        let shown = if current.is_empty() { String::new() } else { format!(" [{current}]") };
        let v = self.line(&format!("{prompt}{shown}: "));
        if v.is_empty() { current.to_string() } else { v }
    }

    fn yes(&mut self, prompt: &str, default: bool) -> bool {
        let v = self.line(&format!("{prompt} [{}]: ", if default { "Y/n" } else { "y/N" })).to_lowercase();
        if v.is_empty() { default } else { v.starts_with('y') }
    }

    /// Set up, keep (when configured), skip or later.
    fn choose(&mut self, title: &str, about: &str, current: Option<String>) -> Answer {
        self.say(format!("\n== {title} =="));
        self.say(about);
        match &current {
            Some(c) => self.say(format!("Now: {c}")),
            None => self.say("Now: not set up"),
        }
        let configured = current.is_some();
        let hint = if configured { "[k]eep, [s]et up again, [n] skip, [l]ater" } else { "[s]et up, [n] skip, [l]ater" };
        loop {
            let v = self.line(&format!("{hint} [{}]: ", if configured { "k" } else { "n" })).to_lowercase();
            match v.as_str() {
                "" if configured => return Answer::Keep,
                "" | "n" | "skip" => return Answer::Skip,
                "k" | "keep" if configured => return Answer::Keep,
                "s" | "setup" | "y" => return Answer::Setup,
                "l" | "later" => return Answer::Later,
                _ => self.say("Please answer s, n or l (or k to keep)."),
            }
        }
    }

    fn record(&mut self, feature: &'static str, answer: &Answer, ok: Option<String>, attention: Option<String>) {
        let row = match (answer, attention, ok) {
            (_, Some(why), _) => (Status::Attention, why),
            (Answer::Later, _, _) => (Status::Attention, "left for later".into()),
            (Answer::Skip, _, _) => (Status::Skipped, String::new()),
            (_, None, Some(note)) => (Status::Configured, note),
            (_, None, None) => (Status::Skipped, String::new()),
        };
        self.summary.push((feature, row.0, row.1));
    }

    fn block<T>(&self, f: impl std::future::Future<Output = T>) -> Option<T> {
        self.rt.as_ref().map(|rt| rt.block_on(f))
    }

    /// Reads a key (hidden), checks it, stores it. `None` when nothing was stored.
    fn key(&mut self, user: &str, label: &str, check: impl Fn(&Urls, &str) -> (String, Vec<(&'static str, String)>)) -> Option<()> {
        let key = self.secrets.hidden(&format!("{label} (input hidden, empty to keep the saved one): ")).trim().to_string();
        if key.is_empty() {
            return self.secrets.get(user).map(drop);
        }
        let (url, headers) = check(&self.urls, &key);
        let result = if url.is_empty() { None } else { self.block(async { check_key(&url, &headers.iter().map(|(k, v)| (*k, v.as_str())).collect::<Vec<_>>()).await }) };
        match result {
            Some(Ok(true)) => self.say("Key works."),
            Some(Ok(false)) => {
                self.say("That key was rejected.");
                if !self.yes("Save it anyway?", false) {
                    return None;
                }
            }
            Some(Err(e)) => self.say(format!("Could not check the key ({e}); saving it anyway.")),
            None => {}
        }
        match self.secrets.set(user, &key) {
            Ok(()) => {
                self.say("Saved in the system keychain.");
                Some(())
            }
            Err(e) => {
                self.say(format!("Could not save the key: {e}"));
                None
            }
        }
    }

    fn saved(&self, user: &str) -> bool {
        self.secrets.get(user).is_some()
    }

    /// A model file: keep, type a path, or download a known one after confirming.
    fn model_file(&mut self, current: &str, what: &str, options: &[&Download]) -> Option<String> {
        if !current.is_empty() && Path::new(current).is_file() && self.yes(&format!("Keep {current}?"), true) {
            return Some(current.into());
        }
        self.say(format!("Pick a {what}:"));
        for (i, d) in options.iter().enumerate() {
            self.say(format!("  {}) download {} ({})", i + 1, d.label, mb(d.bytes)));
        }
        self.say("  p) I already have the file: enter its path");
        let v = self.line("Choice (empty to skip): ");
        if v.eq_ignore_ascii_case("p") {
            let path = self.line("Path: ");
            return if Path::new(&path).is_file() {
                Some(path)
            } else {
                self.say(format!("{path} does not exist."));
                None
            };
        }
        let d = v.parse::<usize>().ok().and_then(|n| options.get(n.wrapping_sub(1)))?;
        if !self.yes(&format!("Download {} ({}) to {}?", d.label, mb(d.bytes), models_dir().display()), false) {
            return None;
        }
        let path = self.download(d.url)?;
        if d.url.ends_with(".onnx") && d.url.contains("piper-voices") {
            self.download(&format!("{}.json", d.url))?;
        }
        Some(path.display().to_string())
    }

    fn download(&mut self, url: &str) -> Option<PathBuf> {
        let dir = models_dir();
        let name = url.rsplit('/').next().unwrap_or("model");
        let dest = dir.join(name);
        let result = self.block(fetch(url, &dest))?;
        match result {
            Ok(()) if dest.is_file() => {
                self.say(format!("Saved {}", dest.display()));
                Some(dest)
            }
            Ok(()) => {
                self.say("The download finished but the file is missing.");
                None
            }
            Err(e) => {
                self.say(format!("Download failed: {e}"));
                None
            }
        }
    }

    fn program(&mut self, name: &str, install: &str) -> bool {
        if let Some(p) = find_program(name) {
            self.say(format!("Found {}", p.display()));
            true
        } else {
            self.say(format!("{name} was not found. Install it: {install}"));
            false
        }
    }

    fn open_pane(&mut self, pane: &str, label: &str) {
        if cfg!(target_os = "macos") {
            self.say(format!("Opening System Settings > Privacy & Security > {label}. Allow Archer there."));
            let _ = std::process::Command::new("open").arg(format!("x-apple.systempreferences:com.apple.preference.security?{pane}")).status();
        }
    }

    pub fn run(&mut self) {
        self.say("Archer setup. Each step says what it needs; nothing outside changes unless you choose it.");
        self.say("Keys go into the system keychain and are never printed.");
        self.model();
        self.web_search();
        self.voice();
        self.wake();
        self.x_search();
        self.desktop();
        self.coding();
        self.presets();
        self.checks();
    }

    fn model(&mut self) {
        let s = &self.settings;
        let current = (!s.model.is_empty()).then(|| format!("{} at {}", s.model, s.base_url));
        let a = self.choose("Model endpoint", "The OpenAI-compatible server Archer talks to (SGLang, vLLM or Ollama on the DGX), its model and an optional key.", current.clone());
        if a == Answer::Setup {
            let base = self.ask("Base URL (with /v1)", &self.settings.base_url.clone());
            let model = self.ask("Model", &self.settings.model.clone());
            self.settings.base_url = base.trim_end_matches('/').into();
            self.settings.model = model;
            let _ = self.key(MODEL_KEY_USER, "API key", |_, _| (String::new(), vec![]));
            let endpoint = self.settings.endpoint(self.secrets.get(MODEL_KEY_USER));
            let model = self.settings.model.clone();
            if let Some(r) = self.block(archer_core::llm::ChatClient::new(endpoint).list_models()) {
                match r {
                    Ok(models) if models.contains(&model) => self.say(format!("Connected: {} models, including {model}.", models.len())),
                    Ok(models) => self.say(format!("Connected ({} models), but {model} is not one of them: {}", models.len(), models.join(", "))),
                    Err(e) => self.say(format!("Connection test failed: {e}")),
                }
            }
        }
        let ok = (!self.settings.model.is_empty()).then(|| self.settings.model.clone());
        let attention = (a == Answer::Setup && ok.is_none()).then(|| "no model set".to_string());
        self.record("Model endpoint", &a, ok, attention);
    }

    fn simple_key(&mut self, feature: &'static str, about: &str, user: &str, label: &str, check: impl Fn(&Urls, &str) -> (String, Vec<(&'static str, String)>)) -> Answer {
        let current = self.saved(user).then(|| "key saved in keychain".to_string());
        let a = self.choose(feature, about, current);
        let mut attention = None;
        if a == Answer::Setup && self.key(user, label, check).is_none() {
            attention = Some("no key saved".into());
        }
        let ok = self.saved(user).then(|| "key saved".to_string());
        self.record(feature, &a, ok, attention);
        a
    }

    fn web_search(&mut self) {
        let mut extras = Vec::new();
        if !self.settings.searxng_url.is_empty() {
            extras.push(format!("SearXNG at {}", self.settings.searxng_url));
        }
        for (user, name) in [(BRAVE_USER, "Brave key"), (TAVILY_USER, "Tavily key")] {
            if self.saved(user) {
                extras.push(format!("{name} saved"));
            }
        }
        let current = (!extras.is_empty()).then(|| format!("keyless engines plus {}", extras.join(", ")));
        let a = self.choose(
            "Web search",
            "Works with no setup: web_search tries keyless engines (Bing, DuckDuckGo, Mojeek) in turn, then the local browser. They sometimes show bot checks, so you can add sturdier backends: your own SearXNG instance (free, most reliable), a Brave Search API key or a Tavily key. All optional.",
            current,
        );
        if a == Answer::Setup {
            if self.yes("Use a SearXNG instance?", !self.settings.searxng_url.is_empty()) {
                let url = self.ask("SearXNG base URL (JSON output must be on)", &self.settings.searxng_url.clone());
                let url = url.trim_end_matches('/').to_string();
                let probe = format!("{url}/search?q=archer&format=json");
                match self.block(check_key(&probe, &[])) {
                    Some(Ok(true)) => self.say("SearXNG answered with JSON."),
                    Some(_) => self.say("SearXNG did not answer the JSON search. Check the URL and that search.formats includes json in its settings.yml."),
                    None => {}
                }
                self.settings.searxng_url = url;
            }
            if self.yes("Add a Brave Search API key?", false) {
                let _ = self.key(BRAVE_USER, "Brave Search API key", |u, k| (u.brave.clone(), vec![("x-subscription-token", k.to_string())]));
            }
            if self.yes("Add a Tavily key?", false) {
                let _ = self.key(TAVILY_USER, "Tavily API key", |u, k| (u.tavily.clone(), vec![("authorization", bearer(k))]));
            }
        }
        let note = if self.settings.searxng_url.is_empty() && !self.saved(BRAVE_USER) && !self.saved(TAVILY_USER) {
            "keyless engines".to_string()
        } else {
            "keyless engines plus configured backends".to_string()
        };
        self.summary.push(("Web search", if a == Answer::Later { Status::Attention } else { Status::Configured }, note));
    }

    fn voice(&mut self) {
        let s = &self.settings;
        let current = (!s.stt.is_empty() || !s.tts.is_empty()).then(|| format!("speech to text: {}, spoken replies: {}", or_off(&s.stt), or_off(&s.tts)));
        let a = self.choose(
            "Voice",
            "Push-to-talk, hands-free and spoken replies. Local uses whisper.cpp and Piper model files (no account); API uses an OpenAI-compatible speech endpoint and key.",
            current,
        );
        let mut problems = Vec::new();
        if a == Answer::Setup {
            self.open_pane("Privacy_Microphone", "Microphone");
            let current = if self.settings.stt.is_empty() { "local".to_string() } else { self.settings.stt.clone() };
            let stt = self.ask("Speech to text: local, api or off", &current);
            match stt.as_str() {
                "local" => {
                    let current = self.settings.whisper_model.clone();
                    match self.model_file(&current, "whisper.cpp model", &WHISPER_MODELS.iter().collect::<Vec<_>>()) {
                        Some(p) => {
                            self.settings.whisper_model = p;
                            self.settings.stt = "local".into();
                        }
                        None => problems.push("no whisper.cpp model"),
                    }
                    let bin = if self.settings.whisper_bin.is_empty() { "whisper-cli".to_string() } else { self.settings.whisper_bin.clone() };
                    if !self.program(&bin, "macOS: brew install whisper-cpp; elsewhere build https://github.com/ggml-org/whisper.cpp") {
                        problems.push("whisper-cli not installed");
                    }
                }
                "api" => {
                    self.speech_endpoint();
                    self.settings.stt = "api".into();
                    self.settings.stt_model = self.ask("Transcription model", &self.settings.stt_model.clone());
                }
                _ => self.settings.stt.clear(),
            }
            let current = if self.settings.tts.is_empty() { "local".to_string() } else { self.settings.tts.clone() };
            let tts = self.ask("Spoken replies: local, api or off", &current);
            match tts.as_str() {
                "local" => {
                    let current = self.settings.piper_voice.clone();
                    match self.model_file(&current, "Piper voice", &[&PIPER_VOICE]) {
                        Some(p) => {
                            self.settings.piper_voice = p;
                            self.settings.tts = "local".into();
                        }
                        None => problems.push("no Piper voice"),
                    }
                    let bin = if self.settings.piper_bin.is_empty() { "piper".to_string() } else { self.settings.piper_bin.clone() };
                    if !self.program(&bin, "python3 -m pip install piper-tts") {
                        problems.push("piper not installed");
                    }
                }
                "api" => {
                    if self.settings.speech_base_url.is_empty() {
                        self.speech_endpoint();
                    }
                    self.settings.tts = "api".into();
                    self.settings.tts_model = self.ask("Speech model", &self.settings.tts_model.clone());
                    self.settings.tts_voice = self.ask("Voice", &self.settings.tts_voice.clone());
                }
                _ => self.settings.tts.clear(),
            }
            if !self.settings.tts.is_empty() {
                enable_group(&mut self.settings, "voice");
            }
            self.settings.hands_free = self.yes("Hands-free (listen again after each spoken reply)?", self.settings.hands_free);
        }
        let s = &self.settings;
        let ok = (!s.stt.is_empty() || !s.tts.is_empty()).then(|| format!("{} / {}", or_off(&s.stt), or_off(&s.tts)));
        self.record("Voice", &a, ok, (!problems.is_empty()).then(|| problems.join(", ")));
    }

    fn speech_endpoint(&mut self) {
        let base = self.ask("Speech endpoint (OpenAI-compatible, with /v1)", &self.settings.speech_base_url.clone());
        self.settings.speech_base_url = base.trim_end_matches('/').into();
        let models = format!("{}/models", self.settings.speech_base_url);
        let _ = self.key(SPEECH_USER, "Speech API key", move |_, k| (models.clone(), vec![("authorization", bearer(k))]));
    }

    fn wake(&mut self) {
        let s = &self.settings;
        let current = s.wake_word.then(|| format!("on, model {}", s.wake_word_model));
        let a = self.choose(
            "Wake word",
            "Says \"Hey Archer\" to open voice mode. Listens locally with openWakeWord (Python 3) and a model file. \"Hey Archer\" needs a custom-trained model (see the training section at https://github.com/dscripka/openWakeWord); a stock phrase works meanwhile.",
            current,
        );
        let mut problem = None;
        if a == Answer::Setup {
            self.open_pane("Privacy_Microphone", "Microphone");
            let python = if cfg!(windows) { "python" } else { "python3" };
            let ok = std::process::Command::new(python).args(["-c", "import openwakeword, sounddevice"]).output().is_ok_and(|o| o.status.success());
            if ok {
                self.say("openwakeword and sounddevice are installed.");
            } else {
                self.say(format!("Install the listener's packages: {python} -m pip install openwakeword sounddevice"));
                problem = Some("Python packages missing".to_string());
            }
            let current = self.settings.wake_word_model.clone();
            match self.model_file(&current, "openWakeWord model", &[&WAKE_MODEL]) {
                Some(p) => {
                    self.settings.wake_word_model = p;
                    self.settings.wake_word = true;
                    let t = self.ask("Threshold 0.05 to 0.99 (raise if it fires on normal speech)", &self.settings.wake_word_threshold.to_string());
                    self.settings.wake_word_threshold = t.parse().unwrap_or(self.settings.wake_word_threshold);
                }
                None => problem = Some("no wake word model".into()),
            }
        }
        let ok = self.settings.wake_word.then(|| "on".to_string());
        self.record("Wake word", &a, ok, problem);
    }

    fn x_search(&mut self) {
        let a = self.simple_key("X search", "Adds an x_search tool that searches posts on X. Needs an xAI key (console.x.ai). Optional.", XAI_USER, "xAI API key", |u, k| {
            (u.xai.clone(), vec![("authorization", bearer(k))])
        });
        if a == Answer::Setup && self.saved(XAI_USER) {
            self.settings.x_search_model = self.ask("Model", &self.settings.x_search_model.clone());
        }
    }

    fn desktop(&mut self) {
        let on = self.settings.enabled_tools.iter().any(|g| g == "computer");
        let a = self.choose(
            "Desktop control",
            "Lets the model take screenshots, click, type and switch apps. Every action asks first unless you allow it for a chat; it never types into password fields. macOS needs Accessibility and Screen Recording for Archer.",
            on.then(|| "on".to_string()),
        );
        if a == Answer::Setup {
            enable_group(&mut self.settings, "computer");
            self.open_pane("Privacy_Accessibility", "Accessibility");
            self.open_pane("Privacy_ScreenCapture", "Screen Recording");
        }
        let ok = self.settings.enabled_tools.iter().any(|g| g == "computer").then(|| "on".to_string());
        self.record("Desktop control", &a, ok, None);
    }

    fn coding(&mut self) {
        let docker = self.block(archer_core::tools::terminal::docker_status());
        let current = match &docker {
            Some(Ok(v)) => Some(format!("Docker {v} running, image {}", self.settings.docker_image)),
            _ => None,
        };
        let a = self.choose(
            "Coding mode and Docker",
            "Coding mode works without Docker, but each command then asks first. With Docker running, commands run in a container that only sees the project folder.",
            current,
        );
        let mut problem = None;
        if a == Answer::Setup {
            match &docker {
                Some(Err(e)) => {
                    self.say(e.clone());
                    problem = Some("Docker not available".to_string());
                }
                _ => self.say("Docker is running."),
            }
            self.say(format!(
                "The default image ({DEFAULT_DOCKER_IMAGE}) has many toolchains but is several GB; rust:1, node:22 or python:3.12 are smaller."
            ));
            let image = self.ask("Image", &self.settings.docker_image.clone());
            self.settings.docker_image = image.clone();
            if problem.is_none() && self.yes(&format!("Pull {image} now (it may be large)?"), false) {
                let ok = std::process::Command::new("docker").args(["pull", &image]).status().is_ok_and(|s| s.success());
                self.say(if ok { "Pulled." } else { "The pull failed; Archer pulls it on first use instead." });
            }
        }
        let ok = matches!(docker, Some(Ok(_))).then(|| format!("sandboxed in {}", self.settings.docker_image));
        let attention = problem.or_else(|| (a != Answer::Skip && ok.is_none() && self.rt.is_some()).then(|| "Docker not running: commands ask first".to_string()));
        self.record("Coding mode", &a, ok.or(Some("commands ask first".into())), attention);
    }

    fn presets(&mut self) {
        for (id, name, base, model) in CLOUD_PRESETS {
            let on = self.settings.fallback_endpoints.iter().any(|f| f.id == *id);
            let feature: &'static str = match *id {
                "openrouter" => "Cloud preset: OpenRouter",
                "openai" => "Cloud preset: OpenAI",
                _ => "Cloud preset: Anthropic",
            };
            let a = self.choose(
                feature,
                &format!("Optional. Adds {name} ({base}, model {model}) to the fallback list, tried only when the main endpoint fails. Needs its own key. Archer works fully without it."),
                on.then(|| "in the fallback list, key in keychain".to_string()),
            );
            if a == Answer::Setup {
                let user = format!("api-key-{id}");
                let urls = self.urls.clone();
                let id2 = id.to_string();
                if self.key(&user, &format!("{name} API key"), move |_, k| match id2.as_str() {
                    "openrouter" => (urls.openrouter.clone(), vec![("authorization", bearer(k))]),
                    "openai" => (urls.openai.clone(), vec![("authorization", bearer(k))]),
                    _ => (urls.anthropic.clone(), vec![("x-api-key", k.to_string()), ("anthropic-version", "2023-06-01".into())]),
                })
                .is_some()
                {
                    let key = self.secrets.get(&user).unwrap_or_default();
                    let _ = set_preset(&mut self.settings, self.secrets, id, Some(&key));
                }
            }
            let ok = self.settings.fallback_endpoints.iter().any(|f| f.id == *id).then(|| "on".to_string());
            self.record(feature, &a, ok, None);
        }
        if self.settings.fallback_endpoints.iter().any(|f| CLOUD_PRESETS.iter().any(|p| p.0 == f.id))
            && self.yes("Remove any cloud presets from the fallback list?", false)
        {
            for (id, ..) in CLOUD_PRESETS {
                let _ = set_preset(&mut self.settings, self.secrets, id, None);
            }
        }
    }

    fn checks(&mut self) {
        self.say("\n== Checks ==");
        let candidates = archer_core::tools::browser::candidates(std::env::consts::OS, |k| std::env::var(k).ok());
        match archer_core::tools::browser::find_browser(&self.settings.browser_path, &candidates) {
            Ok(p) => {
                self.say(format!("Browser for the browser tools: {}", p.display()));
                self.summary.push(("Browser", Status::Configured, p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
            }
            Err(_) => {
                self.say("No Chrome, Chromium, Brave or Edge found. Install one, for example https://www.google.com/chrome/ or https://brave.com/download/.");
                self.summary.push(("Browser", Status::Attention, "no Chromium-family browser".into()));
            }
        }
    }

    /// The table printed at the end.
    pub fn summary_table(&self) -> String {
        let mut out = String::from("\nFeature                      Status            Note\n");
        for (name, status, note) in &self.summary {
            let s = match status {
                Status::Configured => "configured",
                Status::Skipped => "skipped",
                Status::Attention => "needs attention",
            };
            out.push_str(&format!("{name:<28} {s:<17} {note}\n"));
        }
        out
    }
}

fn or_off(mode: &str) -> &str {
    if mode.is_empty() { "off" } else { mode }
}

/// Streams `url` to `dest` through a `.part` file, printing progress every 10%.
async fn fetch(url: &str, dest: &Path) -> Result<(), String> {
    use futures_util::StreamExt;
    use std::io::Write as _;
    std::fs::create_dir_all(dest.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    let res = reqwest::get(url).await.map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("{url} answered {}", res.status()));
    }
    let total = res.content_length().unwrap_or(0);
    let part = dest.with_extension("part");
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let (mut got, mut shown) = (0u64, 0u64);
    let mut body = res.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        got += chunk.len() as u64;
        if total > 0 && got * 10 / total > shown {
            shown = got * 10 / total;
            println!("  {}%", shown * 10);
        }
    }
    drop(file);
    std::fs::rename(&part, dest).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake {
        keys: HashMap<String, String>,
        typed: Vec<String>,
    }

    impl Secrets for Fake {
        fn get(&self, user: &str) -> Option<String> {
            self.keys.get(user).cloned()
        }
        fn set(&mut self, user: &str, value: &str) -> Result<(), String> {
            if value.is_empty() {
                self.keys.remove(user);
            } else {
                self.keys.insert(user.into(), value.into());
            }
            Ok(())
        }
        fn hidden(&mut self, _: &str) -> String {
            if self.typed.is_empty() { String::new() } else { self.typed.remove(0) }
        }
    }

    fn base() -> Settings {
        Settings {
            model: "qwen".into(),
            approved_folders: vec!["/projects".into()],
            about_me: "keep me".into(),
            ..Settings::default()
        }
    }

    #[test]
    fn skipping_everything_changes_nothing_and_summarizes() {
        let mut secrets = Fake::default();
        // Keep the model, then skip every other step (empty answers).
        let input = std::io::Cursor::new("\n".repeat(40));
        let mut out = Vec::new();
        let mut s = Setup::new(input, &mut out, &mut secrets, base(), None);
        s.run();
        assert_eq!(s.settings, base(), "nothing changed");
        let table = s.summary_table();
        assert!(table.contains("Model endpoint") && table.contains("configured"), "{table}");
        assert!(table.contains("Voice") && table.contains("skipped"), "{table}");
        assert!(table.contains("Cloud preset: Anthropic"));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Now: qwen at http://localhost:8080/v1"));
    }

    #[test]
    fn a_section_edits_only_its_fields_and_keys_stay_secret() {
        let mut secrets = Fake { typed: vec!["xai-secret-123".into()], ..Fake::default() };
        // model: keep; web search: skip; voice: skip; wake: skip; X: set up + model; rest skip.
        let input = std::io::Cursor::new("k\nn\nn\nn\ns\ngrok-x\n".to_string() + &"\n".repeat(30));
        let mut out = Vec::new();
        let mut s = Setup::new(input, &mut out, &mut secrets, base(), None);
        s.run();
        let settings = s.settings.clone();
        assert_eq!(settings.x_search_model, "grok-x");
        assert_eq!((settings.approved_folders.clone(), settings.about_me.clone()), (base().approved_folders, base().about_me));
        assert_eq!(secrets.keys.get(XAI_USER).map(String::as_str), Some("xai-secret-123"));
        assert!(!String::from_utf8(out).unwrap().contains("xai-secret-123"), "the key is never printed");
    }

    #[test]
    fn presets_edit_the_fallback_list_and_keychain() {
        let mut secrets = Fake::default();
        let mut settings = base();
        settings.fallback_endpoints.push(FallbackEndpoint { id: "laptop".into(), name: "Laptop".into(), base_url: "http://l/v1".into(), model: String::new() });
        set_preset(&mut settings, &mut secrets, "openrouter", Some("or-key")).unwrap();
        assert_eq!(settings.fallback_endpoints.len(), 2);
        assert_eq!(settings.fallback_endpoints[1].base_url, "https://openrouter.ai/api/v1");
        assert_eq!(secrets.keys.get("api-key-openrouter").map(String::as_str), Some("or-key"));
        set_preset(&mut settings, &mut secrets, "openrouter", Some("or-key")).unwrap();
        assert_eq!(settings.fallback_endpoints.len(), 2, "no duplicate on re-run");
        set_preset(&mut settings, &mut secrets, "openrouter", None).unwrap();
        assert_eq!(settings.fallback_endpoints[0].id, "laptop");
        assert_eq!(settings.fallback_endpoints.len(), 1);
        assert!(secrets.keys.is_empty());
    }

    #[test]
    fn settings_file_round_trip_keeps_unrelated_fields() {
        let dir = std::env::temp_dir().join(format!("archer-setup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        base().save(&dir).unwrap();
        let mut loaded = Settings::load(&dir).unwrap();
        loaded.docker_image = "rust:1".into();
        loaded.normalized().unwrap().save(&dir).unwrap();
        let again = Settings::load(&dir).unwrap();
        assert_eq!((again.docker_image.as_str(), again.about_me.as_str()), ("rust:1", "keep me"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn key_checks_against_a_mock_server() {
        use wiremock::matchers::{header, method};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET")).and(header("authorization", "Bearer good")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        Mock::given(method("GET")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        assert_eq!(check_key(&server.uri(), &[("authorization", &bearer("good"))]).await, Ok(true));
        assert_eq!(check_key(&server.uri(), &[("authorization", &bearer("bad"))]).await, Ok(false));
        assert!(check_key("http://127.0.0.1:9/", &[]).await.is_err(), "unreachable reports an error, not a verdict");
    }
}
