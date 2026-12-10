//! Memory in context: which stored facts matter for what is on today's plan, and why.
//!
//! Pure and deterministic (no model call): each probe (an event, a task, a goal) is run through
//! the ordinary retriever as the background reader, and the best fact per probe is kept with a
//! plain-language reason. Today uses this for the "Keep in mind" card so the person can see
//! that Chalk remembered something *and* what made it relevant.

use std::collections::HashSet;

use serde::Serialize;

use super::{
    access::{Corpus, Reader},
    interpret::RuleInterpreter,
    model::{Entry, SourceKind},
    retrieve::{HitKind, Mode, Request, retrieve},
    text,
};

/// Something on today's plan to look memory up for.
#[derive(Clone, Debug)]
pub struct Probe {
    /// Shown in the reason: `Because of “label”`.
    pub label: String,
    pub query: String,
    /// The event or task id the probe came from (empty for goals).
    pub key: String,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Cue {
    pub memory_id: String,
    pub text: String,
    /// Why it surfaced today.
    pub why: String,
    /// Where Chalk learned it.
    pub learned: String,
    pub category: String,
    pub key: String,
}

const MIN_SCORE: f32 = 0.3;

fn is_housekeeping(e: &Entry) -> bool {
    let l = e.text.to_lowercase();
    l.contains("preferred name") || l.contains("reply style:") || crate::memory::is_calendar_like(&e.text)
}

fn learned(e: &Entry) -> String {
    let when = chrono::DateTime::from_timestamp(e.created_at, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%b %-d").to_string())
        .unwrap_or_default();
    let how = match e.source.kind {
        SourceKind::UserEdit => "You wrote this",
        SourceKind::Capture => "Picked up from chat",
        SourceKind::Seed => "From setup",
        SourceKind::Migration => "From your notes",
        SourceKind::Summary => "From a conversation summary",
        SourceKind::Promotion => "Shared across threads",
        SourceKind::Tool => "Saved by Chalk",
    };
    if when.is_empty() { how.to_string() } else { format!("{how} · {when}") }
}

/// At most `limit` cues, one fact at most once, best match per probe first.
pub fn cues_in(corpus: &Corpus, now: i64, probes: &[Probe], limit: usize) -> Vec<Cue> {
    let reader = Reader::background();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for p in probes {
        if out.len() >= limit {
            break;
        }
        if text::normalize(&p.query).is_empty() {
            continue;
        }
        let req = Request::new(&p.query, Mode::Prompt, 4);
        let r = retrieve(corpus, &reader, &req, &RuleInterpreter, now);
        for h in r.hits {
            if h.kind != HitKind::Match || h.score < MIN_SCORE || is_housekeeping(&h.entry) {
                continue;
            }
            if !seen.insert(h.entry.id.clone()) {
                continue;
            }
            out.push(Cue {
                memory_id: h.entry.id.clone(),
                text: h.entry.body().to_string(),
                why: format!("Because of “{}”", p.label),
                learned: learned(&h.entry),
                category: h.entry.category.clone(),
                key: p.key.clone(),
            });
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::scenario_tests::{NOW, corpus};
    use super::*;

    fn probe(label: &str, query: &str, key: &str) -> Probe {
        Probe { label: label.into(), query: query.into(), key: key.into() }
    }

    #[test]
    fn a_related_fact_surfaces_with_its_reason() {
        let c = corpus();
        let cues = cues_in(&c, NOW, &[probe("Car shopping", "look at hybrid cars", "ev1")], 3);
        assert!(!cues.is_empty(), "a hybrid-car probe finds the car notes");
        assert_eq!(cues[0].why, "Because of “Car shopping”");
        assert_eq!(cues[0].key, "ev1");
        assert!(cues[0].learned.contains("Saved by Chalk"));
    }

    #[test]
    fn housekeeping_and_unrelated_probes_surface_nothing() {
        let c = corpus();
        assert!(cues_in(&c, NOW, &[probe("x", "zzzzqx", "k")], 3).is_empty());
        assert!(cues_in(&c, NOW, &[probe("Name", "preferred name Sam", "k")], 3)
            .iter()
            .all(|q| !q.text.to_lowercase().contains("preferred name")));
    }

    #[test]
    fn limit_and_dedupe_hold() {
        let c = corpus();
        let probes = [
            probe("a", "hybrid car shopping", "1"),
            probe("b", "hybrid car shopping", "2"),
        ];
        let cues = cues_in(&c, NOW, &probes, 1);
        assert_eq!(cues.len(), 1);
    }
}
