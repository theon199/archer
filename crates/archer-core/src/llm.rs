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
}

/// Where to send requests. `base_url` includes the version prefix,
/// e.g. `http://dgx:8080/v1`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Endpoint {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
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
        Self { role, content: content.into(), tool_calls: vec![], tool_call_id: None }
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
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self { tool_call_id: Some(tool_call_id.into()), ..Self::plain(Role::Tool, content) }
    }
}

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

#[derive(Clone)]
pub struct ChatClient {
    http: reqwest::Client,
    endpoint: Endpoint,
}

impl ChatClient {
    pub fn new(endpoint: Endpoint) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("HTTP client builds with static config");
        Self { http, endpoint }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Full reply in one response.
    pub async fn complete(&self, messages: &[Message]) -> Result<String> {
        let res = self.post_chat(messages, &[], false).await?;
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
        let res = self.post_chat(messages, tools, true).await?;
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
        Ok(events.boxed())
    }

    /// Model ids the server offers. Also serves as a reachability/auth check.
    pub async fn list_models(&self) -> Result<Vec<String>> {
        let url = self.url("models");
        let req = self.authorize(self.http.get(&url)).timeout(Duration::from_secs(10));
        let res = check(req.send().await.map_err(|source| Error::Connect { url, source })?).await?;
        let body: ModelList = res.json().await.map_err(protocol)?;
        Ok(body.data.into_iter().map(|m| m.id).collect())
    }

    async fn post_chat(&self, messages: &[Message], tools: &[ToolSpec], stream: bool) -> Result<reqwest::Response> {
        let url = self.url("chat/completions");
        let body = ChatRequest { model: &self.endpoint.model, messages, tools, stream };
        let req = self.authorize(self.http.post(&url)).json(&body);
        check(req.send().await.map_err(|source| Error::Connect { url, source })?).await
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.endpoint.base_url.trim_end_matches('/'))
    }

    fn authorize(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.endpoint.api_key.as_deref().map(str::trim) {
            Some(key) if !key.is_empty() => req.bearer_auth(key),
            _ => req,
        }
    }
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
    messages: &'a [Message],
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
