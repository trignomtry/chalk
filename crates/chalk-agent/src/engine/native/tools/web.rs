//! `webfetch` and `websearch`.

use super::super::Inner;
use super::super::util::{clean_html_text, decode_entities, html_to_text, percent_decode, truncate_chars};
use super::{Outcome, Tool, ask_network, define, limited, str_arg};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

pub(super) fn fetch_definition() -> Value {
    define(
        "webfetch",
        "Fetch a public web page and return its text. For a server on this computer, use the shell with curl instead.",
        json!({ "url": { "type": "string", "description": "The http(s) address to fetch" } }),
        &["url"],
    )
}

pub(super) fn search_definition() -> Value {
    define(
        "websearch",
        "Search the web. Returns titles, addresses and short excerpts; use webfetch to read a result.",
        json!({ "query": { "type": "string", "description": "What to search for" } }),
        &["query"],
    )
}

fn public_url(raw: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| "That isn't a valid web address.".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Only http and https addresses can be fetched.".into());
    }
    let host = url.host_str().ok_or("That address has no host.")?.to_lowercase();
    let host = host.trim_matches(['[', ']']);
    let local_name = host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".internal");
    let local_ip = host.parse::<std::net::IpAddr>().is_ok_and(|ip| {
        ip.is_loopback()
            || ip.is_unspecified()
            || ip.is_multicast()
            || match ip {
                std::net::IpAddr::V4(v) => v.is_private() || v.is_link_local() || v.is_broadcast(),
                std::net::IpAddr::V6(v) => v.is_unique_local() || v.is_unicast_link_local() || v.to_ipv4_mapped().is_some(),
            }
    });
    if local_name || local_ip {
        return Err("webfetch only opens public websites. For a server on this computer or network, use the shell with curl.".into());
    }
    Ok(url)
}

async fn get(inner: &Inner, url: reqwest::Url, max: usize) -> Result<(u16, String, String), String> {
    let mut resp = inner
        .client
        .get(url.clone())
        .timeout(Duration::from_secs(30))
        .header("user-agent", AGENT)
        .header("accept", "text/html,application/xhtml+xml,text/markdown,text/plain;q=0.9,*/*;q=0.5")
        .header("accept-language", "en-US,en;q=0.9")
        .send()
        .await
        .map_err(|e| format!("Could not fetch {url}: {}", e.without_url()))?;
    // A public page must not lead to a private address.
    public_url(resp.url().as_str())?;
    let status = resp.status().as_u16();
    let kind = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("Could not read {url}: {}", e.without_url()))? {
        let take = (max - bytes.len()).min(chunk.len());
        bytes.extend_from_slice(&chunk[..take]);
        if bytes.len() >= max {
            break;
        }
    }
    Ok((status, kind, String::from_utf8_lossy(&bytes).into_owned()))
}

pub(super) async fn fetch(inner: &Arc<Inner>, args: &Value) -> Tool {
    let raw = str_arg(args, &["url"]).ok_or("webfetch needs a `url`.")?;
    let url = public_url(raw)?;
    ask_network(inner, format!("Fetch {url}"), url.as_str()).await?;
    let (status, kind, body) = get(inner, url.clone(), 5 * 1024 * 1024).await?;
    if !(200..300).contains(&status) {
        return Err(format!("{url} answered with HTTP {status}."));
    }
    if ["image/", "video/", "audio/", "application/zip", "application/octet-stream", "application/pdf"].iter().any(|k| kind.starts_with(k)) {
        return Err(format!("{url} is not a text page ({kind})."));
    }
    let text = if kind.contains("html") || (kind.is_empty() && body.trim_start().starts_with('<')) { html_to_text(&body) } else { body };
    if text.trim().is_empty() {
        return Ok(Outcome::ok(format!("{url} has no readable text. It may need JavaScript.")));
    }
    Ok(Outcome::ok(limited(inner, "page", text.trim().to_string())).detail(format!("Fetched {}", truncate_chars(url.as_str(), 200))))
}

#[derive(Debug, PartialEq)]
struct Found {
    title: String,
    url: String,
    excerpt: String,
}

pub(super) async fn search(inner: &Arc<Inner>, args: &Value) -> Tool {
    let query = str_arg(args, &["query", "q"]).map(str::trim).filter(|q| !q.is_empty()).ok_or("websearch needs a `query`.")?;
    ask_network(inner, format!("Search the web for {}", truncate_chars(query, 120)), query).await?;
    let mut problem = String::new();
    // The lite page answers where the full one asks for a human; try both before giving up.
    for page in ["https://lite.duckduckgo.com/lite/", "https://html.duckduckgo.com/html/"] {
        let Ok(url) = reqwest::Url::parse_with_params(page, [("q", query)]) else { continue };
        match get(inner, url, 2 * 1024 * 1024).await {
            Ok((200, _, body)) => {
                let found = parse_results(&body);
                if !found.is_empty() {
                    let text = found
                        .iter()
                        .take(8)
                        .enumerate()
                        .map(|(i, f)| format!("{}. {}\n   {}\n   {}", i + 1, f.title, f.url, f.excerpt).trim_end().to_string())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    return Ok(Outcome::ok(text).detail(format!("Found {} result(s)", found.len().min(8))));
                }
                if body.to_lowercase().contains("no results") {
                    return Ok(Outcome::ok(format!("No web results for {query:?}. Try other words.")).detail("No results"));
                }
                problem = "the search page could not be read".into();
            }
            Ok((status, ..)) => problem = format!("the search service refused automated searches (HTTP {status})"),
            Err(e) => problem = e,
        }
    }
    Err(format!("The web search did not work: {problem}. This says nothing about whether results exist. Use webfetch on a documentation address you know, or go on without it."))
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let at = tag.to_ascii_lowercase().find(&format!("{name}="))? + name.len() + 1;
    let rest = &tag[at..];
    let quote = rest.chars().next()?;
    let value = if quote == '"' || quote == '\'' { rest[1..].split(quote).next()? } else { rest.split([' ', '>']).next()? };
    Some(decode_entities(value))
}

/// The address a result really leads to. DuckDuckGo wraps it in a redirect of its own.
fn result_url(href: &str) -> Option<String> {
    let full = if let Some(rest) = href.strip_prefix("//") { format!("https://{rest}") } else { href.to_string() };
    let url = reqwest::Url::parse(&full).ok()?;
    let own = url.host_str().is_some_and(|h| h == "duckduckgo.com" || h.ends_with(".duckduckgo.com"));
    if !own {
        return matches!(url.scheme(), "http" | "https").then_some(full);
    }
    let raw = url.query()?.split('&').find_map(|p| p.strip_prefix("uddg="))?;
    let target = percent_decode(raw);
    // Advertisements lead to another redirect.
    (target.starts_with("http") && !target.contains("duckduckgo.com/y.js")).then_some(target)
}

fn parse_results(html: &str) -> Vec<Found> {
    let lower = html.to_ascii_lowercase();
    let mut out: Vec<Found> = Vec::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("<a ").map(|i| at + i) {
        let Some(open_end) = lower[start..].find('>').map(|i| start + i + 1) else { break };
        let Some(end) = lower[open_end..].find("</a>").map(|i| open_end + i) else { break };
        at = end;
        let tag = &html[start..open_end];
        let class = attribute(tag, "class").unwrap_or_default();
        if !(class.contains("result__a") || class.contains("result-link")) {
            continue;
        }
        let Some(url) = attribute(tag, "href").and_then(|h| result_url(&h)) else { continue };
        let title = clean_html_text(&html[open_end..end]);
        if title.is_empty() || out.iter().any(|f| f.url == url) {
            continue;
        }
        // The excerpt stands between this result and the next.
        let next = lower[end..].find("result-link").or_else(|| lower[end..].find("result__a\"")).map(|i| end + i).unwrap_or(lower.len());
        let excerpt = ["result-snippet", "result__snippet"]
            .iter()
            .find_map(|c| lower[end..next].find(c))
            .and_then(|i| lower[end + i..next].find('>').map(|j| end + i + j + 1))
            .map(|from| {
                let to = ["</td>", "</a>", "</div>"].iter().filter_map(|t| lower[from..].find(t)).min().map(|i| from + i).unwrap_or(from);
                truncate_chars(&clean_html_text(&html[from..to]), 300)
            })
            .unwrap_or_default();
        out.push(Found { title, url, excerpt });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_behind_the_search_engines_redirect_are_found() {
        let html = r#"<table><tr><td><a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2Fignore%2F&amp;rut=ab" class='result-link'>ignore &amp; walk</a></td></tr>
            <tr><td class='result-snippet'>A <b>fast</b> walker.</td></tr>
            <tr><td><a href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fduckduckgo.com%2Fy.js%3Fad" class='result-link'>Buy now</a></td></tr>
            <tr><td><a href="https://example.com/x" class="result__a">Plain</a></td></tr></table>"#;
        let found = parse_results(html);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0], Found { title: "ignore & walk".into(), url: "https://docs.rs/ignore/".into(), excerpt: "A fast walker.".into() });
        assert_eq!(found[1].url, "https://example.com/x");
    }

    #[test]
    fn only_public_addresses_are_fetched() {
        for bad in ["http://localhost:3000", "http://127.0.0.1", "http://10.0.0.1/x", "http://[::1]/", "file:///etc/hosts", "http://printer.local"] {
            assert!(public_url(bad).is_err(), "{bad}");
        }
        assert!(public_url("https://docs.rs/regex").is_ok());
    }
}
