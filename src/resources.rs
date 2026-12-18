//! Study-resource library, retrieval and tools.
//!
//! * `library_json` — the aggregated payload behind `GET /api/library`.
//! * (retrieval, digest and the model-facing tools live further down this file.)
use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::{
    learner::{Document, LearnerData, new_id, now, today_local},
    tools::{ToolContext, ToolOutcome},
};

// ---------------------------------------------------------------------------------------
// Shared document helpers
// ---------------------------------------------------------------------------------------

fn is_upload(d: &Document) -> bool {
    d.source_kind == "upload" || d.kind == "upload" || !d.file_name.is_empty()
}

/// Where a document came from: `upload | canvas | user | ai`.
pub(crate) fn doc_source(d: &Document) -> &'static str {
    let tag = |s: &str| d.source == s || d.source_kind == s || d.kind == s;
    if tag("canvas") {
        "canvas"
    } else if tag("ai") || tag("tutor") || tag("generated") {
        "ai"
    } else if is_upload(d) {
        "upload"
    } else {
        "user"
    }
}

/// What it is in the library: `file | note | link | canvas`.
pub(crate) fn doc_kind(d: &Document) -> &'static str {
    if doc_source(d) == "canvas" {
        "canvas"
    } else if d.kind == "link" || d.source_kind == "link" {
        "link"
    } else if is_upload(d) {
        "file"
    } else {
        "note"
    }
}

/// Processing state: `ready | pending | failed | skipped`.
pub(crate) fn doc_status(d: &Document) -> &'static str {
    match d.processing_status.as_str() {
        "ready" => "ready",
        "failed" | "error" => "failed",
        "skipped" => "skipped",
        "" => {
            if d.content.trim().is_empty() && is_upload(d) {
                "pending"
            } else {
                "ready"
            }
        }
        _ => "pending",
    }
}

fn doc_chars(d: &Document) -> usize {
    if d.text_chars > 0 {
        d.text_chars
    } else {
        d.content.chars().count()
    }
}

// ---------------------------------------------------------------------------------------
// GET /api/library
// ---------------------------------------------------------------------------------------

const LIBRARY_FILE_CAP: usize = 200;

/// Effective subject of an item: `Some(Some(id))` for an active class, `Some(None)` for
/// unassigned (also when the id no longer exists), `None` when it belongs to an archived class
/// and should be hidden.
fn visible_subject<'a>(
    data: &'a LearnerData,
    subject_id: Option<&'a str>,
) -> Option<Option<&'a str>> {
    match subject_id.filter(|s| !s.is_empty()) {
        None => Some(None),
        Some(id) => match data.subject(id) {
            Some(s) if s.archived => None,
            Some(s) => Some(Some(s.id.as_str())),
            None => Some(None),
        },
    }
}

fn live_card_stats(data: &LearnerData, card_ids: &[String], today: &str) -> (usize, usize) {
    let ids: HashSet<&str> = card_ids.iter().map(String::as_str).collect();
    let mut cards = 0;
    let mut due = 0;
    for r in &data.review_items {
        if !r.archived && ids.contains(r.id.as_str()) {
            cards += 1;
            if r.due.as_str() <= today {
                due += 1;
            }
        }
    }
    (cards, due)
}

/// One aggregated payload of everything the student can study. `subject` (a subject id) filters
/// files/decks/quizzes; `counts` are always computed for every active subject.
pub fn library_json(data: &LearnerData, subject: Option<&str>) -> Value {
    let today = today_local();
    let filter = subject.map(str::trim).filter(|s| !s.is_empty());
    let keep = |sid: Option<&str>| filter.is_none_or(|f| sid == Some(f));

    // ---- files ----
    let mut docs: Vec<(&Document, Option<&str>)> = data
        .documents
        .iter()
        .filter_map(|d| visible_subject(data, d.subject_id.as_deref()).map(|s| (d, s)))
        .collect();
    docs.sort_by(|a, b| {
        b.0.created_at
            .cmp(&a.0.created_at)
            .then(b.0.updated_at.cmp(&a.0.updated_at))
            .then(a.0.id.cmp(&b.0.id))
    });

    // ---- decks / quizzes ----
    struct DeckRow<'a> {
        deck: &'a crate::workspace::FlashcardDeck,
        cards: usize,
        due: usize,
    }
    let mut decks: Vec<DeckRow> = data
        .decks
        .iter()
        .filter(|d| !d.archived)
        .filter_map(|d| {
            visible_subject(data, Some(&d.subject_id))?;
            let (cards, due) = live_card_stats(data, &d.card_ids, &today);
            (cards > 0).then_some(DeckRow {
                deck: d,
                cards,
                due,
            })
        })
        .collect();
    decks.sort_by(|a, b| {
        b.deck
            .updated_at
            .cmp(&a.deck.updated_at)
            .then(a.deck.id.cmp(&b.deck.id))
    });
    let mut quizzes: Vec<&crate::workspace::Quiz> = data
        .quizzes
        .iter()
        .filter(|q| !q.archived && !q.questions.is_empty())
        .filter(|q| visible_subject(data, Some(&q.subject_id)).is_some())
        .collect();
    quizzes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
    let mut guides: Vec<&crate::workspace::StudyGuide> = data
        .guides
        .iter()
        .filter(|g| !g.archived && !g.sections.is_empty())
        .filter(|g| visible_subject(data, Some(&g.subject_id)).is_some())
        .collect();
    guides.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));

    // ---- per-subject counts ----
    let mut docs_by: HashMap<&str, usize> = HashMap::new();
    for (_, sid) in &docs {
        if let Some(sid) = sid {
            *docs_by.entry(sid).or_default() += 1;
        }
    }
    let mut decks_by: HashMap<&str, usize> = HashMap::new();
    for r in &decks {
        *decks_by.entry(r.deck.subject_id.as_str()).or_default() += 1;
    }
    let mut quizzes_by: HashMap<&str, usize> = HashMap::new();
    for q in &quizzes {
        *quizzes_by.entry(q.subject_id.as_str()).or_default() += 1;
    }
    let mut guides_by: HashMap<&str, usize> = HashMap::new();
    for g in &guides {
        *guides_by.entry(g.subject_id.as_str()).or_default() += 1;
    }
    let mut due_by: HashMap<&str, usize> = HashMap::new();
    for r in data.due_reviews(None) {
        *due_by.entry(r.subject_id.as_str()).or_default() += 1;
    }
    let subjects: Vec<Value> = data
        .active_subjects()
        .into_iter()
        .map(|s| {
            let id = s.id.as_str();
            json!({
                "id": s.id, "name": s.name, "emoji": s.emoji, "color": s.color,
                "counts": {
                    "files": docs_by.get(id).copied().unwrap_or(0),
                    "decks": decks_by.get(id).copied().unwrap_or(0),
                    "quizzes": quizzes_by.get(id).copied().unwrap_or(0),
                    "guides": guides_by.get(id).copied().unwrap_or(0),
                    "dueCards": due_by.get(id).copied().unwrap_or(0),
                }
            })
        })
        .collect();

    // ---- serialise the (filtered) lists ----
    let filtered_docs: Vec<&(&Document, Option<&str>)> =
        docs.iter().filter(|(_, sid)| keep(*sid)).collect();
    let truncated = filtered_docs.len() > LIBRARY_FILE_CAP;
    let files: Vec<Value> = filtered_docs
        .iter()
        .take(LIBRARY_FILE_CAP)
        .map(|(d, sid)| {
            json!({
                "id": d.id,
                "subjectId": sid,
                "title": d.title,
                "fileName": d.file_name,
                "kind": doc_kind(d),
                "source": doc_source(d),
                "docType": d.doc_type,
                "status": doc_status(d),
                "note": d.processing_note,
                "chars": doc_chars(d),
                "pages": d.pages.max(0),
                "size": d.size,
                "addedAt": d.created_at,
                "url": d.url,
                "folder": d.folder,
            })
        })
        .collect();
    let decks_out: Vec<Value> = decks
        .iter()
        .filter(|r| keep(Some(r.deck.subject_id.as_str())))
        .map(|r| {
            json!({
                "id": r.deck.id,
                "subjectId": r.deck.subject_id,
                "title": r.deck.title,
                "cards": r.cards,
                "due": r.due,
                "updatedAt": r.deck.updated_at,
            })
        })
        .collect();
    let quizzes_out: Vec<Value> = quizzes
        .iter()
        .filter(|q| keep(Some(q.subject_id.as_str())))
        .map(|q| {
            let mut attempts: Vec<&crate::workspace::QuizAttempt> = data
                .quiz_attempts
                .iter()
                .filter(|a| a.quiz_id == q.id)
                .collect();
            attempts.sort_by_key(|a| a.completed_at.max(a.started_at));
            let last_score = attempts.last().map(|a| a.score.clamp(0.0, 1.0));
            json!({
                "id": q.id,
                "subjectId": q.subject_id,
                "title": q.title,
                "questions": q.questions.len(),
                "attempts": attempts.len(),
                "lastScore": last_score,
                "updatedAt": q.updated_at,
            })
        })
        .collect();
    let guides_out: Vec<Value> = guides
        .iter()
        .filter(|g| keep(Some(g.subject_id.as_str())))
        .map(|g| {
            json!({
                "id": g.id,
                "subjectId": g.subject_id,
                "title": g.title,
                "description": g.description,
                "sections": g.sections.len(),
                "checks": g.sections.iter().map(|s| s.checks.len()).sum::<usize>(),
                "quizId": g.quiz_id,
                "deckId": g.deck_id,
                "updatedAt": g.updated_at,
            })
        })
        .collect();

    let mut out = json!({
        "subjects": subjects,
        "files": files,
        "decks": decks_out,
        "quizzes": quizzes_out,
        "guides": guides_out,
    });
    if truncated {
        out["truncated"] = json!(true);
    }
    out
}

// ---------------------------------------------------------------------------------------
// Text analysis: tokens, stop-words, light stemming
// ---------------------------------------------------------------------------------------

fn is_stop(w: &str) -> bool {
    matches!(
        w,
        "a" | "about"
            | "above"
            | "after"
            | "again"
            | "against"
            | "all"
            | "also"
            | "am"
            | "an"
            | "and"
            | "any"
            | "anything"
            | "are"
            | "as"
            | "at"
            | "be"
            | "because"
            | "been"
            | "before"
            | "being"
            | "below"
            | "between"
            | "both"
            | "but"
            | "by"
            | "can"
            | "cant"
            | "could"
            | "did"
            | "do"
            | "does"
            | "doesnt"
            | "doing"
            | "dont"
            | "down"
            | "during"
            | "each"
            | "few"
            | "for"
            | "from"
            | "further"
            | "get"
            | "give"
            | "had"
            | "has"
            | "have"
            | "having"
            | "he"
            | "help"
            | "her"
            | "here"
            | "hers"
            | "him"
            | "his"
            | "how"
            | "i"
            | "if"
            | "in"
            | "into"
            | "is"
            | "isnt"
            | "it"
            | "its"
            | "just"
            | "let"
            | "me"
            | "more"
            | "most"
            | "my"
            | "need"
            | "no"
            | "nor"
            | "not"
            | "now"
            | "of"
            | "off"
            | "on"
            | "once"
            | "only"
            | "or"
            | "other"
            | "our"
            | "out"
            | "over"
            | "own"
            | "please"
            | "same"
            | "she"
            | "should"
            | "show"
            | "so"
            | "some"
            | "something"
            | "such"
            | "tell"
            | "than"
            | "that"
            | "the"
            | "their"
            | "them"
            | "then"
            | "there"
            | "these"
            | "they"
            | "this"
            | "those"
            | "through"
            | "to"
            | "too"
            | "under"
            | "until"
            | "up"
            | "us"
            | "very"
            | "want"
            | "was"
            | "we"
            | "were"
            | "what"
            | "when"
            | "where"
            | "which"
            | "while"
            | "who"
            | "whom"
            | "why"
            | "will"
            | "with"
            | "wont"
            | "would"
            | "you"
            | "your"
            | "yours"
    )
}

/// Fold common accented Latin letters so "canción" matches "cancion".
fn fold_char(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'ı' => 'i',
        'ł' => 'l',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ř' => 'r',
        'š' | 'ś' => 's',
        'ť' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'ž' | 'ź' | 'ż' => 'z',
        _ => c,
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF)
}

fn has_vowel(s: &str) -> bool {
    s.bytes()
        .any(|b| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'y'))
}

fn undouble(s: &mut String) {
    let b = s.as_bytes();
    if b.len() >= 2 {
        let (x, y) = (b[b.len() - 2], b[b.len() - 1]);
        if x == y && !matches!(x, b'l' | b's' | b'z' | b'a' | b'e' | b'i' | b'o' | b'u') {
            s.pop();
        }
    }
}

/// Very light suffix stripping (plurals, -ing, -ed, trailing e/y). Queries and documents both go
/// through it, so it only has to be consistent, not linguistically perfect.
fn stem(w: &str) -> String {
    if w.len() <= 3 || !w.bytes().all(|b| b.is_ascii_lowercase()) {
        return w.to_string();
    }
    let mut s = w.to_string();
    let n = s.len();
    if s.ends_with("ies") && n > 4 {
        s.truncate(n - 2);
    } else if s.ends_with("sses") {
        s.truncate(n - 2);
    } else if n > 4 && (s.ends_with("ches") || s.ends_with("shes") || s.ends_with("xes")) {
        s.truncate(n - 2);
    } else if s.ends_with('s') && !(s.ends_with("ss") || s.ends_with("us") || s.ends_with("is")) {
        s.pop();
    }
    let n = s.len();
    if n > 5 && s.ends_with("ing") && has_vowel(&s[..n - 3]) {
        s.truncate(n - 3);
        undouble(&mut s);
    } else if n > 4 && s.ends_with("ed") && has_vowel(&s[..n - 2]) {
        s.truncate(n - 2);
        undouble(&mut s);
    }
    let n = s.len();
    if n > 3 && s.ends_with('e') {
        s.pop();
    } else if n > 3
        && s.ends_with('y')
        && !matches!(s.as_bytes()[n - 2], b'a' | b'e' | b'i' | b'o' | b'u')
    {
        s.pop();
        s.push('i');
    }
    s
}

fn push_token(out: &mut Vec<String>, tok: &str) {
    let n = tok.chars().count();
    if n > 48 {
        return;
    }
    if tok.chars().all(is_cjk) {
        if n == 1 {
            out.push(tok.to_string());
        } else {
            let cs: Vec<char> = tok.chars().collect();
            for w in cs.windows(2) {
                out.push(w.iter().collect());
            }
        }
        return;
    }
    if n < 2 && !tok.chars().all(|c| c.is_ascii_digit()) {
        return;
    }
    if is_stop(tok) {
        return;
    }
    out.push(stem(tok));
}

/// Lowercase, accent-folded, stop-word-free, lightly stemmed alphanumeric tokens in document
/// order. CJK runs become character bigrams.
pub(crate) fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() {
            for lc in c.to_lowercase() {
                cur.push(fold_char(lc));
            }
        } else if (c == '\'' || c == '’') && !cur.is_empty() {
            // keep "don't" / "student's" in one token
        } else if !cur.is_empty() {
            push_token(&mut out, &cur);
            cur.clear();
        }
    }
    out
}

fn unique(tokens: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    tokens
        .iter()
        .filter(|t| seen.insert(t.as_str()))
        .cloned()
        .collect()
}

fn unique_ids(ids: &[Option<u32>]) -> Vec<u32> {
    let mut seen = HashSet::new();
    ids.iter()
        .flatten()
        .copied()
        .filter(|i| seen.insert(*i))
        .collect()
}

fn clip(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Trim every line and drop blank lines; keeps verbatim text compact in a prompt.
fn tidy(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------------------
// Chunking: paragraph/sentence-aware pieces with overlap, plus ~3.5k-char "parts" for reading
// ---------------------------------------------------------------------------------------

const READ_PART_CHARS: usize = 3500;
const CHUNK_MAX: usize = 900;
const CHUNK_SOFT: usize = 700;
const CHUNK_OVERLAP: usize = 180;
/// Lines longer than a chunk are cut into sentence-sized units of about this many chars.
const SPLIT_WINDOW: usize = 170;

fn byte_after_chars(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len())
}

/// Best place to cut `window` at or after `min_cut` bytes: paragraph break, line break, sentence
/// end, whitespace, else a hard cut.
fn best_cut(window: &str, min_cut: usize) -> usize {
    if let Some(i) = window.rfind("\n\n").filter(|&i| i >= min_cut) {
        return i;
    }
    if let Some(i) = window.rfind('\n').filter(|&i| i >= min_cut) {
        return i;
    }
    let mut sentence = None;
    let mut space = None;
    let mut prev: Option<char> = None;
    for (i, c) in window.char_indices() {
        if i >= min_cut {
            if c.is_whitespace() {
                space = Some(i);
                if prev.is_some_and(|p| matches!(p, '.' | '!' | '?' | ';' | '。' | '！' | '？'))
                {
                    sentence = Some(i);
                }
            } else if matches!(c, '。' | '！' | '？') {
                sentence = Some(i + c.len_utf8());
            }
        }
        prev = Some(c);
    }
    sentence.or(space).unwrap_or(window.len())
}

/// Byte ranges of the ~3.5k-char reading parts of `text` (part numbers are 1-based indexes into
/// this list). Used by `read_resource` and to label search hits, so "part 2/7" means the same
/// thing in both.
pub(crate) fn doc_parts(text: &str) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let end_all = text.trim_end().len();
    let mut start = text.len() - text.trim_start().len();
    while start < end_all {
        let rest = &text[start..end_all];
        let window_end = byte_after_chars(rest, READ_PART_CHARS);
        if window_end >= rest.len() {
            parts.push((start, end_all));
            break;
        }
        let window = &rest[..window_end];
        let cut = best_cut(window, byte_after_chars(window, READ_PART_CHARS / 2));
        let end = start + cut;
        // Never leave a tiny last part: fold it in.
        if text[end..end_all].trim().chars().count() < 700 {
            parts.push((start, end_all));
            break;
        }
        parts.push((start, end));
        start = end + (text[end..].len() - text[end..].trim_start().len());
    }
    parts
}

#[derive(Clone, Debug)]
struct Unit {
    start: usize,
    end: usize,
    clen: usize,
    /// First line after a blank line (or the very first line).
    para: bool,
    /// Index into `Parsed::headings` when this unit is itself a heading line.
    head: Option<usize>,
}

struct Parsed {
    units: Vec<Unit>,
    headings: Vec<String>,
    /// Heading in effect at (or before) each unit.
    ctx: Vec<Option<usize>>,
}

fn is_all_caps(t: &str) -> bool {
    let letters = t.chars().filter(|c| c.is_alphabetic()).count();
    let upper = t.chars().filter(|c| c.is_uppercase()).count();
    letters >= 3 && upper * 10 >= letters * 8
}

/// If `line` looks like a heading, slide or page marker, return it cleaned.
fn heading_text(line: &str) -> Option<String> {
    let t = line.trim();
    let n = t.chars().count();
    if n == 0 || n > 90 {
        return None;
    }
    let clean = |s: &str| {
        s.trim_matches(|c: char| {
            matches!(c, '#' | '=' | '-' | '*' | '_' | '~' | ':') || c.is_whitespace()
        })
        .to_string()
    };
    if t.starts_with('#') {
        let h = clean(t);
        return (!h.is_empty()).then_some(h);
    }
    if (t.starts_with("---") || t.starts_with("===") || t.starts_with("***"))
        && (t.ends_with("---") || t.ends_with("===") || t.ends_with("***"))
    {
        let h = clean(t);
        return (!h.is_empty()).then_some(h);
    }
    let words = t.split_whitespace().count();
    let lower = t.to_lowercase();
    for kw in [
        "slide", "page", "week", "unit", "chapter", "module", "lesson", "section", "part", "day",
        "lecture", "topic",
    ] {
        if let Some(rest) = lower.strip_prefix(kw) {
            let rest = rest.trim_start_matches([' ', '.', '#']);
            if words <= 10 && rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return Some(clean(t));
            }
        }
    }
    if n <= 70 && words <= 10 && !t.ends_with(['.', '?', '!', ',', ';']) {
        if t.ends_with(':') && words <= 8 {
            return Some(clean(t));
        }
        if is_all_caps(t) {
            return Some(clean(t));
        }
        // "1. Introduction", "2) The executive branch"
        if t.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            let rest = t.trim_start_matches(|c: char| c.is_ascii_digit());
            if (rest.starts_with(". ") || rest.starts_with(") ")) && words <= 8 {
                return Some(clean(t));
            }
        }
    }
    None
}

/// Split a long line into sentence-ish pieces of at most `CHUNK_MAX` chars; returns byte ranges
/// relative to `s`.
fn split_long(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < s.len() {
        let rest = &s[start..];
        let window_end = byte_after_chars(rest, SPLIT_WINDOW);
        if window_end >= rest.len() {
            out.push((start, s.len()));
            break;
        }
        let window = &rest[..window_end];
        let cut = best_cut(window, byte_after_chars(window, SPLIT_WINDOW / 2));
        let end = start + cut;
        let piece = s[start..end].trim_end();
        if !piece.trim().is_empty() {
            out.push((start, start + piece.len()));
        }
        start = end + (s[end..].len() - s[end..].trim_start().len());
    }
    out
}

fn parse_units(text: &str) -> Parsed {
    let mut units: Vec<Unit> = Vec::new();
    let mut headings: Vec<String> = Vec::new();
    let mut ctx: Vec<Option<usize>> = Vec::new();
    let mut cur: Option<usize> = None;
    let mut off = 0usize;
    let mut para = true;
    for raw in text.split_inclusive('\n') {
        let line_start = off;
        off += raw.len();
        let line = raw.trim();
        if line.is_empty() {
            para = true;
            continue;
        }
        let start = line_start + (raw.len() - raw.trim_start().len());
        let clen = line.chars().count();
        if clen <= CHUNK_MAX {
            let head = heading_text(line).map(|h| {
                headings.push(h);
                headings.len() - 1
            });
            if head.is_some() {
                cur = head;
            }
            units.push(Unit {
                start,
                end: start + line.len(),
                clen,
                para,
                head,
            });
            ctx.push(cur);
        } else {
            for (i, (a, b)) in split_long(line).into_iter().enumerate() {
                units.push(Unit {
                    start: start + a,
                    end: start + b,
                    clen: line[a..b].chars().count(),
                    para: para && i == 0,
                    head: None,
                });
                ctx.push(cur);
            }
        }
        para = false;
    }
    Parsed {
        units,
        headings,
        ctx,
    }
}

#[derive(Clone, Debug)]
struct ChunkSpan {
    start: usize,
    end: usize,
    /// Heading in effect at the start of the chunk.
    heading: Option<String>,
    /// Headings that occur inside the chunk.
    inner: Vec<String>,
}

/// Cut `text` into ~700–900 char chunks on paragraph/line/sentence boundaries, with a small
/// overlap when a paragraph has to be split.
fn chunk_text(text: &str) -> Vec<ChunkSpan> {
    let p = parse_units(text);
    let n = p.units.len();
    // (first unit, end unit exclusive)
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    let mut prev_end = 0;
    while i < n {
        let mut len = 0usize;
        let mut j = i;
        let mut forced = false;
        while j < n {
            let u = &p.units[j];
            if j > i {
                if len + 1 + u.clen > CHUNK_MAX {
                    forced = true;
                    break;
                }
                if len >= CHUNK_SOFT && (u.para || u.head.is_some()) {
                    break;
                }
                len += 1;
            }
            len += u.clen;
            j += 1;
        }
        // Don't strand a heading at the end of a chunk (but always keep one fresh unit).
        let mut end_j = j;
        let min_end = prev_end.max(i) + 1;
        while end_j > min_end && p.units[end_j - 1].head.is_some() {
            end_j -= 1;
        }
        ranges.push((i, end_j));
        prev_end = end_j;
        if end_j >= n {
            break;
        }
        let mut next = end_j;
        if forced && end_j == j {
            // Mid-paragraph split: repeat the last sentence or two at the start of the next chunk.
            let budget = CHUNK_OVERLAP.min(CHUNK_MAX.saturating_sub(p.units[j].clen + 1));
            let mut taken = 0usize;
            let mut k = end_j;
            while k > i + 1 {
                let c = p.units[k - 1].clen + 1;
                if taken + c > budget {
                    break;
                }
                taken += c;
                k -= 1;
            }
            next = k.max(i + 1);
        }
        i = next;
    }
    // A tiny tail that is mostly overlap is folded into the previous chunk.
    if ranges.len() > 1 {
        let (lf, le) = ranges[ranges.len() - 1];
        let (_, pe) = ranges[ranges.len() - 2];
        let fresh: usize = p.units[lf.max(pe).min(le)..le]
            .iter()
            .map(|u| u.clen + 1)
            .sum();
        if fresh < 120 {
            ranges.pop();
            if let Some(last) = ranges.last_mut() {
                last.1 = last.1.max(le);
            }
        }
    }
    ranges
        .into_iter()
        .map(|(a, b)| ChunkSpan {
            start: p.units[a].start,
            end: p.units[b - 1].end,
            heading: p.ctx[a].map(|h| p.headings[h].clone()),
            inner: p.units[a..b]
                .iter()
                .filter_map(|u| u.head.map(|h| p.headings[h].clone()))
                .collect(),
        })
        .collect()
}

/// Distinct content headings of a document, in order (for digests).
fn doc_headings(text: &str, max: usize) -> Vec<String> {
    let p = parse_units(text);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for h in &p.headings {
        // Bare page/slide markers say nothing about content.
        let lower = h.to_lowercase();
        if (lower.starts_with("page ") || lower.starts_with("slide "))
            && h.split_whitespace().count() <= 2
        {
            continue;
        }
        if seen.insert(lower) {
            out.push(h.clone());
            if out.len() >= max {
                break;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// Corpus + BM25 ranking
// ---------------------------------------------------------------------------------------

/// One retrievable thing: a document, a flashcard deck or a quiz, flattened to text.
struct Item<'a> {
    id: String,
    title: String,
    kind: &'static str,
    doc_type: String,
    text: std::borrow::Cow<'a, str>,
    updated: i64,
}

/// One retrieved passage. (`pub` items below are consumed by the agent loop.)
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Passage {
    pub doc_id: String,
    pub title: String,
    /// 1-based reading part this passage sits in (same numbering as `read_resource`).
    pub part: usize,
    pub total_parts: usize,
    pub text: String,
    pub score: f32,
    /// file | note | link | canvas | deck | quiz
    pub kind: &'static str,
}

fn in_scope(data: &LearnerData, item_subject: Option<&str>, scope: Option<&str>) -> bool {
    match visible_subject(data, item_subject) {
        None => false,
        Some(eff) => match scope.filter(|s| !s.is_empty()) {
            None => true,
            // A class tutor also sees unassigned notes.
            Some(s) => eff.is_none() || eff == Some(s),
        },
    }
}

fn deck_text(data: &LearnerData, d: &crate::workspace::FlashcardDeck) -> String {
    let ids: HashSet<&str> = d.card_ids.iter().map(String::as_str).collect();
    let mut out = String::new();
    for r in data
        .review_items
        .iter()
        .filter(|r| !r.archived && ids.contains(r.id.as_str()))
        .take(400)
    {
        out.push_str(&format!(
            "Q: {}\nA: {}\n\n",
            r.question.trim(),
            r.answer.trim()
        ));
    }
    out
}

fn quiz_text(q: &crate::workspace::Quiz) -> String {
    let mut out = String::new();
    for (i, qq) in q.questions.iter().take(200).enumerate() {
        out.push_str(&format!("Q{}: {}\n", i + 1, qq.prompt.trim()));
        if !qq.options.is_empty() {
            out.push_str(&format!("Options: {}\n", qq.options.join(" | ")));
        }
        out.push_str(&format!("A: {}\n", qq.answer.trim()));
        if !qq.explanation.trim().is_empty() {
            out.push_str(&format!("Why: {}\n", qq.explanation.trim()));
        }
        out.push('\n');
    }
    out
}

fn build_items<'a>(data: &'a LearnerData, scope: Option<&str>) -> Vec<Item<'a>> {
    let mut items = Vec::new();
    for d in &data.documents {
        if d.content.trim().is_empty() || !in_scope(data, d.subject_id.as_deref(), scope) {
            continue;
        }
        items.push(Item {
            id: d.id.clone(),
            title: d.title.clone(),
            kind: doc_kind(d),
            doc_type: d.doc_type.replace('_', " "),
            text: std::borrow::Cow::Borrowed(d.content.as_str()),
            updated: d.updated_at.max(d.created_at),
        });
    }
    for dk in data.decks.iter().filter(|d| !d.archived) {
        if !in_scope(data, Some(&dk.subject_id), scope) {
            continue;
        }
        let text = deck_text(data, dk);
        if text.trim().is_empty() {
            continue;
        }
        items.push(Item {
            id: dk.id.clone(),
            title: dk.title.clone(),
            kind: "deck",
            doc_type: "flashcards".into(),
            text: text.into(),
            updated: dk.updated_at,
        });
    }
    for q in data.quizzes.iter().filter(|q| !q.archived) {
        if !in_scope(data, Some(&q.subject_id), scope) {
            continue;
        }
        let text = quiz_text(q);
        if text.trim().is_empty() {
            continue;
        }
        items.push(Item {
            id: q.id.clone(),
            title: q.title.clone(),
            kind: "quiz",
            doc_type: "quiz".into(),
            text: text.into(),
            updated: q.updated_at,
        });
    }
    items
}

struct IndexedChunk {
    item: usize,
    start: usize,
    end: usize,
    heading: Option<String>,
    /// Interned content tokens in order.
    tokens: Vec<u32>,
    tf: HashMap<u32, u32>,
    /// Terms of the headings in/above this chunk (boosted).
    fields: HashSet<u32>,
}

struct Index<'a> {
    items: &'a [Item<'a>],
    chunks: Vec<IndexedChunk>,
    parts: Vec<Vec<(usize, usize)>>,
    /// Token -> id; every token that can match anything is in here.
    vocab: HashMap<String, u32>,
    /// Per item: title and doc-type terms (boosted, shared by all its chunks).
    title_terms: Vec<HashSet<u32>>,
}

impl<'a> Index<'a> {
    fn build(items: &'a [Item<'a>]) -> Self {
        let mut vocab: HashMap<String, u32> = HashMap::new();
        let mut intern = |t: String| -> u32 {
            let next = vocab.len() as u32;
            *vocab.entry(t).or_insert(next)
        };
        let mut chunks = Vec::new();
        let mut parts = Vec::new();
        let mut title_terms = Vec::new();
        for (ii, it) in items.iter().enumerate() {
            parts.push(doc_parts(&it.text));
            title_terms.push(
                tokenize(&format!("{} {}", it.title, it.doc_type))
                    .into_iter()
                    .map(&mut intern)
                    .collect::<HashSet<u32>>(),
            );
            for span in chunk_text(&it.text) {
                let tokens: Vec<u32> = tokenize(&it.text[span.start..span.end])
                    .into_iter()
                    .map(&mut intern)
                    .collect();
                let mut tf: HashMap<u32, u32> = HashMap::new();
                for t in &tokens {
                    *tf.entry(*t).or_default() += 1;
                }
                let mut fields: HashSet<u32> = HashSet::new();
                if let Some(h) = &span.heading {
                    fields.extend(tokenize(h).into_iter().map(&mut intern));
                }
                for h in &span.inner {
                    fields.extend(tokenize(h).into_iter().map(&mut intern));
                }
                chunks.push(IndexedChunk {
                    item: ii,
                    start: span.start,
                    end: span.end,
                    heading: span.heading,
                    tokens,
                    tf,
                    fields,
                });
            }
        }
        Index {
            items,
            chunks,
            parts,
            vocab,
            title_terms,
        }
    }

    fn passage(&self, ci: usize, score: f32) -> Passage {
        let c = &self.chunks[ci];
        let it = &self.items[c.item];
        let parts = &self.parts[c.item];
        let part = parts.partition_point(|p| p.0 <= c.start).max(1);
        let raw = tidy(&it.text[c.start..c.end]);
        let text = match &c.heading {
            Some(h)
                if !raw
                    .chars()
                    .take(h.chars().count() + 8)
                    .collect::<String>()
                    .contains(h.as_str()) =>
            {
                format!("({h}) {raw}")
            }
            _ => raw,
        };
        Passage {
            doc_id: it.id.clone(),
            title: it.title.clone(),
            part,
            total_parts: parts.len().max(1),
            text,
            score,
            kind: it.kind,
        }
    }

    /// BM25-style ranking with title/heading, phrase, doc-type and recency adjustments.
    fn search(&self, query: &str, k: usize, per_item_cap: usize) -> Vec<Passage> {
        let q_seq = tokenize(query);
        if k == 0 || q_seq.is_empty() || self.chunks.is_empty() {
            return Vec::new();
        }
        // Query tokens that never occur anywhere in the corpus cannot match.
        let q_ids: Vec<Option<u32>> = q_seq.iter().map(|t| self.vocab.get(t).copied()).collect();
        let term_ids: Vec<u32> = unique_ids(&q_ids);
        if term_ids.is_empty() {
            return Vec::new();
        }
        let n = self.chunks.len() as f32;
        let avgdl = (self.chunks.iter().map(|c| c.tokens.len()).sum::<usize>() as f32 / n).max(1.0);
        let idf: HashMap<u32, f32> = term_ids
            .iter()
            .map(|t| {
                let df = self.chunks.iter().filter(|c| c.tf.contains_key(t)).count() as f32;
                (*t, (1.0 + (n - df + 0.5) / (df + 0.5)).ln().max(0.05))
            })
            .collect();
        let (min_u, max_u) = self
            .items
            .iter()
            .fold((i64::MAX, i64::MIN), |(lo, hi), it| {
                (lo.min(it.updated), hi.max(it.updated))
            });
        let (k1, b) = (1.2f32, 0.75f32);
        let phrase: Option<Vec<u32>> = if q_ids.len() >= 2 {
            q_ids.iter().copied().collect()
        } else {
            None
        };
        let mut scored: Vec<(usize, f32)> = Vec::new();
        for (ci, c) in self.chunks.iter().enumerate() {
            let dl = c.tokens.len().max(1) as f32;
            let mut base = 0.0f32;
            for t in &term_ids {
                if let Some(&tf) = c.tf.get(t) {
                    let tf = tf as f32;
                    base += idf[t] * (tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * dl / avgdl));
                }
            }
            let title = &self.title_terms[c.item];
            let field: f32 = term_ids
                .iter()
                .filter(|t| c.fields.contains(*t) || title.contains(*t))
                .map(|t| idf[t] * 1.2)
                .sum();
            if base + field <= 0.0 {
                continue;
            }
            let mut score = base + field;
            if base > 0.0 && q_ids.len() >= 2 {
                let mut pairs = 0;
                for w in q_ids.windows(2) {
                    let (Some(x), Some(y)) = (w[0], w[1]) else {
                        continue;
                    };
                    if x != y && c.tokens.windows(2).any(|cw| cw[0] == x && cw[1] == y) {
                        score += 0.6 * (idf[&x] + idf[&y]) / 2.0;
                        pairs += 1;
                        if pairs >= 3 {
                            break;
                        }
                    }
                }
                if let Some(seq) = &phrase
                    && c.tokens.windows(seq.len()).any(|cw| cw == seq.as_slice())
                {
                    score *= 1.4;
                }
            }
            let it = &self.items[c.item];
            if matches!(
                it.doc_type.as_str(),
                "review guide" | "syllabus" | "study guide"
            ) {
                score *= 1.10;
            }
            if matches!(it.kind, "deck" | "quiz") {
                score *= 0.85;
            }
            if max_u > min_u {
                let r = (it.updated - min_u) as f32 / (max_u - min_u) as f32;
                score *= 1.0 + 0.06 * r;
            }
            scored.push((ci, score));
        }
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        let Some(&(_, top)) = scored.first() else {
            return Vec::new();
        };
        scored.retain(|(_, s)| *s >= top * 0.3);
        // Diversity: at most `per_item_cap` chunks from one item, and (when real sources exist)
        // decks/quizzes, which mostly restate those sources, take at most a third of the slots.
        let derived = |ci: usize| matches!(self.items[self.chunks[ci].item].kind, "deck" | "quiz");
        let has_sources = self
            .items
            .iter()
            .any(|it| !matches!(it.kind, "deck" | "quiz"));
        let derived_cap = if has_sources {
            (k / 3).max(1)
        } else {
            usize::MAX
        };
        let mut picked: Vec<(usize, f32)> = Vec::new();
        let mut per: HashMap<usize, usize> = HashMap::new();
        let mut derived_n = 0usize;
        for &(ci, s) in &scored {
            if derived(ci) && derived_n >= derived_cap {
                continue;
            }
            let e = per.entry(self.chunks[ci].item).or_default();
            if *e < per_item_cap {
                *e += 1;
                if derived(ci) {
                    derived_n += 1;
                }
                picked.push((ci, s));
                if picked.len() >= k {
                    break;
                }
            }
        }
        picked
            .into_iter()
            .map(|(ci, s)| self.passage(ci, s))
            .collect()
    }
}

/// Words that describe "what to study" rather than any specific content ("government exam
/// topics", "what does the review cover"). A query made only of these, plus the class name, is
/// answered with the openings of the class's syllabus / review guide / notes.
fn meta_terms(data: &LearnerData, scope: Option<&str>) -> HashSet<String> {
    let mut set: HashSet<String> = tokenize(
        "exam exams test tests quiz quizzes topic topics cover covers covered review study studying \
         guide material materials unit units chapter chapters class course syllabus note notes final \
         midterm content contents subject prepare preparing prep learn know important main key \
         overview summary lesson lessons assignment homework",
    )
    .into_iter()
    .collect();
    for s in data.active_subjects() {
        if scope.is_none_or(|id| id == s.id) {
            set.extend(tokenize(&s.name));
        }
    }
    set
}

/// Top `k` passages across the student's files, notes, Canvas imports, decks and quizzes.
/// `subject_id = Some(class)` sees that class plus unassigned notes; `None` sees everything.
#[allow(dead_code)]
pub fn retrieve_passages(
    data: &LearnerData,
    subject_id: Option<&str>,
    query: &str,
    k: usize,
) -> Vec<Passage> {
    let scope = subject_id.filter(|s| !s.is_empty());
    let items = build_items(data, scope);
    let index = Index::build(&items);
    let hits = index.search(query, k, 3);
    // "government exam topics" says nothing about content: lead with what the class's key
    // documents (review guide, syllabus, notes) open with, then any real matches.
    let q_terms = unique(&tokenize(query));
    if k == 0 || q_terms.is_empty() || items.is_empty() {
        return hits;
    }
    let meta = meta_terms(data, scope);
    if !q_terms.iter().all(|t| meta.contains(t)) {
        return hits;
    }
    let mut out: Vec<Passage> = Vec::new();
    for d in scoped_docs(data, scope) {
        if out.len() >= k.min(3) {
            break;
        }
        let Some(ii) = index.items.iter().position(|it| it.id == d.id) else {
            continue;
        };
        if let Some(ci) = index.chunks.iter().position(|c| c.item == ii) {
            out.push(index.passage(ci, 0.5));
        }
    }
    for h in hits {
        if out.len() >= k {
            break;
        }
        if !out
            .iter()
            .any(|o| o.doc_id == h.doc_id && o.part == h.part && o.text == h.text)
        {
            out.push(h);
        }
    }
    out
}

/// Compact "[doc_id · Title · part 2/7] text" blocks for prompt injection (≤ ~3.5k chars).
#[allow(dead_code)]
pub fn format_passages(ps: &[Passage]) -> String {
    const BUDGET: usize = 3500;
    let mut out = String::new();
    let mut used = 0usize;
    for p in ps {
        let head = format!(
            "[{} · {} · part {}/{}] ",
            p.doc_id,
            clip(&p.title, 48),
            p.part,
            p.total_parts
        );
        let hl = head.chars().count();
        let remaining = BUDGET.saturating_sub(used);
        if remaining < hl + 80 {
            break;
        }
        let body = clip(&p.text, remaining - hl - 1);
        used += hl + body.chars().count() + 1;
        out.push_str(&head);
        out.push_str(&body);
        out.push('\n');
    }
    out.trim_end().to_string()
}

// ---------------------------------------------------------------------------------------
// Inventory text for prompts: library_context + subject_tutor_digest
// ---------------------------------------------------------------------------------------

const NO_MATERIALS: &str =
    "No materials yet — ask the student to drop files or import from Canvas.";

fn doc_priority(d: &Document) -> u8 {
    match d.doc_type.as_str() {
        "syllabus" | "review_guide" | "study_guide" => 0,
        "notes" | "slides" | "worksheet" => 1,
        "assignment" => 2,
        _ => 3,
    }
}

/// Short honest state shown next to a file: ready | processing | unreadable | no text | skipped.
fn doc_state_label(d: &Document) -> &'static str {
    match doc_status(d) {
        "ready" => {
            if d.content.trim().is_empty() {
                "no text"
            } else {
                "ready"
            }
        }
        "pending" => "processing",
        "failed" => "unreadable",
        _ => "skipped",
    }
}

/// Documents visible to `scope` (readable ones first, then syllabus/review guides, then newest).
fn scoped_docs<'a>(data: &'a LearnerData, scope: Option<&str>) -> Vec<&'a Document> {
    let mut v: Vec<&Document> = data
        .documents
        .iter()
        .filter(|d| in_scope(data, d.subject_id.as_deref(), scope))
        .collect();
    v.sort_by(|a, b| {
        let (ra, rb) = (!a.content.trim().is_empty(), !b.content.trim().is_empty());
        rb.cmp(&ra)
            .then(doc_priority(a).cmp(&doc_priority(b)))
            .then(b.updated_at.cmp(&a.updated_at))
            .then(a.id.cmp(&b.id))
    });
    v
}

/// (deck, live cards, due cards), newest first, hiding empty decks.
fn scoped_decks<'a>(
    data: &'a LearnerData,
    scope: Option<&str>,
) -> Vec<(&'a crate::workspace::FlashcardDeck, usize, usize)> {
    let today = today_local();
    let mut v: Vec<_> = data
        .decks
        .iter()
        .filter(|d| !d.archived && in_scope(data, Some(&d.subject_id), scope))
        .filter_map(|d| {
            let (cards, due) = live_card_stats(data, &d.card_ids, &today);
            (cards > 0).then_some((d, cards, due))
        })
        .collect();
    v.sort_by(|a, b| {
        b.0.updated_at
            .cmp(&a.0.updated_at)
            .then(a.0.id.cmp(&b.0.id))
    });
    v
}

fn scoped_quizzes<'a>(
    data: &'a LearnerData,
    scope: Option<&str>,
) -> Vec<&'a crate::workspace::Quiz> {
    let mut v: Vec<_> = data
        .quizzes
        .iter()
        .filter(|q| {
            !q.archived && !q.questions.is_empty() && in_scope(data, Some(&q.subject_id), scope)
        })
        .collect();
    v.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
    v
}

/// Join as many items as fit in `budget` chars, then "+N more".
fn join_within(items: &[String], budget: usize) -> String {
    let mut out = String::new();
    let mut shown = 0;
    for (i, it) in items.iter().enumerate() {
        let used = out.chars().count();
        let add = it.chars().count() + if shown > 0 { 2 } else { 0 };
        let reserve = if i + 1 < items.len() { 10 } else { 0 };
        if shown > 0 && used + add + reserve > budget {
            break;
        }
        if shown > 0 {
            out.push_str(", ");
        }
        out.push_str(it);
        shown += 1;
    }
    if shown < items.len() {
        out.push_str(&format!(" +{} more", items.len() - shown));
    }
    out
}

/// Compact (≤ ~900 chars) inventory of what the student has, with ids, for the system prompt.
#[allow(dead_code)]
pub fn library_context(data: &LearnerData, subject_id: Option<&str>) -> String {
    let scope = subject_id.filter(|s| !s.is_empty());
    let docs = scoped_docs(data, scope);
    let decks = scoped_decks(data, scope);
    let quizzes = scoped_quizzes(data, scope);
    let guides: Vec<&crate::workspace::StudyGuide> = data
        .guides
        .iter()
        .filter(|g| !g.archived && !g.sections.is_empty())
        .filter(|g| scope.is_none_or(|s| g.subject_id == s))
        .collect();
    if docs.is_empty() && decks.is_empty() && quizzes.is_empty() && guides.is_empty() {
        return NO_MATERIALS.to_string();
    }
    let general = scope.is_none();
    let doc_items: Vec<String> = docs
        .iter()
        .map(|d| {
            let state = doc_state_label(d);
            let tag = match d
                .subject_id
                .as_deref()
                .and_then(|id| data.subject(id))
                .filter(|_| general)
            {
                Some(s) => format!("{}, {state}", clip(&s.name, 12)),
                None => state.to_string(),
            };
            format!("[{}] {} ({tag})", d.id, clip(&d.title, 36))
        })
        .collect();
    let mut parts = vec![format!(
        "{} {}",
        if general {
            "Materials:"
        } else {
            "Class materials:"
        },
        if doc_items.is_empty() {
            "no files yet".to_string()
        } else {
            join_within(&doc_items, 520)
        }
    )];
    if !decks.is_empty() {
        let items: Vec<String> = decks
            .iter()
            .map(|(d, cards, due)| {
                format!(
                    "[{}] {} ({cards} cards, {due} due)",
                    d.id,
                    clip(&d.title, 32)
                )
            })
            .collect();
        parts.push(format!("decks: {}", join_within(&items, 200)));
    }
    if !quizzes.is_empty() {
        let items: Vec<String> = quizzes
            .iter()
            .map(|q| {
                format!(
                    "[{}] {} ({} questions)",
                    q.id,
                    clip(&q.title, 32),
                    q.questions.len()
                )
            })
            .collect();
        parts.push(format!("quizzes: {}", join_within(&items, 150)));
    }
    if !guides.is_empty() {
        let items: Vec<String> = guides
            .iter()
            .map(|g| {
                format!(
                    "[{}] {} ({} sections)",
                    g.id,
                    clip(&g.title, 32),
                    g.sections.len()
                )
            })
            .collect();
        parts.push(format!("study guides: {}", join_within(&items, 150)));
    }
    clip(&parts.join("; "), 900)
}

fn short_date(date: &str) -> String {
    crate::learner::parse_date(date)
        .map(|d| d.format("%b %-d").to_string())
        .unwrap_or_else(|| date.to_string())
}

/// What a class's materials cover, in ≤ 600 chars: file titles, headings of the syllabus/review
/// guide, upcoming exams and known weak topics. Empty when there is nothing to say.
#[allow(dead_code)]
pub fn subject_tutor_digest(data: &LearnerData, subject_id: &str) -> String {
    const BUDGET: usize = 600;
    let class_docs: Vec<&Document> = scoped_docs(data, Some(subject_id))
        .into_iter()
        .filter(|d| d.subject_id.as_deref() == Some(subject_id))
        .collect();
    let readable: Vec<&Document> = class_docs
        .iter()
        .copied()
        .filter(|d| !d.content.trim().is_empty())
        .collect();
    let mut segments: Vec<String> = Vec::new();

    if !readable.is_empty() {
        let titles: Vec<String> = readable.iter().map(|d| clip(&d.title, 30)).collect();
        segments.push(format!("Files: {}.", join_within(&titles, 200)));
        // Headings of the best 2 documents (syllabus / review guide first).
        let mut covered = 0;
        for d in readable.iter().take(4) {
            if covered >= 2 {
                break;
            }
            let heads = doc_headings(&d.content, 6);
            if heads.len() < 2 {
                continue;
            }
            let heads: Vec<String> = heads.iter().map(|h| clip(h, 28)).collect();
            segments.push(format!(
                "{} covers: {}.",
                clip(&d.title, 30),
                join_within(&heads, 150)
            ));
            covered += 1;
        }
    }

    // Upcoming exams for this class (or linked to its documents).
    let today = today_local();
    let linked: HashSet<&str> = class_docs
        .iter()
        .flat_map(|d| d.related_event_ids.iter().map(String::as_str))
        .collect();
    let mut exams: Vec<&crate::learner::CalendarEvent> = data
        .events
        .iter()
        .filter(|e| {
            e.kind == "exam"
                && !e.completed
                && e.date.as_str() >= today.as_str()
                && (e.subject_id.as_deref() == Some(subject_id) || linked.contains(e.id.as_str()))
        })
        .collect();
    exams.sort_by(|a, b| a.date.cmp(&b.date));
    if !exams.is_empty() {
        let items: Vec<String> = exams
            .iter()
            .take(3)
            .map(|e| {
                let days = crate::learner::days_between(&today, &e.date);
                let when = match days {
                    0 => "today".to_string(),
                    1 => "tomorrow".to_string(),
                    n => format!("in {n}d"),
                };
                format!("{} {} ({when})", clip(&e.title, 28), short_date(&e.date))
            })
            .collect();
        segments.push(format!("Exams: {}.", items.join("; ")));
    }

    let weak = crate::workspace::weak_topics(data, subject_id, 3);
    if !weak.is_empty() {
        let items: Vec<String> = weak.iter().map(|(t, _)| clip(t, 30)).collect();
        segments.push(format!("Weak spots: {}.", items.join(", ")));
    }

    let decks = scoped_decks(data, Some(subject_id));
    let decks: Vec<_> = decks
        .into_iter()
        .filter(|(d, _, _)| d.subject_id == subject_id)
        .collect();
    let quizzes = scoped_quizzes(data, Some(subject_id)).len();
    if !decks.is_empty() || quizzes > 0 {
        let cards: usize = decks.iter().map(|d| d.1).sum();
        let due: usize = decks.iter().map(|d| d.2).sum();
        segments.push(format!(
            "Made so far: {} deck{} ({cards} cards, {due} due), {quizzes} quiz{}.",
            decks.len(),
            if decks.len() == 1 { "" } else { "s" },
            if quizzes == 1 { "" } else { "zes" }
        ));
    }

    let mut out = String::new();
    for s in segments {
        let add = s.chars().count() + usize::from(!out.is_empty());
        if out.chars().count() + add > BUDGET {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&s);
    }
    out
}

// ---------------------------------------------------------------------------------------
// Resolving what the model refers to: classes by id or fuzzy name, resources by id or title
// ---------------------------------------------------------------------------------------

fn arg_str<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn arg_first<'a>(args: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .map(|k| arg_str(args, k))
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

/// A positive integer from a number, a float or a numeric string ("2", "part 2").
fn arg_usize(args: &Value, key: &str) -> Option<usize> {
    let v = args.get(key)?;
    if let Some(n) = v.as_u64() {
        return Some(n as usize);
    }
    if let Some(f) = v.as_f64() {
        return (f >= 0.0).then_some(f as usize);
    }
    let digits: String = v
        .as_str()?
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Accept a class by id, exact name, or a fuzzy name ("gov" / "US Government" / "government class").
pub(crate) fn resolve_subject_loose(data: &LearnerData, key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    if let Some(s) = data.subject(key) {
        return Some(s.id.clone());
    }
    let lower = key.to_lowercase();
    let active = data.active_subjects();
    if let Some(s) = active.iter().find(|s| s.name.to_lowercase() == lower) {
        return Some(s.id.clone());
    }
    if key.len() >= 5 {
        let hits: Vec<_> = active
            .iter()
            .filter(|s| s.id.to_lowercase().starts_with(&lower))
            .collect();
        if hits.len() == 1 {
            return Some(hits[0].id.clone());
        }
    }
    let key_tokens = tokenize(key);
    let mut best: Option<(u32, &str)> = None;
    let mut tie = false;
    for s in &active {
        let name = s.name.to_lowercase();
        let nt = tokenize(&s.name);
        let mut score = 0u32;
        if lower.len() >= 3 && (name.contains(&lower) || (name.len() >= 3 && lower.contains(&name)))
        {
            score = 80;
        } else if !key_tokens.is_empty() && !nt.is_empty() {
            let common = key_tokens.iter().filter(|t| nt.contains(t)).count();
            if common > 0 {
                score = (60 * common / key_tokens.len().max(nt.len())).max(40) as u32;
            }
        }
        if score == 0 {
            continue;
        }
        match best {
            Some((b, _)) if b > score => {}
            Some((b, _)) if b == score => tie = true,
            _ => {
                best = Some((score, s.id.as_str()));
                tie = false;
            }
        }
    }
    best.filter(|_| !tie).map(|(_, id)| id.to_string())
}

/// The class a call is about: an explicit `subject_id`/`subject` (id or fuzzy name) wins, then
/// the tutor's own class, else `None` (all classes).
pub(crate) fn scope_for(ctx: &ToolContext, data: &LearnerData, args: &Value) -> Option<String> {
    let explicit = arg_first(
        args,
        &["subject_id", "subject", "subjectId", "class", "course"],
    );
    if let Some(id) = resolve_subject_loose(data, explicit) {
        return Some(id);
    }
    ctx.subject_id.clone().filter(|s| !s.is_empty())
}

#[derive(Clone, Copy)]
enum Res<'a> {
    Doc(&'a Document),
    Deck(&'a crate::workspace::FlashcardDeck),
    Quiz(&'a crate::workspace::Quiz),
}

impl<'a> Res<'a> {
    fn id(&self) -> &'a str {
        match *self {
            Res::Doc(d) => d.id.as_str(),
            Res::Deck(d) => d.id.as_str(),
            Res::Quiz(q) => q.id.as_str(),
        }
    }
    fn title(&self) -> &'a str {
        match *self {
            Res::Doc(d) => d.title.as_str(),
            Res::Deck(d) => d.title.as_str(),
            Res::Quiz(q) => q.title.as_str(),
        }
    }
    fn subject(&self) -> Option<&'a str> {
        match *self {
            Res::Doc(d) => d.subject_id.as_deref(),
            Res::Deck(d) => Some(d.subject_id.as_str()),
            Res::Quiz(q) => Some(q.subject_id.as_str()),
        }
    }
    fn kind(&self) -> &'static str {
        match *self {
            Res::Doc(d) => doc_kind(d),
            Res::Deck(_) => "deck",
            Res::Quiz(_) => "quiz",
        }
    }
    fn updated(&self) -> i64 {
        match *self {
            Res::Doc(d) => d.updated_at.max(d.created_at),
            Res::Deck(d) => d.updated_at,
            Res::Quiz(q) => q.updated_at,
        }
    }
    fn label(&self) -> String {
        format!("[{}] {}", self.id(), clip(self.title(), 50))
    }
}

fn all_resources<'a>(data: &'a LearnerData) -> Vec<Res<'a>> {
    let mut v = Vec::new();
    for d in &data.documents {
        if visible_subject(data, d.subject_id.as_deref()).is_some() {
            v.push(Res::Doc(d));
        }
    }
    for d in data.decks.iter().filter(|d| !d.archived) {
        if visible_subject(data, Some(&d.subject_id)).is_some() {
            v.push(Res::Deck(d));
        }
    }
    for q in data.quizzes.iter().filter(|q| !q.archived) {
        if visible_subject(data, Some(&q.subject_id)).is_some() {
            v.push(Res::Quiz(q));
        }
    }
    v
}

fn res_text<'a>(data: &'a LearnerData, r: Res<'a>) -> std::borrow::Cow<'a, str> {
    match r {
        Res::Doc(d) => std::borrow::Cow::Borrowed(d.content.as_str()),
        Res::Deck(d) => std::borrow::Cow::Owned(deck_text(data, d)),
        Res::Quiz(q) => std::borrow::Cow::Owned(quiz_text(q)),
    }
}

/// "[doc_x · Title · part 2/7]" or "“doc_x”" → "doc_x"; otherwise the text, trimmed.
fn clean_ref(key: &str) -> String {
    let mut s = key
        .trim()
        .trim_matches(|c| matches!(c, '[' | ']' | '(' | ')' | '"' | '\'' | '“' | '”' | '`'))
        .trim()
        .to_string();
    if let Some(i) = s.find(" · ") {
        s.truncate(i);
    }
    if ["doc_", "deck_", "quiz_"].iter().any(|p| s.starts_with(p)) {
        let end = s
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(s.len());
        s.truncate(end);
    }
    s
}

fn title_score(title: &str, lower_key: &str, key_tokens: &[String]) -> u32 {
    let t = title.trim().to_lowercase();
    if t.is_empty() {
        return 0;
    }
    if t == lower_key {
        return 100;
    }
    let tt = tokenize(title);
    if !key_tokens.is_empty() && tt == key_tokens {
        return 95;
    }
    if t.starts_with(lower_key) && lower_key.len() >= 3 {
        return 85;
    }
    if lower_key.len() >= 3 && t.contains(lower_key) {
        return 75;
    }
    if key_tokens.is_empty() || tt.is_empty() {
        return 0;
    }
    let hit = key_tokens.iter().filter(|k| tt.contains(k)).count();
    if hit == key_tokens.len() {
        return 65;
    }
    if tt.iter().all(|x| key_tokens.contains(x)) {
        return 55;
    }
    if key_tokens.len() >= 2 && hit * 100 / key_tokens.len() >= 60 {
        return 45;
    }
    0
}

/// Find a file, note, Canvas item, deck or quiz by id (also a fragment, or the whole
/// "[id · Title · part 2/7]" tag) or by title/file-name fragment. A class tutor prefers its own
/// class and unassigned notes. Returns the best match plus up to 3 alternates.
fn resolve_resource<'a>(
    data: &'a LearnerData,
    scope: Option<&str>,
    key: &str,
) -> Result<(Res<'a>, Vec<String>), String> {
    let cleaned = clean_ref(key);
    if cleaned.is_empty() {
        return Err("Give the id or title of the file (see list_resources).".into());
    }
    let all = all_resources(data);
    let lower = cleaned.to_lowercase();
    if let Some(r) = all.iter().find(|r| r.id().to_lowercase() == lower) {
        return Ok((*r, Vec::new()));
    }
    if lower.len() >= 5 && !lower.contains(' ') {
        let hits: Vec<&Res> = all
            .iter()
            .filter(|r| r.id().to_lowercase().contains(&lower))
            .collect();
        if hits.len() == 1 {
            return Ok((*hits[0], Vec::new()));
        }
    }
    let key_tokens = tokenize(&cleaned);
    let scoped = |r: &Res| -> bool {
        match scope {
            None => true,
            Some(s) => {
                matches!(visible_subject(data, r.subject()), Some(eff) if eff.is_none() || eff == Some(s))
            }
        }
    };
    let mut cands: Vec<(u32, bool, i64, Res)> = all
        .iter()
        .filter_map(|r| {
            let mut s = title_score(r.title(), &lower, &key_tokens);
            if let Res::Doc(d) = r
                && !d.file_name.is_empty()
            {
                s = s.max(title_score(&d.file_name, &lower, &key_tokens));
            }
            (s >= 45).then(|| (s, scoped(r), r.updated(), *r))
        })
        .collect();
    if cands.iter().any(|c| c.1) {
        cands.retain(|c| c.1);
    }
    cands.sort_by(|a, b| {
        // Best title match; on ties prefer the source document over decks/quizzes made from it.
        let derived = |r: &Res| u8::from(!matches!(r, Res::Doc(_)));
        b.0.cmp(&a.0)
            .then(derived(&a.3).cmp(&derived(&b.3)))
            .then(b.2.cmp(&a.2))
            .then(a.3.id().cmp(b.3.id()))
    });
    match cands.split_first() {
        Some((best, rest)) => Ok((best.3, rest.iter().take(3).map(|c| c.3.label()).collect())),
        None => {
            let mut names: Vec<String> = scoped_docs(data, scope)
                .iter()
                .take(5)
                .map(|d| format!("[{}] {}", d.id, clip(&d.title, 40)))
                .collect();
            if names.is_empty() {
                names.push("(nothing uploaded yet)".into());
            }
            Err(format!(
                "No file, note, deck or quiz matches “{}”. Use an id or title from list_resources. Available: {}",
                clip(key.trim(), 60),
                names.join("; ")
            ))
        }
    }
}

// ---------------------------------------------------------------------------------------
// search_resources / read_resource / list_resources
// ---------------------------------------------------------------------------------------

fn scope_name(data: &LearnerData, scope: Option<&str>) -> String {
    scope
        .and_then(|id| data.subject(id))
        .map(|s| s.name.clone())
        .unwrap_or_else(|| "all classes".to_string())
}

/// Honest description of a file that has no readable text.
fn no_text_message(d: &Document) -> String {
    let what = match doc_kind(d) {
        "link" => "a saved link",
        "canvas" => "a Canvas item",
        "file" => "an uploaded file",
        _ => "a note",
    };
    let name = if d.file_name.is_empty() {
        d.title.as_str()
    } else {
        d.file_name.as_str()
    };
    let note = d.processing_note.trim();
    let note_part = if note.is_empty() {
        String::new()
    } else {
        format!(" Note: {note}")
    };
    match doc_status(d) {
        "pending" => format!(
            "“{name}” ({what}) is still being processed, so there is no text yet. Do not guess what is in it; say it is still processing and try again shortly."
        ),
        "failed" => format!(
            "“{name}” ({what}) could not be read.{note_part} The original is saved but I cannot see inside it. Ask the student for a text or PDF version, or to paste the key parts."
        ),
        "skipped" => format!(
            "“{name}” ({what}) was skipped, so I have no text from it.{note_part} Ask the student to paste the parts they want to study."
        ),
        _ => {
            if let Some(u) = d.url.as_deref().filter(|_| doc_kind(d) == "link") {
                format!(
                    "“{name}” is a saved link ({u}) with no page text. I cannot open links; ask the student to paste the relevant text."
                )
            } else {
                format!(
                    "“{name}” ({what}) has no extractable text.{note_part} It may be a scan or an image; ask the student for a text version or notes."
                )
            }
        }
    }
}

fn passage_block(p: &Passage) -> String {
    format!(
        "[{} · {} · part {}/{} · {}]\n{}",
        p.doc_id,
        clip(&p.title, 60),
        p.part,
        p.total_parts,
        p.kind,
        clip(&p.text, 950)
    )
}

/// Everything `search_resources` / `search_documents` return.
pub(crate) fn search_outcome(
    data: &LearnerData,
    scope: Option<&str>,
    query: &str,
    limit: usize,
) -> ToolOutcome {
    let query = query.trim();
    if query.is_empty() {
        let mut o = list_outcome(data, scope);
        o.model = format!(
            "No query given, so here is what exists instead.\n{}",
            o.model
        );
        return o;
    }
    let passages = retrieve_passages(data, scope, query, limit.clamp(1, 8));
    if !passages.is_empty() {
        let first = &passages[0];
        let body = passages
            .iter()
            .map(passage_block)
            .collect::<Vec<_>>()
            .join("\n\n");
        return ToolOutcome::ok(
            format!(
                "{} passage{} found",
                passages.len(),
                if passages.len() == 1 { "" } else { "s" }
            ),
            format!(
                "{body}\n\nFor more, call read_resource with id and part (for example id={} part={}).",
                first.doc_id, first.part
            ),
        );
    }
    // Nothing matched: say why, honestly.
    let docs = scoped_docs(data, scope);
    let decks = scoped_decks(data, scope).len();
    let quizzes = scoped_quizzes(data, scope).len();
    if docs.is_empty() && decks == 0 && quizzes == 0 {
        return ToolOutcome::ok("No materials yet.", NO_MATERIALS);
    }
    let unreadable: Vec<String> = docs
        .iter()
        .filter(|d| d.content.trim().is_empty())
        .take(5)
        .map(|d| format!("[{}] {} ({})", d.id, clip(&d.title, 36), doc_state_label(d)))
        .collect();
    let readable: Vec<String> = docs
        .iter()
        .filter(|d| !d.content.trim().is_empty())
        .take(6)
        .map(|d| format!("[{}] {}", d.id, clip(&d.title, 36)))
        .collect();
    let mut msg = format!(
        "Nothing in {} matched “{}”.",
        scope_name(data, scope),
        clip(query, 80)
    );
    if !readable.is_empty() {
        msg.push_str(&format!(
            " Try other words, or read one of these directly: {}.",
            readable.join("; ")
        ));
    }
    if !unreadable.is_empty() {
        msg.push_str(&format!(
            " These have no readable text yet, so they were not searched: {}.",
            unreadable.join("; ")
        ));
    }
    ToolOutcome::ok("No matching passages.", msg)
}

fn collapse_blank_lines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank = 0;
    for line in s.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            if blank == 1 {
                out.push('\n');
            }
        } else {
            blank = 0;
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim().to_string()
}

/// Everything `read_resource` / `read_document` return.
pub(crate) fn read_outcome(
    data: &LearnerData,
    scope: Option<&str>,
    key: &str,
    part: Option<usize>,
    query: &str,
) -> ToolOutcome {
    let (res, alts) = match resolve_resource(data, scope, key) {
        Ok(x) => x,
        Err(e) => return ToolOutcome::err(e),
    };
    let title = res.title();
    let subject = res
        .subject()
        .and_then(|id| data.subject(id))
        .map(|s| format!(" · {}", s.name))
        .unwrap_or_default();
    let detail = match res {
        Res::Doc(d) => {
            let t = if d.doc_type.is_empty() {
                String::new()
            } else {
                format!(" ({})", d.doc_type.replace('_', " "))
            };
            format!("{}{t}", doc_kind(d))
        }
        Res::Deck(d) => {
            let (cards, due) = live_card_stats(data, &d.card_ids, &today_local());
            format!("deck, {cards} cards, {due} due")
        }
        Res::Quiz(q) => format!("quiz, {} questions", q.questions.len()),
    };
    let header = format!("“{title}” · {} · {detail}{subject}", res.id());
    let alt_line = if alts.is_empty() {
        String::new()
    } else {
        format!("\nOther close matches: {}", alts.join("; "))
    };
    let text = res_text(data, res);
    if text.trim().is_empty() {
        let msg = match res {
            Res::Doc(d) => no_text_message(d),
            _ => format!("“{title}” is empty."),
        };
        return ToolOutcome::ok(
            format!("“{}” has no readable text.", clip(title, 60)),
            format!("{header}\n{msg}{alt_line}"),
        );
    }
    let parts = doc_parts(&text);
    let total = parts.len().max(1);

    let query = query.trim();
    if part.is_none() && !query.is_empty() {
        let items = [Item {
            id: res.id().to_string(),
            title: title.to_string(),
            kind: res.kind(),
            doc_type: String::new(),
            text: std::borrow::Cow::Borrowed(text.as_ref()),
            updated: 0,
        }];
        let hits = Index::build(&items).search(query, 3, 3);
        if !hits.is_empty() {
            let body = hits
                .iter()
                .map(|p| {
                    format!(
                        "[part {}/{}]\n{}",
                        p.part,
                        p.total_parts,
                        clip(&p.text, 950)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            return ToolOutcome::ok(
                format!("Searched “{}” for “{}”", clip(title, 50), clip(query, 40)),
                format!(
                    "{header}\nBest matches for “{}”:\n{body}\n\nRead a whole part with read_resource id={} part=N (1–{total}).{alt_line}",
                    clip(query, 80),
                    res.id()
                ),
            );
        }
    }

    let p = part.unwrap_or(1).max(1);
    if p > total {
        return ToolOutcome::err(format!(
            "“{title}” has {total} part{}; ask for part 1–{total}.",
            if total == 1 { "" } else { "s" }
        ));
    }
    let (a, b) = parts[p - 1];
    let body = collapse_blank_lines(&text[a..b]);
    let footer = if p < total {
        format!(
            "— Next: read_resource id={} part={}  ({} of {total} read)",
            res.id(),
            p + 1,
            p
        )
    } else {
        "— End of document.".to_string()
    };
    let note = if part.is_none() && !query.is_empty() {
        format!(
            "(No match for “{}” here, showing the start.)\n",
            clip(query, 40)
        )
    } else {
        String::new()
    };
    ToolOutcome::ok(
        format!("Read “{}” · part {p} of {total}", clip(title, 60)),
        format!(
            "{header}\nPart {p} of {total} ({} chars total)\n{note}\n{body}\n\n{footer}{alt_line}",
            text.chars().count()
        ),
    )
}

/// Everything `list_resources` returns.
pub(crate) fn list_outcome(data: &LearnerData, scope: Option<&str>) -> ToolOutcome {
    let docs = scoped_docs(data, scope);
    let decks = scoped_decks(data, scope);
    let quizzes = scoped_quizzes(data, scope);
    let guides: Vec<&crate::workspace::StudyGuide> = data
        .guides
        .iter()
        .filter(|g| !g.archived && !g.sections.is_empty())
        .filter(|g| scope.is_none_or(|s| g.subject_id == s))
        .collect();
    if docs.is_empty() && decks.is_empty() && quizzes.is_empty() && guides.is_empty() {
        return ToolOutcome::ok("No materials yet.", NO_MATERIALS);
    }
    let general = scope.is_none();
    let mut out = format!("Study materials for {}:\n", scope_name(data, scope));
    if !docs.is_empty() {
        out.push_str(&format!("Files ({}):\n", docs.len()));
        for d in docs.iter().take(30) {
            let mut bits = vec![
                doc_kind(d).to_string(),
                if d.doc_type.is_empty() {
                    String::new()
                } else {
                    d.doc_type.replace('_', " ")
                },
                doc_state_label(d).to_string(),
            ];
            let chars = doc_chars(d);
            if chars > 0 {
                bits.push(format!("{chars} chars"));
            }
            if general && let Some(s) = d.subject_id.as_deref().and_then(|id| data.subject(id)) {
                bits.push(s.name.clone());
            }
            bits.retain(|b| !b.is_empty());
            out.push_str(&format!(
                "- [{}] {} · {}\n",
                d.id,
                clip(&d.title, 60),
                bits.join(" · ")
            ));
        }
        if docs.len() > 30 {
            out.push_str(&format!(
                "- …and {} more (search_resources finds them)\n",
                docs.len() - 30
            ));
        }
    }
    if !decks.is_empty() {
        out.push_str(&format!("Decks ({}):\n", decks.len()));
        for (d, cards, due) in decks.iter().take(15) {
            out.push_str(&format!(
                "- [{}] {} · {cards} cards, {due} due\n",
                d.id,
                clip(&d.title, 60)
            ));
        }
    }
    if !quizzes.is_empty() {
        out.push_str(&format!("Quizzes ({}):\n", quizzes.len()));
        for q in quizzes.iter().take(15) {
            out.push_str(&format!(
                "- [{}] {} · {} questions\n",
                q.id,
                clip(&q.title, 60),
                q.questions.len()
            ));
        }
    }
    if !guides.is_empty() {
        out.push_str(&format!("Study guides ({}):\n", guides.len()));
        for g in guides.iter().take(10) {
            out.push_str(&format!(
                "- [{}] {} · {} sections\n",
                g.id,
                clip(&g.title, 60),
                g.sections.len()
            ));
        }
    }
    ToolOutcome::ok(
        format!(
            "{} file{}, {} deck{}, {} quiz{}, {} guide{}",
            docs.len(),
            if docs.len() == 1 { "" } else { "s" },
            decks.len(),
            if decks.len() == 1 { "" } else { "s" },
            quizzes.len(),
            if quizzes.len() == 1 { "" } else { "zes" },
            guides.len(),
            if guides.len() == 1 { "" } else { "s" }
        ),
        out.trim_end().to_string(),
    )
}

// ---------------------------------------------------------------------------------------
// Grounding: model-authored cards/questions must be supported by the cited source text
// ---------------------------------------------------------------------------------------

/// A source prepared for checking: its term set and per-line term sets (for excerpts).
struct Prepared {
    terms: HashSet<String>,
    /// (start, end, terms, heading in effect)
    units: Vec<(usize, usize, HashSet<String>, Option<String>)>,
}

fn prepare_source(text: &str) -> Prepared {
    let p = parse_units(text);
    let mut terms = HashSet::new();
    let units = p
        .units
        .iter()
        .enumerate()
        .map(|(i, u)| {
            let toks = tokenize(&text[u.start..u.end]);
            terms.extend(toks.iter().cloned());
            (
                u.start,
                u.end,
                toks.into_iter().collect::<HashSet<_>>(),
                p.ctx[i].map(|h| p.headings[h].clone()),
            )
        })
        .collect();
    Prepared { terms, units }
}

/// Raw words of `claim` whose token is one of `stems` (so the model sees its own words back).
fn words_for(claim: &str, stems: &[&String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in claim.split(|c: char| !c.is_alphanumeric() && c != '\'') {
        if w.is_empty() {
            continue;
        }
        let t = tokenize(w);
        if t.len() == 1 && stems.contains(&&t[0]) && !out.iter().any(|x| x.eq_ignore_ascii_case(w))
        {
            out.push(w.to_string());
            if out.len() >= 4 {
                break;
            }
        }
    }
    out
}

/// Key terms of `claim` must appear in the source above a threshold; numbers must all match.
fn check_grounded(source: &HashSet<String>, claim: &str) -> Result<(), String> {
    let terms = unique(&tokenize(claim));
    if terms.is_empty() {
        return Err(
            "it has nothing checkable in it; use a specific term, name, date or phrase from the source"
                .into(),
        );
    }
    let missing: Vec<&String> = terms.iter().filter(|t| !source.contains(*t)).collect();
    let numbers: Vec<&String> = missing
        .iter()
        .copied()
        .filter(|t| t.len() >= 2 && t.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if !numbers.is_empty() {
        return Err(format!(
            "the number{} {} {} not in the source",
            if numbers.len() == 1 { "" } else { "s" },
            numbers
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            if numbers.len() == 1 { "is" } else { "are" }
        ));
    }
    let n = terms.len();
    let need = match n {
        1..=2 => n,
        3..=4 => 3,
        _ => (n * 6).div_ceil(10),
    };
    let hit = n - missing.len();
    if hit >= need {
        return Ok(());
    }
    let words = words_for(claim, &missing);
    Err(format!(
        "it is not supported by the source ({} not found there)",
        if words.is_empty() {
            "key terms".to_string()
        } else {
            words.join(", ")
        }
    ))
}

struct Grounded {
    source_title: String,
    doc_id: Option<String>,
    excerpt: String,
    topic: String,
    note: Option<String>,
}

struct Grounder<'a> {
    data: &'a LearnerData,
    subject: &'a str,
    prepared: HashMap<String, std::rc::Rc<Prepared>>,
}

impl<'a> Grounder<'a> {
    fn new(data: &'a LearnerData, subject: &'a str) -> Self {
        Self {
            data,
            subject,
            prepared: HashMap::new(),
        }
    }

    fn prepared(&mut self, r: Res<'a>) -> std::rc::Rc<Prepared> {
        let data = self.data;
        self.prepared
            .entry(r.id().to_string())
            .or_insert_with(|| std::rc::Rc::new(prepare_source(&res_text(data, r))))
            .clone()
    }

    fn pick_source(&self, key: &str) -> Result<Res<'a>, String> {
        if key.trim().is_empty() {
            return Err(format!(
                "has no source_id. Cite the file it came from. Options: {}",
                self.options()
            ));
        }
        let (res, _) = resolve_resource(self.data, Some(self.subject), key).map_err(|_| {
            format!(
                "source_id “{}” does not exist. Options: {}",
                clip(key.trim(), 40),
                self.options()
            )
        })?;
        match visible_subject(self.data, res.subject()) {
            Some(None) => Ok(res),
            Some(Some(s)) if s == self.subject => Ok(res),
            _ => Err(format!(
                "source “{}” belongs to a different class. Options: {}",
                clip(res.title(), 40),
                self.options()
            )),
        }
    }

    fn options(&self) -> String {
        let v: Vec<String> = scoped_docs(self.data, Some(self.subject))
            .iter()
            .filter(|d| !d.content.trim().is_empty())
            .take(4)
            .map(|d| format!("[{}] {}", d.id, clip(&d.title, 30)))
            .collect();
        if v.is_empty() {
            "(none)".into()
        } else {
            v.join("; ")
        }
    }

    /// Check `claim` (the answer) against the cited source, and that `question` is about it.
    /// If another file of this class supports the claim better, the citation is corrected.
    fn check(&mut self, source_key: &str, claim: &str, question: &str) -> Result<Grounded, String> {
        let cited = self.pick_source(source_key)?;
        let mut chosen = cited;
        let mut note = None;
        let prep = self.prepared(cited);
        if let Err(reason) = check_grounded(&prep.terms, claim) {
            // Maybe it came from a different file; if so, fix the citation instead of failing.
            let others: Vec<Res<'a>> = scoped_docs(self.data, Some(self.subject))
                .into_iter()
                .filter(|d| {
                    d.id != cited.id()
                        && !d.content.trim().is_empty()
                        && visible_subject(self.data, d.subject_id.as_deref()).is_some()
                })
                .take(30)
                .map(Res::Doc)
                .collect();
            let mut found = None;
            for o in others {
                let p = self.prepared(o);
                if check_grounded(&p.terms, claim).is_ok() {
                    found = Some(o);
                    break;
                }
            }
            match found {
                Some(o) => {
                    note = Some(format!(
                        "source corrected to [{}] {}",
                        o.id(),
                        clip(o.title(), 40)
                    ));
                    chosen = o;
                }
                None => {
                    return Err(format!(
                        "answer “{}”: {reason} (cited “{}”). Re-read the passage and copy the fact, or cite the right source_id",
                        clip(claim, 60),
                        clip(cited.title(), 40)
                    ));
                }
            }
        }
        let prep = self.prepared(chosen);
        let q_terms = unique(&tokenize(question));
        if q_terms.len() >= 2 && !q_terms.iter().any(|t| prep.terms.contains(t)) {
            return Err(format!(
                "the question does not mention anything from “{}”; ask about what the source says",
                clip(chosen.title(), 40)
            ));
        }
        // Best excerpt: the source line that covers most of the answer's terms.
        let claim_terms = unique(&tokenize(claim));
        let text = res_text(self.data, chosen);
        let best = prep
            .units
            .iter()
            .max_by_key(|(_, _, t, _)| claim_terms.iter().filter(|c| t.contains(*c)).count());
        let (excerpt, topic) = match best {
            Some((a, b, _, h)) => (
                clip(text[*a..*b].trim(), 280),
                h.clone().unwrap_or_default(),
            ),
            None => (String::new(), String::new()),
        };
        Ok(Grounded {
            source_title: chosen.title().to_string(),
            doc_id: match chosen {
                Res::Doc(d) => Some(d.id.clone()),
                _ => None,
            },
            excerpt,
            topic,
            note,
        })
    }
}

// ---------------------------------------------------------------------------------------
// create_flashcards / create_quiz
// ---------------------------------------------------------------------------------------

const MIN_ITEMS: usize = 3;
const MAX_CARDS: usize = 40;
const MAX_QUESTIONS: usize = 20;
const MAX_QUIZ_TOTAL: usize = 40;

/// The `cards` / `questions` argument as a list of objects. Small models sometimes send the
/// array as a JSON string or a single object; accept those.
fn object_list(args: &Value, keys: &[&str]) -> Vec<Value> {
    for k in keys {
        let Some(v) = args.get(*k) else { continue };
        match v {
            Value::Array(a) => return a.iter().filter(|x| x.is_object()).cloned().collect(),
            Value::Object(_) => return vec![v.clone()],
            Value::String(s) => {
                if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                    match parsed {
                        Value::Array(a) => {
                            return a.into_iter().filter(|x| x.is_object()).collect();
                        }
                        Value::Object(_) => return vec![parsed],
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Vec::new()
}

fn obj_str(o: &Value, keys: &[&str]) -> String {
    for k in keys {
        match o.get(*k) {
            Some(Value::String(s)) if !s.trim().is_empty() => return s.trim().to_string(),
            Some(Value::Number(n)) => return n.to_string(),
            _ => {}
        }
    }
    String::new()
}

/// One line, no Q:/A: prefixes or markdown emphasis.
fn clean_line(s: &str) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut t = flat.trim().trim_matches(['*', '_', '`']).trim().to_string();
    for p in [
        "Q:",
        "A:",
        "Question:",
        "Answer:",
        "Front:",
        "Back:",
        "q:",
        "a:",
    ] {
        if let Some(rest) = t.strip_prefix(p) {
            t = rest.trim().to_string();
            break;
        }
    }
    t
}

fn strip_suffix_words(title: &str) -> String {
    let mut words: Vec<&str> = title.split_whitespace().collect();
    const TAIL: [&str; 7] = [
        "flashcards",
        "flashcard",
        "cards",
        "deck",
        "quiz",
        "practice",
        "test",
    ];
    while words.len() > 1
        && words
            .last()
            .is_some_and(|w| TAIL.contains(&w.to_lowercase().as_str()))
    {
        words.pop();
    }
    words.join(" ")
}

/// Identity of a deck/quiz title: lowercase words (digits kept) without "flashcards"/"quiz" tails.
fn title_key(title: &str) -> String {
    strip_suffix_words(title)
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Same shape as `materials::generate_for`'s key (`subject:none:<topic>`), so a later
/// `generate_for` with that topic extends a tool-authored deck instead of duplicating it.
fn generation_key(subject: &str, title: &str) -> String {
    format!(
        "{subject}:none:{}",
        crate::materials::normalized(&strip_suffix_words(title))
            .chars()
            .take(60)
            .collect::<String>()
    )
}

/// The class a create_* call is for: explicit arg, the tutor's class, else the one class all the
/// cited sources belong to.
fn subject_for_create(
    data: &LearnerData,
    ctx_subject: Option<&str>,
    args: &Value,
    items: &[Value],
) -> Result<String, String> {
    let explicit = arg_first(
        args,
        &["subject_id", "subject", "subjectId", "class", "course"],
    );
    if let Some(id) = resolve_subject_loose(data, explicit) {
        return Ok(id);
    }
    if let Some(id) = ctx_subject.filter(|s| !s.is_empty() && data.subject(s).is_some()) {
        return Ok(id.to_string());
    }
    let mut found: HashSet<String> = HashSet::new();
    for it in items {
        let key = obj_str(
            it,
            &["source_id", "source", "sourceId", "document_id", "doc_id"],
        );
        if key.is_empty() {
            continue;
        }
        if let Ok((r, _)) = resolve_resource(data, None, &key)
            && let Some(s) = r.subject()
        {
            found.insert(s.to_string());
        }
    }
    if found.len() == 1 {
        return Ok(found.into_iter().next().unwrap_or_default());
    }
    let names: Vec<String> = data
        .active_subjects()
        .iter()
        .take(8)
        .map(|s| format!("{} ({})", s.name, s.id))
        .collect();
    Err(format!(
        "Which class is this for? Pass subject_id. Classes: {}.",
        if names.is_empty() {
            "none yet".to_string()
        } else {
            names.join("; ")
        }
    ))
}

fn has_usable_sources(data: &LearnerData, subject: &str) -> bool {
    scoped_docs(data, Some(subject))
        .iter()
        .any(|d| d.content.trim().chars().count() >= 20)
}

fn refuse_no_sources(data: &LearnerData, subject: &str) -> String {
    format!(
        "There is no readable course material for {} yet, so I will not invent {}. Ask the student to drop files or import from Canvas, then try again. Do not make them from general knowledge.",
        data.subject(subject)
            .map(|s| s.name.as_str())
            .unwrap_or("this class"),
        "cards or questions"
    )
}

struct Rejected {
    n: usize,
    preview: String,
    reason: String,
}

fn rejection_report(rejected: &[Rejected], noun: &str) -> String {
    rejected
        .iter()
        .take(12)
        .map(|r| {
            format!(
                "- {noun} {} (“{}”): {}",
                r.n,
                clip(&r.preview, 50),
                r.reason
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct CardOk {
    front: String,
    back: String,
    g: Grounded,
}

fn find_deck_by_title<'a>(
    data: &'a LearnerData,
    subject: &str,
    title: &str,
) -> Option<&'a crate::workspace::FlashcardDeck> {
    let key = title_key(title);
    if key.is_empty() {
        return None;
    }
    data.decks
        .iter()
        .filter(|d| !d.archived && d.subject_id == subject)
        .find(|d| title_key(&d.title) == key)
}

/// Validate and save a model-authored deck. `Ok` = saved (outcome describes it), `Err` = nothing
/// was saved (the message tells the model what to fix).
pub(crate) fn create_flashcards_in(
    data: &mut LearnerData,
    ctx_subject: Option<&str>,
    args: &Value,
) -> Result<ToolOutcome, String> {
    let raw = object_list(args, &["cards", "flashcards", "items"]);
    if raw.is_empty() {
        return Err("No cards were sent. Send cards: [{front, back, source_id}] written from passages you read.".into());
    }
    let subject = subject_for_create(data, ctx_subject, args, &raw)?;
    if !has_usable_sources(data, &subject) {
        return Err(refuse_no_sources(data, &subject));
    }
    let subject_name = data
        .subject(&subject)
        .map(|s| s.name.clone())
        .unwrap_or_default();
    let top_source = arg_first(args, &["source_id", "source", "document_id"]).to_string();
    let title = {
        let t = clean_line(arg_first(args, &["title", "name", "deck"]));
        if t.is_empty() {
            format!("{subject_name} flashcards")
        } else {
            clip(&t, 80)
        }
    };

    // ---- validate ----
    let mut ok: Vec<CardOk> = Vec::new();
    let mut rejected: Vec<Rejected> = Vec::new();
    let mut dupes = 0usize;
    let mut ignored = 0usize;
    {
        let mut grounder = Grounder::new(data, &subject);
        let existing: Vec<String> = data
            .review_items
            .iter()
            .filter(|r| !r.archived && r.subject_id == subject)
            .map(|r| r.question.clone())
            .collect();
        let existing_keys: HashSet<String> = existing
            .iter()
            .map(|q| crate::materials::normalized(q))
            .collect();
        let mut seen: HashSet<String> = HashSet::new();
        for (i, c) in raw.iter().enumerate() {
            if i >= MAX_CARDS {
                ignored = raw.len() - MAX_CARDS;
                break;
            }
            let n = i + 1;
            let front = clean_line(&obj_str(c, &["front", "question", "q", "term", "prompt"]));
            let back = clean_line(&obj_str(c, &["back", "answer", "a", "definition"]));
            let mut source = obj_str(
                c,
                &["source_id", "source", "sourceId", "document_id", "doc_id"],
            );
            if source.is_empty() {
                source = top_source.clone();
            }
            let reject = |reason: String, rejected: &mut Vec<Rejected>| {
                rejected.push(Rejected {
                    n,
                    preview: if front.is_empty() {
                        back.clone()
                    } else {
                        front.clone()
                    },
                    reason,
                });
            };
            if front.chars().count() < 6 || back.is_empty() {
                reject(
                    "needs both a question (front) and an answer (back)".into(),
                    &mut rejected,
                );
                continue;
            }
            if front.chars().count() > 300 || back.chars().count() > 600 {
                reject(
                    "too long; keep the front under 300 and the back under 600 characters".into(),
                    &mut rejected,
                );
                continue;
            }
            if crate::materials::normalized(&front) == crate::materials::normalized(&back) {
                reject("front and back are the same".into(), &mut rejected);
                continue;
            }
            let key = crate::materials::normalized(&front);
            if seen.contains(&key) {
                dupes += 1;
                continue;
            }
            if existing_keys.contains(&key)
                || existing
                    .iter()
                    .any(|q| crate::learner::similarity(q, &front) > 0.88)
            {
                dupes += 1;
                continue;
            }
            match grounder.check(&source, &back, &front) {
                Ok(g) => {
                    // Only a card that passed shadows later repeats; a rejected one can be re-sent fixed.
                    seen.insert(key);
                    ok.push(CardOk { front, back, g });
                }
                Err(reason) => reject(reason, &mut rejected),
            }
        }
    }

    // ---- enough good cards? ----
    let extending = find_deck_by_title(data, &subject, &title).is_some();
    let needed = if extending { 1 } else { MIN_ITEMS };
    if ok.is_empty() && rejected.is_empty() && dupes > 0 {
        return Ok(ToolOutcome::ok(
            "Those cards already exist.",
            "Those cards already exist in the student's library, so nothing new was added. Move on or write cards about other passages.",
        ));
    }
    if ok.len() < needed {
        let mut msg = format!(
            "Nothing saved: I need at least {needed} grounded cards and only {} passed.",
            ok.len()
        );
        if !rejected.is_empty() {
            msg.push_str(&format!(
                "\nFix these and send all the cards again:\n{}",
                rejection_report(&rejected, "card")
            ));
        }
        if dupes > 0 {
            msg.push_str(&format!("\n({dupes} duplicate card(s) already exist.)"));
        }
        if rejected.is_empty() && dupes == 0 {
            msg.push_str(" Send at least 3 cards, each with its source_id.");
        }
        return Err(msg);
    }

    // ---- persist ----
    let t = now();
    let today = today_local();
    let mut source_titles: Vec<String> = Vec::new();
    for c in &ok {
        if !source_titles.contains(&c.g.source_title) {
            source_titles.push(c.g.source_title.clone());
        }
    }
    let deck_idx = data.decks.iter().position(|d| {
        !d.archived && d.subject_id == subject && title_key(&d.title) == title_key(&title)
    });
    let deck_id = match deck_idx {
        Some(i) => data.decks[i].id.clone(),
        None => {
            let deck = crate::workspace::FlashcardDeck {
                id: new_id("deck"),
                subject_id: subject.clone(),
                title: title.clone(),
                description: format!("Cards written from {}.", source_titles.join(", ")),
                topic: strip_suffix_words(&title),
                event_id: None,
                source_document_ids: Vec::new(),
                card_ids: Vec::new(),
                generation_key: generation_key(&subject, &title),
                created_at: t,
                updated_at: t,
                archived: false,
            };
            let id = deck.id.clone();
            data.decks.push(deck);
            id
        }
    };
    let deck_title = data
        .decks
        .iter()
        .find(|d| d.id == deck_id)
        .map(|d| d.title.clone())
        .unwrap_or_else(|| title.clone());
    let mut added = 0usize;
    let mut corrections: Vec<String> = Vec::new();
    for c in ok {
        if let Some(n) = &c.g.note {
            corrections.push(format!("“{}”: {n}", clip(&c.front, 40)));
        }
        let card = crate::learner::ReviewItem {
            id: new_id("rev"),
            subject_id: subject.clone(),
            topic: if c.g.topic.is_empty() {
                clip(&strip_suffix_words(&deck_title), 60)
            } else {
                clip(&c.g.topic, 60)
            },
            question: c.front,
            answer: c.back,
            due: today.clone(),
            interval_days: 0,
            ease: 2.5,
            repetitions: 0,
            lapses: 0,
            last_reviewed: None,
            history: Vec::new(),
            source: "tutor".into(),
            archived: false,
            created_at: t,
            updated_at: t,
            deck_id: Some(deck_id.clone()),
            explanation: format!("From “{}”.", c.g.source_title),
            source_document_id: c.g.doc_id.clone(),
            source_title: c.g.source_title.clone(),
            source_excerpt: c.g.excerpt.clone(),
        };
        if let Some(deck) = data.decks.iter_mut().find(|d| d.id == deck_id) {
            deck.card_ids.push(card.id.clone());
            if let Some(doc_id) = &c.g.doc_id
                && !deck.source_document_ids.contains(doc_id)
            {
                deck.source_document_ids.push(doc_id.clone());
            }
            deck.updated_at = t;
        }
        data.review_items.push(card);
        added += 1;
    }
    let (total, due) = data
        .decks
        .iter()
        .find(|d| d.id == deck_id)
        .map(|d| live_card_stats(data, &d.card_ids, &today))
        .unwrap_or((added, added));

    let mut model = format!(
        "Saved {added} new card{} to “{deck_title}” ({deck_id}). The deck now has {total} cards, {due} due today.",
        if added == 1 { "" } else { "s" }
    );
    if extending {
        model.push_str(" (Added to the existing deck with that title.)");
    }
    if dupes > 0 {
        model.push_str(&format!(
            " Skipped {dupes} duplicate{}.",
            if dupes == 1 { "" } else { "s" }
        ));
    }
    if ignored > 0 {
        model.push_str(&format!(
            " Ignored {ignored} cards past the limit of {MAX_CARDS}."
        ));
    }
    if !corrections.is_empty() {
        model.push_str(&format!(" Citation fixes: {}.", corrections.join("; ")));
    }
    if !rejected.is_empty() {
        model.push_str(&format!(
            "\nNot saved ({}). Fix them and call create_flashcards again with the same title to add them:\n{}",
            rejected.len(),
            rejection_report(&rejected, "card")
        ));
    }
    model.push_str("\nTell the student in one line what you made.");
    Ok(ToolOutcome::ok(
        format!(
            "Saved {added} card{} to “{}”",
            if added == 1 { "" } else { "s" },
            clip(&deck_title, 50)
        ),
        model,
    )
    .with_artifact(
        "deck",
        &deck_id,
        &deck_title,
        &format!("{total} cards · {due} due"),
        Some(&subject),
    )
    .refresh("library")
    .refresh("week"))
}

struct QuestionOk {
    kind: &'static str,
    prompt: String,
    options: Vec<String>,
    answer: String,
    explanation: String,
    g: Grounded,
}

fn choices_arg(o: &Value) -> Vec<String> {
    let v = ["choices", "options", "answers"]
        .iter()
        .find_map(|k| o.get(*k))
        .cloned()
        .unwrap_or(Value::Null);
    let raw: Vec<String> = match v {
        Value::Array(a) => a
            .iter()
            .filter_map(|x| match x {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        Value::String(s) => {
            if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(&s) {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            } else if s.contains('\n') {
                s.lines().map(str::to_string).collect()
            } else {
                s.split('|').map(str::to_string).collect()
            }
        }
        _ => Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    for c in raw {
        // "A) Foo", "B. Bar" → "Foo", "Bar"
        let mut t = clean_line(&c);
        let b = t.as_bytes();
        if b.len() > 2
            && b[0].is_ascii_alphabetic()
            && matches!(b[1], b')' | b'.' | b':')
            && b[2] == b' '
        {
            t = t[3..].trim().to_string();
        }
        if !t.is_empty() && !out.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
    }
    out
}

/// Map "B", "b)", "2" or the answer text onto one of `choices`; returns the exact choice text.
fn match_choice(answer: &str, choices: &[String]) -> Option<String> {
    let a = answer.trim();
    let na = crate::materials::normalized(a);
    if let Some(c) = choices
        .iter()
        .find(|c| c.eq_ignore_ascii_case(a) || crate::materials::normalized(c) == na)
    {
        return Some(c.clone());
    }
    let letter = a.trim_matches(['(', ')', '.', ':']).trim();
    if letter.len() == 1 {
        let ch = letter.as_bytes()[0].to_ascii_uppercase();
        if ch.is_ascii_uppercase() {
            return choices.get((ch - b'A') as usize).cloned();
        }
    }
    None
}

fn find_quiz_by_title<'a>(
    data: &'a LearnerData,
    subject: &str,
    title: &str,
) -> Option<&'a crate::workspace::Quiz> {
    let key = title_key(title);
    if key.is_empty() {
        return None;
    }
    data.quizzes
        .iter()
        .filter(|q| !q.archived && q.subject_id == subject)
        .find(|q| title_key(&q.title) == key)
}

/// Validate and save a model-authored quiz (same contract as `create_flashcards_in`).
pub(crate) fn create_quiz_in(
    data: &mut LearnerData,
    ctx_subject: Option<&str>,
    args: &Value,
) -> Result<ToolOutcome, String> {
    let raw = object_list(args, &["questions", "items", "quiz"]);
    if raw.is_empty() {
        return Err("No questions were sent. Send questions: [{type, question, choices, answer, explanation, source_id}] written from passages you read.".into());
    }
    let subject = subject_for_create(data, ctx_subject, args, &raw)?;
    if !has_usable_sources(data, &subject) {
        return Err(refuse_no_sources(data, &subject));
    }
    let subject_name = data
        .subject(&subject)
        .map(|s| s.name.clone())
        .unwrap_or_default();
    let top_source = arg_first(args, &["source_id", "source", "document_id"]).to_string();
    let ap_level = arg_first(args, &["level", "difficulty"]).eq_ignore_ascii_case("ap");
    let title = {
        let t = clean_line(arg_first(args, &["title", "name", "quiz"]));
        if t.is_empty() {
            format!("{subject_name} practice quiz")
        } else {
            clip(&t, 80)
        }
    };

    let mut ok: Vec<QuestionOk> = Vec::new();
    let mut rejected: Vec<Rejected> = Vec::new();
    let mut dupes = 0usize;
    let mut ignored = 0usize;
    {
        let mut grounder = Grounder::new(data, &subject);
        let existing: HashSet<String> = find_quiz_by_title(data, &subject, &title)
            .map(|q| {
                q.questions
                    .iter()
                    .map(|x| crate::materials::normalized(&x.prompt))
                    .collect()
            })
            .unwrap_or_default();
        let mut seen: HashSet<String> = HashSet::new();
        for (i, q) in raw.iter().enumerate() {
            if i >= MAX_QUESTIONS {
                ignored = raw.len() - MAX_QUESTIONS;
                break;
            }
            let n = i + 1;
            let prompt = clean_line(&obj_str(q, &["question", "prompt", "q", "front"]));
            let mut answer = clean_line(&obj_str(
                q,
                &["answer", "correct", "correct_answer", "back"],
            ));
            let explanation = clean_line(&obj_str(q, &["explanation", "why", "rationale"]));
            let mut source = obj_str(
                q,
                &["source_id", "source", "sourceId", "document_id", "doc_id"],
            );
            if source.is_empty() {
                source = top_source.clone();
            }
            let reject = |reason: String, rejected: &mut Vec<Rejected>| {
                rejected.push(Rejected {
                    n,
                    preview: prompt.clone(),
                    reason,
                });
            };
            if prompt.chars().count() < 8 || answer.is_empty() {
                reject("needs a question and an answer".into(), &mut rejected);
                continue;
            }
            if prompt.chars().count() > 400 || answer.chars().count() > 400 {
                reject(
                    "too long; keep questions and answers under 400 characters".into(),
                    &mut rejected,
                );
                continue;
            }
            let key = crate::materials::normalized(&prompt);
            if seen.contains(&key) || existing.contains(&key) {
                dupes += 1;
                continue;
            }
            let mut choices = choices_arg(q);
            let t = obj_str(q, &["type", "kind"]).to_lowercase();
            let wants_short = matches!(
                t.as_str(),
                "short" | "short_answer" | "short answer" | "open" | "free"
            );
            let is_mcq = !wants_short
                && (choices.len() >= 2
                    || matches!(
                        t.as_str(),
                        "mcq" | "multiple_choice" | "multiple choice" | "mc"
                    ));
            let mut options: Vec<String> = Vec::new();
            if is_mcq {
                match match_choice(&answer, &choices) {
                    Some(c) => answer = c,
                    None if !choices.is_empty() && choices.len() < 5 => {
                        // The model forgot to list the correct answer among the choices; add it.
                        choices.push(answer.clone());
                    }
                    None => {
                        reject(
                            "the answer must be one of the choices; list 3–5 choices including the correct one".into(),
                            &mut rejected,
                        );
                        continue;
                    }
                }
                if choices.len() < 3 {
                    reject(
                        "a multiple-choice question needs at least 3 choices".into(),
                        &mut rejected,
                    );
                    continue;
                }
                if ap_level && choices.len() < 4 {
                    reject(
                        "AP-style multiple choice needs 4–5 choices (one correct, three plausible distractors)".into(),
                        &mut rejected,
                    );
                    continue;
                }
                choices.truncate(5);
                if !choices.iter().any(|c| c.eq_ignore_ascii_case(&answer)) {
                    choices.pop();
                    choices.push(answer.clone());
                }
                // Rotate deterministically so the answer is not always first.
                let shift = (ok.len() + i) % choices.len();
                choices.rotate_left(shift);
                options = choices;
            }
            match grounder.check(&source, &answer, &prompt) {
                Ok(g) => {
                    seen.insert(key);
                    ok.push(QuestionOk {
                        kind: if is_mcq {
                            "multiple_choice"
                        } else {
                            "short_answer"
                        },
                        prompt,
                        options,
                        answer,
                        explanation,
                        g,
                    });
                }
                Err(reason) => reject(reason, &mut rejected),
            }
        }
    }

    let extending = find_quiz_by_title(data, &subject, &title).is_some();
    let needed = if extending { 1 } else { MIN_ITEMS };
    if ok.is_empty() && rejected.is_empty() && dupes > 0 {
        return Ok(ToolOutcome::ok(
            "Those questions already exist.",
            "Those questions already exist in that quiz, so nothing new was added.",
        ));
    }
    if ok.len() < needed {
        let mut msg = format!(
            "Nothing saved: I need at least {needed} grounded questions and only {} passed.",
            ok.len()
        );
        if !rejected.is_empty() {
            msg.push_str(&format!(
                "\nFix these and send all the questions again:\n{}",
                rejection_report(&rejected, "question")
            ));
        }
        if dupes > 0 {
            msg.push_str(&format!("\n({dupes} duplicate question(s) already exist.)"));
        }
        if rejected.is_empty() && dupes == 0 {
            msg.push_str(" Send at least 3 questions, each with its source_id.");
        }
        return Err(msg);
    }

    let t = now();
    let mut source_titles: Vec<String> = Vec::new();
    for c in &ok {
        if !source_titles.contains(&c.g.source_title) {
            source_titles.push(c.g.source_title.clone());
        }
    }
    let quiz_idx = data.quizzes.iter().position(|q| {
        !q.archived && q.subject_id == subject && title_key(&q.title) == title_key(&title)
    });
    let quiz_idx = match quiz_idx {
        Some(i) => i,
        None => {
            data.quizzes.push(crate::workspace::Quiz {
                id: new_id("quiz"),
                subject_id: subject.clone(),
                title: title.clone(),
                description: format!("Practice quiz written from {}.", source_titles.join(", ")),
                event_id: None,
                source_document_ids: Vec::new(),
                questions: Vec::new(),
                generation_key: generation_key(&subject, &title),
                created_at: t,
                updated_at: t,
                archived: false,
            });
            data.quizzes.len() - 1
        }
    };
    let mut added = 0usize;
    let mut capped = 0usize;
    let mut corrections: Vec<String> = Vec::new();
    {
        let quiz = &mut data.quizzes[quiz_idx];
        for c in ok {
            if quiz.questions.len() >= MAX_QUIZ_TOTAL {
                capped += 1;
                continue;
            }
            if let Some(n) = &c.g.note {
                corrections.push(format!("“{}”: {n}", clip(&c.prompt, 40)));
            }
            if let Some(doc_id) = &c.g.doc_id
                && !quiz.source_document_ids.contains(doc_id)
            {
                quiz.source_document_ids.push(doc_id.clone());
            }
            quiz.questions.push(crate::workspace::QuizQuestion {
                id: new_id("q"),
                kind: c.kind.into(),
                prompt: c.prompt,
                options: c.options,
                answer: c.answer,
                explanation: if c.explanation.is_empty() {
                    format!("From “{}”.", c.g.source_title)
                } else {
                    c.explanation
                },
                topic: if c.g.topic.is_empty() {
                    clip(&strip_suffix_words(&quiz.title), 60)
                } else {
                    clip(&c.g.topic, 60)
                },
                source_document_id: c.g.doc_id.clone(),
                source_title: c.g.source_title.clone(),
                source_excerpt: c.g.excerpt.clone(),
            });
            added += 1;
        }
        quiz.updated_at = t;
    }
    let (quiz_id, quiz_title, total) = {
        let q = &data.quizzes[quiz_idx];
        (q.id.clone(), q.title.clone(), q.questions.len())
    };

    let mut model = format!(
        "Saved {added} new question{} to “{quiz_title}” ({quiz_id}). The quiz now has {total} questions.",
        if added == 1 { "" } else { "s" }
    );
    if extending {
        model.push_str(" (Added to the existing quiz with that title.)");
    }
    if dupes > 0 {
        model.push_str(&format!(
            " Skipped {dupes} duplicate{}.",
            if dupes == 1 { "" } else { "s" }
        ));
    }
    if ignored > 0 || capped > 0 {
        model.push_str(&format!(
            " Ignored {} question(s) past the limits ({MAX_QUESTIONS} per call, {MAX_QUIZ_TOTAL} per quiz).",
            ignored + capped
        ));
    }
    if !corrections.is_empty() {
        model.push_str(&format!(" Citation fixes: {}.", corrections.join("; ")));
    }
    if !rejected.is_empty() {
        model.push_str(&format!(
            "\nNot saved ({}). Fix them and call create_quiz again with the same title to add them:\n{}",
            rejected.len(),
            rejection_report(&rejected, "question")
        ));
    }
    model.push_str("\nTell the student in one line what you made.");
    Ok(ToolOutcome::ok(
        format!(
            "Saved {added} question{} to “{}”",
            if added == 1 { "" } else { "s" },
            clip(&quiz_title, 50)
        ),
        model,
    )
    .with_artifact(
        "quiz",
        &quiz_id,
        &quiz_title,
        &format!("{total} questions"),
        Some(&subject),
    )
    .refresh("library")
    .refresh("week"))
}

// ---------------------------------------------------------------------------------------
// Tool definitions + dispatch
// ---------------------------------------------------------------------------------------

pub fn definitions(_ctx: &ToolContext) -> Vec<Value> {
    tool_definitions()
}

fn tool_definitions() -> Vec<Value> {
    use crate::tools::tool;
    vec![
        tool(
            "search_resources",
            "Find passages in the student's files, notes, decks and quizzes. Use before teaching or answering.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "subject_id": { "type": "string", "description": "Class id or name. Optional." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 8 }
                },
                "required": ["query"]
            }),
        ),
        tool(
            "read_resource",
            "Read one file, note, deck or quiz in parts. Pass an id or title from search_resources or list_resources.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Resource id or a piece of its title." },
                    "part": { "type": "integer", "minimum": 1 }
                },
                "required": ["id"]
            }),
        ),
        tool(
            "list_resources",
            "List the student's files, decks and quizzes with ids and status.",
            json!({
                "type": "object",
                "properties": {
                    "subject_id": { "type": "string", "description": "Class id or name. Optional." }
                }
            }),
        ),
        tool(
            "create_flashcards",
            "Save flashcards you wrote from passages you read. Each card needs its source_id; unsupported cards are rejected.",
            json!({
                "type": "object",
                "properties": {
                    "subject_id": { "type": "string", "description": "Class id or name. Optional for a tutor." },
                    "title": { "type": "string" },
                    "cards": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "front": { "type": "string" },
                                "back": { "type": "string" },
                                "source_id": { "type": "string" }
                            },
                            "required": ["front", "back", "source_id"]
                        }
                    }
                },
                "required": ["title", "cards"]
            }),
        ),
        tool(
            "create_quiz",
            "Save a grounded quiz. Cite each question with source_id; level=ap means 4–5 choice application items.",
            json!({
                "type": "object",
                "properties": {
                    "subject_id": { "type": "string", "description": "Class id or name. Optional for a tutor." },
                    "title": { "type": "string" },
                    "level": { "type": "string", "enum": ["standard", "ap"], "description": "ap = deep conceptual application questions with 4–5 choices." },
                    "questions": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "type": { "type": "string", "enum": ["mcq", "short"] },
                                "question": { "type": "string" },
                                "choices": { "type": "array", "items": { "type": "string" } },
                                "answer": { "type": "string" },
                                "explanation": { "type": "string" },
                                "source_id": { "type": "string" }
                            },
                            "required": ["question", "answer", "source_id"]
                        }
                    }
                },
                "required": ["title", "questions"]
            }),
        ),
    ]
}

pub async fn execute(ctx: &ToolContext, name: &str, args: &Value) -> Option<ToolOutcome> {
    Some(match name {
        "search_resources" => {
            let query = arg_first(args, &["query", "q", "text"]);
            let limit = arg_usize(args, "limit").unwrap_or(5).clamp(1, 8);
            with_data(ctx, |d| {
                let scope = scope_for(ctx, d, args);
                search_outcome(d, scope.as_deref(), query, limit)
            })
        }
        "read_resource" => {
            let key = arg_first(args, &["id", "resource_id", "title", "name"]);
            let part = arg_usize(args, "part");
            let query = arg_str(args, "query");
            with_data(ctx, |d| {
                let scope = scope_for(ctx, d, args);
                read_outcome(d, scope.as_deref(), key, part, query)
            })
        }
        "list_resources" => with_data(ctx, |d| {
            let scope = scope_for(ctx, d, args);
            list_outcome(d, scope.as_deref())
        }),
        "create_flashcards" => saved(
            ctx.st.learners.update(&ctx.username, |d| {
                create_flashcards_in(d, ctx.subject_id.as_deref(), args)
            }),
            "flashcards",
        ),
        "create_quiz" => saved(
            ctx.st.learners.update(&ctx.username, |d| {
                create_quiz_in(d, ctx.subject_id.as_deref(), args)
            }),
            "quiz",
        ),
        _ => return None,
    })
}

fn with_data(ctx: &ToolContext, f: impl FnOnce(&LearnerData) -> ToolOutcome) -> ToolOutcome {
    match ctx.st.learners.read(&ctx.username, f) {
        Ok(o) => o,
        Err(e) => ToolOutcome::err(format!("Could not read the student's library: {e}")),
    }
}

fn saved(r: Result<ToolOutcome, String>, what: &str) -> ToolOutcome {
    match r {
        Ok(o) => o,
        Err(e) if !e.starts_with("storage:") => ToolOutcome::err(e),
        Err(e) => ToolOutcome::err(format!("Could not save the {what}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        learner::{ReviewItem, Subject},
        workspace::{FlashcardDeck, Quiz, QuizAttempt, QuizQuestion},
    };

    fn subject(id: &str, name: &str) -> Subject {
        Subject {
            id: id.into(),
            name: name.into(),
            emoji: "📘".into(),
            color: "#2f6fed".into(),
            ..Default::default()
        }
    }

    fn doc(id: &str, subject: Option<&str>, title: &str, created: i64) -> Document {
        Document {
            id: id.into(),
            subject_id: subject.map(str::to_string),
            title: title.into(),
            content: format!("{title} body text that is long enough to be real content."),
            kind: "note".into(),
            source: "user".into(),
            source_kind: "note".into(),
            created_at: created,
            updated_at: created,
            processing_status: "ready".into(),
            ..Default::default()
        }
    }

    fn card(id: &str, subject: &str, due: &str) -> ReviewItem {
        ReviewItem {
            id: id.into(),
            subject_id: subject.into(),
            question: format!("q {id}"),
            answer: format!("a {id}"),
            due: due.into(),
            ..Default::default()
        }
    }

    fn sample() -> LearnerData {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        d.subjects.push(subject("bio", "Biology"));
        d.subjects.push(Subject {
            archived: true,
            ..subject("old", "Old class")
        });
        d.documents.push(doc("d1", Some("gov"), "Syllabus", 100));
        d.documents.push(doc("d2", Some("gov"), "Notes", 300));
        d.documents.push(doc("d3", Some("bio"), "Cells", 200));
        d.documents.push(doc("d4", None, "Loose note", 400));
        d.documents
            .push(doc("d5", Some("old"), "Archived class doc", 500));
        let yesterday = "2000-01-01";
        let future = "2999-01-01";
        d.review_items.push(card("c1", "gov", yesterday));
        d.review_items.push(card("c2", "gov", future));
        d.review_items.push(card("c3", "gov", yesterday));
        d.review_items.push(ReviewItem {
            archived: true,
            ..card("c4", "gov", yesterday)
        });
        d.decks.push(FlashcardDeck {
            id: "deck1".into(),
            subject_id: "gov".into(),
            title: "Gov cards".into(),
            card_ids: vec!["c1".into(), "c2".into(), "c4".into()],
            updated_at: 50,
            ..Default::default()
        });
        d.decks.push(FlashcardDeck {
            id: "deck_empty".into(),
            subject_id: "gov".into(),
            title: "Empty".into(),
            ..Default::default()
        });
        d.quizzes.push(Quiz {
            id: "quiz1".into(),
            subject_id: "gov".into(),
            title: "Gov quiz".into(),
            questions: vec![QuizQuestion {
                id: "qq1".into(),
                prompt: "p".into(),
                answer: "a".into(),
                ..Default::default()
            }],
            updated_at: 60,
            ..Default::default()
        });
        d.quiz_attempts.push(QuizAttempt {
            id: "a1".into(),
            quiz_id: "quiz1".into(),
            score: 0.5,
            completed_at: 10,
            ..Default::default()
        });
        d.quiz_attempts.push(QuizAttempt {
            id: "a2".into(),
            quiz_id: "quiz1".into(),
            score: 0.75,
            completed_at: 20,
            ..Default::default()
        });
        d
    }

    #[test]
    fn library_has_the_documented_shape() {
        let v = library_json(&sample(), None);
        // active subjects only, sorted by name
        let subs = v["subjects"].as_array().unwrap();
        assert_eq!(subs.len(), 2);
        assert_eq!(subs[0]["id"], "bio");
        let gov = &subs[1];
        assert_eq!(gov["counts"]["files"], 2);
        assert_eq!(gov["counts"]["decks"], 1);
        assert_eq!(gov["counts"]["quizzes"], 1);
        assert_eq!(gov["counts"]["dueCards"], 2);
        // files: newest first, archived-class docs hidden, unassigned kept
        let files = v["files"].as_array().unwrap();
        let ids: Vec<&str> = files.iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["d4", "d2", "d3", "d1"]);
        let f = &files[1];
        for key in [
            "id",
            "subjectId",
            "title",
            "fileName",
            "kind",
            "source",
            "docType",
            "status",
            "note",
            "chars",
            "pages",
            "size",
            "addedAt",
            "url",
        ] {
            assert!(f.get(key).is_some(), "missing {key}");
        }
        assert_eq!(f["kind"], "note");
        assert_eq!(f["source"], "user");
        assert_eq!(f["status"], "ready");
        assert!(files[0]["subjectId"].is_null());
        // decks: only live cards counted; empty decks hidden
        let decks = v["decks"].as_array().unwrap();
        assert_eq!(decks.len(), 1);
        assert_eq!(decks[0]["cards"], 2);
        assert_eq!(decks[0]["due"], 1);
        // quizzes: last attempt
        let q = &v["quizzes"][0];
        assert_eq!(q["questions"], 1);
        assert_eq!(q["attempts"], 2);
        assert_eq!(q["lastScore"], 0.75);
        assert!(v.get("truncated").is_none());
    }

    #[test]
    fn library_filters_by_subject_but_counts_everything() {
        let v = library_json(&sample(), Some("bio"));
        assert_eq!(v["subjects"].as_array().unwrap().len(), 2);
        assert_eq!(v["subjects"][1]["counts"]["files"], 2);
        let files = v["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["id"], "d3");
        assert!(v["decks"].as_array().unwrap().is_empty());
        assert!(v["quizzes"].as_array().unwrap().is_empty());
        let gov = library_json(&sample(), Some("gov"));
        assert_eq!(gov["decks"].as_array().unwrap().len(), 1);
        assert_eq!(gov["quizzes"].as_array().unwrap().len(), 1);
        // unknown subject -> empty lists, no panic
        let none = library_json(&sample(), Some("nope"));
        assert!(none["files"].as_array().unwrap().is_empty());
    }

    #[test]
    fn library_null_score_without_attempts_and_empty_data() {
        let mut d = sample();
        d.quiz_attempts.clear();
        assert!(library_json(&d, None)["quizzes"][0]["lastScore"].is_null());
        let empty = library_json(&LearnerData::fresh("x"), None);
        assert!(empty["subjects"].as_array().unwrap().is_empty());
        assert!(empty["files"].as_array().unwrap().is_empty());
    }

    #[test]
    fn library_classifies_kinds_sources_and_statuses() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        let upload = Document {
            id: "u".into(),
            subject_id: Some("gov".into()),
            title: "Scan".into(),
            kind: "upload".into(),
            source: "user".into(),
            source_kind: "upload".into(),
            file_name: "scan.pdf".into(),
            processing_status: "failed".into(),
            processing_note: "No text layer".into(),
            ..Default::default()
        };
        let pending = Document {
            id: "p".into(),
            processing_status: "pending".into(),
            ..upload.clone()
        };
        let canvas = Document {
            id: "c".into(),
            source: "canvas".into(),
            source_kind: "canvas".into(),
            kind: "note".into(),
            file_name: String::new(),
            processing_status: "ready".into(),
            ..Default::default()
        };
        let link = Document {
            id: "l".into(),
            kind: "link".into(),
            source_kind: "link".into(),
            url: Some("https://example.com".into()),
            ..Default::default()
        };
        assert_eq!(
            (doc_kind(&upload), doc_source(&upload), doc_status(&upload)),
            ("file", "upload", "failed")
        );
        assert_eq!(doc_status(&pending), "pending");
        assert_eq!(
            (doc_kind(&canvas), doc_source(&canvas)),
            ("canvas", "canvas")
        );
        assert_eq!(doc_kind(&link), "link");
        d.documents.extend([upload, pending, canvas, link]);
        let v = library_json(&d, None);
        let f = v["files"].as_array().unwrap();
        assert_eq!(f.len(), 4);
        let up = f.iter().find(|x| x["id"] == "u").unwrap();
        assert_eq!(up["note"], "No text layer");
        assert_eq!(up["fileName"], "scan.pdf");
    }

    #[test]
    fn library_caps_files_and_flags_truncation() {
        let mut d = LearnerData::fresh("t");
        for i in 0..230 {
            d.documents
                .push(doc(&format!("d{i}"), None, &format!("Doc {i}"), i));
        }
        let v = library_json(&d, None);
        assert_eq!(v["files"].as_array().unwrap().len(), 200);
        assert_eq!(v["truncated"], true);
        assert_eq!(v["files"][0]["id"], "d229");
    }

    // ---- retrieval -------------------------------------------------------------------

    fn gov_data() -> LearnerData {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        d.subjects.push(subject("bio", "Biology"));
        let mut review = doc("d_review", Some("gov"), "Government Exam Review Guide", 200);
        review.doc_type = "review_guide".into();
        review.content = "UNIT 4 REVIEW\n\
            Federalist 51: argues that separation of powers and checks and balances protect liberty.\n\
            Brutus 1 — warns that a large republic threatens state power.\n\
            Marbury v. Madison established judicial review.\n\
            \n\
            UNIT 5 REVIEW\n\
            Citizens United: independent political spending is protected speech.\n\
            Gideon v. Wainwright guaranteed counsel for poor defendants."
            .into();
        d.documents.push(review);
        let mut cells = doc("d_cells", Some("bio"), "Cell structure notes", 100);
        cells.content =
            "The mitochondria is the powerhouse of the cell. Ribosomes build proteins. \
            The nucleus stores DNA. Chloroplasts perform photosynthesis in plant cells."
                .into();
        d.documents.push(cells);
        let mut loose = doc("d_loose", None, "Loose study note", 150);
        loose.content =
            "Remember the Electoral College has 538 electors and 270 wins the presidency.".into();
        d.documents.push(loose);
        d
    }

    #[test]
    fn stemming_is_consistent_across_light_variants() {
        for (a, b) in [
            ("powers", "power"),
            ("branches", "branch"),
            ("voting", "voted"),
            ("votes", "vote"),
            ("studies", "study"),
            ("running", "run"),
            ("amendments", "amendment"),
            ("classes", "class"),
        ] {
            let ta = tokenize(a);
            let tb = tokenize(b);
            assert_eq!(ta, tb, "{a} vs {b}");
            assert_eq!(ta.len(), 1);
        }
        assert_eq!(tokenize("congress"), tokenize("Congress"));
        assert_ne!(tokenize("congress"), tokenize("congres_"));
    }

    #[test]
    fn tokenizer_drops_stop_words_and_folds_accents() {
        assert_eq!(
            tokenize("What is the role of the Senate?"),
            tokenize("role senate")
        );
        assert_eq!(tokenize("What is the role of the Senate?").len(), 2);
        assert_eq!(tokenize("Canción"), tokenize("cancion"));
        assert_eq!(tokenize("student's notes"), tokenize("students notes"));
        assert!(tokenize("   ...  ").is_empty());
        // CJK becomes bigrams and never panics.
        let t = tokenize("日本語の授業");
        assert!(!t.is_empty());
        assert!(tokenize("🙂🙂 emoji 🙂").contains(&"emoji".to_string()));
    }

    #[test]
    fn headings_are_detected() {
        assert_eq!(
            heading_text("# Unit 4: Congress").as_deref(),
            Some("Unit 4: Congress")
        );
        assert_eq!(heading_text("Slide 3").as_deref(), Some("Slide 3"));
        assert_eq!(
            heading_text("THE EXECUTIVE BRANCH").as_deref(),
            Some("THE EXECUTIVE BRANCH")
        );
        assert_eq!(
            heading_text("1. Introduction").as_deref(),
            Some("1. Introduction")
        );
        assert_eq!(heading_text("Key terms:").as_deref(), Some("Key terms"));
        assert!(
            heading_text("Federalist 51: argues that separation of powers protects liberty.")
                .is_none()
        );
        assert!(heading_text("part of the reason is cost").is_none());
        assert!(heading_text("").is_none());
    }

    fn long_text(paragraphs: usize) -> String {
        let sentence =
            "The legislative branch writes laws and the executive branch enforces them. ";
        (0..paragraphs)
            .map(|i| format!("Section {i} heading\n{}", sentence.repeat(6 + i % 5)))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    #[test]
    fn chunking_covers_text_with_bounded_sizes() {
        let text = long_text(30);
        let chunks = chunk_text(&text);
        assert!(chunks.len() > 5);
        let mut last_start = 0;
        for (i, c) in chunks.iter().enumerate() {
            let len = text[c.start..c.end].chars().count();
            assert!(len <= 1100, "chunk {i} has {len} chars");
            assert!(len >= 1);
            assert!(c.start >= last_start);
            last_start = c.start;
        }
        // Coverage: every sentence start is inside some chunk.
        for (off, _) in text.match_indices("The legislative") {
            assert!(
                chunks.iter().any(|c| c.start <= off && off < c.end),
                "offset {off} not covered"
            );
        }
        // Heading context is carried.
        assert!(chunks.iter().skip(1).any(|c| c.heading.is_some()));
    }

    #[test]
    fn a_single_huge_paragraph_is_split_with_overlap() {
        let sentence = "Checks and balances keep any branch from dominating. ";
        let text = sentence.repeat(60); // one ~3k-char line
        let chunks = chunk_text(&text);
        assert!(chunks.len() >= 3);
        for c in &chunks {
            assert!(text[c.start..c.end].chars().count() <= 1000);
        }
        // Consecutive chunks overlap (next starts before previous ends).
        assert!(chunks.windows(2).any(|w| w[1].start < w[0].end));
        // But progress is always made.
        assert!(chunks.windows(2).all(|w| w[1].start > w[0].start));
    }

    #[test]
    fn chunking_handles_empty_tiny_and_unicode_text() {
        assert!(chunk_text("").is_empty());
        assert!(chunk_text("   \n\n  ").is_empty());
        let tiny = chunk_text("One short note.");
        assert_eq!(tiny.len(), 1);
        let uni = "Café société — naïve résumé 日本語。\n".repeat(80);
        for c in chunk_text(&uni) {
            assert!(!uni[c.start..c.end].is_empty()); // would panic on a bad boundary
        }
        // A line with no whitespace at all must still split on char boundaries.
        let blob = "é".repeat(3000);
        let chunks = chunk_text(&blob);
        assert!(chunks.len() >= 3);
    }

    #[test]
    fn parts_are_contiguous_and_about_3500_chars() {
        let text = long_text(120);
        let parts = doc_parts(&text);
        assert!(parts.len() > 3);
        for w in parts.windows(2) {
            assert!(w[0].1 <= w[1].0);
        }
        for (a, b) in &parts {
            let n = text[*a..*b].chars().count();
            assert!(n <= 4300, "part has {n} chars");
        }
        assert_eq!(parts.last().unwrap().1, text.trim_end().len());
        assert!(doc_parts("").is_empty());
        assert_eq!(doc_parts("short").len(), 1);
    }

    #[test]
    fn whole_phrase_queries_no_longer_need_to_match_verbatim() {
        let d = gov_data();
        // The old substring search returned nothing for this.
        let hits = retrieve_passages(&d, None, "government exam topics", 5);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].doc_id, "d_review");
        // Plurals and word order are forgiven.
        let hits = retrieve_passages(
            &d,
            None,
            "what do the checks and balances in Federalist 51 say",
            3,
        );
        assert_eq!(hits[0].doc_id, "d_review");
        assert!(hits[0].text.contains("Federalist 51"));
        assert_eq!(hits[0].part, 1);
        assert_eq!(hits[0].total_parts, 1);
        assert_eq!(hits[0].kind, "note");
    }

    #[test]
    fn titles_headings_and_phrases_are_boosted() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        let mut a = doc("a", Some("gov"), "Syllabus", 100);
        a.doc_type = "syllabus".into();
        a.content = "Course policies and grading. Late work loses ten percent.".into();
        let mut b = doc("b", Some("gov"), "Random notes", 100);
        b.content = "The syllabus was handed out on day one but I lost it. Grading is hard.".into();
        d.documents.extend([a, b]);
        // Title/doc-type match wins even though the word is not in the body of A.
        let hits = retrieve_passages(&d, Some("gov"), "syllabus", 2);
        assert_eq!(hits[0].doc_id, "a");

        // Exact phrase beats scattered terms.
        let mut d = LearnerData::fresh("t");
        let mut p1 = doc("p1", None, "Notes one", 100);
        p1.content =
            "Power is separated here. The branches of the separation are many and powers vary."
                .into();
        let mut p2 = doc("p2", None, "Notes two", 100);
        p2.content =
            "Madison explains separation of powers as the key safeguard for liberty.".into();
        d.documents.extend([p1, p2]);
        let hits = retrieve_passages(&d, None, "separation of powers", 2);
        assert_eq!(hits[0].doc_id, "p2");
    }

    #[test]
    fn retrieval_is_subject_scoped() {
        let d = gov_data();
        // A tutor sees its class and unassigned notes, not other classes.
        let hits = retrieve_passages(&d, Some("gov"), "mitochondria cell", 5);
        assert!(hits.iter().all(|h| h.doc_id != "d_cells"));
        let hits = retrieve_passages(&d, Some("gov"), "electoral college electors", 5);
        assert_eq!(hits[0].doc_id, "d_loose");
        let hits = retrieve_passages(&d, Some("bio"), "federalist", 5);
        assert!(hits.is_empty());
        // The general agent sees everything.
        let hits = retrieve_passages(&d, None, "mitochondria", 5);
        assert_eq!(hits[0].doc_id, "d_cells");
        // Archived classes are invisible.
        let mut d2 = gov_data();
        d2.subjects[1].archived = true;
        assert!(retrieve_passages(&d2, None, "mitochondria", 5).is_empty());
    }

    #[test]
    fn retrieval_edge_cases() {
        let empty = LearnerData::fresh("t");
        assert!(retrieve_passages(&empty, None, "anything", 5).is_empty());
        let d = gov_data();
        assert!(retrieve_passages(&d, None, "", 5).is_empty());
        assert!(retrieve_passages(&d, None, "the of and", 5).is_empty());
        assert!(retrieve_passages(&d, None, "zebra", 5).is_empty());
        assert!(retrieve_passages(&d, None, "federalist", 0).is_empty());
        // Documents without extracted text are not retrievable.
        let mut d2 = gov_data();
        d2.documents[0].content.clear();
        assert!(retrieve_passages(&d2, None, "federalist", 5).is_empty());
    }

    #[test]
    fn long_documents_return_the_right_part() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        let mut big = doc("big", Some("gov"), "Textbook chapter", 100);
        let filler = long_text(120);
        big.content = format!(
            "{filler}\n\nSection X heading\nThe zebra amendment, ratified in 1999, protects striped animals."
        );
        d.documents.push(big);
        let hits = retrieve_passages(&d, Some("gov"), "zebra amendment", 3);
        assert_eq!(hits[0].doc_id, "big");
        assert!(hits[0].text.contains("zebra"));
        assert!(hits[0].total_parts > 3);
        assert_eq!(hits[0].part, hits[0].total_parts);
        // The part number matches what read_resource will serve.
        let parts = doc_parts(&d.documents[0].content);
        let (a, b) = parts[hits[0].part - 1];
        assert!(d.documents[0].content[a..b].contains("zebra amendment"));
    }

    #[test]
    fn unicode_content_is_searchable() {
        let mut d = LearnerData::fresh("t");
        let mut es = doc("es", None, "Vocabulario", 100);
        es.content =
            "La canción es una forma de arte. El niño canta una canción en la escuela.".into();
        d.documents.push(es);
        let hits = retrieve_passages(&d, None, "cancion nino", 3);
        assert_eq!(hits[0].doc_id, "es");
        let mut jp = doc("jp", None, "日本語", 100);
        jp.content = "東京は日本の首都です。大阪は大きな都市です。".into();
        d.documents.push(jp);
        let hits = retrieve_passages(&d, None, "日本の首都", 3);
        assert_eq!(hits[0].doc_id, "jp");
    }

    #[test]
    fn decks_and_quizzes_are_searchable_but_rank_below_sources() {
        let mut d = gov_data();
        d.review_items.push(ReviewItem {
            id: "c1".into(),
            subject_id: "gov".into(),
            question: "Which case established judicial review?".into(),
            answer: "Marbury v. Madison".into(),
            due: "2000-01-01".into(),
            ..Default::default()
        });
        d.decks.push(crate::workspace::FlashcardDeck {
            id: "deck1".into(),
            subject_id: "gov".into(),
            title: "Court cases".into(),
            card_ids: vec!["c1".into()],
            ..Default::default()
        });
        d.quizzes.push(crate::workspace::Quiz {
            id: "quiz1".into(),
            subject_id: "gov".into(),
            title: "Cases quiz".into(),
            questions: vec![crate::workspace::QuizQuestion {
                id: "q1".into(),
                prompt: "Gideon guaranteed what?".into(),
                answer: "counsel for poor defendants".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let hits = retrieve_passages(&d, Some("gov"), "judicial review marbury", 5);
        let kinds: Vec<&str> = hits.iter().map(|h| h.kind).collect();
        assert!(kinds.contains(&"deck"));
        assert!(hits.iter().any(|h| h.doc_id == "d_review"));
        let hits = retrieve_passages(&d, Some("gov"), "gideon counsel", 5);
        assert!(hits.iter().any(|h| h.kind == "quiz"));
    }

    #[test]
    fn per_document_cap_keeps_results_diverse() {
        let mut d = LearnerData::fresh("t");
        let mut big = doc("big", None, "Huge", 100);
        big.content = long_text(60);
        let mut small = doc("small", None, "Tiny", 100);
        small.content = "The legislative branch is Congress.".into();
        d.documents.extend([big, small]);
        let hits = retrieve_passages(&d, None, "legislative branch", 5);
        assert!(hits.iter().filter(|h| h.doc_id == "big").count() <= 3);
        assert!(hits.iter().any(|h| h.doc_id == "small"));
    }

    #[test]
    fn format_passages_respects_the_budget() {
        let ps: Vec<Passage> = (0..10)
            .map(|i| Passage {
                doc_id: format!("doc_{i}"),
                title: "A very long title ".repeat(10),
                part: 2,
                total_parts: 7,
                text: "word ".repeat(300),
                score: 1.0,
                kind: "file",
            })
            .collect();
        let s = format_passages(&ps);
        assert!(s.chars().count() <= 3600, "{}", s.chars().count());
        assert!(s.starts_with("[doc_0 · "));
        assert!(s.contains("· part 2/7]"));
        assert_eq!(format_passages(&[]), "");
    }

    #[test]
    fn content_free_queries_get_an_overview_of_the_key_documents() {
        // A review guide that never says "government", "exam" or "topics".
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        let mut guide = doc("guide", Some("gov"), "UNIT 4 REVIEW", 100);
        guide.doc_type = "review_guide".into();
        guide.content = "UNIT 4 REVIEW\nFederalist 51: argues that separation of powers protects liberty.\nMarbury v. Madison established judicial review.".into();
        let mut other = doc("other", Some("gov"), "Lecture scribbles", 200);
        other.doc_type = "notes".into();
        other.content = "Scribbles about the weather and lunch menus.".into();
        d.documents.extend([guide, other]);
        for q in [
            "government exam topics",
            "what will be on the exam",
            "what does the review cover?",
        ] {
            let hits = retrieve_passages(&d, Some("gov"), q, 5);
            assert!(!hits.is_empty(), "{q}");
            assert_eq!(hits[0].doc_id, "guide", "{q}");
            assert!(hits[0].text.contains("Federalist 51"));
        }
        // A real content word still means a real search (no overview).
        let hits = retrieve_passages(&d, Some("gov"), "weather", 5);
        assert_eq!(hits[0].doc_id, "other");
        assert!(hits.iter().all(|h| h.doc_id != "guide"));
        // And the tool is honest when nothing at all matches.
        assert!(
            search_outcome(&d, Some("gov"), "zebra", 5)
                .model
                .contains("Nothing in Government matched")
        );
    }

    #[test]
    fn a_few_megabytes_of_notes_search_quickly() {
        let build = |docs: usize| {
            let mut d = LearnerData::fresh("t");
            d.subjects.push(subject("gov", "Government"));
            for i in 0..docs {
                let mut x = doc(&format!("big{i}"), Some("gov"), &format!("Big document {i}"), i as i64);
                x.content = long_text(300);
                d.documents.push(x);
            }
            d
        };
        // The fastest of a few runs, so a busy computer (other builds, other tests) disturbs it less.
        let time = |d: &LearnerData| {
            (0..3)
                .map(|_| {
                    let t = std::time::Instant::now();
                    let hits = retrieve_passages(d, Some("gov"), "executive branch enforces laws", 5);
                    assert_eq!(hits.len(), 5);
                    t.elapsed()
                })
                .min()
                .unwrap()
        };
        let (small, big) = (build(10), build(30));
        let total: usize = big.documents.iter().map(|x| x.content.len()).sum();
        assert!(total > 2_000_000, "{total}");
        let (t_small, t_big) = (time(&small), time(&big));
        eprintln!("retrieval over {total} bytes took {t_big:?} ({t_small:?} for a third of it)");
        // Wall-clock limits fail on a loaded computer, so the guard is relative: three times the notes
        // must cost about three times as much, not nine (a quadratic regression). The slack covers
        // scheduling noise on tiny timings.
        assert!(
            t_big.as_secs_f64() < t_small.as_secs_f64() * 6.0 + 0.25,
            "{t_big:?} for {total} bytes vs {t_small:?} for a third of it"
        );
    }

    #[test]
    fn decks_and_quizzes_cannot_crowd_out_the_source() {
        let mut d = gov_data();
        for i in 0..6 {
            d.review_items.push(ReviewItem {
                id: format!("c{i}"),
                subject_id: "gov".into(),
                question: format!("Federalist 51 separation of powers card {i}?"),
                answer: "checks and balances protect liberty".into(),
                due: "2000-01-01".into(),
                ..Default::default()
            });
            d.decks.push(crate::workspace::FlashcardDeck {
                id: format!("deck{i}"),
                subject_id: "gov".into(),
                title: format!("Federalist deck {i}"),
                card_ids: vec![format!("c{i}")],
                ..Default::default()
            });
        }
        let hits = retrieve_passages(&d, Some("gov"), "federalist 51 separation of powers", 5);
        assert!(hits.iter().any(|h| h.doc_id == "d_review"));
        assert!(
            hits.iter().filter(|h| h.kind == "deck").count() <= 1,
            "{hits:?}"
        );
    }

    #[test]
    fn resolving_a_title_prefers_the_source_over_things_made_from_it() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        d.documents
            .push(doc("src", Some("gov"), "UNIT 4 REVIEW", 100));
        d.review_items.push(card("c1", "gov", "2000-01-01"));
        d.decks.push(crate::workspace::FlashcardDeck {
            id: "deck1".into(),
            subject_id: "gov".into(),
            title: "UNIT 4 REVIEW flashcards".into(),
            card_ids: vec!["c1".into()],
            updated_at: 999,
            ..Default::default()
        });
        assert_eq!(
            resolve_resource(&d, Some("gov"), "review").unwrap().0.id(),
            "src"
        );
    }

    // ---- inventory + digest -----------------------------------------------------------

    #[test]
    fn library_context_lists_ids_and_stays_compact() {
        let empty = LearnerData::fresh("t");
        assert_eq!(
            library_context(&empty, None),
            "No materials yet — ask the student to drop files or import from Canvas."
        );
        let mut d = gov_data();
        d.documents.push(Document {
            id: "d_scan".into(),
            subject_id: Some("gov".into()),
            title: "Scan.pdf".into(),
            kind: "upload".into(),
            source_kind: "upload".into(),
            file_name: "scan.pdf".into(),
            processing_status: "pending".into(),
            ..Default::default()
        });
        let ctx = library_context(&d, Some("gov"));
        assert!(
            ctx.starts_with("Class materials: [d_review] Government Exam Review Guide (ready)"),
            "{ctx}"
        );
        assert!(ctx.contains("[d_loose]"), "tutor sees unassigned notes");
        assert!(!ctx.contains("d_cells"), "other classes are hidden");
        assert!(ctx.contains("[d_scan] Scan.pdf (processing)"));
        // General scope tags the class.
        let all = library_context(&d, None);
        assert!(all.starts_with("Materials:"));
        assert!(all.contains("d_cells"));
        assert!(all.contains("Biology, ready"));
        // Decks and quizzes show up with counts.
        d.review_items.push(card("c1", "gov", "2000-01-01"));
        d.decks.push(FlashcardDeck {
            id: "deck1".into(),
            subject_id: "gov".into(),
            title: "Court cases".into(),
            card_ids: vec!["c1".into()],
            ..Default::default()
        });
        d.quizzes.push(Quiz {
            id: "quiz1".into(),
            subject_id: "gov".into(),
            title: "Unit quiz".into(),
            questions: vec![QuizQuestion::default()],
            ..Default::default()
        });
        let ctx = library_context(&d, Some("gov"));
        assert!(
            ctx.contains("decks: [deck1] Court cases (1 cards, 1 due)"),
            "{ctx}"
        );
        assert!(ctx.contains("quizzes: [quiz1] Unit quiz (1 questions)"));
        // 60 long-titled files still fit in ~900 chars.
        let mut big = LearnerData::fresh("t");
        for i in 0..60 {
            big.documents.push(doc(
                &format!("doc_{i:016x}"),
                None,
                &format!("A rather long document title number {i} about things"),
                i,
            ));
        }
        let ctx = library_context(&big, None);
        assert!(ctx.chars().count() <= 900, "{}", ctx.chars().count());
        assert!(ctx.contains(" more"));
    }

    #[test]
    fn tutor_digest_summarises_the_class() {
        let mut d = gov_data();
        let when = crate::learner::add_days(&today_local(), 11);
        d.events.push(crate::learner::CalendarEvent {
            id: "e1".into(),
            title: "Government midterm".into(),
            date: when,
            kind: "exam".into(),
            subject_id: Some("gov".into()),
            ..Default::default()
        });
        d.events.push(crate::learner::CalendarEvent {
            id: "e2".into(),
            title: "Bio quiz".into(),
            date: crate::learner::add_days(&today_local(), 2),
            kind: "exam".into(),
            subject_id: Some("bio".into()),
            ..Default::default()
        });
        d.agent.topic_stats.push(crate::workspace::TopicStat {
            subject_id: Some("gov".into()),
            topic: "checks and balances".into(),
            attempts: 4,
            correct: 1,
            ..Default::default()
        });
        let s = subject_tutor_digest(&d, "gov");
        assert!(s.chars().count() <= 600, "{}", s.chars().count());
        assert!(s.contains("Government Exam Review Guide"), "{s}");
        assert!(s.contains("covers:"), "{s}");
        assert!(s.contains("UNIT 4 REVIEW"), "{s}");
        assert!(s.contains("Government midterm"), "{s}");
        assert!(s.contains("in 11d"), "{s}");
        assert!(!s.contains("Bio quiz"));
        assert!(s.contains("Weak spots: checks and balances"), "{s}");
        // Nothing to say -> empty.
        assert_eq!(
            subject_tutor_digest(&gov_data(), "bio").contains("Cell structure notes"),
            true
        );
        assert_eq!(subject_tutor_digest(&LearnerData::fresh("t"), "gov"), "");
        // Budget holds with a pile of files.
        let mut big = gov_data();
        for i in 0..40 {
            let mut x = doc(
                &format!("x{i}"),
                Some("gov"),
                &format!("Very long file title number {i} here"),
                i,
            );
            x.content = "# Heading one\n# Heading two\n# Heading three\nsome body text here".into();
            big.documents.push(x);
        }
        assert!(subject_tutor_digest(&big, "gov").chars().count() <= 600);
    }

    // ---- resolution -------------------------------------------------------------------

    #[test]
    fn classes_resolve_by_id_or_fuzzy_name() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("subj_aaaa1111", "US Government"));
        d.subjects.push(subject("subj_bbbb2222", "AP Biology"));
        d.subjects.push(subject("subj_cccc3333", "Algebra II"));
        for (key, want) in [
            ("subj_aaaa1111", Some("subj_aaaa1111")),
            ("us government", Some("subj_aaaa1111")),
            ("government", Some("subj_aaaa1111")),
            ("Government class", Some("subj_aaaa1111")),
            ("bio", Some("subj_bbbb2222")),
            ("biology", Some("subj_bbbb2222")),
            ("algebra", Some("subj_cccc3333")),
            ("subj_bbbb", Some("subj_bbbb2222")),
            ("underwater basket weaving", None),
            ("", None),
        ] {
            assert_eq!(resolve_subject_loose(&d, key).as_deref(), want, "{key}");
        }
    }

    #[test]
    fn resources_resolve_by_id_tag_or_title_fragment() {
        let d = gov_data();
        let id = |key: &str, scope: Option<&str>| {
            resolve_resource(&d, scope, key).map(|(r, _)| r.id().to_string())
        };
        assert_eq!(id("d_review", None).unwrap(), "d_review");
        assert_eq!(
            id("[d_review · Government Exam Review Guide · part 1/1]", None).unwrap(),
            "d_review"
        );
        assert_eq!(id("“d_review”", None).unwrap(), "d_review");
        assert_eq!(id("D_REVIEW", None).unwrap(), "d_review");
        assert_eq!(id("review guide", None).unwrap(), "d_review");
        assert_eq!(
            id("government exam review guide", Some("gov")).unwrap(),
            "d_review"
        );
        assert_eq!(id("the cell structure notes", None).unwrap(), "d_cells");
        assert_eq!(id("loose", Some("gov")).unwrap(), "d_loose");
        let err = id("zebra handbook", Some("gov")).unwrap_err();
        assert!(
            err.contains("Available:") && err.contains("d_review"),
            "{err}"
        );
        assert!(id("", None).is_err());
        // File names count too.
        let mut d2 = gov_data();
        d2.documents[0].file_name = "unit4_review.pdf".into();
        assert_eq!(
            resolve_resource(&d2, None, "unit4_review.pdf")
                .unwrap()
                .0
                .id(),
            "d_review"
        );
    }

    #[test]
    fn a_tutor_prefers_its_own_class_when_titles_collide() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("a", "Alpha"));
        d.subjects.push(subject("b", "Beta"));
        d.documents.push(doc("da", Some("a"), "Notes", 100));
        d.documents.push(doc("db", Some("b"), "Notes", 900));
        assert_eq!(
            resolve_resource(&d, Some("a"), "notes").unwrap().0.id(),
            "da"
        );
        assert_eq!(
            resolve_resource(&d, Some("b"), "notes").unwrap().0.id(),
            "db"
        );
        // Newest wins with no scope, and the other is offered as an alternate.
        let (r, alts) = resolve_resource(&d, None, "notes").unwrap();
        assert_eq!(r.id(), "db");
        assert_eq!(alts.len(), 1);
    }

    // ---- tool outputs -----------------------------------------------------------------

    #[test]
    fn tool_descriptions_are_tiny_and_schemas_flat() {
        let defs = tool_definitions();
        let names: Vec<&str> = defs
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec![
                "search_resources",
                "read_resource",
                "list_resources",
                "create_flashcards",
                "create_quiz"
            ]
        );
        for t in &defs {
            let desc = t["function"]["description"].as_str().unwrap();
            assert!(desc.chars().count() <= 120, "{desc}");
            assert_eq!(t["function"]["parameters"]["type"], "object");
        }
    }

    #[test]
    fn search_tool_output_is_helpful_and_honest() {
        let d = gov_data();
        let o = search_outcome(&d, Some("gov"), "government exam topics", 5);
        assert!(o.ok);
        assert!(
            o.model
                .contains("[d_review · Government Exam Review Guide · part 1/1 · note]"),
            "{}",
            o.model
        );
        assert!(o.model.contains("read_resource"));
        // No materials.
        let e = search_outcome(&LearnerData::fresh("t"), None, "anything", 5);
        assert!(e.model.contains("No materials yet"));
        // Materials exist but nothing matches.
        let n = search_outcome(&d, Some("gov"), "zebra", 5);
        assert!(n.ok);
        assert!(
            n.model.contains("Nothing in Government matched"),
            "{}",
            n.model
        );
        assert!(n.model.contains("d_review"));
        // Unreadable files are mentioned, not silently skipped.
        let mut d2 = gov_data();
        d2.documents.push(Document {
            id: "d_scan".into(),
            subject_id: Some("gov".into()),
            title: "Scan".into(),
            kind: "upload".into(),
            source_kind: "upload".into(),
            file_name: "scan.pdf".into(),
            processing_status: "failed".into(),
            ..Default::default()
        });
        let n = search_outcome(&d2, Some("gov"), "zebra", 5);
        assert!(
            n.model.contains("no readable text") && n.model.contains("d_scan"),
            "{}",
            n.model
        );
        // An empty query lists what exists.
        let l = search_outcome(&d, Some("gov"), "  ", 5);
        assert!(l.model.contains("Files ("));
    }

    #[test]
    fn read_tool_serves_numbered_parts() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        let mut big = doc("big", Some("gov"), "Textbook", 100);
        big.content = long_text(120);
        let total = doc_parts(&big.content).len();
        assert!(total > 3);
        d.documents.push(big);
        let first = read_outcome(&d, Some("gov"), "big", None, "");
        assert!(first.ok);
        assert!(
            first.model.contains(&format!("Part 1 of {total}")),
            "{}",
            first.model
        );
        assert!(first.model.contains("read_resource id=big part=2"));
        let third = read_outcome(&d, Some("gov"), "textbook", Some(3), "");
        assert!(third.model.contains(&format!("Part 3 of {total}")));
        let last = read_outcome(&d, Some("gov"), "big", Some(total), "");
        assert!(last.model.contains("End of document"));
        let over = read_outcome(&d, Some("gov"), "big", Some(total + 1), "");
        assert!(!over.ok);
        assert!(over.model.contains(&format!("has {total} parts")));
        // Parts stay short enough for a small model.
        assert!(
            first.model.chars().count() < 4600,
            "{}",
            first.model.chars().count()
        );
        // A query finds the right place.
        d.documents[0]
            .content
            .push_str("\n\nThe zebra amendment protects striped animals.");
        let q = read_outcome(&d, Some("gov"), "big", None, "zebra amendment");
        assert!(
            q.model.contains("zebra amendment") && q.model.contains("Best matches"),
            "{}",
            q.model
        );
        // Missing resource.
        assert!(!read_outcome(&d, Some("gov"), "nope-nope", None, "").ok);
    }

    #[test]
    fn read_tool_is_honest_about_unreadable_files() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        let base = Document {
            id: "x".into(),
            subject_id: Some("gov".into()),
            title: "Syllabus scan".into(),
            kind: "upload".into(),
            source_kind: "upload".into(),
            file_name: "syllabus.pdf".into(),
            ..Default::default()
        };
        d.documents.push(Document {
            processing_status: "pending".into(),
            ..base.clone()
        });
        d.documents.push(Document {
            id: "y".into(),
            title: "Photo notes".into(),
            file_name: "photo.png".into(),
            processing_status: "failed".into(),
            processing_note: "Image stored; no OCR.".into(),
            ..base.clone()
        });
        d.documents.push(Document {
            id: "z".into(),
            title: "Reading link".into(),
            kind: "link".into(),
            source_kind: "link".into(),
            file_name: String::new(),
            url: Some("https://example.com/a".into()),
            processing_status: "ready".into(),
            ..base.clone()
        });
        let p = read_outcome(&d, None, "x", None, "");
        assert!(
            p.ok && p.model.contains("still being processed"),
            "{}",
            p.model
        );
        let f = read_outcome(&d, None, "y", None, "");
        assert!(
            f.model.contains("could not be read") && f.model.contains("no OCR"),
            "{}",
            f.model
        );
        let l = read_outcome(&d, None, "z", None, "");
        assert!(l.model.contains("cannot open links"), "{}", l.model);
    }

    #[test]
    fn read_tool_reads_decks_and_quizzes() {
        let mut d = gov_data();
        d.review_items.push(ReviewItem {
            id: "c1".into(),
            subject_id: "gov".into(),
            question: "Which case established judicial review?".into(),
            answer: "Marbury v. Madison".into(),
            due: "2000-01-01".into(),
            ..Default::default()
        });
        d.decks.push(FlashcardDeck {
            id: "deck1".into(),
            subject_id: "gov".into(),
            title: "Court cases".into(),
            card_ids: vec!["c1".into()],
            ..Default::default()
        });
        let o = read_outcome(&d, Some("gov"), "court cases", None, "");
        assert!(o.model.contains("deck, 1 cards, 1 due"), "{}", o.model);
        assert!(o.model.contains("A: Marbury v. Madison"));
    }

    #[test]
    fn list_tool_shows_ids_status_and_counts() {
        let mut d = gov_data();
        d.documents.push(Document {
            id: "d_scan".into(),
            subject_id: Some("gov".into()),
            title: "Scan".into(),
            kind: "upload".into(),
            source_kind: "upload".into(),
            file_name: "scan.pdf".into(),
            processing_status: "pending".into(),
            ..Default::default()
        });
        let o = list_outcome(&d, Some("gov"));
        assert!(
            o.model.contains(
                "- [d_review] Government Exam Review Guide · note · review guide · ready"
            ),
            "{}",
            o.model
        );
        assert!(o.model.contains("[d_scan] Scan · file · processing"));
        assert!(!o.model.contains("d_cells"));
        assert_eq!(o.summary, "3 files, 0 decks, 0 quizzes, 0 guides");
        assert!(
            list_outcome(&LearnerData::fresh("t"), None)
                .model
                .contains("No materials yet")
        );
    }

    // ---- create_flashcards / create_quiz ------------------------------------------------

    fn err_of(r: Result<ToolOutcome, String>) -> String {
        match r {
            Err(e) => e,
            Ok(o) => panic!("expected an error, got ok: {}", o.model),
        }
    }

    fn card_args(cards: Value) -> Value {
        json!({ "title": "Unit 4 flashcards", "cards": cards })
    }

    fn good_cards() -> Value {
        json!([
            { "front": "What did Federalist 51 argue?", "back": "Separation of powers and checks and balances protect liberty", "source_id": "d_review" },
            { "front": "Which case established judicial review?", "back": "Marbury v. Madison", "source_id": "d_review" },
            { "front": "What did Brutus 1 warn about?", "back": "A large republic threatens state power", "source_id": "d_review" }
        ])
    }

    #[test]
    fn flashcards_are_validated_grounded_and_persisted_like_materials() {
        let mut d = gov_data();
        let out = create_flashcards_in(&mut d, Some("gov"), &card_args(good_cards())).unwrap();
        assert!(out.ok);
        assert_eq!(d.decks.len(), 1);
        let deck = &d.decks[0];
        assert_eq!(deck.subject_id, "gov");
        assert_eq!(deck.title, "Unit 4 flashcards");
        assert_eq!(deck.card_ids.len(), 3);
        assert_eq!(deck.source_document_ids, vec!["d_review".to_string()]);
        assert_eq!(deck.generation_key, "gov:none:unit");
        assert_eq!(d.review_items.len(), 3);
        let r = &d.review_items[0];
        assert_eq!(r.deck_id.as_deref(), Some(deck.id.as_str()));
        assert_eq!(r.subject_id, "gov");
        assert_eq!(r.source_document_id.as_deref(), Some("d_review"));
        assert_eq!(r.source_title, "Government Exam Review Guide");
        assert!(
            r.source_excerpt.contains("Federalist 51"),
            "{}",
            r.source_excerpt
        );
        assert_eq!(r.topic, "UNIT 4 REVIEW");
        assert_eq!(r.due, today_local());
        // UI wiring: an artifact card and a library refresh.
        assert!(out.ui.iter().any(|u| u["type"] == "artifact"
            && u["kind"] == "deck"
            && u["subtitle"] == "3 cards · 3 due"
            && u["subjectId"] == "gov"));
        assert!(
            out.ui
                .iter()
                .any(|u| u["type"] == "refresh" && u["target"] == "library")
        );
        assert!(out.model.contains("Saved 3 new cards"));
        // The library payload sees it immediately.
        let lib = library_json(&d, Some("gov"));
        assert_eq!(lib["decks"][0]["cards"], 3);
        assert_eq!(lib["subjects"][1]["counts"]["decks"], 1);
    }

    #[test]
    fn ungrounded_cards_are_rejected_with_reasons_and_the_rest_saved() {
        let mut d = gov_data();
        let mut cards = good_cards().as_array().unwrap().clone();
        cards.push(json!({ "front": "Who signed the Declaration first?", "back": "John Hancock in 1776", "source_id": "d_review" }));
        cards.push(json!({ "front": "What is the powerhouse of the cell?", "back": "The mitochondria", "source_id": "d_review" }));
        cards.push(json!({ "front": "What did Citizens United decide?", "back": "Independent political spending is protected speech", "source_id": "ghost_doc" }));
        let out =
            create_flashcards_in(&mut d, Some("gov"), &card_args(Value::Array(cards))).unwrap();
        assert_eq!(d.review_items.len(), 3);
        assert!(out.model.contains("Not saved (3)"), "{}", out.model);
        assert!(out.model.contains("call create_flashcards again"));
    }

    #[test]
    fn flashcard_rejection_messages_name_the_card_and_the_reason() {
        let mut d = gov_data();
        let cards = json!([
            { "front": "Who signed the Declaration first?", "back": "John Hancock in 1776", "source_id": "d_review" },
            { "front": "What is the powerhouse of the cell?", "back": "The mitochondria", "source_id": "d_review" },
            { "front": "What did Citizens United decide?", "back": "Independent political spending is protected speech", "source_id": "ghost_doc" },
            { "front": "What did Citizens United decide?", "back": "Independent political spending is protected speech" }
        ]);
        let err = err_of(create_flashcards_in(&mut d, Some("gov"), &card_args(cards)));
        assert!(err.contains("Nothing saved"), "{err}");
        assert!(err.contains("card 1") && err.contains("1776"), "{err}");
        assert!(
            err.contains("card 2") && err.contains("not supported"),
            "{err}"
        );
        assert!(
            err.contains("card 3") && err.contains("does not exist") && err.contains("d_review"),
            "{err}"
        );
        assert!(
            err.contains("card 4") && err.contains("no source_id"),
            "{err}"
        );
        assert!(
            d.decks.is_empty() && d.review_items.is_empty(),
            "nothing persisted on failure"
        );
    }

    #[test]
    fn flashcards_need_three_good_cards_unless_extending() {
        let mut d = gov_data();
        let two = Value::Array(good_cards().as_array().unwrap()[..2].to_vec());
        let err = err_of(create_flashcards_in(&mut d, Some("gov"), &card_args(two)));
        assert!(err.contains("at least 3"), "{err}");
        assert!(d.decks.is_empty());
        // Once a same-titled deck exists, a single fixed card is enough and extends it.
        create_flashcards_in(&mut d, Some("gov"), &card_args(good_cards())).unwrap();
        let one = json!([{ "front": "What did Gideon v. Wainwright guarantee?", "back": "Counsel for poor defendants", "source_id": "d_review" }]);
        let out = create_flashcards_in(
            &mut d,
            Some("gov"),
            &json!({ "title": "unit 4 FLASHCARDS", "cards": one }),
        )
        .unwrap();
        assert_eq!(d.decks.len(), 1);
        assert_eq!(d.decks[0].card_ids.len(), 4);
        assert!(out.model.contains("existing deck"));
        // Title variants ("Unit 4" without "flashcards") extend the same deck.
        let two_more = json!([{ "front": "What does Citizens United protect?", "back": "Independent political spending", "source_id": "d_review" }]);
        create_flashcards_in(
            &mut d,
            Some("gov"),
            &json!({ "title": "Unit 4", "cards": two_more }),
        )
        .unwrap();
        assert_eq!(d.decks.len(), 1);
        assert_eq!(d.decks[0].card_ids.len(), 5);
    }

    #[test]
    fn flashcards_dedupe_against_existing_and_within_the_batch() {
        let mut d = gov_data();
        create_flashcards_in(&mut d, Some("gov"), &card_args(good_cards())).unwrap();
        // Same questions again (different casing/punctuation) → nothing new, no error.
        let again = json!([
            { "front": "what did federalist 51 argue", "back": "Separation of powers protects liberty", "source_id": "d_review" },
            { "front": "Which case established judicial review", "back": "Marbury v. Madison", "source_id": "d_review" }
        ]);
        let out = create_flashcards_in(&mut d, Some("gov"), &card_args(again)).unwrap();
        assert!(
            out.ok && out.model.contains("already exist"),
            "{}",
            out.model
        );
        assert_eq!(d.review_items.len(), 3);
        // A batch that repeats itself counts the repeat once.
        let mut d2 = gov_data();
        let mut cards = good_cards().as_array().unwrap().clone();
        cards.push(cards[0].clone());
        let out =
            create_flashcards_in(&mut d2, Some("gov"), &card_args(Value::Array(cards))).unwrap();
        assert_eq!(d2.review_items.len(), 3);
        assert!(out.model.contains("Skipped 1 duplicate"));
    }

    #[test]
    fn flashcards_refuse_when_the_class_has_no_material() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        let err = err_of(create_flashcards_in(
            &mut d,
            Some("gov"),
            &card_args(good_cards()),
        ));
        assert!(
            err.contains("no readable course material") && err.contains("Government"),
            "{err}"
        );
        assert!(err.contains("Do not make them from general knowledge"));
        // A file that is still processing does not count.
        d.documents.push(Document {
            id: "d_review".into(),
            subject_id: Some("gov".into()),
            title: "Pending".into(),
            processing_status: "pending".into(),
            ..Default::default()
        });
        assert!(create_flashcards_in(&mut d, Some("gov"), &card_args(good_cards())).is_err());
        // Another class's files do not count either.
        let mut d2 = gov_data();
        d2.subjects.push(subject("art", "Art"));
        d2.documents.retain(|d| d.id != "d_loose"); // tutors also see unassigned notes
        let err = err_of(create_flashcards_in(
            &mut d2,
            Some("art"),
            &card_args(good_cards()),
        ));
        assert!(err.contains("Art"), "{err}");
    }

    #[test]
    fn flashcards_can_infer_the_class_and_fix_a_wrong_citation() {
        let mut d = gov_data();
        // General agent: no ctx subject, no subject arg → inferred from the cited source.
        let out = create_flashcards_in(&mut d, None, &card_args(good_cards())).unwrap();
        assert!(out.ok);
        assert_eq!(d.decks[0].subject_id, "gov");
        // Fuzzy class name.
        let mut d2 = gov_data();
        let mut args = card_args(good_cards());
        args["subject_id"] = json!("government");
        assert!(create_flashcards_in(&mut d2, None, &args).is_ok());
        // Ambiguous with nothing to go on → asks which class.
        let mut d3 = gov_data();
        let no_src = json!([{ "front": "What did Federalist 51 argue?", "back": "Separation of powers", "source_id": "" }]);
        let err = err_of(create_flashcards_in(&mut d3, None, &card_args(no_src)));
        assert!(err.contains("Which class"), "{err}");
        // Wrong citation between two files of the class is corrected.
        let mut d4 = gov_data();
        let mut other = doc("d_other", Some("gov"), "Chapter notes", 300);
        other.content =
            "Gideon v. Wainwright guaranteed counsel for poor defendants in felony cases.".into();
        d4.documents.push(other);
        let cards = json!([
            { "front": "What did Gideon v. Wainwright guarantee?", "back": "Counsel for poor defendants", "source_id": "d_other" },
            { "front": "What did Marbury v. Madison establish?", "back": "Judicial review", "source_id": "d_other" },
            { "front": "What did Brutus 1 warn about?", "back": "A large republic threatens state power", "source_id": "d_other" }
        ]);
        let out = create_flashcards_in(&mut d4, Some("gov"), &card_args(cards)).unwrap();
        assert_eq!(d4.review_items.len(), 3);
        assert!(
            out.model.contains("source corrected to [d_review]"),
            "{}",
            out.model
        );
        assert_eq!(
            d4.review_items
                .iter()
                .filter(|r| r.source_document_id.as_deref() == Some("d_review"))
                .count(),
            2
        );
    }

    #[test]
    fn flashcards_accept_sloppy_argument_shapes() {
        let mut d = gov_data();
        // cards sent as a JSON string, with q/a aliases and Q:/A: prefixes.
        let s = serde_json::to_string(&json!([
            { "question": "Q: What did Federalist 51 argue?", "answer": "A: Separation of powers protects liberty", "source": "Government Exam Review Guide" },
            { "q": "Which case established judicial review?", "a": "**Marbury v. Madison**", "source": "d_review" },
            { "front": "What did Brutus 1 warn about?", "back": "A large republic threatens state power", "source_id": "[d_review · Government Exam Review Guide · part 1/1]" }
        ])).unwrap();
        let out = create_flashcards_in(
            &mut d,
            Some("gov"),
            &json!({ "title": "Unit 4", "cards": s }),
        )
        .unwrap();
        assert!(out.ok, "{}", out.model);
        assert_eq!(d.review_items.len(), 3);
        assert_eq!(d.review_items[0].question, "What did Federalist 51 argue?");
        assert_eq!(d.review_items[1].answer, "Marbury v. Madison");
        // No cards at all.
        assert!(create_flashcards_in(&mut d, Some("gov"), &json!({ "title": "x" })).is_err());
    }

    #[test]
    fn flashcards_cap_at_forty_and_reject_junk() {
        let mut d = gov_data();
        let cards: Vec<Value> = (0..50)
            .map(|i| json!({ "front": format!("What did Federalist 51 argue, variant number {i}?"), "back": "Separation of powers protects liberty", "source_id": "d_review" }))
            .collect();
        let out =
            create_flashcards_in(&mut d, Some("gov"), &card_args(Value::Array(cards))).unwrap();
        assert!(d.review_items.len() <= 40);
        assert!(out.model.contains("Ignored 10"), "{}", out.model);
        let junk = json!([
            { "front": "x", "back": "y", "source_id": "d_review" },
            { "front": "What is this question about exactly?", "back": "What is this question about exactly?", "source_id": "d_review" },
            { "front": "What did Federalist 51 argue?", "back": "It", "source_id": "d_review" }
        ]);
        let err = err_of(create_flashcards_in(
            &mut gov_data(),
            Some("gov"),
            &card_args(junk),
        ));
        assert!(
            err.contains("both a question")
                && err.contains("the same")
                && err.contains("nothing checkable"),
            "{err}"
        );
    }

    #[test]
    fn generation_and_tool_authored_decks_share_keys_and_never_duplicate() {
        let mut d = gov_data();
        // Deterministic extraction first.
        let generated = crate::materials::generate_for(&mut d, "gov", None, "Government exam", &[]);
        assert!(!generated.needs_input, "{}", generated.note);
        let decks_before = d.decks.len();
        let cards_before = d.review_items.len();
        // The model authors a card the generator already made: skipped as a duplicate.
        let q = d.review_items[0].question.clone();
        let a = d.review_items[0].answer.clone();
        let dup = json!([{ "front": q, "back": a, "source_id": "d_review" }]);
        let out = create_flashcards_in(
            &mut d,
            Some("gov"),
            &json!({ "title": "Government exam flashcards", "cards": dup }),
        )
        .unwrap();
        assert!(out.model.contains("already exist"), "{}", out.model);
        // Same title as the generated deck → it is extended, not duplicated.
        let new = json!([
            { "front": "Which case established judicial review in the Court?", "back": "Marbury v. Madison", "source_id": "d_review" },
            { "front": "What did Gideon v. Wainwright guarantee?", "back": "Counsel for poor defendants", "source_id": "d_review" },
            { "front": "What did Citizens United decide about spending?", "back": "Independent political spending is protected speech", "source_id": "d_review" }
        ]);
        create_flashcards_in(
            &mut d,
            Some("gov"),
            &json!({ "title": "Government exam flashcards", "cards": new }),
        )
        .unwrap();
        assert_eq!(d.decks.len(), decks_before);
        assert!(d.review_items.len() > cards_before);
        // Running the generator again does not duplicate what the tool added.
        let cards_now = d.review_items.len();
        let again = crate::materials::generate_for(&mut d, "gov", None, "Government exam", &[]);
        assert_eq!(again.new_cards, 0);
        assert_eq!(d.review_items.len(), cards_now);
        assert_eq!(d.decks.len(), decks_before);
        // A fresh tool deck has the generator's key shape, so a later generate_for extends it.
        let mut d2 = gov_data();
        create_flashcards_in(
            &mut d2,
            Some("gov"),
            &json!({ "title": "Government exam flashcards", "cards": new }),
        )
        .unwrap();
        crate::materials::generate_for(&mut d2, "gov", None, "Government exam", &[]);
        assert_eq!(
            d2.decks.len(),
            1,
            "generate_for extended the tool-authored deck"
        );
    }

    fn quiz_args(qs: Value) -> Value {
        json!({ "title": "Unit 4 quiz", "questions": qs })
    }

    #[test]
    fn quizzes_are_validated_grounded_and_persisted() {
        let mut d = gov_data();
        let qs = json!([
            { "type": "mcq", "question": "Which case established judicial review?", "choices": ["Marbury v. Madison", "Gideon v. Wainwright", "Citizens United"], "answer": "Marbury v. Madison", "explanation": "Marbury established it.", "source_id": "d_review" },
            { "type": "mcq", "question": "What did Gideon v. Wainwright guarantee?", "choices": ["A) Free speech", "B) Counsel for poor defendants", "C) School prayer"], "answer": "B", "source_id": "d_review" },
            { "type": "short", "question": "What did Brutus 1 warn about?", "answer": "A large republic threatens state power", "source_id": "d_review" },
            { "type": "short", "question": "Who painted the Mona Lisa?", "answer": "Leonardo da Vinci", "source_id": "d_review" }
        ]);
        let out = create_quiz_in(&mut d, Some("gov"), &quiz_args(qs)).unwrap();
        assert!(out.ok);
        assert_eq!(d.quizzes.len(), 1);
        let q = &d.quizzes[0];
        assert_eq!(q.questions.len(), 3, "the Mona Lisa question is ungrounded");
        assert_eq!(q.subject_id, "gov");
        assert_eq!(q.source_document_ids, vec!["d_review".to_string()]);
        assert_eq!(q.generation_key, "gov:none:unit");
        let mc = &q.questions[1];
        assert_eq!(mc.kind, "multiple_choice");
        assert_eq!(
            mc.answer, "Counsel for poor defendants",
            "letter answers map to the choice text"
        );
        assert!(
            mc.options
                .contains(&"Counsel for poor defendants".to_string())
        );
        assert!(
            mc.options.iter().all(|o| !o.starts_with("A)")),
            "choice prefixes stripped: {:?}",
            mc.options
        );
        assert_eq!(q.questions[2].kind, "short_answer");
        assert!(q.questions[2].options.is_empty());
        assert!(q.questions[0].explanation.contains("Marbury"));
        assert!(q.questions[2].explanation.starts_with("From “"));
        assert!(q.questions[2].source_excerpt.contains("Brutus 1"));
        assert!(
            out.model.contains("Not saved (1)") && out.model.contains("Mona Lisa"),
            "{}",
            out.model
        );
        assert!(
            out.ui
                .iter()
                .any(|u| u["kind"] == "quiz" && u["subtitle"] == "3 questions")
        );
        // It is gradable by the existing grader.
        assert!(crate::materials::grade_answer(
            &q.questions[2],
            "a large republic threatens state power"
        ));
        let lib = library_json(&d, None);
        assert_eq!(lib["quizzes"][0]["questions"], 3);
    }

    #[test]
    fn quiz_choice_handling_is_forgiving_but_safe() {
        let mut d = gov_data();
        // The model forgot to list the answer among the choices: it is added.
        let qs = json!([
            { "type": "mcq", "question": "Which case established judicial review?", "choices": ["Gideon v. Wainwright", "Citizens United"], "answer": "Marbury v. Madison", "source_id": "d_review" },
            { "question": "What did Gideon v. Wainwright guarantee?", "choices": ["Counsel for poor defendants", "A", "B", "Free speech"], "answer": "Counsel for poor defendants", "source_id": "d_review" },
            { "question": "What did Brutus 1 warn about?", "answer": "A large republic threatens state power", "source_id": "d_review" }
        ]);
        create_quiz_in(&mut d, Some("gov"), &quiz_args(qs)).unwrap();
        let q = &d.quizzes[0];
        assert_eq!(q.questions[0].options.len(), 3);
        assert!(
            q.questions[0]
                .options
                .contains(&"Marbury v. Madison".to_string())
        );
        assert_eq!(
            q.questions[1].kind, "multiple_choice",
            "choices imply mcq even without a type"
        );
        // Too many choices without the answer → rejected, not guessed.
        let mut d2 = gov_data();
        let bad = json!([{ "type": "mcq", "question": "Which case established judicial review?", "choices": ["a1", "b1", "c1", "d1", "e1"], "answer": "Marbury v. Madison", "source_id": "d_review" }]);
        let err = err_of(create_quiz_in(&mut d2, Some("gov"), &quiz_args(bad)));
        assert!(err.contains("must be one of the choices"), "{err}");
    }

    #[test]
    fn quizzes_extend_same_titled_quiz_and_refuse_without_sources() {
        let mut d = gov_data();
        let first = json!([
            { "type": "short", "question": "What did Brutus 1 warn about?", "answer": "A large republic threatens state power", "source_id": "d_review" },
            { "type": "short", "question": "Which case established judicial review?", "answer": "Marbury v. Madison", "source_id": "d_review" },
            { "type": "short", "question": "What did Gideon v. Wainwright guarantee?", "answer": "Counsel for poor defendants", "source_id": "d_review" }
        ]);
        create_quiz_in(&mut d, Some("gov"), &quiz_args(first.clone())).unwrap();
        // Same questions again: no duplicates, no error.
        let out = create_quiz_in(&mut d, Some("gov"), &quiz_args(first)).unwrap();
        assert!(out.model.contains("already exist"), "{}", out.model);
        assert_eq!(d.quizzes[0].questions.len(), 3);
        // One more question extends the existing quiz.
        let one = json!([{ "type": "short", "question": "What did Citizens United protect?", "answer": "Independent political spending", "source_id": "d_review" }]);
        create_quiz_in(
            &mut d,
            Some("gov"),
            &json!({ "title": "Unit 4", "questions": one }),
        )
        .unwrap();
        assert_eq!(d.quizzes.len(), 1);
        assert_eq!(d.quizzes[0].questions.len(), 4);
        // No sources → refuse.
        let mut empty = LearnerData::fresh("t");
        empty.subjects.push(subject("gov", "Government"));
        let err = err_of(create_quiz_in(
            &mut empty,
            Some("gov"),
            &quiz_args(
                json!([{ "question": "Anything at all here?", "answer": "x", "source_id": "d" }]),
            ),
        ));
        assert!(err.contains("no readable course material"), "{err}");
    }

    #[test]
    fn grounding_threshold_is_strict_on_numbers_and_lenient_on_wording() {
        let src: HashSet<String> = tokenize(
            "The Constitution was ratified in 1788 after the Federalist Papers argued for a strong national government.",
        )
        .into_iter()
        .collect();
        assert!(check_grounded(&src, "ratified in 1788").is_ok());
        let e = check_grounded(&src, "ratified in 1789").unwrap_err();
        assert!(e.contains("1789"), "{e}");
        assert!(
            check_grounded(&src, "The Federalist Papers argued for national government").is_ok()
        );
        assert!(check_grounded(&src, "Hamilton wrote forty essays about monarchy").is_err());
        assert!(check_grounded(&src, "the of and").is_err());
        // Plural/tense variants still match.
        assert!(check_grounded(&src, "arguing for strong governments").is_ok());
    }

    #[test]
    fn deck_text_and_part_numbers_agree_between_search_and_read() {
        let mut d = gov_data();
        create_flashcards_in(&mut d, Some("gov"), &card_args(good_cards())).unwrap();
        let hits = retrieve_passages(&d, Some("gov"), "judicial review marbury", 5);
        let deck_hit = hits.iter().find(|h| h.kind == "deck").unwrap();
        let o = read_outcome(&d, Some("gov"), &deck_hit.doc_id, Some(deck_hit.part), "");
        assert!(o.ok && o.model.contains("Marbury v. Madison"));
    }
}
