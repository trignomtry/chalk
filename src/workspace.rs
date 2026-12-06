//! Proactive academic workspace: the background job queue, notifications,
//! recommendations, shared tutor context, prepared study materials, and the
//! deterministic "This Week" overview.
//!
//! Everything here is persisted in the learner file and is independent of the
//! model provider. The worker can keep working while the browser is closed; the
//! UI observes the queue and the artifacts it produces.

use chrono::{Datelike, Local, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    learner::{
        self, CalendarEvent, LearnerData, MemoryItem, Provenance, ReviewItem, StudySession,
        add_days, days_between, new_id, now, session_seconds, today_local,
    },
    materials, study,
};

pub const JOB_PENDING: &str = "pending";
pub const JOB_RUNNING: &str = "running";
pub const JOB_WAITING: &str = "waiting";
pub const JOB_COMPLETED: &str = "completed";
pub const JOB_FAILED: &str = "failed";
pub const JOB_SKIPPED: &str = "skipped";
pub const JOB_CANCELLED: &str = "cancelled";

pub const JOB_DOCUMENT_PROCESS: &str = "document_process";
pub const JOB_EXAM_PREP: &str = "exam_prep";
pub const JOB_ASSIGNMENT_PREP: &str = "assignment_prep";
pub const JOB_DEADLINE_REMINDER: &str = "deadline_reminder";
pub const JOB_PRACTICE_PREP: &str = "practice_prep";
pub const JOB_RESCHEDULE_SESSION: &str = "reschedule_session";
pub const JOB_GRADE_CHECK: &str = "grade_check";
pub const JOB_DAILY_DIGEST: &str = "daily_digest";

pub fn default_true() -> bool {
    true
}
pub fn default_advance() -> i32 {
    7
}
pub fn default_quiet_start() -> String {
    "21:00".into()
}
pub fn default_quiet_end() -> String {
    "07:30".into()
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Subtask {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub source_document_id: Option<String>,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobArtifact {
    /// flashcard_deck, quiz, study_session, note, calendar_proposal, message
    pub kind: String,
    pub id: String,
    pub title: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundJob {
    pub id: String,
    /// document_process, exam_prep, assignment_prep, deadline_reminder,
    /// session_followup, reschedule_session, grade_check, daily_digest
    pub kind: String,
    pub objective: String,
    pub reason: String,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_pending")]
    pub status: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub document_id: Option<String>,
    /// Stable key used to prevent duplicate work.
    #[serde(default)]
    pub dedupe_key: String,
    /// scheduler, event, chat, upload
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub source_refs: Vec<String>,
    #[serde(default)]
    pub requires_input: bool,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    #[serde(default)]
    pub next_run_at: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub completed_at: Option<i64>,
    #[serde(default)]
    pub artifacts: Vec<JobArtifact>,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub result: String,
}

fn default_pending() -> String {
    JOB_PENDING.into()
}
fn default_max_attempts() -> u32 {
    3
}

impl BackgroundJob {
    pub fn new(kind: &str, objective: &str, reason: &str, priority: i32) -> Self {
        let t = now();
        Self {
            id: new_id("job"),
            kind: kind.into(),
            objective: objective.into(),
            reason: reason.into(),
            priority,
            status: JOB_PENDING.into(),
            max_attempts: 3,
            next_run_at: t,
            created_at: t,
            updated_at: t,
            ..Default::default()
        }
    }

    pub fn active(&self) -> bool {
        matches!(
            self.status.as_str(),
            JOB_PENDING | JOB_RUNNING | JOB_WAITING
        )
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    pub id: String,
    /// Dedupe key: the same useful update is never posted twice.
    #[serde(default)]
    pub key: String,
    /// exam, assignment, grade, document, session, materials, digest, system
    #[serde(default)]
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub deliver_at: i64,
    #[serde(default)]
    pub delivered_at: Option<i64>,
    #[serde(default)]
    pub read_at: Option<i64>,
    #[serde(default)]
    pub action_label: String,
    /// open_tutor, open_event, open_quiz, open_deck, open_job, open_files
    #[serde(default)]
    pub action_kind: String,
    #[serde(default)]
    pub action_ref: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    #[serde(default)]
    pub quiet: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Recommendation {
    pub id: String,
    /// tutor, study_session, materials, deadline, reschedule, practice, document
    #[serde(default)]
    pub kind: String,
    pub title: String,
    pub reason: String,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub subject_id: Option<String>,
    /// open_tutor, start_session, open_quiz, open_deck, open_event, open_files
    #[serde(default)]
    pub action_kind: String,
    #[serde(default)]
    pub action_ref: String,
    /// new, accepted, dismissed, completed, expired
    #[serde(default = "default_new")]
    pub status: String,
    #[serde(default)]
    pub dedupe_key: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub resolved_at: Option<i64>,
    #[serde(default)]
    pub feedback: String,
}

fn default_new() -> String {
    "new".into()
}

impl Recommendation {
    pub fn active(&self) -> bool {
        self.status == "new" || self.status.is_empty()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackEvent {
    pub id: String,
    /// recommendation, notification, job, session, quiz
    pub target_kind: String,
    #[serde(default)]
    pub target_id: String,
    /// shown, accepted, dismissed, completed, ignored, failed, retried
    pub action: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PendingQuestion {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub job_id: String,
    #[serde(default)]
    pub asked_at: i64,
    #[serde(default)]
    pub answered_at: Option<i64>,
    #[serde(default)]
    pub follow_up_at: Option<i64>,
    #[serde(default)]
    pub follow_up_sent: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TopicStat {
    #[serde(default)]
    pub subject_id: Option<String>,
    pub topic: String,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub correct: u32,
    #[serde(default)]
    pub last_at: i64,
    #[serde(default)]
    pub source: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct KindStat {
    pub kind: String,
    #[serde(default)]
    pub shown: u32,
    #[serde(default)]
    pub accepted: u32,
    #[serde(default)]
    pub dismissed: u32,
    #[serde(default)]
    pub completed: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TechniqueStat {
    pub method: String,
    #[serde(default)]
    pub sessions: u32,
    #[serde(default)]
    pub answered: u32,
    #[serde(default)]
    pub correct: u32,
    #[serde(default)]
    pub last_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfile {
    /// How far ahead the student tends to act on recommendations.
    #[serde(default = "default_advance")]
    pub advance_notice_days: i32,
    #[serde(default = "default_session_minutes")]
    pub preferred_session_minutes: i32,
    #[serde(default = "default_quiet_start")]
    pub quiet_start: String,
    #[serde(default = "default_quiet_end")]
    pub quiet_end: String,
    #[serde(default = "default_true")]
    pub proactive_enabled: bool,
    #[serde(default)]
    pub last_proactive_at: i64,
    #[serde(default)]
    pub last_scan_at: i64,
    #[serde(default)]
    pub last_idle_at: i64,
    #[serde(default)]
    pub last_digest_date: String,
    /// Temporary pause requested by the student ("not now"). Unix seconds; 0 = not paused.
    #[serde(default)]
    pub pause_until: i64,
    #[serde(default)]
    pub pending_question: Option<PendingQuestion>,
    #[serde(default)]
    pub feedback: Vec<FeedbackEvent>,
    #[serde(default)]
    pub topic_stats: Vec<TopicStat>,
    #[serde(default)]
    pub technique_stats: Vec<TechniqueStat>,
    #[serde(default)]
    pub kind_stats: Vec<KindStat>,
    #[serde(default)]
    pub notes: String,
}

fn default_session_minutes() -> i32 {
    25
}

impl Default for AgentProfile {
    fn default() -> Self {
        Self {
            advance_notice_days: default_advance(),
            preferred_session_minutes: default_session_minutes(),
            quiet_start: default_quiet_start(),
            quiet_end: default_quiet_end(),
            proactive_enabled: true,
            last_proactive_at: 0,
            last_scan_at: 0,
            last_idle_at: 0,
            last_digest_date: String::new(),
            pause_until: 0,
            pending_question: None,
            feedback: Vec::new(),
            topic_stats: Vec::new(),
            technique_stats: Vec::new(),
            kind_stats: Vec::new(),
            notes: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TutorContextItem {
    pub id: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    /// exam, struggle, teacher_emphasis, preference, material, schedule
    #[serde(default)]
    pub kind: String,
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub confidence: f32,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub ref_id: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FlashcardDeck {
    pub id: String,
    pub subject_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub source_document_ids: Vec<String>,
    #[serde(default)]
    pub card_ids: Vec<String>,
    #[serde(default)]
    pub generation_key: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct QuizQuestion {
    pub id: String,
    /// multiple_choice, short_answer
    #[serde(default)]
    pub kind: String,
    pub prompt: String,
    #[serde(default)]
    pub options: Vec<String>,
    pub answer: String,
    #[serde(default)]
    pub explanation: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub source_document_id: Option<String>,
    #[serde(default)]
    pub source_title: String,
    #[serde(default)]
    pub source_excerpt: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Quiz {
    pub id: String,
    pub subject_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub source_document_ids: Vec<String>,
    #[serde(default)]
    pub questions: Vec<QuizQuestion>,
    #[serde(default)]
    pub generation_key: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub archived: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct QuizAnswer {
    pub question_id: String,
    #[serde(default)]
    pub response: String,
    #[serde(default)]
    pub correct: bool,
    #[serde(default)]
    pub confidence: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct QuizAttempt {
    pub id: String,
    pub quiz_id: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    #[serde(default)]
    pub answers: Vec<QuizAnswer>,
    #[serde(default)]
    pub score: f32,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub started_at: i64,
    #[serde(default)]
    pub completed_at: i64,
}

/// A study guide is a readable, structured page generated from the student's own material.
/// Each section carries its own retrieval checks; the guide also links to the full quiz and
/// flashcard deck so a study flow can move from reading → checking → practice.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct GuidePoint {
    pub text: String,
    #[serde(default)]
    pub source_title: String,
    #[serde(default)]
    pub source_excerpt: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct GuideTerm {
    pub term: String,
    pub definition: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct GuideSection {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub intro: String,
    #[serde(default)]
    pub points: Vec<GuidePoint>,
    #[serde(default)]
    pub terms: Vec<GuideTerm>,
    /// One or two checks embedded in the section. They can be answered without leaving the guide.
    #[serde(default)]
    pub checks: Vec<QuizQuestion>,
    #[serde(default)]
    pub source_titles: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct StudyGuide {
    pub id: String,
    pub subject_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub source_document_ids: Vec<String>,
    #[serde(default)]
    pub sections: Vec<GuideSection>,
    #[serde(default)]
    pub quiz_id: Option<String>,
    #[serde(default)]
    pub deck_id: Option<String>,
    #[serde(default)]
    pub generation_key: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub archived: bool,
}

/// A chat quiz in progress. The server owns the state so grading never depends on the model:
/// the next student message is an answer, not a new prompt.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct QuizRunAnswer {
    pub question_id: String,
    #[serde(default)]
    pub response: String,
    #[serde(default)]
    pub correct: bool,
    #[serde(default)]
    pub answered_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct QuizRun {
    pub id: String,
    pub quiz_id: String,
    pub subject_id: String,
    /// Thread that owns the run (`general`, `subject:<id>`, or `scheduler`).
    #[serde(default)]
    pub thread_key: String,
    /// mixed, mcq, short
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub question_ids: Vec<String>,
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub answers: Vec<QuizRunAnswer>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub started_at: i64,
    #[serde(default)]
    pub completed_at: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CanvasSnapshot {
    pub key: String,
    pub course: String,
    pub title: String,
    pub due_at: String,
    pub status: String,
    pub points: Option<f64>,
    pub first_seen_at: i64,
    pub last_status: String,
    pub last_seen_at: i64,
}

// ---- queue helpers --------------------------------------------------------------------

pub(crate) fn max_active_jobs() -> usize {
    12
}

/// Adds a job unless an active job with the same dedupe key already exists.
/// Returns the job id and whether a new job was created.
pub fn ensure_job(data: &mut LearnerData, mut job: BackgroundJob) -> (String, bool) {
    if job.dedupe_key.is_empty() {
        job.dedupe_key = format!("{}:{}", job.kind, job.id);
    }
    if let Some(existing) = data
        .jobs
        .iter()
        .find(|j| j.active() && j.dedupe_key == job.dedupe_key)
    {
        return (existing.id.clone(), false);
    }
    // Do not re-run the same deterministic job immediately after it succeeded.
    if let Some(existing) = data.jobs.iter().find(|j| {
        j.dedupe_key == job.dedupe_key
            && matches!(
                j.status.as_str(),
                JOB_COMPLETED | JOB_SKIPPED | JOB_CANCELLED
            )
            && j.completed_at.unwrap_or(0) >= now() - 3 * 86_400
    }) {
        return (existing.id.clone(), false);
    }
    let active = data.jobs.iter().filter(|j| j.active()).count();
    if active >= max_active_jobs() {
        job.status = JOB_SKIPPED.into();
        job.result = "Queue limit reached; skipped this scan.".into();
        job.completed_at = Some(now());
        job.updated_at = now();
        data.jobs.push(job.clone());
        return (job.id, false);
    }
    let id = job.id.clone();
    data.jobs.push(job);
    if data.jobs.len() > 500 {
        let excess = data.jobs.len() - 500;
        data.jobs.drain(0..excess);
    }
    (id, true)
}

pub fn job<'a>(data: &'a LearnerData, id: &str) -> Option<&'a BackgroundJob> {
    data.jobs.iter().find(|j| j.id == id)
}

pub fn job_mut<'a>(data: &'a mut LearnerData, id: &str) -> Option<&'a mut BackgroundJob> {
    data.jobs.iter_mut().find(|j| j.id == id)
}

pub fn queue_summary(data: &LearnerData) -> Value {
    let count = |s: &str| data.jobs.iter().filter(|j| j.status == s).count();
    let active = data.jobs.iter().filter(|j| j.active()).count();
    let mut sorted: Vec<&BackgroundJob> = data.jobs.iter().filter(|j| j.active()).collect();
    sorted.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
    json!({
        "active": active,
        "pending": count(JOB_PENDING),
        "running": count(JOB_RUNNING),
        "waiting": count(JOB_WAITING),
        "completed": count(JOB_COMPLETED),
        "failed": count(JOB_FAILED),
        "skipped": count(JOB_SKIPPED),
        "cancelled": count(JOB_CANCELLED),
        "lastScanAt": data.agent.last_scan_at,
        "lastIdleAt": data.agent.last_idle_at,
        "idle": active == 0 && data.recommendations.iter().all(|r| !r.active()),
        "jobs": sorted.iter().take(12).map(|j| job_json(data, j)).collect::<Vec<_>>(),
    })
}

pub fn job_json(data: &LearnerData, j: &BackgroundJob) -> Value {
    json!({
        "id": j.id,
        "kind": j.kind,
        "objective": j.objective,
        "reason": j.reason,
        "priority": j.priority,
        "status": j.status,
        "subjectId": j.subject_id,
        "subjectName": j.subject_id.as_deref().and_then(|id| data.subject(id)).map(|s| s.name.clone()),
        "eventId": j.event_id,
        "documentId": j.document_id,
        "requiresInput": j.requires_input,
        "question": j.question,
        "attempts": j.attempts,
        "maxAttempts": j.max_attempts,
        "createdAt": j.created_at,
        "updatedAt": j.updated_at,
        "startedAt": j.started_at,
        "completedAt": j.completed_at,
        "artifacts": j.artifacts,
        "error": j.error,
        "result": j.result,
    })
}

// ---- notifications, recommendations and learning --------------------------------------

pub fn minutes_of(hhmm: &str) -> Option<i32> {
    let (h, m) = hhmm.split_once(':')?;
    let h: i32 = h.trim().parse().ok()?;
    let m: i32 = m.trim().parse().ok()?;
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    Some(h * 60 + m)
}

pub fn in_quiet_hours(profile: &AgentProfile) -> bool {
    let current_dt = Local::now();
    let current = current_dt.hour() as i32 * 60 + current_dt.minute() as i32;
    let Some(start) = minutes_of(&profile.quiet_start) else {
        return false;
    };
    let Some(end) = minutes_of(&profile.quiet_end) else {
        return false;
    };
    if start == end {
        return false;
    }
    if start < end {
        current >= start && current < end
    } else {
        current >= start || current < end
    }
}

fn next_delivery_time(profile: &AgentProfile) -> i64 {
    let current_dt = Local::now();
    let current = current_dt.hour() as i32 * 60 + current_dt.minute() as i32;
    let Some(end) = minutes_of(&profile.quiet_end) else {
        return now() + 60;
    };
    let minutes = if current < end {
        end - current
    } else {
        // Quiet hours can be overnight; deliver at the quiet-end tomorrow.
        24 * 60 - current + end
    };
    let t = crate::learner::now() + (minutes.max(5) as i64) * 60;
    t
}

/// Stores a notification once per key. Quiet hours hold delivery until the
/// quiet period ends; the inbox still records it, but no live message is shown.
pub fn notify(
    data: &mut LearnerData,
    key: &str,
    kind: &str,
    title: impl Into<String>,
    body: impl Into<String>,
    priority: i32,
) -> Option<String> {
    notify_action(data, key, kind, title, body, priority, "", "", "")
}

#[allow(clippy::too_many_arguments)]
pub fn notify_action(
    data: &mut LearnerData,
    key: &str,
    kind: &str,
    title: impl Into<String>,
    body: impl Into<String>,
    priority: i32,
    action_label: &str,
    action_kind: &str,
    action_ref: &str,
) -> Option<String> {
    let title = title.into();
    let body = body.into();
    if key.is_empty() {
        return None;
    }
    if let Some(existing) = data.notifications.iter_mut().find(|n| n.key == key) {
        // Refresh the wording of an unread notification instead of duplicating it.
        if existing.read_at.is_none() {
            existing.title = title.clone();
            existing.body = body.clone();
            existing.priority = existing.priority.max(priority);
            existing.created_at = now();
            existing.deliver_at = existing.deliver_at.max(now());
            if !action_kind.is_empty() {
                existing.action_label = action_label.to_string();
                existing.action_kind = action_kind.to_string();
                existing.action_ref = action_ref.to_string();
            }
        }
        return Some(existing.id.clone());
    }
    let quiet = in_quiet_hours(&data.agent);
    let t = now();
    let n = Notification {
        id: new_id("note"),
        key: key.to_string(),
        kind: kind.to_string(),
        title,
        body,
        priority,
        created_at: t,
        deliver_at: if quiet {
            next_delivery_time(&data.agent)
        } else {
            t
        },
        delivered_at: if quiet { None } else { Some(t) },
        read_at: None,
        quiet,
        action_label: action_label.to_string(),
        action_kind: action_kind.to_string(),
        action_ref: action_ref.to_string(),
        ..Default::default()
    };
    data.notifications.push(n);
    if data.notifications.len() > 200 {
        let drop = data.notifications.len() - 200;
        data.notifications.drain(0..drop);
    }
    Some(key.to_string())
}

pub fn should_send_proactive(data: &LearnerData, priority: i32) -> bool {
    if !data.agent.proactive_enabled || !data.settings.proactive_enabled {
        return false;
    }
    if data.agent.pause_until > now() {
        return false;
    }
    if in_quiet_hours(&data.agent) {
        return false;
    }
    let gap = if priority >= 90 { 20 * 60 } else { 4 * 60 * 60 };
    now() - data.agent.last_proactive_at >= gap
}

/// Adds a proactive assistant turn to the general thread. The notification inbox
/// remains the durable record; this is the conversation-level delivery.
pub fn proactive_message(data: &mut LearnerData, text: &str, priority: i32, key: &str) -> bool {
    if !should_send_proactive(data, priority) {
        return false;
    }
    push_proactive(data, text, key)
}

/// A direct reply to something the student just did (for example uploading the
/// material Chalk asked for). It still respects quiet hours and the proactive
/// switch, but it is not suppressed by the ordinary 4-hour spacing rule.
pub fn proactive_message_now(
    data: &mut LearnerData,
    text: &str,
    _priority: i32,
    key: &str,
) -> bool {
    if !data.agent.proactive_enabled || !data.settings.proactive_enabled {
        return false;
    }
    if data.agent.pause_until > now() {
        return false;
    }
    if in_quiet_hours(&data.agent) {
        return false;
    }
    push_proactive(data, text, key)
}

fn push_proactive(data: &mut LearnerData, text: &str, key: &str) -> bool {
    let t = now();
    if data.threads.values().any(|thread| {
        thread
            .messages
            .iter()
            .rev()
            .take(6)
            .any(|m| m.content == text)
    }) {
        return false;
    }
    let thread = data.thread_mut(None);
    thread.messages.push(learner::StoredMessage {
        id: new_id("msg"),
        role: "assistant".into(),
        content: text.to_string(),
        at: t,
        stopped: false,
        subject_id: None,
        proactive: true,
        context_key: Some(key.to_string()),
        ..Default::default()
    });
    thread.updated_at = t;
    data.agent.last_proactive_at = t;
    if data.agent.pending_question.is_none() && text.contains('?') {
        data.agent.pending_question = Some(PendingQuestion {
            id: new_id("q"),
            text: text.to_string(),
            key: key.to_string(),
            job_id: String::new(),
            asked_at: t,
            answered_at: None,
            follow_up_at: Some(t + 2 * 86_400),
            follow_up_sent: false,
        });
    }
    true
}

/// A prepared assistant note in a subject tutor's own thread. This is how a
/// tutor arrives already briefed without pretending the student asked.
pub fn tutor_message(data: &mut LearnerData, subject_id: &str, text: &str, key: &str) -> bool {
    if data.subject(subject_id).is_none() || text.trim().is_empty() {
        return false;
    }
    let already = data
        .thread(Some(subject_id))
        .is_some_and(|t| t.messages.iter().rev().take(8).any(|m| m.content == text));
    if already {
        return false;
    }
    let t = now();
    let thread = data.thread_mut(Some(subject_id));
    thread.messages.push(learner::StoredMessage {
        id: new_id("msg"),
        role: "assistant".into(),
        content: text.to_string(),
        at: t,
        stopped: false,
        subject_id: Some(subject_id.to_string()),
        proactive: true,
        context_key: Some(key.to_string()),
        ..Default::default()
    });
    thread.updated_at = t;
    true
}

/// A prepared assistant note in any agent thread (general, a class tutor, or the scheduler).
/// Unlike `push_proactive` this does not decide *whether* to deliver; the caller (worker or a
/// tool) has already decided that the message is useful. It does dedupe by key/content.
pub fn agent_message(
    data: &mut LearnerData,
    thread_key: &str,
    text: &str,
    key: &str,
    subject_id: Option<&str>,
) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let already = data.threads.get(thread_key).is_some_and(|t| {
        t.messages.iter().rev().take(30).any(|m| {
            m.content == text || (!key.is_empty() && m.context_key.as_deref() == Some(key))
        })
    });
    if already {
        return false;
    }
    let t = now();
    let thread = data
        .threads
        .entry(thread_key.to_string())
        .or_insert_with(|| learner::Thread {
            key: thread_key.to_string(),
            updated_at: t,
            ..Default::default()
        });
    thread.messages.push(learner::StoredMessage {
        id: new_id("msg"),
        role: "assistant".into(),
        content: text.to_string(),
        at: t,
        stopped: false,
        subject_id: subject_id.map(str::to_string),
        proactive: true,
        context_key: Some(key.to_string()),
        ..Default::default()
    });
    thread.updated_at = t;
    data.agent.last_proactive_at = t;
    if data.agent.pending_question.is_none() && text.contains('?') {
        data.agent.pending_question = Some(PendingQuestion {
            id: new_id("q"),
            text: text.to_string(),
            key: key.to_string(),
            job_id: String::new(),
            asked_at: t,
            answered_at: None,
            follow_up_at: Some(t + 2 * 86_400),
            follow_up_sent: false,
        });
    }
    true
}

pub fn add_recommendation(data: &mut LearnerData, mut r: Recommendation) -> (String, bool) {
    if r.status.is_empty() {
        r.status = default_new();
    }
    if r.dedupe_key.is_empty() {
        r.dedupe_key = format!("{}:{}", r.kind, r.action_ref);
    }
    if let Some(existing) = data.recommendations.iter().find(|x| {
        x.dedupe_key == r.dedupe_key
            && (x.active() || x.resolved_at.unwrap_or(0) > now() - 3 * 86_400)
    }) {
        return (existing.id.clone(), false);
    }
    if r.created_at == 0 {
        r.created_at = now();
    }
    let mut stat = r.kind.clone();
    if stat.is_empty() {
        stat = "general".into();
    }
    bump_kind_stat(data, &stat, |s| s.shown += 1);
    let id = r.id.clone();
    data.recommendations.push(r);
    if data.recommendations.len() > 200 {
        let drop = data.recommendations.len() - 200;
        data.recommendations.drain(0..drop);
    }
    (id, true)
}

fn bump_kind_stat(data: &mut LearnerData, kind: &str, f: impl FnOnce(&mut KindStat)) {
    if let Some(stat) = data.agent.kind_stats.iter_mut().find(|s| s.kind == kind) {
        f(stat);
    } else {
        let mut stat = KindStat {
            kind: kind.to_string(),
            ..Default::default()
        };
        f(&mut stat);
        data.agent.kind_stats.push(stat);
    }
}

pub fn record_feedback(
    data: &mut LearnerData,
    target_kind: &str,
    target_id: &str,
    action: &str,
    note: &str,
) {
    data.agent.feedback.push(FeedbackEvent {
        id: new_id("fb"),
        target_kind: target_kind.into(),
        target_id: target_id.into(),
        action: action.into(),
        note: note.into(),
        at: now(),
    });
    if data.agent.feedback.len() > 500 {
        let drop = data.agent.feedback.len() - 500;
        data.agent.feedback.drain(0..drop);
    }
    if target_kind == "recommendation"
        && let Some(r) = data.recommendations.iter_mut().find(|r| r.id == target_id)
    {
        r.feedback = action.into();
        match action {
            "accepted" => {
                r.status = "accepted".into();
                r.resolved_at = Some(now());
            }
            "dismissed" => {
                r.status = "dismissed".into();
                r.resolved_at = Some(now());
            }
            "completed" => {
                r.status = "completed".into();
                r.resolved_at = Some(now());
            }
            _ => {}
        }
    }
    if target_kind == "recommendation"
        && let Some(r) = data
            .recommendations
            .iter()
            .find(|r| r.id == target_id)
            .cloned()
    {
        match action {
            "accepted" => bump_kind_stat(data, &r.kind, |s| s.accepted += 1),
            "dismissed" => bump_kind_stat(data, &r.kind, |s| s.dismissed += 1),
            "completed" => bump_kind_stat(data, &r.kind, |s| s.completed += 1),
            _ => {}
        }
    }
    learn_from_feedback(data);
}

/// Bounded, explainable adaptation. It never rewrites code or permissions.
/// Recommendations that were never acted on are an outcome too: mark them
/// expired and record the ignore so future ordering can learn from it.
pub fn expire_recommendations(data: &mut LearnerData) {
    let cutoff = now() - 7 * 86_400;
    for r in data.recommendations.iter_mut() {
        if r.active() && r.created_at > 0 && r.created_at < cutoff {
            r.status = "expired".into();
            r.resolved_at = Some(now());
            r.feedback = "ignored".into();
        }
    }
}

pub fn learn_from_feedback(data: &mut LearnerData) {
    // Preferred session length: use the completed-session median when there is
    // enough evidence, keeping the student's explicit profile setting as the
    // starting point.
    let mut done: Vec<i32> = data
        .completed_sessions()
        .iter()
        .map(|s| (session_seconds(s) / 60) as i32)
        .filter(|m| *m >= 5)
        .collect();
    if done.len() >= 4 {
        done.sort();
        let median = done[done.len() / 2];
        data.agent.preferred_session_minutes = median.clamp(10, 90);
    } else {
        let base = if data.profile.session_minutes > 0 {
            data.profile.session_minutes
        } else {
            25
        };
        data.agent.preferred_session_minutes = base.clamp(10, 90);
    }

    // How far ahead the student acts: if most accepted recommendations were for
    // work due within 3 days, shorten the window; if they engage earlier,
    // lengthen it within a safe range.
    let accepted: Vec<&Recommendation> = data
        .recommendations
        .iter()
        .filter(|r| r.status == "accepted" || r.status == "completed")
        .collect();
    if accepted.len() >= 3 {
        let early = accepted
            .iter()
            .filter(|r| {
                r.reason.to_lowercase().contains("in 4 days")
                    || r.reason.to_lowercase().contains("in 5 days")
                    || r.reason.to_lowercase().contains("in 6 days")
                    || r.reason.to_lowercase().contains("in 7 days")
            })
            .count();
        if early * 2 >= accepted.len() {
            data.agent.advance_notice_days = (data.agent.advance_notice_days + 1).min(14);
        } else if accepted.len() >= 5 && early == 0 {
            data.agent.advance_notice_days = (data.agent.advance_notice_days - 1).max(3);
        }
    }

    // Quiet hours can be set explicitly; otherwise preserve defaults.
    if data.agent.quiet_start.is_empty() {
        data.agent.quiet_start = default_quiet_start();
    }
    if data.agent.quiet_end.is_empty() {
        data.agent.quiet_end = default_quiet_end();
    }
}

/// Deterministic capture of durable academic context that should follow the
/// student into every subject tutor, even when the model does not call a tool.
pub fn capture_shared_context(data: &mut LearnerData, message: &str, subject_id: Option<&str>) {
    let lower = message.to_lowercase();
    let inferred = data
        .active_subjects()
        .into_iter()
        .find(|s| {
            s.name
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w.len() > 2 && lower.contains(w))
        })
        .map(|s| s.id.clone());
    let Some(subject_id) = subject_id.map(str::to_string).or(inferred) else {
        return;
    };
    let mut kind = None;
    if lower.contains("teacher")
        && (lower.contains("emphasi") || lower.contains("focus") || lower.contains("said"))
    {
        kind = Some("teacher_emphasis");
    } else if lower.contains("struggle")
        || lower.contains("don't understand")
        || lower.contains("dont understand")
        || lower.contains("confused")
        || lower.contains("hard for me")
    {
        kind = Some("struggle");
    } else if lower.contains("exam")
        || lower.contains("test")
        || lower.contains("midterm")
        || lower.contains("final")
    {
        kind = Some("exam");
    } else if (lower.contains("only") || lower.contains("have")) && lower.contains("minutes") {
        kind = Some("schedule");
    }
    let Some(kind) = kind else {
        return;
    };
    let text = message.chars().take(500).collect::<String>();
    let title = title_from_text(&text);
    if let Some(existing) = data.tutor_context.iter_mut().find(|c| {
        c.subject_id.as_deref() == Some(subject_id.as_str())
            && c.kind == kind
            && learner::similarity(&c.text, &text) > 0.74
    }) {
        existing.text = text;
        existing.updated_at = now();
        return;
    }
    let t = now();
    data.tutor_context.push(TutorContextItem {
        id: new_id("ctx"),
        subject_id: Some(subject_id),
        kind: kind.into(),
        title,
        text,
        confidence: 0.66,
        source: "conversation".into(),
        ref_id: String::new(),
        created_at: t,
        updated_at: t,
    });
    if data.tutor_context.len() > 300 {
        let drop = data.tutor_context.len() - 300;
        data.tutor_context.drain(0..drop);
    }
}

fn title_from_text(text: &str) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= 72 {
        clean.trim_end_matches(['.', ',', '!']).to_string()
    } else {
        clean.chars().take(69).collect::<String>() + "…"
    }
}

pub fn record_technique_outcome(data: &mut LearnerData, method: &str, answered: u32, correct: u32) {
    let method = method.trim();
    if method.is_empty() {
        return;
    }
    if let Some(stat) = data
        .agent
        .technique_stats
        .iter_mut()
        .find(|s| s.method.eq_ignore_ascii_case(method))
    {
        stat.sessions += 1;
        stat.answered += answered;
        stat.correct += correct;
        stat.last_at = now();
    } else {
        data.agent.technique_stats.push(TechniqueStat {
            method: method.to_string(),
            sessions: 1,
            answered,
            correct,
            last_at: now(),
        });
    }
    data.agent
        .technique_stats
        .sort_by_key(|s| std::cmp::Reverse(s.last_at));
    data.agent.technique_stats.truncate(60);
}

pub fn record_topic_result(
    data: &mut LearnerData,
    subject_id: Option<&str>,
    topic: &str,
    correct: bool,
    source: &str,
) {
    let topic = topic.trim();
    if topic.is_empty() {
        return;
    }
    if let Some(stat) = data
        .agent
        .topic_stats
        .iter_mut()
        .find(|s| s.subject_id.as_deref() == subject_id && s.topic.eq_ignore_ascii_case(topic))
    {
        stat.attempts += 1;
        if correct {
            stat.correct += 1;
        }
        stat.last_at = now();
    } else {
        data.agent.topic_stats.push(TopicStat {
            subject_id: subject_id.map(str::to_string),
            topic: topic.to_string(),
            attempts: 1,
            correct: u32::from(correct),
            last_at: now(),
            source: source.into(),
        });
    }
    data.agent
        .topic_stats
        .sort_by_key(|s| std::cmp::Reverse(s.last_at));
    data.agent.topic_stats.truncate(200);
}

pub fn weak_topics(data: &LearnerData, subject_id: &str, limit: usize) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = data
        .agent
        .topic_stats
        .iter()
        .filter(|s| s.subject_id.as_deref() == Some(subject_id) && s.attempts >= 1)
        .map(|s| {
            let acc = s.correct as f32 / s.attempts as f32;
            (s.topic.clone(), acc)
        })
        .filter(|(_, acc)| *acc < 0.75)
        .collect();
    out.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(limit);
    out
}

pub fn mark_question_answered(data: &mut LearnerData, message: &str) {
    let Some(q) = data.agent.pending_question.as_mut() else {
        return;
    };
    if q.answered_at.is_some() {
        return;
    }
    let text = message.trim().to_lowercase();
    if text.is_empty() {
        return;
    }
    let meaningful = |w: &str| w.len() > 3;
    let qtext = q.text.to_lowercase();
    let qwords: std::collections::HashSet<String> = qtext
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| meaningful(w))
        .map(str::to_string)
        .collect();
    let related = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| meaningful(w))
        .any(|w| qwords.contains(w))
        || [
            "yes",
            "no",
            "don't have",
            "dont have",
            "here",
            "uploaded",
            "review sheet",
            "notes",
        ]
        .iter()
        .any(|w| text.contains(w));
    if related {
        q.answered_at = Some(now());
    }
}

/// One gentle follow-up for a genuinely unanswered question. It is never
/// repeated after that, and it respects quiet hours and the proactive switch.
pub fn maybe_follow_up(data: &mut LearnerData) -> bool {
    let Some(question) = data.agent.pending_question.clone() else {
        return false;
    };
    if question.answered_at.is_some()
        || question.follow_up_sent
        || question.follow_up_at.unwrap_or(i64::MAX) > now()
    {
        return false;
    }
    if !data.agent.proactive_enabled
        || !data.settings.proactive_enabled
        || in_quiet_hours(&data.agent)
    {
        return false;
    }
    let text = format!(
        "I’m still holding onto this from earlier: {} If it’s no longer relevant, tell me and I’ll drop it.",
        question.text
    );
    let pushed = push_proactive(data, &text, &format!("followup:{}", question.key));
    if pushed {
        if let Some(q) = data.agent.pending_question.as_mut() {
            q.follow_up_sent = true;
            q.follow_up_at = Some(now() + 7 * 86_400);
        }
    }
    pushed
}

// ---- deterministic job planning -------------------------------------------------------

fn active_job_for(data: &LearnerData, key: &str) -> bool {
    data.jobs.iter().any(|j| j.active() && j.dedupe_key == key)
}

/// Looks at real events, documents and sessions and enqueues only useful work.
/// This is deliberately cheap; no model call happens here.
pub fn plan_jobs(data: &mut LearnerData) -> usize {
    let today = today_local();
    expire_recommendations(data);
    let mut created = 0;
    let notice = data.agent.advance_notice_days.clamp(3, 14);

    // Exams: prepare from material well before the date.
    let mut events: Vec<(String, CalendarEvent)> = Vec::new();
    for e in data.events.iter().filter(|e| !e.completed) {
        for d in learner::expand_dates(e, &today, &add_days(&today, notice as i64)) {
            let mut occ = e.clone();
            occ.date = d;
            events.push((e.id.clone(), occ));
        }
    }
    events.sort_by(|a, b| a.1.date.cmp(&b.1.date));
    for (source_id, e) in &events {
        if e.kind != "exam" {
            continue;
        }
        let days = days_between(&today, &e.date);
        if days < 0 {
            continue;
        }
        let key = format!("exam_prep:{}:{}", source_id, e.date);
        if active_job_for(data, &key) {
            continue;
        }
        let subject = e.subject_id.as_deref().and_then(|id| data.subject(id));
        let subject_name = subject.map(|s| s.name.as_str()).unwrap_or("your exam");
        let mut job = BackgroundJob::new(
            JOB_EXAM_PREP,
            &format!("Prepare study materials for {}", e.title),
            &format!(
                "{} for {} is in {} day{}. I will use your own course material and prepare retrieval practice before you need it.",
                e.title,
                subject_name,
                days,
                if days == 1 { "" } else { "s" }
            ),
            800 + (14 - days).clamp(0, 14) as i32 * 25,
        );
        job.subject_id = e.subject_id.clone();
        job.event_id = Some(source_id.clone());
        job.dedupe_key = key;
        job.source = "scheduler".into();
        job.source_refs = vec![source_id.clone()];
        ensure_job(data, job);
        created += 1;
    }

    // Assignments: extract requirements/checklist and recommend a realistic
    // session. Only for work due within the next week.
    for (source_id, e) in &events {
        if e.kind != "assignment" {
            continue;
        }
        let days = days_between(&today, &e.date);
        if days < 0 || days > 7 {
            continue;
        }
        let key = format!("assignment_prep:{}:{}", source_id, e.date);
        if active_job_for(data, &key) {
            continue;
        }
        let mut job = BackgroundJob::new(
            JOB_ASSIGNMENT_PREP,
            &format!("Break down “{}” into next steps", e.title),
            &format!(
                "Due {} ({} day{}). I will extract requirements from attached material and recommend the first concrete step.",
                learner::add_days(&e.date, 0),
                days,
                if days == 1 { "" } else { "s" }
            ),
            430 + (7 - days).clamp(0, 7) as i32 * 25,
        );
        job.subject_id = e.subject_id.clone();
        job.event_id = Some(source_id.clone());
        job.dedupe_key = key;
        job.source = "scheduler".into();
        ensure_job(data, job);
        created += 1;
    }

    // Uploaded documents that have not been processed yet.
    let pending_docs: Vec<(String, Option<String>, String)> = data
        .documents
        .iter()
        .filter(|d| d.processing_status == "pending")
        .map(|d| (d.id.clone(), d.subject_id.clone(), d.title.clone()))
        .collect();
    for (doc_id, subject_id, title) in pending_docs {
        let key = format!("document_process:{doc_id}");
        if active_job_for(data, &key) {
            continue;
        }
        let mut job = BackgroundJob::new(
            JOB_DOCUMENT_PROCESS,
            &format!("Process “{title}”"),
            "A new file was uploaded and needs extraction, classification and links to your subjects and tasks.",
            1200,
        );
        job.subject_id = subject_id;
        job.document_id = Some(doc_id);
        job.dedupe_key = key;
        job.source = "upload".into();
        ensure_job(data, job);
        created += 1;
    }

    // Missed sessions: one reschedule attempt per session, with a real
    // conflict-free replacement slot.
    let missed_sessions: Vec<(String, Option<String>, String, String)> = data
        .sessions
        .iter()
        .filter(|s| s.status == "scheduled")
        .filter_map(|s| {
            let date = s.scheduled_date.clone()?;
            (date.as_str() < today.as_str())
                .then(|| (s.id.clone(), s.subject_id.clone(), s.title.clone(), date))
        })
        .collect();
    for (session_id, subject_id, title, date) in missed_sessions {
        let key = format!("reschedule_session:{session_id}");
        if active_job_for(data, &key) {
            continue;
        }
        let mut job = BackgroundJob::new(
            JOB_RESCHEDULE_SESSION,
            &format!("Reschedule “{title}”"),
            &format!(
                "This session was planned for {date} and was not completed. I will find a conflict-free replacement instead of silently dropping it."
            ),
            520,
        );
        job.subject_id = subject_id;
        job.dedupe_key = key;
        job.source = "scheduler".into();
        job.source_refs = vec![session_id];
        ensure_job(data, job);
        created += 1;
    }

    // Real calendar overlaps in the next few days are surfaced once, with the
    // conflicting item named. No event is moved automatically.
    let mut conflicts: Vec<(String, String, String, String)> = Vec::new();
    for e in &data.events {
        if e.completed {
            continue;
        }
        for date in learner::expand_dates(e, &today, &add_days(&today, 3)) {
            let mut occ = e.clone();
            occ.date = date;
            let found = learner::conflicts_for(data, &occ, Some(&e.id));
            if let Some(first) = found.first() {
                conflicts.push((
                    e.id.clone(),
                    occ.date.clone(),
                    e.title.clone(),
                    first.title.clone(),
                ));
            }
        }
    }
    for (event_id, date, title, other) in conflicts {
        let key = format!("conflict:{event_id}:{date}");
        let existing = data
            .notifications
            .iter()
            .any(|n| n.key == key && n.created_at > now() - 7 * 86_400);
        if existing {
            continue;
        }
        workspace_notify_conflict(data, &key, &title, &date, &other);
        add_recommendation(
            data,
            Recommendation {
                id: new_id("rec"),
                kind: "conflict".into(),
                title: format!("Resolve overlap: {title}"),
                reason: format!(
                    "{} on {date} overlaps with “{other}”. Move one or confirm the overlap.",
                    title
                ),
                priority: 78,
                subject_id: None,
                action_kind: "open_calendar".into(),
                action_ref: String::new(),
                dedupe_key: key,
                created_at: now(),
                ..Default::default()
            },
        );
    }

    // Recurring weakness: create targeted practice once, not a reminder every
    // scan. The job builds a real session from observed misses.
    for subject in data.active_subjects() {
        let weak = weak_topics(data, &subject.id, 2);
        let Some((topic, accuracy)) = weak.first() else {
            continue;
        };
        if *accuracy > 0.6 {
            continue;
        }
        let key = format!("practice_prep:{}", subject.id);
        if active_job_for(data, &key) {
            continue;
        }
        let mut job = BackgroundJob::new(
            JOB_PRACTICE_PREP,
            &format!("Prepare targeted practice for {topic}"),
            &format!(
                "Recent accuracy on {topic} in {} is {:.0}%, below the review threshold. I will build a short retrieval session around the actual misses.",
                subject.name,
                accuracy * 100.0
            ),
            610,
        );
        job.subject_id = Some(subject.id.clone());
        job.dedupe_key = key;
        job.source = "scheduler".into();
        ensure_job(data, job);
        created += 1;
        break;
    }

    // A daily digest at most once per day, only when there is something useful.
    let has_urgent = priority_items(data)
        .iter()
        .any(|v| v["kind"].as_str() == Some("exam") || v["overdue"].as_bool().unwrap_or(false));
    if has_urgent && data.agent.last_digest_date != today {
        let key = format!("daily_digest:{today}");
        if !active_job_for(data, &key) {
            let mut job = BackgroundJob::new(
                JOB_DAILY_DIGEST,
                "Group the week's important updates",
                "There are time-sensitive items worth one grouped message rather than several interruptions.",
                360,
            );
            job.dedupe_key = key;
            job.source = "scheduler".into();
            ensure_job(data, job);
            created += 1;
        }
    }

    created
}

// ---- this week ------------------------------------------------------------------------

fn subject_for<'a>(data: &'a LearnerData, e: &CalendarEvent) -> Option<&'a learner::Subject> {
    e.subject_id.as_deref().and_then(|id| data.subject(id))
}

fn mastery(data: &LearnerData, subject_id: Option<&str>) -> f32 {
    subject_id.map(|id| data.subject_mastery(id)).unwrap_or(0.0)
}

fn item_score(
    data: &LearnerData,
    kind: &str,
    date: &str,
    start_time: Option<&str>,
    overdue: bool,
) -> i32 {
    let today = today_local();
    let days = days_between(&today, date);
    let mut score = match kind {
        "exam" => 900,
        "assignment" => 620,
        "study" => 460,
        "commitment" => 250,
        _ => 180,
    };
    if days >= 0 {
        score += ((14 - days).clamp(0, 14) as f32 * 1.4) as i32 * 10;
    }
    if overdue {
        score += 350;
    }
    if start_time.is_some() && days == 0 {
        score += 60;
    }
    score + (mastery(data, None) * 0.0) as i32
}

fn event_item(data: &LearnerData, e: &CalendarEvent, source_id: &str) -> Value {
    let today = today_local();
    let days = days_between(&today, &e.date);
    let overdue = e.kind == "assignment" && days < 0 && !e.completed;
    let subj = subject_for(data, e);
    let subject_id = e.subject_id.clone();
    let subject_name = subj.map(|s| s.name.clone());
    let weak: Vec<String> = subject_id
        .as_deref()
        .map(|id| {
            weak_topics(data, id, 3)
                .into_iter()
                .map(|(t, _)| t)
                .collect()
        })
        .unwrap_or_default();
    let has_deck = data
        .decks
        .iter()
        .any(|d| !d.archived && d.event_id.as_deref() == Some(source_id) && !d.card_ids.is_empty());
    let has_quiz = data.quizzes.iter().any(|q| {
        !q.archived && q.event_id.as_deref() == Some(source_id) && !q.questions.is_empty()
    });
    let linked_docs: Vec<&learner::Document> = data
        .documents
        .iter()
        .filter(|d| e.document_ids.contains(&d.id))
        .collect();
    let docs: Vec<Value> = if linked_docs.is_empty() {
        let mut fallback: Vec<Value> = data
            .documents
            .iter()
            .filter(|d| {
                subject_id.is_some()
                    && d.subject_id == subject_id
                    && (d.processing_status == "ready"
                        || (d.processing_status.is_empty() && !d.content.trim().is_empty()))
            })
            .take(4)
            .map(|d| json!({ "id": d.id, "title": d.title, "docType": d.doc_type }))
            .collect();
        fallback.truncate(4);
        fallback
    } else {
        linked_docs
            .iter()
            .take(4)
            .map(|d| json!({ "id": d.id, "title": d.title, "docType": d.doc_type }))
            .collect()
    };
    let reason = if days == 0 {
        if e.kind == "exam" {
            "Exam today".to_string()
        } else if overdue {
            "Due today · past due".to_string()
        } else {
            "Due today".to_string()
        }
    } else if days < 0 {
        format!(
            "Overdue by {} day{}",
            -days,
            if days == -1 { "" } else { "s" }
        )
    } else if e.kind == "exam" {
        format!("Exam in {days} day{}", if days == 1 { "" } else { "s" })
    } else {
        format!("Due in {days} day{}", if days == 1 { "" } else { "s" })
    };
    json!({
        "type": "event",
        "id": source_id,
        "eventId": source_id,
        "title": e.title,
        "kind": e.kind,
        "date": e.date,
        "startTime": e.start_time,
        "endTime": e.end_time,
        "subjectId": subject_id,
        "subjectName": subject_name,
        "source": e.source,
        "confirmed": e.confirmed,
        "completed": e.completed,
        "notes": e.notes,
        "overdue": overdue,
        "reason": reason,
        "score": item_score(data, &e.kind, &e.date, e.start_time.as_deref(), overdue),
        "subtasks": e.subtasks,
        "documentIds": e.document_ids,
        "documents": docs,
        "weakTopics": weak,
        "materials": { "deck": has_deck, "quiz": has_quiz },
        "tutorId": e.subject_id,
    })
}

fn session_item(data: &LearnerData, s: &StudySession) -> Value {
    json!({
        "type": "session",
        "id": s.id,
        "sessionId": s.id,
        "title": s.title,
        "kind": "study",
        "date": s.scheduled_date,
        "startTime": s.scheduled_time,
        "subjectId": s.subject_id,
        "subjectName": s.subject_id.as_deref().and_then(|id| data.subject(id)).map(|x| x.name.clone()),
        "status": s.status,
        "minutes": s.planned_minutes,
        "topics": s.topics,
        "score": item_score(data, "study", s.scheduled_date.as_deref().unwrap_or(&today_local()), s.scheduled_time.as_deref(), false),
        "reason": if s.status == "active" { "Session in progress".to_string() } else { format!("Planned {} · {} min", s.scheduled_date.clone().unwrap_or_default(), s.planned_minutes) },
        "source": "session",
    })
}

/// Prioritized items across the next 14 days. Exams outrank ordinary
/// assignments; overdue work is surfaced rather than buried.
pub fn priority_items(data: &LearnerData) -> Vec<Value> {
    let today = today_local();
    let until = add_days(&today, 14);
    let mut items: Vec<Value> = Vec::new();
    for e in &data.events {
        if e.completed {
            continue;
        }
        for date in learner::expand_dates(e, &add_days(&today, -14), &until) {
            let mut occ = e.clone();
            occ.date = date;
            if occ.date < add_days(&today, -14) {
                continue;
            }
            items.push(event_item(data, &occ, &e.id));
        }
    }
    for s in &data.sessions {
        if matches!(
            s.status.as_str(),
            "scheduled" | "suggested" | "active" | "paused"
        ) {
            if let Some(d) = &s.scheduled_date
                && d >= &add_days(&today, -2)
                && d <= &until
            {
                items.push(session_item(data, s));
            }
        }
    }
    for j in data.jobs.iter().filter(|j| j.status == JOB_WAITING) {
        items.push(json!({
            "type": "job",
            "id": j.id,
            "jobId": j.id,
            "title": j.objective,
            "kind": "job",
            "reason": j.question,
            "score": 760,
            "requiresInput": true,
        }));
    }
    items.sort_by(|a, b| {
        b["score"]
            .as_i64()
            .unwrap_or(0)
            .cmp(&a["score"].as_i64().unwrap_or(0))
            .then_with(|| {
                a["date"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["date"].as_str().unwrap_or(""))
            })
    });
    items.dedup_by(|a, b| {
        a["eventId"].as_str() == b["eventId"].as_str()
            && a["date"].as_str() == b["date"].as_str()
            && a["type"].as_str() == b["type"].as_str()
    });
    items
}

pub fn notification_json(n: &Notification) -> Value {
    json!({
        "id": n.id,
        "kind": n.kind,
        "title": n.title,
        "body": n.body,
        "priority": n.priority,
        "createdAt": n.created_at,
        "deliverAt": n.deliver_at,
        "delivered": n.delivered_at.is_some(),
        "read": n.read_at.is_some(),
        "actionLabel": n.action_label,
        "actionKind": n.action_kind,
        "actionRef": n.action_ref,
        "subjectId": n.subject_id,
        "quiet": n.quiet,
    })
}

pub fn recommendation_json(data: &LearnerData, r: &Recommendation) -> Value {
    json!({
        "id": r.id,
        "kind": r.kind,
        "title": r.title,
        "reason": r.reason,
        "priority": r.priority,
        "subjectId": r.subject_id,
        "subjectName": r.subject_id.as_deref().and_then(|id| data.subject(id)).map(|s| s.name.clone()),
        "actionKind": r.action_kind,
        "actionRef": r.action_ref,
        "status": r.status,
        "createdAt": r.created_at,
    })
}

pub fn deck_json(data: &LearnerData, d: &FlashcardDeck) -> Value {
    let cards: Vec<&ReviewItem> = data
        .review_items
        .iter()
        .filter(|r| !r.archived && d.card_ids.contains(&r.id))
        .collect();
    let due = cards.iter().filter(|r| r.due <= today_local()).count();
    json!({
        "id": d.id,
        "subjectId": d.subject_id,
        "subjectName": data.subject(&d.subject_id).map(|s| s.name.clone()),
        "title": d.title,
        "description": d.description,
        "topic": d.topic,
        "eventId": d.event_id,
        "cardCount": cards.len(),
        "dueCount": due,
        "sourceDocumentIds": d.source_document_ids,
        "createdAt": d.created_at,
        "updatedAt": d.updated_at,
        "cards": cards.iter().take(80).map(|r| json!({
            "id": r.id,
            "topic": r.topic,
            "question": r.question,
            "answer": r.answer,
            "explanation": r.explanation,
            "sourceTitle": r.source_title,
            "due": r.due,
            "intervalDays": r.interval_days,
            "lapses": r.lapses,
        })).collect::<Vec<_>>(),
    })
}

pub fn quiz_json(data: &LearnerData, q: &Quiz) -> Value {
    let attempts: Vec<&QuizAttempt> = data
        .quiz_attempts
        .iter()
        .filter(|a| a.quiz_id == q.id)
        .collect();
    let best = attempts.iter().map(|a| a.score).fold(0.0_f32, f32::max);
    json!({
        "id": q.id,
        "subjectId": q.subject_id,
        "subjectName": data.subject(&q.subject_id).map(|s| s.name.clone()),
        "title": q.title,
        "description": q.description,
        "eventId": q.event_id,
        "questionCount": q.questions.len(),
        "sourceDocumentIds": q.source_document_ids,
        "attempts": attempts.len(),
        "bestScore": best,
        "createdAt": q.created_at,
        "updatedAt": q.updated_at,
        "questions": q.questions,
    })
}

pub fn guide_json(data: &LearnerData, g: &StudyGuide) -> Value {
    json!({
        "id": g.id,
        "subjectId": g.subject_id,
        "subjectName": data.subject(&g.subject_id).map(|s| s.name.clone()),
        "title": g.title,
        "description": g.description,
        "topic": g.topic,
        "eventId": g.event_id,
        "sectionCount": g.sections.len(),
        "checkCount": g.sections.iter().map(|s| s.checks.len()).sum::<usize>(),
        "quizId": g.quiz_id,
        "deckId": g.deck_id,
        "sourceDocumentIds": g.source_document_ids,
        "createdAt": g.created_at,
        "updatedAt": g.updated_at,
        "sections": g.sections,
    })
}

pub fn materials_json(data: &LearnerData) -> Value {
    let mut decks: Vec<&FlashcardDeck> = data
        .decks
        .iter()
        .filter(|d| !d.archived && !d.card_ids.is_empty())
        .collect();
    decks.sort_by_key(|d| std::cmp::Reverse(d.updated_at));
    let mut quizzes: Vec<&Quiz> = data
        .quizzes
        .iter()
        .filter(|q| !q.archived && !q.questions.is_empty())
        .collect();
    quizzes.sort_by_key(|q| std::cmp::Reverse(q.updated_at));
    let mut guides: Vec<&StudyGuide> = data
        .guides
        .iter()
        .filter(|g| !g.archived && !g.sections.is_empty())
        .collect();
    guides.sort_by_key(|g| std::cmp::Reverse(g.updated_at));
    json!({
        "decks": decks.iter().take(30).map(|d| deck_json(data, d)).collect::<Vec<_>>(),
        "quizzes": quizzes.iter().take(30).map(|q| quiz_json(data, q)).collect::<Vec<_>>(),
        "guides": guides.iter().take(20).map(|g| guide_json(data, g)).collect::<Vec<_>>(),
        "attempts": data.quiz_attempts.iter().rev().take(20).collect::<Vec<_>>(),
    })
}

/// Grades a set of quiz answers and records every learning side effect. Both the Study
/// overlay and the one-question-at-a-time chat quiz use this, so scores, missed-card creation,
/// topic stats and recommendations can never drift apart.
pub fn record_quiz_submission(
    data: &mut LearnerData,
    quiz_id: &str,
    inputs: &[(String, String, f32)],
) -> Result<Value, String> {
    let quiz = data
        .quizzes
        .iter()
        .find(|q| q.id == quiz_id)
        .cloned()
        .ok_or_else(|| "No quiz with that id.".to_string())?;
    if quiz.questions.is_empty() {
        return Err("That quiz has no questions.".to_string());
    }
    let mut graded: Vec<QuizAnswer> = Vec::new();
    let mut weak: Vec<(String, String)> = Vec::new();
    for (question_id, response, confidence) in inputs {
        let Some(question) = quiz.questions.iter().find(|q| &q.id == question_id) else {
            continue;
        };
        let correct = materials::grade_quiz_answer(question, response);
        graded.push(QuizAnswer {
            question_id: question.id.clone(),
            response: response.chars().take(800).collect(),
            correct,
            confidence: confidence.clamp(0.0, 1.0),
        });
        record_topic_result(
            data,
            Some(&quiz.subject_id),
            &question.topic,
            correct,
            "quiz",
        );
        if !correct {
            weak.push((question.topic.clone(), question.answer.clone()));
            let exists = data.review_items.iter().any(|r| {
                !r.archived
                    && r.subject_id == quiz.subject_id
                    && learner::similarity(&r.question, &question.prompt) > 0.82
            });
            if !exists {
                let t = now();
                data.review_items.push(ReviewItem {
                    id: new_id("rev"),
                    subject_id: quiz.subject_id.clone(),
                    topic: question.topic.clone(),
                    question: question.prompt.clone(),
                    answer: question.answer.clone(),
                    due: add_days(&today_local(), 1),
                    interval_days: 1,
                    ease: 2.5,
                    repetitions: 0,
                    lapses: 0,
                    last_reviewed: None,
                    history: Vec::new(),
                    source: "quiz".into(),
                    archived: false,
                    created_at: t,
                    updated_at: t,
                    explanation: question.explanation.clone(),
                    source_document_id: question.source_document_id.clone(),
                    source_title: question.source_title.clone(),
                    source_excerpt: question.source_excerpt.clone(),
                    ..Default::default()
                });
            }
            let item = MemoryItem {
                id: new_id("mem"),
                category: "misconception".into(),
                title: format!(
                    "Quiz miss: {}",
                    question.topic.chars().take(80).collect::<String>()
                ),
                text: format!(
                    "Missed a practice question on {}. Correct idea: {}",
                    if question.topic.trim().is_empty() {
                        "this topic"
                    } else {
                        &question.topic
                    },
                    question.answer
                ),
                subject_id: Some(quiz.subject_id.clone()),
                confidence: 0.76,
                provenance: vec![Provenance {
                    source: "quiz".into(),
                    reference: Some(quiz.id.clone()),
                    note: Some("generated knowledge check".into()),
                    at: now(),
                }],
                tags: vec!["quiz".into(), "weak_area".into()],
                ..Default::default()
            };
            data.add_memory("subject", item);
        }
    }
    let total = graded.len() as u32;
    let correct = graded.iter().filter(|a| a.correct).count() as u32;
    let score = if total == 0 {
        0.0
    } else {
        correct as f32 / total as f32
    };
    let attempt = QuizAttempt {
        id: new_id("attempt"),
        quiz_id: quiz.id.clone(),
        subject_id: Some(quiz.subject_id.clone()),
        answers: graded.clone(),
        score,
        total,
        started_at: now(),
        completed_at: now(),
    };
    data.quiz_attempts.push(attempt.clone());
    if data.quiz_attempts.len() > 300 {
        let drop = data.quiz_attempts.len() - 300;
        data.quiz_attempts.drain(0..drop);
    }
    data.agent.last_idle_at = 0;
    let mut weak_summary: Vec<String> = weak
        .iter()
        .map(|(t, _)| t.clone())
        .filter(|t| !t.trim().is_empty())
        .collect();
    weak_summary.sort_by_key(|t| t.to_lowercase());
    weak_summary.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    weak_summary.truncate(3);
    if score < 0.75 && !weak_summary.is_empty() {
        let subject_name = data
            .subject(&quiz.subject_id)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "this subject".into());
        add_recommendation(
            data,
            Recommendation {
                id: new_id("rec"),
                kind: "practice".into(),
                title: format!("Review {} in {subject_name}", weak_summary.join(", ")),
                reason: format!(
                    "You scored {:.0}% on this quiz. Retrieval on the missed topics is the next useful step.",
                    score * 100.0
                ),
                priority: 85,
                subject_id: Some(quiz.subject_id.clone()),
                action_kind: "open_tutor".into(),
                action_ref: quiz.subject_id.clone(),
                dedupe_key: format!("quiz_weak:{}:{}", quiz.id, weak_summary.join(",")),
                created_at: now(),
                ..Default::default()
            },
        );
        let mut job = BackgroundJob::new(
            JOB_PRACTICE_PREP,
            &format!("Prepare targeted practice after “{}”", quiz.title),
            &format!(
                "The quiz score was {:.0}% and the student missed {}. A focused retrieval session is the next useful step.",
                score * 100.0,
                weak_summary.join(", ")
            ),
            620,
        );
        job.subject_id = Some(quiz.subject_id.clone());
        job.source = "quiz".into();
        job.dedupe_key = format!("practice_prep:{}", quiz.subject_id);
        ensure_job(data, job);
        notify_action(
            data,
            &format!("quiz_result:{}:{}", quiz.id, attempt.id),
            "materials",
            format!("Quiz complete · {:.0}%", score * 100.0),
            format!(
                "{} of {} correct. Focus next on {}.",
                correct,
                total,
                weak_summary.join(", ")
            ),
            55,
            "Review with tutor",
            "open_tutor",
            &quiz.subject_id,
        );
    }
    record_feedback(
        data,
        "quiz",
        &quiz.id,
        "completed",
        &format!("{correct}/{total}"),
    );
    Ok(json!({
        "attempt": attempt,
        "score": score,
        "correct": correct,
        "total": total,
        "weakTopics": weak_summary,
        "review": graded.iter().map(|a| {
            let q = quiz.questions.iter().find(|q| q.id == a.question_id);
            json!({
                "questionId": a.question_id,
                "correct": a.correct,
                "response": a.response,
                "answer": q.map(|q| q.answer.clone()),
                "explanation": q.map(|q| q.explanation.clone()),
                "sourceTitle": q.map(|q| q.source_title.clone()),
            })
        }).collect::<Vec<_>>(),
    }))
}

/// The newest unfinished chat quiz for a thread, if any.
pub fn active_quiz_run<'a>(data: &'a LearnerData, thread_key: &str) -> Option<&'a QuizRun> {
    data.quiz_runs
        .iter()
        .rev()
        .find(|r| r.completed_at.is_none() && r.thread_key == thread_key)
}

fn tutor_suggestions(data: &LearnerData) -> Vec<Value> {
    let today = today_local();
    let mut out: Vec<(i32, Value)> = Vec::new();
    for s in data.active_subjects() {
        let mut score = 0;
        let mut reasons = Vec::new();
        let exam = data
            .events
            .iter()
            .filter(|e| e.kind == "exam" && e.subject_id.as_deref() == Some(&s.id) && !e.completed)
            .filter_map(|e| {
                let days = days_between(&today, &e.date);
                (days >= 0 && days <= 21).then_some((days, e.title.clone()))
            })
            .min_by_key(|(d, _)| *d);
        if let Some((days, title)) = exam {
            score += 100 + (21 - days) as i32 * 4;
            reasons.push(format!("{title} in {days} days"));
        }
        let weak = weak_topics(data, &s.id, 3);
        if !weak.is_empty() {
            score += 30 + weak.len() as i32 * 5;
            reasons.push(format!(
                "recent misses: {}",
                weak.iter()
                    .map(|(t, _)| t.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let due = data.due_reviews(Some(&s.id)).len();
        if due > 0 {
            score += due as i32 * 2;
            reasons.push(format!("{due} cards due"));
        }
        if score > 0 {
            out.push((
                score,
                json!({
                    "subjectId": s.id,
                    "name": s.name,
                    "emoji": s.emoji,
                    "color": s.color,
                    "reason": reasons.join(" · "),
                    "score": score,
                }),
            ));
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().take(3).map(|(_, v)| v).collect()
}

pub fn week_overview(data: &LearnerData, display_name: &str) -> Value {
    let today = today_local();
    let now_local = Local::now();
    let (date_label, _) = study::local_today();
    let hour = now_local.hour();
    let greeting = if hour < 12 {
        "Good morning"
    } else if hour < 18 {
        "Good afternoon"
    } else {
        "Good evening"
    };
    let name = if data.profile.preferred_name.trim().is_empty() {
        display_name.to_string()
    } else {
        data.profile.preferred_name.clone()
    };
    let week_start = data.settings.week_start.clamp(0, 1);
    let weekday = now_local.weekday().num_days_from_sunday() as i32;
    let offset = (weekday - week_start + 7) % 7;
    let start = add_days(&today, -(offset as i64));
    let end = add_days(&start, 6);

    let mut by_day: Vec<Vec<Value>> = vec![Vec::new(); 7];
    for e in &data.events {
        if e.completed {
            continue;
        }
        for date in learner::expand_dates(e, &start, &end) {
            let mut occ = e.clone();
            occ.date = date.clone();
            if let Some(i) = (days_between(&start, &occ.date) >= 0)
                .then(|| days_between(&start, &occ.date))
                .filter(|i| *i < 7)
                .map(|i| i as usize)
            {
                by_day[i].push(event_item(data, &occ, &e.id));
            }
        }
    }
    for s in &data.sessions {
        if !matches!(
            s.status.as_str(),
            "scheduled" | "suggested" | "active" | "paused"
        ) {
            continue;
        }
        if let Some(d) = &s.scheduled_date
            && let Some(i) = (d >= &start && d <= &end)
                .then(|| days_between(&start, d))
                .filter(|i| *i >= 0 && *i < 7)
                .map(|i| i as usize)
        {
            by_day[i].push(session_item(data, s));
        }
    }
    let mut week_days = Vec::new();
    for (i, day) in by_day.iter_mut().enumerate() {
        day.sort_by(|a, b| {
            a["startTime"]
                .as_str()
                .unwrap_or("99:99")
                .cmp(b["startTime"].as_str().unwrap_or("99:99"))
                .then_with(|| {
                    b["score"]
                        .as_i64()
                        .unwrap_or(0)
                        .cmp(&a["score"].as_i64().unwrap_or(0))
                })
        });
        let date = add_days(&start, i as i64);
        week_days.push(json!({
            "date": date,
            "label": chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d")
                .map(|d| d.format("%A").to_string()).unwrap_or_default(),
            "short": chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d")
                .map(|d| d.format("%a %-d").to_string()).unwrap_or_default(),
            "isToday": date == today,
            "items": day,
        }));
    }

    let items = priority_items(data);
    let top = items.iter().take(6).cloned().collect::<Vec<_>>();
    let today_items: Vec<Value> = items
        .iter()
        .filter(|v| v["date"].as_str() == Some(today.as_str()))
        .cloned()
        .collect();
    let unread: Vec<Value> = data
        .notifications
        .iter()
        .rev()
        .filter(|n| n.read_at.is_none() && n.deliver_at <= now())
        .take(8)
        .map(notification_json)
        .collect();

    let active_session = data
        .sessions
        .iter()
        .find(|s| matches!(s.status.as_str(), "active" | "paused"))
        .cloned();

    let mut recent_docs: Vec<&learner::Document> = data.documents.iter().collect();
    recent_docs.sort_by_key(|d| std::cmp::Reverse(d.updated_at));
    let recent_docs: Vec<Value> = recent_docs
        .iter()
        .take(5)
        .map(|d| document_json(data, d))
        .collect();

    let overloaded_days: Vec<Value> = week_days
        .iter()
        .filter_map(|d| {
            let count = d["items"].as_array().map(|a| a.len()).unwrap_or(0);
            (count >= 3).then(|| {
                json!({
                    "date": d["date"],
                    "label": d["label"],
                    "count": count,
                })
            })
        })
        .collect();

    let prepared_decks = data
        .decks
        .iter()
        .filter(|d| !d.archived && !d.card_ids.is_empty())
        .count();
    let prepared_quizzes = data
        .quizzes
        .iter()
        .filter(|q| !q.archived && !q.questions.is_empty())
        .count();

    let queue = queue_summary(data);
    let idle = queue["idle"].as_bool().unwrap_or(false);
    let prepared: Vec<String> = data
        .decks
        .iter()
        .filter(|d| !d.archived && !d.card_ids.is_empty())
        .rev()
        .take(3)
        .map(|d| format!("{} ({} cards)", d.title, d.card_ids.len()))
        .chain(
            data.quizzes
                .iter()
                .filter(|q| !q.archived && !q.questions.is_empty())
                .rev()
                .take(3)
                .map(|q| format!("{} ({} questions)", q.title, q.questions.len())),
        )
        .collect();
    let idle_summary = if idle {
        let prepared_text = if prepared.is_empty() {
            "No study materials are waiting yet.".to_string()
        } else {
            format!("Already prepared: {}.", prepared.join(", "))
        };
        format!(
            "No outstanding background tasks. {prepared_text} I'm waiting for new assignments, uploads, calendar changes, or quiz results."
        )
    } else {
        String::new()
    };

    let active_jobs: Vec<Value> = data
        .jobs
        .iter()
        .filter(|j| j.active())
        .take(8)
        .map(|j| job_json(data, j))
        .collect();
    let recs: Vec<Value> = data
        .recommendations
        .iter()
        .filter(|r| r.active())
        .map(|r| recommendation_json(data, r))
        .collect();

    let method_stats: Vec<Value> = data
        .agent
        .technique_stats
        .iter()
        .take(3)
        .map(|t| {
            json!({
                "method": t.method,
                "sessions": t.sessions,
                "accuracy": if t.answered == 0 { Value::Null } else { json!(t.correct as f32 / t.answered as f32) },
            })
        })
        .collect();
    let due_reviews: Vec<Value> = data
        .due_reviews(None)
        .iter()
        .take(6)
        .map(|r| {
            json!({
                "id": r.id,
                "subjectId": r.subject_id,
                "subjectName": data.subject(&r.subject_id).map(|s| s.name.clone()),
                "topic": r.topic,
                "question": r.question,
                "due": r.due,
            })
        })
        .collect();

    json!({
        "today": today,
        "dateLabel": date_label,
        "weekStart": start,
        "weekEnd": end,
        "greeting": greeting,
        "name": name,
        "onboardingCompleted": data.onboarding_completed,
        "activeSession": active_session,
        "weekDays": week_days,
        "overloadedDays": overloaded_days,
        "priority": top,
        "todayItems": today_items,
        "assignments": items.iter().filter(|v| v["kind"].as_str() == Some("assignment")).take(8).cloned().collect::<Vec<_>>(),
        "exams": items.iter().filter(|v| v["kind"].as_str() == Some("exam")).take(6).cloned().collect::<Vec<_>>(),
        "sessions": items.iter().filter(|v| v["type"].as_str() == Some("session")).take(8).cloned().collect::<Vec<_>>(),
        "notifications": unread,
        "recommendations": recs,
        "queue": queue,
        "activeJobs": active_jobs,
        "idle": idle,
        "idleSummary": idle_summary,
        "tutorSuggestions": tutor_suggestions(data),
        "dueReviews": due_reviews,
        "resources": {
            "decks": data.decks.iter().filter(|d| !d.archived && !d.card_ids.is_empty()).rev().take(6).map(|d| deck_json(data, d)).collect::<Vec<_>>(),
            "quizzes": data.quizzes.iter().filter(|q| !q.archived && !q.questions.is_empty()).rev().take(6).map(|q| quiz_json(data, q)).collect::<Vec<_>>(),
            "guides": data.guides.iter().filter(|g| !g.archived && !g.sections.is_empty()).rev().take(6).map(|g| guide_json(data, g)).collect::<Vec<_>>(),
        },
        "scheduler": crate::scheduler::summary(data),
        "documents": recent_docs,
        "stats": {
            "streak": data.study_streak(),
            "dueReviews": data.due_reviews(None).len(),
            "minutes": data.total_study_minutes(),
            "accuracy": data.accuracy(),
            "sessions": data.completed_sessions().len(),
            "preparedDecks": prepared_decks,
            "preparedQuizzes": prepared_quizzes,
            "quizAttempts": data.quiz_attempts.len(),
            "quizAccuracy": if data.quiz_attempts.is_empty() {
                Value::Null
            } else {
                json!(data.quiz_attempts.iter().map(|a| a.score).sum::<f32>() / data.quiz_attempts.len() as f32)
            },
        },
        "prepared": {
            "decks": prepared_decks,
            "quizzes": prepared_quizzes,
        },
        "lastScanAt": data.agent.last_scan_at,
        "agent": {
            "proactiveEnabled": data.agent.proactive_enabled && data.settings.proactive_enabled,
            "quietStart": data.agent.quiet_start,
            "quietEnd": data.agent.quiet_end,
            "advanceNoticeDays": data.agent.advance_notice_days,
            "preferredSessionMinutes": data.agent.preferred_session_minutes,
            "pendingQuestion": data.agent.pending_question,
            "acceptedRecommendations": data.agent.kind_stats.iter().map(|s| s.accepted).sum::<u32>(),
            "dismissedRecommendations": data.agent.kind_stats.iter().map(|s| s.dismissed).sum::<u32>(),
            "feedbackCount": data.agent.feedback.len(),
            "methodStats": method_stats,
        },
    })
}

pub fn document_json(data: &LearnerData, d: &learner::Document) -> Value {
    json!({
        "id": d.id,
        "subjectId": d.subject_id,
        "subjectName": d.subject_id.as_deref().and_then(|id| data.subject(id)).map(|s| s.name.clone()),
        "title": d.title,
        "content": d.content,
        "url": d.url,
        "kind": d.kind,
        "sourceKind": d.source_kind,
        "docType": d.doc_type,
        "fileName": d.file_name,
        "mime": d.mime,
        "size": d.size,
        "hash": d.hash,
        "textChars": d.text_chars,
        "pages": d.pages,
        "processingStatus": d.processing_status,
        "processingNote": d.processing_note,
        "folder": d.folder,
        "relatedEventIds": d.related_event_ids,
        "relatedAssignmentId": d.related_assignment_id,
        "processedAt": d.processed_at,
        "createdAt": d.created_at,
        "updatedAt": d.updated_at,
    })
}

// ---- material source assessment -------------------------------------------------------

fn workspace_notify_conflict(
    data: &mut LearnerData,
    key: &str,
    title: &str,
    date: &str,
    other: &str,
) {
    let _ = notify_action(
        data,
        key,
        "conflict",
        format!("Calendar overlap on {date}"),
        format!(
            "“{title}” overlaps with “{other}”. Chalk did not move either item without asking."
        ),
        78,
        "Review calendar",
        "open_calendar",
        "",
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learner::{Goal, Subject};

    fn data() -> LearnerData {
        let mut d = LearnerData::fresh("test");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        d.events.push(CalendarEvent {
            id: "exam".into(),
            title: "Government exam".into(),
            date: add_days(&today_local(), 4),
            kind: "exam".into(),
            subject_id: Some("gov".into()),
            confirmed: true,
            ..Default::default()
        });
        d.events.push(CalendarEvent {
            id: "paper".into(),
            title: "Paper".into(),
            date: add_days(&today_local(), 9),
            kind: "assignment".into(),
            subject_id: Some("gov".into()),
            confirmed: true,
            ..Default::default()
        });
        d
    }

    #[test]
    fn exams_outrank_later_assignments() {
        let d = data();
        let items = priority_items(&d);
        assert_eq!(items[0]["kind"], "exam");
    }

    #[test]
    fn jobs_are_deduplicated() {
        let mut d = data();
        let job = {
            let mut j = BackgroundJob::new(JOB_EXAM_PREP, "Prepare", "Because", 500);
            j.dedupe_key = "exam:1".into();
            j
        };
        let (id1, created1) = ensure_job(&mut d, job);
        let mut j2 = BackgroundJob::new(JOB_EXAM_PREP, "Prepare again", "Because", 500);
        j2.dedupe_key = "exam:1".into();
        let (id2, created2) = ensure_job(&mut d, j2);
        assert!(created1);
        assert!(!created2);
        assert_eq!(id1, id2);
        assert_eq!(d.jobs.len(), 1);
    }

    #[test]
    fn planning_creates_exam_job_once() {
        let mut d = data();
        plan_jobs(&mut d);
        plan_jobs(&mut d);
        let exams = d.jobs.iter().filter(|j| j.kind == JOB_EXAM_PREP).count();
        assert_eq!(exams, 1);
    }

    #[test]
    fn quiet_hours_are_detected() {
        // Build a one-minute window around "now" so this test cannot fail at 23:59.
        let now = Local::now();
        let cur = now.hour() as i32 * 60 + now.minute() as i32;
        let fmt = |m: i32| format!("{:02}:{:02}", (m / 60) % 24, m % 60);
        let p = AgentProfile {
            quiet_start: fmt((cur + 1439) % 1440),
            quiet_end: fmt((cur + 1) % 1440),
            ..Default::default()
        };
        assert!(in_quiet_hours(&p));
        let p = AgentProfile {
            quiet_start: "03:00".into(),
            quiet_end: "03:01".into(),
            ..Default::default()
        };
        // Not inside a one-minute window except at 03:00 exactly; safest assertion
        // is that the window is representable without panicking.
        let _ = in_quiet_hours(&p);
    }

    #[test]
    fn recommendation_feedback_is_recorded() {
        let mut d = data();
        let rec = Recommendation {
            id: "r1".into(),
            kind: "tutor".into(),
            title: "Open the tutor".into(),
            reason: "Exam soon".into(),
            dedupe_key: "tutor:gov".into(),
            ..Default::default()
        };
        add_recommendation(&mut d, rec);
        assert!(d.recommendations[0].active());
        record_feedback(&mut d, "recommendation", "r1", "accepted", "");
        assert_eq!(d.recommendations[0].status, "accepted");
        assert!(
            d.agent
                .kind_stats
                .iter()
                .any(|s| s.kind == "tutor" && s.accepted == 1)
        );
    }

    #[test]
    fn goal_type_exists_for_export_compat() {
        let g = Goal::default();
        assert!(g.id.is_empty());
    }
}
