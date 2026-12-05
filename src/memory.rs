//! Long-term memory, stored as a plain Markdown file per person.
//!
//! `data/learners/memory/<username>.md` is the single source of truth the model sees in
//! every new context window. It is deliberately human-readable and editable: the person
//! can open it in the app, and the model can update it through tools. It survives context
//! resets, model swaps and restarts.

use chrono::Local;

use crate::learner::{LearnerData, LearnerStore, today_local};

const ABOUT: &str = "## About";
const PREFERENCES: &str = "## Preferences";
const PEOPLE: &str = "## People";
const GOALS: &str = "## Goals & projects";
const DATES: &str = "## Important dates";
const NOTES: &str = "## Notes";
const RECENT: &str = "## Recent context";

const ALL_SECTIONS: [&str; 7] = [
    ABOUT,
    PREFERENCES,
    PEOPLE,
    GOALS,
    DATES,
    NOTES,
    RECENT,
];

const MAX_CHARS: usize = 24_000;

/// Read memory.md, seeding it from the existing profile the first time. The returned text is
/// what the system prompt receives; a storage problem never blocks a conversation.
pub fn ensure(store: &LearnerStore, username: &str, data: &LearnerData) -> String {
    let existing = store.read_memory(username).unwrap_or_default();
    if !existing.trim().is_empty() {
        return clamp(existing);
    }
    let seeded = bootstrap(data);
    let _ = store.write_memory(username, &seeded);
    seeded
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
        s.push_str(&format!("- Motivated by: {}\n", data.profile.motivation.trim()));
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
    for memory in data.memories.core.iter().filter(|m| m.category == "preference") {
        s.push_str(&format!("- {}\n", memory.text.trim()));
    }
    s.push('\n');

    s.push_str(PEOPLE);
    s.push('\n');
    s.push('\n');

    s.push_str(GOALS);
    s.push('\n');
    for goal in data.profile.goals.iter().filter(|g| g.status == "active") {
        s.push_str(&format!("- {}\n", goal.text.trim()));
    }
    for memory in data.memories.core.iter().filter(|m| {
        matches!(m.category.as_str(), "goal" | "commitment")
    }) {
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
    let fact = fact.trim().trim_start_matches(['-', '*', '•']).trim();
    if fact.is_empty() {
        return Ok(());
    }
    let header = section_header(section);
    let mut text = store.read_memory(username)?;
    if text.trim().is_empty() {
        text = format!("# Memory\n\n{header}\n\n");
    }
    let normalized_fact = normalize(fact);
    let duplicate = text.lines().any(|line| {
        let raw = line.trim_start();
        if !raw.starts_with('-') {
            return false;
        }
        let existing = normalize(raw.trim_start_matches(['-', '*', '•', ' ']));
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
    store.write_memory(username, &clamp(out))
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
    let needle = normalize(needle);
    if needle.is_empty() {
        return Ok(0);
    }
    let text = store.read_memory(username)?;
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
        store.write_memory(username, &clamp(out))?;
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
        hits.push((score, line.trim_start_matches(['-', '*', '•', ' ']).to_string()));
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0));
    hits.into_iter()
        .take(limit)
        .map(|(_, line)| line)
        .collect()
}

/// Fold a rolling conversation summary into memory.md while a context is still active.
pub fn fold_summary(store: &LearnerStore, username: &str, summary: &str) {
    let summary = summary.trim();
    if summary.is_empty() {
        return;
    }
    let text = store.read_memory(username).unwrap_or_default();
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
    let _ = store.write_memory(username, &clamp(out));
}

/// Preserve a recap of a context window that is about to be cleared. These live in Notes so a
/// later rolling summary cannot overwrite them.
pub fn fold_session(store: &LearnerStore, username: &str, summary: &str) {
    let summary = summary.trim();
    if summary.is_empty() {
        return;
    }
    let line = format!("Earlier session: {}", summary.chars().take(1200).collect::<String>());
    let _ = append(store, username, "notes", &line);
}

/// Cheap, deterministic capture for clearly durable first-person statements. The model can
/// still call `remember`; this makes sure important personal facts are not lost if it doesn't.
pub fn capture_user_message(store: &LearnerStore, username: &str, message: &str) {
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
        let section = if low.contains("birthday")
            || low.contains("anniversary")
            || low.contains("appointment")
            || low.contains("due on")
        {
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
        if append(store, username, section, &fact).is_ok() {
            added += 1;
        }
        if added >= 3 {
            break;
        }
    }
}

