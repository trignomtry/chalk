//! Evidence-based study science, translated into concrete tutor and scheduling
//! behaviour.
//!
//! The library is not a list of tricks to apply blindly. Each entry records the
//! evidence quality, the conditions where it helps, and where it can backfire.
//! `generate_plan`, `suggested_session` and `weekly_plan_slots` choose methods
//! from the student's actual review load, accuracy, confidence, upcoming exams,
//! available time and the material being studied.

use chrono::Local;
use serde::Serialize;

use crate::learner::{
    self, CalendarEvent, LearnerData, PlanStep, Reflection, ReviewGrade, ReviewItem, StudySession,
    add_days, days_between, new_id, now, session_seconds, today_local,
};

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct Citation {
    pub label: &'static str,
    pub url: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Technique {
    pub id: &'static str,
    pub name: &'static str,
    pub summary: &'static str,
    /// strong, moderate, emerging, or not-supported
    pub evidence: &'static str,
    pub evidence_note: &'static str,
    pub best_for: &'static [&'static str],
    pub avoid_when: &'static [&'static str],
    pub how_to_use: &'static [&'static str],
    pub tutor_instruction: &'static str,
    pub citations: &'static [Citation],
}

static TECHNIQUES: &[Technique] = &[
    Technique {
        id: "retrieval-practice",
        name: "Retrieval practice (practice testing)",
        summary: "Pull information from memory before checking the answer. Testing is a learning event, not just an assessment.",
        evidence: "strong",
        evidence_note: "Large, robust benefits across ages and subjects in meta-analyses; more effective than extra restudying in most comparisons.",
        best_for: &[
            "vocabulary",
            "facts and definitions",
            "math procedures",
            "exam preparation",
            "almost any material with identifiable answers",
        ],
        avoid_when: &[
            "the student has no prior knowledge to retrieve",
            "the questions are so hard that guessing replaces thinking",
        ],
        how_to_use: &[
            "Ask one question at a time and wait for an answer.",
            "Use short-answer or free recall before multiple choice when possible.",
            "Give corrective feedback after the attempt, not before.",
            "Revisit the same idea after a delay rather than repeating it immediately.",
        ],
        tutor_instruction: "Quiz from memory, one question at a time. Do not reveal the answer before the student attempts it. After the attempt, give a concise correction and the reason.",
        citations: &[
            Citation {
                label: "Roediger & Karpicke (2006), Test-enhanced learning, Psychological Science",
                url: "https://doi.org/10.1111/j.1467-9280.2006.01693.x",
            },
            Citation {
                label: "Rowland (2014), meta-analysis of the testing effect, Psychological Bulletin",
                url: "https://doi.org/10.1037/a0037559",
            },
            Citation {
                label: "Adesope et al. (2017), meta-analysis of practice testing, Review of Educational Research",
                url: "https://doi.org/10.3102/0034654316689306",
            },
        ],
    },
    Technique {
        id: "spaced-practice",
        name: "Spaced practice",
        summary: "Spread repetitions across days or weeks instead of massing them. The best gap grows with how long the knowledge must last.",
        evidence: "strong",
        evidence_note: "One of the most reliable findings in learning science. Benefits are largest when study episodes are separated and each episode includes successful retrieval.",
        best_for: &[
            "long-term retention",
            "vocabulary and languages",
            "cumulative exams",
            "keeping older material alive",
        ],
        avoid_when: &[
            "the assessment is immediately after a single session and no later retention matters",
            "the student is still missing the prerequisite knowledge needed for a productive review",
        ],
        how_to_use: &[
            "Schedule reviews at increasing intervals rather than nightly repetition.",
            "Bring back older material alongside new material.",
            "Shorten the interval after errors; lengthen it after fluent, correct recall.",
        ],
        tutor_instruction: "Use the review schedule as a guide, not a cage. Ask about older material when it is due. If recall fails, shorten the next interval and reteach briefly.",
        citations: &[
            Citation {
                label: "Cepeda et al. (2006), Distributed practice in verbal recall, Psychological Bulletin",
                url: "https://doi.org/10.1037/0033-2909.132.3.354",
            },
            Citation {
                label: "Cepeda et al. (2008), temporal ridgeline of optimal retention, Psychological Science",
                url: "https://doi.org/10.1111/j.1467-9280.2008.02209.x",
            },
            Citation {
                label: "Dunlosky et al. (2013), effective learning techniques, PSPI",
                url: "https://doi.org/10.1177/1529100612453266",
            },
        ],
    },
    Technique {
        id: "interleaving",
        name: "Interleaving",
        summary: "Mix related problem types or topics rather than completing one type in a long block. It forces the learner to choose a strategy.",
        evidence: "moderate",
        evidence_note: "Strong evidence in mathematics and category learning, especially when students must discriminate between problem types. Evidence is mixed in some other domains.",
        best_for: &[
            "math problem sets",
            "identifying which formula or method applies",
            "science categories and classifications",
            "mixed exams",
        ],
        avoid_when: &[
            "the student is learning a brand-new procedure and needs a short blocked introduction",
            "the material has no meaningful categories to discriminate between",
        ],
        how_to_use: &[
            "Teach or review a procedure briefly, then mix it with earlier types.",
            "Do not label the problem type before the student chooses an approach.",
            "Compare the problems afterwards: what cue told you which method to use?",
        ],
        tutor_instruction: "Mix question types after a brief introduction. Ask the student to identify the approach before solving. If accuracy collapses, return to a short blocked example, then re-interleave.",
        citations: &[
            Citation {
                label: "Rohrer & Taylor (2007), interleaved practice, Instructional Science",
                url: "https://doi.org/10.1007/s11251-007-9015-8",
            },
            Citation {
                label: "Taylor & Rohrer (2010), effects of interleaved practice, Applied Cognitive Psychology",
                url: "https://doi.org/10.1002/acp.1598",
            },
            Citation {
                label: "Rohrer, Dedrick & Stershic (2015), interleaved mathematics practice, JEP",
                url: "https://doi.org/10.1037/edu0000001",
            },
        ],
    },
    Technique {
        id: "self-explanation",
        name: "Self-explanation",
        summary: "Ask the student to explain why a step works, how it connects to what they know, or why an answer is wrong — in their own words.",
        evidence: "moderate",
        evidence_note: "Moderate positive effects in a meta-analysis, with stronger effects when prompts are specific and feedback follows.",
        best_for: &[
            "worked examples",
            "science mechanisms",
            "proofs and procedures",
            "repairing misconceptions",
            "reading comprehension",
        ],
        avoid_when: &[
            "the student lacks the background knowledge to generate a meaningful explanation",
            "the task is a speed drill",
        ],
        how_to_use: &[
            "Use specific prompts: “Why does this step work?” or “What would change if…?”",
            "Ask for an example and a counterexample.",
            "Follow the explanation with feedback and a retrieval question.",
        ],
        tutor_instruction: "Ask the student to explain a step or connection before you explain it. Probe vague wording with one focused follow-up. Correct errors, then ask the student to restate the corrected idea.",
        citations: &[
            Citation {
                label: "Chi et al. (1994), eliciting self-explanations, Cognitive Science",
                url: "https://doi.org/10.1207/s15516709cog1803_3",
            },
            Citation {
                label: "Bisra et al. (2018), meta-analysis of self-explanation, Educational Psychology Review",
                url: "https://doi.org/10.1007/s10648-018-9434-x",
            },
        ],
    },
    Technique {
        id: "elaborative-interrogation",
        name: "Elaborative interrogation",
        summary: "Ask “why is this true?” and connect a fact to reasons, causes, or prior knowledge.",
        evidence: "moderate",
        evidence_note: "Reliable for factual material, especially when the student already has some related knowledge. Less useful for arbitrary lists with no causal structure.",
        best_for: &[
            "history and social science",
            "biology and mechanisms",
            "concepts with causes or functions",
        ],
        avoid_when: &[
            "the material is arbitrary and the student lacks the background to answer why",
            "the student is overloaded by many simultaneous prompts",
        ],
        how_to_use: &[
            "Ask why a fact is true or why it matters.",
            "Ask the student to connect it to something already known.",
            "Check the explanation; a fluent but wrong elaboration needs correction.",
        ],
        tutor_instruction: "When introducing a durable fact, ask one why/how question. Connect the answer to something the student already knows. Keep it to one prompt at a time.",
        citations: &[
            Citation {
                label: "Dunlosky et al. (2013), effective learning techniques, PSPI",
                url: "https://doi.org/10.1177/1529100612453266",
            },
            Citation {
                label: "Donoghue & Hattie (2021), meta-analysis of ten learning techniques, Frontiers in Education",
                url: "https://doi.org/10.3389/feduc.2021.581216",
            },
        ],
    },
    Technique {
        id: "metacognitive-calibration",
        name: "Metacognitive calibration",
        summary: "Have the student predict how well they know something, then compare the prediction with the actual result.",
        evidence: "moderate",
        evidence_note: "Judgments of learning are often biased by fluency. Calibration improves when predictions are checked against delayed retrieval, not immediate familiarity.",
        best_for: &[
            "exam preparation",
            "choosing what to review",
            "students who overestimate their understanding",
            "students who underestimate themselves",
        ],
        avoid_when: &[
            "used as a substitute for feedback or actual retrieval",
            "the confidence rating becomes another task that distracts from learning",
        ],
        how_to_use: &[
            "Before a question: “How confident are you, 1–5?”",
            "After checking: compare confidence with correctness.",
            "Use the mismatch to choose the next activity, not to judge the student.",
        ],
        tutor_instruction: "Ask for a confidence rating before answers in review sessions. Compare it with the result and name the pattern briefly — overconfident on procedures, underconfident on recall, etc. Do not shame the student.",
        citations: &[
            Citation {
                label: "Koriat & Bjork (2005), illusions of competence, JEP: Learning, Memory, and Cognition",
                url: "https://doi.org/10.1037/0278-7393.31.2.187",
            },
            Citation {
                label: "Bjork, Dunlosky & Kornell (2013), self-regulated learning, Annual Review of Psychology",
                url: "https://doi.org/10.1146/annurev-psych-113011-143823",
            },
        ],
    },
    Technique {
        id: "feedback",
        name: "Feedback",
        summary: "Tell the student what was correct, what was wrong, and what to do differently next time — after the attempt.",
        evidence: "strong",
        evidence_note: "Powerful on average, but not uniformly positive. Feedback aimed at the task and process helps; feedback aimed at the person or used to compare students can backfire.",
        best_for: &[
            "correcting errors",
            "skill practice",
            "after retrieval attempts",
            "repairing misconceptions",
        ],
        avoid_when: &[
            "it gives away the answer before the student has tried",
            "it is vague praise or a personal judgment rather than task information",
        ],
        how_to_use: &[
            "Let the student attempt first.",
            "Name the error and the correct principle, not just the right answer.",
            "Add one next step the student can act on.",
        ],
        tutor_instruction: "Give feedback after an attempt. Be specific and brief: what was right, the exact error, and the next action. Avoid generic praise and avoid comparing the student with others.",
        citations: &[
            Citation {
                label: "Hattie & Timperley (2007), the power of feedback, Review of Educational Research",
                url: "https://doi.org/10.3102/003465430298487",
            },
            Citation {
                label: "Wisniewski, Zierer & Hattie (2020), meta-analysis of feedback, Frontiers in Psychology",
                url: "https://doi.org/10.3389/fpsyg.2019.03087",
            },
            Citation {
                label: "Kluger & DeNisi (1996), feedback interventions, Psychological Bulletin",
                url: "https://doi.org/10.1037/0033-2909.119.2.254",
            },
        ],
    },
    Technique {
        id: "worked-examples",
        name: "Worked examples and fading",
        summary: "For new procedures, study a clear worked example, then gradually remove steps until the student solves problems independently.",
        evidence: "moderate",
        evidence_note: "Effective for novices learning procedures, especially when examples are paired with self-explanation. Benefits shrink or reverse for students with more expertise.",
        best_for: &[
            "new math procedures",
            "physics problem setup",
            "programming syntax",
            "students with little prior knowledge",
        ],
        avoid_when: &[
            "the student is already fluent and needs retrieval practice",
            "the example is so long that it overloads working memory",
        ],
        how_to_use: &[
            "Show one clear example with the reasoning, not just the steps.",
            "Ask the student to explain the example.",
            "Fade to completion problems: remove one step at a time.",
        ],
        tutor_instruction: "For a brand-new procedure, demonstrate one concise worked example and ask the student to explain it. Then fade the support. Do not keep demonstrating once the student can retrieve the method.",
        citations: &[
            Citation {
                label: "Atkinson et al. (2000), worked examples research, Review of Educational Research",
                url: "https://doi.org/10.3102/00346543070002181",
            },
            Citation {
                label: "Kalyuga et al. (2003), expertise reversal effect, Educational Psychologist",
                url: "https://doi.org/10.1207/S15326985EP3801_4",
            },
        ],
    },
    Technique {
        id: "error-correction",
        name: "Productive error correction",
        summary: "Treat errors as information. Diagnose the wrong model, contrast it with the correct one, then retrieve again.",
        evidence: "emerging",
        evidence_note: "Learning from errors depends on corrective feedback and sufficient processing; unsignalled errors can persist or be strengthened.",
        best_for: &[
            "misconceptions",
            "procedural mistakes",
            "students who fear being wrong",
        ],
        avoid_when: &[
            "errors are left uncorrected",
            "the student is asked to guess at random without feedback",
        ],
        how_to_use: &[
            "Ask the student to explain their reasoning.",
            "Contrast the faulty rule with the correct rule.",
            "Return to a similar problem after a short delay.",
        ],
        tutor_instruction: "When an answer is wrong, ask for the reasoning first. Identify the misconception, contrast it with the correct model, and ask a nearby question again later. Never mock or shame an error.",
        citations: &[
            Citation {
                label: "Metcalfe (2017), learning from errors, Annual Review of Psychology",
                url: "https://doi.org/10.1146/annurev-psych-010416-044022",
            },
            Citation {
                label: "Butler & Roediger (2008), feedback and multiple-choice testing, Memory & Cognition",
                url: "https://doi.org/10.3758/MC.36.3.604",
            },
        ],
    },
    Technique {
        id: "summarizing",
        name: "Summarizing",
        summary: "Write or say the main ideas in your own words, briefly. Useful as a check on understanding, weaker as a primary study method.",
        evidence: "emerging",
        evidence_note: "Rated low utility in Dunlosky et al. for general use because students need training and it can become copying. It works better after retrieval and feedback.",
        best_for: &[
            "checking comprehension after reading",
            "organizing a topic once the basics are known",
        ],
        avoid_when: &[
            "used instead of retrieval",
            "the student copies the source",
            "the material is procedural and needs practice",
        ],
        how_to_use: &[
            "Close the source first.",
            "Limit the summary to a few key ideas and relationships.",
            "Compare with the source and correct omissions.",
        ],
        tutor_instruction: "If you ask for a summary, ask the student to close their notes and keep it short. Compare it with the source and focus on missing relationships, not length.",
        citations: &[
            Citation {
                label: "Dunlosky et al. (2013), effective learning techniques, PSPI",
                url: "https://doi.org/10.1177/1529100612453266",
            },
            Citation {
                label: "Donoghue & Hattie (2021), meta-analysis of ten learning techniques",
                url: "https://doi.org/10.3389/feduc.2021.581216",
            },
        ],
    },
    Technique {
        id: "rereading-highlighting",
        name: "Rereading and highlighting (use sparingly)",
        summary: "Familiarity feels like learning, but rereading and highlighting are weak on their own. They can support a retrieval cycle if used deliberately.",
        evidence: "not-supported",
        evidence_note: "Rated low utility in a major review. Fluency can inflate confidence without improving later recall.",
        best_for: &[
            "a first pass through unfamiliar material",
            "locating material to turn into questions",
        ],
        avoid_when: &[
            "used as the main study strategy",
            "the student mistakes recognition for recall",
        ],
        how_to_use: &[
            "Read once, then close the source and retrieve.",
            "Turn highlights into questions.",
            "Verify against the source after retrieval.",
        ],
        tutor_instruction: "Discourage rereading as the default. Convert the student's highlights into questions and check retrieval. Explain the fluency illusion without lecturing.",
        citations: &[
            Citation {
                label: "Dunlosky et al. (2013), effective learning techniques, PSPI",
                url: "https://doi.org/10.1177/1529100612453266",
            },
            Citation {
                label: "Soderstrom & Bjork (2015), learning versus performance, Perspectives on Psychological Science",
                url: "https://doi.org/10.1177/1745691615569000",
            },
        ],
    },
    Technique {
        id: "learning-styles",
        name: "Learning styles (not supported as matching instruction)",
        summary: "People have preferences, but there is no good evidence that matching instruction to a “visual” or “auditory” style improves learning.",
        evidence: "not-supported",
        evidence_note: "The meshing hypothesis has failed the experimental tests it requires. Preferences are still useful for engagement, but should not be treated as aptitudes.",
        best_for: &[
            "not using as a classification system",
            "respecting a student's stated preference while offering multiple representations",
        ],
        avoid_when: &[
            "deciding what a student can learn based on a label",
            "excluding practice modes because of a supposed style",
        ],
        how_to_use: &[
            "Use multiple representations when they clarify the content.",
            "Choose methods based on the material and observed performance.",
            "Ask the student what helped, then test it against outcomes.",
        ],
        tutor_instruction: "Never label the student as a visual, auditory, or kinesthetic learner. Use their stated preferences to choose a starting explanation, then use actual performance to adapt.",
        citations: &[Citation {
            label: "Pashler et al. (2008), learning styles: concepts and evidence, PSPI",
            url: "https://doi.org/10.1111/j.1539-6053.2009.01038.x",
        }],
    },
];

pub fn techniques() -> &'static [Technique] {
    TECHNIQUES
}

pub fn technique(id: &str) -> Option<&'static Technique> {
    TECHNIQUES.iter().find(|t| t.id == id)
}

pub fn search(query: &str) -> Vec<&'static Technique> {
    let q = query.to_lowercase();
    let words: Vec<&str> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2)
        .collect();
    if words.is_empty() {
        return TECHNIQUES.iter().collect();
    }
    let mut hits: Vec<(i32, &'static Technique)> = TECHNIQUES
        .iter()
        .map(|t| {
            let hay = format!(
                "{} {} {} {} {}",
                t.name,
                t.summary,
                t.best_for.join(" "),
                t.how_to_use.join(" "),
                t.id
            )
            .to_lowercase();
            let mut score = 0;
            for w in &words {
                if t.name.to_lowercase().contains(w) {
                    score += 4;
                }
                if t.id.contains(w) {
                    score += 4;
                }
                if hay.contains(w) {
                    score += 1;
                }
                // Light stemming so "spacing" finds "spaced practice", etc.
                if w.len() >= 5 && hay.contains(&w[..4]) {
                    score += 1;
                }
            }
            (score, t)
        })
        .filter(|(s, _)| *s > 0)
        .collect();
    hits.sort_by_key(|(s, _)| -(*s as i64));
    hits.into_iter().map(|(_, t)| t).collect()
}

pub fn review_text() -> &'static str {
    include_str!("study_science_review.md")
}

/// Condensed rules injected into every tutor prompt.
pub fn prompt_guidance() -> &'static str {
    "STUDY-SCIENCE POLICY (use judgment; do not apply mechanically):\n\
     - When the student asks you to explain, teach, define, summarize or walk through something, EXPLAIN FIRST. Give a clear, complete explanation grounded in the supplied materials, then ask 1–2 short retrieval questions to check understanding. Never withhold the explanation behind a quiz or ask the student to guess before you teach.\n\
     - When the student asks to be quizzed or to practice, quiz without a preliminary lecture. One question at a time; wait for the answer.\n\
     - After teaching, use retrieval: ask the student to recall or solve before re-explaining. One question at a time.\n\
     - Space reviews; older material should return after a delay. Use due review cards when supplied.\n\
     - After a brief introduction, mix related problem types (interleaving) when the material has distinguishable methods. Block briefly only while a procedure is brand new.\n\
     - Use worked examples mainly for novices, then fade support. More capable students should attempt first.\n\
     - Ask for short self-explanations or “why” elaborations on important ideas; correct wrong explanations explicitly.\n\
     - Give task-focused feedback after attempts: what was right, the exact error, one next step. Avoid generic praise.\n\
     - Check confidence against accuracy occasionally; label the estimate as a guess, never as a judgment of the student.\n\
     - Rereading/highlighting are weak alone; convert them into questions. Never classify the student by “learning style”.\n\
     - If time is short, choose retrieval of the highest-yield material; if an exam is close, use mixed practice and timed recall; if the student lacks prerequisites, teach a concise model first.\n\
     - Errors are data. Diagnose the reasoning, contrast it with the correct model, and revisit later.\n"
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedSession {
    pub subject_id: String,
    pub subject_name: String,
    pub title: String,
    pub minutes: i32,
    pub reason: String,
    pub due_count: usize,
}

fn subject_events<'a>(data: &'a LearnerData, subject_id: &str) -> Vec<&'a CalendarEvent> {
    data.events
        .iter()
        .filter(|e| e.subject_id.as_deref() == Some(subject_id))
        .collect()
}

fn next_exam_days(data: &LearnerData, subject_id: &str) -> Option<i64> {
    let today = today_local();
    let mut best: Option<i64> = None;
    for e in subject_events(data, subject_id) {
        if e.kind != "exam" {
            continue;
        }
        for d in learner::expand_dates(e, &today, &add_days(&today, 120)) {
            let days = days_between(&today, &d);
            if days >= 0 && best.is_none_or(|b| days < b) {
                best = Some(days);
            }
        }
    }
    best
}

fn recent_bad_attempts(data: &LearnerData, subject_id: &str) -> u32 {
    let cutoff = now() - 14 * 86_400;
    data.sessions
        .iter()
        .filter(|s| s.subject_id.as_deref() == Some(subject_id))
        .flat_map(|s| s.attempts.iter())
        .filter(|a| a.at >= cutoff && !a.correct)
        .count() as u32
}

pub fn suggested_session(data: &LearnerData) -> Option<SuggestedSession> {
    let mut best: Option<(f32, SuggestedSession)> = None;
    for s in data.active_subjects() {
        let due = data.due_reviews(Some(&s.id)).len();
        let exam = next_exam_days(data, &s.id);
        let bad = recent_bad_attempts(data, &s.id);
        let last = data
            .completed_sessions()
            .iter()
            .rev()
            .find(|x| x.subject_id.as_deref() == Some(&s.id))
            .and_then(|x| x.completed_at);
        let days_since = last
            .map(|t| ((now() - t).max(0) / 86_400) as i64)
            .unwrap_or(99);
        let mut score = due as f32 * 2.2 + bad as f32 * 0.8;
        let mut reasons = Vec::new();
        if due > 0 {
            reasons.push(format!(
                "{due} review card{} due",
                if due == 1 { "" } else { "s" }
            ));
        }
        if bad > 0 {
            reasons.push(format!(
                "{bad} recent miss{} to repair",
                if bad == 1 { "" } else { "es" }
            ));
        }
        if let Some(d) = exam {
            if d <= 14 {
                score += (15 - d) as f32 * 1.4;
                reasons.push(format!("exam in {d} day{}", if d == 1 { "" } else { "s" }));
            }
        }
        if days_since < 3 {
            score += 0.5;
        } else if days_since < 30 {
            score += (days_since as f32).min(7.0) * 0.35;
        }
        if days_since > 2 && days_since < 30 {
            reasons.push(format!("last studied {days_since} days ago"));
        }
        if reasons.is_empty() {
            reasons.push("a short diagnostic keeps the subject warm".into());
        }
        let minutes = if data.agent.preferred_session_minutes > 0 {
            data.agent.preferred_session_minutes.clamp(10, 90)
        } else {
            data.profile.session_minutes.clamp(10, 90)
        };
        let title = if due > 0 {
            format!("Review: {}", s.name)
        } else if exam.is_some_and(|d| d <= 14) {
            format!("Exam prep: {}", s.name)
        } else {
            format!("Practice: {}", s.name)
        };
        let cand = SuggestedSession {
            subject_id: s.id.clone(),
            subject_name: s.name.clone(),
            title,
            minutes,
            reason: reasons.join(" · "),
            due_count: due,
        };
        if best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, cand));
        }
    }
    best.map(|(_, s)| s)
}

/// Builds a concrete, time-bounded session plan from due reviews, observed
/// errors, upcoming exams and the student's stated structure preference.
pub fn generate_plan(
    data: &LearnerData,
    subject_id: Option<&str>,
    minutes: i32,
    requested_topics: &[String],
) -> Vec<PlanStep> {
    let total = minutes.clamp(5, 180);
    let mut steps: Vec<PlanStep> = Vec::new();
    let mut remaining = total;

    let due: Vec<&ReviewItem> = data.due_reviews(subject_id);
    let mut topics: Vec<String> = requested_topics
        .iter()
        .filter(|t| !t.trim().is_empty())
        .cloned()
        .collect();
    if topics.is_empty() {
        for r in &due {
            if !topics.contains(&r.topic) {
                topics.push(r.topic.clone());
            }
        }
    }
    if topics.is_empty() {
        if let Some(id) = subject_id {
            // Prefer topics the student has actually attempted, newest first.
            for s in data
                .sessions
                .iter()
                .rev()
                .filter(|s| s.subject_id.as_deref() == Some(id))
            {
                for a in s.attempts.iter().rev() {
                    let t = a.topic.trim();
                    if !t.is_empty() && !topics.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                        topics.push(t.to_string());
                    }
                }
            }
        }
    }
    if topics.is_empty() {
        if let Some(id) = subject_id {
            // Only observed weak areas, not the student's onboarding guesses.
            for m in data
                .memories
                .subject
                .iter()
                .filter(|m| {
                    !m.archived
                        && m.subject_id.as_deref() == Some(id)
                        && m.category == "misconception"
                        && m.provenance
                            .iter()
                            .any(|p| matches!(p.source.as_str(), "study_session" | "tutor"))
                })
                .take(3)
            {
                let t = m
                    .title
                    .split(':')
                    .next_back()
                    .unwrap_or(&m.title)
                    .trim()
                    .to_string();
                if !t.is_empty() && !topics.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
                    topics.push(t);
                }
            }
        }
    }
    if topics.is_empty() {
        let name = subject_id
            .and_then(|id| data.subject(id))
            .map(|s| s.name.clone())
            .or_else(|| {
                data.upcoming_events(14)
                    .into_iter()
                    .find(|e| e.kind == "exam")
                    .map(|e| e.title)
            })
            .unwrap_or_else(|| "today's material".into());
        topics.push(name);
    }

    let structure = data.profile.structure.to_lowercase();
    let exam_soon = subject_id
        .and_then(|id| next_exam_days(data, id))
        .is_some_and(|d| d <= 10);
    let accuracy = data.accuracy();
    let novice = accuracy.is_none_or(|a| a < 0.55);

    // 1. Retrieval warm-up from due cards. This comes first because it is the
    // highest-yield use of limited time and it diagnoses what is fragile.
    let warm = (total as f32 * if exam_soon { 0.25 } else { 0.35 })
        .round()
        .max(4.0) as i32;
    let warm = warm.min(remaining.saturating_sub(2));
    if warm > 0 {
        if due.is_empty() {
            steps.push(PlanStep {
                id: new_id("step"),
                kind: "diagnostic".into(),
                title: min_str(&format!("Diagnostic recall: {}", topics[0]), 70),
                description: format!(
                    "Close your notes. Without checking, write or say what you remember about {}. Then compare. We will use the gaps to choose the rest of the session.",
                    topics[0]
                ),
                minutes: warm,
                topic: topics[0].clone(),
                technique: "retrieval-practice".into(),
                review_item_id: None,
                done: false,
            });
        } else {
            let count = due.len().min(4);
            let per = (warm / count as i32).max(2);
            for r in due.iter().take(count) {
                steps.push(PlanStep {
                    id: new_id("step"),
                    kind: "retrieval".into(),
                    title: min_str(&format!("Recall: {}", r.question), 82),
                    description: format!(
                        "Answer from memory before revealing the answer. Topic: {}. Then check and say why the answer works.",
                        r.topic
                    ),
                    minutes: per,
                    topic: r.topic.clone(),
                    technique: "retrieval-practice".into(),
                    review_item_id: Some(r.id.clone()),
                    done: false,
                });
            }
            remaining -= per * count as i32;
        }
        remaining -= if due.is_empty() { warm } else { 0 };
    }

    // 2. Brief model/worked example only when it is actually needed.
    if novice && remaining >= 8 && !topics.is_empty() {
        let m = (remaining as f32 * 0.25).round().max(4.0) as i32;
        steps.push(PlanStep {
            id: new_id("step"),
            kind: "explanation".into(),
            title: min_str(&format!("Build the model: {}", topics[0]), 74),
            description: "Study one concise worked example or explanation. Then explain the key step back in your own words. The goal is a model you can use without the example in front of you.".into(),
            minutes: m,
            topic: topics[0].clone(),
            technique: "worked-examples".into(),
            review_item_id: None,
            done: false,
        });
        remaining -= m;
    }

    // 3. Interleaved practice blocks across different topics.
    if remaining >= 5 {
        let practice =
            (remaining as f32 * if structure == "structured" { 0.55 } else { 0.6 }).round() as i32;
        let mixed = topics.len() > 1;
        let blocks: usize = if mixed && total >= 40 {
            3
        } else if mixed && total >= 20 {
            2
        } else {
            1
        };
        let per = (practice / blocks as i32).max(3);
        for i in 0..blocks {
            if remaining < per {
                break;
            }
            let topic = topics[i % topics.len()].clone();
            steps.push(PlanStep {
                id: new_id("step"),
                kind: "practice".into(),
                title: min_str(
                    &format!(
                        "{} practice: {}",
                        if mixed && blocks > 1 { "Interleaved" } else { "Focused" },
                        topic
                    ),
                    80,
                ),
                description: if mixed && blocks > 1 {
                    format!("Mix this with the earlier topic. Do not decide the method from the heading — identify what type of problem it is first. Topic focus: {topic}.")
                } else {
                    format!("Work one or two problems on {topic}. Choose the method yourself, then check your reasoning.")
                },
                minutes: per,
                topic,
                technique: if mixed { "interleaving".into() } else { "retrieval-practice".into() },
                review_item_id: None,
                done: false,
            });
            remaining -= per;
        }
    }

    // 4. Self-explanation / calibration close. Short sessions get the highest
    // value closing move rather than an artificial break.
    if remaining >= 2 {
        let m = remaining.min(6);
        steps.push(PlanStep {
            id: new_id("step"),
            kind: "calibration".into(),
            title: "Explain and calibrate".into(),
            description: format!(
                "In two or three sentences, explain the main idea of today's session and where you are still unsure. Rate your confidence, then answer one quick recall question to check it.{}",
                if exam_soon { " Tie this to what will actually be asked on the exam." } else { "" }
            ),
            minutes: m,
            topic: topics[0].clone(),
            technique: "metacognitive-calibration".into(),
            review_item_id: None,
            done: false,
        });
    }

    if total >= 50 {
        steps.insert(
            steps.len().min(3),
            PlanStep {
                id: new_id("step"),
                kind: "break".into(),
                title: "Break".into(),
                description: "Stand up, look away from the screen, and let the material settle. No scrolling.".into(),
                minutes: 5.min(total / 10),
                topic: String::new(),
                technique: String::new(),
                review_item_id: None,
                done: false,
            },
        );
    }

    steps
}

fn min_str(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// SM-2-inspired scheduling. Deliberately simple and explainable: a miss
/// resets to tomorrow, successes lengthen the gap, and ease adjusts gradually.
pub fn grade_review(item: &mut ReviewItem, grade: &str, session_id: Option<&str>) -> bool {
    let grade = match grade {
        "again" | "hard" | "good" | "easy" => grade,
        _ => "good",
    };
    let correct = grade != "again";
    let mut ease = if item.ease <= 0.0 { 2.5 } else { item.ease };
    let mut interval = item.interval_days.max(1);
    let reps = item.repetitions.max(0);
    match grade {
        "again" => {
            ease = (ease - 0.25).max(1.3);
            item.lapses += 1;
            item.repetitions = 0;
            interval = 1;
        }
        "hard" => {
            ease = (ease - 0.08).max(1.3);
            item.repetitions += 1;
            interval = if reps == 0 {
                1
            } else {
                ((interval as f32) * 1.2).ceil() as i32
            };
        }
        "good" => {
            item.repetitions += 1;
            interval = if reps == 0 {
                2
            } else {
                ((interval as f32) * ease).round() as i32
            };
        }
        "easy" => {
            ease = (ease + 0.08).min(3.0);
            item.repetitions += 1;
            interval = if reps == 0 {
                4
            } else {
                ((interval as f32) * ease * 1.3).round() as i32
            };
        }
        _ => {}
    }
    item.ease = ease;
    item.interval_days = interval.clamp(1, 365);
    item.due = add_days(&today_local(), item.interval_days as i64);
    item.last_reviewed = Some(now());
    item.updated_at = now();
    item.history.push(ReviewGrade {
        at: now(),
        grade: grade.to_string(),
        correct,
        session_id: session_id.map(str::to_string),
    });
    if item.history.len() > 100 {
        let excess = item.history.len() - 100;
        item.history.drain(0..excess);
    }
    correct
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForecastDay {
    pub date: String,
    pub due: usize,
    pub subject_counts: Vec<(String, usize)>,
}

pub fn review_forecast(
    data: &LearnerData,
    days: i64,
    subject_id: Option<&str>,
) -> Vec<ForecastDay> {
    let today = today_local();
    (0..days.max(1))
        .map(|i| {
            let date = add_days(&today, i);
            let mut counts: Vec<(String, usize)> = Vec::new();
            let mut due = 0;
            for r in data.review_items.iter().filter(|r| {
                !r.archived
                    && r.due.as_str() <= date.as_str()
                    && subject_id.is_none_or(|id| r.subject_id == id)
            }) {
                due += 1;
                if let Some((_, c)) = counts.iter_mut().find(|(id, _)| id == &r.subject_id) {
                    *c += 1;
                } else {
                    counts.push((r.subject_id.clone(), 1));
                }
            }
            ForecastDay {
                date,
                due,
                subject_counts: counts,
            }
        })
        .collect()
}

pub fn retention_estimate(data: &LearnerData) -> f32 {
    let cards: Vec<&ReviewItem> = data.review_items.iter().filter(|r| !r.archived).collect();
    if cards.is_empty() {
        return 0.0;
    }
    let mut total = 0.0;
    for r in &cards {
        let elapsed = r
            .last_reviewed
            .map(|t| (now() - t).max(0) as f32 / 86_400.0)
            .unwrap_or(0.0);
        let interval = r.interval_days.max(1) as f32;
        // A transparent heuristic, not a precise memory model.
        let p = (-elapsed / (interval * 1.6)).exp().clamp(0.0, 1.0);
        let observed = if r.history.is_empty() {
            0.5
        } else {
            r.history.iter().filter(|h| h.correct).count() as f32 / r.history.len() as f32
        };
        total += 0.45 * p + 0.55 * observed;
    }
    // Deliberately capped: this is a heuristic, not a claim of perfect recall.
    (total / cards.len() as f32).min(0.97)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Completion {
    pub session: StudySession,
    pub milestones: Vec<learner::Milestone>,
    pub encouragement: String,
    pub updated_reviews: usize,
}

fn push_milestone(
    data: &mut LearnerData,
    out: &mut Vec<learner::Milestone>,
    kind: &str,
    title: &str,
    detail: &str,
    confetti: bool,
) {
    if data.milestones.iter().any(|m| m.kind == kind) {
        return;
    }
    let m = learner::Milestone {
        id: new_id("mile"),
        kind: kind.into(),
        title: title.into(),
        detail: detail.into(),
        confetti: confetti && data.settings.celebrations,
        earned_at: now(),
    };
    data.milestones.push(m.clone());
    out.push(m);
}

/// Completes a session and folds its outcomes into subject memory, the profile,
/// the review queue and the milestone log. This is the real adaptation loop.
pub fn complete_session(
    data: &mut LearnerData,
    session_id: &str,
    reflection: Reflection,
) -> Result<Completion, String> {
    let subject_events_before: Vec<CalendarEvent> = data.upcoming_events(14);
    let prior_completed = data.completed_sessions().len();
    let prior_streak = data.study_streak();

    let idx = data
        .sessions
        .iter()
        .position(|s| s.id == session_id)
        .ok_or("Session not found.")?;
    if data.sessions[idx].status == "completed" {
        return Err("That session is already completed.".into());
    }
    if !matches!(data.sessions[idx].status.as_str(), "active" | "paused") {
        return Err("Start the session before completing it.".into());
    }
    let secs = session_seconds(&data.sessions[idx]);
    let subject_id = data.sessions[idx].subject_id.clone();
    let title = data.sessions[idx].title.clone();
    let planned = data.sessions[idx].planned_minutes;
    let review_ids = data.sessions[idx].source_review_ids.clone();

    {
        let s = &mut data.sessions[idx];
        s.status = "completed".into();
        s.completed_at = Some(now());
        s.accumulated_secs = secs;
        s.last_resumed_at = None;
        s.confidence_after = Some(reflection.confidence_after.clamp(0.0, 1.0));
        if s.confidence_before.is_none() {
            s.confidence_before = Some(0.5);
        }
        let minutes = (secs / 60).max(0);
        let acc = if s.questions_answered > 0 {
            format!("{}/{} correct", s.questions_correct, s.questions_answered)
        } else {
            "no logged questions".into()
        };
        let covered = if s.covered_topics.is_empty() {
            String::new()
        } else {
            format!(" Topics: {}.", s.covered_topics.join(", "))
        };
        s.summary = format!(
            "{} min studied (planned {}). {} answered. {}{}",
            minutes, planned, s.questions_answered, acc, covered
        );
        s.reflection = Some(reflection.clone());
        s.updated_at = now();
    }
    let session = data.sessions[idx].clone();
    let minutes = session_seconds(&session) / 60;
    let accuracy = if session.questions_answered > 0 {
        Some(session.questions_correct as f32 / session.questions_answered as f32)
    } else {
        None
    };

    // Subject memory: a factual progress record plus any observed weak spots.
    let subject_name = subject_id
        .as_deref()
        .and_then(|id| data.subject(id))
        .map(|s| s.name.clone())
        .unwrap_or_else(|| "General".into());
    let detail = format!(
        "Completed “{}” on {}: {} minutes, {} logged questions, {}. Reflection: {} | {}",
        title,
        today_local(),
        minutes,
        session.questions_answered,
        accuracy
            .map(|a| format!("{:.0}% accuracy", a * 100.0))
            .unwrap_or_else(|| "accuracy not logged".into()),
        if reflection.went_well.trim().is_empty() {
            "—"
        } else {
            reflection.went_well.trim()
        },
        if reflection.was_hard.trim().is_empty() {
            "—"
        } else {
            reflection.was_hard.trim()
        },
    );
    data.add_memory(
        "subject",
        learner::MemoryItem {
            id: new_id("mem"),
            category: "progress".into(),
            title: learner::title_from_text(&format!("Session: {}", title)),
            text: detail.clone(),
            subject_id: subject_id.clone(),
            confidence: 0.85,
            provenance: vec![learner::Provenance {
                source: "study_session".into(),
                reference: Some(session.id.clone()),
                note: None,
                at: now(),
            }],
            tags: vec!["session".into(), "progress".into()],
            ..Default::default()
        },
    );
    data.add_memory(
        "episodic",
        learner::MemoryItem {
            id: new_id("mem"),
            category: "event".into(),
            title: learner::title_from_text(&format!("Studied {} — {}", subject_name, title)),
            text: format!(
                "{} ({}). Confidence after: {:.0}%. {}",
                detail,
                session.status,
                reflection.confidence_after * 100.0,
                reflection.strategy_used
            ),
            subject_id: subject_id.clone(),
            confidence: 0.9,
            provenance: vec![learner::Provenance {
                source: "study_session".into(),
                reference: Some(session.id.clone()),
                note: None,
                at: now(),
            }],
            tags: vec!["session".into()],
            ..Default::default()
        },
    );

    // Wrong attempts become a concrete weak-area note. Correct + confident work
    // supports the strategy hypothesis only weakly (one session is not proof).
    let mut wrong_topics: Vec<String> = Vec::new();
    for a in &session.attempts {
        if !a.correct && !a.topic.trim().is_empty() && !wrong_topics.contains(&a.topic) {
            wrong_topics.push(a.topic.clone());
        }
    }
    if !wrong_topics.is_empty() {
        data.add_memory("subject", learner::MemoryItem {
            id: new_id("mem"),
            category: "misconception".into(),
            title: learner::title_from_text(&format!("Needs another pass: {}", wrong_topics.join(", "))),
            text: format!(
                "Observed misses in the session “{}”: {}. Revisit these with a different example before assuming they are solid.",
                title,
                wrong_topics.join(", ")
            ),
            subject_id: subject_id.clone(),
            confidence: 0.55,
            provenance: vec![learner::Provenance {
                source: "study_session".into(),
                reference: Some(session.id.clone()),
                note: Some("derived from logged incorrect attempts".into()),
                at: now(),
            }],
            tags: vec!["weak-area".into()],
            ..Default::default()
        });
    }

    if let Some(acc) = accuracy {
        let strategy = reflection.strategy_used.trim();
        if !strategy.is_empty() {
            let area = "study_approach";
            if let Some(h) = data
                .profile
                .hypotheses
                .iter_mut()
                .find(|h| h.area == area && learner::similarity(&h.statement, strategy) > 0.35)
            {
                let delta = if acc >= 0.7 { 0.05 } else { -0.04 };
                h.confidence = (h.confidence + delta).clamp(0.0, 0.95);
                h.status = if h.confidence >= 0.7 {
                    "supported".into()
                } else {
                    "hypothesis".into()
                };
                h.evidence.push(format!(
                    "{}: {:.0}% accuracy after {}",
                    today_local(),
                    acc * 100.0,
                    strategy
                ));
                h.updated_at = now();
                if h.evidence.len() > 12 {
                    h.evidence.drain(0..h.evidence.len() - 12);
                }
            } else if acc >= 0.6 || minutes >= 10 {
                let mut h = learner::Hypothesis::new(
                    area,
                    format!(
                        "A session using “{}” may fit this student",
                        min_str(strategy, 90)
                    ),
                    if acc >= 0.75 { 0.45 } else { 0.35 },
                    "study_session",
                );
                h.evidence.push(format!(
                    "{}: {:.0}% accuracy, {} min",
                    today_local(),
                    acc * 100.0,
                    minutes
                ));
                data.profile.hypotheses.push(h);
            }
        }
        data.profile.updated_at = now();
    }

    data.working.active_session = None;
    data.working.focus = format!("Reflected on {}", title);
    data.working.updated_at = now();

    // Milestones are derived only from recorded behaviour.
    let mut milestones = Vec::new();
    let total_completed = data.completed_sessions().len();
    if prior_completed == 0 && total_completed >= 1 {
        push_milestone(
            data,
            &mut milestones,
            "first_session",
            "First study session logged",
            "The first honest data point. Now the plan can adapt to you.",
            true,
        );
    }
    for n in [5usize, 10, 25, 50, 100, 200] {
        if prior_completed < n && total_completed >= n {
            push_milestone(
                data,
                &mut milestones,
                &format!("sessions_{n}"),
                &format!("{n} study sessions completed"),
                "Sustained practice is accumulating. Keep the sessions short enough to repeat.",
                true,
            );
        }
    }
    let streak = data.study_streak();
    for n in [3u32, 7, 14, 30, 60] {
        if prior_streak < n && streak >= n {
            push_milestone(
                data,
                &mut milestones,
                &format!("streak_{n}"),
                &format!("{n}-day study streak"),
                "Consecutive days with a completed session. Consistency is doing its job.",
                true,
            );
        }
    }
    let due_after = data.due_reviews(None).len();
    if !review_ids.is_empty() && due_after == 0 {
        push_milestone(
            data,
            &mut milestones,
            "review_queue_clear",
            "Review queue cleared",
            "Every card that was due has been retrieved and rescheduled. That is spaced practice working.",
            true,
        );
    }
    if accuracy.is_some_and(|a| a >= 0.8) && session.questions_answered >= 8 {
        push_milestone(
            data,
            &mut milestones,
            "strong_session",
            "Strong session",
            &format!(
                "{} correct out of {} — accurate work after retrieval.",
                session.questions_correct, session.questions_answered
            ),
            true,
        );
    }

    // Contextual encouragement uses real calendar data only.
    let today = today_local();
    let mut encouragement = String::new();
    for e in &subject_events_before {
        if e.kind != "exam" {
            continue;
        }
        if let Some(sid) = &subject_id
            && e.subject_id.as_deref() != Some(sid.as_str())
        {
            continue;
        }
        for d in learner::expand_dates(e, &today, &add_days(&today, 21)) {
            let days = days_between(&today, &d);
            if days >= 0 && days <= 14 {
                encouragement = format!(
                    "Your exam “{}” is in {} day{}. This session is part of the preparation — keep the next one short and retrieval-heavy.",
                    e.title,
                    days,
                    if days == 1 { "" } else { "s" }
                );
                break;
            }
        }
        if !encouragement.is_empty() {
            break;
        }
    }
    if encouragement.is_empty() {
        if let Some(acc) = accuracy {
            encouragement = if acc >= 0.75 {
                "Solid accuracy this session. The useful next step is spacing this material, not cramming it again today.".into()
            } else if session.questions_answered > 0 {
                "The misses are useful: they tell us exactly what to revisit next time. We will start there.".into()
            } else {
                "Session recorded. Next time, log a few answers so we can see what is actually sticking.".into()
            };
        } else if minutes > 0 {
            encouragement = format!(
                "{minutes} minutes of focused work recorded. Keep the next session small enough to repeat."
            );
        } else {
            encouragement =
                "Session recorded. A short retrieval session next will give us useful data."
                    .to_string();
        }
    }

    let updated_reviews = session.source_review_ids.len();
    Ok(Completion {
        session,
        milestones,
        encouragement,
        updated_reviews,
    })
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PlanSlot {
    pub date: String,
    pub time: String,
    pub subject_id: String,
    pub subject_name: String,
    pub title: String,
    pub minutes: i32,
    pub reason: String,
}

/// Creates up to four short sessions across the next week. It only uses real
/// due cards, recent errors and exam dates, avoids days that already have a
/// session, and finds a conflict-free time slot.
pub fn weekly_plan_slots(data: &LearnerData, max_sessions: usize) -> Vec<PlanSlot> {
    let mut slots = Vec::new();
    let today = today_local();
    let mut used_days: Vec<String> = data
        .sessions
        .iter()
        .filter(|s| {
            matches!(
                s.status.as_str(),
                "scheduled" | "suggested" | "active" | "paused"
            )
        })
        .filter_map(|s| s.scheduled_date.clone())
        .collect();
    let mut candidate_subjects: Vec<(f32, &learner::Subject)> = data
        .active_subjects()
        .into_iter()
        .map(|s| {
            let due = data.due_reviews(Some(&s.id)).len() as f32;
            let exam = next_exam_days(data, &s.id)
                .map(|d| if d <= 21 { (22 - d) as f32 * 0.6 } else { 0.0 })
                .unwrap_or(0.0);
            let bad = recent_bad_attempts(data, &s.id) as f32 * 0.4;
            (due * 2.0 + exam + bad, s)
        })
        .filter(|(score, _)| *score > 0.0)
        .collect();
    candidate_subjects.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    if candidate_subjects.is_empty() {
        // No review data yet: offer a diagnostic in the first active subject.
        if let Some(s) = data.active_subjects().first() {
            candidate_subjects.push((0.0, s));
        } else {
            return Vec::new();
        }
    }
    let minutes = if data.agent.preferred_session_minutes > 0 {
        data.agent.preferred_session_minutes.clamp(10, 45)
    } else {
        data.profile.session_minutes.clamp(10, 45)
    };
    'days: for offset in 1..=7 {
        if slots.len() >= max_sessions {
            break;
        }
        let date = add_days(&today, offset);
        if used_days.contains(&date) {
            continue;
        }
        let (score, subject) = candidate_subjects[(offset as usize - 1) % candidate_subjects.len()];
        let due = data.due_reviews(Some(&subject.id)).len();
        let exam = next_exam_days(data, &subject.id);
        let mut reason_parts = Vec::new();
        if due > 0 {
            reason_parts.push(format!("{due} due card{}", if due == 1 { "" } else { "s" }));
        }
        if let Some(d) = exam.filter(|d| *d <= 21) {
            reason_parts.push(format!("exam in {d} days"));
        }
        if reason_parts.is_empty() {
            reason_parts.push("keep the subject warm with retrieval".into());
        }
        let mut time = None;
        for candidate in ["17:00", "16:00", "18:00", "19:00", "15:00"] {
            let draft = CalendarEvent {
                id: String::new(),
                title: format!("Study: {}", subject.name),
                date: date.clone(),
                start_time: Some(candidate.into()),
                end_time: Some(format!(
                    "{:02}:{:02}",
                    (candidate[0..2].parse::<i32>().unwrap_or(17) + minutes / 60) % 24,
                    minutes % 60
                )),
                ..Default::default()
            };
            if learner::conflicts_for(data, &draft, None).is_empty() {
                time = Some(candidate.to_string());
                break;
            }
        }
        let Some(time) = time else { continue };
        slots.push(PlanSlot {
            date: date.clone(),
            time,
            subject_id: subject.id.clone(),
            subject_name: subject.name.clone(),
            title: if due > 0 {
                format!("Review: {}", subject.name)
            } else {
                format!("Practice: {}", subject.name)
            },
            minutes,
            reason: format!("{} · priority {:.1}", reason_parts.join(" · "), score),
        });
        used_days.push(date);
        if slots.len() >= max_sessions {
            break 'days;
        }
    }
    slots
}

pub fn new_plan_session(
    data: &LearnerData,
    subject_id: Option<String>,
    title: Option<String>,
    minutes: Option<i32>,
    date: Option<String>,
    time: Option<String>,
    topics: Vec<String>,
    created_by: &str,
) -> StudySession {
    let subject_name = subject_id
        .as_deref()
        .and_then(|id| data.subject(id))
        .map(|s| s.name.clone())
        .unwrap_or_else(|| "General".into());
    let title = title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| format!("Study: {}", subject_name));
    let minutes = minutes
        .unwrap_or_else(|| data.profile.session_minutes)
        .clamp(5, 180);
    let plan = generate_plan(data, subject_id.as_deref(), minutes, &topics);
    let review_ids = plan
        .iter()
        .filter_map(|p| p.review_item_id.clone())
        .collect();
    let t = now();
    StudySession {
        id: new_id("sess"),
        subject_id,
        title,
        topics,
        planned_minutes: minutes,
        scheduled_date: date.or_else(|| Some(today_local())),
        scheduled_time: time,
        status: "scheduled".into(),
        plan,
        source_review_ids: review_ids,
        created_by: created_by.into(),
        created_at: t,
        updated_at: t,
        ..Default::default()
    }
}

/// A compact, honest text summary for the model.
pub fn progress_text(data: &LearnerData) -> String {
    let completed = data.completed_sessions();
    let minutes: i64 = completed.iter().map(|s| session_seconds(s) / 60).sum();
    let mut s = format!(
        "Study record: {} completed sessions, {} focused minutes, {} day streak.",
        completed.len(),
        minutes,
        data.study_streak()
    );
    if let Some(a) = data.accuracy() {
        s.push_str(&format!(" Logged accuracy: {:.0}%.", a * 100.0));
    }
    let due = data.due_reviews(None);
    s.push_str(&format!(
        " {} review card{} due now.",
        due.len(),
        if due.len() == 1 { "" } else { "s" }
    ));
    if !data.review_items.is_empty() {
        s.push_str(&format!(
            " Estimated retention across cards: {:.0}%.",
            retention_estimate(data) * 100.0
        ));
    }
    for subj in data.active_subjects() {
        let mastery = data.subject_mastery(&subj.id);
        let due = data.due_reviews(Some(&subj.id)).len();
        s.push_str(&format!(
            "\n- {}: mastery estimate {:.0}%, {} due.",
            subj.name,
            mastery * 100.0,
            due
        ));
    }
    s
}

/// Encouragement is separate from milestone confetti and must point at real
/// upcoming dates or actual recorded outcomes.
pub fn contextual_encouragement(data: &LearnerData) -> Option<String> {
    let today = today_local();
    let events = data.upcoming_events(14);
    if let Some(e) = events.iter().find(|e| e.kind == "exam") {
        let days = days_between(&today, &e.date);
        return Some(format!(
            "{} is in {} day{}. A short retrieval session today is more useful than rereading.",
            e.title,
            days,
            if days == 1 { "" } else { "s" }
        ));
    }
    if let Some(e) = events.iter().find(|e| e.kind == "assignment") {
        let days = days_between(&today, &e.date);
        return Some(format!(
            "{} is due in {} day{}. Want to plan the work backwards from the deadline?",
            e.title,
            days,
            if days == 1 { "" } else { "s" }
        ));
    }
    let completed = data.completed_sessions();
    if completed.len() >= 3 {
        let recent: i64 = completed
            .iter()
            .rev()
            .take(5)
            .map(|s| session_seconds(s) / 60)
            .sum();
        return Some(format!(
            "You have logged {} focused minutes across your last {} sessions. The record is real — next step is spacing what you learned.",
            recent,
            completed.len().min(5)
        ));
    }
    None
}

/// Produces the date label used by the UI and prompts. Kept here so "today" is
/// consistent across calendar, study and tutor views.
pub fn local_today() -> (String, String) {
    let now = Local::now();
    (
        now.format("%A, %B %-d, %Y").to_string(),
        now.format("%Y-%m-%d").to_string(),
    )
}

/// Expands a session into its scheduled calendar time when available.
pub fn session_calendar_time(s: &StudySession) -> (Option<String>, Option<String>) {
    match (&s.scheduled_time, s.planned_minutes) {
        (Some(t), m) if !t.trim().is_empty() => {
            let parts: Vec<&str> = t.split(':').collect();
            let h: i32 = parts.first().and_then(|x| x.parse().ok()).unwrap_or(17);
            let min: i32 = parts.get(1).and_then(|x| x.parse().ok()).unwrap_or(0);
            let end = (h * 60 + min + m).clamp(0, 23 * 60 + 59);
            (
                Some(t.clone()),
                Some(format!("{:02}:{:02}", end / 60, end % 60)),
            )
        }
        _ => (None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learner::{CalendarEvent, LearnerData};

    fn student() -> LearnerData {
        let mut d = LearnerData::fresh("test");
        d.profile.session_minutes = 25;
        let s = d.add_subject("Biology", "Cells and genetics");
        let id = s.id;
        d.events.push(CalendarEvent {
            id: new_id("ev"),
            title: "Biology exam".into(),
            date: learner::add_days(&today_local(), 5),
            start_time: Some("09:00".into()),
            end_time: Some("10:30".into()),
            kind: "exam".into(),
            subject_id: Some(id.clone()),
            source: "user".into(),
            confirmed: true,
            ..Default::default()
        });
        d
    }

    fn card(d: &mut LearnerData, subject_id: &str) -> String {
        let r = ReviewItem {
            id: new_id("rev"),
            subject_id: subject_id.into(),
            topic: "Cell respiration".into(),
            question: "Where does glycolysis occur?".into(),
            answer: "In the cytoplasm".into(),
            due: today_local(),
            interval_days: 1,
            ease: 2.5,
            repetitions: 1,
            source: "test".into(),
            created_at: now(),
            updated_at: now(),
            ..Default::default()
        };
        let id = r.id.clone();
        d.review_items.push(r);
        id
    }

    #[test]
    fn teaching_guidance_explains_before_quizzing() {
        let guidance = prompt_guidance();
        assert!(guidance.contains("EXPLAIN FIRST"));
        assert!(guidance.contains("then ask 1–2 short retrieval questions"));
        assert!(!guidance.contains("before explaining"));
    }

    #[test]
    fn generates_a_bounded_plan_with_retrieval() {
        let mut d = student();
        let sid = d.subjects[0].id.clone();
        card(&mut d, &sid);
        let plan = generate_plan(&d, Some(&sid), 25, &[]);
        let total: i32 = plan.iter().map(|p| p.minutes).sum();
        assert!(total <= 25 + 5, "plan exceeded time: {total}");
        assert!(plan.iter().any(|p| p.kind == "retrieval"));
        assert!(
            plan.iter()
                .any(|p| matches!(p.technique.as_str(), "retrieval-practice" | "interleaving"))
        );
    }

    #[test]
    fn a_single_topic_plan_is_not_called_interleaving() {
        let d = student();
        let sid = d.subjects[0].id.clone();
        let plan = generate_plan(&d, Some(&sid), 25, &["Chain rule".to_string()]);
        let practice: Vec<&PlanStep> = plan.iter().filter(|p| p.kind == "practice").collect();
        assert!(!practice.is_empty());
        assert!(practice.iter().all(|p| !p.title.contains("Interleaved")));
        assert!(practice.iter().all(|p| p.technique == "retrieval-practice"));
    }

    #[test]
    fn session_plan_is_shorter_for_ten_minutes() {
        let d = student();
        let sid = d.subjects[0].id.clone();
        let plan = generate_plan(&d, Some(&sid), 10, &[]);
        assert!(plan.iter().map(|p| p.minutes).sum::<i32>() <= 15);
    }

    #[test]
    fn scheduler_spaces_correct_and_resets_misses() {
        let mut r = ReviewItem {
            id: "r".into(),
            subject_id: "s".into(),
            topic: "x".into(),
            question: "q".into(),
            answer: "a".into(),
            due: today_local(),
            interval_days: 4,
            ease: 2.5,
            repetitions: 2,
            source: "test".into(),
            created_at: now(),
            updated_at: now(),
            ..Default::default()
        };
        assert!(grade_review(&mut r, "good", None));
        assert!(r.interval_days >= 6);
        assert!(r.due > today_local());
        assert!(!grade_review(&mut r, "again", None));
        assert_eq!(r.interval_days, 1);
        assert_eq!(r.lapses, 1);
        assert_eq!(r.repetitions, 0);
    }

    #[test]
    fn completion_updates_memory_and_milestones() {
        let mut d = student();
        let sid = d.subjects[0].id.clone();
        let mut s = new_plan_session(
            &d,
            Some(sid),
            None,
            Some(20),
            Some(today_local()),
            None,
            vec![],
            "user",
        );
        s.status = "active".into();
        s.started_at = Some(now() - 900);
        s.last_resumed_at = Some(now() - 900);
        s.questions_answered = 4;
        s.questions_correct = 3;
        let id = s.id.clone();
        d.sessions.push(s);
        let out = complete_session(
            &mut d,
            &id,
            Reflection {
                went_well: "Explained respiration".into(),
                was_hard: "Details".into(),
                strategy_used: "Retrieval practice".into(),
                confidence_after: 0.7,
                note: String::new(),
                at: now(),
            },
        )
        .unwrap();
        assert!(out.milestones.iter().any(|m| m.kind == "first_session"));
        assert!(d.memories.subject.iter().any(|m| m.category == "progress"));
        assert!(d.memories.episodic.iter().any(|m| m.category == "event"));
        assert!(d.working.active_session.is_none());
    }

    #[test]
    fn cannot_complete_an_unstarted_session() {
        let mut d = student();
        let sid = d.subjects[0].id.clone();
        let s = new_plan_session(
            &d,
            Some(sid),
            None,
            Some(20),
            Some(today_local()),
            None,
            vec![],
            "user",
        );
        let id = s.id.clone();
        d.sessions.push(s);
        let out = complete_session(
            &mut d,
            &id,
            Reflection {
                confidence_after: 0.5,
                at: now(),
                ..Default::default()
            },
        );
        assert!(out.is_err());
        assert_eq!(d.sessions[0].status, "scheduled");
    }

    #[test]
    fn weekly_plan_avoids_existing_session_days() {
        let mut d = student();
        let sid = d.subjects[0].id.clone();
        card(&mut d, &sid);
        let tomorrow = learner::add_days(&today_local(), 1);
        let s = new_plan_session(
            &d,
            Some(sid),
            None,
            Some(20),
            Some(tomorrow.clone()),
            None,
            vec![],
            "user",
        );
        d.sessions.push(s);
        let slots = weekly_plan_slots(&d, 2);
        assert!(slots.iter().all(|s| s.date != tomorrow));
        assert!(slots.len() <= 2);
    }

    #[test]
    fn all_research_entries_have_citations() {
        for t in techniques() {
            assert!(!t.citations.is_empty(), "{} has no citation", t.id);
            assert!(!t.how_to_use.is_empty());
        }
        assert!(technique("retrieval-practice").is_some());
        assert!(!search("spacing").is_empty());
    }
}
