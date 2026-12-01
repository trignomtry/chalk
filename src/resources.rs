//! Study-resource library, retrieval and tools.
//!
//! * `library_json` — the aggregated payload behind `GET /api/library`.
//! * (retrieval, digest and the model-facing tools live further down this file.)
use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::{
    learner::{Document, LearnerData, today_local},
    tools::{ToolContext, ToolOutcome},
};

// ---------------------------------------------------------------------------------------
// Shared document helpers
// ---------------------------------------------------------------------------------------

fn is_upload(d: &Document) -> bool {
    d.source_kind == "upload" || d.kind == "upload" || !d.file_name.is_empty()
}

/// Where a document came from: `upload | canvas | user | ai`.
pub(crate) fn doc_source(d: &Document) -> &'static str {
    let tag = |s: &str| d.source == s || d.source_kind == s || d.kind == s;
    if tag("canvas") {
        "canvas"
    } else if tag("ai") || tag("tutor") || tag("generated") {
        "ai"
    } else if is_upload(d) {
        "upload"
    } else {
        "user"
    }
}

/// What it is in the library: `file | note | link | canvas`.
pub(crate) fn doc_kind(d: &Document) -> &'static str {
    if doc_source(d) == "canvas" {
        "canvas"
    } else if d.kind == "link" || d.source_kind == "link" {
        "link"
    } else if is_upload(d) {
        "file"
    } else {
        "note"
    }
}

/// Processing state: `ready | pending | failed | skipped`.
pub(crate) fn doc_status(d: &Document) -> &'static str {
    match d.processing_status.as_str() {
        "ready" => "ready",
        "failed" | "error" => "failed",
        "skipped" => "skipped",
        "" => {
            if d.content.trim().is_empty() && is_upload(d) {
                "pending"
            } else {
                "ready"
            }
        }
        _ => "pending",
    }
}

fn doc_chars(d: &Document) -> usize {
    if d.text_chars > 0 {
        d.text_chars
    } else {
        d.content.chars().count()
    }
}

// ---------------------------------------------------------------------------------------
// GET /api/library
// ---------------------------------------------------------------------------------------

const LIBRARY_FILE_CAP: usize = 200;

/// Effective subject of an item: `Some(Some(id))` for an active class, `Some(None)` for
/// unassigned (also when the id no longer exists), `None` when it belongs to an archived class
/// and should be hidden.
fn visible_subject<'a>(
    data: &'a LearnerData,
    subject_id: Option<&'a str>,
) -> Option<Option<&'a str>> {
    match subject_id.filter(|s| !s.is_empty()) {
        None => Some(None),
        Some(id) => match data.subject(id) {
            Some(s) if s.archived => None,
            Some(s) => Some(Some(s.id.as_str())),
            None => Some(None),
        },
    }
}

fn live_card_stats(data: &LearnerData, card_ids: &[String], today: &str) -> (usize, usize) {
    let ids: HashSet<&str> = card_ids.iter().map(String::as_str).collect();
    let mut cards = 0;
    let mut due = 0;
    for r in &data.review_items {
        if !r.archived && ids.contains(r.id.as_str()) {
            cards += 1;
            if r.due.as_str() <= today {
                due += 1;
            }
        }
    }
    (cards, due)
}

/// One aggregated payload of everything the student can study. `subject` (a subject id) filters
/// files/decks/quizzes; `counts` are always computed for every active subject.
pub fn library_json(data: &LearnerData, subject: Option<&str>) -> Value {
    let today = today_local();
    let filter = subject.map(str::trim).filter(|s| !s.is_empty());
    let keep = |sid: Option<&str>| filter.is_none_or(|f| sid == Some(f));

    // ---- files ----
    let mut docs: Vec<(&Document, Option<&str>)> = data
        .documents
        .iter()
        .filter_map(|d| visible_subject(data, d.subject_id.as_deref()).map(|s| (d, s)))
        .collect();
    docs.sort_by(|a, b| {
        b.0.created_at
            .cmp(&a.0.created_at)
            .then(b.0.updated_at.cmp(&a.0.updated_at))
            .then(a.0.id.cmp(&b.0.id))
    });

    // ---- decks / quizzes ----
    struct DeckRow<'a> {
        deck: &'a crate::workspace::FlashcardDeck,
        cards: usize,
        due: usize,
    }
    let mut decks: Vec<DeckRow> = data
        .decks
        .iter()
        .filter(|d| !d.archived)
        .filter_map(|d| {
            visible_subject(data, Some(&d.subject_id))?;
            let (cards, due) = live_card_stats(data, &d.card_ids, &today);
            (cards > 0).then_some(DeckRow { deck: d, cards, due })
        })
        .collect();
    decks.sort_by(|a, b| {
        b.deck
            .updated_at
            .cmp(&a.deck.updated_at)
            .then(a.deck.id.cmp(&b.deck.id))
    });
    let mut quizzes: Vec<&crate::workspace::Quiz> = data
        .quizzes
        .iter()
        .filter(|q| !q.archived && !q.questions.is_empty())
        .filter(|q| visible_subject(data, Some(&q.subject_id)).is_some())
        .collect();
    quizzes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));

    // ---- per-subject counts ----
    let mut docs_by: HashMap<&str, usize> = HashMap::new();
    for (_, sid) in &docs {
        if let Some(sid) = sid {
            *docs_by.entry(sid).or_default() += 1;
        }
    }
    let mut decks_by: HashMap<&str, usize> = HashMap::new();
    for r in &decks {
        *decks_by.entry(r.deck.subject_id.as_str()).or_default() += 1;
    }
    let mut quizzes_by: HashMap<&str, usize> = HashMap::new();
    for q in &quizzes {
        *quizzes_by.entry(q.subject_id.as_str()).or_default() += 1;
    }
    let mut due_by: HashMap<&str, usize> = HashMap::new();
    for r in data.due_reviews(None) {
        *due_by.entry(r.subject_id.as_str()).or_default() += 1;
    }
    let subjects: Vec<Value> = data
        .active_subjects()
        .into_iter()
        .map(|s| {
            let id = s.id.as_str();
            json!({
                "id": s.id, "name": s.name, "emoji": s.emoji, "color": s.color,
                "counts": {
                    "files": docs_by.get(id).copied().unwrap_or(0),
                    "decks": decks_by.get(id).copied().unwrap_or(0),
                    "quizzes": quizzes_by.get(id).copied().unwrap_or(0),
                    "dueCards": due_by.get(id).copied().unwrap_or(0),
                }
            })
        })
        .collect();

    // ---- serialise the (filtered) lists ----
    let filtered_docs: Vec<&(&Document, Option<&str>)> =
        docs.iter().filter(|(_, sid)| keep(*sid)).collect();
    let truncated = filtered_docs.len() > LIBRARY_FILE_CAP;
    let files: Vec<Value> = filtered_docs
        .iter()
        .take(LIBRARY_FILE_CAP)
        .map(|(d, sid)| {
            json!({
                "id": d.id,
                "subjectId": sid,
                "title": d.title,
                "fileName": d.file_name,
                "kind": doc_kind(d),
                "source": doc_source(d),
                "docType": d.doc_type,
                "status": doc_status(d),
                "note": d.processing_note,
                "chars": doc_chars(d),
                "pages": d.pages.max(0),
                "size": d.size,
                "addedAt": d.created_at,
                "url": d.url,
            })
        })
        .collect();
    let decks_out: Vec<Value> = decks
        .iter()
        .filter(|r| keep(Some(r.deck.subject_id.as_str())))
        .map(|r| {
            json!({
                "id": r.deck.id,
                "subjectId": r.deck.subject_id,
                "title": r.deck.title,
                "cards": r.cards,
                "due": r.due,
                "updatedAt": r.deck.updated_at,
            })
        })
        .collect();
    let quizzes_out: Vec<Value> = quizzes
        .iter()
        .filter(|q| keep(Some(q.subject_id.as_str())))
        .map(|q| {
            let mut attempts: Vec<&crate::workspace::QuizAttempt> = data
                .quiz_attempts
                .iter()
                .filter(|a| a.quiz_id == q.id)
                .collect();
            attempts.sort_by_key(|a| a.completed_at.max(a.started_at));
            let last_score = attempts.last().map(|a| a.score.clamp(0.0, 1.0));
            json!({
                "id": q.id,
                "subjectId": q.subject_id,
                "title": q.title,
                "questions": q.questions.len(),
                "attempts": attempts.len(),
                "lastScore": last_score,
                "updatedAt": q.updated_at,
            })
        })
        .collect();

    let mut out = json!({
        "subjects": subjects,
        "files": files,
        "decks": decks_out,
        "quizzes": quizzes_out,
    });
    if truncated {
        out["truncated"] = json!(true);
    }
    out
}

// ---------------------------------------------------------------------------------------
// Tools (filled in below by later commits)
// ---------------------------------------------------------------------------------------

pub fn definitions(_ctx: &ToolContext) -> Vec<Value> {
    Vec::new()
}

pub async fn execute(_ctx: &ToolContext, _name: &str, _args: &Value) -> Option<ToolOutcome> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        learner::{ReviewItem, Subject},
        workspace::{FlashcardDeck, Quiz, QuizAttempt, QuizQuestion},
    };

    fn subject(id: &str, name: &str) -> Subject {
        Subject {
            id: id.into(),
            name: name.into(),
            emoji: "📘".into(),
            color: "#2f6fed".into(),
            ..Default::default()
        }
    }

    fn doc(id: &str, subject: Option<&str>, title: &str, created: i64) -> Document {
        Document {
            id: id.into(),
            subject_id: subject.map(str::to_string),
            title: title.into(),
            content: format!("{title} body text that is long enough to be real content."),
            kind: "note".into(),
            source: "user".into(),
            source_kind: "note".into(),
            created_at: created,
            updated_at: created,
            processing_status: "ready".into(),
            ..Default::default()
        }
    }

    fn card(id: &str, subject: &str, due: &str) -> ReviewItem {
        ReviewItem {
            id: id.into(),
            subject_id: subject.into(),
            question: format!("q {id}"),
            answer: format!("a {id}"),
            due: due.into(),
            ..Default::default()
        }
    }

    fn sample() -> LearnerData {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        d.subjects.push(subject("bio", "Biology"));
        d.subjects.push(Subject {
            archived: true,
            ..subject("old", "Old class")
        });
        d.documents.push(doc("d1", Some("gov"), "Syllabus", 100));
        d.documents.push(doc("d2", Some("gov"), "Notes", 300));
        d.documents.push(doc("d3", Some("bio"), "Cells", 200));
        d.documents.push(doc("d4", None, "Loose note", 400));
        d.documents.push(doc("d5", Some("old"), "Archived class doc", 500));
        let yesterday = "2000-01-01";
        let future = "2999-01-01";
        d.review_items.push(card("c1", "gov", yesterday));
        d.review_items.push(card("c2", "gov", future));
        d.review_items.push(card("c3", "gov", yesterday));
        d.review_items.push(ReviewItem {
            archived: true,
            ..card("c4", "gov", yesterday)
        });
        d.decks.push(FlashcardDeck {
            id: "deck1".into(),
            subject_id: "gov".into(),
            title: "Gov cards".into(),
            card_ids: vec!["c1".into(), "c2".into(), "c4".into()],
            updated_at: 50,
            ..Default::default()
        });
        d.decks.push(FlashcardDeck {
            id: "deck_empty".into(),
            subject_id: "gov".into(),
            title: "Empty".into(),
            ..Default::default()
        });
        d.quizzes.push(Quiz {
            id: "quiz1".into(),
            subject_id: "gov".into(),
            title: "Gov quiz".into(),
            questions: vec![QuizQuestion {
                id: "qq1".into(),
                prompt: "p".into(),
                answer: "a".into(),
                ..Default::default()
            }],
            updated_at: 60,
            ..Default::default()
        });
        d.quiz_attempts.push(QuizAttempt {
            id: "a1".into(),
            quiz_id: "quiz1".into(),
            score: 0.5,
            completed_at: 10,
            ..Default::default()
        });
        d.quiz_attempts.push(QuizAttempt {
            id: "a2".into(),
            quiz_id: "quiz1".into(),
            score: 0.75,
            completed_at: 20,
            ..Default::default()
        });
        d
    }

    #[test]
    fn library_has_the_documented_shape() {
        let v = library_json(&sample(), None);
        // active subjects only, sorted by name
        let subs = v["subjects"].as_array().unwrap();
        assert_eq!(subs.len(), 2);
        assert_eq!(subs[0]["id"], "bio");
        let gov = &subs[1];
        assert_eq!(gov["counts"]["files"], 2);
        assert_eq!(gov["counts"]["decks"], 1);
        assert_eq!(gov["counts"]["quizzes"], 1);
        assert_eq!(gov["counts"]["dueCards"], 2);
        // files: newest first, archived-class docs hidden, unassigned kept
        let files = v["files"].as_array().unwrap();
        let ids: Vec<&str> = files.iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec!["d4", "d2", "d3", "d1"]);
        let f = &files[1];
        for key in [
            "id", "subjectId", "title", "fileName", "kind", "source", "docType", "status", "note",
            "chars", "pages", "size", "addedAt", "url",
        ] {
            assert!(f.get(key).is_some(), "missing {key}");
        }
        assert_eq!(f["kind"], "note");
        assert_eq!(f["source"], "user");
        assert_eq!(f["status"], "ready");
        assert!(files[0]["subjectId"].is_null());
        // decks: only live cards counted; empty decks hidden
        let decks = v["decks"].as_array().unwrap();
        assert_eq!(decks.len(), 1);
        assert_eq!(decks[0]["cards"], 2);
        assert_eq!(decks[0]["due"], 1);
        // quizzes: last attempt
        let q = &v["quizzes"][0];
        assert_eq!(q["questions"], 1);
        assert_eq!(q["attempts"], 2);
        assert_eq!(q["lastScore"], 0.75);
        assert!(v.get("truncated").is_none());
    }

    #[test]
    fn library_filters_by_subject_but_counts_everything() {
        let v = library_json(&sample(), Some("bio"));
        assert_eq!(v["subjects"].as_array().unwrap().len(), 2);
        assert_eq!(v["subjects"][1]["counts"]["files"], 2);
        let files = v["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["id"], "d3");
        assert!(v["decks"].as_array().unwrap().is_empty());
        assert!(v["quizzes"].as_array().unwrap().is_empty());
        let gov = library_json(&sample(), Some("gov"));
        assert_eq!(gov["decks"].as_array().unwrap().len(), 1);
        assert_eq!(gov["quizzes"].as_array().unwrap().len(), 1);
        // unknown subject -> empty lists, no panic
        let none = library_json(&sample(), Some("nope"));
        assert!(none["files"].as_array().unwrap().is_empty());
    }

    #[test]
    fn library_null_score_without_attempts_and_empty_data() {
        let mut d = sample();
        d.quiz_attempts.clear();
        assert!(library_json(&d, None)["quizzes"][0]["lastScore"].is_null());
        let empty = library_json(&LearnerData::fresh("x"), None);
        assert!(empty["subjects"].as_array().unwrap().is_empty());
        assert!(empty["files"].as_array().unwrap().is_empty());
    }

    #[test]
    fn library_classifies_kinds_sources_and_statuses() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(subject("gov", "Government"));
        let upload = Document {
            id: "u".into(),
            subject_id: Some("gov".into()),
            title: "Scan".into(),
            kind: "upload".into(),
            source: "user".into(),
            source_kind: "upload".into(),
            file_name: "scan.pdf".into(),
            processing_status: "failed".into(),
            processing_note: "No text layer".into(),
            ..Default::default()
        };
        let pending = Document {
            id: "p".into(),
            processing_status: "pending".into(),
            ..upload.clone()
        };
        let canvas = Document {
            id: "c".into(),
            source: "canvas".into(),
            source_kind: "canvas".into(),
            kind: "note".into(),
            file_name: String::new(),
            processing_status: "ready".into(),
            ..Default::default()
        };
        let link = Document {
            id: "l".into(),
            kind: "link".into(),
            source_kind: "link".into(),
            url: Some("https://example.com".into()),
            ..Default::default()
        };
        assert_eq!((doc_kind(&upload), doc_source(&upload), doc_status(&upload)), ("file", "upload", "failed"));
        assert_eq!(doc_status(&pending), "pending");
        assert_eq!((doc_kind(&canvas), doc_source(&canvas)), ("canvas", "canvas"));
        assert_eq!(doc_kind(&link), "link");
        d.documents.extend([upload, pending, canvas, link]);
        let v = library_json(&d, None);
        let f = v["files"].as_array().unwrap();
        assert_eq!(f.len(), 4);
        let up = f.iter().find(|x| x["id"] == "u").unwrap();
        assert_eq!(up["note"], "No text layer");
        assert_eq!(up["fileName"], "scan.pdf");
    }

    #[test]
    fn library_caps_files_and_flags_truncation() {
        let mut d = LearnerData::fresh("t");
        for i in 0..230 {
            d.documents.push(doc(&format!("d{i}"), None, &format!("Doc {i}"), i));
        }
        let v = library_json(&d, None);
        assert_eq!(v["files"].as_array().unwrap().len(), 200);
        assert_eq!(v["truncated"], true);
        assert_eq!(v["files"][0]["id"], "d229");
    }
}

pub struct Passage {
    pub doc_id: String,
    pub title: String,
    pub part: usize,
    pub total_parts: usize,
    pub text: String,
    pub score: f32,
    pub kind: &'static str,
}

pub fn retrieve_passages(_data: &LearnerData, _subject_id: Option<&str>, _query: &str, _k: usize) -> Vec<Passage> {
    Vec::new()
}

pub fn library_context(_data: &LearnerData, _subject_id: Option<&str>) -> String {
    String::new()
}

pub fn format_passages(_ps: &[Passage]) -> String {
    String::new()
}

pub fn subject_tutor_digest(_data: &LearnerData, _subject_id: &str) -> String {
    String::new()
}
