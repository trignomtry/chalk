//! Long-term memory, stored as a plain Markdown file per person.
//!
//! `data/learners/memory/<username>.md` is the single source of truth the model sees in
//! every new context window. It is deliberately human-readable and editable: the person
//! can open it in the app, and the model can update it through tools. It survives context
//! resets, model swaps and restarts.
//!
//! Memory is for durable facts, not the calendar. Scheduled items are rejected on write and
//! scrubbed from old files on load, so deleting or moving a calendar event never leaves a
//! stale copy behind.

use chrono::Local;

use crate::learner::{LearnerData, LearnerStore, today_local};

const ABOUT: &str = "## About";
const PREFERENCES: &str = "## Preferences";
const PEOPLE: &str = "## People";
const GOALS: &str = "## Goals & projects";
const DATES: &str = "## Important dates";
const NOTES: &str = "## Notes";
const RECENT: &str = "## Recent context";

const ALL_SECTIONS: [&str; 7] = [ABOUT, PREFERENCES, PEOPLE, GOALS, DATES, NOTES, RECENT];

const MAX_CHARS: usize = 24_000;

/// Read memory.md, seeding it from the existing profile the first time. The returned text is
/// what the system prompt receives; a storage problem never blocks a conversation.
#[cfg(test)]
pub fn ensure(store: &LearnerStore, username: &str, data: &LearnerData) -> String {
    ensure_scoped(store, username, data, "")
}

/// Read a thread's memory file, seeding it on first use. An empty scope is the main
/// `memory.md`; a sub-thread scope gets its own small file and never touches the main one.
fn legacy_ensure_scoped(
    store: &LearnerStore,
    username: &str,
    data: &LearnerData,
    scope: &str,
) -> String {
    let scope = if scope.trim() == crate::learner::GENERAL_THREAD {
        ""
    } else {
        scope.trim()
    };
    if scope.is_empty() {
        let existing = store.read_memory(username).unwrap_or_default();
        if !existing.trim().is_empty() {
            let cleaned = scrub_calendar_lines(&existing);
            if cleaned != existing {
                let _ = store.write_memory(username, &clamp(cleaned.clone()));
            }
            return clamp(cleaned);
        }
        let seeded = bootstrap(data);
        let _ = store.write_memory(username, &seeded);
        return seeded;
    }
    let existing = store
        .read_scoped_memory(username, scope)
        .unwrap_or_default();
    if !existing.trim().is_empty() {
        let cleaned = scrub_calendar_lines(&existing);
        if cleaned != existing {
            let _ = store.write_scoped_memory(username, scope, &clamp(cleaned.clone()));
        }
        return clamp(cleaned);
    }
    let thread = data.chat_thread(scope);
    let seeded = bootstrap_thread(data, thread);
    let _ = store.write_scoped_memory(username, scope, &seeded);
    seeded
}

fn bootstrap_thread(data: &LearnerData, thread: Option<&crate::learner::ChatThread>) -> String {
    let name = if data.profile.preferred_name.trim().is_empty() {
        data.username.clone()
    } else {
        data.profile.preferred_name.trim().to_string()
    };
    let title = thread
        .map(|t| t.title.trim())
        .filter(|t| !t.is_empty())
        .unwrap_or("Focused thread");
    let purpose = thread.map(|t| t.purpose.trim()).unwrap_or("");
    let mut s = String::new();
    s.push_str(&format!("# {title} — memory\n\n"));
    s.push_str(&format!(
        "> What Chalk remembers in this thread with {name}. Kept separate from the main memory so focused work stays focused.\n\n"
    ));
    if !purpose.is_empty() {
        s.push_str("## Purpose\n");
        s.push_str(&format!("- {purpose}\n\n"));
    }
    s.push_str(ABOUT);
    s.push('\n');
    if !name.is_empty() {
        s.push_str(&format!("- Preferred name: {name}\n"));
    }
    s.push('\n');
    s.push_str(PREFERENCES);
    s.push('\n');
    s.push('\n');
    s.push_str(PEOPLE);
    s.push('\n');
    s.push('\n');
    s.push_str(GOALS);
    s.push('\n');
    s.push('\n');
    s.push_str(DATES);
    s.push('\n');
    s.push('\n');
    s.push_str(NOTES);
    s.push('\n');
    s.push('\n');
    s.push_str(RECENT);
    s.push('\n');
    s.push('\n');
    clamp(s)
}

pub fn bootstrap(data: &LearnerData) -> String {
    let name = if data.profile.preferred_name.trim().is_empty() {
        data.username.clone()
    } else {
        data.profile.preferred_name.trim().to_string()
    };
    let mut s = String::new();
    s.push_str("# Memory\n\n");
    s.push_str(&format!(
        "> What Chalk remembers about {name}. This file is read at the start of every new context window and can be edited by hand.\n\n"
    ));
    s.push_str(ABOUT);
    s.push('\n');
    if !name.is_empty() {
        s.push_str(&format!("- Preferred name: {name}\n"));
    }
    if !data.profile.grade_level.trim().is_empty() {
        s.push_str(&format!("- {}\n", data.profile.grade_level.trim()));
    }
    if !data.profile.motivation.trim().is_empty() {
        s.push_str(&format!(
            "- Motivated by: {}\n",
            data.profile.motivation.trim()
        ));
    }
    if !data.profile.biggest_challenge.trim().is_empty() {
        s.push_str(&format!(
            "- Current challenge: {}\n",
            data.profile.biggest_challenge.trim()
        ));
    }
    if !data.profile.study_habits.trim().is_empty() {
        s.push_str(&format!("- Habits: {}\n", data.profile.study_habits.trim()));
    }
    if !data.profile.organization.trim().is_empty() {
        s.push_str(&format!(
            "- Organization: {}\n",
            data.profile.organization.trim()
        ));
    }
    s.push('\n');

    s.push_str(PREFERENCES);
    s.push('\n');
    if !data.profile.explanation_style.trim().is_empty() {
        s.push_str(&format!(
            "- Prefers explanations that are {}.\n",
            data.profile.explanation_style.trim()
        ));
    }
    s.push_str(&format!(
        "- Reply style: {}\n",
        match data.settings.tutor_style.as_str() {
            "detailed" => "fuller answers when the topic deserves it",
            "balanced" => "a few sentences, with detail when it helps",
            _ => "short and conversational",
        }
    ));
    for memory in data
        .memories
        .core
        .iter()
        .filter(|m| m.category == "preference" && !is_calendar_like(&m.text))
    {
        s.push_str(&format!("- {}\n", memory.text.trim()));
    }
    s.push('\n');

    s.push_str(PEOPLE);
    s.push('\n');
    s.push('\n');

    s.push_str(GOALS);
    s.push('\n');
    for goal in data
        .profile
        .goals
        .iter()
        .filter(|g| g.status == "active" && !is_calendar_like(&g.text))
    {
        s.push_str(&format!("- {}\n", goal.text.trim()));
    }
    for memory in data
        .memories
        .core
        .iter()
        .filter(|m| matches!(m.category.as_str(), "goal" | "commitment"))
        .filter(|m| !is_calendar_like(&m.text))
    {
        let line = format!("- {}", memory.text.trim());
        if !s.to_lowercase().contains(&memory.text.to_lowercase()) {
            s.push_str(&line);
            s.push('\n');
        }
    }
    s.push('\n');

    s.push_str(DATES);
    s.push('\n');
    s.push('\n');

    s.push_str(NOTES);
    s.push('\n');
    for memory in data
        .memories
        .core
        .iter()
        .chain(data.memories.episodic.iter())
        .filter(|m| !matches!(m.category.as_str(), "goal" | "commitment" | "preference"))
        .filter(|m| !is_calendar_like(&m.text))
        .take(12)
    {
        s.push_str(&format!("- {}\n", memory.text.trim()));
    }
    s.push('\n');

    s.push_str(RECENT);
    s.push('\n');
    s.push('\n');
    clamp(s)
}

fn clamp(text: String) -> String {
    if text.chars().count() <= MAX_CHARS {
        text
    } else {
        let mut s: String = text.chars().take(MAX_CHARS).collect();
        s.push_str("\n\n_(memory trimmed to the most recent entries)_\n");
        s
    }
}

fn ensure_section(text: &str, header: &str) -> String {
    if text.contains(header) {
        return text.to_string();
    }
    let mut s = text.trim_end().to_string();
    s.push_str("\n\n");
    s.push_str(header);
    s.push('\n');
    s
}

/// Insert a bullet under a known section, keeping the file tidy and deduplicated.
#[cfg(test)]
pub fn append(
    store: &LearnerStore,
    username: &str,
    section: &str,
    fact: &str,
) -> std::io::Result<()> {
    append_scoped(store, username, "", section, fact)
}

fn legacy_append_scoped(
    store: &LearnerStore,
    username: &str,
    scope: &str,
    section: &str,
    fact: &str,
) -> std::io::Result<()> {
    let fact = fact.trim().trim_start_matches(['-', '*', '•']).trim();
    let fact = drop_calendar_sentences(fact);
    let fact = fact.trim();
    if fact.is_empty() {
        return Ok(());
    }
    let header = section_header(section);
    let mut text = store.read_scoped_memory(username, scope)?;
    if text.trim().is_empty() {
        text = format!("# Memory\n\n{header}\n\n");
    }
    let normalized_fact = normalize(strip_date_prefix(fact));
    let duplicate = text.lines().any(|line| {
        let raw = line.trim_start();
        if !raw.starts_with('-') {
            return false;
        }
        let existing = normalize(strip_date_prefix(
            raw.trim_start_matches(['-', '*', '•', ' ']),
        ));
        if existing.is_empty() {
            return false;
        }
        existing == normalized_fact
            || (existing.chars().count() > 12
                && normalized_fact.chars().count() > 12
                && (existing.contains(&normalized_fact) || normalized_fact.contains(&existing)))
    });
    if duplicate {
        return Ok(());
    }
    text = ensure_section(&text, header);
    let line = format!("- {fact}\n");
    let mut out = String::new();
    let mut inserted = false;
    let mut in_section = false;
    for raw in text.lines() {
        let is_header = ALL_SECTIONS.iter().any(|h| raw.trim() == *h);
        if is_header {
            if in_section && !inserted {
                out.push_str(&line);
                inserted = true;
            }
            in_section = raw.trim() == header;
            out.push_str(raw);
            out.push('\n');
            continue;
        }
        if in_section && !inserted && raw.trim_start().starts_with('#') && raw.trim() != header {
            out.push_str(&line);
            inserted = true;
        }
        out.push_str(raw);
        out.push('\n');
    }
    if !inserted {
        if !in_section {
            out.push('\n');
            out.push_str(header);
            out.push('\n');
        }
        out.push_str(&line);
    }
    store.write_scoped_memory(username, scope, &clamp(out))
}

fn section_header(section: &str) -> &'static str {
    match section.trim().to_lowercase().as_str() {
        "about" | "profile" | "identity" | "person" => ABOUT,
        "preference" | "preferences" | "style" => PREFERENCES,
        "people" | "relationships" | "family" | "friends" => PEOPLE,
        "goal" | "goals" | "projects" | "project" | "work" => GOALS,
        "date" | "dates" | "calendar" | "birthday" => DATES,
        "recent" | "context" | "summary" => RECENT,
        _ => NOTES,
    }
}

fn normalize(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Memory bullets may start with a capture date, e.g. `(2026-12-05) ...`. Ignore it when
/// checking for duplicates, otherwise the same fact reappears every day it is reviewed.
fn strip_date_prefix(s: &str) -> &str {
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

fn has_clock_time(raw: &str) -> bool {
    if raw.contains("noon") || raw.contains("midnight") {
        return true;
    }
    let tokens: Vec<&str> = raw
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    ',' | ';' | '(' | ')' | '[' | ']' | '“' | '”' | '‘' | '’' | '—' | '–' | '-'
                )
        })
        .filter(|t| !t.is_empty())
        .collect();
    for (i, token) in tokens.iter().enumerate() {
        let token = token.trim_matches(|c: char| !c.is_alphanumeric() && c != ':');
        if token.is_empty() {
            continue;
        }
        if let Some((hour, minute)) = token.split_once(':') {
            let minute_head: String = minute.chars().take(2).collect();
            if !hour.is_empty()
                && hour.chars().all(|c| c.is_ascii_digit())
                && minute_head.chars().count() == 2
                && minute_head.chars().all(|c| c.is_ascii_digit())
            {
                return true;
            }
        }
        let lower = token.to_ascii_lowercase();
        if let Some(num) = lower
            .strip_suffix("am")
            .or_else(|| lower.strip_suffix("pm"))
        {
            if num.chars().any(|c| c.is_ascii_digit()) {
                return true;
            }
        }
        if matches!(lower.as_str(), "am" | "pm")
            && i > 0
            && tokens[i - 1].chars().any(|c| c.is_ascii_digit())
        {
            return true;
        }
        if lower == "at"
            && let Some(next) = tokens.get(i + 1)
        {
            let digits: String = next.chars().filter(char::is_ascii_digit).collect();
            if !digits.is_empty() && digits.chars().count() <= 2 {
                return true;
            }
        }
    }
    false
}

fn has_date_reference(raw: &str) -> bool {
    const WORDS: &[&str] = &[
        "today",
        "tomorrow",
        "tonight",
        "tmrw",
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
        "mon",
        "tue",
        "tues",
        "wed",
        "thu",
        "thur",
        "thurs",
        "fri",
        "sat",
        "sun",
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
        "jan",
        "feb",
        "mar",
        "apr",
        "jun",
        "jul",
        "aug",
        "sep",
        "sept",
        "oct",
        "nov",
        "dec",
    ];
    let low = normalize(raw);
    if low.split_whitespace().any(|w| WORDS.contains(&w)) {
        return true;
    }
    for phrase in [
        "this morning",
        "this afternoon",
        "this evening",
        "next week",
        "next month",
        "day after tomorrow",
    ] {
        if low.contains(phrase) {
            return true;
        }
    }
    // A numeric date such as 2026-12-05 or 12/5. A bare year (a 2023 car) is not a date.
    raw.split_whitespace().any(|token| {
        let token = token.trim_matches(|c: char| !c.is_ascii_digit() && c != '-' && c != '/');
        if !(token.contains('-') || token.contains('/')) {
            return false;
        }
        let groups: Vec<&str> = token
            .split(['-', '/'])
            .filter(|group| !group.is_empty())
            .collect();
        groups.len() >= 2
            && groups
                .iter()
                .all(|group| group.chars().all(|c| c.is_ascii_digit()))
    })
}

/// True when text looks like a calendar item rather than a durable fact. Memory must not
/// duplicate the calendar: scheduled things move, get completed, or disappear, while memory.md
/// persists. Birthdays and anniversaries are the exception (unless they carry a clock time).
pub fn is_calendar_like(text: &str) -> bool {
    let raw = text.to_lowercase();
    let low = normalize(text);
    if low.is_empty() {
        return false;
    }
    let words: Vec<&str> = low.split_whitespace().collect();
    let has = |w: &str| words.iter().any(|x| *x == w);
    let birthday = has("birthday") || has("anniversary");
    let clock = has_clock_time(&raw);
    if birthday && !clock {
        return false;
    }
    let date = has_date_reference(&raw);
    let hard = has("scheduled")
        || has("rescheduled")
        || has("reschedule")
        || has("appointment")
        || has("deadline")
        || has("booking")
        || has("reservation")
        || low.contains("calendar event")
        || low.contains("calendar item")
        || low.contains("on my calendar")
        || low.contains("to my calendar")
        || low.contains("in my calendar")
        // Calendar action notes the app itself used to write into memory.
        || low.contains("removed from the calendar")
        || low.contains("deleted from the calendar")
        || low.contains("added to the calendar");
    let soft = has("meeting")
        || has("reminder")
        || has("event")
        || has("flight")
        || has("train")
        || has("due");
    hard || (soft && (clock || date)) || (clock && date)
}

/// Remove calendar-like sentences from a chunk of prose while keeping the durable facts
/// around them. Used when a rolling summary is folded into memory.
pub fn drop_calendar_sentences(text: &str) -> String {
    let mut kept = String::new();
    for part in text.split_inclusive(['.', '!', '?', '\n', ';']) {
        let part = part.trim();
        if part.is_empty() || is_calendar_like(part) {
            continue;
        }
        if !kept.is_empty() {
            kept.push(' ');
        }
        kept.push_str(part);
    }
    kept.trim().to_string()
}

/// Strip stale calendar bullets and calendar-like sentences from an existing memory file.
fn scrub_calendar_lines(text: &str) -> String {
    let mut out = String::new();
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if !trimmed.starts_with('-') {
            out.push_str(raw);
            out.push('\n');
            continue;
        }
        let indent = &raw[..raw.len() - trimmed.len()];
        let body = trimmed.trim_start_matches('-').trim();
        let kept = drop_calendar_sentences(body);
        if kept.is_empty() {
            continue;
        }
        out.push_str(indent);
        out.push_str("- ");
        out.push_str(&kept);
        out.push('\n');
    }
    out
}

fn strip_ci_prefix<'a>(s: &'a str, prefixes: &[&str]) -> &'a str {
    for prefix in prefixes {
        if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
            return s[prefix.len()..].trim_start();
        }
    }
    s
}

fn legacy_forget_scoped(
    store: &LearnerStore,
    username: &str,
    scope: &str,
    needle: &str,
) -> std::io::Result<usize> {
    let needle = normalize(needle);
    if needle.is_empty() {
        return Ok(0);
    }
    let text = store.read_scoped_memory(username, scope)?;
    let mut removed = 0;
    let mut kept = Vec::new();
    for line in text.lines() {
        let is_bullet = line.trim_start().starts_with('-');
        if is_bullet && normalize(line).contains(&needle) {
            removed += 1;
            continue;
        }
        kept.push(line);
    }
    if removed > 0 {
        let mut out = kept.join("\n");
        out.push('\n');
        store.write_scoped_memory(username, scope, &clamp(out))?;
    }
    Ok(removed)
}

/// Search memory.md lines. Used by the `search_memory` tool before asking the person to repeat
/// something they already told Chalk.
pub fn search(text: &str, query: &str, limit: usize) -> Vec<String> {
    let words: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .filter(|w| w.chars().count() > 2)
        .map(str::to_string)
        .collect();
    let mut hits: Vec<(usize, String)> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with('>') {
            continue;
        }
        let low = line.to_lowercase();
        let score = words.iter().filter(|w| low.contains(w.as_str())).count();
        if score == 0 && !words.is_empty() {
            continue;
        }
        hits.push((
            score,
            line.trim_start_matches(['-', '*', '•', ' ']).to_string(),
        ));
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0));
    hits.into_iter().take(limit).map(|(_, line)| line).collect()
}

/// Fold a rolling conversation summary into memory.md while a context is still active.
#[cfg(test)]
pub fn fold_summary(store: &LearnerStore, username: &str, summary: &str) {
    fold_summary_scoped(store, username, "", summary);
}

fn legacy_fold_summary_scoped(store: &LearnerStore, username: &str, scope: &str, summary: &str) {
    let summary = drop_calendar_sentences(summary);
    let summary = summary.trim();
    if summary.is_empty() {
        return;
    }
    let text = scrub_calendar_lines(
        &store
            .read_scoped_memory(username, scope)
            .unwrap_or_default(),
    );
    let date = today_local();
    let line = format!("- ({date}) {summary}");
    let mut out = String::new();
    let mut replaced = false;
    let mut skipping = false;
    for raw in text.lines() {
        if raw.trim() == RECENT {
            out.push_str(raw);
            out.push('\n');
            out.push_str(&line);
            out.push('\n');
            replaced = true;
            skipping = true;
            continue;
        }
        if skipping {
            if ALL_SECTIONS.iter().any(|h| raw.trim() == *h) {
                skipping = false;
            } else {
                continue;
            }
        }
        out.push_str(raw);
        out.push('\n');
    }
    if !replaced {
        out.push('\n');
        out.push_str(RECENT);
        out.push('\n');
        out.push_str(&line);
        out.push('\n');
    }
    let _ = store.write_scoped_memory(username, scope, &clamp(out));
}

fn legacy_fold_session_scoped(store: &LearnerStore, username: &str, scope: &str, summary: &str) {
    let summary = summary.trim();
    if summary.is_empty() {
        return;
    }
    let line = format!(
        "Earlier session: {}",
        summary.chars().take(1200).collect::<String>()
    );
    let _ = legacy_append_scoped(store, username, scope, "notes", &line);
}

/// One-off instructions (“move my dinner”, “cancel that”, “remind me…”) are not durable facts.
fn is_one_off_request(low: &str) -> bool {
    let starts = low.trim_start();
    if starts.starts_with("can you")
        || starts.starts_with("could you")
        || starts.starts_with("would you")
        || starts.starts_with("please ")
        || starts.starts_with("i need you to")
        || starts.starts_with("i want you to")
    {
        return true;
    }
    [
        "remind me",
        "move my",
        "move the",
        "reschedule",
        "cancel my",
        "cancel the",
        "delete my",
        "delete the",
        "add it to my calendar",
        "put it on my calendar",
        "book ",
        "schedule ",
    ]
    .iter()
    .any(|t| low.contains(t))
}

/// Cheap, deterministic capture for clearly durable first-person statements. The model can
/// still call `remember`; this makes sure important personal facts are not lost if it doesn't.
#[cfg(test)]
pub fn capture_user_message(store: &LearnerStore, username: &str, message: &str) {
    capture_user_message_scoped(store, username, "", message);
}

/// One durable first-person statement picked out of a user message.
struct Capture {
    section: &'static str,
    text: String,
    /// A statement about the person themselves that holds in every thread (their name, where
    /// they live, an allergy): saved as shared memory even when said in a sub-thread.
    identity: bool,
}

const CAPTURE_TRIGGERS: [&str; 44] = [
    "remember",
    "don't forget",
    "my name is",
    "my birthday",
    "my anniversary",
    "i live",
    "i work",
    "i'm from",
    "i am from",
    "i prefer",
    "i like",
    "i love",
    "i hate",
    "i use",
    "i usually",
    "i always",
    "i never",
    "i'm allergic",
    "i am allergic",
    "i'm planning",
    "i am planning",
    "i'm trying to",
    "i am trying to",
    "my goal",
    "i need to",
    "i want to",
    "i have a ",
    "i drive",
    "i take",
    "i'm in the market",
    "i am in the market",
    "i'm looking for",
    "i am looking for",
    "i'm shopping",
    "i am shopping",
    "i'm considering",
    "i am considering",
    "i've been looking",
    "i have been looking",
    "i decided",
    "i've decided",
    "we're getting",
    "we are getting",
    "my budget",
];

fn capture_candidates(message: &str) -> Vec<Capture> {
    let lower = message.to_lowercase();
    let mut out = Vec::new();
    if !CAPTURE_TRIGGERS.iter().any(|t| lower.contains(t)) {
        return out;
    }
    for sentence in message.split_inclusive(['.', '!', '?', '\n']) {
        let sentence = sentence.trim();
        let chars = sentence.chars().count();
        if !(12..=240).contains(&chars) || sentence.ends_with('?') {
            continue;
        }
        let low = sentence.to_lowercase();
        if !CAPTURE_TRIGGERS.iter().any(|t| low.contains(t)) {
            continue;
        }
        // A request to do something now is not a durable fact. Calendar-like text is excluded
        // entirely: the calendar tools are the source of truth for anything scheduled.
        if is_calendar_like(sentence) || is_one_off_request(&low) {
            continue;
        }
        let section = if low.contains("birthday") || low.contains("anniversary") {
            "dates"
        } else if low.contains("i prefer")
            || low.contains("i like")
            || low.contains("i love")
            || low.contains("i hate")
            || low.contains("i usually")
            || low.contains("i always")
            || low.contains("i never")
            || low.contains("i use")
        {
            "preferences"
        } else if low.contains("goal")
            || low.contains("planning")
            || low.contains("trying to")
            || low.contains("want to")
        {
            "goals"
        } else {
            "notes"
        };
        let identity = [
            "my name is",
            "my birthday",
            "my anniversary",
            "i'm allergic",
            "i am allergic",
            "i live",
            "i'm from",
            "i am from",
        ]
        .iter()
        .any(|t| low.contains(t));
        // Who the person is (name, home, allergies) belongs to the always-on profile.
        let section = if identity && section == "notes" { "about" } else { section };
        let cleaned = strip_ci_prefix(
            sentence,
            &[
                "please remember that ",
                "please remember ",
                "remember that ",
                "remember ",
                "don't forget that ",
                "don't forget ",
            ],
        );
        out.push(Capture {
            section,
            text: cleaned.to_string(),
            identity,
        });
        if out.len() >= 3 {
            break;
        }
    }
    out
}

// ---- the facade over the segmented store ----------------------------------------------
//
// Every public function above keeps its signature. When the segmented store (`memstore`) is
// the source of truth for the person (the legacy files were imported and validated, or there
// never were any) the call goes there. If the store cannot be used, for example because the
// import did not validate, the original `memory.md` code path above runs unchanged and the
// import is retried on later calls.

use crate::memstore::{
    self,
    access::{Reader, ThreadInfo},
    model::{
        CORE, EPISODIC, GENERAL as MS_GENERAL, NewEntry, Source, SourceKind, Temporal, Visibility,
        WORKING, norm_scope,
    },
    store::{AddOptions, Txn, parse_date_ts},
};

fn with_store<R>(
    store: &LearnerStore,
    username: &str,
    f: impl FnOnce(&mut Txn) -> std::io::Result<R>,
) -> Option<std::io::Result<R>> {
    memstore::with_active(store.dir(), username, f)
}

/// What the retriever needs to know about the person's sub-threads.
pub fn thread_infos(data: &LearnerData) -> Vec<ThreadInfo> {
    memstore::api::thread_infos(data)
}

fn person_name(data: &LearnerData) -> String {
    if data.profile.preferred_name.trim().is_empty() {
        data.username.clone()
    } else {
        data.profile.preferred_name.trim().to_string()
    }
}

/// The scope string the legacy code understands: empty for the main thread.
fn legacy_scope(scope: &str) -> String {
    let s = norm_scope(scope);
    if s == MS_GENERAL { String::new() } else { s }
}

/// Seed a scope once (the main scope from the profile, a thread from its purpose).
fn seed(t: &mut Txn, data: &LearnerData, scope: &str) -> std::io::Result<()> {
    if scope == MS_GENERAL {
        memstore::migrate::seed_general_in(t, &bootstrap(data))
    } else {
        let thread = data.chat_thread(scope);
        let title = thread.map(|t| t.title.trim()).filter(|t| !t.is_empty());
        let purpose = thread.map(|t| t.purpose.trim()).unwrap_or("");
        memstore::migrate::seed_thread_in(t, scope, title.unwrap_or("Focused thread"), purpose)
    }
}

/// Make sure a scope exists and is seeded, without rendering it.
pub fn ensure_seeded(store: &LearnerStore, username: &str, data: &LearnerData, scope: &str) {
    let scope = norm_scope(scope);
    match with_store(store, username, |t| seed(t, data, &scope)) {
        Some(Ok(())) => {}
        Some(Err(e)) => eprintln!("chalk: memory seed failed for {username}: {e}"),
        None => {
            legacy_ensure_scoped(store, username, data, &legacy_scope(&scope));
        }
    }
}

/// The Markdown view of a scope (what `GET /api/memory-file` returns), seeding it on first
/// use. An empty scope is the main thread; a sub-thread gets its own view.
pub fn ensure_scoped(
    store: &LearnerStore,
    username: &str,
    data: &LearnerData,
    scope: &str,
) -> String {
    let scope = norm_scope(scope);
    let name = person_name(data);
    let title: Option<String> = if scope == MS_GENERAL {
        None
    } else {
        Some(
            data.chat_thread(&scope)
                .map(|t| t.title.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Focused thread".to_string()),
        )
    };
    let result = with_store(store, username, |t| {
        seed(t, data, &scope)?;
        let all = t.all_entries()?;
        Ok(memstore::view::render(&all, &scope, t.now(), &name, title.as_deref()).content)
    });
    match result {
        Some(Ok(content)) => content,
        Some(Err(e)) => {
            eprintln!("chalk: could not read memory for {username}: {e}");
            String::new()
        }
        None => legacy_ensure_scoped(store, username, data, &legacy_scope(&scope)),
    }
}

/// A read-only Markdown view that never seeds or migrates (used by tests and exports).
pub fn view(store: &LearnerStore, username: &str, scope: &str) -> String {
    let scope = norm_scope(scope);
    let result = with_store(store, username, |t| {
        let all = t.all_entries()?;
        Ok(memstore::view::render(&all, &scope, t.now(), username, None).content)
    });
    match result {
        Some(Ok(c)) => c,
        Some(Err(_)) => String::new(),
        None => store
            .read_scoped_memory(username, &legacy_scope(&scope))
            .unwrap_or_default(),
    }
}

/// `(facts, characters)` of one scope, for counters in the UI.
pub fn stats(store: &LearnerStore, username: &str, scope: &str) -> (usize, usize) {
    let scope = norm_scope(scope);
    let result = with_store(store, username, |t| {
        let now = t.now();
        let seg = t.load(&scope)?;
        let live: Vec<&memstore::model::Entry> =
            seg.entries.iter().filter(|e| !e.is_hidden(now)).collect();
        Ok((
            live.len(),
            live.iter().map(|e| e.text.chars().count() + 2).sum::<usize>(),
        ))
    });
    match result {
        Some(Ok(v)) => v,
        Some(Err(_)) => (0, 0),
        None => {
            let text = store
                .read_scoped_memory(username, &legacy_scope(&scope))
                .unwrap_or_default();
            (
                text.lines().filter(|l| l.trim_start().starts_with('-')).count(),
                text.chars().count(),
            )
        }
    }
}

/// The most recently updated facts about the person (name and reply-style lines excluded),
/// for the memory preview in the side panel.
pub fn recent_facts(store: &LearnerStore, username: &str, limit: usize) -> Vec<String> {
    let result = with_store(store, username, |t| {
        let now = t.now();
        let seg = t.load(MS_GENERAL)?;
        let mut es: Vec<&memstore::model::Entry> = seg
            .entries
            .iter()
            .filter(|e| !e.is_hidden(now))
            .filter(|e| {
                let l = e.text.to_lowercase();
                !l.contains("preferred name") && !l.contains("reply style:")
            })
            .collect();
        es.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        Ok(es.into_iter().take(limit).map(|e| format!("- {}", e.text)).collect::<Vec<_>>())
    });
    match result {
        Some(Ok(v)) => v,
        Some(Err(_)) => Vec::new(),
        None => {
            let text = store.read_memory(username).unwrap_or_default();
            let bullets: Vec<String> = text
                .lines()
                .filter(|l| l.trim_start().starts_with('-'))
                .map(str::to_string)
                .collect();
            let start = bullets.len().saturating_sub(limit);
            bullets[start..].to_vec()
        }
    }
}

/// Section word -> (category, subcategory, temporary).
fn section_target(section: &str) -> (&'static str, &'static str, bool) {
    match section_header(section) {
        ABOUT => (CORE, "about", false),
        PREFERENCES => (CORE, "preferences", false),
        PEOPLE => (CORE, "people", false),
        GOALS => (WORKING, "goals", false),
        DATES => (EPISODIC, "dates", false),
        RECENT => (WORKING, "recent", true),
        _ => (EPISODIC, "notes", false),
    }
}

/// Write one fact to the store. `None` means the store is not active (use the legacy path).
#[allow(clippy::too_many_arguments)]
fn append_entry(
    store: &LearnerStore,
    username: &str,
    scope: &str,
    section: &str,
    fact: &str,
    kind: SourceKind,
    respect_tombstones: bool,
    shared: bool,
) -> Option<std::io::Result<()>> {
    let fact = fact.trim().trim_start_matches(['-', '*', '•']).trim();
    let fact = drop_calendar_sentences(fact);
    let fact = fact.trim();
    if fact.is_empty() {
        return Some(Ok(()));
    }
    let (category, subcategory, temporary) = section_target(section);
    let scope = norm_scope(scope);
    let created = memstore::text::date_prefix(fact).and_then(parse_date_ts);
    let body = memstore::text::strip_date_prefix(fact);
    let mut n = NewEntry::new(&scope, category, subcategory, body, Source::new(kind, &scope));
    n.created_at = created;
    if shared {
        n.visibility = Visibility::Shared;
    }
    with_store(store, username, |t| {
        if temporary {
            n.temporal = Temporal::temporary_for_days(t.now(), 14);
        }
        t.add(
            n,
            AddOptions {
                respect_tombstones,
                dedupe: true,
            },
        )
        .map(|_| ())
    })
}

/// Insert a fact under a known section, deduplicated.
pub fn append_scoped(
    store: &LearnerStore,
    username: &str,
    scope: &str,
    section: &str,
    fact: &str,
) -> std::io::Result<()> {
    match append_entry(store, username, scope, section, fact, SourceKind::Tool, false, false) {
        Some(r) => r,
        None => legacy_append_scoped(store, username, &legacy_scope(scope), section, fact),
    }
}

/// A finished topic: filed under episodic memory with the topic as its subcategory.
pub fn append_topic(
    store: &LearnerStore,
    username: &str,
    scope: &str,
    topic: &str,
    summary: &str,
) -> std::io::Result<()> {
    let line = format!(
        "Topic — {}: {}",
        topic.chars().take(80).collect::<String>(),
        summary.chars().take(600).collect::<String>()
    );
    let scope_n = norm_scope(scope);
    let mut n = NewEntry::new(
        &scope_n,
        EPISODIC,
        &memstore::text::slug_path(topic),
        &line,
        Source::new(SourceKind::Tool, &scope_n),
    );
    if n.subcategory.is_empty() {
        n.subcategory = "topics".into();
    }
    n.keywords = memstore::text::content_words(topic).into_iter().take(4).collect();
    match with_store(store, username, |t| {
        t.add(n, AddOptions::default()).map(|_| ())
    }) {
        Some(r) => r,
        None => legacy_append_scoped(store, username, &legacy_scope(scope), "notes", &line),
    }
}

/// Remove every active fact of a scope that contains this phrase. Returns how many.
pub fn forget_scoped(
    store: &LearnerStore,
    username: &str,
    scope: &str,
    needle: &str,
) -> std::io::Result<usize> {
    let needle_norm = normalize(needle);
    if needle_norm.is_empty() {
        return Ok(0);
    }
    let scope_n = norm_scope(scope);
    match with_store(store, username, |t| {
        t.delete_matching(&scope_n, &needle_norm, "tool")
    }) {
        Some(r) => r.map(|ids| ids.len()),
        None => legacy_forget_scoped(store, username, &legacy_scope(scope), needle),
    }
}

/// Fold a rolling conversation summary into memory while a context is still active: a bounded
/// set of temporary `working/recent` entries (the newest few; older ones are archived).
pub fn fold_summary_scoped(store: &LearnerStore, username: &str, scope: &str, summary: &str) {
    let summary = drop_calendar_sentences(summary);
    let summary = summary.trim();
    if summary.is_empty() {
        return;
    }
    let scope_n = norm_scope(scope);
    let mut n = NewEntry::new(
        &scope_n,
        WORKING,
        "recent",
        summary,
        Source::new(SourceKind::Summary, &scope_n),
    );
    n.pinned = Some(false);
    let result = with_store(store, username, |t| {
        n.temporal = Temporal::temporary_for_days(t.now(), 14);
        t.add(
            n,
            AddOptions {
                respect_tombstones: true,
                dedupe: true,
            },
        )?;
        t.bound_summaries(&scope_n, "recent", 5)?;
        Ok(())
    });
    match result {
        Some(Ok(())) => {}
        Some(Err(e)) => eprintln!("chalk: could not fold the summary into memory: {e}"),
        None => legacy_fold_summary_scoped(store, username, &legacy_scope(scope), summary),
    }
}

/// Preserve a recap of a context window that is about to be cleared, as long-term
/// `episodic/sessions` memory so a later rolling summary cannot overwrite it.
pub fn fold_session_scoped(store: &LearnerStore, username: &str, scope: &str, summary: &str) {
    let summary = summary.trim();
    if summary.is_empty() {
        return;
    }
    let line = format!(
        "Earlier session: {}",
        summary.chars().take(1200).collect::<String>()
    );
    let scope_n = norm_scope(scope);
    let n = NewEntry::new(
        &scope_n,
        EPISODIC,
        "sessions",
        &line,
        Source::new(SourceKind::Summary, &scope_n),
    );
    let result = with_store(store, username, |t| {
        t.add(
            n,
            AddOptions {
                respect_tombstones: true,
                dedupe: true,
            },
        )
        .map(|_| ())
    });
    match result {
        Some(Ok(())) => {}
        Some(Err(e)) => eprintln!("chalk: could not preserve the session recap: {e}"),
        None => legacy_fold_session_scoped(store, username, &legacy_scope(scope), summary),
    }
}

/// Cheap, deterministic capture for clearly durable first-person statements. The model can
/// still call `remember`; this makes sure important personal facts are not lost if it doesn't.
/// A statement about the person themselves, made in a sub-thread, is saved as shared memory.
pub fn capture_user_message_scoped(
    store: &LearnerStore,
    username: &str,
    scope: &str,
    message: &str,
) {
    let lower = message.to_lowercase();
    let explicit = lower.contains("remember") || lower.contains("don't forget");
    let today = Local::now().format("%Y-%m-%d").to_string();
    let in_thread = norm_scope(scope) != MS_GENERAL;
    for c in capture_candidates(message) {
        let fact = format!("({today}) {}", c.text);
        let written = append_entry(
            store,
            username,
            scope,
            c.section,
            &fact,
            SourceKind::Capture,
            // Saying "remember …" is a deliberate request and overrides an earlier deletion.
            !explicit,
            in_thread && c.identity,
        );
        if written.is_none() {
            let _ = legacy_append_scoped(store, username, &legacy_scope(scope), c.section, &fact);
        }
    }
}

/// The result of saving an edited Markdown view.
pub struct SavedView {
    pub facts: usize,
    pub chars: usize,
    pub added: usize,
    pub removed: usize,
    pub updated: usize,
}

/// `POST /api/memory-file`: reconcile an edited Markdown view back into entries (or, when the
/// store is not active, write the legacy file). `base` is the text the person started from.
pub fn save_view(
    store: &LearnerStore,
    username: &str,
    data: &LearnerData,
    scope: &str,
    content: &str,
    base: Option<&str>,
) -> std::io::Result<Result<SavedView, String>> {
    let scope_n = norm_scope(scope);
    let result = with_store(store, username, |t| {
        seed(t, data, &scope_n)?;
        let r = memstore::view::reconcile(t, &scope_n, content, base)?;
        Ok(r)
    });
    match result {
        Some(Err(e)) => Err(e),
        Some(Ok(Err(msg))) => Ok(Err(msg)),
        Some(Ok(Ok(r))) => {
            let (facts, chars) = stats(store, username, &scope_n);
            Ok(Ok(SavedView {
                facts,
                chars,
                added: r.added,
                removed: r.removed,
                updated: r.updated,
            }))
        }
        None => {
            let scope_l = legacy_scope(&scope_n);
            if scope_l.is_empty() {
                store.write_memory(username, content)?;
            } else {
                store.write_scoped_memory(username, &scope_l, content)?;
            }
            Ok(Ok(SavedView {
                facts: content.lines().filter(|l| l.trim_start().starts_with('-')).count(),
                chars: content.chars().count(),
                added: 0,
                removed: 0,
                updated: 0,
            }))
        }
    }
}

/// The legacy whole-file memory block, used only when the store is not active.
fn legacy_block(store: &LearnerStore, username: &str, data: &LearnerData, scope: &str) -> String {
    let main = legacy_ensure_scoped(store, username, data, "");
    let mut s = String::from(
        "MEMORY.MD — the authoritative long-term memory, read at the start of every context window:\n",
    );
    let t = main.trim();
    if t.chars().count() > 12_000 {
        s.push_str(&t.chars().take(12_000).collect::<String>());
        s.push_str("\n\n_(older entries trimmed from this prompt; the full file is in memory.md)_");
    } else if t.is_empty() {
        s.push_str("(empty)");
    } else {
        s.push_str(t);
    }
    s.push('\n');
    if !scope.is_empty() {
        let thread = legacy_ensure_scoped(store, username, data, scope);
        if !thread.trim().is_empty() {
            s.push_str("\nTHREAD MEMORY — durable facts for this focused sub-thread only. Save new thread facts with `remember`; they stay here and never enter the main memory:\n");
            s.push_str(&thread.trim().chars().take(8_000).collect::<String>());
            s.push('\n');
        }
    }
    s
}

/// The memory block for one chat turn: compact index, always-on core profile, entries
/// retrieved for this message and how to use `search_memory`. A few thousand characters,
/// whatever the size of memory.
pub fn chat_context(
    store: &LearnerStore,
    username: &str,
    data: &LearnerData,
    thread_id: &str,
    message: &str,
) -> String {
    let scope = norm_scope(thread_id);
    let threads = thread_infos(data);
    let reader = Reader::for_thread(&scope);
    let result = with_store(store, username, |t| {
        seed(t, data, &scope)?;
        let corpus = memstore::corpus_in(t, &threads)?;
        let p = memstore::prompt::chat_block(&corpus, &reader, message, t.now());
        t.touch(&p.entry_ids)?;
        Ok(p.text)
    });
    match result {
        Some(Ok(text)) => text,
        Some(Err(e)) => {
            eprintln!("chalk: memory retrieval failed for {username}: {e}");
            String::from("MEMORY — temporarily unavailable. Use `search_memory` to look things up.")
        }
        None => legacy_block(store, username, data, &legacy_scope(&scope)),
    }
}

/// The memory block for a heartbeat, follow-up or briefing: the main scope and shared memory
/// only, with retrieval driven by `focus` (what the run is about).
pub fn background_context(
    store: &LearnerStore,
    username: &str,
    data: &LearnerData,
    focus: &str,
) -> String {
    background_block_text(store, username, data, focus, true)
}

/// Like [`background_context`] for a model call that has no tools (the daily briefing).
pub fn briefing_context(
    store: &LearnerStore,
    username: &str,
    data: &LearnerData,
    focus: &str,
) -> String {
    background_block_text(store, username, data, focus, false)
}

fn background_block_text(
    store: &LearnerStore,
    username: &str,
    data: &LearnerData,
    focus: &str,
    tools: bool,
) -> String {
    let threads = thread_infos(data);
    let result = with_store(store, username, |t| {
        seed(t, data, MS_GENERAL)?;
        let corpus = memstore::corpus_in(t, &threads)?;
        let p = memstore::prompt::background_block(&corpus, focus, t.now(), tools);
        t.touch(&p.entry_ids)?;
        Ok(p.text)
    });
    match result {
        Some(Ok(text)) => text,
        Some(Err(e)) => {
            eprintln!("chalk: memory retrieval failed for {username}: {e}");
            String::new()
        }
        None => legacy_block(store, username, data, ""),
    }
}

/// Everything in the store, for `GET /api/export`: every scope (archived threads included),
/// plus the migration manifest. `Null` when the store is not active.
pub fn export_json(store: &LearnerStore, username: &str, data: &LearnerData) -> serde_json::Value {
    let threads = thread_infos(data);
    let result = with_store(store, username, |t| {
        let corpus = memstore::corpus_in(t, &threads)?;
        let manifest = memstore::migrate::read_manifest(t)?;
        let mut scopes = serde_json::Map::new();
        for scope in t.scopes()? {
            let entries: Vec<&memstore::model::Entry> =
                corpus.entries.iter().filter(|e| e.scope == scope).collect();
            let title = corpus.label(&scope);
            let archived = corpus.thread(&scope).is_some_and(|x| x.archived);
            scopes.insert(
                scope.clone(),
                serde_json::json!({
                    "label": title,
                    "archivedThread": archived,
                    "entries": entries,
                }),
            );
        }
        Ok(serde_json::json!({
            "version": 1,
            "scopes": scopes,
            "tombstones": t.tombstones()?.items.len(),
            "migration": {
                "primary": manifest.primary,
                "validated": manifest.validated,
                "seeded": manifest.seeded,
                "sources": manifest.sources.iter().map(|(k, r)| serde_json::json!({
                    "file": k, "scope": r.scope, "state": r.state, "sha256": r.sha256,
                    "bullets": r.bullets, "created": r.created,
                })).collect::<Vec<_>>(),
            },
        }))
    });
    match result {
        Some(Ok(v)) => v,
        _ => serde_json::Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_items_are_recognised() {
        for text in [
            "Scheduled “Family Dinner” — Today 14:00–17:00",
            "Updated “Family Dinner” — Tomorrow 14:00–17:00",
            "Family dinner moved to tomorrow at 2pm.",
            "Family dinner tomorrow 2 pm.",
            "Family dinner today at 14:00–17:00",
            "Dentist appointment on Friday",
            "I have a meeting tomorrow",
            "Project deadline is Friday",
            "Lunch with Sam tomorrow at noon",
            "Removed from the calendar: “Dentist”",
        ] {
            assert!(is_calendar_like(text), "should be calendar-like: {text}");
        }
    }

    #[test]
    fn durable_facts_are_not_calendar_items() {
        for text in [
            "User wants to buy a $15k hybrid with adaptive cruise.",
            "I am in the market for a car.",
            "My birthday is March 3.",
            "My anniversary is June 12.",
            "I moved to Chicago.",
            "My goal is to finish the course.",
            "I prefer short answers.",
            "Top priority is a 2023 Hyundai Elantra Hybrid.",
            "I use Google Calendar.",
        ] {
            assert!(!is_calendar_like(text), "should be durable: {text}");
        }
    }

    #[test]
    fn scrubbing_keeps_facts_next_to_calendar_sentences() {
        let text = "## Recent context\n- (2026-12-05) **Commitments:** Family dinner moved to tomorrow at 2pm. **Goals:** Car search with a $15k budget and adaptive cruise. **Date:** Pending.\n";
        let cleaned = scrub_calendar_lines(text);
        assert!(!cleaned.contains("Family dinner"));
        assert!(!cleaned.contains("2pm"));
        assert!(cleaned.contains("Car search with a $15k budget"));
        assert!(cleaned.contains("Pending"));
    }

    #[test]
    fn capture_keeps_significant_facts_but_not_appointments() {
        let dir = std::env::temp_dir().join(format!("chalk-capture-test-{}", std::process::id()));
        let store = LearnerStore::open(&dir).unwrap();
        capture_user_message(
            &store,
            "tester",
            "I'm in the market for a car. I have a dentist appointment tomorrow at 2pm.",
        );
        let saved = view(&store, "tester", "");
        assert!(saved.contains("market for a car"));
        assert!(!saved.contains("dentist"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_reviewed_fact_is_not_duplicated_on_a_new_day() {
        let dir = std::env::temp_dir().join(format!("chalk-dedupe-test-{}", std::process::id()));
        let store = LearnerStore::open(&dir).unwrap();
        append(
            &store,
            "tester",
            "notes",
            "(2026-12-05) User is shopping for a used hybrid around $15k.",
        )
        .unwrap();
        append(
            &store,
            "tester",
            "notes",
            "(2026-12-06) User is shopping for a used hybrid around $15k.",
        )
        .unwrap();
        let saved = view(&store, "tester", "");
        assert_eq!(saved.matches("shopping for a used hybrid").count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn folding_never_adds_calendar_items() {
        let dir = std::env::temp_dir().join(format!("chalk-memory-test-{}", std::process::id()));
        let store = LearnerStore::open(&dir).unwrap();
        store
            .write_memory(
                "tester",
                "# Memory\n\n## Notes\n- Scheduled “Family Dinner” — Today 14:00–17:00\n",
            )
            .unwrap();
        fold_summary(
            &store,
            "tester",
            "Family dinner moved to tomorrow at 2pm. User is shopping for a hybrid around $15k.",
        );
        let saved = view(&store, "tester", "");
        assert!(!saved.contains("Family dinner"));
        assert!(!saved.contains("2pm"));
        assert!(saved.contains("hybrid around $15k"));
        let _ = std::fs::remove_dir_all(dir);
    }

    // ---- the facade over the segmented store ---------------------------------------

    fn temp_store(name: &str) -> (LearnerStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "chalk-facade-{name}-{}-{}",
            std::process::id(),
            crate::learner::new_id("t")
        ));
        (LearnerStore::open(&dir).unwrap(), dir)
    }

    fn data_with_threads() -> (LearnerData, String, String) {
        let mut d = LearnerData::fresh("sam");
        d.profile.preferred_name = "Sam".into();
        let a = d.add_chat_thread("Chemistry tutor", "Help me prepare for the AP chemistry exam", "", "");
        let b = d.add_chat_thread("Spanish practice", "Conversation practice", "", "");
        (d, a.id, b.id)
    }

    #[test]
    fn existing_users_keep_their_memory_and_the_originals_stay_byte_identical() {
        let (store, dir) = temp_store("legacy");
        let legacy = "# Memory\n\n## About\n- Preferred name: Sam\n- Lives in Chicago.\n\n## Preferences\n- Prefers short answers.\n\n## Goals & projects\n- Run a half marathon in April.\n\n## Notes\n- Decided to skip the gym membership.\n";
        store.write_memory("sam", legacy).unwrap();
        let (d, _, _) = data_with_threads();
        let before = std::fs::read(store.memory_path("sam")).unwrap();
        let shown = ensure(&store, "sam", &d);
        for line in [
            "Preferred name: Sam",
            "Lives in Chicago.",
            "Prefers short answers.",
            "Run a half marathon in April.",
            "Decided to skip the gym membership.",
        ] {
            assert!(shown.contains(line), "{line} must survive migration:\n{shown}");
        }
        assert!(shown.contains("## core / about") && shown.contains("## working / goals"));
        // Conversations keep working: the prompt block still knows the person.
        let block = chat_context(&store, "sam", &d, "general", "what is my half marathon plan?");
        assert!(
            block.contains("Preferred name: Sam") && block.contains("half marathon"),
            "{block}"
        );
        // Writes through the facade never touch the preserved original.
        append_scoped(&store, "sam", "", "notes", "Started learning the cello.").unwrap();
        fold_summary(&store, "sam", "User is comparing hybrids around $15k.");
        capture_user_message(&store, "sam", "I'm trying to read more this year.");
        assert_eq!(std::fs::read(store.memory_path("sam")).unwrap(), before);
        assert!(view(&store, "sam", "").contains("cello"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_facade_dedupes_forgets_and_refuses_calendar_items() {
        let (store, dir) = temp_store("basics");
        append_scoped(&store, "sam", "", "preferences", "Prefers metric units.").unwrap();
        append_scoped(&store, "sam", "", "preferences", "(2026-12-05) prefers metric units").unwrap();
        append_scoped(&store, "sam", "", "notes", "Scheduled “Family Dinner” — Today 14:00–17:00")
            .unwrap();
        append_scoped(&store, "sam", "", "notes", "Removed from the calendar: “Dentist”").unwrap();
        let v = view(&store, "sam", "");
        assert_eq!(v.matches("metric units").count(), 1);
        assert!(
            !v.contains("Family Dinner") && !v.contains("Dentist"),
            "calendar notes never enter memory:\n{v}"
        );
        assert_eq!(forget_scoped(&store, "sam", "", "metric").unwrap(), 1);
        assert!(!view(&store, "sam", "").contains("metric"));
        assert_eq!(forget_scoped(&store, "sam", "", "metric").unwrap(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn thread_facts_stay_in_their_thread_and_identity_is_shared() {
        let (store, dir) = temp_store("threads");
        let (d, a, b) = data_with_threads();
        ensure_seeded(&store, "sam", &d, "");
        ensure_seeded(&store, "sam", &d, &a);
        ensure_seeded(&store, "sam", &d, &b);
        capture_user_message_scoped(&store, "sam", &a, "I'm trying to master stoichiometry before the exam.");
        capture_user_message_scoped(&store, "sam", &a, "My name is Samantha Quill.");
        append_scoped(&store, "sam", &a, "notes", "Scored 62% on the unit 3 quiz.").unwrap();
        let q = "what did I score on the quiz and what am I trying to master?";
        let in_a = chat_context(&store, "sam", &d, &a, q);
        assert!(in_a.contains("62%") && in_a.contains("stoichiometry"), "{in_a}");
        assert!(
            in_a.contains("Purpose of this thread"),
            "a thread is seeded from its purpose:\n{in_a}"
        );
        let in_b = chat_context(&store, "sam", &d, &b, q);
        assert!(
            !in_b.contains("62%") && !in_b.contains("stoichiometry"),
            "thread B must not see thread A:\n{in_b}"
        );
        assert!(in_b.contains("Samantha Quill"), "an identity statement is shared:\n{in_b}");
        let bg = background_context(&store, "sam", &d, "quiz stoichiometry exam score Samantha");
        assert!(
            !bg.contains("62%") && !bg.contains("stoichiometry"),
            "heartbeat context never reads a thread:\n{bg}"
        );
        assert!(bg.contains("Samantha Quill"));
        // The main thread finds it when the request is about the thread's subject.
        let main = chat_context(&store, "sam", &d, "general", "how prepared am I for my chemistry exam?");
        assert!(main.contains("62%"), "{main}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn summaries_are_a_bounded_set_of_temporary_entries_and_nothing_is_destroyed() {
        let (store, dir) = temp_store("summaries");
        for i in 0..8 {
            fold_summary(
                &store,
                "sam",
                &format!("Summary number {i}: comparing hybrid model {i} against budget {i}00."),
            );
        }
        let (facts, _) = stats(&store, "sam", "");
        assert_eq!(facts, 5, "only the newest five stay visible");
        let total = memstore::with_active(store.dir(), "sam", |t| Ok(t.load("general")?.entries.len()))
            .unwrap()
            .unwrap();
        assert_eq!(total, 8, "older summaries are archived, not destroyed");
        fold_session_scoped(&store, "sam", "", "Earlier we compared hybrids.");
        assert!(view(&store, "sam", "").contains("Earlier session: Earlier we compared hybrids."));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parallel_appends_through_the_facade_lose_nothing() {
        let (store, dir) = temp_store("parallel");
        let store = std::sync::Arc::new(store);
        let mut handles = Vec::new();
        for t in 0..8 {
            let store = store.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..10 {
                    append_scoped(
                        &store,
                        "sam",
                        "",
                        "notes",
                        &format!("Distinct fact {t}-{i} about subject{t}x{i}."),
                    )
                    .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(stats(&store, "sam", "").0, 80);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn when_the_store_cannot_be_used_the_legacy_file_path_runs_unchanged() {
        let (store, dir) = temp_store("fallback");
        // A file where the store's directory should be: every store write fails.
        std::fs::write(dir.join("memstore"), "not a directory").unwrap();
        let (d, _, _) = data_with_threads();
        append_scoped(&store, "sam", "", "notes", "Decided to skip the gym membership.").unwrap();
        let legacy = store.read_memory("sam").unwrap();
        assert!(legacy.contains("skip the gym membership"), "{legacy}");
        assert!(ensure(&store, "sam", &d).contains("skip the gym membership"));
        let block = chat_context(&store, "sam", &d, "general", "gym?");
        assert!(block.contains("MEMORY.MD") && block.contains("skip the gym membership"));
        assert_eq!(forget_scoped(&store, "sam", "", "gym").unwrap(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn saving_an_edited_view_reconciles_and_never_touches_other_scopes() {
        let (store, dir) = temp_store("save");
        let (d, a, _) = data_with_threads();
        append_scoped(&store, "sam", "", "preferences", "Prefers short answers.").unwrap();
        append_scoped(&store, "sam", "", "notes", "Decided to skip the gym membership.").unwrap();
        append_scoped(&store, "sam", &a, "notes", "Scored 62% on the unit 3 quiz.").unwrap();
        let v = ensure(&store, "sam", &d);
        let edited =
            v.replace("- Decided to skip the gym membership.\n", "") + "\n## Hobbies\n- Pottery on Sundays\n";
        let r = save_view(&store, "sam", &d, "", &edited, Some(&v)).unwrap().unwrap();
        assert_eq!((r.added, r.removed), (1, 1));
        let after = view(&store, "sam", "");
        assert!(!after.contains("gym") && after.contains("Pottery on Sundays"));
        assert!(view(&store, "sam", &a).contains("62%"), "the thread's memory is untouched");
        assert!(
            save_view(&store, "sam", &d, "", "", Some(&after)).unwrap().is_err(),
            "an emptied editor is refused"
        );
        let exported = export_json(&store, "sam", &d);
        assert!(!exported["scopes"][a.as_str()]["entries"].as_array().unwrap().is_empty());
        assert!(exported["scopes"]["general"]["entries"].is_array());
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Facts that matter for today's plan, each with the reason it surfaced. See
/// `memstore::cues`. Empty when the structured store is not active.
pub fn day_cues(
    store: &LearnerStore,
    username: &str,
    data: &LearnerData,
    probes: &[memstore::cues::Probe],
    limit: usize,
) -> Vec<memstore::cues::Cue> {
    let threads = thread_infos(data);
    match with_store(store, username, |t| {
        let corpus = memstore::corpus_in(t, &threads)?;
        Ok(memstore::cues::cues_in(&corpus, t.now(), probes, limit))
    }) {
        Some(Ok(v)) => v,
        _ => Vec::new(),
    }
}
