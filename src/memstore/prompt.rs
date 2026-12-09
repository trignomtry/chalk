//! What goes into a prompt: the compact index, a small always-on core profile, a little recent
//! context and the entries auto-retrieved for the current message. About 3-4k characters in
//! total, however much memory there is. Everything else stays stored and is one
//! `search_memory` call away.

use std::collections::HashSet;

use super::{
    access::{Corpus, Reader, ReaderKind},
    index::{Node, ThreadLine, build_nodes, render_compact},
    interpret::RuleInterpreter,
    model::{Entry, GENERAL, SHARED, Visibility},
    retrieve::{Hit, HitKind, Mode, Request, Retrieval, core_profile, recent_context, retrieve},
    text,
};

pub const INDEX_BUDGET: usize = 1400;
pub const PROFILE_BUDGET: usize = 800;
pub const RECENT_BUDGET: usize = 450;
pub const RELEVANT_BUDGET: usize = 1800;
const PROMPT_LIMIT: usize = 7;
const PROMPT_ENTRY_CHARS: usize = 260;

#[derive(Clone, Debug, Default)]
pub struct PromptMemory {
    pub text: String,
    /// Entries that were actually placed in the prompt (to record their use).
    pub entry_ids: Vec<String>,
    pub retrieval: Option<Retrieval>,
}

/// Index lines for the reader: its own scope, the shared/core nodes it may read, and (main
/// thread) a line per sub-thread.
pub fn index_for(corpus: &Corpus, reader: &Reader, now: i64, budget: usize) -> String {
    let own_scope = reader.own_scope();
    let live = |e: &&Entry| !e.is_hidden(now);
    let own: Vec<&Entry> = match own_scope {
        Some(s) => corpus
            .entries
            .iter()
            .filter(live)
            .filter(|e| e.scope == s && reader.baseline(e))
            .collect(),
        None => corpus
            .entries
            .iter()
            .filter(live)
            .filter(|e| e.scope == GENERAL && reader.baseline(e))
            .collect(),
    };
    let own_label = own_scope.unwrap_or(GENERAL);
    let own_nodes: Vec<Node> = build_nodes(own_label, own.iter().copied(), now);
    let shared_entries: Vec<&Entry> = corpus
        .entries
        .iter()
        .filter(live)
        .filter(|e| {
            reader.baseline(e)
                && (e.scope == SHARED || e.visibility == Visibility::Shared || (e.scope == GENERAL && own_scope != Some(GENERAL) && own_scope.is_some()))
        })
        .collect();
    let shared_nodes = build_nodes(SHARED, shared_entries.iter().copied(), now);
    let mut threads: Vec<ThreadLine> = Vec::new();
    if reader.kind == ReaderKind::Main {
        for info in corpus.threads.iter().filter(|t| !t.archived) {
            let es: Vec<&Entry> = corpus
                .entries
                .iter()
                .filter(live)
                .filter(|e| e.scope == info.id && e.visibility == Visibility::Thread)
                .collect();
            if es.is_empty() {
                continue;
            }
            let mut nodes = build_nodes(&info.id, es.iter().copied(), now);
            nodes.sort_by(|a, b| b.count.cmp(&a.count).then(b.updated_at.cmp(&a.updated_at)));
            let mut keywords: Vec<String> = Vec::new();
            for n in nodes.iter().take(2) {
                for k in &n.keywords {
                    if !keywords.contains(k) {
                        keywords.push(k.clone());
                    }
                }
            }
            threads.push(ThreadLine {
                title: if info.title.is_empty() { info.id.clone() } else { info.title.clone() },
                scope: info.id.clone(),
                count: es.len() as u32,
                top: nodes
                    .iter()
                    .filter(|n| !n.subcategory.is_empty())
                    .take(3)
                    .map(|n| n.subcategory.clone())
                    .collect(),
                keywords,
            });
        }
    }
    let rendered = render_compact(&own_nodes, true, &shared_nodes, &threads, budget);
    if rendered.trim().is_empty() {
        "(nothing stored yet)".to_string()
    } else {
        rendered
    }
}

fn entry_line(e: &Entry, extra: &str, max_chars: usize) -> String {
    let body: String = e.body().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s = format!(
        "- [{} · {}] {}",
        e.id,
        e.node(),
        text::truncate_chars(&body, max_chars)
    );
    if !extra.is_empty() {
        s.push_str(&format!(" ({extra})"));
    }
    s
}

/// Lines for retrieved hits, cut to a character budget. Returns the lines, how many hits were
/// shown and the ids shown.
pub fn render_hits(
    corpus: &Corpus,
    hits: &[Hit],
    budget: usize,
    per_entry: usize,
    with_why: bool,
) -> (Vec<String>, Vec<String>) {
    let mut lines = Vec::new();
    let mut ids = Vec::new();
    let mut used = 0usize;
    for h in hits {
        let extra = match h.kind {
            HitKind::Related => h.why.clone(),
            HitKind::ThreadTopic => format!("from the “{}” thread", corpus.label(&h.entry.scope)),
            _ if with_why => h.why.clone(),
            _ => String::new(),
        };
        let line = entry_line(&h.entry, &extra, per_entry);
        let len = line.chars().count() + 1;
        if used + len > budget && !lines.is_empty() {
            break;
        }
        used += len;
        lines.push(line);
        ids.push(h.entry.id.clone());
    }
    (lines, ids)
}

const HEADER: &str = "MEMORY — Chalk's long-term memory is segmented by topic (category/subcategory) and fully stored: nothing is deleted when it is not shown here. Below are an index of what exists, the always-on core profile, and the entries retrieved for this message. Anything else, or anything that looks incomplete, is one `search_memory` call away.";

const NO_TOOLS_HEADER: &str = "MEMORY — the person's long-term memory, segmented by topic (category/subcategory). Below: an index of what exists, the always-on core profile and the entries relevant to this task. More is stored than is shown.";

const HOW_TO: &str = "USING MEMORY: If something the person refers to is not above, call `search_memory` before asking them to repeat it (add `deep: true` to widen the search, or filter by `categories`, `subcategories` or `scope`). Use `read_memory` for an entry's full text. Save new durable facts with `remember` — give a category (core, subject, episodic, working, project, or your own), a subcategory and a few keywords — and never save calendar items.";

fn thread_note(reader: &Reader, corpus: &Corpus) -> String {
    match &reader.kind {
        ReaderKind::Thread(t) => format!(
            "\nThis is the sub-thread “{}”: it has its own memory. Facts you save here stay in this thread unless you promote them with `promote_memory` (or save with visibility \"shared\") because they matter everywhere. You can read shared memory and the person's core profile, not other threads.",
            corpus.label(t)
        ),
        ReaderKind::Main => "\nThis is the main conversation. Sub-threads keep their own memory; you can search it on demand with `search_memory` (scope \"all\" or \"thread:<title>\"), and it is included automatically when the request is clearly about that thread's subject.".to_string(),
        ReaderKind::Background => String::new(),
    }
}

/// The memory block for one chat turn.
pub fn chat_block(corpus: &Corpus, reader: &Reader, user_message: &str, now: i64) -> PromptMemory {
    let (profile, skipped) = core_profile(corpus, reader, PROFILE_BUDGET, now);
    let req = Request::new(user_message, Mode::Prompt, PROMPT_LIMIT);
    let r = retrieve(corpus, reader, &req, &RuleInterpreter, now);
    build(corpus, reader, profile, skipped, r, now, true)
}

/// The memory block for a heartbeat, follow-up or briefing: main + shared only, retrieval
/// driven by what the run is about.
pub fn background_block(corpus: &Corpus, focus: &str, now: i64, tools: bool) -> PromptMemory {
    let reader = Reader::background();
    let (profile, skipped) = core_profile(corpus, &reader, PROFILE_BUDGET, now);
    let focus: String = focus.chars().take(1500).collect();
    let req = Request::new(&focus, Mode::Prompt, PROMPT_LIMIT + 2);
    let r = retrieve(corpus, &reader, &req, &RuleInterpreter, now);
    let mut p = build(corpus, &reader, profile, skipped, r, now, false);
    if !tools {
        // A briefing has no tools: drop the instructions about them.
        if let Some(i) = p.text.find("\n\nUSING MEMORY:") {
            p.text.truncate(i);
        }
        p.text = p.text.replacen(HEADER, NO_TOOLS_HEADER, 1);
    }
    p
}

fn build(
    corpus: &Corpus,
    reader: &Reader,
    profile: Vec<Entry>,
    profile_skipped: usize,
    r: Retrieval,
    now: i64,
    live_chat: bool,
) -> PromptMemory {
    let mut ids: Vec<String> = Vec::new();
    let mut s = String::new();
    s.push_str(HEADER);
    s.push_str(&thread_note(reader, corpus));
    s.push_str("\n\nINDEX — what exists:\n");
    s.push_str(&index_for(corpus, reader, now, INDEX_BUDGET));
    s.push('\n');

    let profile_ids: HashSet<String> = profile.iter().map(|e| e.id.clone()).collect();
    if !profile.is_empty() {
        s.push_str("\nCORE PROFILE — always on:\n");
        for e in &profile {
            s.push_str(&entry_line(e, "", 200));
            s.push('\n');
        }
        if profile_skipped > 0 {
            s.push_str(&format!(
                "(+{profile_skipped} more core facts: search_memory)\n"
            ));
        }
    }

    let hits: Vec<Hit> = r
        .hits
        .iter()
        .filter(|h| !profile_ids.contains(&h.entry.id))
        .cloned()
        .collect();
    let hit_ids: HashSet<String> = hits.iter().map(|h| h.entry.id.clone()).collect();
    if live_chat {
        let recent: Vec<Entry> = recent_context(corpus, reader, 2, now)
            .into_iter()
            .filter(|e| !profile_ids.contains(&e.id) && !hit_ids.contains(&e.id))
            .collect();
        if !recent.is_empty() {
            s.push_str("\nRECENT CONTEXT (from earlier in this conversation):\n");
            let mut used = 0usize;
            for e in recent {
                let line = entry_line(&e, "", 220);
                used += line.chars().count();
                if used > RECENT_BUDGET {
                    break;
                }
                s.push_str(&line);
                s.push('\n');
            }
        }
    }
    if !hits.is_empty() {
        s.push_str(if live_chat {
            "\nRELEVANT TO THIS MESSAGE (retrieved automatically):\n"
        } else {
            "\nRELEVANT TO THIS RUN (retrieved automatically):\n"
        });
        let (lines, shown) = render_hits(corpus, &hits, RELEVANT_BUDGET, PROMPT_ENTRY_CHARS, false);
        for l in &lines {
            s.push_str(l);
            s.push('\n');
        }
        let left = hits.len() - shown.len() + r.omitted;
        if left > 0 {
            s.push_str(&format!(
                "(+{left} more related entries are stored: search_memory with a narrower query or deep: true shows them)\n"
            ));
        }
        ids.extend(shown);
    } else if !live_chat {
        // nothing relevant: the index and profile above are the context
    }
    s.push('\n');
    s.push_str(HOW_TO);
    PromptMemory {
        text: s,
        entry_ids: ids,
        retrieval: Some(r),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memstore::scenario_tests::{NOW, corpus};

    /// The prompt without its index block: what was actually loaded.
    fn loaded_part(text: &str) -> String {
        text.split("\n\n")
            .filter(|section| !section.starts_with("INDEX"))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    #[test]
    fn the_prompt_for_a_focused_message_is_small_and_on_topic() {
        let c = corpus();
        let p = chat_block(&c, &Reader::main(), "I'm shopping for a car, what should I look at?", NOW);
        let t = &p.text;
        assert!(t.contains("Shopping for a used hybrid"), "{t}");
        assert!(t.contains("Monthly transportation budget") && t.contains("Commutes 40 miles"), "cross-category context: {t}");
        assert!(t.contains("Preferred name: Sam"), "core profile is always on: {t}");
        let loaded = loaded_part(t);
        for word in ["stoichiometry", "axum", "cargo", "preterite", "Venue", "midterm", "Rust", "quiz"] {
            assert!(!loaded.contains(word), "{word} must not be loaded for a car question:\n{loaded}");
        }
        // The index names the other topics (so the model knows they exist) without their facts.
        assert!(t.contains("project (2)") && t.contains("chalk-server"), "{t}");
        assert!(t.contains("Chemistry tutor"), "the main thread's index lists sub-threads: {t}");
        let index = t.split("\n\n").find(|x| x.starts_with("INDEX")).unwrap_or("");
        for fact in ["62%", "Hyundai", "written in Rust", "preterite versus", "$15k"] {
            assert!(!index.contains(fact), "index must not carry facts: {fact}\n{index}");
        }
        assert!(t.chars().count() < 4600, "budgeted: {}", t.chars().count());
        assert_eq!(c.entries.len(), 18, "retrieval never deletes anything");
        // The whole prompt grows with the topic asked about, not with the size of memory.
        let chem = chat_block(&c, &Reader::main(), "how prepared am I for my chemistry exam?", NOW);
        assert!(chem.text.chars().count() < 4600);
    }

    #[test]
    fn the_prompt_surfaces_sub_thread_progress_for_a_matching_request() {
        let c = corpus();
        let p = chat_block(&c, &Reader::main(), "how prepared am I for my chemistry exam?", NOW);
        assert!(p.text.contains("62% on the unit 3 stoichiometry quiz"), "{}", p.text);
        assert!(p.text.contains("Struggles with mole conversions"), "{}", p.text);
        assert!(!p.text.contains("embarrassed"), "sealed stays sealed");
        assert!(!p.text.contains("preterite"));
        assert!(p.text.contains("from the “Chemistry tutor” thread") || p.text.contains("th_chem") || p.text.contains("chemistry/unit-3"));
    }

    #[test]
    fn a_sub_thread_prompt_has_its_own_memory_and_no_other_threads() {
        let c = corpus();
        let p = chat_block(&c, &Reader::for_thread("th_chem"), "remind me what I scored on the quizzes", NOW);
        assert!(p.text.contains("62% on the unit 3"), "{}", p.text);
        for word in ["preterite", "Toyota", "axum"] {
            assert!(!p.text.contains(word), "{word} leaked into a sub-thread prompt");
        }
        assert!(p.text.contains("This is the sub-thread"));
        assert!(!p.text.contains("Spanish practice"), "other threads are not even listed");
        assert!(p.text.contains("Preferred name: Sam"), "core profile is visible in threads");
    }

    #[test]
    fn background_prompts_read_only_main_and_shared() {
        let c = corpus();
        let p = background_block(&c, "chemistry quiz stoichiometry spanish grammar sister Ana", NOW, true);
        for word in ["62% on the unit 3", "preterite", "embarrassed", "Chemistry tutor"] {
            assert!(!p.text.contains(word), "{word} leaked into a background prompt:\n{}", p.text);
        }
        assert!(p.text.contains("Sister is named Ana"));
    }
}
