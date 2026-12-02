//! Speech: transcription (whisper.cpp or an OpenAI-compatible
//! `/audio/transcriptions`) and spoken replies (Piper or `/audio/speech`).
//! Both are off until the owner sets them up; nothing is called before that.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::{Tool, ToolResult, arg};
use crate::config::{SPEECH_USER, Settings, load_secret};
use crate::llm::ToolSpec;

const SETUP: &str = "Set it up in Settings > Voice or run make setup.";
const MAX_TTS_CHARS: usize = 4_000;

#[derive(Debug, Clone, PartialEq)]
pub enum Stt {
    Local { bin: String, model: PathBuf },
    Api { base_url: String, key: Option<String>, model: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tts {
    Local { bin: String, voice: PathBuf },
    Api { base_url: String, key: Option<String>, model: String, voice: String },
}

/// Speech-to-text as configured, or a short note on what to set up.
pub fn stt(settings: &Settings) -> Result<Stt, String> {
    stt_with_key(settings, || load_secret(SPEECH_USER).ok().flatten())
}

pub fn tts(settings: &Settings) -> Result<Tts, String> {
    tts_with_key(settings, || load_secret(SPEECH_USER).ok().flatten())
}

fn stt_with_key(s: &Settings, key: impl FnOnce() -> Option<String>) -> Result<Stt, String> {
    match s.stt.as_str() {
        "local" => Ok(Stt::Local { bin: or(&s.whisper_bin, "whisper-cli"), model: model_file(&s.whisper_model, "whisper.cpp model")? }),
        "api" => Ok(Stt::Api { base_url: api_base(s)?, key: key(), model: or(&s.stt_model, "whisper-1") }),
        _ => Err(format!("Speech-to-text is off. {SETUP}")),
    }
}

fn tts_with_key(s: &Settings, key: impl FnOnce() -> Option<String>) -> Result<Tts, String> {
    match s.tts.as_str() {
        "local" => Ok(Tts::Local { bin: or(&s.piper_bin, "piper"), voice: model_file(&s.piper_voice, "Piper voice")? }),
        "api" => Ok(Tts::Api { base_url: api_base(s)?, key: key(), model: or(&s.tts_model, "tts-1"), voice: or(&s.tts_voice, "alloy") }),
        _ => Err(format!("Spoken replies are off. {SETUP}")),
    }
}

fn or(value: &str, default: &str) -> String {
    if value.trim().is_empty() { default.into() } else { value.trim().into() }
}

fn model_file(path: &str, what: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path.trim());
    if path.trim().is_empty() {
        return Err(format!("No {what} file is set. {SETUP}"));
    }
    if !p.is_file() {
        return Err(format!("The {what} file {} does not exist. {SETUP}", p.display()));
    }
    Ok(p)
}

fn api_base(s: &Settings) -> Result<String, String> {
    if s.speech_base_url.is_empty() { Err(format!("No speech endpoint is set. {SETUP}")) } else { Ok(s.speech_base_url.clone()) }
}

/// whisper.cpp arguments: plain text on stdout, no timestamps.
pub fn whisper_argv(model: &Path, wav: &Path) -> Vec<String> {
    vec!["-m".into(), model.display().to_string(), "-f".into(), wav.display().to_string(), "-nt".into(), "-np".into()]
}

/// Piper arguments; the text goes in on stdin.
pub fn piper_argv(voice: &Path, out: &Path) -> Vec<String> {
    vec!["--model".into(), voice.display().to_string(), "--output_file".into(), out.display().to_string()]
}

fn temp_path(ext: &str) -> PathBuf {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("archer-voice-{}-{n}.{ext}", std::process::id()))
}

fn missing(bin: &str, hint: &str) -> String {
    format!("could not run `{bin}`. {hint}")
}

const WHISPER_HINT: &str = "Install whisper.cpp (macOS: brew install whisper-cpp; elsewhere build it from https://github.com/ggml-org/whisper.cpp) or set its program path in Settings > Voice.";
const PIPER_HINT: &str = "Install Piper with python3 -m pip install piper-tts, or set its program path in Settings > Voice.";

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(120)).build().unwrap_or_default()
}

async fn http_error(res: reqwest::Response) -> String {
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    format!("speech endpoint returned {status}: {}", body.chars().take(300).collect::<String>())
}

impl Stt {
    /// Text spoken in a 16 kHz mono WAV.
    pub async fn transcribe(&self, wav: &[u8]) -> Result<String, String> {
        match self {
            Stt::Local { bin, model } => {
                let file = temp_path("wav");
                std::fs::write(&file, wav).map_err(|e| e.to_string())?;
                let out = tokio::process::Command::new(bin).args(whisper_argv(model, &file)).stdin(Stdio::null()).kill_on_drop(true).output().await;
                let _ = std::fs::remove_file(&file);
                let out = out.map_err(|_| missing(bin, WHISPER_HINT))?;
                if !out.status.success() {
                    return Err(format!("whisper.cpp failed: {}", String::from_utf8_lossy(&out.stderr).trim().chars().take(400).collect::<String>()));
                }
                Ok(String::from_utf8_lossy(&out.stdout).split_whitespace().collect::<Vec<_>>().join(" "))
            }
            Stt::Api { base_url, key, model } => {
                let part = reqwest::multipart::Part::bytes(wav.to_vec()).file_name("audio.wav").mime_str("audio/wav").map_err(|e| e.to_string())?;
                let form = reqwest::multipart::Form::new().text("model", model.clone()).part("file", part);
                let mut req = client().post(format!("{base_url}/audio/transcriptions")).multipart(form);
                if let Some(k) = key {
                    req = req.bearer_auth(k);
                }
                let res = req.send().await.map_err(|e| format!("speech endpoint: {e}"))?;
                if !res.status().is_success() {
                    return Err(http_error(res).await);
                }
                let body: Value = res.json().await.map_err(|e| format!("unexpected transcription response: {e}"))?;
                Ok(body.get("text").and_then(Value::as_str).unwrap_or_default().trim().to_string())
            }
        }
    }
}

impl Tts {
    /// Audio bytes and their file extension.
    pub async fn synthesize(&self, text: &str) -> Result<(Vec<u8>, &'static str), String> {
        let text: String = text.chars().take(MAX_TTS_CHARS).collect();
        if text.trim().is_empty() {
            return Err("nothing to say".into());
        }
        match self {
            Tts::Local { bin, voice } => {
                let file = temp_path("wav");
                let mut child = tokio::process::Command::new(bin)
                    .args(piper_argv(voice, &file))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|_| missing(bin, PIPER_HINT))?;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(text.as_bytes()).await.map_err(|e| e.to_string())?;
                }
                let out = child.wait_with_output().await.map_err(|e| e.to_string())?;
                let bytes = std::fs::read(&file);
                let _ = std::fs::remove_file(&file);
                if !out.status.success() {
                    return Err(format!("Piper failed: {}", String::from_utf8_lossy(&out.stderr).trim().chars().take(400).collect::<String>()));
                }
                Ok((bytes.map_err(|e| format!("Piper wrote no audio: {e}"))?, "wav"))
            }
            Tts::Api { base_url, key, model, voice } => {
                let mut req = client()
                    .post(format!("{base_url}/audio/speech"))
                    .json(&json!({ "model": model, "input": text, "voice": voice, "response_format": "mp3" }));
                if let Some(k) = key {
                    req = req.bearer_auth(k);
                }
                let res = req.send().await.map_err(|e| format!("speech endpoint: {e}"))?;
                if !res.status().is_success() {
                    return Err(http_error(res).await);
                }
                Ok((res.bytes().await.map_err(|e| e.to_string())?.to_vec(), "mp3"))
            }
        }
    }
}

/// `text_to_speech`: saves spoken audio to a file in the app's audio folder.
pub struct TextToSpeech {
    pub tts: Tts,
    pub dir: PathBuf,
}

/// Letters, digits, `-` and `_` only, so a name can't leave the folder.
fn safe_name(name: &str) -> String {
    let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let clean: String = stem.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(60).collect();
    if clean.is_empty() { format!("speech-{}", chrono::Local::now().format("%Y%m%d-%H%M%S")) } else { clean }
}

impl Tool for TextToSpeech {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "text_to_speech",
            "Turn text into spoken audio with the owner's voice setup and save it to a file. Returns the file path.",
            json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "filename": { "type": "string", "description": "Optional name without folder, e.g. briefing" }
                },
                "required": ["text"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let text = arg(&args, "text")?;
            let (bytes, ext) = self.tts.synthesize(text).await?;
            std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
            let name = safe_name(args.get("filename").and_then(Value::as_str).unwrap_or(""));
            let path = self.dir.join(format!("{name}.{ext}"));
            std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
            Ok(format!("Saved the audio to {}", path.display()))
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn dormant_until_configured() {
        let off = Settings::default();
        let no_key = || panic!("the keychain must not be read while off");
        assert!(stt_with_key(&off, no_key).unwrap_err().contains("make setup"));
        assert!(tts_with_key(&off, no_key).unwrap_err().contains("off"));
        let missing = Settings { stt: "local".into(), whisper_model: "/no/such/ggml.bin".into(), ..Settings::default() };
        assert!(stt_with_key(&missing, || None).unwrap_err().contains("does not exist"));
        let api = Settings { tts: "api".into(), ..Settings::default() };
        assert!(tts_with_key(&api, || None).unwrap_err().contains("No speech endpoint"));
        let ok = Settings { stt: "api".into(), speech_base_url: "http://x/v1".into(), ..Settings::default() };
        assert_eq!(
            stt_with_key(&ok, || Some("k".into())).unwrap(),
            Stt::Api { base_url: "http://x/v1".into(), key: Some("k".into()), model: "whisper-1".into() }
        );
    }

    #[test]
    fn local_argv_and_safe_names() {
        assert_eq!(whisper_argv(Path::new("/m.bin"), Path::new("/a.wav")), ["-m", "/m.bin", "-f", "/a.wav", "-nt", "-np"]);
        assert_eq!(piper_argv(Path::new("/v.onnx"), Path::new("/o.wav")), ["--model", "/v.onnx", "--output_file", "/o.wav"]);
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("my brief!.mp3"), "mybrief");
        assert!(safe_name("..").starts_with("speech-"));
    }

    #[tokio::test]
    async fn api_transcription_sends_multipart_with_model_and_file() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/audio/transcriptions"))
            .and(header("authorization", "Bearer sk-test"))
            .and(body_string_contains("name=\"model\""))
            .and(body_string_contains("whisper-1"))
            .and(body_string_contains("filename=\"audio.wav\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "text": " hello there " })))
            .expect(1)
            .mount(&server)
            .await;
        let stt = Stt::Api { base_url: format!("{}/v1", server.uri()), key: Some("sk-test".into()), model: "whisper-1".into() };
        assert_eq!(stt.transcribe(b"RIFF....WAVE").await.unwrap(), "hello there");
    }

    #[tokio::test]
    async fn api_speech_posts_json_and_saves_the_file() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/audio/speech"))
            .and(header("authorization", "Bearer sk-test"))
            .and(body_json(json!({ "model": "tts-1", "input": "Hi", "voice": "alloy", "response_format": "mp3" })))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"ID3audio".to_vec()))
            .mount(&server)
            .await;
        let tts = Tts::Api { base_url: format!("{}/v1", server.uri()), key: Some("sk-test".into()), model: "tts-1".into(), voice: "alloy".into() };
        let dir = std::env::temp_dir().join(format!("archer-tts-{}", std::process::id()));
        let tool = TextToSpeech { tts, dir: dir.clone() };
        let out = tool.call(json!({ "text": "Hi", "filename": "../hello" })).await.unwrap();
        assert_eq!(std::fs::read(dir.join("hello.mp3")).unwrap(), b"ID3audio");
        assert!(out.contains("hello.mp3"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
