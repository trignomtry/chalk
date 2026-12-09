//! Understanding the current request: tokenise, stem, drop stop words, weight, expand with
//! the person's own vocabulary and split into topics.
//!
//! Any model-assisted interpretation (for example asking a small model to rewrite the query)
//! sits behind [`QueryInterpreter`]; the default [`RuleInterpreter`] is deterministic and
//! never calls a model. Search code must not call model clients.

use super::{search::SearchIndex, text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermOrigin {
    /// A word the person used.
    Query,
    /// A hint word that co-occurs with a query word in the person's memory.
    Expanded,
    /// A vocabulary word that looks like a query word (typo, morphology).
    Fuzzy,
}

#[derive(Clone, Debug)]
pub struct QTerm {
    pub stem: String,
    pub surface: String,
    pub weight: f32,
    pub origin: TermOrigin,
    /// Which topic segment of the request this term belongs to.
    pub segment: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Interpretation {
    pub terms: Vec<QTerm>,
    /// Number of topic segments the request splits into (1 for a single topic).
    pub segments: usize,
    /// The request's own words barely match anything in memory: a wider look is warranted.
    pub uncertain: bool,
    /// Query words that matched nothing in memory.
    pub unknown: Vec<String>,
    pub original: usize,
}

impl Interpretation {
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Weighted stems of the given segment (or all of them).
    pub fn weighted(&self, segment: Option<usize>) -> Vec<(String, f32)> {
        let mut out: Vec<(String, f32)> = Vec::new();
        for t in &self.terms {
            if segment.is_some_and(|s| s != t.segment) {
                continue;
            }
            if let Some(e) = out.iter_mut().find(|(s, _)| *s == t.stem) {
                e.1 = e.1.max(t.weight);
            } else {
                out.push((t.stem.clone(), t.weight));
            }
        }
        out
    }

    /// Only the words the person actually used.
    pub fn originals(&self) -> Vec<&QTerm> {
        self.terms
            .iter()
            .filter(|t| t.origin == TermOrigin::Query)
            .collect()
    }
}

pub trait QueryInterpreter: Send + Sync {
    fn interpret(&self, query: &str, index: &SearchIndex) -> Interpretation;
}

/// The deterministic default.
#[derive(Default, Clone, Copy)]
pub struct RuleInterpreter;

const FUZZY_MIN_DICE: f32 = 0.58;
const MAX_EXPANSIONS: usize = 6;

/// Split the request into candidate topic chunks on sentence punctuation and conjunctions.
fn split_segments(query: &str) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in query.chars() {
        if matches!(c, '.' | '?' | '!' | ';' | '\n' | ',' | '&') {
            chunks.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    chunks.push(cur);
    let mut out = Vec::new();
    for chunk in chunks {
        let mut piece = String::new();
        for word in chunk.split_whitespace() {
            let low = word.to_lowercase();
            if matches!(low.as_str(), "and" | "plus" | "also" | "then" | "while") && !piece.is_empty() {
                out.push(std::mem::take(&mut piece));
            } else {
                if !piece.is_empty() {
                    piece.push(' ');
                }
                piece.push_str(word);
            }
        }
        out.push(piece);
    }
    out.into_iter().filter(|p| !p.trim().is_empty()).collect()
}

impl QueryInterpreter for RuleInterpreter {
    fn interpret(&self, query: &str, index: &SearchIndex) -> Interpretation {
        let chunks = split_segments(query);
        // (stem, surface, segment)
        let mut originals: Vec<(String, String, usize)> = Vec::new();
        for (si, chunk) in chunks.iter().enumerate() {
            for w in text::content_words(chunk) {
                let st = text::stem(&w);
                if !originals.iter().any(|(s, _, _)| *s == st) {
                    originals.push((st, w, si));
                }
            }
        }
        // A chunk without a single word known to memory is not a topic of its own ("pros and
        // cons of hybrids"): fold its words into the previous topic.
        let mut seg_known: Vec<bool> = vec![false; chunks.len().max(1)];
        for (st, _, si) in &originals {
            if index.knows(st) {
                seg_known[*si] = true;
            }
        }
        let mut remap: Vec<usize> = vec![0; seg_known.len()];
        let mut next = 0usize;
        for (si, known) in seg_known.iter().enumerate() {
            if *known {
                remap[si] = next;
                next += 1;
            } else {
                remap[si] = next.saturating_sub(1);
            }
        }
        let segments = next.max(1);
        for o in &mut originals {
            o.2 = remap.get(o.2).copied().unwrap_or(0);
        }

        let mut terms: Vec<QTerm> = Vec::new();
        let mut unknown = Vec::new();
        let mut known_original = 0usize;
        for (st, surf, si) in &originals {
            terms.push(QTerm {
                stem: st.clone(),
                surface: surf.clone(),
                weight: 1.0,
                origin: TermOrigin::Query,
                segment: *si,
            });
            if index.knows(st) {
                known_original += 1;
            } else {
                unknown.push(surf.clone());
            }
        }
        // Typos and morphology: vocabulary words that look like words memory does not know.
        let mut fuzzy_known = 0usize;
        for (st, surf, si) in &originals {
            if index.knows(st) {
                continue;
            }
            for (cand, d) in index.fuzzy(surf, FUZZY_MIN_DICE).into_iter().take(1) {
                if terms.iter().any(|t| t.stem == cand) {
                    continue;
                }
                fuzzy_known += 1;
                terms.push(QTerm {
                    surface: index.surface_of(&cand),
                    stem: cand,
                    weight: 0.75 * d,
                    origin: TermOrigin::Fuzzy,
                    segment: *si,
                });
            }
        }
        // Expansion with hint words (keywords, subcategory names) that co-occur with a query
        // word on the person's entries. Common words are not worth expanding to.
        let n = index.doc_count().max(1) as f32;
        let mut expansions = 0usize;
        for (st, _, si) in &originals {
            if !index.knows(st) {
                continue;
            }
            for (cand, _count) in index.cooccurring(st).into_iter().take(2) {
                if expansions >= MAX_EXPANSIONS {
                    break;
                }
                if terms.iter().any(|t| t.stem == cand) {
                    continue;
                }
                if index.doc_freq(&cand) as f32 / n > 0.35 && n > 6.0 {
                    continue;
                }
                expansions += 1;
                terms.push(QTerm {
                    surface: index.surface_of(&cand),
                    stem: cand,
                    weight: 0.35,
                    origin: TermOrigin::Expanded,
                    segment: *si,
                });
            }
        }
        let original = originals.len();
        let uncertain = original > 0
            && ((known_original + fuzzy_known) == 0
                || (original >= 3 && (known_original as f32) / (original as f32) < 0.25));
        Interpretation {
            terms,
            segments,
            uncertain,
            unknown,
            original,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memstore::model::*;

    fn entry(id: &str, sub: &str, text: &str, kw: &[&str]) -> Entry {
        Entry {
            id: id.into(),
            scope: "general".into(),
            category: "working".into(),
            subcategory: sub.into(),
            title: None,
            text: text.into(),
            summary: None,
            keywords: kw.iter().map(|s| s.to_string()).collect(),
            source: Source::default(),
            created_at: 0,
            updated_at: 0,
            last_used_at: 0,
            use_count: 0,
            temporal: Temporal::LongTerm,
            visibility: Visibility::Thread,
            refs: vec![],
            pinned: false,
            migrated_from: None,
            status: Status::Active,
            archived_reason: None,
            origin_scope: None,
            model_keywords: vec![],
        }
    }

    #[test]
    fn interprets_stems_typos_and_topics() {
        let a = entry("a", "car-shopping", "Shopping for a used hybrid.", &["car", "hybrid", "budget"]);
        let b = entry("b", "chemistry", "Chemistry unit three exam.", &["chemistry", "exam"]);
        let refs = vec![&a, &b];
        let ix = SearchIndex::build(&refs);
        let r = RuleInterpreter;
        let i = r.interpret("what hybrid cars are good, and how is my chemestry exam going?", &ix);
        assert!(i.terms.iter().any(|t| t.stem == "hybrid"));
        assert!(
            i.terms.iter().any(|t| t.origin == TermOrigin::Fuzzy && t.stem == "chemistri"),
            "typo should resolve to the vocabulary word: {:?}",
            i.terms
        );
        assert_eq!(i.segments, 2, "two areas should be two topics: {:?}", i.terms);
        let none = r.interpret("hello there", &ix);
        assert!(none.is_empty() || none.original == 0);
        let odd = r.interpret("zorblax quendle", &ix);
        assert!(odd.uncertain);
    }
}
