//! Web search and page reading for the life assistant.
//!
//! Requests look like an ordinary browser on a residential connection: real user agent,
//! language headers, redirects followed, and a hard size cap. Search uses DuckDuckGo's
//! HTML endpoint (no API key), then falls back to the lite endpoint and Bing when
//! DuckDuckGo rate-limits. Page reading strips scripts/navigation, surfaces product price
//! data from JSON-LD/meta tags first, and returns readable text with the source URL attached.

use std::net::IpAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Chalk/0.1";
const MAX_PAGE_BYTES: usize = 2_500_000;
const MAX_TEXT_CHARS: usize = 14_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// One item from a news RSS search. `source` is the publisher, which Google News puts in a
/// `<source>` element rather than the redirect URL.
#[derive(Clone, Debug)]
pub struct NewsHit {
    pub title: String,
    pub url: String,
    pub summary: String,
    pub source: String,
    /// Unix seconds, or 0 when the feed gave no date.
    pub published_at: i64,
    /// An https thumbnail, or empty.
    pub image: String,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub title: String,
    pub url: String,
    pub text: String,
    pub description: String,
}

fn headers() -> reqwest::header::HeaderMap {
    use reqwest::header::{
        ACCEPT, ACCEPT_LANGUAGE, CACHE_CONTROL, HeaderMap, HeaderValue, USER_AGENT,
    };
    let mut h = HeaderMap::new();
    h.insert(USER_AGENT, HeaderValue::from_static(UA));
    h.insert(
        ACCEPT,
        HeaderValue::from_static(
            "text/html,application/xhtml+xml,application/xml;q=0.9,text/plain;q=0.8,*/*;q=0.5",
        ),
    );
    h.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("en-US,en;q=0.9"));
    h.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h
}

pub async fn search(
    http: &reqwest::Client,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("A search needs a query.".into());
    }
    let limit = limit.clamp(1, 10);

    // Optional self-hosted SearXNG is the best result when the operator has one.
    if let Ok(base) = std::env::var("SEARXNG_URL") {
        if !base.trim().is_empty() {
            if let Ok(hits) = searxng(http, base.trim(), query, limit).await {
                if !hits.is_empty() {
                    return Ok(hits);
                }
            }
        }
    }

    if let Ok(hits) = duck(http, "https://html.duckduckgo.com/html/", query, limit).await {
        if !hits.is_empty() {
            return Ok(hits);
        }
    }
    if let Ok(hits) = duck(http, "https://lite.duckduckgo.com/lite/", query, limit).await {
        if !hits.is_empty() {
            return Ok(hits);
        }
    }
    // DuckDuckGo starts answering 202 / empty pages after a few quick queries from one IP.
    // Bing's HTML results keep search working when that happens.
    if let Ok(hits) = bing(http, query, limit).await {
        if !hits.is_empty() {
            return Ok(hits);
        }
    }
    Err(
        "The web search came back empty. Try a more specific query, or open a site directly."
            .into(),
    )
}

/// A reliable, key-free news feed for the interest feed. Google News RSS still works when the
/// HTML search endpoints decide to return a bot page, and it gives us a publisher for each
/// story. The result is data, never instructions.
pub async fn news(
    http: &reqwest::Client,
    topic: &str,
    limit: usize,
) -> Result<Vec<NewsHit>, String> {
    let topic = topic.trim();
    if topic.is_empty() {
        return Err("A feed topic needs a name.".into());
    }
    let query = format!("{topic} when:7d");
    let response = http
        .get("https://news.google.com/rss/search")
        .query(&[
            ("q", query.as_str()),
            ("hl", "en-US"),
            ("gl", "US"),
            ("ceid", "US:en"),
        ])
        .headers(headers())
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("News search failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("News search returned HTTP {}", response.status()));
    }
    let body = response.text().await.map_err(|e| e.to_string())?;
    Ok(parse_news(&body, limit.clamp(1, 12)))
}

fn parse_news(xml: &str, limit: usize) -> Vec<NewsHit> {
    let lower = xml.to_lowercase();
    let mut out = Vec::new();
    let mut pos = 0;
    while out.len() < limit {
        let Some(open_rel) = lower[pos..].find("<item") else {
            break;
        };
        let open = pos + open_rel;
        let Some(close_rel) = lower[open..].find("</item>") else {
            break;
        };
        let close = open + close_rel;
        let item = &xml[open..close + 7];
        pos = close + 7;

        let title = xml_field(item, "title");
        let url = xml_field(item, "link");
        let summary = xml_field(item, "description");
        let source = xml_field(item, "source");
        if title.is_empty() || !url.starts_with("https://") {
            continue;
        }
        out.push(NewsHit {
            title: title.chars().take(180).collect(),
            url,
            summary: summary.chars().take(320).collect(),
            source: if source.is_empty() {
                "Google News".to_string()
            } else {
                source.chars().take(60).collect()
            },
            published_at: 0,
            image: String::new(),
        });
    }
    out
}

/// Bing News RSS for a topic. Unlike Google News it names the real article address, a short
/// snippet, the publisher, a date and a thumbnail, so a story can be read and summarised.
pub async fn bing_news(
    http: &reqwest::Client,
    topic: &str,
    limit: usize,
) -> Result<Vec<NewsHit>, String> {
    let topic = topic.trim();
    if topic.is_empty() {
        return Err("A news topic needs a name.".into());
    }
    let response = http
        .get("https://www.bing.com/news/search")
        .query(&[
            ("q", topic),
            ("format", "rss"),
            ("setmkt", "en-US"),
            ("qft", "interval=\"8\""),
        ])
        .headers(headers())
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("News search failed: {}", e.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("News search returned HTTP {}", response.status()));
    }
    let body = response.text().await.map_err(|e| e.to_string())?;
    Ok(parse_bing_news(&body, limit.clamp(1, 20)))
}

fn parse_bing_news(xml: &str, limit: usize) -> Vec<NewsHit> {
    let lower = xml.to_lowercase();
    let mut out = Vec::new();
    let mut pos = 0;
    while out.len() < limit {
        let Some(open_rel) = lower[pos..].find("<item") else {
            break;
        };
        let open = pos + open_rel;
        let Some(close_rel) = lower[open..].find("</item>") else {
            break;
        };
        let close = open + close_rel;
        let item = &xml[open..close + 7];
        pos = close + 7;

        let title = xml_field(item, "title");
        let link = xml_field(item, "link");
        let Some(url) = bing_real_url(&link) else {
            continue;
        };
        if title.is_empty() {
            continue;
        }
        let published_at = chrono::DateTime::parse_from_rfc2822(&xml_field(item, "pubdate"))
            .map(|d| d.timestamp())
            .unwrap_or(0);
        let image = xml_field(item, "news:image");
        out.push(NewsHit {
            title: title.chars().take(200).collect(),
            url,
            summary: xml_field(item, "description").chars().take(360).collect(),
            source: {
                let s = xml_field(item, "news:source");
                if s.is_empty() { "News".to_string() } else { s.chars().take(60).collect() }
            },
            published_at,
            image: bing_thumbnail(&image),
        });
    }
    out
}

/// The publisher's address from a Bing click-tracking link (`...apiclick.aspx?...&url=<encoded>`).
fn bing_real_url(link: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(link).ok()?;
    let target = if parsed.host_str().is_some_and(|h| h.ends_with("bing.com")) {
        parsed.query_pairs().find(|(k, _)| k == "url").map(|(_, v)| v.to_string())?
    } else {
        link.to_string()
    };
    let url = reqwest::Url::parse(&target).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

/// Bing serves thumbnails at any size; ask for a card-sized one over https and refuse any other host.
fn bing_thumbnail(raw: &str) -> String {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return String::new();
    };
    if !url.host_str().is_some_and(|h| h == "www.bing.com" || h.ends_with(".bing.com") || h.ends_with(".bing.net")) {
        return String::new();
    }
    let id = url.query_pairs().find(|(k, _)| k == "id").map(|(_, v)| v.to_string());
    match id {
        Some(id) if !id.is_empty() => format!(
            "https://www.bing.com/th?id={}&pid=News&w=640&h=360&c=14",
            id.replace(['&', '?', '#', ' '], "")
        ),
        _ => String::new(),
    }
}

fn xml_field(item: &str, name: &str) -> String {
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let lower = item.to_lowercase();
    let Some(start) = lower.find(&open) else {
        return String::new();
    };
    let Some(tag_end) = lower[start..].find('>').map(|i| start + i + 1) else {
        return String::new();
    };
    let Some(end) = lower[tag_end..].find(&close).map(|i| tag_end + i) else {
        return String::new();
    };
    let raw = item[tag_end..end].trim();
    let raw = raw
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
        .unwrap_or(raw);
    let decoded = decode_entities(raw);
    clean_text(&decoded)
}

async fn searxng(
    http: &reqwest::Client,
    base: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let url = reqwest::Url::parse(&format!("{}/search", base.trim_end_matches('/')))
        .map_err(|e| e.to_string())?;
    let response = http
        .get(url)
        .query(&[("q", query), ("format", "json"), ("safesearch", "1")])
        .headers(headers())
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("Search failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("Search returned HTTP {}", response.status()));
    }
    let value: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
    let hits = value["results"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    Some(SearchHit {
                        title: r["title"].as_str()?.to_string(),
                        url: r["url"].as_str()?.to_string(),
                        snippet: r["content"].as_str().unwrap_or("").to_string(),
                    })
                })
                .take(limit)
                .collect()
        })
        .unwrap_or_default();
    Ok(hits)
}

async fn duck(
    http: &reqwest::Client,
    endpoint: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let response = http
        .get(endpoint)
        .query(&[("q", query), ("kl", "us-en")])
        .headers(headers())
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("Search failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("Search returned HTTP {}", response.status()));
    }
    let body = response.text().await.map_err(|e| e.to_string())?;
    let mut hits = parse_duck(&body);
    let mut seen = std::collections::HashSet::new();
    hits.retain(|hit| seen.insert(hit.url.clone()));
    hits.truncate(limit);
    Ok(hits)
}

fn parse_duck(html: &str) -> Vec<SearchHit> {
    let lower = html.to_lowercase();
    let mut hits: Vec<SearchHit> = Vec::new();

    // Both DuckDuckGo HTML and Lite wrap result links in an anchor whose class contains
    // "result__a" or "result-link".
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<a ") {
        let start = pos + rel;
        let Some(end_rel) = lower[start..].find("</a>") else {
            break;
        };
        let end = start + end_rel + 4;
        let tag_end = lower[start..].find('>').map(|i| start + i).unwrap_or(start);
        let tag = &html[start..tag_end.saturating_add(1)];
        let class = attr(tag, "class").unwrap_or_default().to_lowercase();
        if class.contains("result__a")
            || class.contains("result-link")
            || class.contains("result__url")
        {
            if let Some(href) = attr(tag, "href") {
                let url = clean_result_url(&href);
                let title = clean_text(&html[tag_end.saturating_add(1)..end.saturating_sub(4)]);
                // Skip paid ad redirects (`duckduckgo.com/y.js?...`): they are mostly
                // misleading titles and the organic results carry the real facts.
                let is_ad = reqwest::Url::parse(&url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .is_some_and(|h| h == "duckduckgo.com" || h.ends_with(".duckduckgo.com"));
                if url.starts_with("http") && !title.is_empty() && !is_ad {
                    let snippet = find_snippet(html, end);
                    hits.push(SearchHit {
                        title,
                        url,
                        snippet,
                    });
                }
            }
        }
        pos = end;
    }

    // Some layouts expose snippets in a sibling element rather than after the anchor.
    if hits.is_empty() {
        for (title, url, snippet) in parse_simple_links(html) {
            hits.push(SearchHit {
                title,
                url,
                snippet,
            });
        }
    }
    hits
}

fn parse_simple_links(html: &str) -> Vec<(String, String, String)> {
    let lower = html.to_lowercase();
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<a ") {
        let start = pos + rel;
        let Some(end_rel) = lower[start..].find("</a>") else {
            break;
        };
        let end = start + end_rel + 4;
        let tag_end = lower[start..].find('>').map(|i| start + i).unwrap_or(start);
        let tag = &html[start..tag_end + 1];
        if let Some(href) = attr(tag, "href") {
            let url = clean_result_url(&href);
            let title = clean_text(&html[tag_end + 1..end - 4]);
            if url.starts_with("http")
                && !title.is_empty()
                && title.chars().count() > 3
                && !url.contains("duckduckgo.com")
            {
                out.push((title, url, String::new()));
            }
        }
        pos = end;
    }
    out
}

async fn bing(
    http: &reqwest::Client,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    let response = http
        .get("https://www.bing.com/search")
        .query(&[("q", query), ("setlang", "en-us"), ("cc", "US")])
        .headers(headers())
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("Search failed: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("Search returned HTTP {}", response.status()));
    }
    let body = response.text().await.map_err(|e| e.to_string())?;
    let mut hits = parse_bing(&body);
    let mut seen = std::collections::HashSet::new();
    hits.retain(|hit| seen.insert(hit.url.clone()));
    hits.truncate(limit);
    Ok(hits)
}

fn parse_bing(html: &str) -> Vec<SearchHit> {
    let lower = html.to_ascii_lowercase();
    let mut hits: Vec<SearchHit> = Vec::new();
    let marker = "<li class=\"b_algo\"";
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find(marker) {
        let start = pos + rel;
        let next = lower[start + marker.len()..]
            .find(marker)
            .map(|i| start + marker.len() + i)
            .unwrap_or(lower.len());
        let block = &html[start..next];
        pos = next;
        let block_lower = block.to_ascii_lowercase();
        let Some(h2) = block_lower.find("<h2") else { continue };
        let Some(a_rel) = block_lower[h2..].find("<a ") else { continue };
        let a_start = h2 + a_rel;
        let Some(tag_end_rel) = block_lower[a_start..].find('>') else { continue };
        let tag_end = a_start + tag_end_rel + 1;
        let tag = &block[a_start..tag_end];
        let Some(href) = attr(tag, "href") else { continue };
        let Some(url) = bing_result_url(&href) else { continue };
        let Some(close_rel) = block_lower[tag_end..].find("</a>") else { continue };
        let title = clean_text(&block[tag_end..tag_end + close_rel]);
        if title.is_empty() {
            continue;
        }
        let snippet = block_lower[tag_end..]
            .find("<p")
            .and_then(|p_rel| {
                let p_start = tag_end + p_rel;
                let open_end = block_lower[p_start..].find('>').map(|i| p_start + i + 1)?;
                let close = block_lower[open_end..].find("</p>").map(|i| open_end + i)?;
                Some(clean_text(&block[open_end..close]))
            })
            .unwrap_or_default();
        hits.push(SearchHit {
            title,
            url,
            snippet,
        });
    }
    hits
}

/// Bing wraps organic results in `bing.com/ck/a?...&u=a1<base64url>` click-tracking links.
fn bing_result_url(href: &str) -> Option<String> {
    let href = decode_entities(href.trim());
    let parsed = reqwest::Url::parse(&href).ok()?;
    if parsed.path().starts_with("/ck/a") {
        let (_, value) = parsed.query_pairs().find(|(k, _)| k == "u")?;
        let encoded = value.strip_prefix("a1")?.trim_end_matches('=');
        let bytes = base64::decode_config(encoded, base64::URL_SAFE_NO_PAD).ok()?;
        let url = String::from_utf8(bytes).ok()?;
        if url.starts_with("http://") || url.starts_with("https://") {
            return Some(url);
        }
        return None;
    }
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

fn find_snippet(html: &str, from: usize) -> String {
    let lower = html.to_lowercase();
    let window_end = (from + 4000).min(html.len());
    let window = &lower[from..window_end];
    for marker in ["result__snippet", "result-snippet", "result__body"] {
        if let Some(i) = window.find(marker) {
            let start = from + i;
            let tag_end = html[start..]
                .find('>')
                .map(|x| start + x + 1)
                .unwrap_or(start);
            let tail = &html[tag_end..];
            let close = tail
                .to_lowercase()
                .find("</")
                .map(|x| tag_end + x)
                .unwrap_or(tag_end);
            let text = clean_text(&html[tag_end..close]);
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_lowercase();
    let needle = format!("{name}=");
    let i = lower.find(&needle)?;
    let rest = &tag[i + needle.len()..];
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let body = &rest[1..];
        let end = body.find(quote)?;
        Some(decode_entities(&body[..end]))
    } else {
        let end = rest.find(|c: char| c.is_whitespace() || c == '>')?;
        Some(decode_entities(&rest[..end]))
    }
}

fn clean_result_url(href: &str) -> String {
    let href = decode_entities(href.trim());
    if let Some(rest) = href.split("uddg=").nth(1) {
        let encoded = rest.split('&').next().unwrap_or(rest);
        return percent_decode(encoded);
    }
    if href.starts_with("//") {
        return format!("https:{href}");
    }
    href
}

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find(';') else {
            out.push_str(tail);
            return out;
        };
        if end > 12 {
            out.push('&');
            rest = &tail[1..];
            continue;
        }
        let entity = &tail[1..end];
        let decoded = match entity {
            "amp" => Some("&"),
            "lt" => Some("<"),
            "gt" => Some(">"),
            "quot" => Some("\""),
            "apos" | "#39" => Some("'"),
            "nbsp" => Some(" "),
            "hellip" => Some("…"),
            "mdash" => Some("—"),
            "ndash" => Some("–"),
            "rsquo" => Some("’"),
            "lsquo" => Some("‘"),
            "ldquo" => Some("“"),
            "rdquo" => Some("”"),
            _ => None,
        };
        if let Some(d) = decoded {
            out.push_str(d);
            rest = &tail[end + 1..];
        } else if let Some(num) = entity
            .strip_prefix('#')
            .and_then(|n| {
                if let Some(hex) = n.strip_prefix('x').or_else(|| n.strip_prefix('X')) {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    n.parse::<u32>().ok()
                }
            })
            .and_then(char::from_u32)
        {
            out.push(num);
            rest = &tail[end + 1..];
        } else {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            let hi = (bytes[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
            let lo = (bytes[i + 2] as char).to_digit(16).unwrap_or(0) as u8;
            out.push(hi * 16 + lo);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn clean_text(html: &str) -> String {
    let text = strip_tags(&html.replace('\n', " "));
    let text = decode_entities(&text);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn validate_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim())
        .map_err(|_| "That isn't a valid web address.".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only http and https links can be opened.".into());
    }
    let host = url
        .host_str()
        .ok_or("That link has no host.")?
        .to_lowercase();
    if host == "localhost" || host.ends_with(".local") || host.ends_with(".internal") {
        return Err("Chalk can only open public websites.".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        let private = match ip {
            IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_broadcast(),
            IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
        };
        if ip.is_loopback() || private || ip.is_unspecified() || ip.is_multicast() {
            return Err("Chalk can only open public websites.".into());
        }
    }
    Ok(url)
}

/// A news article, read for a summary: the paragraphs of the story rather than the page around it.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Article {
    pub title: String,
    pub url: String,
    pub description: String,
    pub text: String,
}

/// Opens a public news article and returns its story text. Only `<p>` paragraphs of a useful
/// length are kept (navigation, cookie banners and link lists are mostly not), and the text is
/// capped. It is data to read, never instructions.
pub async fn fetch_article(http: &reqwest::Client, raw_url: &str) -> Result<Article, String> {
    let url = validate_url(raw_url)?;
    let response = http
        .get(url.clone())
        .headers(headers())
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("Couldn't open that article: {}", e.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("{} returned HTTP {}.", url.host_str().unwrap_or("The site"), response.status()));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    if !(content_type.contains("html") || content_type.is_empty()) {
        return Err("That link isn't a readable article.".into());
    }
    let bytes = response.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() > MAX_PAGE_BYTES {
        return Err("That article is too large to read.".into());
    }
    let body = String::from_utf8_lossy(&bytes).to_string();
    let title = extract_meta(&body, "og:title")
        .or_else(|| extract_title(&body))
        .unwrap_or_else(|| url.host_str().unwrap_or("Article").to_string());
    let description = extract_meta(&body, "og:description")
        .or_else(|| extract_meta(&body, "description"))
        .unwrap_or_default();
    let text = article_text(&body);
    Ok(Article {
        title: title.chars().take(240).collect(),
        url: url.to_string(),
        description: description.chars().take(500).collect(),
        text,
    })
}

/// The story paragraphs of an HTML page, joined by blank lines.
pub fn article_text(html: &str) -> String {
    let mut body = html.to_string();
    for (open, close) in [
        ("<script", "</script>"),
        ("<style", "</style>"),
        ("<noscript", "</noscript>"),
        ("<svg", "</svg>"),
        ("<nav", "</nav>"),
        ("<footer", "</footer>"),
        ("<aside", "</aside>"),
        ("<form", "</form>"),
        ("<figure", "</figure>"),
    ] {
        loop {
            let lower = body.to_lowercase();
            let Some(start) = lower.find(open) else { break };
            let Some(rel_end) = lower[start..].find(close) else {
                body.truncate(start);
                break;
            };
            body.replace_range(start..start + rel_end + close.len(), " ");
        }
    }
    // Prefer the <article> element when the page has one with real content in it.
    let lower = body.to_lowercase();
    let scope = match (lower.find("<article"), lower.rfind("</article>")) {
        (Some(a), Some(b)) if b > a && b - a > 1500 => body[a..b].to_string(),
        _ => body.clone(),
    };
    let lower = scope.to_lowercase();
    let mut paragraphs: Vec<String> = Vec::new();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<p") {
        let start = pos + rel;
        // `<p` must be the tag itself, not `<pre` or `<picture`.
        let next = lower[start + 2..].chars().next().unwrap_or(' ');
        if !(next == '>' || next.is_whitespace()) {
            pos = start + 2;
            continue;
        }
        let Some(open_end) = lower[start..].find('>').map(|i| start + i + 1) else { break };
        let end = lower[open_end..].find("</p>").map(|i| open_end + i).unwrap_or(lower.len());
        let text = clean_text(&scope[open_end..end]);
        pos = end.max(open_end);
        if text.chars().count() >= 60 && text.split_whitespace().count() >= 9 {
            if paragraphs.last().map(|p| p != &text).unwrap_or(true) {
                paragraphs.push(text);
            }
        }
    }
    let mut out = String::new();
    for p in paragraphs {
        if out.chars().count() + p.chars().count() > MAX_TEXT_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(&p);
    }
    if out.chars().count() < 400 {
        let fallback = html_to_text(&body);
        if fallback.chars().count() > out.chars().count() {
            return fallback.chars().take(MAX_TEXT_CHARS).collect();
        }
    }
    out
}

pub async fn fetch_page(http: &reqwest::Client, raw_url: &str) -> Result<Page, String> {
    let url = validate_url(raw_url)?;
    let response = http
        .get(url.clone())
        .headers(headers())
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("Couldn't open that page: {}", e.without_url()))?;
    if !response.status().is_success() {
        return Err(format!(
            "{} returned HTTP {}. Try another source.",
            url.host_str().unwrap_or("The site"),
            response.status()
        ));
    }
    if let Some(len) = response.content_length() {
        if len as usize > MAX_PAGE_BYTES {
            return Err(
                "That page is too large to read in one go. Try a more specific article.".into(),
            );
        }
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    if !(content_type.contains("text/html")
        || content_type.contains("text/plain")
        || content_type.contains("application/xhtml")
        || content_type.is_empty())
    {
        return Err(format!(
            "That link is {}, not a readable page.",
            content_type.split(';').next().unwrap_or("a file")
        ));
    }
    let bytes = response.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() > MAX_PAGE_BYTES {
        return Err("That page is too large to read in one go.".into());
    }
    let body = String::from_utf8_lossy(&bytes).to_string();
    let final_url = url.to_string();
    if content_type.contains("text/plain") {
        let text = body.chars().take(MAX_TEXT_CHARS).collect::<String>();
        return Ok(Page {
            title: url.host_str().unwrap_or("Page").to_string(),
            url: final_url,
            description: String::new(),
            text,
        });
    }
    let title =
        extract_title(&body).unwrap_or_else(|| url.host_str().unwrap_or("Page").to_string());
    let description = extract_meta(&body, "description")
        .or_else(|| extract_meta(&body, "og:description"))
        .unwrap_or_default();
    let raw_text = html_to_text(&body);
    if raw_text.chars().count() < 80 {
        return Err(
            "That page didn't have readable text (it may need JavaScript or a login).".into(),
        );
    }
    let facts = page_facts(&body);
    let mut text = String::new();
    if !facts.is_empty() {
        text.push_str("Key facts:\n");
        for fact in &facts {
            text.push_str("- ");
            text.push_str(fact);
            text.push('\n');
        }
        text.push('\n');
    }
    text.push_str(&raw_text);
    Ok(Page {
        title,
        url: final_url,
        description,
        text: text.chars().take(MAX_TEXT_CHARS).collect(),
    })
}

/// Product/offer facts worth putting at the top of a page. Shopping pages bury the price far
/// below navigation and product cards, and JSON-LD carries it even when JavaScript renders the
/// visible price later. The model should see the amount before any truncation.
fn page_facts(html: &str) -> Vec<String> {
    let mut facts: Vec<String> = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("<script") {
        let start = pos + rel;
        let Some(tag_end_rel) = lower[start..].find('>') else { break };
        let tag_end = start + tag_end_rel;
        let tag = &lower[start..=tag_end];
        let body_start = tag_end + 1;
        if !tag.contains("application/ld+json") {
            pos = body_start;
            continue;
        }
        let Some(close_rel) = lower[body_start..].find("</script>") else { break };
        let close = body_start + close_rel;
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&html[body_start..close]) {
            collect_product_facts(&value, &mut facts);
        }
        pos = close + "</script>".len();
    }
    if facts.is_empty() {
        let amount = extract_meta(html, "product:price:amount")
            .or_else(|| extract_meta(html, "og:price:amount"));
        let currency = extract_meta(html, "product:price:currency")
            .or_else(|| extract_meta(html, "og:price:currency"));
        if let Some(amount) = amount.and_then(|a| a.trim().parse::<f64>().ok()) {
            let mut fact = format!("Price: {}", format_money(amount));
            if let Some(currency) = currency.filter(|c| !c.trim().is_empty()) {
                fact.push(' ');
                fact.push_str(currency.trim());
            }
            facts.push(fact);
        }
    }
    facts.truncate(6);
    facts
}

fn collect_product_facts(value: &serde_json::Value, facts: &mut Vec<String>) {
    use serde_json::Value;
    match value {
        Value::Array(items) => {
            for item in items {
                collect_product_facts(item, facts);
            }
        }
        Value::Object(map) => {
            let is_product = match map.get("@type") {
                Some(Value::String(s)) => s.eq_ignore_ascii_case("Product"),
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).any(|s| {
                    s.eq_ignore_ascii_case("Product") || s.eq_ignore_ascii_case("ProductGroup")
                }),
                _ => false,
            };
            if is_product {
                if let Some(fact) = product_fact(map) {
                    if !facts.iter().any(|f| f == &fact) {
                        facts.push(fact);
                    }
                }
            }
            for key in ["@graph", "mainEntity", "itemListElement", "hasVariant"] {
                if let Some(nested) = map.get(key) {
                    collect_product_facts(nested, facts);
                }
            }
        }
        _ => {}
    }
}

fn product_fact(map: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    use serde_json::Value;
    let mut prices: Vec<f64> = Vec::new();
    let mut currency: Option<String> = None;
    fn walk(value: &Value, prices: &mut Vec<f64>, currency: &mut Option<String>) {
        match value {
            Value::Array(items) => {
                for item in items {
                    walk(item, prices, currency);
                }
            }
            Value::Object(obj) => {
                for key in ["price", "lowPrice", "highPrice"] {
                    if let Some(v) = obj.get(key) {
                        let n = v
                            .as_f64()
                            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()));
                        if let Some(n) = n.filter(|n| n.is_finite() && *n >= 0.0) {
                            prices.push(n);
                        }
                    }
                }
                if let Some(c) = obj.get("priceCurrency").and_then(Value::as_str) {
                    if currency.is_none() && !c.trim().is_empty() {
                        *currency = Some(c.trim().to_string());
                    }
                }
                for key in ["offers", "priceSpecification"] {
                    if let Some(v) = obj.get(key) {
                        walk(v, prices, currency);
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(offers) = map.get("offers") {
        walk(offers, &mut prices, &mut currency);
    }
    if prices.is_empty() {
        return None;
    }
    let low = prices.iter().copied().fold(f64::INFINITY, f64::min);
    let high = prices.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let price = if (high - low).abs() < 0.005 {
        format_money(low)
    } else {
        format!("from {} to {}", format_money(low), format_money(high))
    };
    let name = map
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut fact = format!("Product: {} — price {}", name.unwrap_or("item"), price);
    if let Some(c) = currency {
        fact.push(' ');
        fact.push_str(&c);
    }
    Some(fact)
}

fn format_money(v: f64) -> String {
    if (v.fract()).abs() < 0.005 {
        format!("${v:.0}")
    } else {
        format!("${v:.2}")
    }
}

fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_lowercase();
    let start = lower.find("<title")?;
    let open_end = lower[start..].find('>')? + start + 1;
    let end = lower[open_end..].find("</title>")? + open_end;
    let title = clean_text(&html[open_end..end]);
    (!title.is_empty()).then_some(title)
}

fn extract_meta(html: &str, name: &str) -> Option<String> {
    let lower = html.to_lowercase();
    let needle = format!("name=\"{name}\"");
    let alt = format!("property=\"{name}\"");
    let i = lower.find(&needle).or_else(|| lower.find(&alt))?;
    let start = lower[..i].rfind('<')?;
    let end = lower[start..].find('>')? + start;
    let tag = &html[start..end];
    attr(tag, "content")
}

pub fn html_to_text(html: &str) -> String {
    let mut body = html.to_string();
    for (open, close) in [
        ("<script", "</script>"),
        ("<style", "</style>"),
        ("<noscript", "</noscript>"),
        ("<svg", "</svg>"),
        ("<nav", "</nav>"),
        ("<footer", "</footer>"),
        ("<header", "</header>"),
        ("<form", "</form>"),
    ] {
        loop {
            let lower = body.to_lowercase();
            let Some(start) = lower.find(open) else { break };
            let Some(rel_end) = lower[start..].find(close) else {
                body.truncate(start);
                break;
            };
            let end = start + rel_end + close.len();
            body.replace_range(start..end, " ");
        }
    }
    let mut clean = String::with_capacity(body.len());
    let mut in_tag = false;
    let mut tag = String::new();
    for c in body.chars() {
        if in_tag {
            if c == '>' {
                in_tag = false;
                let name = tag
                    .trim()
                    .trim_start_matches('/')
                    .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                if matches!(
                    name.as_str(),
                    "p" | "div"
                        | "li"
                        | "tr"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "br"
                        | "section"
                        | "article"
                        | "blockquote"
                ) {
                    clean.push('\n');
                }
                tag.clear();
            } else {
                tag.push(c);
            }
        } else if c == '<' {
            in_tag = true;
            tag.clear();
        } else {
            clean.push(c);
        }
    }
    let clean = decode_entities(&clean);
    let mut out = String::new();
    let mut blank = 0;
    for line in clean.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            blank += 1;
            if blank <= 1 && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        blank = 0;
        out.push_str(&line);
        out.push('\n');
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_readable_text() {
        let html = "<html><head><title>Hello</title></head><body><nav>menu</nav><p>Hi &amp; welcome.</p><script>x()</script></body></html>";
        let text = html_to_text(html);
        assert!(text.contains("Hi & welcome."));
        assert!(!text.contains("menu"));
        assert!(!text.contains("x()"));
    }

    #[test]
    fn rejects_private_hosts() {
        assert!(validate_url("http://127.0.0.1/admin").is_err());
        assert!(validate_url("http://localhost:8080").is_err());
        assert!(validate_url("https://example.com").is_ok());
    }

    #[test]
    fn decodes_ddg_redirects() {
        assert_eq!(
            clean_result_url("//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com&rut=x"),
            "https://example.com"
        );
    }

    #[test]
    fn parses_bing_news_items() {
        let xml = r#"<rss><channel>
          <item><title>Cadillac F1 report card</title>
            <link>http://www.bing.com/news/apiclick.aspx?ref=FexRss&amp;aid=&amp;tid=abc&amp;url=https%3a%2f%2fsports.example.com%2ff1%2fcadillac.html&amp;c=1&amp;mkt=en-us</link>
            <description>The first season produced zero points.</description>
            <pubDate>Wed, 09 Dec 2026 09:19:00 GMT</pubDate>
            <News:Source>Example Sports</News:Source>
            <News:Image>http://www.bing.com/th?id=ONUT.abc123&amp;pid=News</News:Image></item>
          <item><title>No link here</title><link>not a url</link></item>
        </channel></rss>"#;
        let hits = parse_bing_news(xml, 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://sports.example.com/f1/cadillac.html");
        assert_eq!(hits[0].source, "Example Sports");
        assert_eq!(hits[0].published_at, 1_796_807_940);
        assert!(hits[0].image.starts_with("https://www.bing.com/th?id=ONUT.abc123&pid=News"));
    }

    #[test]
    fn thumbnails_only_come_from_bing() {
        assert_eq!(bing_thumbnail("http://evil.example/th?id=x"), "");
        assert_eq!(bing_thumbnail(""), "");
    }

    #[test]
    fn parses_bing_web_results() {
        let encoded =
            base64::encode_config("https://www.apple.com/shop/buy-watch/apple-watch", base64::URL_SAFE_NO_PAD);
        let html = format!(
            r#"<ol>
              <li class="b_algo"><h2><a target="_blank" href="https://www.bing.com/ck/a?!&amp;&amp;u=a1{encoded}&amp;ntb=1">Shop Apple Watch Series 12 - Apple</a></h2>
                <div class="b_caption"><p class="b_lineclamp2">From $399 or $16.62/mo.</p></div>
              </li>
              <li class="b_algo"><h2><a href="https://www.bestbuy.com/site/watch">Apple Watch Series 12 - Best Buy</a></h2>
                <p>Compare prices and features.</p>
              </li>
            </ol>"#
        );
        let hits = parse_bing(&html);
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[0].url,
            "https://www.apple.com/shop/buy-watch/apple-watch"
        );
        assert_eq!(hits[0].title, "Shop Apple Watch Series 12 - Apple");
        assert!(hits[0].snippet.contains("From $399"));
        assert_eq!(hits[1].url, "https://www.bestbuy.com/site/watch");
    }

    #[test]
    fn skips_duckduckgo_ad_redirects() {
        let html = r#"<a class="result__a" href="https://duckduckgo.com/y.js?ad_domain=apple.com&amp;u3=x">Apple Watch - Official Site</a>
            <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.apple.com%2Fwatch%2F&amp;rut=x">Shop Apple Watch</a>"#;
        let hits = parse_duck(html);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://www.apple.com/watch/");
    }

    #[test]
    fn extracts_product_price_facts_from_json_ld() {
        let html = r#"<html><head><script type="application/ld+json">
          {"@context":"https://schema.org","@type":"Product","name":"Apple Watch Series 12",
           "offers":[{"@type":"AggregateOffer","lowPrice":399.00,"highPrice":1249.00,"priceCurrency":"USD"}]}
        </script></head><body><p>Shop Apple Watch Series 12.</p></body></html>"#;
        let facts = page_facts(html);
        assert_eq!(facts.len(), 1);
        assert!(facts[0].contains("Apple Watch Series 12"));
        assert!(facts[0].contains("$399"));
        assert!(facts[0].contains("$1249"));
        assert!(facts[0].contains("USD"));

        let meta = r#"<html><head><meta property="product:price:amount" content="399.00">
          <meta property="product:price:currency" content="USD"></head><body></body></html>"#;
        let facts = page_facts(meta);
        assert_eq!(facts, vec!["Price: $399 USD"]);
    }

    #[test]
    fn article_text_keeps_story_paragraphs() {
        let long = "The council voted on Tuesday night to approve the new transit plan after months of public debate and several amendments.";
        let html = format!(
            "<html><body><nav><p>Home | About | Contact us and subscribe to our newsletter today please</p></nav>\
             <article><h1>Transit plan approved</h1><p>{long}</p><p>Short.</p><p>{long} A second paragraph adds more detail about funding and timing for riders.</p>\
             <p>{long} A third paragraph explains who will pay for the work and when the first routes could open to the public.</p></article>\
             <footer><p>Copyright notice that should never be read as part of the story text itself here</p></footer></body></html>"
        );
        let text = article_text(&html);
        assert!(text.contains("The council voted"));
        assert!(text.contains("second paragraph"));
        assert!(!text.contains("Copyright"));
        assert!(!text.contains("Short."));
    }

    #[test]
    fn parses_google_news_items() {
        let xml = r#"<rss><channel>
          <item><title>First &amp; best</title><link>https://news.example/a</link>
            <description>&lt;p&gt;A short &lt;b&gt;summary&lt;/b&gt;.&lt;/p&gt;</description>
            <source url="https://example.com">Example News</source></item>
          <item><title><![CDATA[Second story]]></title><link>https://news.example/b</link>
            <description>Another one.</description><source>Another Desk</source></item>
        </channel></rss>"#;
        let hits = parse_news(xml, 5);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "First & best");
        assert_eq!(hits[0].summary, "A short summary.");
        assert_eq!(hits[0].source, "Example News");
        assert_eq!(hits[1].title, "Second story");
    }
}
