//! Study guides: a readable page built from the student's own material, with retrieval
//! checks inside each section and links to the full quiz and flashcard deck.
//!
//! This is intentionally deterministic. The guide's facts come from the same grounded
//! extractor as flashcards and quizzes, so a guide never contains a fact that isn't in the
//! student's files. The model can point at a guide and teach from it, but it cannot invent
//! one.

use std::collections::HashSet;

use crate::{
    learner::{LearnerData, new_id, now},
    materials::{self, Fact, SourceChunk, normalized},
    workspace::{GuidePoint, GuideSection, GuideTerm, QuizQuestion, StudyGuide},
};

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct GuideGenerated {
    pub guide: Option<StudyGuide>,
    pub needs_input: bool,
    pub note: String,
    pub source_titles: Vec<String>,
}

fn clean_title(title: &str) -> String {
    let mut t = title.trim().to_string();
    for suffix in [
        " review guide",
        " study guide",
        " review sheet",
        " exam review",
        " notes",
        " lecture slides",
        " slides",
        " worksheet",
    ] {
        if t.to_lowercase().ends_with(suffix) {
            let keep = t.len().saturating_sub(suffix.len());
            t.truncate(keep);
            break;
        }
    }
    let t = t.trim().trim_end_matches(['.', ':', '-', '–', '—']).trim();
    if t.is_empty() {
        "Overview".into()
    } else {
        let clipped: String = t.chars().take(80).collect();
        clipped
    }
}

fn intro_from(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.len() < 30 || line.len() > 400 {
            continue;
        }
        let lower = line.to_lowercase();
        if lower.starts_with("name:")
            || lower.starts_with("date:")
            || lower.starts_with("period")
            || lower.starts_with("page ")
        {
            continue;
        }
        out = line.to_string();
        break;
    }
    out.chars().take(300).collect()
}

fn section_groups(chunks: &[SourceChunk], facts: &[Fact]) -> Vec<(String, String, Vec<Fact>)> {
    let mut groups: Vec<(String, String, Vec<Fact>)> = Vec::new();
    for chunk in chunks {
        let mut mine: Vec<Fact> = facts
            .iter()
            .filter(|f| f.source_title == chunk.title)
            .cloned()
            .collect();
        if mine.is_empty() {
            continue;
        }
        let title = clean_title(&chunk.title);
        let intro = intro_from(&chunk.text);
        if mine.len() <= 8 {
            groups.push((title, intro, mine));
        } else {
            // A long packet becomes a few readable sections instead of one wall of bullets.
            let per = 6;
            let mut part = 1;
            while !mine.is_empty() {
                let take = mine.len().min(per);
                let rest = mine.split_off(take);
                groups.push((format!("{title} · Part {part}"), intro.clone(), mine));
                mine = rest;
                part += 1;
            }
        }
    }
    // Facts can come from event notes or subject memories with no matching chunk.
    if groups.is_empty() && !facts.is_empty() {
        groups.push(("Key ideas".into(), String::new(), facts.to_vec()));
    }
    groups
}

fn check_for(fact: &Fact, pool: &[String], seed: usize, source_title: &str) -> QuizQuestion {
    let mut options: Vec<String> = Vec::new();
    for candidate in pool {
        if candidate.eq_ignore_ascii_case(&fact.answer) || candidate.len() < 2 {
            continue;
        }
        if options.iter().any(|x| x.eq_ignore_ascii_case(candidate)) {
            continue;
        }
        options.push(candidate.clone());
        if options.len() >= 3 {
            break;
        }
    }
    if options.len() >= 3 {
        options.push(fact.answer.clone());
        let shift = seed % options.len();
        options.rotate_left(shift);
        QuizQuestion {
            id: new_id("gq"),
            kind: "multiple_choice".into(),
            prompt: fact.question.clone(),
            options,
            answer: fact.answer.clone(),
            explanation: fact.explanation.clone(),
            topic: fact.topic.clone(),
            source_document_id: fact.source_document_id.clone(),
            source_title: source_title.to_string(),
            source_excerpt: fact.source_excerpt.clone(),
        }
    } else {
        QuizQuestion {
            id: new_id("gq"),
            kind: "short_answer".into(),
            prompt: fact.question.clone(),
            options: Vec::new(),
            answer: fact.answer.clone(),
            explanation: fact.explanation.clone(),
            topic: fact.topic.clone(),
            source_document_id: fact.source_document_id.clone(),
            source_title: source_title.to_string(),
            source_excerpt: fact.source_excerpt.clone(),
        }
    }
}

fn build_section(
    title: String,
    intro: String,
    facts: &[Fact],
    all_answers: &[String],
    seed: usize,
    guide_id: &str,
    index: usize,
) -> GuideSection {
    let intro = if normalized(&intro) == normalized(&title) {
        String::new()
    } else {
        intro
    };
    let mut points: Vec<GuidePoint> = Vec::new();
    let mut terms: Vec<GuideTerm> = Vec::new();
    let mut seen_points = HashSet::new();
    let mut source_titles: Vec<String> = Vec::new();
    for fact in facts {
        let key = normalized(&fact.answer);
        if key.is_empty() || !seen_points.insert(key.clone()) {
            continue;
        }
        // Cloze facts use the term as the answer. That is useful as a recall check but useless
        // as a "key idea" bullet ("Federalist 51 — Federalist 51"), so keep it out of the guide body.
        if normalized(&fact.topic) == key || fact.answer.trim().chars().count() < 8 {
            continue;
        }
        if points.len() >= 8 {
            break;
        }
        points.push(GuidePoint {
            text: fact.answer.trim().to_string(),
            source_title: fact.source_title.clone(),
            source_excerpt: fact.source_excerpt.clone(),
        });
        if terms.len() < 8
            && normalized(&fact.topic) != key
            && fact.answer.trim().chars().count() >= 8
        {
            terms.push(GuideTerm {
                term: fact.topic.trim().to_string(),
                definition: fact.answer.chars().take(260).collect(),
            });
        }
        if !source_titles.iter().any(|t| t == &fact.source_title) {
            source_titles.push(fact.source_title.clone());
        }
    }
    // Two checks per section: one conceptual multiple choice where possible, one recall.
    let mut checks: Vec<QuizQuestion> = Vec::new();
    let mut used = 0;
    let check_facts: Vec<&Fact> = facts
        .iter()
        .filter(|f| normalized(&f.answer) != normalized(&f.topic))
        .collect();
    let check_facts: Vec<&Fact> = if check_facts.is_empty() {
        facts.iter().collect()
    } else {
        check_facts
    };
    for fact in check_facts {
        if checks.len() >= 2 {
            break;
        }
        if used == 1 && facts.len() > 1 {
            // The second check is short answer even if a distractor pool exists.
            checks.push(QuizQuestion {
                id: new_id("gq"),
                kind: "short_answer".into(),
                prompt: fact.question.clone(),
                options: Vec::new(),
                answer: fact.answer.clone(),
                explanation: fact.explanation.clone(),
                topic: fact.topic.clone(),
                source_document_id: fact.source_document_id.clone(),
                source_title: fact.source_title.clone(),
                source_excerpt: fact.source_excerpt.clone(),
            });
        } else {
            checks.push(check_for(
                fact,
                all_answers,
                seed + used,
                &fact.source_title,
            ));
        }
        used += 1;
    }
    GuideSection {
        id: format!("{guide_id}_sec{index}"),
        title,
        intro,
        points,
        terms,
        checks,
        source_titles,
    }
}

/// Builds or refreshes the guide for a subject/event. Safe to call repeatedly.
pub fn generate_for(
    data: &mut LearnerData,
    subject_id: &str,
    event_id: Option<&str>,
    topic: &str,
    doc_ids: &[String],
    quiz_id: Option<&str>,
    deck_id: Option<&str>,
) -> GuideGenerated {
    let Some(subject) = data.subject(subject_id) else {
        return GuideGenerated {
            needs_input: true,
            note: "That class no longer exists.".into(),
            ..Default::default()
        };
    };
    let subject_name = subject.name.clone();
    let event = event_id.and_then(|id| data.events.iter().find(|e| e.id == id));
    let event_title = event
        .map(|e| e.title.clone())
        .unwrap_or_else(|| topic.to_string());
    let notes = event.map(|e| e.notes.clone()).unwrap_or_default();
    let chunks = materials::source_chunks(data, subject_id, doc_ids, &notes);
    if chunks.is_empty() {
        return GuideGenerated {
            needs_input: true,
            note: format!(
                "I don't have usable {subject_name} material yet. Upload the review sheet, notes or assignment instructions and I will build the guide from those."
            ),
            ..Default::default()
        };
    }
    let source_titles: Vec<String> = chunks.iter().map(|c| c.title.clone()).collect();
    let mut facts: Vec<Fact> = Vec::new();
    for chunk in &chunks {
        facts.extend(materials::extract_facts(chunk, &event_title));
    }
    let mut seen = HashSet::new();
    facts.retain(|f| {
        let key = format!("{}|{}", normalized(&f.question), normalized(&f.answer));
        seen.insert(key) && f.answer.len() >= 2
    });
    if facts.len() < 3 {
        return GuideGenerated {
            needs_input: true,
            note: format!(
                "I could read the file but found only {} clear review statement{}. Add a fuller review sheet or notes and I will build a proper guide.",
                facts.len(),
                if facts.len() == 1 { "" } else { "s" }
            ),
            source_titles,
            ..Default::default()
        };
    }
    facts.truncate(36);

    let generation_key = format!(
        "{}:{}:{}",
        subject_id,
        event_id.unwrap_or("none"),
        normalized(topic).chars().take(60).collect::<String>()
    );
    let existing = data
        .guides
        .iter()
        .position(|g| !g.archived && g.generation_key == generation_key);
    let guide_id = existing
        .map(|i| data.guides[i].id.clone())
        .unwrap_or_else(|| new_id("guide"));
    let title = if topic.trim().is_empty() {
        format!("{subject_name} study guide")
    } else {
        format!("{topic} study guide")
    };
    let all_answers: Vec<String> = facts
        .iter()
        .filter(|f| {
            normalized(&f.answer) != normalized(&f.topic) && f.answer.trim().chars().count() >= 8
        })
        .map(|f| f.answer.clone())
        .collect();
    let groups = section_groups(&chunks, &facts);
    let sections: Vec<GuideSection> = groups
        .iter()
        .enumerate()
        .map(|(i, (section_title, intro, group_facts))| {
            build_section(
                section_title.clone(),
                intro.clone(),
                group_facts,
                &all_answers,
                i,
                &guide_id,
                i,
            )
        })
        .filter(|s| !s.points.is_empty())
        .collect();
    let t = now();
    let guide = StudyGuide {
        id: guide_id.clone(),
        subject_id: subject_id.to_string(),
        title: title.clone(),
        description: format!(
            "A guided read of {}. {} section{} with quick checks and a final practice quiz.",
            source_titles.join(", "),
            sections.len(),
            if sections.len() == 1 { "" } else { "s" }
        ),
        topic: topic.to_string(),
        event_id: event_id.map(str::to_string),
        source_document_ids: chunks
            .iter()
            .filter_map(|c| c.document_id.clone())
            .collect(),
        sections: sections.clone(),
        quiz_id: quiz_id.map(str::to_string),
        deck_id: deck_id.map(str::to_string),
        generation_key,
        created_at: existing.map(|i| data.guides[i].created_at).unwrap_or(t),
        updated_at: t,
        archived: false,
    };
    match existing {
        Some(i) => data.guides[i] = guide.clone(),
        None => data.guides.push(guide.clone()),
    }
    GuideGenerated {
        guide: Some(guide),
        needs_input: false,
        note: format!(
            "Built “{}” with {} section{} and {} quick checks.",
            title,
            sections.len(),
            if sections.len() == 1 { "" } else { "s" },
            sections.iter().map(|s| s.checks.len()).sum::<usize>()
        ),
        source_titles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learner::{Document, Subject};

    fn learner() -> LearnerData {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        d.documents.push(Document {
            id: "d1".into(),
            subject_id: Some("gov".into()),
            title: "Government review guide".into(),
            content: "Federalist 51: separation of powers and checks and balances protect liberty.\nBrutus 1: a large republic threatens state power and individual liberty.\nCitizens United: independent political spending is protected speech.".into(),
            doc_type: "review_guide".into(),
            processing_status: "ready".into(),
            ..Default::default()
        });
        d
    }

    #[test]
    fn builds_sections_with_checks() {
        let mut d = learner();
        let out = generate_for(&mut d, "gov", None, "Federalist 51", &[], None, None);
        assert!(!out.needs_input);
        let g = out.guide.unwrap();
        assert!(!g.sections.is_empty());
        assert!(g.sections.iter().all(|s| !s.checks.is_empty()));
        assert_eq!(d.guides.len(), 1);
    }

    #[test]
    fn is_idempotent_and_links_quiz() {
        let mut d = learner();
        let first = generate_for(
            &mut d,
            "gov",
            None,
            "Government exam",
            &[],
            Some("quiz_1"),
            Some("deck_1"),
        )
        .guide
        .unwrap();
        let second = generate_for(
            &mut d,
            "gov",
            None,
            "Government exam",
            &[],
            Some("quiz_2"),
            Some("deck_2"),
        )
        .guide
        .unwrap();
        assert_eq!(d.guides.len(), 1);
        assert_eq!(first.id, second.id);
        assert_eq!(second.quiz_id.as_deref(), Some("quiz_2"));
    }

    #[test]
    fn refuses_thin_material() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        d.documents.push(Document {
            id: "d1".into(),
            subject_id: Some("gov".into()),
            title: "One note".into(),
            content: "Federalist 51: separation of powers protects liberty.".into(),
            processing_status: "ready".into(),
            ..Default::default()
        });
        let out = generate_for(&mut d, "gov", None, "Exam", &[], None, None);
        assert!(out.needs_input);
        assert!(d.guides.is_empty());
    }
}
