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
pub fn ensure(store: &LearnerStore, username: &str, data: &LearnerData) -> String {
    ensure_scoped(store, username, data, "")
}

/// Read a thread's memory file, seeding it on first use. An empty scope is the main
/// `memory.md`; a sub-thread scope gets its own small file and never touches the main one.
pub fn ensure_scoped(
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
pub fn append(
    store: &LearnerStore,
    username: &str,
    section: &str,
    fact: &str,
) -> std::io::Result<()> {
    append_scoped(store, username, "", section, fact)
}

pub fn append_scoped(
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
        || low.contains("in my calendar");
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

/// Remove every bullet that contains this phrase. Returns how many lines were removed.
pub fn forget(store: &LearnerStore, username: &str, needle: &str) -> std::io::Result<usize> {
    forget_scoped(store, username, "", needle)
}

pub fn forget_scoped(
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
pub fn fold_summary(store: &LearnerStore, username: &str, summary: &str) {
    fold_summary_scoped(store, username, "", summary);
}

pub fn fold_summary_scoped(store: &LearnerStore, username: &str, scope: &str, summary: &str) {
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

/// Preserve a recap of a context window that is about to be cleared. These live in Notes so a
/// later rolling summary cannot overwrite them.
pub fn fold_session(store: &LearnerStore, username: &str, summary: &str) {
    fold_session_scoped(store, username, "", summary);
}

pub fn fold_session_scoped(store: &LearnerStore, username: &str, scope: &str, summary: &str) {
    let summary = summary.trim();
    if summary.is_empty() {
        return;
    }
    let line = format!(
        "Earlier session: {}",
        summary.chars().take(1200).collect::<String>()
    );
    let _ = append_scoped(store, username, scope, "notes", &line);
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
pub fn capture_user_message(store: &LearnerStore, username: &str, message: &str) {
    capture_user_message_scoped(store, username, "", message);
}

pub fn capture_user_message_scoped(
    store: &LearnerStore,
    username: &str,
    scope: &str,
    message: &str,
) {
    let lower = message.to_lowercase();
    let triggers = [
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
    if !triggers.iter().any(|t| lower.contains(t)) {
        return;
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    let mut added = 0;
    for sentence in message.split_inclusive(['.', '!', '?', '\n']) {
        let sentence = sentence.trim();
        let chars = sentence.chars().count();
        if !(12..=240).contains(&chars) || sentence.ends_with('?') {
            continue;
        }
        let low = sentence.to_lowercase();
        if !triggers.iter().any(|t| low.contains(t)) {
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
        let fact = format!("({today}) {cleaned}");
        if append_scoped(store, username, scope, section, &fact).is_ok() {
            added += 1;
        }
        if added >= 3 {
            break;
        }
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
        let saved = store.read_memory("tester").unwrap();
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
        let saved = store.read_memory("tester").unwrap();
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
        let saved = store.read_memory("tester").unwrap();
        assert!(!saved.contains("Family dinner"));
        assert!(!saved.contains("2pm"));
        assert!(saved.contains("hybrid around $15k"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
