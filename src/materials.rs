//! Study-material generation grounded in the student's own course material.
//!
//! The deterministic generator extracts definitions, review-sheet pairs and
//! cloze sentences verbatim from uploaded documents. Every card and question
//! keeps a source title and excerpt. A model can improve wording, but it is not
//! allowed to invent facts when material exists. When there is no usable source,
//! generation reports that it needs material instead of producing generic trivia.

use std::collections::HashSet;

use crate::{
    learner::{LearnerData, ReviewItem, new_id, now, today_local},
    workspace::{FlashcardDeck, Quiz, QuizQuestion},
};

#[derive(Debug, Clone, Default)]
pub struct SourceChunk {
    pub document_id: Option<String>,
    pub title: String,
    pub text: String,
    #[allow(dead_code)]
    pub doc_type: String,
}

#[derive(Debug, Clone)]
pub(crate) struct Fact {
    pub(crate) topic: String,
    pub(crate) question: String,
    pub(crate) answer: String,
    pub(crate) explanation: String,
    pub(crate) source_title: String,
    pub(crate) source_document_id: Option<String>,
    pub(crate) source_excerpt: String,
}

#[derive(Debug, Clone, Default)]
pub struct Generated {
    pub deck: Option<FlashcardDeck>,
    pub quiz: Option<Quiz>,
    pub new_cards: usize,
    pub new_questions: usize,
    pub needs_input: bool,
    pub note: String,
    pub source_titles: Vec<String>,
}

pub(crate) fn normalized(s: &str) -> String {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 1)
        .collect::<Vec<_>>()
        .join(" ")
}

fn clean_term(s: &str) -> Option<String> {
    let t = s
        .trim()
        .trim_matches([
            '*', '_', '`', '"', '\'', '(', ')', '[', ']', '.', ',', ';', ':',
        ])
        .trim();
    if t.len() < 3 || t.len() > 72 {
        return None;
    }
    if t.split_whitespace().count() > 9 {
        return None;
    }
    if t.to_lowercase().starts_with("http") {
        return None;
    }
    Some(t.to_string())
}

fn clean_answer(s: &str) -> Option<String> {
    let t = s.trim().trim_matches(['*', '_', '`', '"', '\'']).trim();
    if t.len() < 8 || t.len() > 420 {
        return None;
    }
    if t.split_whitespace().count() < 2 {
        return None;
    }
    Some(t.to_string())
}

fn looks_like_sentence(s: &str) -> bool {
    let words = s.split_whitespace().count();
    words >= 5 && words <= 45 && s.chars().any(|c| c.is_ascii_alphabetic())
}

fn topic_from(text: &str, fallback: &str) -> String {
    // Prefer a short heading-like line, otherwise the document/event title.
    for line in text.lines().take(12) {
        let t = line.trim().trim_matches(['#', '*', ' ']);
        if (3..=60).contains(&t.len()) && t.split_whitespace().count() <= 7 {
            let lower = t.to_lowercase();
            if !lower.contains("review")
                && !lower.contains("study guide")
                && !lower.contains("name:")
                && !lower.contains("date:")
                && !lower.contains("period")
            {
                return t.to_string();
            }
        }
    }
    fallback.to_string()
}

/// Extracts candidate facts from text. Public for tests and agent tooling.
pub fn extract_facts(chunk: &SourceChunk, topic_hint: &str) -> Vec<Fact> {
    let mut facts: Vec<Fact> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let topic_default = topic_from(&chunk.text, topic_hint);
    let lines: Vec<&str> = chunk
        .text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    // Explicit pairs and definitions first: these are the highest-quality facts.
    for (i, line) in lines.iter().enumerate() {
        if line.len() > 500 {
            continue;
        }
        let mut pair: Option<(&str, &str)> = None;
        for sep in [" — ", " – ", " - ", ": ", " is ", " refers to ", " means "] {
            if let Some((left, right)) = line.split_once(sep) {
                // Avoid turning a normal sentence with "is" into a bogus term.
                if sep == " is " && left.split_whitespace().count() > 4 {
                    continue;
                }
                pair = Some((left, right));
                break;
            }
        }
        if let Some((term, answer)) = pair {
            let term_clean = clean_term(term);
            let answer_clean = clean_answer(answer);
            if let (Some(term), Some(answer)) = (term_clean, answer_clean) {
                let answer_lower = answer.to_lowercase();
                // Headings such as "US Government — Unit 4 Review" are not facts.
                if answer_lower.contains("review") && answer.split_whitespace().count() <= 5 {
                    continue;
                }
                let key = format!("{}|{}", term.to_lowercase(), answer.to_lowercase());
                if seen.insert(key) {
                    facts.push(Fact {
                        topic: term.clone(),
                        // Concept-level stem: the student has to choose the explanation that
                        // actually fits the term, not just recognise a definition.
                        question: format!(
                            "Which statement best explains the role of “{term}” in this material?"
                        ),
                        answer: answer.clone(),
                        explanation: format!("From {}: {term} — {answer}", chunk.title),
                        source_title: chunk.title.clone(),
                        source_document_id: chunk.document_id.clone(),
                        source_excerpt: line.to_string(),
                    });
                }
            }
        }
        // Q: ... A: ... style review sheets.
        let lower = line.to_lowercase();
        if (lower.starts_with("q:") || lower.starts_with("question:")) && i + 1 < lines.len() {
            let q = line
                .split_once(':')
                .map(|(_, q)| q.trim())
                .unwrap_or("")
                .to_string();
            let next = lines[i + 1];
            let a = next
                .strip_prefix("A:")
                .or_else(|| next.strip_prefix("a:"))
                .or_else(|| next.strip_prefix("Answer:"))
                .unwrap_or(next)
                .trim()
                .to_string();
            if q.len() > 6 && a.len() > 3 {
                let key = format!("q|{}", normalized(&q));
                if seen.insert(key) {
                    facts.push(Fact {
                        topic: topic_default.clone(),
                        question: q,
                        answer: a.clone(),
                        explanation: format!("Answer from the review material “{}”.", chunk.title),
                        source_title: chunk.title.clone(),
                        source_document_id: chunk.document_id.clone(),
                        source_excerpt: format!("{line} {next}"),
                    });
                }
            }
        }
    }

    // Definitions embedded in prose: "X refers to Y"; handled above. Now use
    // cloze sentences whose key term is explicit.
    if facts.len() < 10 {
        for line in &lines {
            let line = line
                .trim_start_matches(|c: char| {
                    c.is_ascii_digit() || matches!(c, '-' | '*' | '•' | ')' | '.')
                })
                .trim();
            if !looks_like_sentence(line) || line.len() > 420 {
                continue;
            }
            let lower_line = line.to_lowercase();
            if lower_line.contains("review") && lower_line.split_whitespace().count() <= 8 {
                continue;
            }
            let Some((term, question, answer)) = cloze_candidate(line) else {
                continue;
            };
            let key = format!("cloze|{}", normalized(&question));
            if !seen.insert(key) {
                continue;
            }
            facts.push(Fact {
                topic: term,
                question,
                answer,
                explanation: format!("Verbatim from “{}”: {}", chunk.title, line),
                source_title: chunk.title.clone(),
                source_document_id: chunk.document_id.clone(),
                source_excerpt: line.to_string(),
            });
            if facts.len() >= 18 {
                break;
            }
        }
    }

    // Keep only facts that look like course content, not page furniture.
    facts.retain(|f| {
        let lower = f.question.to_lowercase();
        !lower.starts_with("page ")
            && !lower.starts_with("name:")
            && !lower.starts_with("date:")
            && !lower.starts_with("period")
            && f.answer.trim().len() >= 2
    });
    facts.truncate(24);
    facts
}

fn cloze_candidate(line: &str) -> Option<(String, String, String)> {
    // Choose a meaningful named phrase: a capitalised run, including numbers
    // and short connectors ("Checks and balances", "Federalist 51").
    let words: Vec<&str> = line.split_whitespace().collect();
    let mut best: Option<String> = None;
    let mut i = 0;
    while i < words.len() {
        let clean = words[i].trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
        let starts_key = clean
            .chars()
            .next()
            .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit());
        if clean.len() < 3 || !starts_key {
            i += 1;
            continue;
        }
        let mut phrase: Vec<String> = vec![clean.to_string()];
        let mut j = i + 1;
        while j < words.len() && phrase.len() < 5 {
            let next = words[j].trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
            if next.is_empty() {
                break;
            }
            let lower = next.to_lowercase();
            let connector = matches!(lower.as_str(), "and" | "of" | "the" | "v" | "&");
            let next_is_key = words
                .get(j + 1)
                .and_then(|w| {
                    w.trim_matches(|c: char| !c.is_alphanumeric())
                        .chars()
                        .next()
                })
                .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit());
            let starts_key = next
                .chars()
                .next()
                .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit());
            if connector && next_is_key {
                phrase.push(next.to_string());
                j += 1;
                continue;
            }
            if starts_key {
                phrase.push(next.to_string());
                j += 1;
                continue;
            }
            break;
        }
        let candidate = phrase.join(" ");
        if candidate.len() >= 3
            && !matches!(
                candidate.to_lowercase().as_str(),
                "this" | "that" | "these" | "those" | "there" | "their" | "chapter"
            )
            && best.as_ref().is_none_or(|b| candidate.len() > b.len())
        {
            best = Some(candidate);
        }
        i = j.max(i + 1);
    }
    let term = best?;
    let question = line.replacen(&term, "_____", 1);
    if question == line || !question.contains("_____") {
        return None;
    }
    Some((
        term.clone(),
        format!("Complete the statement from your course material: {question}"),
        term,
    ))
}

fn distractors(answer: &str, pool: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for candidate in pool {
        if candidate.eq_ignore_ascii_case(answer) || candidate.len() < 2 {
            continue;
        }
        if out.iter().any(|x| x.eq_ignore_ascii_case(candidate)) {
            continue;
        }
        out.push(candidate.clone());
        if out.len() >= 3 {
            break;
        }
    }
    out
}

fn build_questions(facts: &[Fact]) -> Vec<QuizQuestion> {
    let pool: Vec<String> = facts
        .iter()
        .filter(|f| {
            normalized(&f.answer) != normalized(&f.topic) && f.answer.trim().chars().count() >= 8
        })
        .map(|f| f.answer.clone())
        .collect();
    let mut questions = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (i, f) in facts.iter().enumerate() {
        let key = normalized(&f.question);
        if !seen.insert(key) {
            continue;
        }
        let cloze = normalized(&f.answer) == normalized(&f.topic);
        if i % 3 == 2 || cloze {
            questions.push(QuizQuestion {
                id: new_id("q"),
                kind: "short_answer".into(),
                prompt: f.question.clone(),
                options: Vec::new(),
                answer: f.answer.clone(),
                explanation: f.explanation.clone(),
                topic: f.topic.clone(),
                source_document_id: f.source_document_id.clone(),
                source_title: f.source_title.clone(),
                source_excerpt: f.source_excerpt.clone(),
            });
        } else {
            // Distractors must be plausible *answers*, not terms or headings. If the source
            // doesn't contain enough comparable answers, a short-answer question is more honest
            // than a multiple-choice item with category-mismatched options.
            let mut options = distractors(&f.answer, &pool);
            // Three options (two plausible distractors + the answer) is the honest floor for a
            // small source. More material produces four or five.
            if options.len() < 2 {
                questions.push(QuizQuestion {
                    id: new_id("q"),
                    kind: "short_answer".into(),
                    prompt: f.question.clone(),
                    options: Vec::new(),
                    answer: f.answer.clone(),
                    explanation: f.explanation.clone(),
                    topic: f.topic.clone(),
                    source_document_id: f.source_document_id.clone(),
                    source_title: f.source_title.clone(),
                    source_excerpt: f.source_excerpt.clone(),
                });
                if questions.len() >= 12 {
                    break;
                }
                continue;
            }
            options.push(f.answer.clone());
            // Deterministic rotation, so the answer is not always A.
            let shift = i % options.len();
            options.rotate_left(shift);
            questions.push(QuizQuestion {
                id: new_id("q"),
                kind: "multiple_choice".into(),
                prompt: f.question.clone(),
                options,
                answer: f.answer.clone(),
                explanation: f.explanation.clone(),
                topic: f.topic.clone(),
                source_document_id: f.source_document_id.clone(),
                source_title: f.source_title.clone(),
                source_excerpt: f.source_excerpt.clone(),
            });
        }
        if questions.len() >= 12 {
            break;
        }
    }
    questions
}

pub(crate) fn source_chunks(
    data: &LearnerData,
    subject_id: &str,
    doc_ids: &[String],
    event_notes: &str,
) -> Vec<SourceChunk> {
    let mut chunks = Vec::new();
    for d in &data.documents {
        let usable = d.processing_status == "ready"
            || (d.processing_status.is_empty() && !d.content.trim().is_empty());
        if !usable || d.content.trim().len() < 20 {
            continue;
        }
        if d.subject_id.as_deref() != Some(subject_id) && !doc_ids.contains(&d.id) {
            continue;
        }
        if !doc_ids.is_empty() && !doc_ids.contains(&d.id) {
            continue;
        }
        chunks.push(SourceChunk {
            document_id: Some(d.id.clone()),
            title: d.title.clone(),
            text: d.content.clone(),
            doc_type: d.doc_type.clone(),
        });
    }
    if chunks.is_empty() && !event_notes.trim().is_empty() {
        chunks.push(SourceChunk {
            document_id: None,
            title: "Assignment or exam notes".into(),
            text: event_notes.to_string(),
            doc_type: "notes".into(),
        });
    }
    if chunks.is_empty() {
        // Subject memories are student-authored course context, not internet facts.
        let notes: Vec<String> = data
            .memories
            .subject
            .iter()
            .filter(|m| {
                !m.archived
                    && m.subject_id.as_deref() == Some(subject_id)
                    && matches!(
                        m.category.as_str(),
                        "academic" | "resource" | "misconception" | "course"
                    )
            })
            .take(8)
            .map(|m| m.text.clone())
            .collect();
        if !notes.is_empty() {
            chunks.push(SourceChunk {
                document_id: None,
                title: "Saved subject notes".into(),
                text: notes.join("\n"),
                doc_type: "notes".into(),
            });
        }
    }
    chunks
}

/// Generates or extends a deck and quiz for a subject/event, grounded in real
/// sources. Safe to call repeatedly: existing material is extended, not
/// duplicated.
pub fn generate_for(
    data: &mut LearnerData,
    subject_id: &str,
    event_id: Option<&str>,
    topic: &str,
    doc_ids: &[String],
) -> Generated {
    let Some(subject) = data.subject(subject_id) else {
        return Generated {
            needs_input: true,
            note: "That subject no longer exists.".into(),
            ..Default::default()
        };
    };
    let subject_name = subject.name.clone();
    let event = event_id
        .and_then(|id| data.events.iter().find(|e| e.id == id))
        .cloned();
    let event_title = event
        .as_ref()
        .map(|e| e.title.clone())
        .unwrap_or_else(|| topic.to_string());
    let notes = event.as_ref().map(|e| e.notes.clone()).unwrap_or_default();
    let chunks = source_chunks(data, subject_id, doc_ids, &notes);
    if chunks.is_empty() {
        return Generated {
            needs_input: true,
            note: format!(
                "I don't have usable course material for {subject_name} yet. Upload the review sheet, notes or assignment instructions and I will build materials from those instead of guessing."
            ),
            ..Default::default()
        };
    }
    let source_titles: Vec<String> = chunks.iter().map(|c| c.title.clone()).collect();
    let mut facts: Vec<Fact> = Vec::new();
    for chunk in &chunks {
        facts.extend(extract_facts(chunk, &event_title));
    }
    // Deduplicate across documents and reject very short/trivial answers.
    let mut seen = HashSet::new();
    facts.retain(|f| {
        let key = format!("{}|{}", normalized(&f.question), normalized(&f.answer));
        seen.insert(key) && f.answer.len() >= 2
    });
    if facts.len() < 3 {
        return Generated {
            needs_input: true,
            note: format!(
                "I could read the file but found only {} clear definition or review statement{}. That is not enough to build reliable study material. Adding a fuller review sheet or a few notes will let me do this properly.",
                facts.len(),
                if facts.len() == 1 { "" } else { "s" }
            ),
            source_titles,
            ..Default::default()
        };
    }
    facts.truncate(24);

    let generation_key = format!(
        "{}:{}:{}",
        subject_id,
        event_id.unwrap_or("none"),
        normalized(topic).chars().take(60).collect::<String>()
    );
    let t = now();
    let exact_deck = data
        .decks
        .iter()
        .position(|d| !d.archived && d.generation_key == generation_key);
    let populated_deck = data.decks.iter().position(|d| {
        !d.archived
            && d.subject_id == subject_id
            && d.event_id.as_deref() == event_id
            && !d.card_ids.is_empty()
    });
    // Prefer a deck that actually has cards. Re-running preparation must not report
    // "0 flashcards" while a class deck with the same material sits right next to it.
    let existing_deck_idx = match exact_deck {
        Some(i) if !data.decks[i].card_ids.is_empty() => Some(i),
        _ => populated_deck.or(exact_deck),
    };
    let deck_id = match existing_deck_idx {
        Some(i) => {
            let d = &mut data.decks[i];
            for id in &chunks {
                if let Some(doc_id) = &id.document_id
                    && !d.source_document_ids.contains(doc_id)
                {
                    d.source_document_ids.push(doc_id.clone());
                }
            }
            d.updated_at = t;
            d.id.clone()
        }
        None => {
            let deck = FlashcardDeck {
                id: new_id("deck"),
                subject_id: subject_id.to_string(),
                title: if topic.trim().is_empty() {
                    format!("{subject_name} flashcards")
                } else {
                    format!("{topic} flashcards")
                },
                description: format!("Retrieval cards built from {}.", source_titles.join(", ")),
                topic: topic.to_string(),
                event_id: event_id.map(str::to_string),
                source_document_ids: chunks
                    .iter()
                    .filter_map(|c| c.document_id.clone())
                    .collect(),
                generation_key: generation_key.clone(),
                created_at: t,
                updated_at: t,
                ..Default::default()
            };
            let id = deck.id.clone();
            data.decks.push(deck);
            id
        }
    };

    // Skip cards that already exist for this deck (or identical questions
    // elsewhere in the subject).
    let existing_questions: HashSet<String> = data
        .review_items
        .iter()
        .filter(|r| !r.archived)
        .map(|r| normalized(&r.question))
        .collect();
    let mut new_cards = 0;
    for f in &facts {
        if existing_questions.contains(&normalized(&f.question)) {
            continue;
        }
        let card = ReviewItem {
            id: new_id("rev"),
            subject_id: subject_id.to_string(),
            topic: f.topic.clone(),
            question: f.question.clone(),
            answer: f.answer.clone(),
            due: today_local(),
            interval_days: 0,
            ease: 2.5,
            repetitions: 0,
            lapses: 0,
            last_reviewed: None,
            history: Vec::new(),
            source: "generated".into(),
            archived: false,
            created_at: t,
            updated_at: t,
            deck_id: Some(deck_id.clone()),
            explanation: f.explanation.clone(),
            source_document_id: f.source_document_id.clone(),
            source_title: f.source_title.clone(),
            source_excerpt: f.source_excerpt.clone(),
        };
        if let Some(deck) = data.decks.iter_mut().find(|d| d.id == deck_id) {
            deck.card_ids.push(card.id.clone());
        }
        data.review_items.push(card);
        new_cards += 1;
        if new_cards >= 24 {
            break;
        }
    }

    let questions = build_questions(&facts);
    let existing_quiz_idx = data
        .quizzes
        .iter()
        .position(|q| !q.archived && q.generation_key == generation_key)
        .or_else(|| {
            data.quizzes.iter().position(|q| {
                !q.archived
                    && q.subject_id == subject_id
                    && q.event_id.as_deref() == event_id
                    && !q.questions.is_empty()
            })
        });
    let quiz = match existing_quiz_idx {
        Some(i) => {
            let quiz = &mut data.quizzes[i];
            let existing: HashSet<String> = quiz
                .questions
                .iter()
                .map(|q| normalized(&q.prompt))
                .collect();
            let mut added = 0;
            for q in questions {
                if !existing.contains(&normalized(&q.prompt)) {
                    quiz.questions.push(q);
                    added += 1;
                }
                if quiz.questions.len() >= 12 {
                    break;
                }
            }
            for c in &chunks {
                if let Some(doc_id) = &c.document_id
                    && !quiz.source_document_ids.contains(doc_id)
                {
                    quiz.source_document_ids.push(doc_id.clone());
                }
            }
            quiz.updated_at = t;
            quiz.description = format!("Practice quiz built from {}.", source_titles.join(", "));
            let copy = quiz.clone();
            data.quizzes[i] = copy.clone();
            (copy, added)
        }
        None => {
            let quiz = Quiz {
                id: new_id("quiz"),
                subject_id: subject_id.to_string(),
                title: if topic.trim().is_empty() {
                    format!("{subject_name} practice quiz")
                } else {
                    format!("{topic} practice quiz")
                },
                description: format!("Practice quiz built from {}.", source_titles.join(", ")),
                event_id: event_id.map(str::to_string),
                source_document_ids: chunks
                    .iter()
                    .filter_map(|c| c.document_id.clone())
                    .collect(),
                questions,
                generation_key,
                created_at: t,
                updated_at: t,
                ..Default::default()
            };
            let count = quiz.questions.len();
            let copy = quiz.clone();
            data.quizzes.push(quiz);
            (copy, count)
        }
    };

    if new_cards == 0 && quiz.1 == 0 {
        return Generated {
            deck: data.decks.iter().find(|d| d.id == deck_id).cloned(),
            quiz: Some(quiz.0.clone()),
            new_cards: 0,
            new_questions: 0,
            needs_input: false,
            note: "The existing study material already covers these sources; no duplicate cards were created.".into(),
            source_titles,
        };
    }

    Generated {
        deck: data.decks.iter().find(|d| d.id == deck_id).cloned(),
        quiz: Some(quiz.0.clone()),
        new_cards,
        new_questions: quiz.1,
        needs_input: false,
        note: format!(
            "Prepared {} new flashcard{} and {} practice question{} from {}.",
            new_cards,
            if new_cards == 1 { "" } else { "s" },
            quiz.1,
            if quiz.1 == 1 { "" } else { "s" },
            source_titles.join(", ")
        ),
        source_titles,
    }
}

/// Grade one answer. Multiple choice is exact (the UI sends the chosen option text); short
/// answers use the explainable overlap grader below.
pub fn grade_quiz_answer(question: &QuizQuestion, response: &str) -> bool {
    if question.kind == "multiple_choice" {
        let a = normalized(response);
        return !a.is_empty() && a == normalized(&question.answer);
    }
    grade_answer(question, response)
}

pub fn grade_answer(question: &QuizQuestion, response: &str) -> bool {
    let normalized_response = normalized(response);
    if normalized_response.is_empty() {
        return false;
    }
    let answer = normalized(&question.answer);
    if normalized_response == answer {
        return true;
    }
    // Short answers: accept when the student's response contains the key answer
    // or most of its meaningful terms. This is intentionally explainable.
    let answer_words: Vec<&str> = answer.split_whitespace().filter(|w| w.len() > 2).collect();
    if answer_words.is_empty() {
        return false;
    }
    if normalized_response.contains(&answer) {
        return true;
    }
    let hits = answer_words
        .iter()
        .filter(|w| normalized_response.contains(**w))
        .count();
    hits * 100 / answer_words.len() >= 70
}

/// Identify topics that need reteaching from a completed quiz.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learner::{Document, Subject};

    fn source(text: &str) -> SourceChunk {
        SourceChunk {
            document_id: Some("d1".into()),
            title: "Federalist review".into(),
            text: text.into(),
            doc_type: "review_guide".into(),
        }
    }

    #[test]
    fn extracts_definition_pairs() {
        let facts = extract_facts(
            &source(
                "Federalist 51: argues that separation of powers protects liberty\nBrutus 1 — warns that a large republic threatens state power",
            ),
            "Government",
        );
        assert!(facts.iter().any(|f| f.topic.contains("Federalist 51")));
        assert!(
            facts
                .iter()
                .any(|f| f.answer.to_lowercase().contains("separation of powers"))
        );
    }

    #[test]
    fn generates_grounded_deck_and_quiz_without_duplicates() {
        let mut d = LearnerData::fresh("test");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        d.documents.push(Document {
            id: "d1".into(),
            subject_id: Some("gov".into()),
            title: "Federalist review".into(),
            content: "Federalist 51: separation of powers protects liberty.\nBrutus 1: a large republic threatens state power.\nCitizens United: independent spending is protected speech.".into(),
            processing_status: "ready".into(),
            doc_type: "review_guide".into(),
            ..Default::default()
        });
        let first = generate_for(&mut d, "gov", None, "Government exam", &[]);
        assert!(!first.needs_input);
        assert!(first.new_cards >= 2);
        assert!(first.new_questions >= 1);
        let cards = d.review_items.len();
        let quizzes = d.quizzes.len();
        let second = generate_for(&mut d, "gov", None, "Government exam", &[]);
        assert_eq!(second.new_cards, 0);
        assert_eq!(d.review_items.len(), cards);
        assert_eq!(d.quizzes.len(), quizzes);
    }

    #[test]
    fn multiple_choice_options_are_answers_not_headings() {
        let mut d = LearnerData::fresh("test");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        d.documents.push(Document {
            id: "d1".into(),
            subject_id: Some("gov".into()),
            title: "Government review".into(),
            content: "Federalist 51: separation of powers and checks and balances protect liberty.\nBrutus 1: a large republic threatens state power and individual liberty.\nCitizens United: independent political spending is protected speech.\nMarbury v. Madison established judicial review.".into(),
            processing_status: "ready".into(),
            doc_type: "review_guide".into(),
            ..Default::default()
        });
        let out = generate_for(&mut d, "gov", None, "Government unit 4", &[]);
        let quiz = out.quiz.expect("quiz");
        for q in quiz
            .questions
            .iter()
            .filter(|q| q.kind == "multiple_choice")
        {
            let low_topic = q.topic.to_lowercase();
            for option in &q.options {
                assert!(
                    option.to_lowercase() != low_topic || option == &q.answer,
                    "topic {low_topic:?} leaked as a distractor in {:?}",
                    q.prompt
                );
            }
            assert!(q.options.len() >= 3);
        }
    }

    #[test]
    fn refuses_a_single_unreliable_fact() {
        let mut d = LearnerData::fresh("test");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        d.documents.push(Document {
            id: "d1".into(),
            subject_id: Some("gov".into()),
            title: "Short note".into(),
            content: "Federalist 51: separation of powers protects liberty.".into(),
            processing_status: "ready".into(),
            ..Default::default()
        });
        let out = generate_for(&mut d, "gov", None, "Exam", &[]);
        assert!(out.needs_input);
        assert!(d.review_items.is_empty());
    }

    #[test]
    fn refuses_to_invent_material() {
        let mut d = LearnerData::fresh("test");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        let out = generate_for(&mut d, "gov", None, "Exam", &[]);
        assert!(out.needs_input);
        assert!(d.review_items.is_empty());
    }

    #[test]
    fn grades_short_answers_with_explanation() {
        let q = QuizQuestion {
            answer: "separation of powers protects liberty".into(),
            ..Default::default()
        };
        assert!(grade_answer(&q, "separation of powers protects liberty"));
        assert!(grade_answer(
            &q,
            "It protects liberty through separation of powers"
        ));
        assert!(!grade_answer(&q, "judicial review"));
    }
}
