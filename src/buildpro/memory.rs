//! The seam between Build Pro and Chalk's memory.
//!
//! This file is the only place in Build Pro that names the memory system. A project's notes live
//! in the person's memory store (`crate::memstore`) in a scope of their own, `buildpro-<project>`,
//! under the `project` category ("coding or app project context"), so they show up in Settings ->
//! Memory, can be deleted there, and never mix into the main thread's facts. When the store is
//! not active for a person (migration did not validate) the same notes go to the legacy
//! `<user>.buildpro-<project>.md` file. Only **prose** is written: what the task did and what was
//! decided, never source code, diffs or command output.

use serde_json::{Value, json};

use crate::{
    AppState, memory,
    memstore::{
        self,
        model::{NewEntry, Source, SourceKind},
        store::AddOptions,
    },
};

/// The memory category project notes belong to.
pub const CATEGORY: &str = "project";
/// Most characters of background handed to an agent with a task.
const CONTEXT_CHARS: usize = 2_400;
const MAX_NOTE_CHARS: usize = 400;
const MAX_NOTES: usize = 40;

/// The scope (file) of one project's notes.
pub fn scope(project_id: &str) -> String {
    format!("buildpro-{}", project_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').take(60).collect::<String>())
}

struct Note {
    id: String,
    text: String,
    at: Option<i64>,
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A project's notes, oldest first.
fn notes(st: &AppState, user: &str, project_id: &str) -> Vec<Note> {
    let scope = scope(project_id);
    let found = memstore::with_active(st.learners.dir(), user, |t| {
        let now = t.now();
        let mut mine: Vec<_> = t.all_entries()?.into_iter().filter(|e| e.scope == scope && !e.is_hidden(now)).collect();
        mine.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        Ok(mine
            .into_iter()
            .map(|e| Note { id: e.id.clone(), text: one_line(e.body()), at: (e.created_at > 0).then_some(e.created_at) })
            .filter(|n| !n.text.is_empty())
            .collect::<Vec<_>>())
    });
    match found {
        Some(Ok(list)) => list,
        Some(Err(e)) => {
            eprintln!("buildpro: could not read project notes: {e}");
            Vec::new()
        }
        None => legacy_notes(st, user, &scope),
    }
}

/// The legacy file: one `- (date) text` bullet per note.
fn legacy_notes(st: &AppState, user: &str, scope: &str) -> Vec<Note> {
    let text = st.learners.read_scoped_memory(user, scope).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|l| l.starts_with('-'))
        .map(|l| l.trim_start_matches(['-', '*', '\u{2022}', ' ']).trim().to_string())
        .filter(|l| !l.is_empty())
        .map(|line| {
            let (at, text) = split_date(&line);
            Note { id: format!("mem_{}", &super::store::sha256_hex(&line)[..12]), text, at }
        })
        .collect()
}

/// Background for a task: what Chalk remembers about this project that bears on the request.
/// `None` when it remembers nothing.
pub fn context_for(st: &AppState, user: &str, project_id: &str, project_name: &str, instruction: &str) -> Option<String> {
    let all: Vec<String> = notes(st, user, project_id).into_iter().map(|n| n.text).collect();
    if all.is_empty() {
        return None;
    }
    let mut picked = memory::search(&all.join("\n"), instruction, 8);
    // The newest notes are usually the most relevant, so they always make it in.
    for line in all.iter().rev().take(4) {
        if !picked.contains(line) {
            picked.push(line.clone());
        }
    }
    let mut out = format!("What Chalk remembers about the project \"{project_name}\":\n");
    for line in picked {
        if out.chars().count() + line.chars().count() + 3 > CONTEXT_CHARS {
            break;
        }
        out.push_str("- ");
        out.push_str(&line);
        out.push('\n');
    }
    Some(out.trim_end().to_string())
}

/// The project's notes as the clients show them: `{ id, text, category, at? }`.
pub fn notes_for(st: &AppState, user: &str, project_id: &str) -> Vec<Value> {
    let all = notes(st, user, project_id);
    let skip = all.len().saturating_sub(MAX_NOTES);
    all.into_iter()
        .skip(skip)
        .map(|n| {
            let mut entry = json!({ "id": n.id, "text": n.text, "category": CATEGORY });
            if let Some(at) = n.at {
                entry["at"] = json!(at);
            }
            entry
        })
        .collect()
}

/// `(2026-12-05) text` -> the date as unix seconds (midday is close enough) and the text.
fn split_date(line: &str) -> (Option<i64>, String) {
    if let Some(rest) = line.strip_prefix('(') {
        if let Some((date, text)) = rest.split_once(')') {
            if let Some(d) = crate::learner::parse_date(date) {
                let at = d.and_hms_opt(12, 0, 0).map(|t| t.and_utc().timestamp());
                return (at, text.trim().to_string());
            }
        }
    }
    (None, line.to_string())
}

/// Prose only: the first sentences of `text`, no code blocks, no line breaks.
fn prose(text: &str) -> String {
    let cut = text.split("```").next().unwrap_or("");
    let flat: String = cut.split_whitespace().collect::<Vec<_>>().join(" ");
    let flat = super::sanitize::redact(&flat);
    if flat.chars().count() <= MAX_NOTE_CHARS {
        flat
    } else {
        let mut s: String = flat.chars().take(MAX_NOTE_CHARS - 1).collect();
        s.push('\u{2026}');
        s
    }
}

/// Remembers what a finished task did, as one line of prose.
pub fn note_finished(st: &AppState, user: &str, project_id: &str, text: &str) {
    let note = prose(text);
    if note.is_empty() {
        return;
    }
    let scope = scope(project_id);
    let written = memstore::with_active(st.learners.dir(), user, |t| {
        let entry = NewEntry::new(&scope, CATEGORY, "buildpro", &note, Source::new(SourceKind::Tool, &scope));
        t.add(entry, AddOptions { respect_tombstones: false, dedupe: true }).map(|_| ())
    });
    let result = match written {
        Some(r) => r,
        None => memory::append_scoped(&st.learners, user, &scope, "notes", &format!("({}) {note}", crate::learner::today_local())),
    };
    if let Err(e) = result {
        eprintln!("buildpro: could not save a project note: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_prose_only_and_short() {
        let n = prose("Added a price formatter.\n\n```rust\nfn secret() {}\n```\nand more");
        assert_eq!(n, "Added a price formatter.");
        assert!(prose(&"word ".repeat(500)).chars().count() <= MAX_NOTE_CHARS);
        assert!(!prose("-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----").contains("abc"));
    }

    #[test]
    fn dated_notes_keep_their_date() {
        let (at, text) = split_date("(2026-12-05) Prices are stored in cents.");
        assert_eq!(text, "Prices are stored in cents.");
        assert!(at.is_some_and(|t| t > 1_700_000_000));
        assert_eq!(split_date("no date").0, None);
    }

    #[test]
    fn scopes_cannot_escape_the_memory_directory() {
        assert_eq!(scope("prj_ab-1"), "buildpro-prj_ab-1");
        assert!(!scope("../../etc/passwd").contains('/'));
        assert!(!scope("../../etc/passwd").contains('.'));
    }
}
