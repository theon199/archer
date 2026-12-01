//! Client for any OpenAI-compatible Chat Completions server (SGLang, vLLM,
//! Ollama, llama.cpp, OpenAI itself). Only `/chat/completions` and `/models`
//! are used.

use std::time::Duration;

use eventsource_stream::Eventsource;
use futures_util::stream::{self, BoxStream, StreamExt};
use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not reach {url}: {source}")]
    Connect { url: String, source: reqwest::Error },
    #[error("server returned {status}: {message}")]
    Http { status: u16, message: String },
    #[error("unexpected response from server: {0}")]
    Protocol(String),
    #[error("{url} did not answer within {secs} seconds")]
    Timeout { url: String, secs: u64 },
    #[error("every model endpoint failed: {0}")]
    AllFailed(String),
}

impl Error {
    /// Worth trying the next endpoint: unreachable, too slow, overloaded or broken.
    fn falls_back(&self) -> bool {
        match self {
            Error::Connect { .. } | Error::Timeout { .. } => true,
            Error::Http { status, .. } => *status == 429 || *status >= 500,
            _ => false,
        }
    }
}

/// Where to send requests. `base_url` includes the version prefix,
/// e.g. `http://dgx:8080/v1`. `api_key` may hold several keys separated by
/// commas; on a 429 the next one is tried.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Endpoint {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
}

impl Endpoint {
    /// The keys to rotate through; empty means send no Authorization header.
    pub fn keys(&self) -> Vec<String> {
        self.api_key.as_deref().unwrap_or("").split([',', '\n']).map(str::trim).filter(|k| !k.is_empty()).map(String::from).collect()
    }
}

/// Which key each base URL used last, so a key that hit its rate limit stays
/// skipped across turns. ponytail: process-wide and never cleared; fine for
/// a handful of endpoints.
static KEY_CURSOR: std::sync::Mutex<Vec<(String, usize)>> = std::sync::Mutex::new(Vec::new());

fn key_cursor(url: &str) -> usize {
    KEY_CURSOR.lock().unwrap().iter().find(|(u, _)| u == url).map_or(0, |(_, i)| *i)
}

fn set_key_cursor(url: &str, i: usize) {
    let mut c = KEY_CURSOR.lock().unwrap();
    match c.iter_mut().find(|(u, _)| u == url) {
        Some(e) => e.1 = i,
        None => c.push((url.to_string(), i)),
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// A chat message in OpenAI wire format. Assistant messages may carry
/// `tool_calls`; `tool` messages answer one call via `tool_call_id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Images on a user message, as `data:` URLs. Sent as image content parts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    pub function: FunctionCall,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FunctionCall {
    pub name: String,
    /// JSON text exactly as the model produced it.
    pub arguments: String,
}

impl ToolCall {
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind: function_type(),
            function: FunctionCall { name: name.into(), arguments: arguments.into() },
        }
    }
}

fn function_type() -> String {
    "function".into()
}

/// A tool offered to the model (`tools` in the request).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ToolSpec {
    #[serde(rename = "type")]
    kind: &'static str,
    pub function: FunctionSpec,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FunctionSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments object.
    pub parameters: serde_json::Value,
}

impl ToolSpec {
    pub fn function(name: impl Into<String>, description: impl Into<String>, parameters: serde_json::Value) -> Self {
        Self {
            kind: "function",
            function: FunctionSpec { name: name.into(), description: description.into(), parameters },
        }
    }
}

impl Message {
    fn plain(role: Role, content: impl Into<String>) -> Self {
        Self { role, content: content.into(), tool_calls: vec![], tool_call_id: None, images: vec![] }
    }
    pub fn system(content: impl Into<String>) -> Self {
        Self::plain(Role::System, content)
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self::plain(Role::User, content)
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::plain(Role::Assistant, content)
    }
    pub fn user_with_images(content: impl Into<String>, images: Vec<String>) -> Self {
        Self { images, ..Self::plain(Role::User, content) }
    }
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self { tool_call_id: Some(tool_call_id.into()), ..Self::plain(Role::Tool, content) }
    }
}

/// The message as the server expects it. Plain messages keep string
/// content; a message with images gets an array of OpenAI-style content
/// parts: the text first, then one `image_url` part per image.
pub fn wire(m: &Message) -> serde_json::Value {
    let mut v = serde_json::to_value(m).expect("message serializes");
    let obj = v.as_object_mut().expect("message is an object");
    if let Some(serde_json::Value::Array(images)) = obj.remove("images") {
        let mut parts = vec![];
        if !m.content.is_empty() {
            parts.push(serde_json::json!({ "type": "text", "text": m.content }));
        }
        parts.extend(images.into_iter().map(|url| serde_json::json!({ "type": "image_url", "image_url": { "url": url } })));
        obj.insert("content".into(), serde_json::Value::Array(parts));
    }
    v
}

/// Reads an image file as a `data:` URL, refusing anything that is not a
/// PNG, JPEG, GIF or WebP or is over `MAX_IMAGE_BYTES`.
pub fn image_data_url(bytes: &[u8]) -> std::result::Result<String, String> {
    use base64::Engine;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!("image is {} MB; the limit is {} MB", bytes.len() / 1_000_000, MAX_IMAGE_BYTES / 1_000_000));
    }
    let mime = match bytes {
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => return Err("not a PNG, JPEG, GIF or WebP image".into()),
    };
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// Larger images are refused rather than sent, since most servers reject them anyway.
pub const MAX_IMAGE_BYTES: usize = 20_000_000;

/// One streamed fragment. Reasoning models (DeepSeek R1, Qwen3 thinking)
/// send their thinking as `reasoning_content`, separate from the answer.
/// Tool calls arrive in pieces keyed by `index` and must be concatenated.
#[derive(Debug, Clone, PartialEq)]
pub enum Delta {
    Content(String),
    Reasoning(String),
    ToolCall(ToolCallDelta),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ToolCallDelta {
    /// Some servers omit it; a fragment with a fresh `id` then starts a new call.
    pub index: Option<usize>,
    pub id: Option<String>,
    #[serde(default)]
    pub function: FunctionDelta,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
pub struct FunctionDelta {
    pub name: Option<String>,
    pub arguments: Option<String>,
}

/// Dropping the stream aborts the HTTP request, which is how a reply is cancelled.
pub type DeltaStream = BoxStream<'static, Result<Delta>>;

/// Default wait for a server to start answering (response headers, not the whole reply).
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(120);

/// Talks to one endpoint, or to several in priority order (see [`ChatClient::stream_routed`]).
#[derive(Clone)]
pub struct ChatClient {
    http: reqwest::Client,
    /// (name shown to the owner, endpoint), primary first. Never empty.
    endpoints: Vec<(String, Endpoint)>,
    header_timeout: Duration,
}

impl ChatClient {
    pub fn new(endpoint: Endpoint) -> Self {
        Self::with_fallbacks(vec![("primary".into(), endpoint)])
    }

    /// `endpoints` in priority order; must not be empty.
    pub fn with_fallbacks(endpoints: Vec<(String, Endpoint)>) -> Self {
        assert!(!endpoints.is_empty(), "at least one endpoint");
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("HTTP client builds with static config");
        Self { http, endpoints, header_timeout: HEADER_TIMEOUT }
    }

    pub fn with_header_timeout(mut self, timeout: Duration) -> Self {
        self.header_timeout = timeout;
        self
    }

    /// The primary endpoint.
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoints[0].1
    }

    /// Full reply in one response, from the primary endpoint.
    pub async fn complete(&self, messages: &[Message]) -> Result<String> {
        let res = self.post_chat(self.endpoint(), self.key(self.endpoint()).as_deref(), messages, &[], false).await?;
        let body: Completion = res.json().await.map_err(protocol)?;
        body.choices
            .into_iter()
            .next()
            .map(|c| c.message.content.unwrap_or_default())
            .ok_or_else(|| Error::Protocol("response had no choices".into()))
    }

    /// Reply as Server-Sent Events, yielding non-empty deltas until `[DONE]`.
    /// `tools` may be empty.
    pub async fn stream(&self, messages: &[Message], tools: &[ToolSpec]) -> Result<DeltaStream> {
        Ok(self.stream_routed(messages, tools).await?.0)
    }

    /// Like [`stream`](Self::stream), but tries each endpoint in order. A 429
    /// moves to the endpoint's next key first; a refused connection, a
    /// timeout, a 5xx or a 429 on every key moves to the next endpoint. Other
    /// errors (a bad request, a wrong model) are returned at once. The second
    /// value is a notice for the owner when anything other than the primary
    /// endpoint's current key answered.
    pub async fn stream_routed(&self, messages: &[Message], tools: &[ToolSpec]) -> Result<(DeltaStream, Option<String>)> {
        let mut failures: Vec<String> = Vec::new();
        let mut last = None;
        for (name, ep) in &self.endpoints {
            let keys = ep.keys();
            let start = key_cursor(&ep.base_url) % keys.len().max(1);
            for attempt in 0..keys.len().max(1) {
                let index = (start + attempt) % keys.len().max(1);
                let key = keys.get(index).map(String::as_str);
                match self.post_chat(ep, key, messages, tools, true).await {
                    Ok(res) => {
                        if !keys.is_empty() {
                            set_key_cursor(&ep.base_url, index);
                        }
                        let notice = (!failures.is_empty()).then(|| format!("Answered by {name} ({}) after: {}", ep.base_url, failures.join("; ")));
                        return Ok((events(res), notice));
                    }
                    Err(e) if e.falls_back() => {
                        let rate_limited = matches!(e, Error::Http { status: 429, .. });
                        failures.push(if keys.len() > 1 && rate_limited { format!("{name} key {} rate limited", index + 1) } else { format!("{name}: {e}") });
                        last = Some(e);
                        if !rate_limited {
                            break; // another key won't fix an unreachable or broken server
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Err(match (self.endpoints.len(), last) {
            (1, Some(e)) if failures.len() == 1 => e,
            _ => Error::AllFailed(failures.join("; ")),
        })
    }

    /// Model ids the primary endpoint offers. Also serves as a reachability/auth check.
    pub async fn list_models(&self) -> Result<Vec<String>> {
        let ep = self.endpoint();
        let url = url(ep, "models");
        let mut req = self.http.get(&url).timeout(Duration::from_secs(10));
        if let Some(key) = self.key(ep) {
            req = req.bearer_auth(key);
        }
        let res = check(req.send().await.map_err(|source| Error::Connect { url, source })?).await?;
        let body: ModelList = res.json().await.map_err(protocol)?;
        Ok(body.data.into_iter().map(|m| m.id).collect())
    }

    fn key(&self, ep: &Endpoint) -> Option<String> {
        let keys = ep.keys();
        (!keys.is_empty()).then(|| keys[key_cursor(&ep.base_url) % keys.len()].clone())
    }

    async fn post_chat(&self, ep: &Endpoint, key: Option<&str>, messages: &[Message], tools: &[ToolSpec], stream: bool) -> Result<reqwest::Response> {
        let url = url(ep, "chat/completions");
        let messages: Vec<serde_json::Value> = messages.iter().map(wire).collect();
        let body = ChatRequest { model: &ep.model, messages: &messages, tools, stream };
        let mut req = self.http.post(&url).json(&body);
        if let Some(key) = key {
            req = req.bearer_auth(key);
        }
        let secs = self.header_timeout.as_secs();
        match tokio::time::timeout(self.header_timeout, req.send()).await {
            Err(_) => Err(Error::Timeout { url, secs }),
            Ok(sent) => check(sent.map_err(|source| Error::Connect { url, source })?).await,
        }
    }
}

fn url(ep: &Endpoint, path: &str) -> String {
    format!("{}/{path}", ep.base_url.trim_end_matches('/'))
}

/// Server-Sent Events as non-empty deltas until `[DONE]`.
fn events(res: reqwest::Response) -> DeltaStream {
        let events = res
            .bytes_stream()
            .eventsource()
            .take_while(|ev| std::future::ready(!matches!(ev, Ok(e) if e.data.trim() == "[DONE]")))
            .flat_map(|ev| {
                let deltas = match ev {
                    Ok(e) => parse_chunk(&e.data),
                    Err(e) => vec![Err(Error::Protocol(e.to_string()))],
                };
                stream::iter(deltas)
            });
        events.boxed()
}

/// Turn a non-2xx response into an error carrying the server's own message.
async fn check(res: reqwest::Response) -> Result<reqwest::Response> {
    let status = res.status();
    if status.is_success() {
        return Ok(res);
    }
    let text = res.text().await.unwrap_or_default();
    let message = serde_json::from_str::<ErrorBody>(&text)
        .map(|b| match b.error {
            ErrorDetail::Object { message } | ErrorDetail::Text(message) => message,
        })
        .unwrap_or_else(|_| if text.is_empty() { status.to_string() } else { text });
    Err(Error::Http { status: status.as_u16(), message })
}

fn parse_chunk(data: &str) -> Vec<Result<Delta>> {
    let chunk: Chunk = match serde_json::from_str(data) {
        Ok(c) => c,
        Err(e) => return vec![Err(Error::Protocol(format!("{e}: {data}")))],
    };
    let Some(delta) = chunk.choices.into_iter().next().map(|c| c.delta) else {
        return vec![]; // usage-only or keep-alive chunk
    };
    let reasoning = delta.reasoning_content.filter(|s| !s.is_empty()).map(Delta::Reasoning);
    let content = delta.content.filter(|s| !s.is_empty()).map(Delta::Content);
    let calls = delta.tool_calls.into_iter().flatten().map(Delta::ToolCall);
    reasoning.into_iter().chain(content).chain(calls).map(Ok).collect()
}

fn protocol(e: reqwest::Error) -> Error {
    Error::Protocol(e.to_string())
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [serde_json::Value],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    tools: &'a [ToolSpec],
    stream: bool,
}

#[derive(Deserialize)]
struct Completion {
    choices: Vec<CompletionChoice>,
}

#[derive(Deserialize)]
struct CompletionChoice {
    message: CompletionMessage,
}

#[derive(Deserialize)]
struct CompletionMessage {
    content: Option<String>,
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<ChunkChoice>,
}

#[derive(Deserialize)]
struct ChunkChoice {
    #[serde(default)]
    delta: ChunkDelta,
}

#[derive(Deserialize, Default)]
struct ChunkDelta {
    content: Option<String>,
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<ToolCallDelta>>,
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<ModelEntry>,
}

#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

/// OpenAI sends `{"error": {"message": ...}}`; Ollama and others send `{"error": "..."}`.
#[derive(Deserialize)]
#[serde(untagged)]
enum ErrorDetail {
    Object { message: String },
    Text(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_become_content_parts() {
        let plain = wire(&Message::user("hi"));
        assert_eq!(plain, serde_json::json!({ "role": "user", "content": "hi" }));

        let m = Message::user_with_images("what is this?", vec!["data:image/png;base64,AAAA".into()]);
        assert_eq!(
            wire(&m),
            serde_json::json!({ "role": "user", "content": [
                { "type": "text", "text": "what is this?" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } },
            ]})
        );
        let only = wire(&Message::user_with_images("", vec!["data:image/gif;base64,R0".into()]));
        assert_eq!(only["content"].as_array().unwrap().len(), 1);
        // Saved history keeps the images field so it round-trips.
        let back: Message = serde_json::from_value(serde_json::to_value(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn data_urls_sniff_the_format() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A];
        assert_eq!(image_data_url(&png).unwrap(), "data:image/png;base64,iVBORw0K");
        assert!(image_data_url(&[0xFF, 0xD8, 0xFF, 0xE0]).unwrap().starts_with("data:image/jpeg;"));
        assert!(image_data_url(b"%PDF-1.7").is_err());
    }
}
