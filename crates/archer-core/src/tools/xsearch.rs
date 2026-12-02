//! `x_search`: searches posts on X through xAI's Responses API and its
//! server-side `x_search` tool. Offered only when the owner saved an xAI key.

use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

pub const XAI_URL: &str = "https://api.x.ai/v1/responses";

pub struct XSearch {
    pub api_key: String,
    pub model: String,
    /// [`XAI_URL`] outside tests.
    pub endpoint: String,
}

/// The request body for one search.
pub fn request_body(model: &str, query: &str, args: &Value) -> Value {
    let mut tool = json!({ "type": "x_search" });
    for (from, to) in [("from_date", "from_date"), ("to_date", "to_date"), ("handles", "allowed_x_handles")] {
        if let Some(v) = args.get(from).filter(|v| !v.is_null()) {
            tool[to] = v.clone();
        }
    }
    json!({
        "model": model,
        "input": [{ "role": "user", "content": format!("Search X for: {query}\nSummarize what the posts say and cite the post URLs.") }],
        "tools": [tool],
    })
}

/// Answer text plus every cited URL, numbered like `web_search` results.
pub fn format_response(body: &Value) -> String {
    let mut text = String::new();
    let mut urls: Vec<String> = Vec::new();
    let mut add = |u: &str| {
        if !u.is_empty() && !urls.iter().any(|x| x == u) {
            urls.push(u.to_string());
        }
    };
    for item in body.get("output").and_then(Value::as_array).into_iter().flatten() {
        for part in item.get("content").and_then(Value::as_array).into_iter().flatten() {
            if let Some(t) = part.get("text").and_then(Value::as_str) {
                text.push_str(t);
            }
            for a in part.get("annotations").and_then(Value::as_array).into_iter().flatten() {
                add(a.get("url").and_then(Value::as_str).unwrap_or_default());
            }
        }
    }
    if text.is_empty() {
        text = body.get("output_text").and_then(Value::as_str).unwrap_or_default().to_string();
    }
    for c in body.get("citations").and_then(Value::as_array).into_iter().flatten() {
        add(c.as_str().or_else(|| c.get("url").and_then(Value::as_str)).unwrap_or_default());
    }
    let mut out = text.trim().to_string();
    if out.is_empty() {
        out = "No answer came back from X search.".into();
    }
    if !urls.is_empty() {
        out.push_str("\n\nSources:\n");
        out.push_str(&urls.iter().enumerate().map(|(i, u)| format!("[{}] {u}", i + 1)).collect::<Vec<_>>().join("\n"));
    }
    out
}

impl Tool for XSearch {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "x_search",
            "Search recent posts on X (Twitter) through xAI. Returns a summary with numbered post URLs; cite the ones you use.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "handles": { "type": "array", "items": { "type": "string" }, "description": "Only posts from these handles" },
                    "from_date": { "type": "string", "description": "YYYY-MM-DD" },
                    "to_date": { "type": "string", "description": "YYYY-MM-DD" }
                },
                "required": ["query"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let query = arg(&args, "query")?;
            let res = reqwest::Client::new()
                .post(&self.endpoint)
                .bearer_auth(&self.api_key)
                .timeout(Duration::from_secs(120))
                .json(&request_body(&self.model, query, &args))
                .send()
                .await
                .map_err(|e| format!("X search request failed: {e}"))?;
            let status = res.status();
            if !status.is_success() {
                let body = res.text().await.unwrap_or_default();
                return Err(format!("X search failed ({status}): {}", body.chars().take(300).collect::<String>()));
            }
            let body: Value = res.json().await.map_err(|e| format!("unexpected X search response: {e}"))?;
            Ok(format_response(&body))
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_partial_json, header, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn sends_the_x_search_tool_and_numbers_citations() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer xai-test"))
            .and(body_partial_json(json!({ "model": "grok-4.5", "tools": [{ "type": "x_search", "allowed_x_handles": ["rustlang"] }] })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "output": [
                    { "type": "x_search_call" },
                    { "type": "message", "content": [{ "type": "output_text", "text": "Rust 2.0 is trending.",
                        "annotations": [{ "type": "url_citation", "url": "https://x.com/rustlang/status/1" }] }] }
                ],
                "citations": ["https://x.com/rustlang/status/1", "https://x.com/a/status/2"]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let tool = XSearch { api_key: "xai-test".into(), model: "grok-4.5".into(), endpoint: server.uri() };
        let out = tool.call(json!({ "query": "rust", "handles": ["rustlang"] })).await.unwrap();
        assert_eq!(out, "Rust 2.0 is trending.\n\nSources:\n[1] https://x.com/rustlang/status/1\n[2] https://x.com/a/status/2");
    }

    #[test]
    fn body_leaves_out_unset_filters() {
        let b = request_body("m", "q", &json!({}));
        assert_eq!(b["tools"], json!([{ "type": "x_search" }]));
    }
}
