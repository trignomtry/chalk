//! End-to-end retrieval scenarios over one realistic fixture. No disk, no network, no model.

use super::{
    access::{Corpus, Reader, ThreadInfo},
    index::{build_nodes, render_compact},
    interpret::RuleInterpreter,
    model::*,
    retrieve::{HitKind, Mode, Request, Retrieval, ScopeSel, core_profile, retrieve},
    text,
};

pub const NOW: i64 = 1_800_000_000;

pub struct Fx {
    pub entries: Vec<Entry>,
}

impl Fx {
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        id: &str,
        scope: &str,
        cat: &str,
        sub: &str,
        text_in: &str,
        kws: &[&str],
        vis: Visibility,
        pinned: bool,
    ) {
        let supplied: Vec<String> = kws.iter().map(|s| s.to_string()).collect();
        self.entries.push(Entry {
            id: id.into(),
            scope: scope.into(),
            category: cat.into(),
            subcategory: sub.into(),
            title: None,
            text: text_in.into(),
            summary: None,
            keywords: merge_keywords(&supplied, text::extract_keywords(text_in, 8), 12),
            source: Source::new(SourceKind::Tool, scope),
            created_at: NOW - 86_400 * 3,
            updated_at: NOW - 86_400 * 3,
            last_used_at: 0,
            use_count: 0,
            temporal: Temporal::LongTerm,
            visibility: vis,
            refs: vec![],
            pinned,
            migrated_from: None,
            status: Status::Active,
            archived_reason: None,
            origin_scope: if scope.starts_with("th_") { Some(scope.into()) } else { None },
            model_keywords: merge_keywords(&supplied, vec![], 12),
        });
    }
}

pub fn corpus() -> Corpus {
    use Visibility::*;
    let mut f = Fx { entries: vec![] };
    f.add("about1", "general", "core", "about", "Preferred name: Sam", &[], Thread, true);
    f.add("about2", "general", "core", "about", "Lives in Chicago and works as a nurse.", &["chicago", "nurse"], Thread, true);
    f.add("pref1", "general", "core", "preferences", "Prefers short answers.", &["style"], Thread, true);
    f.add("budget", "general", "core", "finance", "Monthly transportation budget is $400 at most.", &["budget", "money", "transportation"], Thread, false);
    f.add("commute", "general", "core", "commute", "Commutes 40 miles round trip on the highway every workday.", &["commute", "highway", "driving"], Thread, false);
    f.add("car1", "general", "working", "car-shopping", "Shopping for a used hybrid around $15k with adaptive cruise control.", &["car", "hybrid", "budget", "commute", "shopping"], Thread, false);
    f.add("car2", "general", "working", "car-shopping", "Top priority is a 2023 Toyota Prius or Hyundai Elantra Hybrid.", &["car", "prius", "elantra"], Thread, false);
    f.add("goal1", "general", "working", "goals", "Ship the Chalk v2 release by spring.", &["chalk", "release"], Thread, false);
    f.add("code1", "general", "project", "chalk-server", "The Chalk server is written in Rust with axum; tests run with cargo test.", &["rust", "axum", "cargo", "server"], Thread, false);
    f.add("code2", "general", "project", "chalk-server", "Prefers small commits pushed straight to main.", &["git", "commits"], Thread, false);
    f.add("chem0", "general", "subject", "chemistry", "Chemistry final covers stoichiometry and equilibrium.", &["chemistry", "final"], Thread, false);
    f.add("gym", "general", "episodic", "notes", "Decided to skip the gym membership and run outdoors instead.", &["gym", "running"], Thread, false);
    f.add("tq1", "th_chem", "subject", "chemistry/unit-3", "Scored 62% on the unit 3 stoichiometry quiz; limiting reagent problems were the weak spot.", &["chemistry", "quiz", "stoichiometry"], Thread, false);
    f.add("tq2", "th_chem", "subject", "chemistry/unit-2", "Scored 88% on the unit 2 atomic structure quiz.", &["chemistry", "quiz"], Thread, false);
    f.add("tq3", "th_chem", "episodic", "progress", "Struggles with mole conversions; practiced twice this week.", &["moles", "practice"], Thread, false);
    f.add("tsecret", "th_chem", "episodic", "progress", "Secret: embarrassed about failing the first midterm.", &["midterm"], Sealed, false);
    f.add("sp1", "th_span", "subject", "spanish", "Learned the preterite versus imperfect distinction.", &["spanish", "grammar"], Thread, false);
    f.add("ana", "shared", "core", "people", "Sister is named Ana and lives in Denver.", &["sister", "ana", "denver"], Shared, false);
    Corpus {
        entries: f.entries,
        threads: vec![
            ThreadInfo {
                id: "th_chem".into(),
                title: "Chemistry tutor".into(),
                purpose: "Help me prepare for the AP chemistry exam".into(),
                archived: false,
            },
            ThreadInfo {
                id: "th_span".into(),
                title: "Spanish practice".into(),
                purpose: "Conversation practice and grammar drills".into(),
                archived: false,
            },
            ThreadInfo {
                id: "th_old".into(),
                title: "Old wedding plans".into(),
                purpose: "Planning the wedding".into(),
                archived: true,
            },
        ],
    }
}

pub fn run(c: &Corpus, reader: &Reader, q: &str, mode: Mode, limit: usize) -> Retrieval {
    retrieve(c, reader, &Request::new(q, mode, limit), &RuleInterpreter, NOW)
}

pub fn ids(r: &Retrieval) -> Vec<&str> {
    r.hits.iter().map(|h| h.entry.id.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_focused_query_does_not_load_unrelated_categories() {
        let c = corpus();
        let r = run(&c, &Reader::main(), "I'm shopping for a car, what should I look at?", Mode::Prompt, 8);
        let got = ids(&r);
        assert!(got.contains(&"car1") && got.contains(&"car2"), "{got:?}");
        for forbidden in ["code1", "code2", "chem0", "tq1", "tq2", "tq3", "sp1", "goal1", "gym", "tsecret"] {
            assert!(!got.contains(&forbidden), "{forbidden} must not be loaded for a car query: {got:?}");
        }
        assert!(got.len() <= 6, "a focused query stays small: {got:?}");
        // Nothing from Chemistry, coding or Spanish may appear even in the rendered text.
        let blob: String = r.hits.iter().map(|h| h.entry.text.clone()).collect::<Vec<_>>().join(" ");
        for word in ["stoichiometry", "axum", "preterite", "cargo"] {
            assert!(!blob.contains(word), "{word} leaked into the results");
        }
    }

    #[test]
    fn cross_category_context_pulls_budget_and_commute_facts() {
        let c = corpus();
        let r = run(&c, &Reader::main(), "I'm shopping for a car, what should I look at?", Mode::Prompt, 8);
        let got = ids(&r);
        assert!(got.contains(&"budget"), "budget fact from core: {got:?}");
        assert!(got.contains(&"commute"), "commute fact from core: {got:?}");
        let related: Vec<&str> = r
            .hits
            .iter()
            .filter(|h| h.kind == HitKind::Related)
            .map(|h| h.entry.id.as_str())
            .collect();
        assert!(!related.is_empty(), "they arrive as related context: {:?}", r.hits.iter().map(|h| (&h.entry.id, h.kind, &h.why)).collect::<Vec<_>>());
        assert!(r.hits.iter().any(|h| h.kind == HitKind::Related && h.why.contains("related to")));
    }

    #[test]
    fn a_multi_area_request_returns_from_several_categories() {
        let c = corpus();
        let r = run(
            &c,
            &Reader::main(),
            "help me plan my chemistry exam study and also which car to buy",
            Mode::Prompt,
            8,
        );
        let got = ids(&r);
        let cats: std::collections::HashSet<&str> = r.hits.iter().map(|h| h.entry.category.as_str()).collect();
        assert!(got.contains(&"car1"), "{got:?}");
        assert!(got.iter().any(|i| i.starts_with("tq") || *i == "chem0"), "chemistry area present: {got:?}");
        assert!(cats.contains("working") && cats.contains("subject"), "{cats:?} {got:?}");
        assert!(!got.contains(&"code1") && !got.contains(&"sp1"), "{got:?}");
        assert!(r.topics >= 2);
    }

    #[test]
    fn a_weak_first_pass_is_recovered_by_a_wider_second_pass() {
        let c = corpus();
        // The thread profile says nothing about "limiting reagent", so the prompt path does
        // not read the Chemistry thread automatically...
        let auto = run(&c, &Reader::main(), "limiting reagent problems", Mode::Prompt, 6);
        assert!(!ids(&auto).contains(&"tq1"), "automatic retrieval stays out of unrelated threads: {:?}", ids(&auto));
        // ...but an explicit lookup widens across threads in a second pass and finds it.
        let tool = run(&c, &Reader::main(), "limiting reagent problems", Mode::Tool, 6);
        assert!(tool.second_pass, "weak first pass triggers the second");
        assert!(ids(&tool).contains(&"tq1"), "{:?}", ids(&tool));

        // Filters are hard at first and relaxed by the second pass.
        let mut req = Request::new("hybrid", Mode::Tool, 6);
        req.categories = vec!["subject".into()];
        let r = retrieve(&c, &Reader::main(), &req, &RuleInterpreter, NOW);
        assert!(r.second_pass && ids(&r).contains(&"car1"), "{:?}", ids(&r));

        // Whole-string trigram matching survives a query the tokeniser cannot split.
        let r = run(&c, &Reader::main(), "adaptivecruisecontrol", Mode::Tool, 6);
        assert!(r.second_pass && ids(&r).contains(&"car1"), "{:?}", ids(&r));

        // deep forces the wider look even when the first pass was fine.
        let normal = run(&c, &Reader::main(), "car", Mode::Tool, 6);
        assert!(!normal.second_pass);
        let mut req = Request::new("car", Mode::Tool, 6);
        req.deep = true;
        let deep = retrieve(&c, &Reader::main(), &req, &RuleInterpreter, NOW);
        assert!(deep.second_pass && deep.hits.len() >= normal.hits.len());
    }

    #[test]
    fn typos_are_matched() {
        let c = corpus();
        let r = run(&c, &Reader::main(), "my chemestry final", Mode::Prompt, 6);
        assert!(ids(&r).contains(&"chem0"), "{:?}", ids(&r));
    }

    #[test]
    fn sub_threads_keep_independent_memory() {
        let c = corpus();
        let chem = Reader::for_thread("th_chem");
        let span = Reader::for_thread("th_span");
        let r = run(&c, &chem, "preterite imperfect grammar", Mode::Tool, 8);
        assert!(!ids(&r).contains(&"sp1"), "facts of thread B are invisible to thread A: {:?}", ids(&r));
        let r = run(&c, &span, "stoichiometry quiz", Mode::Tool, 8);
        assert!(ids(&r).iter().all(|i| !i.starts_with("tq")), "{:?}", ids(&r));
        let r = run(&c, &chem, "limiting reagent quiz", Mode::Tool, 8);
        assert!(ids(&r).contains(&"tq1"), "a thread finds its own facts: {:?}", ids(&r));
        // A thread never sees the main thread's non-core memory.
        let r = run(&c, &chem, "shopping for a car hybrid", Mode::Tool, 8);
        assert!(ids(&r).iter().all(|i| !i.starts_with("car")), "{:?}", ids(&r));
        // ...nor via an explicit scope.
        let mut req = Request::new("preterite", Mode::Tool, 8);
        req.scope = ScopeSel::Thread("th_span".into());
        let denied = retrieve(&c, &chem, &req, &RuleInterpreter, NOW);
        assert!(denied.denied.is_some() && denied.hits.is_empty());
        req.scope = ScopeSel::All;
        let all = retrieve(&c, &chem, &req, &RuleInterpreter, NOW);
        assert!(!ids(&all).contains(&"sp1"));
        // The core profile (name, preferences) is visible in a thread; the main thread's plans are not.
        let (profile, _) = core_profile(&c, &chem, 800, NOW);
        let pids: Vec<&str> = profile.iter().map(|e| e.id.as_str()).collect();
        assert!(pids.contains(&"about1") && pids.contains(&"pref1"));
    }

    #[test]
    fn heartbeat_and_daily_contexts_read_only_main_and_shared() {
        let c = corpus();
        let bg = Reader::background();
        for q in ["chemistry quiz stoichiometry", "spanish grammar", "limiting reagent", "sister Ana Denver"] {
            for mode in [Mode::Prompt, Mode::Tool] {
                for scope in [ScopeSel::This, ScopeSel::All, ScopeSel::Shared] {
                    let mut req = Request::new(q, mode, 10);
                    req.scope = scope;
                    req.deep = true;
                    let r = retrieve(&c, &bg, &req, &RuleInterpreter, NOW);
                    for h in &r.hits {
                        assert!(
                            h.entry.scope == "general" || h.entry.scope == "shared",
                            "background read {} from {}",
                            h.entry.id,
                            h.entry.scope
                        );
                    }
                }
            }
        }
        let r = run(&c, &bg, "sister Ana Denver", Mode::Prompt, 5);
        assert!(ids(&r).contains(&"ana"));
    }

    #[test]
    fn the_main_thread_finds_a_sub_threads_progress_when_the_request_is_about_it() {
        let c = corpus();
        let r = run(&c, &Reader::main(), "how prepared am I for my chemistry exam?", Mode::Prompt, 8);
        let got = ids(&r);
        assert!(got.contains(&"tq1") && got.contains(&"tq2"), "quiz results from the tutor thread: {got:?}");
        assert!(got.contains(&"tq3"), "struggles from the tutor thread: {got:?}");
        assert!(r.threads.iter().any(|t| t == "Chemistry tutor"), "{:?}", r.threads);
        assert!(!got.contains(&"sp1"), "{got:?}");
        assert!(!got.contains(&"tsecret"), "sealed never leaves its thread");
        // The main thread's own chemistry fact is still there too.
        assert!(got.contains(&"chem0"), "{got:?}");
        // Other threads' memory is not pulled by an unrelated request.
        let r = run(&c, &Reader::main(), "what should I make for dinner", Mode::Prompt, 8);
        assert!(ids(&r).iter().all(|i| !i.starts_with("tq") && *i != "sp1"), "{:?}", ids(&r));
    }

    #[test]
    fn archived_threads_are_not_read_by_the_model() {
        let mut c = corpus();
        let mut f = Fx { entries: vec![] };
        f.add("wed1", "th_old", "episodic", "wedding", "Venue chosen: the lakeside pavilion for the wedding.", &["wedding", "venue"], Visibility::Thread, false);
        c.entries.extend(f.entries);
        let r = run(&c, &Reader::main(), "wedding venue", Mode::Tool, 6);
        assert!(!ids(&r).contains(&"wed1"));
        let mut req = Request::new("wedding venue", Mode::Tool, 6);
        req.scope = ScopeSel::Thread("th_old".into());
        let r = retrieve(&c, &Reader::main(), &req, &RuleInterpreter, NOW);
        assert!(ids(&r).is_empty());
        // Only the person, acting explicitly, can read it.
        let r = retrieve(&c, &Reader::main().user(), &req, &RuleInterpreter, NOW);
        assert!(ids(&r).contains(&"wed1"), "{:?}", ids(&r));
    }

    #[test]
    fn sealed_entries_never_leak() {
        let c = corpus();
        let readers = [
            Reader::main(),
            Reader::main().user(),
            Reader::background(),
            Reader::for_thread("th_span"),
            Reader::for_thread("th_chem"),
        ];
        for (ri, reader) in readers.iter().enumerate() {
            let owner = reader.own_scope() == Some("th_chem");
            for q in ["midterm failing embarrassed", "secret", "progress", "chemistry quiz"] {
                for mode in [Mode::Prompt, Mode::Tool] {
                    for scope in [ScopeSel::This, ScopeSel::All, ScopeSel::Shared, ScopeSel::Thread("th_chem".into()), ScopeSel::Thread("Chemistry tutor".into())] {
                        for deep in [false, true] {
                            let mut req = Request::new(q, mode, 20);
                            req.scope = scope.clone();
                            req.deep = deep;
                            let r = retrieve(&c, reader, &req, &RuleInterpreter, NOW);
                            if !owner {
                                assert!(
                                    !ids(&r).contains(&"tsecret"),
                                    "sealed leaked to reader {ri} q={q} {mode:?} {scope:?} deep={deep}"
                                );
                            }
                        }
                    }
                }
            }
            let (profile, _) = core_profile(&c, reader, 4000, NOW);
            assert!(profile.iter().all(|e| e.id != "tsecret"));
        }
        // The owning thread does see it.
        let r = run(&c, &Reader::for_thread("th_chem"), "embarrassed midterm", Mode::Tool, 6);
        assert!(ids(&r).contains(&"tsecret"));
    }

    #[test]
    fn shared_entries_are_visible_everywhere_without_duplication() {
        let c = corpus();
        for reader in [Reader::main(), Reader::for_thread("th_chem"), Reader::for_thread("th_span"), Reader::background()] {
            let r = run(&c, &reader, "my sister Ana in Denver", Mode::Prompt, 5);
            assert!(ids(&r).contains(&"ana"), "shared fact visible to {:?}: {:?}", reader.kind, ids(&r));
        }
        assert_eq!(c.entries.iter().filter(|e| e.text.contains("Ana")).count(), 1);
    }

    #[test]
    fn the_compact_index_is_small_and_correct() {
        let c = corpus();
        let reader = Reader::main();
        let own: Vec<&Entry> = c.entries.iter().filter(|e| reader.baseline(e) && e.scope == "general").collect();
        let nodes = build_nodes("general", own.iter().copied(), NOW);
        let shared: Vec<&Entry> = c.entries.iter().filter(|e| e.scope == "shared").collect();
        let snodes = build_nodes("shared", shared.iter().copied(), NOW);
        let rendered = render_compact(&nodes, true, &snodes, &[], 1500);
        assert!(rendered.chars().count() <= 1500);
        assert!(rendered.contains("working (2): car-shopping 2") || rendered.contains("car-shopping 2"), "{rendered}");
        assert!(rendered.contains("project (2)") && rendered.contains("chalk-server 2"), "{rendered}");
        assert!(rendered.contains("shared with every thread"), "{rendered}");
        assert!(!rendered.contains("stoichiometry quiz"), "thread facts are not in the main index");
        let total: u32 = nodes.iter().map(|n| n.count).sum();
        assert_eq!(total as usize, own.len());
    }

    #[test]
    fn nothing_is_returned_for_small_talk_and_nothing_is_lost() {
        let c = corpus();
        let before = c.entries.len();
        let r = run(&c, &Reader::main(), "thanks, that's great!", Mode::Prompt, 8);
        assert!(r.hits.is_empty(), "{:?}", ids(&r));
        assert_eq!(c.entries.len(), before);
        // Selective retrieval reports what it left out instead of hiding it.
        let r = run(&c, &Reader::main(), "chalk", Mode::Tool, 1);
        assert!(r.hits.len() == 1);
        assert!(r.omitted >= 1, "omitted entries are counted, not silently dropped");
    }
}
