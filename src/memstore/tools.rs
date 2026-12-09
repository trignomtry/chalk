//! The bodies of the memory tools (`remember`, `forget_memory`, `search_memory`,
//! `read_memory`, `promote_memory`). `life_tools.rs` wraps each in a one-line function so
//! usage metering can be added at a single call site. Every function returns `None` when the
//! store is not the source of truth for this person (the caller then uses the legacy path).
//!
//! Results always tell the model the same thing: memory is segmented by topic but fully
//! retrievable, and what is shown is the best matches, not everything.

use serde_json::Value;

use super::{
    access::{Corpus, Reader, ThreadInfo},
    corpus_in,
    interpret::RuleInterpreter,
    model::{
        CORE, EPISODIC, Entry, GENERAL, NewEntry, PROJECT, SHARED, SUBJECT, Source, SourceKind,
        Temporal, Visibility, WORKING, canon_category, norm_scope,
    },
    prompt::render_hits,
    retrieve::{Mode, Request, ScopeSel, retrieve},
    store::{AddKind, AddOptions, MemStore, PromoteTo},
    text, with_active_at,
};

pub struct ToolEnv<'a> {
    pub ms: MemStore,
    pub user: &'a str,
    /// `general` or a `th_…` id.
    pub thread_id: &'a str,
    /// A heartbeat or follow-up run: reads only main + shared and does not resurrect facts
    /// the person deleted.
    pub internal: bool,
    pub threads: &'a [ThreadInfo],
}

pub struct ToolOut {
    pub ok: bool,
    pub summary: String,
    pub model: String,
    /// Set when memory changed: a short line for the UI artifact.
    pub card: Option<String>,
}

impl ToolOut {
    fn ok(summary: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            ok: true,
            summary: summary.into(),
            model: model.into(),
            card: None,
        }
    }

    fn changed(summary: impl Into<String>, model: impl Into<String>, card: &str) -> Self {
        Self {
            ok: true,
            summary: summary.into(),
            model: model.into(),
            card: Some(card.to_string()),
        }
    }

    fn err(model: impl Into<String>) -> Self {
        let model = model.into();
        let first = model.lines().next().unwrap_or("Couldn't do that").trim();
        Self {
            ok: false,
            summary: text::truncate_chars(first, 150),
            model,
            card: None,
        }
    }
}

const NOTE: &str = "Memory is segmented by topic but fully stored and retrievable.";

impl ToolEnv<'_> {
    fn scope(&self) -> String {
        norm_scope(self.thread_id)
    }

    fn reader(&self) -> Reader {
        if self.internal {
            Reader::background()
        } else {
            Reader::for_thread(self.thread_id)
        }
    }

    fn io_err(e: std::io::Error) -> ToolOut {
        ToolOut::err(format!("Couldn't update memory: {e}"))
    }
}

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// An array of strings, or one comma/semicolon separated string.
fn list_arg(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(s)) => s
            .split([',', ';'])
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn section_mapping(section: &str) -> Option<(&'static str, &'static str)> {
    match section.trim().to_lowercase().as_str() {
        "about" | "profile" | "identity" | "person" => Some((CORE, "about")),
        "preferences" | "preference" | "style" => Some((CORE, "preferences")),
        "people" | "relationships" | "family" | "friends" => Some((CORE, "people")),
        "goals" | "goal" | "projects" | "project" | "work" => Some((WORKING, "goals")),
        "dates" | "date" | "birthday" => Some((EPISODIC, "dates")),
        "notes" | "note" => Some((EPISODIC, "notes")),
        _ => None,
    }
}

/// `(category, subcategory)` from the tool's arguments. `section` is the legacy argument.
pub fn classify(args: &Value, keywords: &[String]) -> (String, String) {
    let cat_arg = str_arg(args, "category");
    let sub_arg = {
        let s = str_arg(args, "subcategory");
        if s.is_empty() { str_arg(args, "subject") } else { s }
    };
    let section = section_mapping(str_arg(args, "section"));
    let category = if !cat_arg.is_empty() {
        canon_category(cat_arg)
    } else if let Some((c, _)) = section {
        c.to_string()
    } else {
        EPISODIC.to_string()
    };
    let default_sub: String = match section {
        Some((c, s)) if c == category => s.to_string(),
        _ => match category.as_str() {
            EPISODIC => "notes".to_string(),
            SUBJECT | PROJECT | WORKING => keywords
                .first()
                .map(|k| text::slug_path(k))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "general".to_string()),
            _ => "general".to_string(),
        },
    };
    let sub = text::slug_path(sub_arg);
    (category, if sub.is_empty() { default_sub } else { sub })
}

pub fn remember(env: &ToolEnv, args: &Value) -> Option<ToolOut> {
    let text_in: String = str_arg(args, "text").chars().take(2000).collect();
    if text_in.trim().is_empty() {
        return Some(ToolOut::err("There's nothing to remember."));
    }
    if crate::memory::is_calendar_like(&text_in) {
        return Some(ToolOut::err(
            "Don't store scheduled events, appointments, meetings, reminders or deadlines in memory. The calendar is the source of truth; use the calendar tools instead.",
        ));
    }
    let keywords = list_arg(args, "keywords");
    let (category, subcategory) = classify(args, &keywords);
    let scope = env.scope();
    let mut n = NewEntry::new(
        &scope,
        &category,
        &subcategory,
        &text_in,
        Source::new(SourceKind::Tool, &scope),
    );
    n.keywords = keywords;
    let title = str_arg(args, "title");
    if !title.is_empty() {
        n.title = Some(text::truncate_chars(title, 80));
    }
    if let Some(v) = Visibility::parse(str_arg(args, "visibility")) {
        n.visibility = v;
    }
    n.pinned = args.get("pinned").and_then(Value::as_bool);
    let days = args.get("expires_in_days").and_then(Value::as_i64).filter(|d| *d > 0);
    let temporary = args.get("temporary").and_then(Value::as_bool).unwrap_or(false);
    let opts = AddOptions {
        respect_tombstones: env.internal,
        dedupe: true,
    };
    let result = with_active_at(&env.ms, env.user, |t| {
        n.temporal = match (temporary, days) {
            (_, Some(d)) => Temporal::temporary_for_days(t.now(), d),
            (true, None) => Temporal::Temporary { expires_at: None },
            _ => Temporal::LongTerm,
        };
        t.add(n, opts)
    })?;
    Some(match result {
        Err(e) => ToolEnv::io_err(e),
        Ok(r) => {
            let where_ = format!("{category}/{subcategory}");
            let shared = r.scope == SHARED;
            let note = if shared {
                "Saved as shared memory: every thread can read it."
            } else if scope != GENERAL {
                "Saved in this thread's memory; promote_memory makes it available everywhere."
            } else {
                ""
            };
            match r.kind {
                AddKind::Created => ToolOut::changed(
                    "Saved to memory",
                    format!("Saved under {where_} (id {}): {text_in} {note} {NOTE}", r.id),
                    &text_in,
                ),
                AddKind::Upgraded => ToolOut::changed(
                    "Updated a memory",
                    format!("Refined the existing memory {} with the fuller wording: {text_in}", r.id),
                    &text_in,
                ),
                AddKind::Duplicate => ToolOut::ok(
                    "Already in memory",
                    format!("That is already remembered (id {}); I refreshed it and added any new keywords.", r.id),
                ),
                AddKind::Tombstoned => ToolOut::ok(
                    "Skipped (forgotten earlier)",
                    "The person earlier asked to forget this, so it was not saved again. Save it only if they restate it.",
                ),
                AddKind::Skipped => ToolOut::err("There's nothing to remember."),
            }
        }
    })
}

pub fn forget(env: &ToolEnv, args: &Value) -> Option<ToolOut> {
    let phrase = str_arg(args, "text");
    let id = str_arg(args, "id");
    if phrase.is_empty() && id.is_empty() {
        return Some(ToolOut::err("Tell me which memory to remove: a distinctive phrase, or its id."));
    }
    let reader = env.reader();
    if env.internal && !id.is_empty() {
        // background runs only act on main + shared
    }
    let own = env.scope();
    let needle = text::norm_fact(phrase);
    let result = with_active_at(&env.ms, env.user, |t| {
        let mut removed: Vec<String> = Vec::new();
        if !id.is_empty() {
            let corpus = Corpus {
                entries: t.all_entries()?,
                threads: env.threads.to_vec(),
            };
            let ok = corpus
                .entries
                .iter()
                .find(|e| e.id == id)
                .is_some_and(|e| {
                    !e.is_hidden(t.now()) && (reader.baseline(e) || reader.cross(e, &corpus))
                });
            if ok && t.delete(id, "tool")?.is_some() {
                removed.push(id.to_string());
            }
        }
        if !needle.is_empty() {
            for scope in [own.as_str(), SHARED] {
                removed.extend(t.delete_matching(scope, &needle, "tool")?);
            }
        }
        Ok(removed)
    })?;
    Some(match result {
        Err(e) => ToolEnv::io_err(e),
        Ok(r) if r.is_empty() => ToolOut::err(format!(
            "I couldn't find “{}” in memory. Try search_memory to see the exact wording.",
            if phrase.is_empty() { id } else { phrase }
        )),
        Ok(r) => ToolOut::changed(
            format!("Removed {} memory entr{}", r.len(), if r.len() == 1 { "y" } else { "ies" }),
            format!("Removed {} matching memory entr{}. They are gone for good.", r.len(), if r.len() == 1 { "y" } else { "ies" }),
            "Removed an outdated detail",
        ),
    })
}

fn describe_search(env: &ToolEnv, req: &Request, corpus: &Corpus, threads: &[String]) -> String {
    let own = if env.scope() == GENERAL {
        "main memory".to_string()
    } else {
        format!("the “{}” thread", corpus.label(&env.scope()))
    };
    match &req.scope {
        ScopeSel::This => {
            let mut s = format!("{own} + shared");
            if env.scope() != GENERAL {
                s.push_str(" + the core profile");
            }
            if !threads.is_empty() {
                s.push_str(&format!(" + topic threads: {}", threads.join(", ")));
            }
            s
        }
        ScopeSel::Shared => "shared memory".to_string(),
        ScopeSel::All => {
            if env.scope() == GENERAL {
                "everything readable: main memory, shared memory and other threads".to_string()
            } else {
                format!("{own} + shared + the core profile (a thread cannot read other threads)")
            }
        }
        ScopeSel::Thread(r) => format!("thread “{r}”"),
    }
}

pub fn search(env: &ToolEnv, args: &Value) -> Option<ToolOut> {
    let query = str_arg(args, "query");
    let mut cats = list_arg(args, "categories");
    cats.extend(list_arg(args, "category"));
    let mut subs = list_arg(args, "subcategories");
    subs.extend(list_arg(args, "subcategory"));
    if query.is_empty() && cats.is_empty() && subs.is_empty() {
        return Some(ToolOut::err(
            "What should I look for? Give a query, or a category/subcategory to list.",
        ));
    }
    let limit = args
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(8)
        .clamp(1, 25) as usize;
    let mut req = Request::new(query, Mode::Tool, limit);
    req.categories = cats;
    req.subcategories = subs;
    req.scope = ScopeSel::parse(str_arg(args, "scope"));
    req.deep = args.get("deep").and_then(Value::as_bool).unwrap_or(false);
    let reader = env.reader();
    let result = with_active_at(&env.ms, env.user, |t| {
        let corpus = corpus_in(t, env.threads)?;
        let r = retrieve(&corpus, &reader, &req, &RuleInterpreter, t.now());
        let ids: Vec<String> = r.hits.iter().map(|h| h.entry.id.clone()).collect();
        t.touch(&ids)?;
        Ok((corpus, r))
    })?;
    let (corpus, r) = match result {
        Ok(x) => x,
        Err(e) => return Some(ToolEnv::io_err(e)),
    };
    if let Some(reason) = &r.denied {
        return Some(ToolOut::err(reason.clone()));
    }
    let searched = describe_search(env, &req, &corpus, &r.threads);
    let label = if query.is_empty() { "listing".to_string() } else { format!("“{query}”") };
    if r.hits.is_empty() {
        return Some(ToolOut::ok(
            "No matching memory",
            format!(
                "Nothing matched {label} in {searched}{}. {NOTE} Nothing was deleted: try different words, `deep: true`, scope \"all\", or a category filter; if it is still not found, ask the person instead of guessing.",
                if r.second_pass { " (a second, wider pass was tried too)" } else { "" },
            ),
        ));
    }
    let (lines, shown) = render_hits(&corpus, &r.hits, 3600, 320, true);
    let more = r.hits.len() - shown.len() + r.omitted;
    let mut out = format!(
        "Memory search {label}: {} result{}{}. {NOTE} Only the best matches are shown.",
        shown.len(),
        if shown.len() == 1 { "" } else { "s" },
        if r.second_pass { " (first pass was weak, so the search was widened)" } else { "" },
    );
    if more > 0 {
        out.push_str(&format!(
            " {more} more matched but are not shown: repeat with `deep: true`, a narrower query, categories/subcategories, or another scope to see them."
        ));
    }
    out.push('\n');
    for (i, l) in lines.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", i + 1, l.trim_start_matches("- ")));
    }
    out.push_str(&format!("Searched: {searched}."));
    Some(ToolOut::ok(
        format!("{} memory match{}", shown.len(), if shown.len() == 1 { "" } else { "es" }),
        out,
    ))
}

fn full_entry(corpus: &Corpus, e: &Entry) -> String {
    let mut s = format!(
        "[{} · {} · {}] {}",
        e.id,
        e.node(),
        corpus.label(&e.scope),
        e.body().split_whitespace().collect::<Vec<_>>().join(" ")
    );
    if !e.keywords.is_empty() {
        s.push_str(&format!("\n   keywords: {}", e.keywords.join(", ")));
    }
    if !e.refs.is_empty() {
        s.push_str(&format!("\n   related: {}", e.refs.join(", ")));
    }
    s
}

pub fn read(env: &ToolEnv, args: &Value) -> Option<ToolOut> {
    let mut ids = list_arg(args, "ids");
    ids.extend(list_arg(args, "id"));
    let mut subs = list_arg(args, "subcategory");
    subs.extend(list_arg(args, "subcategories"));
    let mut cats = list_arg(args, "category");
    cats.extend(list_arg(args, "categories"));
    if ids.is_empty() && subs.is_empty() && cats.is_empty() {
        return Some(ToolOut::err("Give the id of an entry, or a category/subcategory to read."));
    }
    let reader = env.reader();
    let scope = ScopeSel::parse(str_arg(args, "scope"));
    let result = with_active_at(&env.ms, env.user, |t| {
        let corpus = corpus_in(t, env.threads)?;
        let now = t.now();
        let mut lines: Vec<String> = Vec::new();
        let mut shown: Vec<String> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        for id in &ids {
            match corpus.entries.iter().find(|e| e.id == *id) {
                Some(e) if !e.is_hidden(now) && reader.may_read(e, &corpus) => {
                    lines.push(full_entry(&corpus, e));
                    shown.push(e.id.clone());
                }
                _ => missing.push(id.clone()),
            }
        }
        if !subs.is_empty() || !cats.is_empty() {
            let mut req = Request::new("", Mode::Tool, 15);
            req.categories = cats.clone();
            req.subcategories = subs.clone();
            req.scope = scope.clone();
            let r = retrieve(&corpus, &reader, &req, &RuleInterpreter, now);
            for h in &r.hits {
                if !shown.contains(&h.entry.id) {
                    lines.push(full_entry(&corpus, &h.entry));
                    shown.push(h.entry.id.clone());
                }
            }
            if r.omitted > 0 {
                lines.push(format!("(+{} more entries in this topic: narrow the subcategory or search)", r.omitted));
            }
        }
        t.touch(&shown)?;
        Ok((lines, missing))
    })?;
    Some(match result {
        Err(e) => ToolEnv::io_err(e),
        Ok((lines, missing)) => {
            if lines.is_empty() {
                return Some(ToolOut::err(format!(
                    "Nothing readable for that{}. Use search_memory to find the right id.",
                    if missing.is_empty() { String::new() } else { format!(" (not found or not readable: {})", missing.join(", ")) }
                )));
            }
            let mut out = text::truncate_chars(&lines.join("\n"), 6000);
            if !missing.is_empty() {
                out.push_str(&format!("\nNot found or not readable: {}.", missing.join(", ")));
            }
            ToolOut::ok(format!("Read {} memory entr{}", lines.len(), if lines.len() == 1 { "y" } else { "ies" }), out)
        }
    })
}

pub fn promote(env: &ToolEnv, args: &Value) -> Option<ToolOut> {
    let id = str_arg(args, "id");
    if id.is_empty() {
        return Some(ToolOut::err("Give the id of the memory to promote (from search_memory)."));
    }
    let to_arg = str_arg(args, "to");
    let to = if to_arg.is_empty() {
        PromoteTo::Shared
    } else {
        match PromoteTo::parse(to_arg) {
            Some(t) => t,
            None => {
                return Some(ToolOut::err("`to` must be \"shared\" (every thread), \"core\" (shared core profile) or \"general\" (main thread)."));
            }
        }
    };
    if env.internal {
        return Some(ToolOut::err("Promoting memory is only done in a live chat."));
    }
    let reader = env.reader();
    let own = env.scope();
    let result = with_active_at(&env.ms, env.user, |t| {
        let corpus = corpus_in(t, env.threads)?;
        let now = t.now();
        let Some(e) = corpus.entries.iter().find(|e| e.id == id) else {
            return Ok(Err("No memory with that id.".to_string()));
        };
        if e.is_hidden(now) || !reader.may_read(e, &corpus) {
            return Ok(Err("No memory with that id.".to_string()));
        }
        // A thread promotes its own facts; the main thread may promote anything it can read.
        if !reader.is_main() && e.scope != own {
            return Ok(Err("A thread can only promote its own memory.".to_string()));
        }
        if e.visibility == Visibility::Sealed && e.scope != own {
            return Ok(Err("That memory is sealed to its own thread.".to_string()));
        }
        if to == PromoteTo::General && !reader.is_main() {
            return Ok(Err("Only the main thread can pull a fact into main memory.".to_string()));
        }
        Ok(Ok(t.promote(id, to)?))
    })?;
    Some(match result {
        Err(e) => ToolEnv::io_err(e),
        Ok(Err(msg)) => ToolOut::err(msg),
        Ok(Ok(None)) => ToolOut::err("No memory with that id."),
        Ok(Ok(Some((entry, moved)))) => {
            let where_ = if moved {
                format!("{} (now {}{})", entry.node(), if entry.scope == SHARED { "shared with every thread" } else { "in main memory" }, if entry.category == CORE { ", core profile" } else { "" })
            } else {
                "unchanged: the same fact is already there, so I linked them instead of copying".to_string()
            };
            ToolOut::changed(
                "Promoted a memory",
                format!("Promoted {} — {where_}. It was moved, not copied.", entry.id),
                &entry.gist(80),
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memstore::migrate;
    use serde_json::json;

    fn tmp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chalk-tools-{name}-{}-{}",
            std::process::id(),
            crate::learner::new_id("t")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn env<'a>(dir: &std::path::Path, thread: &'a str, threads: &'a [ThreadInfo]) -> ToolEnv<'a> {
        ToolEnv {
            ms: MemStore::new(dir),
            user: "sam",
            thread_id: thread,
            internal: false,
            threads,
        }
    }

    #[test]
    fn remember_search_read_promote_forget_work_end_to_end() {
        let dir = tmp("e2e");
        let threads = vec![ThreadInfo { id: "th_chem".into(), title: "Chemistry tutor".into(), purpose: "AP chemistry".into(), archived: false }];
        let main = env(&dir, "general", &threads);
        let chem = env(&dir, "th_chem", &threads);

        let r = remember(&main, &json!({"text": "Shopping for a used hybrid around $15k.", "category": "working", "subcategory": "car-shopping", "keywords": ["car", "hybrid", "budget"]})).unwrap();
        assert!(r.ok && r.model.contains("working/car-shopping") && r.model.contains("fully stored"), "{}", r.model);
        let again = remember(&main, &json!({"text": "shopping for a used hybrid around $15k"})).unwrap();
        assert!(again.model.contains("already remembered"));
        let r = remember(&main, &json!({"text": "Dentist appointment tomorrow at 2pm."})).unwrap();
        assert!(!r.ok, "calendar items are refused");

        let r = remember(&chem, &json!({"text": "Scored 62% on the stoichiometry quiz.", "category": "subject", "subcategory": "chemistry/unit-3", "keywords": "chemistry, quiz"})).unwrap();
        assert!(r.ok && r.model.contains("this thread"), "{}", r.model);
        let id = r.model.split("id ").nth(1).unwrap().split(')').next().unwrap().to_string();

        // The main thread's search finds main facts; the thread's facts need the right scope.
        let s = search(&main, &json!({"query": "car hybrid"})).unwrap();
        assert!(s.ok && s.model.contains("used hybrid") && s.model.contains("Only the best matches"), "{}", s.model);
        let s = search(&main, &json!({"query": "stoichiometry quiz", "scope": "thread:Chemistry"})).unwrap();
        assert!(s.model.contains("62%"), "{}", s.model);
        let s = search(&chem, &json!({"query": "car hybrid", "scope": "all"})).unwrap();
        assert!(!s.model.contains("used hybrid"), "a thread cannot read main memory: {}", s.model);
        let s = search(&chem, &json!({"query": "x", "scope": "thread:Other"})).unwrap();
        assert!(!s.ok);

        let rd = read(&main, &json!({"id": id})).unwrap();
        assert!(rd.ok && rd.model.contains("62%") && rd.model.contains("keywords:"), "{}", rd.model);
        let rd = read(&main, &json!({"subcategory": "car-shopping"})).unwrap();
        assert!(rd.model.contains("used hybrid"));

        // Promote the thread fact: it becomes shared, visible in main, still exactly one entry.
        let p = promote(&chem, &json!({"id": id, "to": "shared"})).unwrap();
        assert!(p.ok && p.model.contains("moved, not copied"), "{}", p.model);
        let s = search(&main, &json!({"query": "stoichiometry quiz"})).unwrap();
        assert!(s.model.contains("62%"), "{}", s.model);
        let count = main
            .ms
            .txn("sam", |t| Ok(t.all_entries()?.iter().filter(|e| e.text.contains("62%")).count()))
            .unwrap();
        assert_eq!(count, 1);

        // Forget by phrase and by id.
        let f = forget(&main, &json!({"text": "used hybrid"})).unwrap();
        assert!(f.ok);
        let s = search(&main, &json!({"query": "car hybrid"})).unwrap();
        assert!(s.model.contains("Nothing matched"), "{}", s.model);
        let f = forget(&main, &json!({"id": id})).unwrap();
        assert!(f.ok);
        let f = forget(&main, &json!({"text": "never existed"})).unwrap();
        assert!(!f.ok);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn internal_runs_do_not_resurrect_forgotten_facts_and_read_only_main() {
        let dir = tmp("internal");
        let threads: Vec<ThreadInfo> = vec![];
        let main = env(&dir, "general", &threads);
        remember(&main, &json!({"text": "Sam is allergic to peanuts.", "category": "core", "subcategory": "about"})).unwrap();
        forget(&main, &json!({"text": "allergic to peanuts"})).unwrap();
        let mut bg = env(&dir, "general", &threads);
        bg.internal = true;
        let r = remember(&bg, &json!({"text": "Sam is allergic to peanuts.", "category": "core", "subcategory": "about"})).unwrap();
        assert!(r.model.contains("forget"), "{}", r.model);
        // The person restating it in chat saves it again.
        let r = remember(&main, &json!({"text": "Sam is allergic to peanuts.", "category": "core", "subcategory": "about"})).unwrap();
        assert!(r.model.contains("Saved under"));
        let _ = migrate::read_manifest; // keep the module linked in this test build
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn classification_maps_legacy_sections_and_defaults() {
        let (c, s) = classify(&json!({"text": "x", "section": "preferences"}), &[]);
        assert_eq!((c.as_str(), s.as_str()), ("core", "preferences"));
        let (c, s) = classify(&json!({"text": "x", "category": "subject", "subject": "Spanish Verbs"}), &[]);
        assert_eq!((c.as_str(), s.as_str()), ("subject", "spanish-verbs"));
        let (c, s) = classify(&json!({"text": "x", "category": "project"}), &["rust".to_string()]);
        assert_eq!((c.as_str(), s.as_str()), ("project", "rust"));
        let (c, s) = classify(&json!({"text": "x"}), &[]);
        assert_eq!((c.as_str(), s.as_str()), ("episodic", "notes"));
    }
}
