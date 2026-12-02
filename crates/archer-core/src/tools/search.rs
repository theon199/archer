//! `web_search` as a cascade: an ordered list of backends tried in turn until
//! one returns results. Keyless HTML engines work out of the box; a
//! self-hosted SearXNG, the Brave Search API and Tavily join when configured;
//! the local browser is the last resort when the engines block plain requests.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use futures_util::FutureExt;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::browser::{Browser, BrowserSettings};
use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

/// Backend ids in the default order (Settings can reorder or drop them).
pub const BACKENDS: &[(&str, &str)] = &[
    ("searxng", "SearXNG (your own instance)"),
    ("brave", "Brave Search API (key)"),
    ("tavily", "Tavily (key)"),
    ("bing", "Bing (no key)"),
    ("duckduckgo", "DuckDuckGo (no key)"),
    ("mojeek", "Mojeek (no key)"),
    ("browser", "Local browser (renders a search page in Chrome when the others are blocked)"),
];

/// Engines block obvious bots, so the HTML backends send an ordinary browser's user agent.
const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

pub enum Backend {
    Searxng { base_url: String },
    Brave { key: String, endpoint: String },
    Tavily { key: String, endpoint: String },
    Bing { endpoint: String },
    DuckDuckGo { endpoint: String },
    Mojeek { endpoint: String },
    Browser { browser: Arc<Browser>, settings: BrowserSettings },
}

pub const TAVILY_URL: &str = "https://api.tavily.com/search";
pub const BRAVE_URL: &str = "https://api.search.brave.com/res/v1/web/search";
pub const BING_URL: &str = "https://www.bing.com/search";
pub const DDG_URL: &str = "https://html.duckduckgo.com/html/";
pub const MOJEEK_URL: &str = "https://www.mojeek.com/search";

/// What the cascade can use: keys and URLs from Settings and the keychain.
#[derive(Default, Clone)]
pub struct Available {
    pub searxng_url: String,
    pub brave_key: Option<String>,
    pub tavily_key: Option<String>,
    pub browser: Option<(Arc<Browser>, BrowserSettings)>,
}

/// The configured backends in `order`, skipping the ones that are not set up.
pub fn backends(order: &[String], a: &Available) -> Vec<Backend> {
    order
        .iter()
        .filter_map(|id| match id.as_str() {
            "searxng" if !a.searxng_url.is_empty() => Some(Backend::Searxng { base_url: a.searxng_url.trim_end_matches('/').into() }),
            "brave" => a.brave_key.clone().map(|key| Backend::Brave { key, endpoint: BRAVE_URL.into() }),
            "tavily" => a.tavily_key.clone().map(|key| Backend::Tavily { key, endpoint: TAVILY_URL.into() }),
            "bing" => Some(Backend::Bing { endpoint: BING_URL.into() }),
            "duckduckgo" => Some(Backend::DuckDuckGo { endpoint: DDG_URL.into() }),
            "mojeek" => Some(Backend::Mojeek { endpoint: MOJEEK_URL.into() }),
            "browser" => a.browser.clone().map(|(browser, settings)| Backend::Browser { browser, settings }),
            _ => None,
        })
        .collect()
}

impl Backend {
    pub fn name(&self) -> &'static str {
        match self {
            Backend::Searxng { .. } => "SearXNG",
            Backend::Brave { .. } => "Brave Search",
            Backend::Tavily { .. } => "Tavily",
            Backend::Bing { .. } => "Bing",
            Backend::DuckDuckGo { .. } => "DuckDuckGo",
            Backend::Mojeek { .. } => "Mojeek",
            Backend::Browser { .. } => "local browser",
        }
    }

    async fn search(&self, client: &reqwest::Client, query: &str, max: usize) -> Result<Vec<Hit>, String> {
        let hits = match self {
            Backend::Searxng { base_url } => {
                let v: Value = json_get(client.get(format!("{base_url}/search")).query(&[("q", query), ("format", "json")])).await?;
                parse_results(&v, "/results", "title", "url", "content")
            }
            Backend::Brave { key, endpoint } => {
                let req = client.get(endpoint).query(&[("q", query), ("count", &max.to_string())]).header("X-Subscription-Token", key).header("Accept", "application/json");
                parse_results(&json_get(req).await?, "/web/results", "title", "url", "description")
            }
            Backend::Tavily { key, endpoint } => {
                let req = client.post(endpoint).bearer_auth(key).json(&json!({ "query": query, "max_results": max }));
                parse_results(&json_get(req).await?, "/results", "title", "url", "content")
            }
            Backend::Bing { endpoint } => parse_bing(&html_get(client.get(endpoint).query(&[("q", query), ("setlang", "en")])).await?),
            Backend::DuckDuckGo { endpoint } => parse_ddg(&html_get(client.post(endpoint).form(&[("q", query)])).await?)?,
            Backend::Mojeek { endpoint } => parse_mojeek(&html_get(client.get(endpoint).query(&[("q", query)])).await?),
            Backend::Browser { browser, settings } => {
                let q: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
                let page = browser.render(settings, &format!("{DDG_URL}?q={q}")).await?;
                match parse_ddg(&page.html) {
                    Ok(h) if !h.is_empty() => h,
                    _ => parse_bing(&browser.render(settings, &format!("{BING_URL}?q={q}&setlang=en")).await?.html),
                }
            }
        };
        Ok(hits.into_iter().take(max).collect())
    }
}

async fn json_get(req: reqwest::RequestBuilder) -> Result<Value, String> {
    let res = req.send().await.map_err(|e| e.to_string())?;
    let status = res.status();
    if !status.is_success() {
        return Err(format!("answered {status}"));
    }
    res.json().await.map_err(|e| format!("unexpected answer: {e}"))
}

async fn html_get(req: reqwest::RequestBuilder) -> Result<String, String> {
    let res = req.header("User-Agent", UA).header("Accept-Language", "en-US,en;q=0.9").send().await.map_err(|e| e.to_string())?;
    let status = res.status();
    if !status.is_success() || status.as_u16() == 202 {
        return Err(format!("answered {status} (probably a bot check)"));
    }
    res.text().await.map_err(|e| e.to_string())
}

fn parse_results(v: &Value, list: &str, title: &str, url: &str, snippet: &str) -> Vec<Hit> {
    let s = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_string();
    v.pointer(list)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|r| Hit { title: s(r, title), url: s(r, url), snippet: clean(&s(r, snippet)) })
        .filter(|h| h.url.starts_with("http"))
        .collect()
}

fn re(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("static pattern")
}

/// Tags removed and the common entities decoded.
pub fn clean(fragment: &str) -> String {
    static TAGS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let text = TAGS.get_or_init(|| re(r"(?s)<[^>]*>")).replace_all(fragment, "");
    let mut out = text.replace("&nbsp;", " ").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&lt;", "<").replace("&gt;", ">");
    out = re(r"&#(\d+);").replace_all(&out, |c: &regex::Captures| c[1].parse::<u32>().ok().and_then(char::from_u32).map(String::from).unwrap_or_default()).into_owned();
    out = out.replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn attr(tag: &str, name: &str) -> Option<String> {
    re(&format!(r#"\b{name}="([^"]*)""#)).captures(tag).map(|c| c[1].replace("&amp;", "&"))
}

/// Bing wraps result links in `bing.com/ck/a?...&u=a1<base64url>`.
fn bing_target(href: &str) -> String {
    if let Some(u) = url::Url::parse(href).ok().filter(|u| u.path() == "/ck/a").and_then(|u| u.query_pairs().find(|(k, _)| k == "u").map(|(_, v)| v.into_owned())) {
        let b64 = u.strip_prefix("a1").unwrap_or(&u);
        if let Some(s) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(b64.trim_end_matches('=')).ok().and_then(|b| String::from_utf8(b).ok()) {
            return s;
        }
    }
    href.to_string()
}

pub fn parse_bing(html: &str) -> Vec<Hit> {
    let (block, link, snip) = (re(r#"(?s)<li class="b_algo".*?</li>"#), re(r#"(?s)<h2[^>]*>\s*(<a[^>]*>)(.*?)</a>"#), re(r#"(?s)<p[^>]*class="[^"]*b_lineclamp[^"]*"[^>]*>(.*?)</p>"#));
    block
        .find_iter(html)
        .filter_map(|b| {
            let b = b.as_str();
            let c = link.captures(b)?;
            let url = bing_target(&attr(&c[1], "href")?);
            Some(Hit { title: clean(&c[2]), url, snippet: snip.captures(b).map(|s| clean(&s[1])).unwrap_or_default() })
        })
        .filter(|h| h.url.starts_with("http"))
        .collect()
}

/// DuckDuckGo's HTML page; its links go through `/l/?uddg=<target>`.
pub fn parse_ddg(html: &str) -> Result<Vec<Hit>, String> {
    if html.contains("anomaly-modal") || html.contains("anomaly.js") {
        return Err("showed a bot check".into());
    }
    let (link, snip) = (re(r#"(?s)(<a[^>]*class="result__a"[^>]*>)(.*?)</a>"#), re(r#"(?s)class="result__snippet"[^>]*>(.*?)</a>"#));
    let snippets: Vec<String> = snip.captures_iter(html).map(|c| clean(&c[1])).collect();
    Ok(link
        .captures_iter(html)
        .enumerate()
        .filter_map(|(i, c)| {
            let href = attr(&c[1], "href")?;
            let full = if href.starts_with("//") { format!("https:{href}") } else { href };
            let url = url::Url::parse(&full).ok().and_then(|u| u.query_pairs().find(|(k, _)| k == "uddg").map(|(_, v)| v.into_owned())).unwrap_or(full);
            Some(Hit { title: clean(&c[2]), url, snippet: snippets.get(i).cloned().unwrap_or_default() })
        })
        .filter(|h| h.url.starts_with("http") && !h.url.contains("duckduckgo.com/y.js"))
        .collect())
}

pub fn parse_mojeek(html: &str) -> Vec<Hit> {
    let (link, snip) = (re(r#"(?s)(<a[^>]*class="title"[^>]*>)(.*?)</a>"#), re(r#"(?s)<p class="s">(.*?)</p>"#));
    let snippets: Vec<String> = snip.captures_iter(html).map(|c| clean(&c[1])).collect();
    link.captures_iter(html)
        .enumerate()
        .filter_map(|(i, c)| Some(Hit { title: clean(&c[2]), url: attr(&c[1], "href")?, snippet: snippets.get(i).cloned().unwrap_or_default() }))
        .filter(|h| h.url.starts_with("http"))
        .collect()
}

/// The `web_search` tool: tries each backend until one returns results.
pub struct WebSearch {
    pub backends: Vec<Backend>,
}

impl WebSearch {
    pub async fn run(&self, query: &str, max: usize) -> ToolResult {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(12)).build().map_err(|e| e.to_string())?;
        let mut failed = Vec::new();
        for b in &self.backends {
            match b.search(&client, query, max).await {
                Ok(hits) if !hits.is_empty() => {
                    let mut seen = std::collections::HashSet::new();
                    let list: Vec<String> = hits
                        .iter()
                        .filter(|h| seen.insert(h.url.trim_end_matches('/').to_string()))
                        .enumerate()
                        .map(|(i, h)| format!("[{}] {}\n{}\n{}", i + 1, h.title, h.url, h.snippet).trim_end().to_string())
                        .collect();
                    let note = if failed.is_empty() { String::new() } else { format!(" (after {} failed)", failed.join("; ")) };
                    return Ok(format!("Results from {}{note}:\n\n{}", b.name(), list.join("\n\n")));
                }
                Ok(_) => failed.push(format!("{}: no results", b.name())),
                Err(e) => failed.push(format!("{}: {e}", b.name())),
            }
        }
        if self.backends.is_empty() {
            return Err("no search backends are on; turn some on in Settings > Web search".into());
        }
        Err(format!(
            "every search backend failed ({}). Try again later, run a SearXNG instance, add a Brave or Tavily key, or turn on the browser tools for the local browser fallback.",
            failed.join("; ")
        ))
    }
}

impl Tool for WebSearch {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "web_search",
            "Search the web. Returns numbered results with URLs; cite the URLs you rely on, and use web_fetch to read a page.",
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
            let query = arg(&args, "query")?.trim();
            if query.is_empty() {
                return Err("query is empty".into());
            }
            let max = args.get("max_results").and_then(Value::as_u64).unwrap_or(5).clamp(1, 10) as usize;
            self.run(query, max).await
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const BING: &str = r#"<ol><li class="b_algo" data-id><h2><a target="_blank" href="https://www.bing.com/ck/a?!&amp;&amp;p=abc&amp;u=a1aHR0cHM6Ly9ydXN0LWxhbmcub3JnLw&amp;ntb=1" h="ID=SERP"><strong>Rust</strong> Programming Language</a></h2><div><p class="b_lineclamp2" data-x="">A language empowering everyone &amp; more.</p></div></li></ol>"#;
    const DDG: &str = r#"<div class="result"><h2><a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdoc.rust-lang.org%2Fbook%2F&amp;rut=x">The Rust <b>Book</b></a></h2><a class="result__snippet" href="x">Learn Rust&#39;s basics.</a></div>"#;
    const MOJEEK: &str = r#"<ul><li><h2><a class="title" href="https://www.rust-lang.org/">Rust</a></h2><p class="s">Fast &amp; safe.</p></li></ul>"#;

    #[test]
    fn engine_pages_parse() {
        assert_eq!(parse_bing(BING), [Hit { title: "Rust Programming Language".into(), url: "https://rust-lang.org/".into(), snippet: "A language empowering everyone & more.".into() }]);
        assert_eq!(parse_ddg(DDG).unwrap(), [Hit { title: "The Rust Book".into(), url: "https://doc.rust-lang.org/book/".into(), snippet: "Learn Rust's basics.".into() }]);
        assert!(parse_ddg("<div id=\"anomaly-modal\"></div>").is_err(), "bot check is a failure, not zero results");
        assert_eq!(parse_mojeek(MOJEEK)[0].snippet, "Fast & safe.");
    }

    #[tokio::test]
    async fn cascade_falls_through_blocked_engines_and_says_so() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(202).set_body_string("<div id=\"anomaly-modal\">")).mount(&server).await;
        Mock::given(method("GET")).and(wiremock::matchers::path("/m")).and(query_param("q", "rust")).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        let s = WebSearch {
            backends: vec![
                Backend::DuckDuckGo { endpoint: server.uri() },
                Backend::Mojeek { endpoint: format!("{}/m", server.uri()) },
                Backend::Bing { endpoint: format!("{}/b", server.uri()) },
            ],
        };
        Mock::given(method("GET")).and(wiremock::matchers::path("/b")).respond_with(ResponseTemplate::new(200).set_body_string(BING)).mount(&server).await;
        let out = s.run("rust", 5).await.unwrap();
        assert!(out.starts_with("Results from Bing (after DuckDuckGo: answered 202"), "{out}");
        assert!(out.contains("Mojeek: answered 403"), "{out}");
        assert!(out.contains("[1] Rust Programming Language\nhttps://rust-lang.org/"), "{out}");
    }

    #[tokio::test]
    async fn api_backends_send_their_keys() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(header("x-subscription-token", "brave-k"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"web": {"results": [{"title": "B", "url": "https://b.example", "description": "<strong>d</strong>"}]}})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(header("authorization", "Bearer tvly"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [{"title": "T", "url": "https://t.example", "content": "c"}]})))
            .mount(&server)
            .await;
        let brave = WebSearch { backends: vec![Backend::Brave { key: "brave-k".into(), endpoint: server.uri() }] };
        assert_eq!(brave.run("q", 3).await.unwrap(), "Results from Brave Search:\n\n[1] B\nhttps://b.example\nd");
        let tavily = WebSearch { backends: vec![Backend::Tavily { key: "tvly".into(), endpoint: server.uri() }] };
        assert!(tavily.run("q", 3).await.unwrap().contains("[1] T\nhttps://t.example\nc"));
    }

    #[tokio::test]
    #[ignore = "talks to the real search engines"]
    async fn live_keyless_cascade() {
        let order: Vec<String> = ["duckduckgo", "mojeek", "bing"].map(String::from).into();
        let out = WebSearch { backends: backends(&order, &Available::default()) }.run("rust programming language", 3).await;
        println!("{out:?}");
        assert!(out.unwrap().contains("[1]"));
    }

    #[test]
    fn unconfigured_backends_are_skipped() {
        let order: Vec<String> = BACKENDS.iter().map(|(id, _)| id.to_string()).collect();
        let names: Vec<_> = backends(&order, &Available::default()).iter().map(Backend::name).collect();
        assert_eq!(names, ["Bing", "DuckDuckGo", "Mojeek"], "keyless engines only, no keys sent anywhere");
        let a = Available { searxng_url: "http://nas:8888/".into(), tavily_key: Some("k".into()), ..Available::default() };
        assert_eq!(backends(&order, &a)[0].name(), "SearXNG");
        assert_eq!(backends(&["mojeek".into(), "bing".into()], &a).iter().map(Backend::name).collect::<Vec<_>>(), ["Mojeek", "Bing"]);
    }
}
