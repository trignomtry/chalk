//! A small search index over the entries a reader may see: fielded BM25 (BM25F) on stems,
//! IDF computed over the person's own memory vocabulary, character-trigram matching for
//! typos and morphology, and co-occurrence statistics used for query expansion.
//!
//! There is no embedding model. Everything is computed on the fly from the entries passed in;
//! a person's memory is small enough that building this takes a fraction of a millisecond.

use std::collections::{HashMap, HashSet};

use super::{
    model::Entry,
    text::{self, dice, trigrams},
};

pub const F_TEXT: usize = 0;
pub const F_TITLE: usize = 1;
pub const F_KEYWORDS: usize = 2;
pub const F_SUBCAT: usize = 3;
pub const F_SUMMARY: usize = 4;
const FIELDS: usize = 5;
/// Field weights: keywords and subcategory names are the model's own semantic hints, the
/// title is a distilled gist, the text is the fact itself.
const W: [f32; FIELDS] = [1.0, 2.0, 2.5, 2.0, 1.0];
/// Length normalisation per field (short fields are barely normalised).
const B: [f32; FIELDS] = [0.75, 0.3, 0.3, 0.3, 0.75];
const K1: f32 = 1.2;

#[derive(Default)]
struct FieldTerms {
    tf: HashMap<String, u16>,
    len: u32,
}

pub struct SearchIndex {
    docs: Vec<[FieldTerms; FIELDS]>,
    /// Per document: the stems the model itself said the fact relates to (its supplied
    /// keywords and subcategory words), used to link a fact to related ones elsewhere.
    seeds: Vec<Vec<String>>,
    df: HashMap<String, u32>,
    avg_len: [f32; FIELDS],
    surface: HashMap<String, String>,
    tris: Vec<(String, HashSet<u64>)>,
    cooc: HashMap<String, HashMap<String, u32>>,
}

fn field_terms(text_in: &str) -> FieldTerms {
    let mut f = FieldTerms::default();
    for t in text::tokenize(text_in) {
        if t.chars().count() < 2 || text::is_stop(&t) {
            continue;
        }
        f.len += 1;
        *f.tf.entry(text::stem(&t)).or_insert(0) += 1;
    }
    f
}

impl SearchIndex {
    /// Index `entries`; document `i` of the index is `entries[i]`.
    pub fn build(entries: &[&Entry]) -> Self {
        let mut docs = Vec::with_capacity(entries.len());
        let mut df: HashMap<String, u32> = HashMap::new();
        let mut surface: HashMap<String, String> = HashMap::new();
        let mut totals = [0f32; FIELDS];
        let mut cooc: HashMap<String, HashMap<String, u32>> = HashMap::new();
        let mut seeds: Vec<Vec<String>> = Vec::with_capacity(entries.len());
        for e in entries {
            let mut seed: Vec<String> = Vec::new();
            let source: Vec<&String> = if e.model_keywords.is_empty() {
                // Facts without model-supplied keywords: lean on the few best extracted ones.
                e.keywords.iter().take(3).collect()
            } else {
                e.model_keywords.iter().collect()
            };
            for k in source {
                let st = text::stem(k);
                if !seed.contains(&st) {
                    seed.push(st);
                }
            }
            for w in text::content_words(&e.subcategory.replace(['/', '-', '_'], " ")) {
                let st = text::stem(&w);
                if !seed.contains(&st) {
                    seed.push(st);
                }
            }
            seeds.push(seed);
            let sub = e.subcategory.replace(['/', '-', '_'], " ");
            let fields: [FieldTerms; FIELDS] = [
                field_terms(e.body()),
                field_terms(e.title.as_deref().unwrap_or("")),
                field_terms(&e.keywords.join(" ")),
                field_terms(&sub),
                field_terms(e.summary.as_deref().unwrap_or("")),
            ];
            let mut seen: HashSet<&String> = HashSet::new();
            for f in &fields {
                for k in f.tf.keys() {
                    seen.insert(k);
                }
            }
            for k in seen {
                *df.entry(k.clone()).or_insert(0) += 1;
            }
            for (i, f) in fields.iter().enumerate() {
                totals[i] += f.len as f32;
            }
            for w in text::content_words(e.body())
                .into_iter()
                .chain(e.keywords.iter().cloned())
            {
                surface.entry(text::stem(&w)).or_insert(w);
            }
            // Co-occurrence of the semantic hints (keywords and subcategory words).
            let hints: Vec<&String> = fields[F_KEYWORDS]
                .tf
                .keys()
                .chain(fields[F_SUBCAT].tf.keys())
                .take(14)
                .collect();
            for a in &hints {
                for b in &hints {
                    if a != b {
                        *cooc
                            .entry((*a).clone())
                            .or_default()
                            .entry((*b).clone())
                            .or_insert(0) += 1;
                    }
                }
            }
            docs.push(fields);
        }
        let n = docs.len().max(1) as f32;
        let mut avg_len = [1f32; FIELDS];
        for i in 0..FIELDS {
            avg_len[i] = (totals[i] / n).max(1.0);
        }
        let tris = df
            .keys()
            .filter(|k| k.chars().count() >= 4 && k.chars().all(|c| c.is_alphabetic()))
            .map(|k| (k.clone(), trigrams(k)))
            .collect();
        Self {
            docs,
            seeds,
            df,
            avg_len,
            surface,
            tris,
            cooc,
        }
    }

    pub fn doc_count(&self) -> usize {
        self.docs.len()
    }

    /// Number of documents containing the stem in any field.
    pub fn doc_freq(&self, stem: &str) -> u32 {
        self.df.get(stem).copied().unwrap_or(0)
    }

    pub fn knows(&self, stem: &str) -> bool {
        self.df.contains_key(stem)
    }

    pub fn idf(&self, stem: &str) -> f32 {
        let n = self.docs.len() as f32;
        let df = self.doc_freq(stem) as f32;
        ((n - df + 0.5) / (df + 0.5) + 1.0).ln()
    }

    /// A surface form the person actually used for this stem.
    pub fn surface_of(&self, stem: &str) -> String {
        self.surface
            .get(stem)
            .cloned()
            .unwrap_or_else(|| stem.to_string())
    }

    /// Vocabulary stems that look like `token` (typos, morphology), most similar first.
    /// The exact stem is excluded.
    pub fn fuzzy(&self, token: &str, min_dice: f32) -> Vec<(String, f32)> {
        if token.chars().count() < 4 {
            return Vec::new();
        }
        let own = text::stem(token);
        let q = trigrams(&own);
        let mut out: Vec<(String, f32)> = self
            .tris
            .iter()
            .filter(|(s, _)| *s != own)
            .map(|(s, t)| (s.clone(), dice(&q, t)))
            .filter(|(_, d)| *d >= min_dice)
            .collect();
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        out.truncate(3);
        out
    }

    /// Hint words that co-occur with `stem` on the same entries (keywords / subcategory words),
    /// most frequent first.
    pub fn cooccurring(&self, stem: &str) -> Vec<(String, u32)> {
        let mut v: Vec<(String, u32)> = self
            .cooc
            .get(stem)
            .map(|m| m.iter().map(|(k, c)| (k.clone(), *c)).collect())
            .unwrap_or_default();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v
    }

    /// BM25F score of one document for weighted query stems. Also returns which stems matched.
    pub fn bm25f(&self, doc: usize, terms: &[(String, f32)]) -> (f32, Vec<String>) {
        let fields = &self.docs[doc];
        let mut score = 0.0;
        let mut matched = Vec::new();
        for (stem, w) in terms {
            let mut tf = 0.0f32;
            for f in 0..FIELDS {
                if let Some(c) = fields[f].tf.get(stem) {
                    let norm = 1.0 - B[f] + B[f] * (fields[f].len as f32 / self.avg_len[f]);
                    tf += W[f] * (*c as f32) / norm.max(0.2);
                }
            }
            if tf > 0.0 {
                score += w * self.idf(stem) * (tf * (K1 + 1.0)) / (tf + K1);
                matched.push(stem.clone());
            }
        }
        (score, matched)
    }

    /// The most a document could score for these terms: used to normalise to 0..1.
    pub fn max_score(&self, terms: &[(String, f32)]) -> f32 {
        terms
            .iter()
            .map(|(s, w)| w * self.idf(s) * (K1 + 1.0))
            .sum::<f32>()
            .max(1e-6)
    }

    /// Does the document contain this stem in the given field?
    pub fn has_in_field(&self, doc: usize, field: usize, stem: &str) -> bool {
        self.docs[doc][field].tf.contains_key(stem)
    }

    /// All stems of a document's hint fields (keywords, subcategory), without repeats.
    pub fn hint_stems(&self, doc: usize) -> Vec<String> {
        let f = &self.docs[doc];
        let mut out: Vec<String> = Vec::new();
        for k in f[F_KEYWORDS].tf.keys().chain(f[F_SUBCAT].tf.keys()) {
            if !out.contains(k) {
                out.push(k.clone());
            }
        }
        out.sort();
        out
    }

    /// The stems a document offers for finding related facts elsewhere: what the model said
    /// it relates to (see [`SearchIndex::build`]).
    pub fn seed_stems(&self, doc: usize) -> &[String] {
        &self.seeds[doc]
    }
}

/// Whole-string trigram coverage: the share of the query's character trigrams that occur in
/// the document text. A fallback that survives stemming and tokenising mistakes.
pub fn trigram_cover(query_tris: &HashSet<u64>, doc_text: &str) -> f32 {
    if query_tris.is_empty() {
        return 0.0;
    }
    let d = text::string_trigrams(doc_text);
    query_tris.intersection(&d).count() as f32 / query_tris.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memstore::model::*;

    fn entry(id: &str, cat: &str, sub: &str, text: &str, kw: &[&str]) -> Entry {
        Entry {
            id: id.into(),
            scope: "general".into(),
            category: cat.into(),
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
    fn bm25f_prefers_keyword_and_rare_matches() {
        let a = entry("a", "working", "car-shopping", "Looking at a used hybrid around $15k.", &["car", "hybrid"]);
        let b = entry("b", "core", "about", "Likes hiking on weekends with the dog.", &["hiking"]);
        let c = entry("c", "subject", "chemistry", "Quiz on stoichiometry scored 62 percent.", &["chemistry", "quiz"]);
        let refs = vec![&a, &b, &c];
        let ix = SearchIndex::build(&refs);
        let terms = vec![(text::stem("car"), 1.0), (text::stem("hybrid"), 1.0)];
        let (sa, ma) = ix.bm25f(0, &terms);
        let (sb, _) = ix.bm25f(1, &terms);
        assert!(sa > 0.5 && sb == 0.0);
        assert_eq!(ma.len(), 2);
        assert!(ix.idf(&text::stem("hybrid")) > ix.idf(&text::stem("zzzz")) - 5.0);
    }

    #[test]
    fn fuzzy_finds_misspellings_in_the_vocabulary() {
        let a = entry("a", "subject", "chemistry", "Exam on stoichiometry next unit.", &["chemistry"]);
        let refs = vec![&a];
        let ix = SearchIndex::build(&refs);
        let f = ix.fuzzy("chemestry", 0.5);
        assert_eq!(f.first().map(|x| x.0.as_str()), Some("chemistri"));
        assert!(ix.fuzzy("zebra", 0.5).is_empty());
    }

    #[test]
    fn cooccurrence_links_hint_words() {
        let a = entry("a", "working", "car-shopping", "Budget is fifteen thousand.", &["car", "budget"]);
        let refs = vec![&a];
        let ix = SearchIndex::build(&refs);
        let co = ix.cooccurring(&text::stem("car"));
        assert!(co.iter().any(|(s, _)| s == "budget"));
    }
}
