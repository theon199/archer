//! `web_search` as a cascade: an ordered list of backends tried in turn until
//! two return results. First come the free public search endpoints of
//! Parallel and Exa (real indexes with long excerpts, the same keyless path
//! oh-my-pi uses), then keyless HTML engines; a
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
    ("parallel", "Parallel (no key, free public endpoint)"),
    ("exa", "Exa (no key, free public endpoint)"),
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
    /// When the engine says the page was published ("3 days ago", "Nov 19, 2026").
    pub date: Option<String>,
}

/// How recent results must be: `day`, `week`, `month` or `year` (from the tool's `freshness`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fresh {
    Day,
    Week,
    Month,
    Year,
}

impl Fresh {
    pub fn parse(s: &str) -> Option<Fresh> {
        match s {
            "day" => Some(Fresh::Day),
            "week" => Some(Fresh::Week),
            "month" => Some(Fresh::Month),
            "year" => Some(Fresh::Year),
            _ => None,
        }
    }
    fn word(self) -> &'static str {
        match self {
            Fresh::Day => "day",
            Fresh::Week => "week",
            Fresh::Month => "month",
            Fresh::Year => "year",
        }
    }
    /// The first day still inside the window, as `YYYY-MM-DD`.
    fn since(self) -> String {
        let days = match self {
            Fresh::Day => 1,
            Fresh::Week => 7,
            Fresh::Month => 31,
            Fresh::Year => 365,
        };
        (chrono::Utc::now().date_naive() - chrono::Days::new(days)).format("%Y-%m-%d").to_string()
    }
    fn letter(self) -> &'static str {
        &self.word()[..1]
    }
    /// Bing's `filters` value: built-in day/week/month ranges, an explicit day range for a year.
    fn bing(self) -> String {
        match self {
            Fresh::Day => r#"ex1:"ez1""#.into(),
            Fresh::Week => r#"ex1:"ez2""#.into(),
            Fresh::Month => r#"ex1:"ez3""#.into(),
            Fresh::Year => {
                let today = chrono::Utc::now().timestamp() / 86_400;
                format!(r#"ex1:"ez5_{}_{today}""#, today - 365)
            }
        }
    }
}

pub enum Backend {
    Parallel { endpoint: String },
    Exa { endpoint: String },
    Searxng { base_url: String },
    Brave { key: String, endpoint: String },
    Tavily { key: String, endpoint: String },
    Bing { endpoint: String },
    DuckDuckGo { endpoint: String },
    Mojeek { endpoint: String },
    Browser { browser: Arc<Browser>, settings: BrowserSettings },
}

pub const PARALLEL_MCP_URL: &str = "https://search.parallel.ai/mcp";
pub const EXA_MCP_URL: &str = "https://mcp.exa.ai/mcp";
/// Parallel and Exa excerpts run to thousands of characters; this keeps eight results under the tool output cap.
const SNIPPET_CHARS: usize = 1_200;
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
            "parallel" => Some(Backend::Parallel { endpoint: PARALLEL_MCP_URL.into() }),
            "exa" => Some(Backend::Exa { endpoint: EXA_MCP_URL.into() }),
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
            Backend::Parallel { .. } => "Parallel",
            Backend::Exa { .. } => "Exa",
            Backend::Searxng { .. } => "SearXNG",
            Backend::Brave { .. } => "Brave Search",
            Backend::Tavily { .. } => "Tavily",
            Backend::Bing { .. } => "Bing",
            Backend::DuckDuckGo { .. } => "DuckDuckGo",
            Backend::Mojeek { .. } => "Mojeek",
            Backend::Browser { .. } => "local browser",
        }
    }

    async fn search(&self, client: &reqwest::Client, query: &str, max: usize, fresh: Option<Fresh>) -> Result<Vec<Hit>, String> {
        let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
        let hits = match self {
            // Both understand `after:YYYY-MM-DD` in the query text, which is how oh-my-pi passes recency to them.
            Backend::Parallel { endpoint } => {
                let q = fresh.map(|f| format!("{query} after:{}", f.since())).unwrap_or_else(|| query.to_string());
                parse_parallel(&mcp_call(client, endpoint, "web_search", json!({ "objective": query, "search_queries": [q] })).await?)?
            }
            Backend::Exa { endpoint } => {
                let q = fresh.map(|f| format!("{query} after:{}", f.since())).unwrap_or_else(|| query.to_string());
                parse_exa(&mcp_call(client, endpoint, "web_search_exa", json!({ "query": q, "numResults": max })).await?)
            }
            Backend::Searxng { base_url } => {
                let mut q = vec![("q", query.to_string()), ("format", "json".into())];
                q.extend(fresh.map(|f| ("time_range", f.word().into())));
                parse_results(&json_get(client.get(format!("{base_url}/search")).query(&q)).await?, "/results", "title", "url", "content", "publishedDate")
            }
            Backend::Brave { key, endpoint } => {
                let mut q = vec![("q", query.to_string()), ("count", max.to_string())];
                q.extend(fresh.map(|f| ("freshness", format!("p{}", f.letter()))));
                let req = client.get(endpoint).query(&q).header("X-Subscription-Token", key).header("Accept", "application/json");
                parse_results(&json_get(req).await?, "/web/results", "title", "url", "description", "age")
            }
            Backend::Tavily { key, endpoint } => {
                let mut body = json!({ "query": query, "max_results": max });
                if let Some(f) = fresh {
                    body["time_range"] = f.word().into();
                }
                parse_results(&json_get(client.post(endpoint).bearer_auth(key).json(&body)).await?, "/results", "title", "url", "content", "published_date")
            }
            Backend::Bing { endpoint } => {
                let mut q = vec![("q", query.to_string()), ("setlang", "en".into())];
                q.extend(fresh.map(|f| ("filters", f.bing())));
                parse_bing(&html_get(client.get(endpoint).query(&q)).await?)
            }
            Backend::DuckDuckGo { endpoint } => {
                let mut form = vec![("q", query.to_string())];
                form.extend(fresh.map(|f| ("df", f.letter().to_string())));
                parse_ddg(&html_get(client.post(endpoint).form(&form)).await?)?
            }
            // ponytail: Mojeek has no time filter, so `freshness` is ignored here; the dates shown let the model judge.
            Backend::Mojeek { endpoint } => parse_mojeek(&html_get(client.get(endpoint).query(&[("q", query)])).await?),
            Backend::Browser { browser, settings } => {
                let q = enc(query);
                let df = fresh.map(|f| format!("&df={}", f.letter())).unwrap_or_default();
                let page = browser.render(settings, &format!("{DDG_URL}?q={q}{df}")).await?;
                match parse_ddg(&page.html) {
                    Ok(h) if !h.is_empty() => h,
                    _ => {
                        let filters = fresh.map(|f| format!("&filters={}", enc(&f.bing()))).unwrap_or_default();
                        parse_bing(&browser.render(settings, &format!("{BING_URL}?q={q}&setlang=en{filters}")).await?.html)
                    }
                }
            }
        };
        Ok(hits.into_iter().take(max).collect())
    }
}

/// One MCP `tools/call` over streamable HTTP, without a session: both public
/// endpoints answer a lone request. Returns the tool's text content.
async fn mcp_call(client: &reqwest::Client, endpoint: &str, tool: &str, args: Value) -> Result<String, String> {
    let res = client
        .post(endpoint)
        .header("Accept", "application/json, text/event-stream")
        .header("User-Agent", concat!("Archer/", env!("CARGO_PKG_VERSION")))
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": args } }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = res.status();
    if !status.is_success() {
        return Err(if status.as_u16() == 429 { "rate limited (429)".into() } else { format!("answered {status}") });
    }
    let body = res.text().await.map_err(|e| e.to_string())?;
    mcp_text(&body)
}

/// The text of an MCP tool result, from plain JSON or an SSE stream's `data:` lines.
fn mcp_text(body: &str) -> Result<String, String> {
    let message = std::iter::once(body)
        .chain(body.lines().filter_map(|l| l.strip_prefix("data:")))
        .filter_map(|chunk| serde_json::from_str::<Value>(chunk.trim()).ok())
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
        .ok_or("unexpected answer: no MCP result")?;
    if let Some(e) = message.get("error") {
        return Err(e.get("message").and_then(Value::as_str).unwrap_or("MCP error").to_string());
    }
    let result = &message["result"];
    let text: Vec<&str> = result["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect();
    if result["isError"].as_bool() == Some(true) {
        return Err(text.join(" ").trim().to_string());
    }
    Ok(text.join("\n"))
}

/// At most `SNIPPET_CHARS`, cut at a character boundary.
fn cap(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(SNIPPET_CHARS) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_string(),
    }
}

/// Parallel's JSON: `results[]` with `url`, `title`, `publish_date` and `excerpts[]`.
pub fn parse_parallel(text: &str) -> Result<Vec<Hit>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("unexpected answer: {e}"))?;
    Ok(v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let excerpts: Vec<&str> = r["excerpts"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let s = |k: &str| Some(r[k].as_str().unwrap_or_default().trim()).filter(|v| *v != "N/A").unwrap_or_default().to_string();
            Hit { title: s("title"), url: s("url"), snippet: cap(&excerpts.join(" … ")), date: Some(s("publish_date")).filter(|d| !d.is_empty()) }
        })
        .filter(|h| h.url.starts_with("http"))
        .collect())
}

/// Exa's text: blocks of `Title:`, `URL:`, `Published:` lines and `Highlights:` (or `Text:`), split by `---`.
pub fn parse_exa(text: &str) -> Vec<Hit> {
    text.split("\n---\n")
        .filter_map(|block| {
            let field = |k: &str| block.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim().to_string()).filter(|v| !v.is_empty() && v != "N/A");
            let body = ["Highlights:", "Text:"].iter().find_map(|k| block.split_once(k)).map(|(_, b)| b).unwrap_or_default();
            let date = field("Published:").map(|d| d.get(..10).unwrap_or(&d).to_string());
            Some(Hit { title: field("Title:").unwrap_or_default(), url: field("URL:")?, snippet: cap(body), date })
        })
        .filter(|h| h.url.starts_with("http"))
        .collect()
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

fn parse_results(v: &Value, list: &str, title: &str, url: &str, snippet: &str, date: &str) -> Vec<Hit> {
    let s = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_string();
    v.pointer(list)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|r| Hit { title: s(r, title), url: s(r, url), snippet: clean(&s(r, snippet)), date: Some(s(r, date)).filter(|d| !d.is_empty()) })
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
    let mut out = text.replace("&nbsp;", " ").replace("&ensp;", " ").replace("&middot;", "\u{b7}").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&lt;", "<").replace("&gt;", ">");
    out = re(r"&#(\d+);").replace_all(&out, |c: &regex::Captures| c[1].parse::<u32>().ok().and_then(char::from_u32).map(String::from).unwrap_or_default()).into_owned();
    out = out.replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Engines start snippets with the publish date ("3 days ago · ...", "Nov 19, 2026 · ...");
/// that date moves into `Hit::date`.
fn split_date(snippet: String) -> (String, Option<String>) {
    static DATE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = DATE.get_or_init(|| {
        re(r"^((?:\d+|an?) (?:minute|hour|day|week|month|year)s? ago|[A-Z][a-z]{2,8}\.? \d{1,2}, \d{4}|\d{1,2} [A-Z][a-z]{2,8}\.? \d{4}|\d{4}-\d{2}-\d{2})\s*[\x{b7}\x{2022}\x{2013}\x{2014}|-]\s*")
    });
    match re.captures(&snippet) {
        Some(c) => (snippet[c[0].len()..].to_string(), Some(c[1].to_string())),
        None => (snippet, None),
    }
}

/// A `Hit` from scraped title, URL and snippet, with any leading date split off.
fn scraped(title: &str, url: String, snippet: String) -> Hit {
    let (snippet, date) = split_date(snippet);
    Hit { title: clean(title), url, snippet, date }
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
            let snippet = snip.captures(b).map(|s| clean(&s[1])).unwrap_or_default();
            Some(scraped(&c[2], url, snippet.trim_end_matches("Read more").trim_end().to_string()))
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
            Some(scraped(&c[2], url, snippets.get(i).cloned().unwrap_or_default()))
        })
        .filter(|h| h.url.starts_with("http") && !h.url.contains("duckduckgo.com/y.js"))
        .collect())
}

pub fn parse_mojeek(html: &str) -> Vec<Hit> {
    let (link, snip) = (re(r#"(?s)(<a[^>]*class="title"[^>]*>)(.*?)</a>"#), re(r#"(?s)<p class="s">(.*?)</p>"#));
    let snippets: Vec<String> = snip.captures_iter(html).map(|c| clean(&c[1])).collect();
    link.captures_iter(html)
        .enumerate()
        .filter_map(|(i, c)| Some(scraped(&c[2], attr(&c[1], "href")?, snippets.get(i).cloned().unwrap_or_default())))
        .filter(|h| h.url.starts_with("http"))
        .collect()
}

/// Site key for diversity: the host without `www.`.
fn site(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_lowercase())).unwrap_or_default()
}

/// Takes turns between the lists, drops repeated URLs and keeps at most
/// `PER_SITE` results from one site, so one engine or one site can't fill the answer.
pub fn merge(lists: &[Vec<Hit>], max: usize) -> Vec<Hit> {
    const PER_SITE: usize = 2;
    let (mut seen, mut per_site, mut out) = (std::collections::HashSet::new(), std::collections::HashMap::<String, usize>::new(), Vec::new());
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    for h in (0..longest).flat_map(|i| lists.iter().filter_map(move |l| l.get(i))) {
        let n = per_site.entry(site(&h.url)).or_default();
        // The same headline on the same site is the same page under another URL.
        let same_title = !h.title.is_empty() && !seen.insert(format!("{}\n{}", site(&h.url), h.title.to_lowercase()));
        if *n < PER_SITE && !same_title && seen.insert(h.url.trim_end_matches('/').to_lowercase().replacen("://www.", "://", 1)) {
            *n += 1;
            out.push(h.clone());
        }
    }
    out.truncate(max);
    out
}

/// The `web_search` tool: asks two backends and merges their results, moving
/// down the list past the ones that fail.
pub struct WebSearch {
    pub backends: Vec<Backend>,
}

impl WebSearch {
    pub async fn run(&self, query: &str, max: usize, fresh: Option<Fresh>) -> ToolResult {
        const WANT: usize = 2;
        if self.backends.is_empty() {
            return Err("no search backends are on; turn some on in Settings > Web search".into());
        }
        let client = reqwest::Client::builder().timeout(Duration::from_secs(12)).build().map_err(|e| e.to_string())?;
        let good = |r: &Result<Vec<Hit>, String>| matches!(r, Ok(h) if !h.is_empty());
        // The first two run at the same time; the rest only fill in for failures.
        let (first, rest) = self.backends.split_at(WANT.min(self.backends.len()));
        let mut answers: Vec<_> = first.iter().zip(futures_util::future::join_all(first.iter().map(|b| b.search(&client, query, max, fresh))).await).collect();
        for b in rest {
            if answers.iter().filter(|(_, r)| good(r)).count() >= WANT {
                break;
            }
            answers.push((b, b.search(&client, query, max, fresh).await));
        }
        let (mut lists, mut used, mut failed) = (Vec::new(), Vec::new(), Vec::new());
        for (b, r) in answers {
            match r {
                Ok(hits) if !hits.is_empty() => {
                    lists.push(hits);
                    used.push(b.name());
                }
                Ok(_) => failed.push(format!("{}: no results", b.name())),
                Err(e) => failed.push(format!("{}: {e}", b.name())),
            }
        }
        if lists.is_empty() {
            return Err(format!(
                "every search backend failed ({}). Try again later, run a SearXNG instance, add a Brave or Tavily key, or turn on the browser tools for the local browser fallback.",
                failed.join("; ")
            ));
        }
        let list: Vec<String> = merge(&lists, max)
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let date = h.date.as_ref().map(|d| format!(" ({d})")).unwrap_or_default();
                format!("[{}] {}\n{}{date}\n{}", i + 1, h.title, h.url, h.snippet).trim_end().to_string()
            })
            .collect();
        let note = if failed.is_empty() { String::new() } else { format!(" (after {} failed)", failed.join("; ")) };
        Ok(format!("Results from {}{note}:\n\n{}", used.join(" + "), list.join("\n\n")))
    }
}

impl Tool for WebSearch {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "web_search",
            "Search the web. Returns numbered results with URLs and, when known, publish dates; cite the URLs you rely on, and use web_fetch to read a page.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 10 },
                    "freshness": {
                        "type": "string",
                        "enum": ["day", "week", "month", "year"],
                        "description": "Only results from about this long ago. Set it for news, latest or recent questions."
                    }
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
            let max = args.get("max_results").and_then(Value::as_u64).unwrap_or(8).clamp(1, 10) as usize;
            let fresh = match args.get("freshness").and_then(Value::as_str) {
                None | Some("") => None,
                Some(f) => Some(Fresh::parse(f).ok_or("freshness must be day, week, month or year")?),
            };
            self.run(query, max, fresh).await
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
        assert_eq!(parse_bing(BING), [Hit { title: "Rust Programming Language".into(), url: "https://rust-lang.org/".into(), snippet: "A language empowering everyone & more.".into(), date: None }]);
        assert_eq!(parse_ddg(DDG).unwrap(), [Hit { title: "The Rust Book".into(), url: "https://doc.rust-lang.org/book/".into(), snippet: "Learn Rust's basics.".into(), date: None }]);
        assert!(parse_ddg("<div id=\"anomaly-modal\"></div>").is_err(), "bot check is a failure, not zero results");
        assert_eq!(parse_mojeek(MOJEEK)[0].snippet, "Fast & safe.");
    }

    fn hit(url: &str) -> Hit {
        Hit { title: url.into(), url: url.into(), snippet: String::new(), date: None }
    }

    #[test]
    fn merge_takes_turns_dedupes_and_caps_each_site() {
        let a = vec![hit("https://wiki.org/1"), hit("https://wiki.org/2"), hit("https://wiki.org/3"), hit("https://news.com/a")];
        let b = vec![hit("https://www.wiki.org/1/"), hit("https://ign.com/x"), Hit { title: "https://ign.com/x".into(), ..hit("https://ign.com/x.x") }];
        let urls: Vec<_> = merge(&[a, b], 10).into_iter().map(|h| h.url).collect();
        assert_eq!(urls, ["https://wiki.org/1", "https://wiki.org/2", "https://ign.com/x", "https://news.com/a"]);
    }

    #[test]
    fn snippet_dates_are_split_off() {
        assert_eq!(split_date("3 days ago \u{b7} Rockstar shared a trailer".into()), ("Rockstar shared a trailer".into(), Some("3 days ago".into())));
        assert_eq!(split_date("Nov 19, 2026 - Patch notes".into()).1.as_deref(), Some("Nov 19, 2026"));
        assert_eq!(split_date("Version 2 - released".into()).1, None);
        let bing = BING.replace("A language", "<span class=\"news_dt\">1 day ago</span>&nbsp;&#183;&#32;A language");
        assert_eq!(parse_bing(&bing)[0].date.as_deref(), Some("1 day ago"));
    }

    #[tokio::test]
    async fn two_backends_are_merged_and_freshness_is_sent() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(query_param("freshness", "pw"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"web": {"results": [{"title": "B", "url": "https://b.example", "description": "d", "age": "2 days ago"}]}})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"results": [{"title": "T", "url": "https://t.example", "content": "c"}]})))
            .mount(&server)
            .await;
        let s = WebSearch {
            backends: vec![Backend::Brave { key: "k".into(), endpoint: server.uri() }, Backend::Tavily { key: "k".into(), endpoint: server.uri() }],
        };
        let out = s.run("q", 5, Some(Fresh::Week)).await.unwrap();
        assert_eq!(out, "Results from Brave Search + Tavily:\n\n[1] B\nhttps://b.example (2 days ago)\nd\n\n[2] T\nhttps://t.example\nc");
        let tavily_body: Value = server.received_requests().await.unwrap().iter().find(|r| r.method.as_str() == "POST").unwrap().body_json().unwrap();
        assert_eq!(tavily_body["time_range"], "week");
    }

    #[tokio::test]
    async fn keyless_mcp_backends_parse_both_answer_shapes() {
        let server = MockServer::start().await;
        let parallel = json!({"results": [{"url": "https://vgc.example/gta", "title": "GTA 6 update", "publish_date": "2026-11-30", "excerpts": ["Fixes 120 bugs.", "Out now."]}]});
        Mock::given(method("POST"))
            .and(wiremock::matchers::path("/p"))
            .and(wiremock::matchers::body_partial_json(json!({"method": "tools/call", "params": {"name": "web_search"}})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": parallel.to_string()}]}})))
            .mount(&server)
            .await;
        let exa = "Title: Patch 1.003\nURL: https://push.example/gta\nPublished: 2026-11-30T10:35:00.000Z\nAuthor: L\nHighlights:\n- Fixed a crash\n\n---\n\nTitle: N/A\nURL: https://other.example/\nPublished: N/A\nHighlights:\nx";
        let sse = format!("event: message\ndata: {}\n\n", json!({"result": {"content": [{"type": "text", "text": exa}]}}));
        Mock::given(method("POST")).and(wiremock::matchers::path("/e")).respond_with(ResponseTemplate::new(200).set_body_string(sse)).mount(&server).await;
        let s = WebSearch { backends: vec![Backend::Parallel { endpoint: format!("{}/p", server.uri()) }, Backend::Exa { endpoint: format!("{}/e", server.uri()) }] };
        let out = s.run("gta 6 update", 5, None).await.unwrap();
        assert!(out.starts_with("Results from Parallel + Exa:"), "{out}");
        assert!(out.contains("[1] GTA 6 update\nhttps://vgc.example/gta (2026-11-30)\nFixes 120 bugs. … Out now."), "{out}");
        assert!(out.contains("https://push.example/gta (2026-11-30)\n- Fixed a crash"), "{out}");
        assert!(!out.contains("N/A"), "Exa's placeholders are dropped: {out}");
        assert_eq!(mcp_text(r#"{"result": {"isError": true, "content": [{"type": "text", "text": "quota"}]}}"#), Err("quota".into()));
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
        let out = s.run("rust", 5, None).await.unwrap();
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
        assert_eq!(brave.run("q", 3, None).await.unwrap(), "Results from Brave Search:\n\n[1] B\nhttps://b.example\nd");
        let tavily = WebSearch { backends: vec![Backend::Tavily { key: "tvly".into(), endpoint: server.uri() }] };
        assert!(tavily.run("q", 3, None).await.unwrap().contains("[1] T\nhttps://t.example\nc"));
    }

    #[tokio::test]
    #[ignore = "talks to the real search engines"]
    async fn live_keyless_cascade() {
        let order: Vec<String> = ["parallel", "exa", "duckduckgo", "mojeek", "bing"].map(String::from).into();
        let out = WebSearch { backends: backends(&order, &Available::default()) }.run("GTA 6 latest update patch notes", 6, Some(Fresh::Week)).await;
        println!("{out:?}");
        assert!(out.unwrap().contains("[1]"));
    }

    #[test]
    fn unconfigured_backends_are_skipped() {
        let order: Vec<String> = BACKENDS.iter().map(|(id, _)| id.to_string()).collect();
        let names: Vec<_> = backends(&order, &Available::default()).iter().map(Backend::name).collect();
        assert_eq!(names, ["Parallel", "Exa", "Bing", "DuckDuckGo", "Mojeek"], "keyless backends only, no keys sent anywhere");
        let a = Available { searxng_url: "http://nas:8888/".into(), tavily_key: Some("k".into()), ..Available::default() };
        assert_eq!(backends(&order, &a)[2].name(), "SearXNG");
        assert_eq!(backends(&["mojeek".into(), "bing".into()], &a).iter().map(Backend::name).collect::<Vec<_>>(), ["Mojeek", "Bing"]);
    }
}
