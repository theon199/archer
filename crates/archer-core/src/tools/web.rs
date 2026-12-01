//! Fetch a public web page as plain text.
//!
//! Only public addresses are allowed, so a prompt-injected model can't reach
//! localhost, the LAN or the tailnet. The resolved address is pinned for the
//! request and redirects are not followed automatically (each hop is checked).

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::{FutureExt, StreamExt};
use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, LOCATION};
use serde_json::{Value, json};

use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

pub struct WebFetch;

impl Tool for WebFetch {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "web_fetch",
            "Download a public http(s) page and return its text. Redirects are reported, not followed.",
            json!({
                "type": "object",
                "properties": { "url": { "type": "string" } },
                "required": ["url"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move { fetch(arg(&args, "url")?).await }.boxed()
    }
}

pub async fn fetch(raw: &str) -> ToolResult {
    let url = Url::parse(raw.trim()).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("only http and https URLs are allowed".into());
    }
    let addr = public_addr(&url).await?;

    let mut client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("Archer/", env!("CARGO_PKG_VERSION")));
    if let Some(url::Host::Domain(domain)) = url.host() {
        client = client.resolve(domain, addr);
    }
    let res = client.build().map_err(|e| e.to_string())?.get(url.clone()).send().await.map_err(|e| e.to_string())?;

    let status = res.status();
    if status.is_redirection() {
        let to = res.headers().get(LOCATION).and_then(|v| v.to_str().ok()).unwrap_or("");
        let to = url.join(to).map(String::from).unwrap_or_else(|_| to.to_string());
        return Ok(format!("{status}: redirected to {to}. Call web_fetch with that URL to follow it."));
    }
    if !status.is_success() {
        return Err(format!("{url} returned {status}"));
    }
    let content_type = res.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();

    let mut body = Vec::new();
    let mut chunks = res.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        body.extend_from_slice(&chunk.map_err(|e| e.to_string())?);
        if body.len() > MAX_BODY_BYTES {
            body.truncate(MAX_BODY_BYTES);
            break;
        }
    }

    if content_type.contains("html") || content_type.is_empty() {
        html2text::from_read(&body[..], 100).map_err(|e| format!("could not read page: {e}"))
    } else if content_type.starts_with("text/") || content_type.contains("json") || content_type.contains("xml") {
        Ok(String::from_utf8_lossy(&body).into_owned())
    } else {
        Err(format!("unsupported content type: {content_type}"))
    }
}

pub const TAVILY_URL: &str = "https://api.tavily.com/search";

/// Web search through Tavily. Results carry URLs so the model can cite them.
pub struct WebSearch {
    pub api_key: String,
    /// [`TAVILY_URL`] outside tests.
    pub endpoint: String,
}

#[derive(serde::Deserialize)]
struct SearchResponse {
    #[serde(default)]
    results: Vec<SearchHit>,
}

#[derive(serde::Deserialize)]
struct SearchHit {
    title: String,
    url: String,
    #[serde(default)]
    content: String,
}

impl Tool for WebSearch {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "web_search",
            "Search the web. Returns numbered results with URLs; cite the URLs you rely on.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 10 }
                },
                "required": ["query"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let query = arg(&args, "query")?;
            let max = args.get("max_results").and_then(Value::as_u64).unwrap_or(5).clamp(1, 10);
            let res = reqwest::Client::new()
                .post(&self.endpoint)
                .bearer_auth(&self.api_key)
                .timeout(Duration::from_secs(30))
                .json(&json!({ "query": query, "max_results": max }))
                .send()
                .await
                .map_err(|e| format!("search request failed: {e}"))?;
            let status = res.status();
            if !status.is_success() {
                let body = res.text().await.unwrap_or_default();
                return Err(format!("search failed ({status}): {}", body.chars().take(300).collect::<String>()));
            }
            let body: SearchResponse = res.json().await.map_err(|e| format!("unexpected search response: {e}"))?;
            if body.results.is_empty() {
                return Ok(format!("No results for \"{query}\"."));
            }
            Ok(body
                .results
                .iter()
                .enumerate()
                .map(|(i, h)| format!("[{}] {}\n{}\n{}", i + 1, h.title, h.url, h.content.trim()))
                .collect::<Vec<_>>()
                .join("\n\n"))
        }
        .boxed()
    }
}

/// Resolves the host and fails unless every address is public.
async fn public_addr(url: &Url) -> Result<SocketAddr, String> {
    let port = url.port_or_known_default().unwrap_or(80);
    let addrs: Vec<SocketAddr> = match url.host() {
        Some(url::Host::Ipv4(ip)) => vec![SocketAddr::new(ip.into(), port)],
        Some(url::Host::Ipv6(ip)) => vec![SocketAddr::new(ip.into(), port)],
        Some(url::Host::Domain(d)) => tokio::net::lookup_host((d, port))
            .await
            .map_err(|e| format!("could not resolve {d}: {e}"))?
            .collect(),
        None => return Err("URL has no host".into()),
    };
    match addrs.first() {
        None => Err("host did not resolve".into()),
        Some(_) if addrs.iter().any(|a| !is_public(a.ip())) => {
            Err("that address is local or private; only public sites can be fetched".into())
        }
        Some(a) => Ok(*a),
    }
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || a == 0
                || (a == 100 && (64..128).contains(&b)) // CGNAT, includes Tailscale
                || (a == 198 && (b == 18 || b == 19))) // benchmarking
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(v4.into());
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00 // unique local
                || (first & 0xffc0) == 0xfe80) // link local
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_ips_pass() {
        for ip in ["127.0.0.1", "10.1.2.3", "192.168.0.1", "172.16.5.5", "100.101.1.1", "169.254.1.1", "0.0.0.0", "::1", "fd00::1", "fe80::1", "::ffff:127.0.0.1"] {
            assert!(!is_public(ip.parse().unwrap()), "{ip} should be blocked");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "2606:4700::1111"] {
            assert!(is_public(ip.parse().unwrap()), "{ip} should pass");
        }
    }

    #[tokio::test]
    async fn search_formats_numbered_results_with_urls() {
        use wiremock::matchers::{header, method};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer tvly-test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [{"title": "Rust", "url": "https://rust-lang.org", "content": " A language. "}]
            })))
            .mount(&server)
            .await;
        let tool = WebSearch { api_key: "tvly-test".into(), endpoint: server.uri() };
        let out = tool.call(json!({"query": "rust"})).await.unwrap();
        assert_eq!(out, "[1] Rust\nhttps://rust-lang.org\nA language.");
    }

    #[tokio::test]
    async fn local_urls_are_refused_before_any_request() {
        for url in ["http://localhost:8080/", "http://127.0.0.1/", "http://[::1]/", "file:///etc/passwd"] {
            assert!(fetch(url).await.is_err(), "{url} should be refused");
        }
    }
}
