//! Text utilities shared by the memory store: normalisation, tokenising, a small
//! suffix-stripping stemmer, stop words, character trigrams and keyword extraction.
//!
//! Everything here is deterministic and dependency-free. There is no embedding model: the
//! retriever works on stems, fielded BM25 and character trigrams over the person's own words.

use std::collections::HashSet;

use sha2::{Digest, Sha256};

/// Lower-case alphanumeric words joined by single spaces. This is the identity of a fact for
/// duplicate detection, tombstones and migration validation.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = true;
    for c in s.chars() {
        if c.is_alphanumeric() {
            for l in c.to_lowercase() {
                out.push(l);
            }
            gap = false;
        } else if !gap {
            out.push(' ');
            gap = true;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Memory bullets may start with a capture date, e.g. `(2026-12-05) ...`. The date is
/// metadata (it becomes `created_at`), not part of the fact.
pub fn strip_date_prefix(s: &str) -> &str {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('(')
        && let Some(end) = rest.find(')')
    {
        let inside = &rest[..end];
        if inside.chars().all(|c| c.is_ascii_digit() || c == '-')
            && inside.chars().filter(|c| c.is_ascii_digit()).count() >= 6
        {
            return rest[end + 1..].trim_start();
        }
    }
    s
}

/// The `YYYY-MM-DD` inside a leading `(…)` date prefix, if there is one.
pub fn date_prefix(s: &str) -> Option<&str> {
    let s = s.trim();
    let rest = s.strip_prefix('(')?;
    let end = rest.find(')')?;
    let inside = &rest[..end];
    if inside.len() == 10
        && inside.chars().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        })
    {
        Some(inside)
    } else {
        None
    }
}

/// Remove a leading list marker (`-`, `*`, `•`).
pub fn strip_bullet(s: &str) -> &str {
    s.trim().trim_start_matches(['-', '*', '•']).trim()
}

/// The identity of a fact: normalised text without bullet marker or date prefix.
pub fn norm_fact(s: &str) -> String {
    normalize(strip_date_prefix(strip_bullet(s)))
}

/// A stable short hex digest.
pub fn sha_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    hex(&h.finalize())
}

pub fn sha_hex_bytes(b: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b);
    hex(&h.finalize())
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Lower-case alphanumeric tokens (no stop-word removal).
pub fn tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            for l in c.to_lowercase() {
                cur.push(l);
            }
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

const STOP: &[&str] = &[
    "a", "about", "above", "after", "again", "all", "also", "am", "an", "and", "any", "are",
    "as", "at", "be", "because", "been", "before", "being", "below", "between", "both", "but",
    "by", "can", "cannot", "could", "did", "do", "does", "doing", "down", "during", "each",
    "few", "for", "from", "further", "get", "got", "had", "has", "have", "having", "he", "her",
    "here", "hers", "him", "his", "how", "i", "if", "in", "into", "is", "it", "its", "itself",
    "just", "let", "me", "more", "most", "my", "myself", "no", "nor", "not", "now", "of", "off",
    "on", "once", "only", "or", "other", "our", "ours", "out", "over", "own", "same", "she",
    "should", "so", "some", "such", "than", "that", "the", "their", "theirs", "them", "then",
    "there", "these", "they", "this", "those", "through", "to", "too", "under", "until", "up",
    "very", "was", "we", "were", "what", "when", "where", "which", "while", "who", "whom", "why",
    "will", "with", "would", "you", "your", "yours", "yourself", "please", "help", "tell",
    "show", "give", "know", "think", "thing", "things", "really", "still", "maybe", "much",
    "many", "way", "something", "anything", "everything", "someone", "anyone", "going", "gonna",
    "want", "need", "like", "make", "does", "lot", "kind", "sort", "etc", "yes", "yeah", "okay",
    "ok", "hi", "hey", "hello", "thanks", "thank", "im", "ive", "dont", "didnt", "doesnt",
    "isnt", "wasnt", "cant", "wont", "thats", "whats", "its", "lets",
];

pub fn is_stop(w: &str) -> bool {
    static SET: std::sync::OnceLock<HashSet<&'static str>> = std::sync::OnceLock::new();
    SET.get_or_init(|| STOP.iter().copied().collect()).contains(w)
}

fn has_vowel(s: &str) -> bool {
    s.chars().any(|c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y'))
}

fn is_consonant(c: char) -> bool {
    c.is_ascii_alphabetic() && !matches!(c, 'a' | 'e' | 'i' | 'o' | 'u')
}

/// A small suffix-stripping stemmer. It does not aim to be linguistically right, only to
/// conflate the common inflections of one word (shop / shops / shopping / shopped, study /
/// studies / studying, drive / driving / driver) onto one key. Words with digits are kept as is.
pub fn stem(word: &str) -> String {
    let w = word.to_lowercase();
    if w.chars().count() <= 3 || !w.chars().all(|c| c.is_ascii_alphabetic()) {
        return w;
    }
    let mut s = w;
    // plurals
    if s.ends_with("sses") {
        s.truncate(s.len() - 2);
    } else if s.ends_with("ies") && s.len() > 4 {
        s.truncate(s.len() - 3);
        s.push('y');
    } else if s.len() > 4
        && (s.ends_with("ches") || s.ends_with("shes") || s.ends_with("xes") || s.ends_with("zes"))
    {
        s.truncate(s.len() - 2);
    } else if s.ends_with('s') && !s.ends_with("ss") && !s.ends_with("us") && !s.ends_with("is") {
        s.pop();
    }
    // -ed / -ing
    if s.ends_with("eed") && s.len() > 4 {
        s.pop();
    } else if s.ends_with("ed") && s.len() > 4 && has_vowel(&s[..s.len() - 2]) {
        s.truncate(s.len() - 2);
        undouble(&mut s);
    } else if s.ends_with("ing") && s.len() > 5 && has_vowel(&s[..s.len() - 3]) {
        s.truncate(s.len() - 3);
        undouble(&mut s);
    }
    // derivational endings
    if s.ends_with("ation") && s.len() > 8 {
        s.truncate(s.len() - 5);
    } else if (s.ends_with("tion") || s.ends_with("sion")) && s.len() > 7 {
        s.truncate(s.len() - 3);
    } else if s.ends_with("ness") && s.len() > 7 {
        s.truncate(s.len() - 4);
    } else if s.ends_with("ment") && s.len() > 8 {
        s.truncate(s.len() - 4);
    } else if s.ends_with("er") && s.len() > 5 {
        s.truncate(s.len() - 2);
        undouble(&mut s);
    }
    // trailing e / y
    if s.ends_with('e') && s.len() > 4 {
        s.pop();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > 3 && chars[chars.len() - 1] == 'y' && is_consonant(chars[chars.len() - 2]) {
        s.pop();
        s.push('i');
    }
    s
}

fn undouble(s: &mut String) {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() >= 2 {
        let a = chars[chars.len() - 1];
        let b = chars[chars.len() - 2];
        if a == b && is_consonant(a) && !matches!(a, 'l' | 's' | 'z') {
            s.pop();
        }
    }
}

/// Content words of a text as stems: stop words and one-letter tokens removed.
pub fn content_stems(s: &str) -> Vec<String> {
    tokenize(s)
        .into_iter()
        .filter(|t| t.chars().count() >= 2 && !is_stop(t))
        .map(|t| stem(&t))
        .collect()
}

/// Content words as written (lower-case, no stemming).
pub fn content_words(s: &str) -> Vec<String> {
    tokenize(s)
        .into_iter()
        .filter(|t| t.chars().count() >= 2 && !is_stop(t))
        .collect()
}

/// A lower-case slug of letters, digits and single dashes.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut dash = true;
    for c in s.trim().chars() {
        if c.is_alphanumeric() {
            for l in c.to_lowercase() {
                out.push(l);
            }
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out.chars().take(48).collect()
}

/// A slug path such as `chemistry/unit-3`: each `/` segment is slugged separately.
pub fn slug_path(s: &str) -> String {
    s.split('/')
        .map(slug)
        .filter(|p| !p.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join("/")
}

/// Character trigrams of one token, padded at both ends, packed into integers.
pub fn trigrams(token: &str) -> HashSet<u64> {
    let mut chars: Vec<char> = Vec::with_capacity(token.len() + 2);
    chars.push(' ');
    chars.extend(token.chars());
    chars.push(' ');
    let mut out = HashSet::new();
    if chars.len() < 3 {
        return out;
    }
    for w in chars.windows(3) {
        out.insert(((w[0] as u64) << 42) | ((w[1] as u64) << 21) | (w[2] as u64));
    }
    out
}

/// Sørensen–Dice coefficient of two trigram sets.
pub fn dice(a: &HashSet<u64>, b: &HashSet<u64>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f32;
    2.0 * inter / (a.len() + b.len()) as f32
}

/// Trigrams of a whole normalised string (across word boundaries), for trigram-only matching.
pub fn string_trigrams(s: &str) -> HashSet<u64> {
    let n = normalize(s);
    trigrams(&n.replace(' ', "_"))
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut o: String = s.chars().take(max.saturating_sub(1)).collect();
        while o.ends_with(char::is_whitespace) {
            o.pop();
        }
        o.push('…');
        o
    }
}

/// The first sentence of a text, capped.
pub fn first_sentence(s: &str, max: usize) -> String {
    let t = strip_date_prefix(s.trim());
    let cut = t
        .char_indices()
        .find(|(i, c)| {
            matches!(c, '.' | '!' | '?') && t[*i + 1..].starts_with(|n: char| n.is_whitespace())
        })
        .map(|(i, _)| i + 1)
        .unwrap_or(t.len());
    truncate_chars(&t[..cut], max)
}

/// Deterministic keyword extraction from a fact: proper nouns, numbers with units and longer
/// content words first. Only words that appear in the text are returned.
pub fn extract_keywords(text: &str, max: usize) -> Vec<String> {
    let text = strip_date_prefix(text);
    struct Cand {
        word: String,
        stem: String,
        score: f32,
        pos: usize,
    }
    let mut cands: Vec<Cand> = Vec::new();
    let mut pos = 0usize;
    let mut sentence_start = true;
    let mut cur = String::new();
    let mut flush = |cur: &mut String, sentence_start: &mut bool, pos: &mut usize, end: bool| {
        if !cur.is_empty() {
            let raw = std::mem::take(cur);
            let lower = raw.to_lowercase();
            let len = lower.chars().count();
            if len >= 3 && !is_stop(&lower) {
                let capital = raw.chars().next().is_some_and(char::is_uppercase)
                    && !*sentence_start
                    && raw.chars().skip(1).any(char::is_lowercase);
                let has_digit = lower.chars().any(|c| c.is_ascii_digit());
                let mut score = 1.0 + (len.min(12) as f32) / 12.0;
                if capital {
                    score += 1.5;
                }
                if has_digit {
                    score += 0.8;
                }
                let st = stem(&lower);
                if let Some(existing) = cands.iter_mut().find(|c: &&mut Cand| c.stem == st) {
                    existing.score += 0.5;
                } else {
                    cands.push(Cand {
                        word: lower,
                        stem: st,
                        score,
                        pos: *pos,
                    });
                }
            }
            *pos += 1;
            *sentence_start = false;
        }
        if end {
            *sentence_start = true;
        }
    };
    for c in text.chars() {
        if c.is_alphanumeric() {
            cur.push(c);
        } else {
            flush(&mut cur, &mut sentence_start, &mut pos, false);
            if matches!(c, '.' | '!' | '?' | '\n') {
                sentence_start = true;
            }
        }
    }
    flush(&mut cur, &mut sentence_start, &mut pos, true);
    cands.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.pos.cmp(&b.pos))
    });
    cands.into_iter().take(max).map(|c| c.word).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stemmer_conflates_common_inflections() {
        for group in [
            &["shop", "shops", "shopping", "shopped"][..],
            &["study", "studies", "studying"][..],
            &["drive", "driving", "drives", "driver"][..],
            &["car", "cars"][..],
            &["prepare", "prepared", "preparing", "preparation"][..],
            &["price", "prices", "pricing"][..],
        ] {
            let first = stem(group[0]);
            for w in group {
                assert_eq!(stem(w), first, "{w} should stem like {}", group[0]);
            }
        }
        assert_ne!(stem("chemistry"), stem("car"));
        assert_eq!(stem("15k"), "15k");
    }

    #[test]
    fn normalisation_ignores_dates_and_markers() {
        assert_eq!(
            norm_fact("- (2026-12-05) User is shopping for a used hybrid."),
            norm_fact("User is shopping for a used hybrid")
        );
        assert_eq!(date_prefix("(2026-12-05) x"), Some("2026-12-05"));
        assert_eq!(date_prefix("(maybe) x"), None);
    }

    #[test]
    fn trigram_similarity_handles_typos() {
        let a = trigrams("chemistry");
        let b = trigrams("chemestry");
        let c = trigrams("hybrid");
        assert!(dice(&a, &b) > 0.55);
        assert!(dice(&a, &c) < 0.2);
    }

    #[test]
    fn keywords_come_from_the_text_only() {
        let text = "Shopping for a used Toyota Prius around $15k with adaptive cruise.";
        let kw = extract_keywords(text, 6);
        assert!(!kw.is_empty());
        let low = text.to_lowercase();
        for k in &kw {
            assert!(low.contains(k.as_str()), "{k} must occur in the text");
        }
        assert!(kw.contains(&"toyota".to_string()));
    }
}
