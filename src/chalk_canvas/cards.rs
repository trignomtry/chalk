//! Chalk Canvas cards: the small declarative card inside a chat reply.
//!
//! The model writes an optional `<ui card="Title">…</ui>` block with a tiny line language (a
//! checklist, timeline, key numbers, links, buttons that send a prompt). The server parses it
//! into the same structured card for every client; generated HTML, CSS and JavaScript are never
//! executed anywhere. Cards are Chalk Canvas's lightest surface; full application interfaces use
//! the document format in `doc.rs`, rendered by the same trusted native components.

use serde_json::{Value, json};

/// Streams text while holding back optional `<ui card="…">…</ui>` blocks. The block language is
/// a deliberately tiny row DSL, never HTML/JS. All clients receive the same parsed card.
#[derive(Default)]
pub struct UiPanelFilter {
    pending: String,
    in_ui: bool,
    attrs: String,
    body: String,
}

pub enum UiChunk {
    Text(String),
    Panel(Value),
}

impl UiPanelFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &str) -> Vec<UiChunk> {
        self.pending.push_str(chunk);
        self.drain(false)
    }

    pub fn finish(&mut self) -> Vec<UiChunk> {
        self.drain(true)
    }

    fn drain(&mut self, final_pass: bool) -> Vec<UiChunk> {
        let mut out = Vec::new();
        loop {
            if self.in_ui {
                if let Some((start, end)) = find_close_ui(&self.pending) {
                    self.body.push_str(&self.pending[..start]);
                    let attrs = std::mem::take(&mut self.attrs);
                    let body = std::mem::take(&mut self.body);
                    if let Some(panel) = parse_panel(&attrs, &body) {
                        out.push(UiChunk::Panel(panel));
                    }
                    self.in_ui = false;
                    self.pending = self.pending[end..].to_string();
                    continue;
                }
                if final_pass {
                    self.body.push_str(&self.pending);
                    self.pending.clear();
                    let attrs = std::mem::take(&mut self.attrs);
                    let body = std::mem::take(&mut self.body);
                    if let Some(panel) = parse_panel(&attrs, &body) {
                        out.push(UiChunk::Panel(panel));
                    }
                    self.in_ui = false;
                } else {
                    // Keep a short tail in case `</ui>` straddles chunk boundaries.
                    let keep = 8.min(self.pending.len());
                    let split = self.pending.len() - keep;
                    if split > 0 && self.pending.is_char_boundary(split) {
                        self.body.push_str(&self.pending[..split]);
                        self.pending = self.pending[split..].to_string();
                    }
                }
                break;
            }
            let Some((start, end)) = find_open_ui(&self.pending) else {
                if final_pass {
                    if !self.pending.is_empty() {
                        out.push(UiChunk::Text(std::mem::take(&mut self.pending)));
                    }
                    break;
                }
                // A `<ui card="…">` opening tag can straddle many streamed chunks. Hold the
                // whole partial tag: emitting it as text is what made cards flash as raw
                // markup until the conversation was reloaded.
                let split = partial_ui_start(&self.pending).unwrap_or(self.pending.len());
                if split > 0 && self.pending.is_char_boundary(split) {
                    out.push(UiChunk::Text(self.pending[..split].to_string()));
                    self.pending = self.pending[split..].to_string();
                }
                break;
            };
            if start > 0 {
                out.push(UiChunk::Text(self.pending[..start].to_string()));
            }
            self.attrs = self.pending[start + 3..end].to_string();
            self.pending = self.pending[end + 1..].to_string();
            self.in_ui = true;
        }
        out
    }
}

fn find_open_ui(s: &str) -> Option<(usize, usize)> {
    let lower = s.to_ascii_lowercase();
    let start = lower.find("<ui")?;
    let end = s[start..].find('>')? + start;
    Some((start, end))
}

/// Where a not-yet-complete `<ui …>` opener begins, so the streaming filter can hold it.
fn partial_ui_start(s: &str) -> Option<usize> {
    let lower = s.to_ascii_lowercase();
    if let Some(start) = lower.rfind("<ui")
        && !lower[start..].contains('>')
    {
        return Some(start);
    }
    let max = 3.min(s.len());
    for len in (1..=max).rev() {
        let start = s.len() - len;
        if !s.is_char_boundary(start) {
            continue;
        }
        if "<ui".starts_with(&lower[start..]) {
            return Some(start);
        }
    }
    None
}

fn find_close_ui(s: &str) -> Option<(usize, usize)> {
    let lower = s.to_ascii_lowercase();
    let start = lower.find("</ui>")?;
    Some((start, start + 5))
}

fn panel_attr(attrs: &str, key: &str) -> String {
    let lower = attrs.to_ascii_lowercase();
    let needle = format!("{key}=");
    let Some(pos) = lower.find(&needle) else {
        return String::new();
    };
    let rest = &attrs[pos + needle.len()..];
    let rest = rest.trim_start();
    if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let after = &rest[1..];
        return after.split(q).next().unwrap_or("").trim().to_string();
    }
    rest.split_whitespace()
        .next()
        .unwrap_or("")
        .trim_end_matches('/')
        .trim()
        .to_string()
}

fn safe_http_url(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url.trim()).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.to_string())
}

fn panel_accent(kind: &str, attrs: &str) -> String {
    let explicit = panel_attr(attrs, "accent");
    if matches!(explicit.as_str(), "mint" | "coral" | "lilac" | "sun") {
        return explicit;
    }
    match kind {
        "focus" | "idea" => "coral".into(),
        "tasks" | "check" => "lilac".into(),
        "stat" | "links" => "sun".into(),
        _ => "mint".into(),
    }
}

pub(crate) fn parse_panel(attrs: &str, body: &str) -> Option<Value> {
    let title = {
        let t = panel_attr(attrs, "card");
        if t.is_empty() {
            panel_attr(attrs, "title")
        } else {
            t
        }
    };
    let kind = {
        let k = panel_attr(attrs, "kind");
        if k.is_empty() { "panel".to_string() } else { k }
    };
    let mut rows = Vec::new();
    for raw in body.lines() {
        if rows.len() >= 8 {
            break;
        }
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line == "---" || line == "***" {
            rows.push(json!({ "kind": "divider" }));
            continue;
        }
        let check = line
            .strip_prefix("- [")
            .or_else(|| line.strip_prefix("* ["));
        if let Some(rest) = check {
            if let Some(close) = rest.find(']') {
                let mark = rest[..close].trim().to_ascii_lowercase();
                let done = matches!(mark.as_str(), "x" | "✓" | "yes" | "done");
                let text = rest[close + 1..].trim();
                if !text.is_empty() {
                    rows.push(json!({ "kind": "check", "text": text, "done": done }));
                    continue;
                }
            }
        }
        if let Some(rest) = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("• "))
        {
            let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
            let label = parts
                .first()
                .map(|p| p.to_ascii_lowercase())
                .unwrap_or_default();
            if parts.len() >= 2 {
                let body = parts[1..].join(" | ");
                match label.as_str() {
                    "note" | "text" | "goal" => {
                        rows.push(json!({ "kind": "note", "text": body }));
                        continue;
                    }
                    "bullet" => {
                        rows.push(json!({ "kind": "bullet", "text": body }));
                        continue;
                    }
                    "heading" => {
                        rows.push(json!({ "kind": "heading", "text": body }));
                        continue;
                    }
                    "stat" => {
                        let value = parts.get(2).copied().unwrap_or("");
                        rows.push(json!({ "kind": "stat", "text": parts[1], "value": value }));
                        continue;
                    }
                    "progress" => {
                        let raw = parts.get(2).copied().unwrap_or("");
                        rows.push(json!({
                            "kind": "progress", "text": parts[1], "value": raw,
                            "progress": parse_progress(raw)
                        }));
                        continue;
                    }
                    "link" => {
                        if let Some(url) = parts.get(2).and_then(|u| safe_http_url(u)) {
                            rows.push(json!({ "kind": "link", "text": parts[1], "url": url }));
                        }
                        continue;
                    }
                    "action" => {
                        let prompt = parts.get(2).copied().unwrap_or(parts[1]);
                        rows.push(json!({
                            "kind": "action", "text": parts[1], "action": prompt
                        }));
                        continue;
                    }
                    _ => {}
                }
            }
            if parts.len() >= 2 && looks_like_clock(parts[0]) {
                rows.push(json!({
                    "kind": "agenda",
                    "value": parts[0],
                    "text": parts[1],
                    "detail": parts.get(2).copied().unwrap_or("")
                }));
            } else {
                rows.push(json!({ "kind": "bullet", "text": rest }));
            }
            continue;
        }
        let (prefix, rest) = match line.split_once('|') {
            Some((p, r)) => (p.trim().to_ascii_lowercase(), r.trim()),
            None => {
                if let Some((key, value)) = line.split_once(':') {
                    let key = key.trim();
                    if key.chars().count() <= 24 && !value.trim().is_empty() {
                        rows.push(json!({
                            "kind": "stat",
                            "text": key,
                            "value": value.trim()
                        }));
                        continue;
                    }
                }
                rows.push(json!({ "kind": "note", "text": line }));
                continue;
            }
        };
        match prefix.as_str() {
            "stat" => {
                let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
                rows.push(json!({
                    "kind": "stat",
                    "text": parts.first().copied().unwrap_or(""),
                    "value": parts.get(1).copied().unwrap_or("")
                }));
            }
            "progress" => {
                let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
                let label = parts.first().copied().unwrap_or("");
                let raw = parts.get(1).copied().unwrap_or("");
                let progress = parse_progress(raw);
                rows.push(json!({
                    "kind": "progress", "text": label, "value": raw, "progress": progress
                }));
            }
            "link" => {
                let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
                if let Some(url) = parts.get(1).and_then(|u| safe_http_url(u)) {
                    rows.push(json!({
                        "kind": "link",
                        "text": parts.first().copied().unwrap_or(&url),
                        "url": url
                    }));
                }
            }
            "note" | "text" | "goal" => rows.push(json!({ "kind": "note", "text": rest })),
            "action" => {
                let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
                let label = parts.first().copied().unwrap_or("");
                let prompt = parts.get(1).copied().unwrap_or(label);
                if !label.is_empty() {
                    rows.push(json!({
                        "kind": "action", "text": label, "action": prompt
                    }));
                }
            }
            "heading" => rows.push(json!({ "kind": "heading", "text": rest })),
            "agenda" => {
                let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
                rows.push(json!({
                    "kind": "agenda",
                    "value": parts.first().copied().unwrap_or(""),
                    "text": parts.get(1).copied().unwrap_or(""),
                    "detail": parts.get(2).copied().unwrap_or("")
                }));
            }
            _ => rows.push(json!({ "kind": "note", "text": line })),
        }
    }
    if rows.is_empty() {
        return None;
    }
    Some(json!({
        "type": "card",
        "title": if title.is_empty() { "Details" } else { title.as_str() },
        "accent": panel_accent(&kind, attrs),
        "kind": kind,
        "rows": rows
    }))
}

fn looks_like_clock(s: &str) -> bool {
    let s = s.trim().to_ascii_lowercase();
    s.contains(':')
        || s.ends_with("am")
        || s.ends_with("pm")
        || matches!(
            s.as_str(),
            "all day" | "morning" | "afternoon" | "evening" | "tonight"
        )
}

fn parse_progress(raw: &str) -> f32 {
    let raw = raw.trim();
    if let Some((a, b)) = raw.split_once('/') {
        let a = a.trim().parse::<f32>().unwrap_or(0.0);
        let b = b.trim().parse::<f32>().unwrap_or(0.0);
        return if b > 0.0 {
            (a / b).clamp(0.0, 1.0)
        } else {
            0.0
        };
    }
    let n = raw
        .trim_end_matches('%')
        .trim()
        .parse::<f32>()
        .unwrap_or(0.0);
    if n > 1.0 {
        (n / 100.0).clamp(0.0, 1.0)
    } else {
        n.clamp(0.0, 1.0)
    }
}

/// Last-resort card extraction for servers that hand back a complete reply without
/// per-delta content events. Returns clean visible text and card positions inside it.
pub(crate) fn split_ui_blocks(text: &str) -> (String, Vec<(usize, Value)>) {
    if !text.to_ascii_lowercase().contains("<ui") {
        return (text.to_string(), Vec::new());
    }
    let mut filter = UiPanelFilter::new();
    let mut chunks = filter.push(text);
    chunks.extend(filter.finish());
    let mut clean = String::new();
    let mut panels = Vec::new();
    for chunk in chunks {
        match chunk {
            UiChunk::Text(t) => clean.push_str(&t),
            UiChunk::Panel(panel) => {
                panels.push((clean.chars().count(), panel));
            }
        }
    }
    (clean, panels)
}

/// Turn a final text reply plus panel positions into an ordered segment list every client can
/// render without parsing generated markup. `after` is a character offset into the text.
pub(crate) fn make_segments(content: &str, panels: &[Value]) -> Vec<Value> {
    if panels.is_empty() {
        return Vec::new();
    }
    let total = content.chars().count();
    let mut ordered: Vec<(usize, &Value)> = panels
        .iter()
        .filter_map(|p| {
            Some((
                p.get("after").and_then(Value::as_u64).unwrap_or(0) as usize,
                p.get("panel")?,
            ))
        })
        .collect();
    ordered.sort_by_key(|(after, _)| *after);
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for (after, panel) in ordered {
        let at = after.min(total);
        if at > cursor {
            let text: String = content.chars().skip(cursor).take(at - cursor).collect();
            if !text.trim().is_empty() {
                out.push(json!({ "type": "text", "text": text }));
            }
            cursor = at;
        }
        out.push(json!({ "type": "panel", "panel": panel }));
    }
    if cursor < total {
        let text: String = content.chars().skip(cursor).collect();
        if !text.trim().is_empty() {
            out.push(json!({ "type": "text", "text": text }));
        }
    }
    if out.is_empty() {
        out.push(json!({ "type": "text", "text": content }));
    }
    out
}

/// Older replies (or non-streaming model servers) could leave raw `<ui>` markup in stored
/// content. Repair it on read so every client sees the same clean segments.
pub(crate) fn repair_stored_segments(message: &mut crate::learner::StoredMessage) {
    if message.role != "assistant"
        || !message.segments.is_empty()
        || !message.content.to_ascii_lowercase().contains("<ui")
    {
        return;
    }
    let (content, panels) = split_ui_blocks(&message.content);
    let panels: Vec<Value> = panels
        .into_iter()
        .map(|(after, panel)| json!({ "after": after, "panel": panel }))
        .collect();
    message.segments = make_segments(&content, &panels);
    message.content = content;
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixed_bullets_in_panels_become_real_rows() {
        let panel = parse_panel(
            "card=\"Today\" kind=\"note\"",
            "- note | Keep it low-pressure\n- goal | All A's\n- 18:30 | Test drive | bring checklist",
        )
        .unwrap();
        let rows = panel["rows"].as_array().unwrap();
        assert_eq!(rows[0]["kind"], "note");
        assert_eq!(rows[0]["text"], "Keep it low-pressure");
        assert_eq!(rows[1]["kind"], "note");
        assert_eq!(rows[1]["text"], "All A's");
        assert_eq!(rows[2]["kind"], "agenda");
        assert_eq!(rows[2]["value"], "18:30");
    }

    #[test]
    fn ui_blocks_are_removed_from_visible_text() {
        let mut filter = UiPanelFilter::new();
        let mut chunks = filter.push("Before <ui card=\"Plan\">\n- [ ] One\n</ui> after");
        chunks.extend(filter.finish());
        let text: String = chunks
            .iter()
            .filter_map(|c| match c {
                UiChunk::Text(t) => Some(t.as_str()),
                UiChunk::Panel(_) => None,
            })
            .collect();
        assert_eq!(text.trim(), "Before  after");
        assert!(chunks.iter().any(|c| matches!(c, UiChunk::Panel(_))));
    }

    #[test]
    fn a_card_split_across_stream_chunks_never_leaks_as_text() {
        let raw = "Gravity is simple.\n\n<ui card=\"Gravity, by the numbers\">\n- stat | Moon | 17%\n- stat | Earth | 100%\n</ui>\n\nWant more?";
        for size in 1..=raw.len() {
            if !raw.is_char_boundary(size) {
                continue;
            }
            let mut filter = UiPanelFilter::new();
            let mut chunks = Vec::new();
            for part in raw.as_bytes().chunks(size) {
                if let Ok(s) = std::str::from_utf8(part) {
                    chunks.extend(filter.push(s));
                }
            }
            chunks.extend(filter.finish());
            let text: String = chunks
                .iter()
                .filter_map(|c| match c {
                    UiChunk::Text(t) => Some(t.as_str()),
                    UiChunk::Panel(_) => None,
                })
                .collect();
            assert!(!text.to_ascii_lowercase().contains("<ui"), "size {size}: {text}");
            assert!(
                chunks.iter().any(|c| matches!(c, UiChunk::Panel(_))),
                "size {size}: no panel parsed"
            );
            assert!(text.contains("Want more?"), "size {size}: {text}");
        }
    }

    #[test]
    fn a_full_reply_card_is_parsed_after_the_fact() {
        let raw = "Here you go — knock these out and you're out the door.\n\n<ui card=\"Day trip packing\">\n- [ ] Check the weather and the plan — right layer, right shoes\n- [ ] Charge and pack the essentials: phone, wallet, keys, charger, headphones\n- [ ] Water and snacks, any meds, and confirm your return time\n</ui>\n\nWant it tailored to a specific trip?";
        let mut filter = UiPanelFilter::new();
        let mut chunks = filter.push(raw);
        chunks.extend(filter.finish());
        let panels: Vec<_> = chunks
            .iter()
            .filter_map(|c| match c {
                UiChunk::Panel(p) => Some(p),
                UiChunk::Text(_) => None,
            })
            .collect();
        assert_eq!(panels.len(), 1);
        assert_eq!(panels[0]["title"], "Day trip packing");
        let text: String = chunks
            .iter()
            .filter_map(|c| match c {
                UiChunk::Text(t) => Some(t.as_str()),
                UiChunk::Panel(_) => None,
            })
            .collect();
        assert!(!text.contains("<ui"));
        assert!(text.contains("Want it tailored"));
    }
}
