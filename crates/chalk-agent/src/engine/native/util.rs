//! Small allocation-light helpers for the native engine: text shaping, glob matching, HTML
//! readability and process-group control. Everything here is pure or a direct syscall; the engine
//! never shells out for file work.

pub(crate) fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub(crate) fn first_line(s: &str) -> &str {
    s.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
}

/// Does one path segment pattern (with `*` and `?`) match `text`?
fn segment_match(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0usize, 0usize);
    let (mut star, mut mark) = (usize::MAX, 0usize);
    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = pi;
            mark = si;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// A path glob where `*` and `?` stay inside one path segment and `**` spans directories.
/// `**/` also matches zero directories, so `**/*.rs` finds `src/lib.rs` and `lib.rs`.
pub(crate) fn path_glob_match(pattern: &str, path: &str) -> bool {
    let pattern = pattern.replace('\\', "/");
    let pattern = pattern.trim_start_matches("./");
    let path = path.replace('\\', "/");
    let path = path.trim_start_matches("./");
    fn go(p: &[&str], s: &[&str]) -> bool {
        if p.is_empty() {
            return s.is_empty();
        }
        if p[0] == "**" {
            // Zero directories, or consume one and try again.
            return go(&p[1..], s) || (!s.is_empty() && go(p, &s[1..]));
        }
        if s.is_empty() {
            return false;
        }
        // A `**` fused with text (`**foo`) is treated as a normal segment pattern here.
        segment_match(p[0].as_bytes(), s[0].as_bytes()) && go(&p[1..], &s[1..])
    }
    let pp: Vec<&str> = pattern.split('/').filter(|x| !x.is_empty()).collect();
    let sp: Vec<&str> = path.split('/').filter(|x| !x.is_empty()).collect();
    if go(&pp, &sp) {
        return true;
    }
    // A bare file pattern like `*.rs` also matches at any depth (models expect that).
    if pp.len() == 1 && !pp[0].contains("**") {
        if let Some(name) = sp.last() {
            return segment_match(pp[0].as_bytes(), name.as_bytes());
        }
    }
    false
}

/// Resource pattern matching used for `deny_paths`: `*` spans path separators, `?` is one
/// character, and a bare name matches at any depth. This keeps the runner's deny list meaning
/// identical to the earlier external engine's rules.
pub(crate) fn deny_pattern_expand(pattern: &str) -> Vec<String> {
    let mut p = pattern.trim().replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_string();
    }
    let mut p = p.trim_start_matches('/').to_string();
    if p.is_empty() {
        return Vec::new();
    }
    if p.ends_with('/') {
        p.push_str("**");
    }
    let had_globstar_prefix = p.starts_with("**/");
    let mut p = p.replace("**", "*");
    while p.contains("**") {
        p = p.replace("**", "*");
    }
    let mut out = vec![p.clone()];
    if had_globstar_prefix {
        if let Some(rest) = p.strip_prefix("*/") {
            out.push(rest.to_string());
        }
    } else if !p.contains('/') && !p.starts_with('*') {
        out.push(format!("*/{p}"));
    }
    out.sort();
    out.dedup();
    out
}

/// Does any glob in `patterns` match the project-relative path (or the raw requested path)?
pub(crate) fn deny_path_matches(patterns: &[String], rel: &str, requested: &str) -> bool {
    let rel = rel.replace('\\', "/");
    let requested = requested.replace('\\', "/");
    for pattern in patterns {
        for expanded in deny_pattern_expand(pattern) {
            if wildcard_span_matches(&expanded, &rel) || wildcard_span_matches(&expanded, &requested) {
                return true;
            }
        }
    }
    false
}

/// Wildcard match where `*` spans any characters (including `/`) and `?` is one character.
fn wildcard_span_matches(pattern: &str, text: &str) -> bool {
    segment_match(pattern.as_bytes(), text.as_bytes())
}

// ───────────────────────────── HTML / text ─────────────────────────────

pub(crate) fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let Some(end) = after[..after.len().min(12)].find(';') else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let entity = &after[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "hellip" => Some('…'),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            _ => {
                let code = if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok()
                } else if let Some(dec) = entity.strip_prefix('#') {
                    dec.parse::<u32>().ok()
                } else {
                    None
                };
                code.and_then(char::from_u32)
            }
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &after[end + 1..];
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn strip_tags(html: &str) -> String {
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

pub(crate) fn clean_html_text(html: &str) -> String {
    let text = strip_tags(&html.replace('\n', " "));
    let text = decode_entities(&text);
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn html_to_text(html: &str) -> String {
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
                    .split(|c: char| c.is_whitespace() || c == '/')
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                if matches!(
                    name.as_str(),
                    "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "br" | "section" | "article" | "blockquote" | "pre"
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

/// Decode standard base64 (with optional padding and whitespace). Used for inline image
/// responses from OpenAI-compatible image endpoints.
pub(crate) fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits = 0u32;
    for &b in &bytes {
        if b == b'=' {
            break;
        }
        let v = val(b).ok_or_else(|| "invalid base64 image data".to_string())? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() && bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit() {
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

// ───────────────────────────── process groups ─────────────────────────────

#[cfg(unix)]
pub(crate) fn killpg(pgid: i32, sig: i32) -> bool {
    if pgid <= 1 {
        return false;
    }
    // SAFETY: plain syscall with integer arguments.
    unsafe { libc::killpg(pgid, sig) == 0 }
}

#[cfg(not(unix))]
pub(crate) fn killpg(_pgid: i32, _sig: i32) -> bool {
    false
}

#[cfg(unix)]
pub(crate) fn group_alive(pgid: i32) -> bool {
    killpg(pgid, 0)
}

#[cfg(not(unix))]
pub(crate) fn group_alive(_pgid: i32) -> bool {
    false
}

#[cfg(unix)]
pub(crate) const SIGTERM: i32 = libc::SIGTERM;
#[cfg(unix)]
pub(crate) const SIGKILL: i32 = libc::SIGKILL;
#[cfg(not(unix))]
pub(crate) const SIGTERM: i32 = 15;
#[cfg(not(unix))]
pub(crate) const SIGKILL: i32 = 9;

/// Kills a process group as soon as this value is dropped unless disarmed. Used around shell tools
/// so cancelling an interrupted turn cannot leave a child build or watcher behind.
pub(crate) struct GroupGuard {
    pgid: i32,
    armed: bool,
}

impl GroupGuard {
    pub(crate) fn new(pgid: i32) -> Self {
        GroupGuard { pgid, armed: true }
    }
    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if self.armed {
            killpg(self.pgid, SIGKILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decodes_padded_and_unpadded_input() {
        assert_eq!(decode_base64("aGVsbG8gaW1hZ2UK").unwrap(), b"hello image\n");
        assert_eq!(decode_base64("aGVs bG8=\n").unwrap(), b"hello");
        assert!(decode_base64("not*(base64").is_err());
    }

    #[test]
    fn glob_and_html_helpers_behave() {
        assert!(path_glob_match("**/*.rs", "src/lib.rs"));
        assert!(path_glob_match("*.rs", "src/lib.rs"));
        assert!(path_glob_match("src/**/*.rs", "src/lib.rs"));
        assert!(!path_glob_match("src/*.rs", "src/deep/lib.rs"));
        assert!(deny_path_matches(&["**/.env".into()], ".env", ".env"));
        assert_eq!(clean_html_text("<p>Hello &amp; <b>world</b></p>"), "Hello & world");
        assert!(html_to_text("<html><script>x</script><p>Hello</p><p>World</p></html>").contains("Hello"));
    }
}
