//! Keeping secrets out of everything the agent emits.
//!
//! The coding engine is denied sensitive files, and the policy layer refuses to read them, but a
//! command's output or a model's chatter can still carry a secret that is in the environment or in
//! a file the engine never opened. Every string that leaves the agent (logs, activity, approvals,
//! summaries, check output) therefore passes through a [`Scrubber`]:
//!
//! * **known values**: the values found in the project's own `.env`-style files are replaced
//!   wherever they appear (the agent reads those files only to learn what to hide);
//! * **private keys**: PEM `PRIVATE KEY` blocks are removed whole;
//! * **well-known token formats**: `sk-…`, `ghp_…`, `AKIA…`, JWTs, Slack, Stripe, npm, GitLab …;
//! * **assignments** whose name says secret: `password=…`, `API_KEY: …`, `"token": "…"`,
//!   `Authorization: Bearer …`.
//!
//! [`Scrubber::strict`] applies only the first three, which cannot mangle ordinary code, and is
//! what diffs go through.

use crate::policy::is_sensitive;
use std::path::Path;

const HIDDEN: &str = "[hidden]";

/// Redacts secrets from text.
#[derive(Debug, Clone, Default)]
pub struct Scrubber {
    /// Secret values, longest first.
    values: Vec<String>,
}

impl Scrubber {
    /// A scrubber that only knows the generic patterns.
    pub fn none() -> Scrubber {
        Scrubber::default()
    }

    /// A scrubber that also hides these exact values.
    pub fn with_values(values: impl IntoIterator<Item = String>) -> Scrubber {
        let mut values: Vec<String> = values.into_iter().filter(|v| usable_secret(v)).collect();
        values.sort_by_key(|v| std::cmp::Reverse(v.len()));
        values.dedup();
        Scrubber { values }
    }

    /// A scrubber that knows the values in `project_root`'s own `.env`-style files (up to a few
    /// folders deep). Reading them is local; nothing read here is sent anywhere.
    pub fn for_project(project_root: &Path) -> Scrubber {
        let mut values = Vec::new();
        let mut stack: Vec<(std::path::PathBuf, usize)> = vec![(project_root.to_path_buf(), 0)];
        let mut visited = 0usize;
        while let Some((dir, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                visited += 1;
                if visited > 4000 {
                    return Scrubber::with_values(values);
                }
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    if depth < 3 && !crate::index::is_noise_dir(&name) && name != ".git" {
                        stack.push((e.path(), depth + 1));
                    }
                } else if ft.is_file()
                    && is_env_like(&name)
                    && is_sensitive(&name)
                    && let Ok(meta) = e.metadata()
                    && meta.len() <= 64 * 1024
                    && let Ok(text) = std::fs::read_to_string(e.path())
                {
                    values.extend(env_values(&text));
                }
            }
        }
        Scrubber::with_values(values)
    }

    /// Redact everything: known values, keys, tokens and secret-looking assignments.
    pub fn text(&self, input: &str) -> String {
        let s = self.strict(input);
        scrub_assignments(&s)
    }

    /// Redact only what cannot be a false positive in source code (values, keys, token formats).
    pub fn strict(&self, input: &str) -> String {
        let mut s = input.to_string();
        for v in &self.values {
            if s.contains(v.as_str()) {
                s = s.replace(v.as_str(), HIDDEN);
            }
        }
        let s = remove_private_keys(&s);
        scrub_tokens(&s)
    }

    /// How many exact values are being hidden (for tests and diagnostics; never the values).
    pub fn known_values(&self) -> usize {
        self.values.len()
    }
}

fn is_env_like(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == ".env" || n.starts_with(".env.") || n.ends_with(".env") || n == ".envrc" || n == ".secrets"
}

/// The values of `KEY=VALUE` lines of an env file worth hiding.
fn env_values(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((_, value)) = line.split_once('=') else { continue };
        let value = value.trim().trim_matches(|c| c == '"' || c == '\'').trim();
        if usable_secret(value) {
            out.push(value.to_string());
        }
    }
    out
}

/// Short or generic values (`3000`, `true`, `development`) are not worth hiding: replacing them
/// would mangle ordinary text without protecting anything.
fn usable_secret(v: &str) -> bool {
    if v.chars().count() < 6 || v.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    !matches!(
        v.to_ascii_lowercase().as_str(),
        "true" | "false" | "localhost" | "development" | "production" | "staging" | "debug" | "undefined" | "password"
    )
}

fn remove_private_keys(text: &str) -> String {
    const BEGIN: &str = "-----BEGIN ";
    const END: &str = "-----END ";
    if !text.contains(BEGIN) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(BEGIN) {
        let after = &rest[i..];
        let header_end = after[BEGIN.len()..].find("-----").map_or(after.len(), |e| BEGIN.len() + e + 5);
        if !after[..header_end].contains("PRIVATE KEY") {
            out.push_str(&rest[..i + BEGIN.len()]);
            rest = &rest[i + BEGIN.len()..];
            continue;
        }
        out.push_str(&rest[..i]);
        out.push_str("[a private key was removed]");
        rest = match after.find(END) {
            Some(e) => {
                let tail = &after[e + END.len()..];
                tail.find("-----").map_or("", |t| &tail[t + 5..])
            }
            None => "",
        };
    }
    out.push_str(rest);
    out
}

const TOKEN_PREFIXES: &[(&str, usize)] = &[
    ("sk-", 20),
    ("sk_live_", 16),
    ("sk_test_", 16),
    ("rk_live_", 16),
    ("pk_live_", 16),
    ("ghp_", 20),
    ("gho_", 20),
    ("ghu_", 20),
    ("ghs_", 20),
    ("ghr_", 20),
    ("github_pat_", 20),
    ("glpat-", 20),
    ("xoxb-", 15),
    ("xoxp-", 15),
    ("xoxa-", 15),
    ("xoxs-", 15),
    ("npm_", 20),
    ("AIza", 35),
    ("hf_", 20),
];

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '=' | '+' | '/')
}

/// Does `word` (already trimmed of punctuation) look like a well-known credential?
fn looks_like_token(word: &str) -> bool {
    if TOKEN_PREFIXES.iter().any(|(p, min)| word.starts_with(p) && word.len() >= *min && word.chars().all(is_token_char)) {
        return true;
    }
    if word.len() == 20 && word.starts_with("AKIA") && word.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
        return true;
    }
    // A JWT: three base64url segments, the first one a JSON header (`eyJ`).
    if word.starts_with("eyJ") && word.len() >= 30 && word.matches('.').count() == 2 && word.chars().all(is_token_char) {
        return true;
    }
    false
}

fn is_punct(c: char) -> bool {
    matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '`' | '<' | '>')
}

/// Replace credential-looking words, keeping the punctuation around them.
fn scrub_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i <= bytes.len() {
        let at_end = i == bytes.len();
        let is_sep = !at_end && (bytes[i] as char).is_ascii_whitespace();
        if at_end || is_sep {
            out.push_str(&scrub_token_word(&text[start..i]));
            if !at_end {
                out.push(bytes[i] as char);
            }
            start = i + 1;
        }
        i += 1;
    }
    out
}

fn scrub_token_word(word: &str) -> String {
    if word.is_empty() {
        return String::new();
    }
    let lead = word.len() - word.trim_start_matches(is_punct).len();
    let core_end = word.trim_end_matches(is_punct).len().max(lead);
    let (head, core, tail) = (&word[..lead], &word[lead..core_end], &word[core_end..]);
    if looks_like_token(core) {
        return format!("{head}{HIDDEN}{tail}");
    }
    // `NAME=value` and `name:value`: the value part may be the token.
    for sep in ['=', ':'] {
        if let Some((k, v)) = core.split_once(sep) {
            let v_trim = v.trim_matches(is_punct);
            if looks_like_token(v_trim) {
                return format!("{head}{k}{sep}{}{tail}", v.replace(v_trim, HIDDEN));
            }
        }
    }
    word.to_string()
}

const SECRET_KEYS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "accesskey",
    "access_key",
    "privatekey",
    "private_key",
    "credential",
    "authorization",
];

fn secret_like_key(key: &str) -> bool {
    let k = key.trim_matches(|c: char| is_punct(c) || c == '-').to_ascii_lowercase();
    !k.is_empty() && SECRET_KEYS.iter().any(|s| k.contains(s))
}

/// Hide the value of `key=value`, `key: value` and `"key": "value"` where the key says "secret".
fn scrub_assignments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
        }
        out.push_str(&scrub_assignment_line(line));
    }
    out
}

fn scrub_assignment_line(line: &str) -> String {
    // Split into words keeping the exact whitespace between them.
    let mut pieces: Vec<(String, bool)> = Vec::new(); // (text, is_word)
    let mut cur = String::new();
    let mut cur_ws = false;
    for c in line.chars() {
        let ws = c.is_whitespace();
        if !cur.is_empty() && ws != cur_ws {
            pieces.push((std::mem::take(&mut cur), !cur_ws));
        }
        cur_ws = ws;
        cur.push(c);
    }
    if !cur.is_empty() {
        pieces.push((cur, !cur_ws));
    }

    let mut hide_next = false;
    let mut prev_word_lower = String::new();
    for (text, is_word) in pieces.iter_mut() {
        if !*is_word {
            continue;
        }
        let lower = text.to_ascii_lowercase();
        let trimmed_lower = lower.trim_matches(is_punct);
        if hide_next {
            hide_next = false;
            *text = hide_value(text);
            prev_word_lower = lower;
            continue;
        }
        if matches!(prev_word_lower.as_str(), "bearer" | "basic") && !trimmed_lower.is_empty() {
            *text = hide_value(text);
            prev_word_lower = lower;
            continue;
        }
        if let Some(eq) = text.find('=')
            && secret_like_key(&text[..eq])
        {
            let value = &text[eq + 1..];
            if !value.trim_matches(is_punct).is_empty() {
                *text = format!("{}={}", &text[..eq], hide_value(value));
            }
        } else if text.ends_with(':') && secret_like_key(text.trim_end_matches(':')) {
            hide_next = true;
        } else if let Some(colon) = text.find(':')
            && colon + 1 < text.len()
            && secret_like_key(&text[..colon])
            && !text[colon + 1..].starts_with("//")
        {
            *text = format!("{}:{}", &text[..colon], hide_value(&text[colon + 1..]));
        }
        prev_word_lower = lower;
    }
    pieces.into_iter().map(|(t, _)| t).collect()
}

/// Replace the value inside its surrounding quotes and trailing punctuation.
fn hide_value(word: &str) -> String {
    let lead = word.len() - word.trim_start_matches(is_punct).len();
    let end = word.trim_end_matches(is_punct).len().max(lead);
    if lead >= end {
        return word.to_string();
    }
    format!("{}{HIDDEN}{}", &word[..lead], &word[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_env_values_are_hidden_anywhere() {
        let s = Scrubber::with_values(env_values("# c\nPORT=3000\nexport DB_URL=\"postgres://u:hunter2hunter2@db/x\"\nDEBUG=true\nKEY='abcDEF123456'\n"));
        assert_eq!(s.known_values(), 2, "short and generic values are not hidden");
        let out = s.text("connecting to postgres://u:hunter2hunter2@db/x with abcDEF123456 on port 3000 debug true");
        assert!(!out.contains("hunter2") && !out.contains("abcDEF123456"), "{out}");
        assert!(out.contains("port 3000 debug true"), "{out}");
    }

    #[test]
    fn private_keys_are_removed_whole() {
        let text = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nabc\n-----END RSA PRIVATE KEY-----\nafter -----BEGIN CERTIFICATE-----\nok\n-----END CERTIFICATE-----";
        let out = Scrubber::none().strict(text);
        assert!(out.contains("[a private key was removed]") && !out.contains("MIIEow"), "{out}");
        assert!(out.contains("before") && out.contains("after") && out.contains("BEGIN CERTIFICATE"), "{out}");
    }

    #[test]
    fn well_known_token_formats_are_hidden() {
        let s = Scrubber::none();
        for secret in [
            "sk-abcdefghijklmnopqrstuvwx",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "AKIAABCDEFGHIJKLMNOP",
            "xoxb-123456789012-abcdefghij",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r",
        ] {
            let out = s.strict(&format!("using \"{secret}\", ok"));
            assert!(!out.contains(secret), "{secret} survived: {out}");
            assert!(out.contains("[hidden]") && out.contains("ok"), "{out}");
            let out = s.strict(&format!("KEY={secret}"));
            assert!(!out.contains(secret) && out.starts_with("KEY="), "{out}");
        }
        // Ordinary words and ids stay.
        let plain = "skipping the skeleton at src/skills.rs, id abc-123 and key-concepts.md";
        assert_eq!(s.strict(plain), plain);
    }

    #[test]
    fn secret_looking_assignments_are_hidden_but_ordinary_text_is_not() {
        let s = Scrubber::none();
        let out = s.text("PASSWORD=hunter2 and api_key: abc123 and \"token\": \"xyz789\", Authorization: Bearer eyabc.def\nnext line DB_SECRET=zzz");
        for leaked in ["hunter2", "abc123", "xyz789", "eyabc.def", "zzz"] {
            assert!(!out.contains(leaked), "{leaked} leaked: {out}");
        }
        assert!(out.contains("PASSWORD=[hidden]") && out.contains("next line"), "{out}");
        let plain = "the author wrote a tokenizer; running cargo test --features=secrets-demo, see https://example.com/a:b";
        // "secrets-demo" is a *value* here, not a key; and "tokenizer;" has no assignment.
        assert_eq!(s.text(plain), plain);
    }

    #[test]
    fn strict_mode_does_not_touch_code_shaped_text() {
        let code = "let password = read_password();\nconst token = nextToken();\n+    api_key: String,";
        assert_eq!(Scrubber::none().strict(code), code);
    }

    #[test]
    fn project_env_files_are_learned_for_scrubbing() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".env"), "SECRET_THING=zq9-very-secret-value\nPORT=8080\n").unwrap();
        std::fs::create_dir_all(tmp.path().join("api")).unwrap();
        std::fs::write(tmp.path().join("api/.env.local"), "TOKEN=another-secret-token-1\n").unwrap();
        std::fs::write(tmp.path().join(".env.example"), "SECRET_THING=changeme-example\n").unwrap();
        let s = Scrubber::for_project(tmp.path());
        assert_eq!(s.known_values(), 2, "templates are not secrets");
        let out = s.strict("a zq9-very-secret-value b another-secret-token-1 c changeme-example");
        assert!(!out.contains("zq9") && !out.contains("another-secret") && out.contains("changeme-example"), "{out}");
    }
}
