//! Fetch a public web page as Markdown (main content only), rendering it in
//! the local browser when it needs JavaScript and the browser tools are on.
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

use super::browser::{Browser, BrowserSettings};
use super::{Tool, ToolResult, arg};
use crate::llm::ToolSpec;

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Characters returned per call, under the registry's 16k cut so the paging note survives.
const WINDOW: usize = 14_000;

pub struct WebFetch {
    /// Renders pages that need JavaScript (set when the browser tools are on).
    pub browser: Option<(std::sync::Arc<Browser>, BrowserSettings)>,
}

impl Tool for WebFetch {
    fn spec(&self) -> ToolSpec {
        ToolSpec::function(
            "web_fetch",
            "Download a public http(s) page and return its main content as Markdown. Pages that need JavaScript are \
             rendered in the local browser when the browser tools are on. Redirects are reported, not followed. \
             Long pages come in parts: the first part lists the page's sections, and the end of each part says the \
             `start` to pass for the next.",
            json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string" },
                    "start": { "type": "integer", "minimum": 0, "description": "Character offset to read from (default 0)." }
                },
                "required": ["url"]
            }),
        )
    }

    fn call(&self, args: Value) -> BoxFuture<'_, ToolResult> {
        async move {
            let start = args.get("start").and_then(Value::as_u64).unwrap_or(0) as usize;
            let text = fetch_with(arg(&args, "url")?, self.browser.as_ref()).await?;
            Ok(window(&text, start))
        }
        .boxed()
    }
}

pub async fn fetch(raw: &str) -> ToolResult {
    fetch_with(raw, None).await
}

/// One part of a long page, from character `start`: the first part lists the
/// Markdown headings so the model can see what lies past the cut, and every
/// part ends by saying where the next one starts.
pub fn window(text: &str, start: usize) -> String {
    let total = text.chars().count();
    if start == 0 && total <= WINDOW {
        return text.to_string();
    }
    if start >= total {
        return format!("[start={start} is past the end; the page has {total} characters]");
    }
    let mut out = String::new();
    if start == 0 {
        let heads: Vec<&str> = text.lines().filter(|l| l.starts_with('#')).take(40).collect();
        if !heads.is_empty() {
            out = format!("[Long page ({total} characters). Sections:\n{}]\n\n", heads.join("\n"));
        }
    }
    let end = (start + WINDOW.saturating_sub(out.chars().count())).min(total);
    out.extend(text.chars().skip(start).take(end - start));
    if end < total {
        out.push_str(&format!("\n\n[Showing characters {start}\u{2013}{end} of {total}. Call web_fetch with start={end} for more.]"));
    }
    out
}

/// The readable part of a page as Markdown: `<article>` or `<main>` when
/// present, without scripts, navigation, headers, footers, forms and asides.
pub fn readable(html: &str) -> String {
    let re = |p: &str| regex::Regex::new(p).expect("static pattern");
    let inner = ["article", "main"].iter().find_map(|t| {
        let (open, close) = (re(&format!(r"(?is)<{t}[\s>]")), format!("</{t}>"));
        let start = open.find(html)?.start();
        let end = html.to_ascii_lowercase().rfind(&close)? + close.len();
        (end > start).then(|| &html[start..end])
    });
    let mut body = inner.unwrap_or(html).to_string();
    for tag in ["script", "style", "noscript", "svg", "nav", "header", "footer", "aside", "form", "iframe"] {
        body = re(&format!(r"(?is)<{tag}[\s>].*?</{tag}>")).replace_all(&body, "").into_owned();
    }
    let text = html2text::from_read(body.as_bytes(), 100).unwrap_or_default();
    regex::Regex::new(r"\n{3,}").expect("static pattern").replace_all(text.trim(), "\n\n").into_owned()
}

/// Little text but scripts on the page: it is probably built in the browser.
fn needs_js(html: &str, text: &str) -> bool {
    let lower = text.to_lowercase();
    (text.chars().count() < 400 && html.contains("<script")) || lower.contains("enable javascript") || lower.contains("javascript is required")
}

async fn fetch_with(raw: &str, browser: Option<&(std::sync::Arc<Browser>, BrowserSettings)>) -> ToolResult {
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
        let html = String::from_utf8_lossy(&body);
        let text = readable(&html);
        if !needs_js(&html, &text) {
            return Ok(text);
        }
        let Some((b, settings)) = browser else {
            return Ok(format!("{text}\n\n[This page seems to need JavaScript. Turning on the browser tools lets web_fetch render it.]"));
        };
        let page = b.render(settings, url.as_str()).await.map_err(|e| format!("the page needs JavaScript and the browser could not render it: {e}"))?;
        // The page may have redirected itself somewhere private while rendering.
        let landed = Url::parse(&page.url).map_err(|e| format!("rendered page has a bad URL: {e}"))?;
        public_addr(&landed).await.map_err(|e| format!("refused after rendering: {e}"))?;
        let md = readable(&page.html);
        Ok(format!("[Rendered with the local browser: {landed}]\n\n{}", if md.is_empty() { page.text } else { md }))
    } else if content_type.starts_with("text/") || content_type.contains("json") || content_type.contains("xml") {
        Ok(String::from_utf8_lossy(&body).into_owned())
    } else {
        Err(format!("unsupported content type: {content_type}"))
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

    #[test]
    fn readable_keeps_the_article_and_spots_script_pages() {
        let page = "<html><body><nav>Home | About</nav><article><h1>Title</h1><p>Body text.</p><script>x()</script></article><footer>(c)</footer></body></html>";
        let md = readable(page);
        assert!(md.contains("# Title") && md.contains("Body text."), "{md}");
        assert!(!md.contains("Home") && !md.contains("x()") && !md.contains("(c)"), "{md}");
        let app = "<html><body><div id=root></div><script src=app.js></script></body></html>";
        assert!(needs_js(app, &readable(app)));
        assert!(!needs_js(page, &"word ".repeat(100)));
    }

    #[test]
    fn long_pages_come_in_parts_with_an_outline() {
        let page = format!("# Intro\n{}\n## Updates\n{}", "a".repeat(10_000), "b".repeat(10_000));
        assert_eq!(window("short", 0), "short");
        let first = window(&page, 0);
        assert!(first.starts_with("[Long page (") && first.contains("# Intro\n## Updates]"), "{}", &first[..80]);
        assert!(first.chars().count() < 16_000);
        let next: usize = first.rsplit("start=").next().unwrap().trim_end_matches(" for more.]").parse().unwrap();
        let second = window(&page, next);
        assert!(second.ends_with('b') && !second.contains("[Showing"), "last part has no paging note");
        assert!(first.matches('a').count() + second.matches('a').count() >= 10_000, "nothing skipped between parts");
        assert!(window(&page, 99_999).contains("past the end"));
    }

    #[tokio::test]
    async fn local_urls_are_refused_before_any_request() {
        for url in ["http://localhost:8080/", "http://127.0.0.1/", "http://[::1]/", "file:///etc/passwd"] {
            assert!(fetch(url).await.is_err(), "{url} should be refused");
        }
    }
}
