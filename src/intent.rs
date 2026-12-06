//! What the student is asking for, decided without the model.
//!
//! Chalk's model is small and local. Left alone with 40+ tools it tends to narrate ("Let me run
//! the preparation workflow…") instead of calling one. So the server does the cheap part itself:
//! it classifies the request, offers only the handful of tools that make sense, insists on a tool
//! call for action requests, and — if the model still won't act — runs the obvious read-only/prepare
//! tool itself. Everything here is plain string logic with tests.

use serde_json::{Value, json};

use crate::learner::LearnerData;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Prepare,
    Canvas,
    Plan,
    Practice,
    /// "Quiz me" is a live tutoring flow, not a request to create a quiz artifact.
    QuizMe,
    Guide,
    Memory,
    Progress,
    Learn,
}

#[derive(Clone, Debug)]
pub struct Intent {
    pub groups: Vec<Group>,
    /// The student wants something *done* (so the model must call a tool), not just explained.
    pub actionable: bool,
}

impl Intent {
    pub fn has(&self, g: Group) -> bool {
        self.groups.contains(&g)
    }

    /// A request to explain something, with no action attached. These turns should answer
    /// first and can skip the calendar/tool machinery that only matters for planning.
    pub fn teach_only(&self) -> bool {
        !self.actionable && self.has(Group::Learn)
    }
}

fn any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| text.contains(n))
}

/// Whole-word match so "test" doesn't fire inside "latest" and "due" not inside "reduce".
fn word(text: &str, w: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .any(|t| t == w)
}

fn any_word(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| word(text, w))
}

pub fn classify(message: &str, in_class: bool) -> Intent {
    let m = message.to_lowercase();
    let mut groups = Vec::new();

    let prepare = any(
        &m,
        &[
            "get me ready",
            "get ready",
            "prepare",
            "prep for",
            "prep me",
            "study for",
            "study guide",
            "review for",
            "ready for",
            "cram",
        ],
    ) || any_word(&m, &["exam", "midterm", "final", "finals", "test"])
        && !any(&m, &["test me", "quiz me"]);
    if prepare {
        groups.push(Group::Prepare);
    }

    let canvas = any(
        &m,
        &[
            "canvas",
            "syllabus",
            "my classes",
            "my courses",
            "my class ",
            "from my school",
            "class materials",
            "course materials",
            "course files",
        ],
    ) || (any_word(&m, &["import", "sync", "pull", "fetch"])
        && any_word(
            &m,
            &[
                "classes",
                "courses",
                "materials",
                "files",
                "assignments",
                "class",
                "course",
            ],
        ))
        || any_word(
            &m,
            &[
                "assignment",
                "assignments",
                "homework",
                "due",
                "deadline",
                "deadlines",
                "modules",
            ],
        );
    if canvas {
        groups.push(Group::Canvas);
    }

    let plan = any(
        &m,
        &[
            "schedule",
            "calendar",
            "remind me",
            "reschedule",
            "study session",
            "time block",
            "plan my",
            "plan the",
            "this week",
            "next week",
            "what's on",
            "whats on",
            "what do i have",
        ],
    ) || any_word(&m, &["plan", "agenda", "tomorrow", "today"]);
    if plan {
        groups.push(Group::Plan);
    }

    let quiz_me = any(
        &m,
        &[
            "quiz me",
            "test me",
            "drill me",
            "practice quiz me",
            "ask me questions",
            "questions from memory",
            "pop quiz",
        ],
    ) || (any_word(&m, &["quiz", "test"]) && any_word(&m, &["me", "myself"]));
    if quiz_me {
        groups.push(Group::QuizMe);
    }
    let practice = any(
        &m,
        &[
            "flashcard",
            "flash card",
            "make a quiz",
            "make me a quiz",
            "create a quiz",
            "build a quiz",
            "make cards",
            "review cards",
            "due cards",
        ],
    ) || (any_word(&m, &["quiz", "quizzes", "cards", "deck", "decks"]) && !quiz_me);
    if practice {
        groups.push(Group::Practice);
    }
    let guide = any(
        &m,
        &[
            "study guide",
            "review guide",
            "make a guide",
            "build a guide",
            "guided review",
        ],
    );
    if guide {
        groups.push(Group::Guide);
    }

    let memory = any(
        &m,
        &[
            "remember that",
            "remember i",
            "don't forget",
            "forget that",
            "i prefer",
            "call me ",
            "i learn best",
            "note that",
        ],
    );
    if memory {
        groups.push(Group::Memory);
    }

    let progress = any(
        &m,
        &[
            "my progress",
            "how am i doing",
            "my grades",
            "my stats",
            "my streak",
            "weak spots",
            "weakest",
        ],
    );
    if progress {
        groups.push(Group::Progress);
    }

    let learn = any(
        &m,
        &[
            "explain",
            "what is",
            "what are",
            "what does",
            "how does",
            "how do ",
            "why ",
            "teach me",
            "help me understand",
            "define",
            "difference between",
            "summarize",
            "summarise",
            "walk me through",
        ],
    ) || in_class && m.trim_end().ends_with('?');
    if learn {
        groups.push(Group::Learn);
    }

    let only_learn = groups == [Group::Learn];
    // "Explain X, then quiz me" is a teaching flow, not an artifact request: the tutor should
    // answer first and ask the quiz questions in chat. It must not be forced into a tool call.
    let teaching_flow = groups.contains(&Group::Learn)
        && groups.iter().all(|g| {
            matches!(
                g,
                Group::Learn | Group::Practice | Group::QuizMe | Group::Guide
            )
        });
    let actionable = !groups.is_empty() && !only_learn && !teaching_flow;

    Intent { groups, actionable }
}

/// The student named Canvas explicitly (so "connect Canvas first" beats a generic answer).
pub fn mentions_canvas(message: &str) -> bool {
    let m = message.to_lowercase();
    word(&m, "canvas") || m.contains("my school") && any_word(&m, &["import", "pull", "sync"])
}

/// Tools worth offering for this turn, in priority order, capped so a 2B model can choose well.
/// Names that don't exist in the current tool list (e.g. Canvas tools when Canvas isn't connected)
/// are dropped by the caller.
pub fn tool_names(intent: &Intent, in_class: bool, calendar_write: bool) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    let mut push = |names: &[&'static str]| {
        for n in names {
            if !out.contains(n) {
                out.push(n);
            }
        }
    };
    // The one question tool belongs in every turn; a missing detail must never dead-end.
    // The exception is a live "quiz me" turn: start_quiz *is* the question flow, and offering
    // ask_student alongside it invites the model to improvise a quiz instead of using it.
    if !(intent.has(Group::QuizMe) && !intent.teach_only()) {
        push(&["ask_student"]);
    }
    if intent.has(Group::Prepare) {
        push(&[
            "prepare_exam_or_workflow",
            "create_study_guide",
            "search_resources",
            "list_resources",
            "create_flashcards",
            "create_quiz",
            "generate_study_materials",
            "create_study_session",
            "handoff_to_tutor",
            "notify_scheduler",
            "plan_scheduler_checkins",
        ]);
    }
    if intent.has(Group::QuizMe) && !intent.teach_only() {
        push(&["start_quiz", "search_resources", "list_resources"]);
    }
    if intent.has(Group::Guide) {
        push(&[
            "create_study_guide",
            "read_guide",
            "generate_study_materials",
            "prepare_exam_or_workflow",
            "search_resources",
            "handoff_to_tutor",
        ]);
    }
    if intent.has(Group::Canvas) {
        push(&[
            "canvas_list_courses",
            "canvas_import_course",
            "canvas_course_overview",
            "canvas_read",
            "get_canvas_assignments",
        ]);
    }
    if intent.has(Group::Plan) {
        push(&[
            "get_week_overview",
            "list_calendar_events",
            "create_study_session",
            "plan_study_week",
        ]);
        if calendar_write {
            push(&[
                "create_calendar_event",
                "update_calendar_event",
                "delete_calendar_event",
            ]);
        } else {
            push(&["propose_calendar_change"]);
        }
    }
    if intent.has(Group::Practice) && !intent.teach_only() {
        push(&[
            "start_quiz",
            "list_due_reviews",
            "create_flashcards",
            "create_quiz",
            "create_study_guide",
            "search_resources",
            "grade_review_item",
            "log_attempt",
            "generate_study_materials",
        ]);
    }
    if intent.has(Group::Memory) {
        push(&[
            "remember",
            "update_memory",
            "forget_memory",
            "search_memory",
        ]);
    }
    if intent.has(Group::Progress) {
        push(&["get_progress", "get_week_overview", "list_due_reviews"]);
    }
    if intent.has(Group::Learn) {
        // An explanation is not a request to make artifacts. Keep the model on the source
        // material instead of tempting it into a tool call that delays the answer.
        push(&["search_resources", "read_resource"]);
    } else if in_class {
        push(&[
            "search_resources",
            "read_resource",
            "create_review_item",
            "create_flashcards",
        ]);
    }
    // Always available: the basics, including a deliberate handoff to a class tutor.
    push(&[
        "get_week_overview",
        "search_resources",
        "list_resources",
        "handoff_to_tutor",
    ]);
    out.truncate(12);
    out
}

/// Case-insensitive, forgiving match of a class mentioned in free text ("gov exam", "AP bio").
pub fn match_subject(data: &LearnerData, text: &str) -> Option<String> {
    let t = text.to_lowercase();
    let mut best: Option<(usize, String)> = None;
    for s in data.active_subjects() {
        let name = s.name.to_lowercase();
        let mut score = 0usize;
        if !name.is_empty() && t.contains(&name) {
            score = 100 + name.len();
        } else {
            // Token overlap and prefix ("gov" → "government").
            for tok in name
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| w.len() >= 3)
            {
                if word(&t, tok) {
                    score += 10 + tok.len();
                } else if t
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w.len() >= 3 && tok.starts_with(w))
                {
                    score += 5;
                }
            }
        }
        if score > 0 && best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, s.id.clone()));
        }
    }
    best.map(|(_, id)| id)
}

/// If the model refuses to act on an action request even after being told twice, do the obvious
/// tool call on its behalf. Only safe tools: reads and "prepare" workflows.
pub fn fallback_call(
    intent: &Intent,
    message: &str,
    data: &LearnerData,
    scope_subject: Option<&str>,
    canvas_connected: bool,
) -> Option<(&'static str, Value)> {
    let m = message.to_lowercase();
    let subject = scope_subject
        .map(str::to_string)
        .or_else(|| match_subject(data, &m));
    if intent.has(Group::Prepare) {
        return subject.map(|s| ("prepare_exam_or_workflow", json!({ "subject_id": s })));
    }
    if intent.has(Group::QuizMe) {
        let mut args = json!({});
        if let Some(s) = &subject {
            args["subject_id"] = json!(s);
        }
        return Some(("start_quiz", args));
    }
    if intent.has(Group::Guide) {
        let mut args = json!({});
        if let Some(s) = &subject {
            args["subject_id"] = json!(s);
        }
        return Some(("create_study_guide", args));
    }
    if intent.has(Group::Canvas) && canvas_connected {
        if any_word(&m, &["import", "pull", "sync", "bring", "fetch", "add"]) {
            // Pull the materials of every class (or the one named) into the library.
            let course = subject
                .as_deref()
                .and_then(|id| data.subject(id))
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "all".to_string());
            return Some(("canvas_import_course", json!({ "course": course })));
        }
        if any(&m, &["my classes", "my courses"]) {
            return Some(("canvas_list_courses", json!({})));
        }
        return Some(("get_canvas_assignments", json!({})));
    }
    if intent.has(Group::Practice) {
        let mut args = json!({});
        if let Some(s) = subject {
            args["subject_id"] = json!(s);
        }
        return Some(("list_due_reviews", args));
    }
    if intent.has(Group::Progress) {
        return Some(("get_progress", json!({})));
    }
    if intent.has(Group::Plan) {
        return Some(("get_week_overview", json!({})));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exam_prep_is_actionable() {
        let i = classify(
            "I have a government exam on Friday, get me ready for it",
            false,
        );
        assert!(i.has(Group::Prepare));
        assert!(i.actionable);
    }

    #[test]
    fn plain_explanations_are_not_actions() {
        let i = classify("explain the electoral college", true);
        assert!(i.has(Group::Learn));
        assert!(!i.actionable);
        assert!(i.teach_only());
        let names = tool_names(&i, true, false);
        assert!(names.contains(&"search_resources"));
        assert!(!names.contains(&"create_flashcards"));
        assert!(!names.contains(&"create_quiz"));
    }

    #[test]
    fn canvas_requests_pick_canvas_tools() {
        let i = classify("pull my classes from canvas", false);
        assert!(i.has(Group::Canvas));
        assert!(i.actionable);
        let names = tool_names(&i, false, false);
        assert!(names.contains(&"canvas_import_course"));
        assert!(names.contains(&"ask_student"));
        assert!(names.len() <= 12);
    }

    #[test]
    fn canvas_mentions() {
        assert!(mentions_canvas("pull my classes from Canvas"));
        assert!(!mentions_canvas("what's due this week"));
    }

    #[test]
    fn whole_word_matching() {
        // "latest" must not trigger the exam intent via "test"; "reduce" must not be "due".
        let i = classify("what's the latest on how to reduce stress", false);
        assert!(!i.has(Group::Prepare));
        assert!(!i.has(Group::Canvas));
    }

    #[test]
    fn quiz_me_is_an_interactive_quiz_not_prepare() {
        let i = classify("quiz me on chapter 4", true);
        assert!(i.has(Group::QuizMe));
        assert!(!i.has(Group::Practice));
        assert!(!i.has(Group::Prepare));
        assert!(tool_names(&i, true, false).contains(&"start_quiz"));
    }

    #[test]
    fn explain_then_quiz_is_a_teaching_flow_not_a_tool_request() {
        let i = classify("explain Federalist 51 in detail, then quiz me", true);
        assert!(i.has(Group::Learn));
        assert!(i.has(Group::QuizMe));
        assert!(i.teach_only());
        assert!(!i.actionable);
        let names = tool_names(&i, true, false);
        assert!(!names.contains(&"create_quiz"));
        assert!(!names.contains(&"generate_study_materials"));
    }

    #[test]
    fn calendar_tools_follow_permission() {
        let i = classify("schedule a study session tomorrow", false);
        assert!(tool_names(&i, false, true).contains(&"create_calendar_event"));
        assert!(tool_names(&i, false, false).contains(&"propose_calendar_change"));
    }

    #[test]
    fn matches_classes_loosely() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(crate::learner::Subject {
            id: "s1".into(),
            name: "AP Government".into(),
            ..Default::default()
        });
        d.subjects.push(crate::learner::Subject {
            id: "s2".into(),
            name: "Biology".into(),
            ..Default::default()
        });
        assert_eq!(match_subject(&d, "gov exam friday").as_deref(), Some("s1"));
        assert_eq!(match_subject(&d, "my biology test").as_deref(), Some("s2"));
        assert_eq!(match_subject(&d, "something unrelated"), None);
    }

    #[test]
    fn fallback_prepares_a_matched_class() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(crate::learner::Subject {
            id: "s1".into(),
            name: "Government".into(),
            ..Default::default()
        });
        let i = classify("get me ready for my government exam", false);
        let (name, args) =
            fallback_call(&i, "get me ready for my government exam", &d, None, false).unwrap();
        assert_eq!(name, "prepare_exam_or_workflow");
        assert_eq!(args["subject_id"], "s1");
    }
}
