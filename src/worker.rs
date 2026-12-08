//! Persistent background worker.
//!
//! It runs inside the server, not inside a browser tab. Every pass plans cheap
//! deterministic jobs from real dates, uploads and sessions, then executes a
//! bounded number of them. Expensive or uncertain work is never done just to
//! look busy: a job with no usable source asks for the missing material and
//! waits instead of inventing it.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{Datelike, Local, Timelike};
use serde_json::Value;
use tokio::time::sleep;

use crate::{
    AppState,
    instructure::Canvas,
    docs,
    learner::{
        self, CalendarEvent, CalendarProposal, LearnerData, add_days, days_between, new_id, now,
        today_local,
    },
    materials, study,
    workspace::{
        self, BackgroundJob, JOB_ASSIGNMENT_PREP, JOB_COMPLETED, JOB_DAILY_DIGEST,
        JOB_DEADLINE_REMINDER, JOB_DOCUMENT_PROCESS, JOB_EXAM_PREP, JOB_FAILED, JOB_GRADE_CHECK,
        JOB_PENDING, JOB_PRACTICE_PREP, JOB_RESCHEDULE_SESSION, JOB_RUNNING, JOB_SKIPPED,
        JOB_WAITING, JobArtifact, Recommendation, Subtask,
    },
};

const MAX_JOBS_PER_USER_RUN: usize = 4;

pub fn spawn(st: Arc<AppState>) {
    tokio::spawn(async move {
        let secs = std::env::var("WORKER_INTERVAL_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(120)
            .clamp(20, 3600);
        // Small initial delay so startup is fast and the UI can load first.
        sleep(Duration::from_secs(3)).await;
        loop {
            if let Err(e) = run_once(st.clone()).await {
                eprintln!("background worker: {e}");
            }
            sleep(Duration::from_secs(secs)).await;
        }
    });
}

pub async fn run_once(st: Arc<AppState>) -> Result<(), String> {
    // Only students who actually have learning data. Processing a bare account
    // would create an empty learner file and generate no useful work.
    let mut users = st.learners.list_users().unwrap_or_default();
    users.sort();
    users.dedup();
    for username in users {
        if let Err(e) = run_user(st.clone(), &username).await {
            eprintln!("background worker ({username}): {e}");
        }
    }
    Ok(())
}

pub async fn run_user_now(st: Arc<AppState>, username: &str) {
    if let Err(e) = run_user(st, username).await {
        eprintln!("background worker ({username}): {e}");
    }
}

pub async fn run_user(st: Arc<AppState>, username: &str) -> Result<(), String> {
    // One pass per student at a time. A second trigger (upload, calendar
    // change, manual run) waits for the current pass and then runs, so no
    // useful work is silently dropped.
    static LOCKS: OnceLock<tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        OnceLock::new();
    let locks = LOCKS.get_or_init(|| tokio::sync::Mutex::new(HashMap::new()));
    let lock = {
        let mut map = locks.lock().await;
        map.entry(username.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    let _guard = lock.lock().await;
    run_user_inner(st, username).await
}

async fn run_user_inner(st: Arc<AppState>, username: &str) -> Result<(), String> {
    // Plan with cheap rules first.
    let planned = st
        .learners
        .update(username, |data| {
            // Keep storage tidy even for files uploaded before this build. The pass is
            // idempotent and does nothing once every original is in the right folder.
            let _ = crate::organize::organize(data, st.learners.dir(), username);
            let mut created = workspace::plan_jobs(data);
            crate::scheduler::replan(data);
            if let Some(user) = st.store.user(username)
                && user.canvas.is_some()
            {
                let today = today_local();
                let key = format!("grade_check:{today}");
                if !data.jobs.iter().any(|j| j.active() && j.dedupe_key == key) {
                    let mut job = BackgroundJob::new(
                        JOB_GRADE_CHECK,
                        "Check Canvas for returned or missing work",
                        "A new grade or missing submission may need attention.",
                        400,
                    );
                    job.dedupe_key = key;
                    job.source = "connector".into();
                    workspace::ensure_job(data, job);
                    created += 1;
                }
            }
            data.agent.last_scan_at = now();
            Ok(created)
        })
        .map_err(|e| e.to_string())?;
    let _ = planned;

    for _ in 0..MAX_JOBS_PER_USER_RUN {
        let next_id = st
            .learners
            .update(username, |data| {
                let mut candidates: Vec<&BackgroundJob> = data
                    .jobs
                    .iter()
                    .filter(|j| j.status == JOB_PENDING && j.next_run_at <= now())
                    .collect();
                candidates.sort_by(|a, b| {
                    b.priority
                        .cmp(&a.priority)
                        .then_with(|| a.created_at.cmp(&b.created_at))
                });
                let Some(job) = candidates.first() else {
                    return Ok(None);
                };
                let id = job.id.clone();
                if let Some(j) = workspace::job_mut(data, &id) {
                    j.status = JOB_RUNNING.into();
                    j.started_at = Some(now());
                    j.attempts += 1;
                    j.updated_at = now();
                }
                Ok(Some(id))
            })
            .map_err(|e| e.to_string())?;
        let Some(job_id) = next_id else {
            break;
        };
        if let Err(e) = execute_job(st.clone(), username, &job_id).await {
            fail_job(&st, username, &job_id, &e);
        }
    }

    // Deliver at most one due scheduled check-in, then allow one follow-up for a real
    // unanswered question and never again.
    let _ = st.learners.update(username, |data| {
        crate::scheduler::deliver_due(data);
        workspace::maybe_follow_up(data);
        Ok(())
    });

    // Idle is explicit and not an excuse to generate noise.
    let _ = st.learners.update(username, |data| {
        let active = data.jobs.iter().filter(|j| j.active()).count();
        if active == 0 {
            data.agent.last_idle_at = now();
        }
        Ok(())
    });
    Ok(())
}

fn fail_job(st: &AppState, username: &str, job_id: &str, error: &str) {
    let _ = st.learners.update(username, |data| {
        let Some(job) = workspace::job_mut(data, job_id) else {
            return Ok(());
        };
        if job.attempts < job.max_attempts {
            job.status = JOB_PENDING.into();
            job.next_run_at = now() + 60 * (1 << job.attempts.min(5));
            job.error = error.chars().take(600).collect();
            job.result = format!("Attempt {} failed; retrying.", job.attempts);
        } else {
            job.status = JOB_FAILED.into();
            job.completed_at = Some(now());
            job.error = error.chars().take(600).collect();
            job.result = "Failed after repeated attempts. The original data is unchanged.".into();
        }
        let failed_title = job.objective.clone();
        let failed_id = job.id.clone();
        job.updated_at = now();
        if job.status == JOB_FAILED {
            workspace::notify(
                data,
                &format!("job_failed:{failed_id}"),
                "system",
                "A background task could not finish",
                format!("“{failed_title}” failed: {error}"),
                30,
            );
        }
        workspace::record_feedback(data, "job", job_id, "failed", error);
        Ok(())
    });
}

fn finish(
    data: &mut LearnerData,
    job_id: &str,
    status: &str,
    result: &str,
    artifacts: Vec<JobArtifact>,
) {
    if let Some(job) = workspace::job_mut(data, job_id) {
        job.status = status.into();
        job.result = result.to_string();
        for a in artifacts {
            if !job
                .artifacts
                .iter()
                .any(|x| x.kind == a.kind && x.id == a.id)
            {
                job.artifacts.push(a);
            }
        }
        job.requires_input = status == JOB_WAITING;
        if status != JOB_WAITING {
            job.question.clear();
        }
        job.updated_at = now();
        if matches!(status, JOB_WAITING) {
            // No completed timestamp: it is genuinely waiting for the student.
        } else {
            job.completed_at = Some(now());
        }
        job.error.clear();
    }
    workspace::record_feedback(
        data,
        "job",
        job_id,
        if status == JOB_WAITING {
            "waiting"
        } else if status == JOB_SKIPPED {
            "skipped"
        } else {
            "completed"
        },
        result,
    );
}

async fn execute_job(st: Arc<AppState>, username: &str, job_id: &str) -> Result<(), String> {
    let (kind, data_snapshot) = st
        .learners
        .read(username, |data| {
            data.jobs
                .iter()
                .find(|j| j.id == job_id)
                .map(|j| (j.kind.clone(), data.clone()))
                .ok_or_else(|| "job disappeared".to_string())
        })
        .map_err(|e| e.to_string())??;
    match kind.as_str() {
        JOB_DOCUMENT_PROCESS => process_document(st.clone(), username, job_id).await,
        JOB_EXAM_PREP => prepare_exam(st.clone(), username, job_id),
        JOB_ASSIGNMENT_PREP | JOB_DEADLINE_REMINDER => {
            prepare_assignment(st.clone(), username, job_id)
        }
        JOB_PRACTICE_PREP => prepare_practice(st.clone(), username, job_id),
        JOB_RESCHEDULE_SESSION => reschedule_session(st.clone(), username, job_id),
        JOB_DAILY_DIGEST => daily_digest(st.clone(), username, job_id),
        JOB_GRADE_CHECK => grade_check(st.clone(), username, job_id).await,
        other => {
            let _ = st.learners.update(username, |data| {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    &format!("No executor for job type “{other}”."),
                    Vec::new(),
                );
                Ok(())
            });
            let _ = data_snapshot;
            Ok(())
        }
    }
}

// ---- document processing ---------------------------------------------------------------

/// Queues the background job that reads a new or changed document: extraction,
/// classification, syllabus-date proposals, requirement subtasks, tutor context and
/// study material. Shared by uploads and the Canvas import. Returns the job id and
/// whether a job was actually created (an identical one may already be queued).
pub(crate) fn enqueue_document_job(
    data: &mut LearnerData,
    doc: &learner::Document,
    source: &str,
) -> (String, bool) {
    let reason = if source == "canvas" {
        "Course material was imported from Canvas and needs reading and links to your subjects and tasks."
    } else {
        "A new file was uploaded and needs extraction, classification and links to your subjects and tasks."
    };
    let mut job = BackgroundJob::new(
        JOB_DOCUMENT_PROCESS,
        &format!("Process “{}”", doc.title),
        reason,
        1200,
    );
    job.subject_id = doc.subject_id.clone();
    job.document_id = Some(doc.id.clone());
    // The content hash is part of the key so an edited document is processed again.
    job.dedupe_key = format!(
        "document_process:{}:{}",
        doc.id,
        doc.hash.chars().take(8).collect::<String>()
    );
    job.source = source.into();
    workspace::ensure_job(data, job)
}

async fn process_document(st: Arc<AppState>, username: &str, job_id: &str) -> Result<(), String> {
    let doc = st
        .learners
        .read(username, |data| {
            data.jobs
                .iter()
                .find(|j| j.id == job_id)
                .and_then(|j| j.document_id.clone())
                .and_then(|id| data.documents.iter().find(|d| d.id == id).cloned())
        })
        .map_err(|e| e.to_string())?;
    let Some(doc) = doc else {
        let _ = st.learners.update(username, |data| {
            finish(
                data,
                job_id,
                JOB_SKIPPED,
                "The document no longer exists.",
                Vec::new(),
            );
            Ok(())
        });
        return Ok(());
    };

    let mut extracted = docs::ExtractedFile::default();
    if doc.content.trim().len() >= 40 && doc.source_kind != "upload" {
        extracted.text = doc.content.clone();
        extracted.doc_type = docs::classify(&doc.title, &doc.content);
    } else if !doc.stored_path.is_empty() {
        let path = st.learners.dir().join(&doc.stored_path);
        let bytes = match tokio::fs::read(&path).await {
            Ok(b) => b,
            Err(e) => {
                let msg = format!("Could not read the stored original: {e}");
                let _ = st.learners.update(username, |data| {
                    if let Some(d) = data.documents.iter_mut().find(|d| d.id == doc.id) {
                        d.processing_status = "failed".into();
                        d.processing_note = msg.clone();
                        d.updated_at = now();
                    }
                    finish(data, job_id, JOB_FAILED, &msg, Vec::new());
                    Ok(())
                });
                return Ok(());
            }
        };
        let file_name = doc.file_name.clone();
        let mime = doc.mime.clone();
        let extracted =
            tokio::task::spawn_blocking(move || docs::extract(&file_name, &mime, &bytes))
                .await
                .map_err(|e| format!("extraction task failed: {e}"))?;
        // Move the result into our outer variable.
        return apply_extracted(st, username, job_id, doc, extracted).await;
    } else {
        extracted.note = "There is no stored file or text for this document.".into();
    }
    apply_extracted(st, username, job_id, doc, extracted).await
}

async fn apply_extracted(
    st: Arc<AppState>,
    username: &str,
    job_id: &str,
    doc: learner::Document,
    extracted: docs::ExtractedFile,
) -> Result<(), String> {
    let text = extracted.text.trim().to_string();
    let doc_type = if extracted.doc_type.is_empty() {
        docs::classify(&doc.file_name, &text)
    } else {
        extracted.doc_type.clone()
    };
    let better_title = text
        .lines()
        .map(str::trim)
        .find(|line| {
            let n = line.chars().count();
            (8..=100).contains(&n)
                && !line.ends_with('.')
                && line.chars().filter(|c| c.is_alphabetic()).count() >= 4
        })
        .map(|line| line.trim_matches(['#', '*', ' ']).to_string());
    let subject_id = st
        .learners
        .read(username, |data| {
            doc.subject_id
                .clone()
                .or_else(|| docs::infer_subject(data, &doc.title, &text))
        })
        .map_err(|e| e.to_string())?;

    // A review guide or assignment can be matched to an existing task before
    // we generate anything, so the materials belong to the right event.
    let (event_id, requirements, dates) = st
        .learners
        .read(username, |data| {
            let mut event_id = docs::match_event(data, &doc.title, &text, subject_id.as_deref());
            if event_id.is_none()
                && doc_type == "review_guide"
                && let Some(sid) = subject_id.as_deref()
            {
                let today = today_local();
                event_id = data
                    .events
                    .iter()
                    .filter(|e| {
                        e.kind == "exam"
                            && !e.completed
                            && e.subject_id.as_deref() == Some(sid)
                            && e.date >= today
                    })
                    .min_by_key(|e| e.date.clone())
                    .map(|e| e.id.clone());
            }
            let requirements =
                if matches!(doc_type.as_str(), "assignment" | "syllabus" | "worksheet") {
                    docs::extract_requirements(&text)
                } else {
                    Vec::new()
                };
            let dates = if doc_type == "syllabus" {
                docs::extract_dates(&text)
            } else {
                Vec::new()
            };
            (event_id, requirements, dates)
        })
        .map_err(|e| e.to_string())?;

    let mut generated_note = String::new();
    let mut artifacts: Vec<JobArtifact> = Vec::new();
    let mut needs_subject = false;
    let mut material_available = false;
    let mut material_question: Option<String> = None;
    let mut notifications: Vec<(String, String, String, String, i32)> = Vec::new();

    let result = st
        .learners
        .update(username, |data| {
            let (doc_id, doc_title, doc_processing_note) = {
                let Some(d) = data.documents.iter_mut().find(|d| d.id == doc.id) else {
                    return Err("The document was deleted while it was being processed.".to_string());
                };
                d.content = text.clone();
                // Canvas items already have the teacher's own title; keep it.
                if let Some(title) = &better_title
                    && d.source != "canvas"
                    && d.title.len() < 30
                {
                    d.title = truncate(title, 100);
                }
                d.doc_type = doc_type.clone();
                d.text_chars = text.chars().count();
                d.pages = extracted.pages.max(if d.pages > 0 { d.pages } else { 0 });
                d.processing_status = "ready".into();
                d.processing_note = extracted.note.clone();
                d.processed_at = Some(now());
                d.updated_at = now();
                if d.subject_id.is_none() {
                    d.subject_id = subject_id.clone();
                }
                if d.source_kind.is_empty() {
                    d.source_kind = if d.url.is_some() { "link".into() } else { "note".into() };
                }

                // Link the original document to the event and create real subtasks
                // from explicit requirements. No fake checklist items.
                if let Some(eid) = &event_id
                    && let Some(event) = data.events.iter_mut().find(|e| e.id == *eid)
                {
                    if !event.document_ids.contains(&d.id) {
                        event.document_ids.push(d.id.clone());
                    }
                    d.related_event_ids.push(eid.clone());
                    d.related_assignment_id = Some(eid.clone());
                    for req in &requirements {
                        let key = req.to_lowercase();
                        if !event
                            .subtasks
                            .iter()
                            .any(|s| s.text.to_lowercase() == key)
                        {
                            event.subtasks.push(Subtask {
                                id: new_id("task"),
                                text: req.clone(),
                                done: false,
                                source_document_id: Some(d.id.clone()),
                                created_at: now(),
                            });
                        }
                    }
                    if !requirements.is_empty() {
                        generated_note = format!(
                            "Added {} requirement{} to “{}”.",
                            requirements.len(),
                            if requirements.len() == 1 { "" } else { "s" },
                            event.title
                        );
                    }
                }
                (d.id.clone(), d.title.clone(), d.processing_note.clone())
            };

            // Syllabus dates become unconfirmed proposals, never silent calendar
            // changes. Existing matching dates are left alone.
            let mut proposals_added = 0;
            for (date, line) in &dates {
                if *date < today_local() {
                    continue;
                }
                let title = event_title_from_line(line);
                if title.len() < 3 {
                    continue;
                }
                let already = data.events.iter().any(|e| {
                    e.date == *date && learner::similarity(&e.title, &title) > 0.72
                }) || data.proposals.iter().any(|p| {
                    p.status == "pending"
                        && p.event.as_ref().is_some_and(|e| {
                            e.date == *date && learner::similarity(&e.title, &title) > 0.72
                        })
                });
                if already {
                    continue;
                }
                let kind = if line.to_lowercase().contains("exam")
                    || line.to_lowercase().contains("final")
                    || line.to_lowercase().contains("midterm")
                    || line.to_lowercase().contains("quiz")
                    || line.to_lowercase().contains("test")
                {
                    "exam"
                } else if line.to_lowercase().contains("assignment")
                    || line.to_lowercase().contains("paper")
                    || line.to_lowercase().contains("essay")
                    || line.to_lowercase().contains("project")
                    || line.to_lowercase().contains("homework")
                    || line.to_lowercase().contains("due")
                {
                    "assignment"
                } else {
                    "other"
                };
                let event = CalendarEvent {
                    id: new_id("evt"),
                    title: title.clone(),
                    date: date.clone(),
                    kind: kind.into(),
                    subject_id: subject_id.clone(),
                    notes: format!("Found in “{}”: {}", doc_title, truncate(line, 400)),
                    source: "ai".into(),
                    confirmed: false,
                    ..Default::default()
                };
                data.proposals.push(CalendarProposal {
                    id: new_id("prop"),
                    action: "create".into(),
                    event_id: None,
                    event: Some(event),
                    reason: format!("“{}” lists this date. Approve it if it is real.", doc_title),
                    status: "pending".into(),
                    created_at: now(),
                    resolved_at: None,
                    result: String::new(),
                });
                proposals_added += 1;
                if proposals_added >= 5 {
                    break;
                }
            }
            if proposals_added > 0 {
                generated_note = format!(
                    "{generated_note} Found {proposals_added} date{} to review in Calendar.",
                    if proposals_added == 1 { "" } else { "s" }
                )
                .trim()
                .to_string();
                workspace::add_recommendation(
                    data,
                    Recommendation {
                        id: new_id("rec"),
                        kind: "document".into(),
                        title: format!("Review dates found in “{}”", doc_title),
                        reason: format!(
                            "I found {} date{} that may belong on your calendar. Nothing was changed until you approve it.",
                            proposals_added,
                            if proposals_added == 1 { "" } else { "s" }
                        ),
                        priority: 72,
                        subject_id: subject_id.clone(),
                        action_kind: "open_calendar".into(),
                        action_ref: String::new(),
                        dedupe_key: format!("doc_dates:{doc_id}"),
                        created_at: now(),
                        ..Default::default()
                    },
                );
                workspace::notify_action(
                    data,
                    &format!("doc_dates:{doc_id}"),
                    "document",
                    format!("Dates found in “{}”", doc_title),
                    format!(
                        "{} date{} need review. Approve only the ones that are real.",
                        proposals_added,
                        if proposals_added == 1 { "" } else { "s" }
                    ),
                    72,
                    "Review in Calendar",
                    "open_calendar",
                    "",
                );
            }

            // Update the tutor's shared context with a factual, sourced note.
            if let Some(sid) = subject_id.as_deref() {
                add_tutor_context(
                    data,
                    sid,
                    "material",
                    &format!("New material: {doc_title}"),
                    &format!(
                        "{} — {}. {}",
                        doc_title,
                        if doc_type.is_empty() { "document" } else { &doc_type },
                        text.chars().take(500).collect::<String>()
                    ),
                    "document",
                    &doc_id,
                    0.82,
                );
            }

            // Review guides and exam material produce grounded study resources.
            if matches!(doc_type.as_str(), "review_guide" | "notes" | "slides" | "worksheet") {
                if let Some(sid) = subject_id.as_deref() {
                    let topic = event_id
                        .as_ref()
                        .and_then(|id| data.events.iter().find(|e| e.id == *id))
                        .map(|e| e.title.clone())
                        .unwrap_or_else(|| doc_title.clone());
                    let source_docs = if event_id.is_some() {
                        material_docs_for_exam(data, sid, event_id.as_deref())
                    } else {
                        vec![doc_id.clone()]
                    };
                    let generated = materials::generate_for(
                        data,
                        sid,
                        event_id.as_deref(),
                        &topic,
                        &source_docs,
                    );
                    if let Some(deck) = &generated.deck {
                        artifacts.push(JobArtifact {
                            kind: "flashcard_deck".into(),
                            id: deck.id.clone(),
                            title: deck.title.clone(),
                        });
                    }
                    if let Some(quiz) = &generated.quiz {
                        artifacts.push(JobArtifact {
                            kind: "quiz".into(),
                            id: quiz.id.clone(),
                            title: quiz.title.clone(),
                        });
                    }
                    if !generated_note.is_empty() {
                        generated_note.push(' ');
                    }
                    generated_note.push_str(&generated.note);
                    if generated.needs_input {
                        material_question = Some(generated.note.clone());
                    } else {
                        material_available = true;
                    }
                } else {
                    needs_subject = true;
                }
            }

            // If this upload was the missing material for an exam, resolve the
            // waiting preparation job and tell the student what changed.
            if material_available
                && let Some(eid) = &event_id
            {
                let waiting_jobs: Vec<String> = data
                    .jobs
                    .iter()
                    .filter(|j| {
                        j.kind == JOB_EXAM_PREP
                            && j.event_id.as_deref() == Some(eid.as_str())
                            && matches!(j.status.as_str(), JOB_PENDING | JOB_WAITING)
                    })
                    .map(|j| j.id.clone())
                    .collect();
                for jid in waiting_jobs {
                    if let Some(j) = workspace::job_mut(data, &jid) {
                        j.status = JOB_PENDING.into();
                        j.requires_input = false;
                        j.question.clear();
                        j.attempts = 0;
                        j.next_run_at = now();
                        j.updated_at = now();
                        j.result = "Course material arrived; rerunning preparation with it.".into();
                        j.error.clear();
                    }
                }
                let stale: Vec<String> = data
                    .recommendations
                    .iter()
                    .filter(|r| {
                        r.active()
                            && r.kind == "materials"
                            && r.action_kind == "open_files"
                            && subject_id.as_deref() == r.subject_id.as_deref()
                    })
                    .map(|r| r.id.clone())
                    .collect();
                for rid in stale {
                    workspace::record_feedback(data, "recommendation", &rid, "completed", "");
                }
                if let Some(q) = data.agent.pending_question.as_mut()
                    && q.key.contains("exam_material_question")
                {
                    q.answered_at = Some(now());
                }
                let title = data
                    .events
                    .iter()
                    .find(|e| e.id == *eid)
                    .map(|e| e.title.clone())
                    .unwrap_or_else(|| doc_title.clone());
                let exam_job_will_message = data.jobs.iter().any(|j| {
                    j.kind == JOB_EXAM_PREP
                        && j.event_id.as_deref() == Some(eid.as_str())
                        && j.active()
                });
                if !exam_job_will_message {
                    workspace::notify(
                        data,
                        &format!("doc_exam_ready:{eid}"),
                        "materials",
                        format!("Materials updated for “{title}”"),
                        "The uploaded file was processed and the prepared flashcards and quiz were updated from it.",
                        90,
                    );
                }
                if let Some(sid) = subject_id.as_deref() {
                    workspace::tutor_message(
                        data,
                        sid,
                        &format!(
                            "I added “{}” to our shared material and updated the study resources for {}. I can quiz you from the new source whenever you want.",
                            doc_title, title
                        ),
                        &format!("tutor_material:{eid}:{}", doc.id),
                    );
                }
                if !exam_job_will_message {
                    workspace::proactive_message_now(
                        data,
                        &format!(
                            "I processed “{}” and updated the study materials for {}. The tutor now has the new source. Open This Week to review the flashcards or start the practice quiz.",
                            doc_title, title
                        ),
                        90,
                        &format!("doc_exam_ready_msg:{eid}"),
                    );
                }
            }

            // A notification only when there is an action or a real artifact.
            if needs_subject {
                let question = format!(
                    "Which subject does “{}” belong to? I’ve stored it safely, but I need the subject before I can connect it to the right tutor and materials.",
                    doc_title
                );
                if let Some(job) = workspace::job_mut(data, job_id) {
                    job.question = question.clone();
                }
                notifications.push((
                    format!("doc_needs_subject:{doc_id}"),
                    "document".into(),
                    format!("Where should “{}” go?", doc_title),
                    question.clone(),
                    75,
                ));
            } else if let Some(question) = &material_question {
                if let Some(job) = workspace::job_mut(data, job_id) {
                    job.question = question.clone();
                }
                notifications.push((
                    format!("doc_needs_material:{doc_id}"),
                    "document".into(),
                    format!("More detail needed for “{}”", doc_title),
                    question.clone(),
                    60,
                ));
            } else if !artifacts.is_empty()
                && !event_id.as_ref().is_some_and(|eid| {
                    data.jobs.iter().any(|j| {
                        j.kind == JOB_EXAM_PREP
                            && j.event_id.as_deref() == Some(eid.as_str())
                            && j.active()
                    })
                })
            {
                notifications.push((
                    format!("doc_ready:{doc_id}"),
                    "materials".into(),
                    format!("Study material ready from “{}”", doc_title),
                    if generated_note.is_empty() {
                        "I processed the file and connected it to your work.".into()
                    } else {
                        generated_note.clone()
                    },
                    65,
                ));
            } else if doc_processing_note.len() > 20 {
                notifications.push((
                    format!("doc_note:{doc_id}"),
                    "document".into(),
                    format!("Stored “{}”", doc_title),
                    doc_processing_note.clone(),
                    35,
                ));
            }
            Ok((needs_subject, artifacts.clone()))
        })
        .map_err(|e| e.to_string())?;

    let (waiting, artifacts) = result;
    let _ = st.learners.update(username, |data| {
        // A Canvas import can bring in dozens of documents at once; it reports once for
        // the whole course instead of notifying per file.
        if doc.source != "canvas" {
            for (key, kind, title, body, priority) in &notifications {
                workspace::notify(data, key, kind, title, body, *priority);
            }
        }
        if waiting {
            let q = workspace::job(data, job_id)
                .map(|j| j.question.clone())
                .unwrap_or_else(|| "Which subject does this document belong to?".into());
            finish(
                data,
                job_id,
                JOB_WAITING,
                "Stored the file and extracted what I can. I need one clarification to connect it.",
                artifacts.clone(),
            );
            if let Some(job) = workspace::job_mut(data, job_id) {
                job.question = q.clone();
            }
            let text = if needs_subject {
                format!(
                    "I stored “{}” and extracted its text, but I need to know which subject it belongs to before I connect it to the right tutor.",
                    doc.title
                )
            } else {
                format!(
                    "I read “{}”, but I didn’t find clear definitions or review questions I can turn into accurate study material. Adding a review sheet or a few notes would let me build it properly.",
                    doc.title
                )
            };
            workspace::proactive_message(data, &text, 80, &format!("doc_question:{}", doc.id));
        } else {
            finish(
                data,
                job_id,
                JOB_COMPLETED,
                if generated_note.is_empty() {
                    "Processed and connected the document."
                } else {
                    &generated_note
                },
                artifacts,
            );
        }
        // File it after classification: class/type folders are now known. This also refiles
        // earlier uploads when this new document reveals which class they belong to.
        let _ = crate::organize::organize(data, st.learners.dir(), username);
        Ok(())
    });
    Ok(())
}

fn event_title_from_line(line: &str) -> String {
    let mut s = line.trim().to_string();
    // A leading date ("12/17 — Final paper") is not the title.
    if let Some(first) = s.split_whitespace().next()
        && first.contains('/')
        && first.chars().any(|c| c.is_ascii_digit())
    {
        s = s[first.len()..]
            .trim_start_matches(|c: char| c == ' ' || c == '—' || c == '–' || c == '-' || c == ',')
            .trim()
            .to_string();
    }
    // Prefer the meaningful part before a dash or colon.
    for sep in [" — ", " – ", " - ", ": "] {
        if let Some((left, _)) = s.split_once(sep) {
            let left = left.trim();
            if left.len() >= 3 && left.len() <= 100 {
                s = left.to_string();
                break;
            }
        }
    }
    let lower = s.to_lowercase();
    if let Some(pos) = lower.find(" due ") {
        let rest = &lower[pos + 5..];
        if rest.chars().any(|c| c.is_ascii_digit())
            || rest.starts_with("jan")
            || rest.starts_with("feb")
            || rest.starts_with("mar")
            || rest.starts_with("apr")
            || rest.starts_with("may")
            || rest.starts_with("jun")
            || rest.starts_with("jul")
            || rest.starts_with("aug")
            || rest.starts_with("sep")
            || rest.starts_with("oct")
            || rest.starts_with("nov")
            || rest.starts_with("dec")
        {
            s = s[..pos].trim().to_string();
        }
    }
    let lower = s.to_lowercase();
    for prefix in ["due:", "assignment:", "exam:", "quiz:", "test:"] {
        if lower.starts_with(prefix) {
            s = s[prefix.len()..].trim().to_string();
            break;
        }
    }
    s = s
        .trim_start_matches(|c: char| {
            c.is_ascii_digit() || c == '/' || c == '-' || c == ',' || c == '.'
        })
        .trim()
        .to_string();
    truncate(&s, 100)
}

fn friendly_date(date: &str) -> String {
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map(|d| d.format("%A, %B %-d").to_string())
        .unwrap_or_else(|_| date.to_string())
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

pub(crate) fn add_tutor_context(
    data: &mut LearnerData,
    subject_id: &str,
    kind: &str,
    title: &str,
    text: &str,
    source: &str,
    ref_id: &str,
    confidence: f32,
) {
    if let Some(existing) = data.tutor_context.iter_mut().find(|c| {
        c.subject_id.as_deref() == Some(subject_id)
            && c.kind == kind
            && (c.ref_id == ref_id || learner::similarity(&c.title, title) > 0.8)
    }) {
        existing.text = text.to_string();
        existing.confidence = existing.confidence.max(confidence);
        existing.updated_at = now();
        return;
    }
    let t = now();
    data.tutor_context.push(workspace::TutorContextItem {
        id: new_id("ctx"),
        subject_id: Some(subject_id.to_string()),
        kind: kind.into(),
        title: title.into(),
        text: text.into(),
        confidence,
        source: source.into(),
        ref_id: ref_id.into(),
        created_at: t,
        updated_at: t,
    });
    if data.tutor_context.len() > 300 {
        let drop = data.tutor_context.len() - 300;
        data.tutor_context.drain(0..drop);
    }
}

// ---- exam and assignment preparation ---------------------------------------------------

/// Study material should come from review guides, notes, slides or
/// worksheets before assignment instructions and syllabi, which describe
/// requirements rather than the concepts being assessed.
pub(crate) fn material_docs_for_exam(
    data: &LearnerData,
    subject_id: &str,
    event_id: Option<&str>,
) -> Vec<String> {
    let all: Vec<&learner::Document> = data
        .documents
        .iter()
        .filter(|d| {
            (d.processing_status == "ready"
                || (d.processing_status.is_empty() && !d.content.trim().is_empty()))
                && (d.subject_id.as_deref() == Some(subject_id)
                    || event_id.is_some_and(|id| d.related_event_ids.iter().any(|x| x == id)))
        })
        .collect();
    let event_docs: Vec<&learner::Document> = event_id
        .map(|id| {
            all.iter()
                .copied()
                .filter(|d| d.related_event_ids.iter().any(|x| x == id))
                .collect()
        })
        .unwrap_or_default();
    let base: &[&learner::Document] = if event_docs.is_empty() {
        &all
    } else {
        &event_docs
    };
    let preferred: Vec<String> = base
        .iter()
        .filter(|d| {
            matches!(
                d.doc_type.as_str(),
                "review_guide" | "notes" | "slides" | "worksheet"
            )
        })
        .map(|d| d.id.clone())
        .collect();
    if !preferred.is_empty() {
        return preferred;
    }
    base.iter()
        .filter(|d| d.doc_type != "syllabus")
        .map(|d| d.id.clone())
        .collect()
}

fn prepare_exam(st: Arc<AppState>, username: &str, job_id: &str) -> Result<(), String> {
    let result = st
        .learners
        .update(username, |data| {
            let job = workspace::job(data, job_id).cloned().ok_or_else(|| "job missing".to_string())?;
            let Some(event_id) = job.event_id.clone() else {
                finish(data, job_id, JOB_SKIPPED, "The exam event no longer exists.", Vec::new());
                return Ok(());
            };
            let Some(event) = data.events.iter().find(|e| e.id == event_id).cloned() else {
                finish(data, job_id, JOB_SKIPPED, "The exam event no longer exists.", Vec::new());
                return Ok(());
            };
            if event.completed || event.date < today_local() {
                finish(data, job_id, JOB_SKIPPED, "The exam date has passed or is complete.", Vec::new());
                return Ok(());
            }
            let Some(subject_id) = event.subject_id.clone() else {
                let question = format!(
                    "Which subject is “{}” for? I can prepare it once it is connected to a subject tutor.",
                    event.title
                );
                if let Some(j) = workspace::job_mut(data, job_id) {
                    j.question = question.clone();
                }
                finish(
                    data,
                    job_id,
                    JOB_WAITING,
                    "The exam has no subject, so materials cannot be grounded in the right course.",
                    Vec::new(),
                );
                if let Some(j) = workspace::job_mut(data, job_id) {
                    j.question = question.clone();
                }
                workspace::notify(
                    data,
                    &format!("exam_needs_subject:{event_id}"),
                    "exam",
                    format!("Which subject is “{}”?", event.title),
                    &question,
                    85,
                );
                workspace::proactive_message(
                    data,
                    &format!(
                        "Your “{}” is on {}. Which subject is it for? Once you tell me, I’ll connect it to the right tutor and build the review material.",
                        event.title, event.date
                    ),
                    85,
                    &format!("exam_question:{event_id}"),
                );
                return Ok(());
            };
            let subject_name = data
                .subject(&subject_id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "your course".into());
            let days = days_between(&today_local(), &event.date);
            let doc_ids = material_docs_for_exam(data, &subject_id, Some(&event_id));
            let topic = event.title.clone();
            let generated = materials::generate_for(data, &subject_id, Some(&event_id), &topic, &doc_ids);
            let mut artifacts: Vec<JobArtifact> = Vec::new();
            if let Some(deck) = &generated.deck {
                artifacts.push(JobArtifact {
                    kind: "flashcard_deck".into(),
                    id: deck.id.clone(),
                    title: deck.title.clone(),
                });
            }
            if let Some(quiz) = &generated.quiz {
                artifacts.push(JobArtifact {
                    kind: "quiz".into(),
                    id: quiz.id.clone(),
                    title: quiz.title.clone(),
                });
            }

            // Shared context: exam + material + observed weaknesses.
            add_tutor_context(
                data,
                &subject_id,
                "exam",
                &format!("{} · {}", event.title, event.date),
                &format!(
                    "Upcoming exam on {} (in {} days). Materials used: {}.",
                    event.date,
                    days.max(0),
                    if generated.source_titles.is_empty() {
                        "none yet".to_string()
                    } else {
                        generated.source_titles.join(", ")
                    }
                ),
                "calendar",
                &event_id,
                0.92,
            );
            let weak = workspace::weak_topics(data, &subject_id, 3);
            for (topic, accuracy) in &weak {
                add_tutor_context(
                    data,
                    &subject_id,
                    "struggle",
                    &format!("Needs practice: {topic}"),
                    &format!("Recent quiz/study accuracy on {topic} is {:.0}%, below the 75% review threshold.", accuracy * 100.0),
                    "quiz",
                    &subject_id,
                    0.8,
                );
            }

            if generated.needs_input {
                let question = format!(
                    "I don’t have usable course material for {} yet. Do you have the review sheet, class notes or assignment instructions? Upload them and I’ll build the flashcards and quiz from those—not from generic internet facts.",
                    event.title
                );
                finish(
                    data,
                    job_id,
                    JOB_WAITING,
                    &generated.note,
                    Vec::new(),
                );
                if let Some(j) = workspace::job_mut(data, job_id) {
                    j.question = question.clone();
                }
                workspace::notify(
                    data,
                    &format!("exam_needs_material:{event_id}"),
                    "exam",
                    format!("Materials needed for {}", subject_name),
                    &question,
                    88,
                );
                workspace::add_recommendation(
                    data,
                    workspace::Recommendation {
                        id: new_id("rec"),
                        kind: "materials".into(),
                        title: format!("Add course material for {subject_name}"),
                        reason: format!("{} is in {} days and I have no usable source to build accurate questions.", event.title, days.max(0)),
                        priority: 90,
                        subject_id: Some(subject_id.clone()),
                        action_kind: "open_files".into(),
                        action_ref: String::new(),
                        dedupe_key: format!("materials:{event_id}"),
                        created_at: now(),
                        ..Default::default()
                    },
                );
                let text = format!(
                    "Your {} exam is {}. I don’t have usable course material yet, so I won’t invent questions. Do you have a review sheet, class notes, or the assignment instructions? Upload anything you have and I’ll prepare the flashcards and practice quiz.",
                    subject_name,
                    if days == 0 {
                        "today".to_string()
                    } else if days == 1 {
                        "tomorrow".to_string()
                    } else {
                        format!("in {days} days")
                    }
                );
                workspace::proactive_message(data, &text, 90, &format!("exam_material_question:{event_id}"));
                return Ok(());
            }

            // If preparation now has real material, close the earlier request
            // for material and mark the unanswered question resolved.
            let stale: Vec<String> = data
                .recommendations
                .iter()
                .filter(|r| {
                    r.active()
                        && r.kind == "materials"
                        && r.subject_id.as_deref() == Some(subject_id.as_str())
                })
                .map(|r| r.id.clone())
                .collect();
            for rid in stale {
                workspace::record_feedback(data, "recommendation", &rid, "completed", "");
            }
            // Direct fallback: older records may predate the feedback path.
            for r in data.recommendations.iter_mut() {
                if r.kind == "materials"
                    && r.status == "new"
                    && r.subject_id.as_deref() == Some(subject_id.as_str())
                {
                    r.status = "completed".into();
                    r.resolved_at = Some(now());
                    r.feedback = "completed".into();
                }
            }
            if let Some(q) = data.agent.pending_question.as_mut()
                && q.key.contains("exam_material_question")
            {
                q.answered_at = Some(now());
            }

            // A suggested or scheduled session, depending on calendar permission.
            let permission = data.settings.ai_calendar_write;
            let mut session_id = None;
            if let Some(existing) = data
                .sessions
                .iter()
                .find(|s| {
                    s.subject_id.as_deref() == Some(&subject_id)
                        && matches!(s.status.as_str(), "scheduled" | "suggested" | "active" | "paused")
                        && s.scheduled_date.as_deref() == Some(event.date.as_str())
                })
                .map(|s| s.id.clone())
            {
                session_id = Some(existing);
            } else if let Some((date, time)) = find_slot(data, &event.date, data.agent.preferred_session_minutes.max(30)) {
                let mut topics = weak.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>();
                if topics.is_empty() {
                    topics.push(event.title.clone());
                }
                let title = format!("Exam prep: {subject_name}");
                let minutes = data.agent.preferred_session_minutes.clamp(20, 50);
                let mut session = study::new_plan_session(
                    data,
                    Some(subject_id.clone()),
                    Some(title.clone()),
                    Some(minutes),
                    Some(date.clone()),
                    Some(time.clone()),
                    topics,
                    "ai",
                );
                session.status = if permission {
                    "scheduled".into()
                } else {
                    "suggested".into()
                };
                session.event_id = Some(event_id.clone());
                session.summary = format!(
                    "Prepared for {} on {}. {}",
                    event.title,
                    event.date,
                    if permission {
                        "Added to your calendar."
                    } else {
                        "Suggested until you start it."
                    }
                );
                let id = session.id.clone();
                data.sessions.push(session);
                session_id = Some(id.clone());
                artifacts.push(JobArtifact {
                    kind: "study_session".into(),
                    id,
                    title,
                });
            }

            if let Some(sid) = &session_id {
                workspace::add_recommendation(
                    data,
                    workspace::Recommendation {
                        id: new_id("rec"),
                        kind: "study_session".into(),
                        title: format!("Start the prepared {subject_name} review"),
                        reason: format!(
                            "{} is in {} days. The session already has a plan built from your material.",
                            event.title,
                            days.max(0)
                        ),
                        priority: 95,
                        subject_id: Some(subject_id.clone()),
                        action_kind: "start_session".into(),
                        action_ref: sid.clone(),
                        dedupe_key: format!("session:{sid}"),
                        created_at: now(),
                        ..Default::default()
                    },
                );
            }
            workspace::add_recommendation(
                data,
                workspace::Recommendation {
                    id: new_id("rec"),
                    kind: "tutor".into(),
                    title: format!("Open the {subject_name} tutor"),
                    reason: format!(
                        "{} is in {} days. Your tutor now has the exam topics, sources and observed weak areas.",
                        event.title,
                        days.max(0)
                    ),
                    priority: 92,
                    subject_id: Some(subject_id.clone()),
                    action_kind: "open_tutor".into(),
                    action_ref: subject_id.clone(),
                    dedupe_key: format!("tutor_exam:{event_id}"),
                    created_at: now(),
                    ..Default::default()
                },
            );

            let weak_line = weak
                .first()
                .map(|(t, a)| format!(" Start with {t}; recent accuracy there is {:.0}%.", a * 100.0))
                .unwrap_or_default();
            let when = if days == 0 {
                "today".to_string()
            } else if days == 1 {
                "tomorrow".to_string()
            } else {
                format!("on {} (in {} days)", friendly_date(&event.date), days)
            };
            let body = format!(
                "{}. I prepared {} flashcard{} and {} practice question{} from {}.{}",
                event.title,
                if let Some(deck) = &generated.deck { deck.card_ids.len() } else { 0 },
                if generated.deck.as_ref().is_some_and(|d| d.card_ids.len() == 1) { "" } else { "s" },
                generated.quiz.as_ref().map(|q| q.questions.len()).unwrap_or(0),
                if generated.quiz.as_ref().is_some_and(|q| q.questions.len() == 1) { "" } else { "s" },
                if generated.source_titles.is_empty() {
                    "your course notes".to_string()
                } else {
                    generated.source_titles.join(", ")
                },
                weak_line
            );
            let quiz_ref = generated
                .quiz
                .as_ref()
                .map(|q| q.id.clone())
                .unwrap_or_default();
            workspace::notify_action(
                data,
                &format!("exam_ready:{event_id}"),
                "exam",
                format!("{} prep is ready", subject_name),
                &format!("Your exam is {when}. {body}"),
                92,
                if quiz_ref.is_empty() { "Open This Week" } else { "Start quiz" },
                if quiz_ref.is_empty() { "" } else { "open_quiz" },
                &quiz_ref,
            );
            let first_topic = weak
                .first()
                .map(|(t, _)| t.clone())
                .or_else(|| {
                    generated.deck.as_ref().and_then(|deck| {
                        data.review_items
                            .iter()
                            .find(|r| r.deck_id.as_deref() == Some(deck.id.as_str()))
                            .map(|r| r.topic.clone())
                    })
                })
                .unwrap_or_else(|| "the first topic".to_string());
            let text = format!(
                "Your {} exam is {}. I’ve prepared a review session covering {}.{} I recommend starting with {}. The flashcards and practice quiz are ready in This Week.",
                subject_name,
                when,
                if generated.source_titles.is_empty() {
                    "your course material".to_string()
                } else {
                    generated.source_titles.join(", ")
                },
                weak_line,
                first_topic,
            );
            workspace::proactive_message_now(data, &text, 92, &format!("exam_ready_msg:{event_id}"));
            workspace::tutor_message(
                data,
                &subject_id,
                &format!(
                    "I’ve already reviewed your material for {}. The shared context has the exam date, sources and observed weak areas. The flashcards and practice quiz are ready in This Week. Ask me to quiz you or explain any topic we should repair.",
                    event.title
                ),
                &format!("tutor_exam_ready:{event_id}"),
            );

            let result = if generated.note.is_empty() {
                "Prepared exam review material.".to_string()
            } else {
                generated.note
            };
            finish(data, job_id, JOB_COMPLETED, &result, artifacts);
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let _ = result;
    Ok(())
}

fn prepare_practice(st: Arc<AppState>, username: &str, job_id: &str) -> Result<(), String> {
    let _ = st
        .learners
        .update(username, |data| {
            let job = workspace::job(data, job_id)
                .cloned()
                .ok_or_else(|| "job missing".to_string())?;
            let Some(subject_id) = job.subject_id.clone() else {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    "No subject to practice.",
                    Vec::new(),
                );
                return Ok(());
            };
            let subject_name = data
                .subject(&subject_id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "this subject".into());
            let weak = workspace::weak_topics(data, &subject_id, 4);
            if weak.is_empty() {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    "No recurring weak topic needs practice.",
                    Vec::new(),
                );
                return Ok(());
            }
            let topics: Vec<String> = weak.iter().map(|(t, _)| t.clone()).collect();
            let target = add_days(&today_local(), 5);
            let Some((date, time)) =
                find_slot(data, &target, data.agent.preferred_session_minutes.max(20))
            else {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    "No conflict-free slot for targeted practice.",
                    Vec::new(),
                );
                return Ok(());
            };
            let mut session = study::new_plan_session(
                data,
                Some(subject_id.clone()),
                Some(format!("Targeted practice: {subject_name}")),
                Some(data.agent.preferred_session_minutes.clamp(15, 40)),
                Some(date.clone()),
                Some(time.clone()),
                topics.clone(),
                "ai",
            );
            session.status = if data.settings.ai_calendar_write {
                "scheduled".into()
            } else {
                "suggested".into()
            };
            session.summary = format!(
                "Built from recent misses in {}.",
                weak.iter()
                    .map(|(t, a)| format!("{t} ({:.0}%)", a * 100.0))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            let sid = session.id.clone();
            data.sessions.push(session);
            workspace::add_recommendation(
                data,
                Recommendation {
                    id: new_id("rec"),
                    kind: "practice".into(),
                    title: format!("Targeted practice in {subject_name}"),
                    reason: format!(
                        "Recent accuracy is low on {}. A short session is ready for {} at {}.",
                        topics.join(", "),
                        date,
                        time
                    ),
                    priority: 84,
                    subject_id: Some(subject_id.clone()),
                    action_kind: "start_session".into(),
                    action_ref: sid.clone(),
                    dedupe_key: format!("practice:{sid}"),
                    created_at: now(),
                    ..Default::default()
                },
            );
            workspace::notify_action(
                data,
                &format!("practice_ready:{sid}"),
                "session",
                format!("Targeted {subject_name} practice is ready"),
                format!(
                    "Built from recent misses on {}. Ready for {} at {}.",
                    topics.join(", "),
                    date,
                    time
                ),
                60,
                "Start session",
                "start_session",
                &sid,
            );
            finish(
                data,
                job_id,
                JOB_COMPLETED,
                &format!("Prepared targeted practice for {}.", topics.join(", ")),
                vec![JobArtifact {
                    kind: "study_session".into(),
                    id: sid,
                    title: format!("Targeted practice: {subject_name}"),
                }],
            );
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn prepare_assignment(st: Arc<AppState>, username: &str, job_id: &str) -> Result<(), String> {
    let _ = st
        .learners
        .update(username, |data| {
            let job = workspace::job(data, job_id).cloned().ok_or_else(|| "job missing".to_string())?;
            let Some(event_id) = job.event_id.clone() else {
                finish(data, job_id, JOB_SKIPPED, "The assignment no longer exists.", Vec::new());
                return Ok(());
            };
            let Some(event) = data.events.iter().find(|e| e.id == event_id).cloned() else {
                finish(data, job_id, JOB_SKIPPED, "The assignment no longer exists.", Vec::new());
                return Ok(());
            };
            if event.completed {
                finish(data, job_id, JOB_SKIPPED, "The assignment is already complete.", Vec::new());
                return Ok(());
            }
            let days = days_between(&today_local(), &event.date);
            if days < 0 {
                finish(data, job_id, JOB_SKIPPED, "The due date has passed.", Vec::new());
                return Ok(());
            }
            let subject_id = event.subject_id.clone();
            let subject_name = subject_id
                .as_deref()
                .and_then(|id| data.subject(id))
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "this course".into());
            let first = event.subtasks.iter().find(|s| !s.done).map(|s| s.text.clone());
            let mut artifacts = Vec::new();
            if let Some(sid) = subject_id.as_deref() {
                add_tutor_context(
                    data,
                    sid,
                    "material",
                    &format!("Assignment: {}", event.title),
                    &format!(
                        "Due {}. {}{}",
                        event.date,
                        if event.notes.trim().is_empty() {
                            "No requirement document attached yet.".to_string()
                        } else {
                            format!("Notes: {}", truncate(&event.notes, 400))
                        },
                        first
                            .as_ref()
                            .map(|f| format!(" First unfinished step: {f}"))
                            .unwrap_or_default()
                    ),
                    "calendar",
                    &event_id,
                    0.85,
                );
            }
            if let Some(first) = &first {
                let title = format!("Start “{}”", event.title);
                let rec = workspace::Recommendation {
                    id: new_id("rec"),
                    kind: "deadline".into(),
                    title: title.clone(),
                    reason: format!("Due in {} days. First step: {first}", days.max(0)),
                    priority: 80,
                    subject_id: subject_id.clone(),
                    action_kind: "open_event".into(),
                    action_ref: event_id.clone(),
                    dedupe_key: format!("assignment_step:{event_id}"),
                    created_at: now(),
                    ..Default::default()
                };
                workspace::add_recommendation(data, rec);
                if days <= 2 {
                    workspace::notify(
                        data,
                        &format!("assignment_ready:{event_id}"),
                        "assignment",
                        format!("“{}” is due in {} day{}", event.title, days, if days == 1 { "" } else { "s" }),
                        &format!("I extracted the requirements. First step: {first}"),
                        78,
                    );
                    if days <= 1 {
                        let text = format!(
                            "I noticed “{}” is due {}. I’ve broken it into {} step{} and prepared a checklist. Let’s get the first part done today: {}",
                            event.title,
                            if days == 0 { "today" } else { "tomorrow" },
                            event.subtasks.len(),
                            if event.subtasks.len() == 1 { "" } else { "s" },
                            first
                        );
                        workspace::proactive_message(data, &text, 80, &format!("assignment_msg:{event_id}"));
                    }
                }
            } else {
                workspace::add_recommendation(
                    data,
                    workspace::Recommendation {
                        id: new_id("rec"),
                        kind: "deadline".into(),
                        title: format!("Plan “{}”", event.title),
                        reason: format!(
                            "Due in {} days in {}. I can turn it into a first step if you attach the instructions.",
                            days,
                            subject_name
                        ),
                        priority: 65,
                        subject_id: subject_id.clone(),
                        action_kind: "open_event".into(),
                        action_ref: event_id.clone(),
                        dedupe_key: format!("assignment_plan:{event_id}"),
                        created_at: now(),
                        ..Default::default()
                    },
                );
            }
            let result = if let Some(first) = first {
                format!("Prepared the next step for “{}”: {first}", event.title)
            } else {
                format!("Reviewed “{}”; no requirement document is attached yet.", event.title)
            };
            finish(data, job_id, JOB_COMPLETED, &result, artifacts.drain(..).collect());
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn find_slot(
    data: &LearnerData,
    exam_date: &str,
    minutes: i32,
) -> Option<(String, String)> {
    let today = today_local();
    let days = days_between(&today, exam_date);
    let mut dates = Vec::new();
    if days <= 1 {
        dates.push(today.clone());
    } else if days <= 4 {
        dates.push(today.clone());
        dates.push(add_days(&today, 1));
    } else {
        dates.push(add_days(&today, (days - 2).max(0)));
        dates.push(add_days(&today, 1));
        dates.push(today.clone());
    }
    dates.sort();
    dates.dedup();
    dates.retain(|d| d.as_str() < exam_date || days == 0);
    if dates.is_empty() {
        dates.push(today.clone());
    }
    for date in dates {
        if date.as_str() < today.as_str() || date.as_str() > exam_date {
            continue;
        }
        if data.sessions.iter().any(|s| {
            matches!(
                s.status.as_str(),
                "scheduled" | "suggested" | "active" | "paused"
            ) && s.scheduled_date.as_deref() == Some(date.as_str())
        }) {
            continue;
        }
        for time in ["16:30", "17:00", "15:30", "18:00", "19:00", "12:30"] {
            if date == today {
                let local = Local::now();
                let current = local.hour() as i32 * 60 + local.minute() as i32;
                let (h, m) = time.split_once(':').unwrap_or(("17", "00"));
                let start = h.parse::<i32>().unwrap_or(17) * 60 + m.parse::<i32>().unwrap_or(0);
                if start <= current + 15 {
                    continue;
                }
            }
            let (h, m) = time.split_once(':').unwrap_or(("17", "00"));
            let end =
                (h.parse::<i32>().unwrap_or(17) * 60 + m.parse::<i32>().unwrap_or(0) + minutes)
                    .clamp(0, 23 * 60 + 59);
            let draft = CalendarEvent {
                id: String::new(),
                title: "Study session".into(),
                date: date.clone(),
                start_time: Some(time.to_string()),
                end_time: Some(format!("{:02}:{:02}", end / 60, end % 60)),
                ..Default::default()
            };
            if learner::conflicts_for(data, &draft, None).is_empty() {
                return Some((date, time.to_string()));
            }
        }
    }
    None
}

// ---- session maintenance --------------------------------------------------------------

fn reschedule_session(st: Arc<AppState>, username: &str, job_id: &str) -> Result<(), String> {
    let _ = st
        .learners
        .update(username, |data| {
            let job = workspace::job(data, job_id)
                .cloned()
                .ok_or_else(|| "job missing".to_string())?;
            let sid = job.source_refs.first().cloned().or_else(|| {
                data.sessions
                    .iter()
                    .find(|s| {
                        s.status == "scheduled"
                            && s.scheduled_date
                                .as_deref()
                                .is_some_and(|d| d < today_local().as_str())
                    })
                    .map(|s| s.id.clone())
            });
            let Some(sid) = sid else {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    "No missed session needed rescheduling.",
                    Vec::new(),
                );
                return Ok(());
            };
            let Some(original) = data.sessions.iter().find(|s| s.id == sid).cloned() else {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    "The session no longer exists.",
                    Vec::new(),
                );
                return Ok(());
            };
            if original.status != "scheduled" {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    "That session is no longer pending.",
                    Vec::new(),
                );
                return Ok(());
            }
            if original
                .scheduled_date
                .as_deref()
                .is_some_and(|d| d >= today_local().as_str())
            {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    "The session is still upcoming.",
                    Vec::new(),
                );
                return Ok(());
            }
            if let Some(s) = data.session_mut(&sid) {
                s.status = "missed".into();
                s.updated_at = now();
            }
            workspace::record_feedback(
                data,
                "session",
                &sid,
                "missed",
                "Scheduled session was not completed.",
            );
            let date = add_days(&today_local(), 1);
            let (date, time) =
                find_slot(data, &add_days(&today_local(), 6), original.planned_minutes)
                    .filter(|(d, _)| d >= &date)
                    .unwrap_or((date, "17:00".into()));
            let mut replacement = study::new_plan_session(
                data,
                original.subject_id.clone(),
                Some(original.title.clone()),
                Some(original.planned_minutes),
                Some(date.clone()),
                Some(time.clone()),
                original.topics.clone(),
                "ai",
            );
            replacement.status = if data.settings.ai_calendar_write {
                "scheduled".into()
            } else {
                "suggested".into()
            };
            replacement.summary = format!(
                "Rescheduled from {}.",
                original.scheduled_date.clone().unwrap_or_default()
            );
            let new_id = replacement.id.clone();
            data.sessions.push(replacement);
            workspace::add_recommendation(
                data,
                workspace::Recommendation {
                    id: new_id_fake(),
                    kind: "reschedule".into(),
                    title: format!("Rescheduled “{}”", original.title),
                    reason: format!(
                        "You missed the session on {}. I found {} at {}.",
                        original.scheduled_date.clone().unwrap_or_default(),
                        date,
                        time
                    ),
                    priority: 70,
                    subject_id: original.subject_id.clone(),
                    action_kind: "start_session".into(),
                    action_ref: new_id.clone(),
                    dedupe_key: format!("reschedule:{sid}"),
                    created_at: now(),
                    ..Default::default()
                },
            );
            workspace::notify(
                data,
                &format!("rescheduled:{sid}"),
                "session",
                format!("Rescheduled “{}”", original.title),
                &format!(
                    "The original time passed. The replacement is {} at {}.",
                    date, time
                ),
                60,
            );
            finish(
                data,
                job_id,
                JOB_COMPLETED,
                &format!(
                    "Marked the missed session and scheduled {} at {}.",
                    date, time
                ),
                vec![JobArtifact {
                    kind: "study_session".into(),
                    id: new_id,
                    title: original.title,
                }],
            );
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn new_id_fake() -> String {
    new_id("rec")
}

fn daily_digest(st: Arc<AppState>, username: &str, job_id: &str) -> Result<(), String> {
    let _ = st
        .learners
        .update(username, |data| {
            let today = today_local();
            if data.agent.last_digest_date == today {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    "A digest was already sent today.",
                    Vec::new(),
                );
                return Ok(());
            }
            let items = workspace::priority_items(data);
            let urgent: Vec<&Value> = items
                .iter()
                .filter(|v| {
                    v["kind"].as_str() == Some("exam") || v["overdue"].as_bool().unwrap_or(false)
                })
                .take(3)
                .collect();
            if urgent.is_empty() {
                finish(
                    data,
                    job_id,
                    JOB_SKIPPED,
                    "Nothing urgent to group today.",
                    Vec::new(),
                );
                return Ok(());
            }
            let lines: Vec<String> = urgent
                .iter()
                .map(|v| {
                    format!(
                        "• {} — {}",
                        v["title"].as_str().unwrap_or("Work"),
                        v["reason"].as_str().unwrap_or("")
                    )
                })
                .collect();
            let body = format!(
                "{} I’d handle the first one before adding anything new.",
                lines.join("\n")
            );
            workspace::notify(
                data,
                &format!("digest:{today}"),
                "digest",
                "This week’s important items",
                &body,
                70,
            );
            workspace::proactive_message(
                data,
                &format!("You have a few time-sensitive items:\n{}", body),
                70,
                &format!("digest_msg:{today}"),
            );
            data.agent.last_digest_date = today;
            finish(
                data,
                job_id,
                JOB_COMPLETED,
                "Grouped the week’s urgent items into one update.",
                Vec::new(),
            );
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---- Canvas status checks --------------------------------------------------------------

async fn grade_check(st: Arc<AppState>, username: &str, job_id: &str) -> Result<(), String> {
    let Some(user) = st.store.user(username) else {
        let _ = st.learners.update(username, |data| {
            finish(
                data,
                job_id,
                JOB_SKIPPED,
                "Canvas is not connected.",
                Vec::new(),
            );
            Ok(())
        });
        return Ok(());
    };
    let Some(cfg) = user.canvas else {
        let _ = st.learners.update(username, |data| {
            finish(
                data,
                job_id,
                JOB_SKIPPED,
                "Canvas is not connected.",
                Vec::new(),
            );
            Ok(())
        });
        return Ok(());
    };
    let canvas = match Canvas::new(&cfg.base_url, &cfg.token) {
        Ok(c) => c,
        Err(e) => {
            let _ = st.learners.update(username, |data| {
                finish(data, job_id, JOB_FAILED, &e.to_string(), Vec::new());
                Ok(())
            });
            return Ok(());
        }
    };
    let now_local = Local::now();
    let this = canvas
        .assignments_in_month(now_local.year(), now_local.month())
        .await;
    let next_month = if now_local.month() == 12 {
        (now_local.year() + 1, 1)
    } else {
        (now_local.year(), now_local.month() + 1)
    };
    let next = canvas
        .assignments_in_month(next_month.0, next_month.1)
        .await;
    let mut items = Vec::new();
    if let Ok(v) = this {
        items.extend(v);
    }
    if let Ok(v) = next {
        items.extend(v);
    }
    if items.is_empty() {
        let _ = st.learners.update(username, |data| {
            finish(
                data,
                job_id,
                JOB_COMPLETED,
                "Checked Canvas; no new grade changes.",
                Vec::new(),
            );
            Ok(())
        });
        return Ok(());
    }
    let _ = st.learners.update(username, |data| {
        let mut new_alerts = 0;
        for a in &items {
            let key = format!("{}|{}|{}", a.course, a.title, a.due_at);
            let previous = data
                .canvas_snapshot
                .iter()
                .find(|s| s.key == key)
                .cloned();
            let old_status = previous.as_ref().map(|p| p.last_status.clone());
            let t = now();
            if let Some(existing) = data.canvas_snapshot.iter_mut().find(|s| s.key == key) {
                existing.last_status = a.status.to_string();
                existing.last_seen_at = t;
                existing.status = a.status.to_string();
            } else {
                data.canvas_snapshot.push(workspace::CanvasSnapshot {
                    key: key.clone(),
                    course: a.course.clone(),
                    title: a.title.clone(),
                    due_at: a.due_at.clone(),
                    status: a.status.to_string(),
                    points: a.points,
                    first_seen_at: t,
                    last_status: a.status.to_string(),
                    last_seen_at: t,
                });
            }
            let changed = old_status.as_deref() != Some(a.status);
            if !changed {
                continue;
            }
            if a.status == "missing" {
                new_alerts += 1;
                workspace::notify(
                    data,
                    &format!("canvas_missing:{key}"),
                    "grade",
                    format!("Canvas marks “{}” missing", a.title),
                    &format!(
                        "{} · due {}. Open Canvas to check whether you can still submit. I can help you plan the recovery if it is still open.",
                        a.course, a.due_at
                    ),
                    92,
                );
                workspace::add_recommendation(
                    data,
                    workspace::Recommendation {
                        id: new_id("rec"),
                        kind: "deadline".into(),
                        title: format!("Recover “{}”", a.title),
                        reason: "Canvas marks this as missing. Check whether submission is still possible.".into(),
                        priority: 94,
                        subject_id: None,
                        action_kind: "open_event".into(),
                        action_ref: String::new(),
                        dedupe_key: format!("canvas_missing:{key}"),
                        created_at: now(),
                        ..Default::default()
                    },
                );
                workspace::proactive_message(
                    data,
                    &format!(
                        "I noticed Canvas marks “{}” in {} as missing. Open Canvas to see whether it can still be submitted. If it can, I’ll help you plan the fastest acceptable version.",
                        a.title, a.course
                    ),
                    92,
                    &format!("canvas_missing_msg:{key}"),
                );
            } else if a.status == "graded" && old_status.is_some() {
                new_alerts += 1;
                workspace::notify(
                    data,
                    &format!("canvas_graded:{key}"),
                    "grade",
                    format!("Canvas marked “{}” graded", a.title),
                    &format!("{}. Canvas’s planner feed does not include the score, so open Canvas to see the grade. If it was lower than expected, tell me and we’ll review the weak areas.", a.course),
                    55,
                );
            }
        }
        data.canvas_snapshot.sort_by_key(|s| std::cmp::Reverse(s.last_seen_at));
        data.canvas_snapshot.truncate(500);
        let msg = if new_alerts > 0 {
            format!("Checked Canvas and found {new_alerts} status change(s).")
        } else {
            "Checked Canvas; nothing new.".to_string()
        };
        finish(data, job_id, JOB_COMPLETED, &msg, Vec::new());
        Ok(())
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learner::Subject;

    #[test]
    fn slot_avoids_existing_events() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        let exam = add_days(&today_local(), 5);
        d.events.push(CalendarEvent {
            id: "e".into(),
            title: "Exam".into(),
            date: exam.clone(),
            kind: "exam".into(),
            start_time: Some("16:30".into()),
            end_time: Some("17:30".into()),
            ..Default::default()
        });
        let slot = find_slot(&d, &exam, 25);
        assert!(slot.is_some());
        let (date, time) = slot.unwrap();
        assert_ne!(
            (date.as_str(), time.as_str()),
            (add_days(&today_local(), 3).as_str(), "16:30")
        );
    }

    #[test]
    fn event_titles_are_extracted_from_syllabus_lines() {
        assert_eq!(event_title_from_line("Exam 1: December 17"), "Exam 1");
        assert!(event_title_from_line("12/17 — Final paper due").contains("Final paper"));
    }
}
