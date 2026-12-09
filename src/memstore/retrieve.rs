//! The hybrid retriever.
//!
//! 1. **Interpret** the request ([`QueryInterpreter`]): stems, stop words, IDF over the
//!    person's own memory vocabulary, expansion with their keywords and typos, topics.
//! 2. **Choose candidate categories/subcategories** by scoring the request against the
//!    compact index (nodes) and, for the main thread, other sub-threads' profiles.
//! 3. **Rank entries**: fielded BM25 (text, title, keywords, subcategory, summary) plus metadata
//!    priors (node affinity, pinned, recency, use frequency, fresh working items, scope).
//! 4. **Cross-category context**: strong keyword overlap with the best hits pulls in facts
//!    from other categories (a car question also finds budget and commute facts).
//! 5. **Second pass** when the first one is weak (or `deep` is asked for): all readable
//!    scopes, relaxed thresholds, character-trigram matching.
//! 6. Results carry a `why` and are cut to a budget by the renderer; the store is never
//!    loaded wholesale into a prompt, and nothing is discarded from storage.
//!
//! Retrieval never calls a model. The reader scope decides what may be read at all.

use std::collections::{HashMap, HashSet};

use super::{
    access::{Corpus, Reader},
    index::{Node, build_nodes},
    interpret::{Interpretation, QueryInterpreter, TermOrigin},
    model::{CORE, Entry, GENERAL, SHARED, Source, Status, Temporal, Visibility, canon_category},
    search::{SearchIndex, trigram_cover},
    text,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Automatic retrieval for the prompt: never reads other threads unless the request is
    /// clearly about them.
    Prompt,
    /// The model (or person) asked: the main thread may widen across threads.
    Tool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeSel {
    This,
    Shared,
    All,
    Thread(String),
}

impl ScopeSel {
    pub fn parse(s: &str) -> ScopeSel {
        let t = s.trim();
        match t.to_lowercase().as_str() {
            "" | "this" | "here" | "main" | "general" | "current" => ScopeSel::This,
            "shared" => ScopeSel::Shared,
            "all" | "everything" | "everywhere" => ScopeSel::All,
            _ => ScopeSel::Thread(t.strip_prefix("thread:").unwrap_or(t).trim().to_string()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub query: String,
    pub categories: Vec<String>,
    pub subcategories: Vec<String>,
    pub scope: ScopeSel,
    pub deep: bool,
    pub limit: usize,
    pub mode: Mode,
}

impl Request {
    pub fn new(query: &str, mode: Mode, limit: usize) -> Self {
        Self {
            query: query.to_string(),
            categories: Vec::new(),
            subcategories: Vec::new(),
            scope: ScopeSel::This,
            deep: false,
            limit,
            mode,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitKind {
    /// Matched the request's words.
    Match,
    /// From a thread whose subject the request is about.
    ThreadTopic,
    /// Linked to the best hits by shared keywords, from another category.
    Related,
    /// Listed by a category/subcategory filter alone.
    Listed,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub entry: Entry,
    pub score: f32,
    pub why: String,
    pub kind: HitKind,
    pub pass: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Retrieval {
    pub hits: Vec<Hit>,
    /// Eligible entries that did not fit the limit. They are stored and retrievable.
    pub omitted: usize,
    pub second_pass: bool,
    pub passes: u8,
    /// Candidate nodes (`scope|category|subcategory`) and their affinity, best first.
    pub nodes: Vec<(String, f32)>,
    /// Sub-threads whose subject the request concerned (title).
    pub threads: Vec<String>,
    pub topics: usize,
    pub uncertain: bool,
    /// Why nothing was searched (e.g. a thread asked for another thread's memory).
    pub denied: Option<String>,
    /// How many entries were readable in total.
    pub readable: usize,
}

// ---- tuning --------------------------------------------------------------------------

const NL_MIN_PASS1: f32 = 0.12;
const NL_MIN_PASS2: f32 = 0.04;
const REL_CUT_PASS1: f32 = 0.30;
const REL_CUT_PASS2: f32 = 0.22;
const AFFINE_MIN: f32 = 0.30;
const NODE_MIN: f32 = 0.20;
const WEAK_TOP_NL: f32 = 0.30;
const TRIGRAM_MIN: f32 = 0.55;

fn age_days(e: &Entry, now: i64) -> f32 {
    ((now - e.updated_at).max(0) as f32) / 86_400.0
}

/// Metadata priors that reorder eligible entries. They never make an ineligible one eligible.
fn prior(e: &Entry, own_scope: Option<&str>, now: i64) -> f32 {
    let mut p = 0.0;
    if e.pinned {
        p += 0.10;
    }
    p += 0.10 * (-age_days(e, now) / 45.0).exp();
    p += 0.05 * ((1.0 + e.use_count as f32).ln() / 21f32.ln()).min(1.0);
    if e.category == "working" && e.temporal.is_temporary() && age_days(e, now) < 7.0 {
        p += 0.08;
    }
    if Some(e.scope.as_str()) == own_scope {
        p += 0.08;
    } else if e.scope == SHARED {
        p += 0.03;
    }
    p
}

fn node_key(e: &Entry) -> String {
    format!("{}|{}|{}", e.scope, e.category, e.subcategory)
}

/// A synthetic entry used to score a node or a thread profile with the same BM25F machinery.
fn profile_entry(title: &str, text_in: &str, subcategory: &str, keywords: Vec<String>) -> Entry {
    Entry {
        id: String::new(),
        scope: GENERAL.into(),
        category: String::new(),
        subcategory: subcategory.to_string(),
        title: Some(title.to_string()),
        text: text_in.to_string(),
        summary: None,
        keywords,
        source: Source::default(),
        created_at: 0,
        updated_at: 0,
        last_used_at: 0,
        use_count: 0,
        temporal: Temporal::LongTerm,
        visibility: Visibility::Thread,
        refs: Vec::new(),
        pinned: false,
        migrated_from: None,
        status: Status::Active,
        archived_reason: None,
        origin_scope: None,
        model_keywords: vec![],
    }
}

/// Score profiles (nodes or threads) against the request. Returns each profile's affinity,
/// normalised by the mass of the request's words the profiles know about.
fn profile_scores(profiles: &[Entry], interp: &Interpretation, seg: Option<usize>) -> Vec<f32> {
    if profiles.is_empty() || interp.is_empty() {
        return vec![0.0; profiles.len()];
    }
    let refs: Vec<&Entry> = profiles.iter().collect();
    let ix = SearchIndex::build(&refs);
    let terms: Vec<(String, f32)> = interp
        .weighted(seg)
        .into_iter()
        .filter(|(s, _)| ix.knows(s))
        .collect();
    if terms.is_empty() {
        return vec![0.0; profiles.len()];
    }
    let max = ix.max_score(&terms);
    (0..profiles.len())
        .map(|i| ix.bm25f(i, &terms).0 / max)
        .collect()
}

fn node_profile(n: &Node) -> Entry {
    profile_entry(&n.category, &n.gist, &n.subcategory, n.keywords.clone())
}

/// Affinity of each candidate node with the request; only nodes above the threshold (and not
/// far behind the best) are returned.
fn node_affinity(
    universe: &[&Entry],
    cand: &[usize],
    interp: &Interpretation,
    seg: Option<usize>,
    now: i64,
) -> Vec<(String, f32)> {
    let mut by_scope: HashMap<&str, Vec<&Entry>> = HashMap::new();
    for i in cand {
        by_scope
            .entry(universe[*i].scope.as_str())
            .or_default()
            .push(universe[*i]);
    }
    let mut nodes: Vec<Node> = Vec::new();
    for (scope, es) in by_scope {
        nodes.extend(build_nodes(scope, es.into_iter(), now));
    }
    nodes.sort_by_key(|n| n.key());
    let profiles: Vec<Entry> = nodes.iter().map(node_profile).collect();
    let scores = profile_scores(&profiles, interp, seg);
    let best = scores.iter().cloned().fold(0.0f32, f32::max);
    if best < NODE_MIN {
        return Vec::new();
    }
    let mut out: Vec<(String, f32)> = nodes
        .iter()
        .zip(scores)
        .filter(|(_, s)| *s >= NODE_MIN && *s >= 0.5 * best)
        .map(|(n, s)| (n.key(), s))
        .collect();
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// How much the request is about each sub-thread's subject (title, purpose, topics).
fn thread_affinity(
    corpus: &Corpus,
    pool: &[&Entry],
    interp: &Interpretation,
    now: i64,
) -> Vec<(String, f32)> {
    let mut by_thread: HashMap<&str, Vec<&Entry>> = HashMap::new();
    for e in pool {
        by_thread.entry(e.scope.as_str()).or_default().push(*e);
    }
    let mut ids: Vec<&str> = by_thread.keys().copied().collect();
    ids.sort();
    let mut profiles = Vec::new();
    for id in &ids {
        let entries = &by_thread[id];
        let nodes = build_nodes(id, entries.iter().copied(), now);
        let info = corpus.thread(id);
        let title = info.map(|t| t.title.as_str()).unwrap_or("");
        let purpose = info.map(|t| t.purpose.as_str()).unwrap_or("");
        let subs: Vec<String> = nodes
            .iter()
            .map(|n| n.subcategory.clone())
            .filter(|s| !s.is_empty())
            .collect();
        let mut kws: Vec<String> = Vec::new();
        for n in &nodes {
            kws.extend(n.keywords.iter().cloned());
        }
        kws.truncate(10);
        profiles.push(profile_entry(title, purpose, &subs.join(" "), kws));
    }
    // Only the request's own words (and typo fixes) count for subject affinity.
    let own: Interpretation = Interpretation {
        terms: interp
            .terms
            .iter()
            .filter(|t| t.origin != TermOrigin::Expanded)
            .cloned()
            .collect(),
        ..interp.clone()
    };
    let scores = profile_scores(&profiles, &own, None);
    let mut out: Vec<(String, f32)> = ids
        .iter()
        .zip(scores)
        .filter(|(_, s)| *s >= AFFINE_MIN)
        .map(|(id, s)| (id.to_string(), s))
        .collect();
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    out
}

struct Scored {
    doc: usize,
    score: f32,
    nl: f32,
    matched: Vec<String>,
    kind: HitKind,
}

struct Ctx<'a> {
    universe: &'a [&'a Entry],
    index: &'a SearchIndex,
    interp: &'a Interpretation,
    own_scope: Option<&'a str>,
    now: i64,
    node_bonus: &'a HashMap<String, f32>,
    node_best: f32,
    affine: &'a HashMap<String, f32>,
    filter: &'a dyn Fn(&Entry) -> bool,
    filters_active: bool,
}

impl Ctx<'_> {
    fn score_docs(
        &self,
        cand: &[usize],
        seg: Option<usize>,
        nl_min: f32,
        rel_cut: f32,
    ) -> Vec<Scored> {
        let known: Vec<(String, f32)> = self
            .interp
            .weighted(seg)
            .into_iter()
            .filter(|(s, _)| self.index.knows(s))
            .collect();
        if known.is_empty() {
            return Vec::new();
        }
        let max = self.index.max_score(&known);
        let mut out = Vec::new();
        for &i in cand {
            let (lex, matched) = self.index.bm25f(i, &known);
            let nl = (lex / max).min(1.0);
            if nl < nl_min {
                continue;
            }
            // A match that rests only on expansion words must be strong to count.
            let own_match = matched.iter().any(|m| {
                self.interp
                    .terms
                    .iter()
                    .any(|t| &t.stem == m && t.origin != TermOrigin::Expanded)
            });
            if !own_match && nl < 0.25 {
                continue;
            }
            let e = self.universe[i];
            let mut score = nl + prior(e, self.own_scope, self.now);
            if let Some(b) = self.node_bonus.get(&node_key(e)) {
                score += 0.25 * b / self.node_best.max(1e-6);
            }
            if self.filters_active && (self.filter)(e) {
                score += 0.25;
            }
            if let Some(a) = self.affine.get(&e.scope) {
                score += 0.2 * a;
            }
            out.push(Scored {
                doc: i,
                score,
                nl,
                matched,
                kind: HitKind::Match,
            });
        }
        out.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(self.universe[b.doc].updated_at.cmp(&self.universe[a.doc].updated_at))
                .then(self.universe[a.doc].id.cmp(&self.universe[b.doc].id))
        });
        if let Some(top) = out.first().map(|s| s.score) {
            out.retain(|s| s.score >= rel_cut * top);
        }
        out
    }
}

fn why_match(ctx: &Ctx, s: &Scored, e: &Entry) -> String {
    let mut words: Vec<String> = Vec::new();
    for stem in &s.matched {
        let term = ctx.interp.terms.iter().find(|t| &t.stem == stem);
        let w = term
            .map(|t| t.surface.clone())
            .unwrap_or_else(|| ctx.index.surface_of(stem));
        let tag = match term.map(|t| t.origin) {
            Some(TermOrigin::Expanded) => format!("{w} (related)"),
            Some(TermOrigin::Fuzzy) => format!("{w} (close spelling)"),
            _ => w,
        };
        if !words.contains(&tag) {
            words.push(tag);
        }
    }
    let mut why = format!("matched {}", words.join(", "));
    if ctx.node_bonus.contains_key(&node_key(e)) {
        why.push_str(&format!(" · topic {}", e.node()));
    }
    why
}

fn passes_filter(e: &Entry, cats: &[String], subs: &[String]) -> bool {
    let cat_ok = cats.is_empty() || cats.iter().any(|c| *c == e.category);
    let sub_ok = subs.is_empty()
        || subs.iter().any(|s| {
            e.subcategory == *s
                || e.subcategory.starts_with(&format!("{s}/"))
                || s.starts_with(&format!("{}/", e.subcategory)) && !e.subcategory.is_empty()
                || e.subcategory.rsplit('/').next() == Some(s.as_str())
        });
    cat_ok && sub_ok
}

/// Run the retriever.
pub fn retrieve(
    corpus: &Corpus,
    reader: &Reader,
    req: &Request,
    interp_impl: &dyn QueryInterpreter,
    now: i64,
) -> Retrieval {
    let mut out = Retrieval::default();
    let limit = req.limit.clamp(1, 40);
    let live: Vec<&Entry> = corpus.entries.iter().filter(|e| !e.is_hidden(now)).collect();

    // ---- what may be read, and what the request selected --------------------------------
    let mut base: Vec<&Entry> = Vec::new();
    let mut pool: Vec<&Entry> = Vec::new();
    let mut explicit = false;
    match &req.scope {
        ScopeSel::This => {
            base = live.iter().copied().filter(|e| reader.baseline(e)).collect();
            if reader.is_main() {
                pool = live.iter().copied().filter(|e| reader.cross(e, corpus)).collect();
            }
        }
        ScopeSel::Shared => {
            base = live
                .iter()
                .copied()
                .filter(|e| reader.baseline(e) && (e.scope == SHARED || e.visibility == Visibility::Shared))
                .collect();
        }
        ScopeSel::All => {
            base = live.iter().copied().filter(|e| reader.baseline(e)).collect();
            if reader.is_main() {
                pool = live.iter().copied().filter(|e| reader.cross(e, corpus)).collect();
                explicit = true;
            }
        }
        ScopeSel::Thread(reference) => {
            match corpus.resolve_thread(reference, reader.allow_archived) {
                Some(id) if reader.is_main() => {
                    pool = live
                        .iter()
                        .copied()
                        .filter(|e| e.scope == id && reader.cross(e, corpus))
                        .collect();
                    explicit = true;
                }
                Some(id) if reader.own_scope() == Some(id.as_str()) => {
                    base = live
                        .iter()
                        .copied()
                        .filter(|e| e.scope == id && reader.baseline(e))
                        .collect();
                }
                Some(_) => {
                    out.denied = Some(
                        "A thread can read its own memory, shared memory and the person's core profile, not another thread's."
                            .into(),
                    );
                    return out;
                }
                None => {
                    if reader.own_scope().is_some_and(|s| {
                        corpus.thread(s).is_some_and(|t| {
                            text::normalize(&t.title) == text::normalize(reference)
                        })
                    }) {
                        base = live.iter().copied().filter(|e| reader.baseline(e)).collect();
                    } else {
                        out.denied = Some(format!("I can't find a thread called “{reference}”."));
                        return out;
                    }
                }
            }
        }
    }
    let n_base = base.len();
    let mut universe: Vec<&Entry> = base;
    universe.extend(pool.iter().copied());
    out.readable = universe.len();
    if universe.is_empty() {
        return out;
    }

    // ---- interpret ---------------------------------------------------------------------------
    let index = SearchIndex::build(&universe);
    let interp = interp_impl.interpret(&req.query, &index);
    out.uncertain = interp.uncertain;
    out.topics = interp.segments.max(1);

    let cats: Vec<String> = req.categories.iter().map(|c| canon_category(c)).collect();
    let subs: Vec<String> = req
        .subcategories
        .iter()
        .map(|s| text::slug_path(s))
        .filter(|s| !s.is_empty())
        .collect();
    let filters_active = !cats.is_empty() || !subs.is_empty();
    let filter = |e: &Entry| passes_filter(e, &cats, &subs);
    let list_mode = interp.is_empty() && filters_active;

    // Sub-threads whose subject the request is about (main thread, automatic).
    let mut affine: HashMap<String, f32> = HashMap::new();
    if !pool.is_empty() && !explicit && !interp.is_empty() {
        for (id, s) in thread_affinity(corpus, &pool, &interp, now) {
            affine.insert(id, s);
        }
    }
    let mut affine_ids: Vec<(String, f32)> = affine.iter().map(|(k, v)| (k.clone(), *v)).collect();
    affine_ids.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    out.threads = affine_ids
        .iter()
        .map(|(id, _)| corpus.label(id))
        .collect();

    // Candidates: baseline docs, plus pool docs when explicit or the thread is on topic.
    let widened_pool = req.mode == Mode::Tool && reader.is_main() && !pool.is_empty();
    let pass1_cand: Vec<usize> = (0..universe.len())
        .filter(|i| *i < n_base || explicit || affine.contains_key(&universe[*i].scope))
        .collect();
    let mut cand1 = pass1_cand.clone();
    if filters_active && !req.deep {
        cand1.retain(|i| filter(universe[*i]));
    }

    // ---- candidate nodes ---------------------------------------------------------------------
    let nodes = node_affinity(&universe, &cand1, &interp, None, now);
    out.nodes = nodes.clone();
    let node_bonus: HashMap<String, f32> = nodes.iter().cloned().collect();
    let node_best = nodes.first().map(|n| n.1).unwrap_or(1.0);
    let own = reader.own_scope();

    let ctx = Ctx {
        universe: &universe,
        index: &index,
        interp: &interp,
        own_scope: own,
        now,
        node_bonus: &node_bonus,
        node_best,
        affine: &affine,
        filter: &filter,
        filters_active,
    };

    let mut chosen: Vec<Scored> = Vec::new();
    let mut eligible_extra = 0usize;
    let mut pass_used = 1u8;

    // ---- pass 1: lexical -----------------------------------------------------------------
    let mut primary: Vec<Scored> = if list_mode {
        let mut v: Vec<Scored> = cand1
            .iter()
            .map(|&i| Scored {
                doc: i,
                score: prior(universe[i], own, now) + 0.25,
                nl: 0.0,
                matched: Vec::new(),
                kind: HitKind::Listed,
            })
            .collect();
        v.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(universe[a.doc].id.cmp(&universe[b.doc].id)));
        v
    } else if interp.is_empty() {
        Vec::new()
    } else {
        primary_ranking(&ctx, &cand1, &nodes, now, NL_MIN_PASS1, REL_CUT_PASS1, limit)
    };

    // ---- weak? second pass -----------------------------------------------------------------
    let top_nl = primary.iter().map(|s| s.nl).fold(0.0f32, f32::max);
    let weak = !list_mode
        && !interp.is_empty()
        && (primary.is_empty()
            || top_nl < WEAK_TOP_NL
            || (primary.len() < 2 && interp.original >= 2)
            || interp.uncertain);
    if (weak || req.deep) && !list_mode && !interp.is_empty() {
        pass_used = 2;
        out.second_pass = true;
        // Widen: every category (filters become a soft boost), and in a requested lookup the
        // main thread reads across all of its readable threads.
        let cand2: Vec<usize> = (0..universe.len())
            .filter(|i| {
                *i < n_base || explicit || widened_pool || affine.contains_key(&universe[*i].scope)
            })
            .collect();
        let node2 = node_affinity(&universe, &cand2, &interp, None, now);
        let bonus2: HashMap<String, f32> = node2.iter().cloned().collect();
        let best2 = node2.first().map(|n| n.1).unwrap_or(1.0);
        let ctx2 = Ctx {
            node_bonus: &bonus2,
            node_best: best2,
            ..Ctx {
                universe: &universe,
                index: &index,
                interp: &interp,
                own_scope: own,
                now,
                node_bonus: &node_bonus,
                node_best,
                affine: &affine,
                filter: &filter,
                filters_active,
            }
        };
        let mut wide = primary_ranking(&ctx2, &cand2, &node2, now, NL_MIN_PASS2, REL_CUT_PASS2, limit);
        // Trigram-only: survives stemming and tokenising mistakes entirely.
        let q_words = text::content_words(&req.query).join(" ");
        let q_tris = text::string_trigrams(&q_words);
        if q_tris.len() >= 6 {
            let seen: HashSet<usize> = wide
                .iter()
                .map(|s| s.doc)
                .chain(primary.iter().map(|s| s.doc))
                .collect();
            for &i in &cand2 {
                if seen.contains(&i) {
                    continue;
                }
                let e = universe[i];
                let hay = format!(
                    "{} {} {} {}",
                    e.title.as_deref().unwrap_or(""),
                    e.keywords.join(" "),
                    e.subcategory.replace(['/', '-'], " "),
                    e.body()
                );
                let cov = trigram_cover(&q_tris, &hay);
                if cov >= TRIGRAM_MIN {
                    wide.push(Scored {
                        doc: i,
                        score: 0.5 * cov + prior(e, own, now) * 0.5,
                        nl: cov * 0.5,
                        matched: Vec::new(),
                        kind: HitKind::Match,
                    });
                }
            }
        }
        // Keep pass-1 hits and add what the wider look found, best first.
        let have: HashSet<usize> = primary.iter().map(|s| s.doc).collect();
        let mut extra: Vec<Scored> = wide.into_iter().filter(|s| !have.contains(&s.doc)).collect();
        for s in &mut extra {
            s.score *= 0.9;
        }
        primary.extend(extra);
        primary.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(universe[a.doc].id.cmp(&universe[b.doc].id)));
    }

    // ---- thread-topic fill: the request is about a sub-thread's subject ---------------------
    let primary_docs: HashSet<usize> = primary.iter().map(|s| s.doc).collect();
    let thread_cap = if req.mode == Mode::Prompt { 4 } else { 5 };
    let mut thread_fill: Vec<Scored> = Vec::new();
    for (id, aff) in &affine_ids {
        let mut v: Vec<Scored> = (0..universe.len())
            .filter(|i| universe[*i].scope == *id && !primary_docs.contains(i))
            .map(|i| Scored {
                doc: i,
                score: 0.3 * aff + prior(universe[i], own, now),
                nl: 0.0,
                matched: Vec::new(),
                kind: HitKind::ThreadTopic,
            })
            .collect();
        v.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(universe[a.doc].id.cmp(&universe[b.doc].id)));
        thread_fill.extend(v.into_iter().take(thread_cap));
    }

    // ---- cross-category context ----------------------------------------------------------
    let mut related: Vec<(Scored, String)> = Vec::new();
    if !primary.is_empty() && !list_mode {
        related = cross_category(&ctx, &primary, &pass1_cand, now);
    }

    // ---- allocate the limit ------------------------------------------------------------------------
    let cross_slots = related.len().min(if req.mode == Mode::Prompt { 2 } else { 3 }).min(limit / 3);
    let thread_slots = thread_fill.len().min(thread_cap).min((limit / 2).max(1));
    let primary_slots = limit.saturating_sub(cross_slots + thread_slots).max(1);
    eligible_extra += primary.len().saturating_sub(primary_slots);
    eligible_extra += thread_fill.len().saturating_sub(thread_slots);
    eligible_extra += related.len().saturating_sub(cross_slots);
    let mut related_why: HashMap<usize, String> = HashMap::new();
    for s in primary.into_iter().take(primary_slots) {
        chosen.push(s);
    }
    for s in thread_fill.into_iter().take(thread_slots) {
        chosen.push(s);
    }
    for (s, why) in related.into_iter().take(cross_slots) {
        related_why.insert(s.doc, why);
        chosen.push(s);
    }

    out.passes = pass_used;
    let mut seen_ids: HashSet<String> = HashSet::new();
    for s in chosen {
        let e = universe[s.doc];
        if !seen_ids.insert(e.id.clone()) {
            continue;
        }
        let why = match s.kind {
            HitKind::Match => why_match(&ctx, &s, e),
            HitKind::ThreadTopic => format!(
                "from the “{}” thread, whose subject this is about",
                corpus.label(&e.scope)
            ),
            HitKind::Related => related_why.get(&s.doc).cloned().unwrap_or_default(),
            HitKind::Listed => format!("listed under {}", e.node()),
        };
        let why = if out.second_pass && s.kind == HitKind::Match && s.matched.is_empty() {
            "similar wording (second pass)".to_string()
        } else {
            why
        };
        out.hits.push(Hit {
            entry: e.clone(),
            score: s.score,
            why,
            kind: s.kind,
            pass: if out.second_pass && s.nl < WEAK_TOP_NL { 2 } else { 1 },
        });
    }
    out.omitted = eligible_extra;
    out
}

/// Rank by lexical match; for requests with several distinct topics, give each topic its
/// own quota so a dominant one cannot crowd the others out.
fn primary_ranking(
    ctx: &Ctx,
    cand: &[usize],
    nodes: &[(String, f32)],
    now: i64,
    nl_min: f32,
    rel_cut: f32,
    limit: usize,
) -> Vec<Scored> {
    let all = ctx.score_docs(cand, None, nl_min, rel_cut);
    if ctx.interp.segments < 2 {
        return all;
    }
    // Do the segments really point at different places in memory?
    let mut tops: Vec<Option<String>> = Vec::new();
    for s in 0..ctx.interp.segments {
        let n = node_affinity(ctx.universe, cand, ctx.interp, Some(s), now);
        tops.push(n.first().map(|x| x.0.clone()));
    }
    let _ = nodes;
    let distinct: HashSet<&String> = tops.iter().flatten().collect();
    if distinct.len() < 2 {
        return all;
    }
    let quota = (limit / ctx.interp.segments).max(2);
    let mut merged: Vec<Scored> = Vec::new();
    let mut taken: HashSet<usize> = HashSet::new();
    for s in 0..ctx.interp.segments {
        let seg = ctx.score_docs(cand, Some(s), nl_min, rel_cut);
        for sc in seg.into_iter().take(quota) {
            if taken.insert(sc.doc) {
                merged.push(sc);
            }
        }
    }
    // Anything strong from the combined ranking that the per-topic cuts missed.
    for sc in all {
        if taken.insert(sc.doc) {
            merged.push(sc);
        }
    }
    merged.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    merged
}

/// Entries from other topics that share keywords with the best hits.
fn cross_category(
    ctx: &Ctx,
    primary: &[Scored],
    cand: &[usize],
    now: i64,
) -> Vec<(Scored, String)> {
    let q_stems: HashSet<String> = ctx.interp.terms.iter().map(|t| t.stem.clone()).collect();
    let primary_docs: HashSet<usize> = primary.iter().map(|s| s.doc).collect();
    let primary_nodes: HashSet<String> = primary
        .iter()
        .map(|s| node_key(ctx.universe[s.doc]))
        .collect();
    let n = ctx.index.doc_count().max(1) as f32;
    // Hint words (keywords, subcategory) of the strongest hits, weighted by how strong.
    let mut prf: HashMap<String, (f32, usize)> = HashMap::new();
    for s in primary.iter().take(3) {
        for stem in ctx.index.seed_stems(s.doc).iter().cloned() {
            if q_stems.contains(&stem) {
                continue;
            }
            if ctx.index.doc_freq(&stem) as f32 / n > 0.4 && n > 6.0 {
                continue;
            }
            let e = prf.entry(stem).or_insert((0.0, s.doc));
            e.0 += s.score.min(1.5);
        }
    }
    if prf.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(Scored, String)> = Vec::new();
    for &i in cand {
        if primary_docs.contains(&i) {
            continue;
        }
        let e = ctx.universe[i];
        if primary_nodes.contains(&node_key(e)) {
            continue;
        }
        let mut shared: Vec<(String, f32, usize)> = Vec::new();
        for stem in ctx.index.hint_stems(i) {
            if let Some((w, seed)) = prf.get(&stem) {
                let idf = ctx.index.idf(&stem);
                if idf >= 0.5 {
                    shared.push((stem, w * idf, *seed));
                }
            }
        }
        if shared.is_empty() {
            continue;
        }
        let strength: f32 = shared.iter().map(|(_, s, _)| s).sum();
        if strength < 0.5 {
            continue;
        }
        shared.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let seed_doc = shared[0].2;
        let seed_label = ctx.universe[seed_doc].gist(40);
        let words: Vec<String> = shared
            .iter()
            .take(3)
            .map(|(s, _, _)| ctx.index.surface_of(s))
            .collect();
        let why = format!(
            "related to “{}” via {}",
            seed_label,
            words.join(", ")
        );
        out.push((
            Scored {
                doc: i,
                score: 0.2 * strength.min(3.0) + prior(e, ctx.own_scope, now),
                nl: 0.0,
                matched: Vec::new(),
                kind: HitKind::Related,
            },
            why,
        ));
    }
    out.sort_by(|a, b| {
        b.0.score
            .partial_cmp(&a.0.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(ctx.universe[a.0.doc].id.cmp(&ctx.universe[b.0.doc].id))
    });
    out
}

// ---- always-on core profile ---------------------------------------------------------------

/// Pinned core entries the reader may read: the small always-on profile. Returns the entries
/// that fit the budget and how many pinned entries did not (they remain searchable).
pub fn core_profile(
    corpus: &Corpus,
    reader: &Reader,
    budget_chars: usize,
    now: i64,
) -> (Vec<Entry>, usize) {
    let mut pinned: Vec<&Entry> = corpus
        .entries
        .iter()
        .filter(|e| !e.is_hidden(now) && e.pinned && e.category == CORE && reader.baseline(e))
        .collect();
    let rank = |e: &Entry| -> usize {
        match e.subcategory.as_str() {
            "about" => 0,
            "preferences" => 1,
            "purpose" => 0,
            _ => 2,
        }
    };
    pinned.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.cmp(&b.id))
    });
    let mut used = 0usize;
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for e in pinned {
        let len = e.body().chars().count().min(260) + 4;
        if used + len > budget_chars {
            skipped += 1;
            continue;
        }
        used += len;
        out.push(e.clone());
    }
    (out, skipped)
}

/// The most recent summary entries of the reader's own scope: continuity across a context
/// reset without loading everything.
pub fn recent_context(corpus: &Corpus, reader: &Reader, max: usize, now: i64) -> Vec<Entry> {
    let Some(own) = reader.own_scope() else {
        return Vec::new();
    };
    let mut v: Vec<&Entry> = corpus
        .entries
        .iter()
        .filter(|e| {
            !e.is_hidden(now)
                && e.scope == own
                && e.source.kind == super::model::SourceKind::Summary
        })
        .collect();
    v.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
    v.into_iter().take(max).cloned().collect()
}
