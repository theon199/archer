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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: String,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self { role: Role::System, content: content.into() }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self { role: Role::User, content: content.into() }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self { role: Role::Assistant, content: content.into() }
    }
}

/// One streamed fragment. Reasoning models (DeepSeek R1, Qwen3 thinking)
/// send their thinking as `reasoning_content`, separate from the answer.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "text", rename_all = "lowercase")]
pub enum Delta {
    Content(String),
    Reasoning(String),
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
        let res = self.post_chat(messages, false).await?;
        let body: Completion = res.json().await.map_err(protocol)?;
        body.choices
            .into_iter()
            .next()
            .map(|c| c.message.content.unwrap_or_default())
            .ok_or_else(|| Error::Protocol("response had no choices".into()))
    }

    /// Reply as Server-Sent Events, yielding non-empty deltas until `[DONE]`.
    pub async fn stream(&self, messages: &[Message]) -> Result<DeltaStream> {
        let res = self.post_chat(messages, true).await?;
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

    async fn post_chat(&self, messages: &[Message], stream: bool) -> Result<reqwest::Response> {
        let url = self.url("chat/completions");
        let body = ChatRequest { model: &self.endpoint.model, messages, stream };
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
    reasoning.into_iter().chain(content).map(Ok).collect()
}

fn protocol(e: reqwest::Error) -> Error {
    Error::Protocol(e.to_string())
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [Message],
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
