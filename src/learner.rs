//! Per-student persistent state: profile, subjects, conversations, memories,
//! review schedule, study sessions and calendar.
//!
//! This module is deliberately independent of any language model. Everything the
//! student owns lives in `data/learners/<username>.json`; swapping the model
//! provider cannot touch it.
//!
//! The four memory systems are kept distinct:
//!   * core     – durable personal facts, preferences, goals and commitments
//!   * subject  – course-specific knowledge, misconceptions and resources
//!   * episodic – important events, decisions and session outcomes
//!   * working  – the active tutor/thread, session, focus and open questions

use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use chrono::{Datelike, Duration, FixedOffset, Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::workspace::{
    AgentProfile, BackgroundJob, CanvasSnapshot, FlashcardDeck, Notification, Quiz, QuizAttempt,
    Recommendation, Subtask, TutorContextItem,
};

pub const DATA_VERSION: u32 = 1;
pub const GENERAL_THREAD: &str = "general";
/// The id of the Build thread: a fixed sub-thread that only Chalk Pro people have. It talks to the
/// Build agent for them instead of chatting about their life.
pub const BUILD_THREAD: &str = "build";
/// Chat scope for the Chalk Scheduler agent. It is not a class, so it never appears in
/// `subjects`; the thread key simply equals this id.
pub const SCHEDULER_THREAD: &str = "scheduler";

pub fn now() -> i64 {
    crate::store::now()
}

pub fn today_local() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

/// The person's clock, not the server's. Devices report their UTC offset with every request
/// (see `auth::client_tz_offset`); background work reuses the last value. The server often
/// runs in UTC on a host somewhere else, and "now" has to mean the person's now.
pub fn tz_offset(data: &LearnerData) -> FixedOffset {
    let minutes = data
        .settings
        .tz_offset_minutes
        .unwrap_or_else(|| Local::now().offset().local_minus_utc() / 60)
        .clamp(-14 * 60, 14 * 60);
    FixedOffset::east_opt(minutes * 60)
        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC offset is valid"))
}

pub fn local_now(data: &LearnerData) -> chrono::DateTime<FixedOffset> {
    Utc::now().with_timezone(&tz_offset(data))
}

pub fn today_for(data: &LearnerData) -> String {
    local_now(data).format("%Y-%m-%d").to_string()
}

pub fn new_id(prefix: &str) -> String {
    let mut raw = [0u8; 8];
    rand::fill(&mut raw);
    let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}_{hex}")
}

pub fn parse_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()
}

pub fn add_days(date: &str, days: i64) -> String {
    parse_date(date)
        .and_then(|d| d.checked_add_signed(Duration::days(days)))
        .unwrap_or_else(|| Local::now().date_naive())
        .format("%Y-%m-%d")
        .to_string()
}

pub fn days_between(a: &str, b: &str) -> i64 {
    match (parse_date(a), parse_date(b)) {
        (Some(a), Some(b)) => (b - a).num_days(),
        _ => 0,
    }
}

fn clamp01(v: f32) -> f32 {
    if v.is_nan() { 0.5 } else { v.clamp(0.0, 1.0) }
}

// ---- core types ------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Goal {
    pub id: String,
    pub text: String,
    /// academic, habit, personal
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub target_date: Option<String>,
    /// active, completed, paused
    #[serde(default = "default_active")]
    pub status: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub completed_at: Option<i64>,
    #[serde(default = "default_source_user")]
    pub source: String,
}

fn default_active() -> String {
    "active".into()
}
fn default_source_user() -> String {
    "user".into()
}
fn default_structure() -> String {
    "balanced".into()
}
fn default_session_minutes() -> i32 {
    25
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Hypothesis {
    pub id: String,
    pub area: String,
    pub statement: String,
    pub confidence: f32,
    /// hypothesis, supported, revised, retired
    pub status: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Hypothesis {
    pub fn new(area: &str, statement: impl Into<String>, confidence: f32, source: &str) -> Self {
        let t = now();
        Self {
            id: new_id("hyp"),
            area: area.into(),
            statement: statement.into(),
            confidence: clamp01(confidence),
            status: "hypothesis".into(),
            source: source.into(),
            evidence: Vec::new(),
            created_at: t,
            updated_at: t,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    #[serde(default)]
    pub preferred_name: String,
    #[serde(default)]
    pub grade_level: String,
    #[serde(default)]
    pub goals: Vec<Goal>,
    #[serde(default)]
    pub subjects_strength: Vec<String>,
    #[serde(default)]
    pub subjects_challenge: Vec<String>,
    #[serde(default)]
    pub study_habits: String,
    /// step-by-step, big-picture, examples, socratic, visual
    #[serde(default)]
    pub explanation_style: String,
    #[serde(default)]
    pub motivation: String,
    #[serde(default)]
    pub organization: String,
    /// structured, balanced, flexible
    #[serde(default = "default_structure")]
    pub structure: String,
    #[serde(default = "default_session_minutes")]
    pub session_minutes: i32,
    #[serde(default)]
    pub biggest_challenge: String,
    #[serde(default)]
    pub hypotheses: Vec<Hypothesis>,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Onboarding {
    #[serde(default)]
    pub preferred_name: String,
    #[serde(default)]
    pub grade_level: String,
    #[serde(default)]
    pub goals: String,
    #[serde(default)]
    pub subjects: String,
    #[serde(default)]
    pub strengths: String,
    #[serde(default)]
    pub challenges: String,
    #[serde(default)]
    pub study_habits: String,
    #[serde(default)]
    pub explanation_style: String,
    #[serde(default)]
    pub motivation: String,
    #[serde(default)]
    pub organization: String,
    #[serde(default)]
    pub structure: String,
    #[serde(default)]
    pub session_minutes: i32,
    #[serde(default)]
    pub biggest_challenge: String,
    #[serde(default)]
    pub calendar_permission: bool,
    #[serde(default)]
    pub completed_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Subject {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub emoji: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub goals: Vec<String>,
    #[serde(default)]
    pub tutor_notes: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Provenance {
    pub source: String,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    pub at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MemoryItem {
    pub id: String,
    /// preference, goal, commitment, person, academic, course, misconception,
    /// resource, progress, event, decision
    #[serde(default)]
    pub category: String,
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    pub confidence: f32,
    #[serde(default)]
    pub provenance: Vec<Provenance>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub evidence_count: u32,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub id: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub url: Option<String>,
    /// note or link
    #[serde(default)]
    pub kind: String,
    #[serde(default = "default_source_user")]
    pub source: String,
    pub created_at: i64,
    pub updated_at: i64,
    // ---- uploaded-file metadata (all optional for older notes) ----
    /// note, link, upload
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub stored_path: String,
    #[serde(default)]
    pub hash: String,
    /// syllabus, review_guide, assignment, slides, notes, worksheet, other
    #[serde(default)]
    pub doc_type: String,
    /// ready, pending, failed, skipped
    #[serde(default)]
    pub processing_status: String,
    #[serde(default)]
    pub processing_note: String,
    #[serde(default)]
    pub text_chars: usize,
    #[serde(default)]
    pub pages: i32,
    #[serde(default)]
    pub related_event_ids: Vec<String>,
    #[serde(default)]
    pub related_assignment_id: Option<String>,
    #[serde(default)]
    pub processed_at: Option<i64>,
    /// Stable reference for material imported from Canvas, e.g. `course:12:file:34`
    /// (empty for everything else). Re-importing updates the document it names.
    #[serde(default)]
    pub canvas_ref: String,
    /// Canvas' "last updated" marker for that item, so an unchanged item isn't fetched again.
    #[serde(default)]
    pub canvas_version: String,
    /// Virtual folder the student sees, e.g. `Government/Review guides` or `Inbox`.
    /// Chalk keeps this in sync with the class and document type after every upload.
    #[serde(default)]
    pub folder: String,
    /// When the organizer last checked this document (Unix seconds).
    #[serde(default)]
    pub organized_at: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Memories {
    #[serde(default)]
    pub core: Vec<MemoryItem>,
    #[serde(default)]
    pub subject: Vec<MemoryItem>,
    #[serde(default)]
    pub episodic: Vec<MemoryItem>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct WorkingMemory {
    #[serde(default)]
    pub current_thread: String,
    #[serde(default)]
    pub current_subject: Option<String>,
    #[serde(default)]
    pub active_session: Option<String>,
    #[serde(default)]
    pub focus: String,
    #[serde(default)]
    pub open_questions: Vec<String>,
    #[serde(default)]
    pub recent_topics: Vec<String>,
    #[serde(default)]
    pub updated_at: i64,
}

/// One picture attached to a user message. `data` is bare base64 (no `data:` prefix), so
/// the browser and the vision model can both rebuild the same URL from the stored message.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct StoredImage {
    pub mime: String,
    pub data: String,
    /// Optional original file name, shown in the UI only.
    #[serde(default)]
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub id: String,
    /// user or assistant
    pub role: String,
    pub content: String,
    pub at: i64,
    /// Pictures the person attached to this message. Only user messages carry these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<StoredImage>,
    #[serde(default)]
    pub stopped: bool,
    #[serde(default)]
    pub subject_id: Option<String>,
    /// True for a message Chalk started without the student asking.
    #[serde(default)]
    pub proactive: bool,
    #[serde(default)]
    pub context_key: Option<String>,
    /// What Chalk *did* for this reply, in order: tool steps, outcome cards and questions.
    /// Stored so a reloaded timeline looks like the live one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<serde_json::Value>,
    /// Ordered text + optional small-card segments. Old messages omit this and display
    /// `content` as before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<serde_json::Value>,
    /// The model's reasoning for this reply (capped), shown collapsed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub key: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    #[serde(default)]
    pub messages: Vec<StoredMessage>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub summary_upto: usize,
    /// Start of this thread's current model context window. The visible messages stay, but
    /// older turns are not sent. A topic switch moves this forward without touching the chat.
    #[serde(default)]
    pub context_started_at: i64,
    #[serde(default)]
    pub context_epoch: u32,
    /// Last user message in this thread, used for the two-hour idle reset.
    #[serde(default)]
    pub last_user_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

/// A named conversation alongside the main Chalk chat. Sub-threads keep their own visible
/// history, context window and memory file; the main thread stays one continuous story.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChatThread {
    pub id: String,
    #[serde(default)]
    pub title: String,
    /// What this thread is for, e.g. "Calculus tutoring, step by step".
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub emoji: String,
    /// mint, coral, lilac or sun.
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub archived: bool,
    /// Empty for an ordinary thread, `build` for the Build thread.
    #[serde(default)]
    pub kind: String,
    /// The Build thread's chosen project id. Empty until the person picks one.
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

/// One line inside a Today widget. The row vocabulary is deliberately tiny and declarative
/// so every client can render the same thing without executing generated code.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TodayWidgetRow {
    /// check, bullet, agenda, stat, link, progress, note, heading, action, divider
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub progress: f32,
    /// Prompt sent to Chalk when the row is tapped.
    #[serde(default)]
    pub action: String,
    /// The thing this row stands for (calendar event, task, memory entry), so a client can open it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// event, task, memory or focus. Empty for rows that are only text.
    #[serde(default, rename = "ref", skip_serializing_if = "String::is_empty")]
    pub ref_kind: String,
    /// For a memory row: where Chalk learned it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub learned: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TodayWidget {
    pub id: String,
    /// agenda, focus, tasks, note, stat, links, idea, routine
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    /// mint, coral, lilac or sun.
    #[serde(default)]
    pub accent: String,
    /// wide, tall or small. Clients may adapt this to the screen.
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub rows: Vec<TodayWidgetRow>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TodayView {
    /// The local day this view is for (YYYY-MM-DD).
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub generated_at: i64,
    #[serde(default)]
    pub ready_at: i64,
    #[serde(default)]
    pub notified_at: i64,
    #[serde(default)]
    pub attempted_at: i64,
    /// generating, ready, failed
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub widgets: Vec<TodayWidget>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FeedItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub topic: String,
    /// article, read, idea, memory, calendar
    #[serde(default)]
    pub kind: String,
    /// mint, coral, lilac or sun.
    #[serde(default)]
    pub accent: String,
    /// Why Chalk picked it, in one short line.
    #[serde(default)]
    pub why: String,
    /// Optional prompt sent to Chalk when the card is about the person's own data.
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub created_at: i64,
    /// When the publisher put the story out (unix seconds); 0 when unknown.
    #[serde(default)]
    pub published_at: i64,
    /// A small thumbnail (https) for the card, or empty.
    #[serde(default)]
    pub image: String,
    /// The person's thumb on this story: `up`, `down` or empty.
    #[serde(default)]
    pub vote: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FeedState {
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub generated_at: i64,
    /// ready, refreshing, failed
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub items: Vec<FeedItem>,
    /// Which generator made this feed. Feeds from before `FEED_VERSION` are rebuilt.
    #[serde(default)]
    pub version: u32,
    /// A short line for the header, such as why the feed is a general mix.
    #[serde(default)]
    pub note: String,
}

/// A story the person reacted to, kept as a short note so the next feed can lean toward or away
/// from it. Titles are public headlines, never anything from private memory.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TasteNote {
    pub title: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub at: i64,
}

/// What the thumbs up and down have taught Chalk about the person's feed. Small by design: a few
/// scores and the last handful of reactions, so it costs almost nothing to put in a prompt.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FeedTaste {
    /// Topic name (lower case) to a score. Up votes raise it, down votes lower it, and every
    /// refresh pulls all scores a little toward zero so old reactions fade.
    #[serde(default)]
    pub topic_scores: HashMap<String, f32>,
    /// Publisher to a score, same idea.
    #[serde(default)]
    pub source_scores: HashMap<String, f32>,
    #[serde(default)]
    pub liked: Vec<TasteNote>,
    #[serde(default)]
    pub disliked: Vec<TasteNote>,
    /// Topics Chalk picked up from what the person liked, beyond the ones they typed in.
    #[serde(default)]
    pub learned_topics: Vec<String>,
    /// Hashes of stories already shown recently, so a refresh brings something new.
    #[serde(default)]
    pub seen: Vec<String>,
    /// When the person last asked for a refresh by hand (unix seconds).
    #[serde(default)]
    pub manual_refresh_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReviewGrade {
    pub at: i64,
    /// again, hard, good, easy
    pub grade: String,
    #[serde(default)]
    pub correct: bool,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReviewItem {
    pub id: String,
    pub subject_id: String,
    pub topic: String,
    pub question: String,
    pub answer: String,
    /// YYYY-MM-DD, local
    pub due: String,
    #[serde(default)]
    pub interval_days: i32,
    #[serde(default)]
    pub ease: f32,
    #[serde(default)]
    pub repetitions: i32,
    #[serde(default)]
    pub lapses: i32,
    #[serde(default)]
    pub last_reviewed: Option<i64>,
    #[serde(default)]
    pub history: Vec<ReviewGrade>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub archived: bool,
    pub created_at: i64,
    pub updated_at: i64,
    // ---- prepared-material linkage ----
    #[serde(default)]
    pub deck_id: Option<String>,
    #[serde(default)]
    pub explanation: String,
    #[serde(default)]
    pub source_document_id: Option<String>,
    #[serde(default)]
    pub source_title: String,
    #[serde(default)]
    pub source_excerpt: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlanStep {
    pub id: String,
    /// retrieval, practice, explanation, calibration, break, diagnostic
    pub kind: String,
    pub title: String,
    pub description: String,
    pub minutes: i32,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub technique: String,
    #[serde(default)]
    pub review_item_id: Option<String>,
    #[serde(default)]
    pub done: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    pub id: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub question: String,
    pub correct: bool,
    #[serde(default)]
    pub confidence: f32,
    #[serde(default)]
    pub note: String,
    pub at: i64,
    #[serde(default)]
    pub source: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Reflection {
    #[serde(default)]
    pub went_well: String,
    #[serde(default)]
    pub was_hard: String,
    #[serde(default)]
    pub strategy_used: String,
    #[serde(default)]
    pub confidence_after: f32,
    #[serde(default)]
    pub note: String,
    pub at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct StudySession {
    pub id: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub covered_topics: Vec<String>,
    pub planned_minutes: i32,
    /// YYYY-MM-DD
    #[serde(default)]
    pub scheduled_date: Option<String>,
    /// HH:MM local
    #[serde(default)]
    pub scheduled_time: Option<String>,
    /// scheduled, active, paused, completed, cancelled
    pub status: String,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub accumulated_secs: i64,
    #[serde(default)]
    pub last_resumed_at: Option<i64>,
    #[serde(default)]
    pub completed_at: Option<i64>,
    #[serde(default)]
    pub questions_answered: u32,
    #[serde(default)]
    pub questions_correct: u32,
    #[serde(default)]
    pub confidence_before: Option<f32>,
    #[serde(default)]
    pub confidence_after: Option<f32>,
    #[serde(default)]
    pub plan: Vec<PlanStep>,
    #[serde(default)]
    pub attempts: Vec<Attempt>,
    #[serde(default)]
    pub reflection: Option<Reflection>,
    #[serde(default)]
    pub summary: String,
    /// user or ai
    #[serde(default = "default_source_user")]
    pub created_by: String,
    #[serde(default)]
    pub source_review_ids: Vec<String>,
    /// The exam or assignment this session was prepared for, when applicable.
    #[serde(default)]
    pub event_id: Option<String>,
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CalendarEvent {
    pub id: String,
    pub title: String,
    /// YYYY-MM-DD local
    pub date: String,
    /// HH:MM local; empty for an all-day item
    #[serde(default)]
    pub start_time: Option<String>,
    #[serde(default)]
    pub end_time: Option<String>,
    /// assignment, exam, study, commitment, other
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    #[serde(default)]
    pub notes: String,
    /// user, ai, canvas, session
    #[serde(default = "default_source_user")]
    pub source: String,
    /// Who most recently changed this event (ai edits keep the original source).
    #[serde(default)]
    pub updated_by: Option<String>,
    /// false = inferred date that the student has not confirmed
    #[serde(default)]
    pub confirmed: bool,
    /// none, daily, weekly, weekdays
    #[serde(default = "default_none")]
    pub recurrence: String,
    #[serde(default)]
    pub recurrence_until: Option<String>,
    #[serde(default)]
    pub reminder_minutes: Option<i32>,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub external_id: Option<String>,
    #[serde(default)]
    pub subtasks: Vec<Subtask>,
    #[serde(default)]
    pub document_ids: Vec<String>,
    /// Free-text place: address, meeting link, room, phone number.
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_none() -> String {
    "none".into()
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CalendarProposal {
    pub id: String,
    /// create, update, delete
    pub action: String,
    #[serde(default)]
    pub event_id: Option<String>,
    /// Full draft for create/update.
    #[serde(default)]
    pub event: Option<CalendarEvent>,
    pub reason: String,
    /// pending, approved, declined, failed
    #[serde(default = "default_pending")]
    pub status: String,
    pub created_at: i64,
    #[serde(default)]
    pub resolved_at: Option<i64>,
    #[serde(default)]
    pub result: String,
}

fn default_pending() -> String {
    "pending".into()
}

/// A follow-up Chalk has scheduled for itself. This is deliberately separate from
/// calendar items: it is internal work (check on something, remind the person, repeat a
/// routine), not an appointment the person needs to see on their calendar.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTask {
    pub id: String,
    /// The note Chalk leaves for itself, e.g. "Ask how the dentist appointment went".
    pub prompt: String,
    /// Unix timestamp of the next run.
    pub at: i64,
    /// none, daily, weekly, monthly, weekdays
    #[serde(default = "default_none")]
    pub recurrence: String,
    /// When true, a useful result may be delivered as a message. Internal checks stay quiet.
    #[serde(default = "crate::workspace::default_true")]
    pub notify: bool,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_run_at: i64,
    #[serde(default)]
    pub runs: u64,
    /// user or heartbeat
    #[serde(default)]
    pub source: String,
    /// Empty/"followup" for the normal model follow-up, "browser" for a Playwright sub-agent.
    #[serde(default)]
    pub kind: String,
    /// Optional first page for a scheduled browser task.
    #[serde(default)]
    pub start_url: String,
    /// Optional domain allowlist for a scheduled browser task.
    #[serde(default)]
    pub allowed_domains: Vec<String>,
}

/// A completed or failed browser sub-agent run, kept for history and export.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRun {
    pub id: String,
    pub instruction: String,
    #[serde(default)]
    pub start_url: String,
    /// running, done, failed, cancelled
    pub status: String,
    #[serde(default)]
    pub report: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub steps: Vec<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub finished_at: i64,
    /// chat, scheduled or ui
    #[serde(default)]
    pub source: String,
}

/// Next fire time for a repeating internal follow-up. Returns `None` for one-shot tasks.
pub fn next_occurrence(ts: i64, recurrence: &str) -> Option<i64> {
    use chrono::{DateTime, Datelike, Duration, Local, TimeZone};

    let dt: DateTime<Local> = Local.timestamp_opt(ts, 0).single()?;
    match recurrence {
        "daily" => Some((dt + Duration::days(1)).timestamp()),
        "weekly" => Some((dt + Duration::days(7)).timestamp()),
        "weekdays" => {
            let mut next = dt + Duration::days(1);
            while matches!(next.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun) {
                next += Duration::days(1);
            }
            Some(next.timestamp())
        }
        "monthly" => {
            let date = dt.date_naive();
            let (year, month) = if date.month() == 12 {
                (date.year() + 1, 1)
            } else {
                (date.year(), date.month() + 1)
            };
            let day = date.day().min(days_in_month(year, month));
            let next_date = NaiveDate::from_ymd_opt(year, month, day)?;
            Local
                .from_local_datetime(&next_date.and_time(dt.time()))
                .single()
                .map(|d| d.timestamp())
        }
        _ => None,
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 30,
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Milestone {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
    #[serde(default)]
    pub confetti: bool,
    pub earned_at: i64,
}

/// Small, inspectable state for the life-assistant loop: when the model last woke,
/// when the conversation context was last cleared, and how the optional calendar
/// feed is doing. Nothing here is model-generated prose except the short result line.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LifeState {
    /// Start of the current model context window. Messages older than this are still in the
    /// visible thread, but they are no longer sent to the model.
    #[serde(default)]
    pub context_started_at: i64,
    /// Last user message, used for the two-hour inactivity reset.
    #[serde(default)]
    pub last_user_at: i64,
    #[serde(default)]
    pub context_epoch: u32,
    #[serde(default)]
    pub heartbeat_last_at: i64,
    #[serde(default)]
    pub heartbeat_next_at: i64,
    #[serde(default)]
    pub heartbeat_last_result: String,
    #[serde(default)]
    pub heartbeat_last_action: String,
    #[serde(default)]
    pub heartbeat_wakes: u64,
    #[serde(default)]
    pub heartbeat_actions: u64,
    /// A check the model asked itself to run at a specific time (`schedule_next_check`).
    /// The heartbeat stays asleep until then unless new messages or a due calendar item
    /// wake it sooner. `0` = nothing scheduled.
    #[serde(default)]
    pub heartbeat_next_check_at: i64,
    #[serde(default)]
    pub heartbeat_next_check_reason: String,
    /// Consecutive heartbeat wakes that found nothing to do. Drives the idle backoff:
    /// the base interval doubles per idle wake, capped at two hours.
    #[serde(default)]
    pub heartbeat_idle_streak: u32,
    /// Pause proactive messages and heartbeat delivery until this timestamp.
    #[serde(default)]
    pub pause_until: i64,
    /// Optional ICS subscription (Google/Apple/Outlook secret iCal address).
    #[serde(default)]
    pub calendar_feed_url: String,
    #[serde(default)]
    pub calendar_feed_last_sync: i64,
    #[serde(default)]
    pub calendar_feed_status: String,
    /// One-time migration so the life assistant can write to the calendar by default.
    #[serde(default)]
    pub calendar_write_migrated: bool,
}

impl Default for LifeState {
    fn default() -> Self {
        Self {
            context_started_at: now(),
            last_user_at: 0,
            context_epoch: 0,
            heartbeat_last_at: 0,
            heartbeat_next_at: 0,
            heartbeat_last_result: String::new(),
            heartbeat_last_action: String::new(),
            heartbeat_wakes: 0,
            heartbeat_actions: 0,
            heartbeat_next_check_at: 0,
            heartbeat_next_check_reason: String::new(),
            heartbeat_idle_streak: 0,
            pause_until: 0,
            calendar_feed_url: String::new(),
            calendar_feed_last_sync: 0,
            calendar_feed_status: String::new(),
            calendar_write_migrated: false,
        }
    }
}

fn default_heartbeat_minutes() -> i64 {
    15
}

fn default_concise() -> String {
    "concise".into()
}
fn default_week_start() -> i32 {
    0
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default)]
    pub ai_calendar_write: bool,
    #[serde(default)]
    pub celebrations: bool,
    /// concise, balanced, detailed
    #[serde(default = "default_concise")]
    pub tutor_style: String,
    /// 0 = Sunday, 1 = Monday
    #[serde(default = "default_week_start")]
    pub week_start: i32,
    #[serde(default)]
    pub reminders_enabled: bool,
    /// Chalk may start a conversation when it has something genuinely useful.
    #[serde(default = "crate::workspace::default_true")]
    pub proactive_enabled: bool,
    #[serde(default = "crate::workspace::default_quiet_start")]
    pub quiet_start: String,
    #[serde(default = "crate::workspace::default_quiet_end")]
    pub quiet_end: String,
    /// The model this student chats with. Empty = the server default.
    #[serde(default)]
    pub model: String,
    /// Let Chalk wake on its own every few minutes and check for things to do.
    #[serde(default = "crate::workspace::default_true")]
    pub heartbeat_enabled: bool,
    /// Minutes between automatic checks (5–120).
    #[serde(default = "default_heartbeat_minutes")]
    pub heartbeat_minutes: i64,
    /// Topics the person wants in their feed. Empty means Chalk uses a calm general mix.
    #[serde(default)]
    pub interests: Vec<String>,
    /// Prepare a Today view during quiet hours and show it as the app's home.
    #[serde(default = "crate::workspace::default_true")]
    pub today_enabled: bool,
    /// Include an interest feed in every client.
    #[serde(default = "crate::workspace::default_true")]
    pub feed_enabled: bool,
    /// Let Chalk add small, token-cheap visual cards to replies.
    #[serde(default = "crate::workspace::default_true")]
    pub adaptive_ui: bool,
    /// Send one phone notification when the Today view is ready.
    #[serde(default = "crate::workspace::default_true")]
    pub today_notify: bool,
    /// Minutes east of UTC, as reported by the person's device. `None` means the server's
    /// own clock before a client has checked in.
    #[serde(default)]
    pub tz_offset_minutes: Option<i32>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ai_calendar_write: true,
            celebrations: true,
            tutor_style: default_concise(),
            week_start: 0,
            reminders_enabled: false,
            proactive_enabled: true,
            quiet_start: crate::workspace::default_quiet_start(),
            quiet_end: crate::workspace::default_quiet_end(),
            model: String::new(),
            heartbeat_enabled: true,
            heartbeat_minutes: default_heartbeat_minutes(),
            interests: Vec::new(),
            today_enabled: true,
            feed_enabled: true,
            adaptive_ui: true,
            today_notify: true,
            tz_offset_minutes: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct LearnerData {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub profile: Profile,
    #[serde(default)]
    pub onboarding: Option<Onboarding>,
    #[serde(default)]
    pub onboarding_completed: bool,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub subjects: Vec<Subject>,
    #[serde(default)]
    pub threads: HashMap<String, Thread>,
    /// Named sub-threads beside the main conversation. The main thread is implicit.
    #[serde(default)]
    pub chat_threads: Vec<ChatThread>,
    /// Chalk-made briefing for today, prepared during quiet hours.
    #[serde(default)]
    pub today: TodayView,
    /// The next day's briefing, prepared during quiet hours without hiding today's view.
    /// It is promoted into `today` when the local date turns over.
    #[serde(default)]
    pub today_next: TodayView,
    /// Personalised interest feed.
    #[serde(default)]
    pub feed: FeedState,
    /// What the person's thumbs on the feed have taught Chalk.
    #[serde(default)]
    pub feed_taste: FeedTaste,
    #[serde(default)]
    pub memories: Memories,
    #[serde(default)]
    pub documents: Vec<Document>,
    #[serde(default)]
    pub working: WorkingMemory,
    #[serde(default)]
    pub review_items: Vec<ReviewItem>,
    #[serde(default)]
    pub sessions: Vec<StudySession>,
    #[serde(default)]
    pub events: Vec<CalendarEvent>,
    #[serde(default)]
    pub proposals: Vec<CalendarProposal>,
    /// Internal follow-ups the assistant scheduled for itself.
    #[serde(default)]
    pub scheduled_tasks: Vec<ScheduledTask>,
    /// Finished browser sub-agent runs, newest last.
    #[serde(default)]
    pub browser_runs: Vec<BrowserRun>,
    #[serde(default)]
    pub milestones: Vec<Milestone>,
    // ---- proactive workspace ----
    #[serde(default)]
    pub jobs: Vec<BackgroundJob>,
    #[serde(default)]
    pub notifications: Vec<Notification>,
    #[serde(default)]
    pub recommendations: Vec<Recommendation>,
    #[serde(default)]
    pub tutor_context: Vec<TutorContextItem>,
    #[serde(default)]
    pub decks: Vec<FlashcardDeck>,
    #[serde(default)]
    pub quizzes: Vec<Quiz>,
    #[serde(default)]
    pub quiz_attempts: Vec<QuizAttempt>,
    /// Guided study pages generated from the student's material. Each section carries
    /// its own checks, so a guide stays interactive even if the final quiz is archived.
    #[serde(default)]
    pub guides: Vec<crate::workspace::StudyGuide>,
    /// In-progress chat quizzes (one question at a time). Completed runs are kept as history.
    #[serde(default)]
    pub quiz_runs: Vec<crate::workspace::QuizRun>,
    /// Chalk Scheduler's school-life state: availability, exam plans and pre-scheduled check-ins.
    #[serde(default)]
    pub scheduler: crate::scheduler::SchedulerState,
    #[serde(default)]
    pub agent: AgentProfile,
    #[serde(default)]
    pub canvas_snapshot: Vec<CanvasSnapshot>,
    /// Life-assistant runtime state: context window, heartbeat, calendar feed.
    #[serde(default)]
    pub life: LifeState,
    /// The running focus block and the finished ones.
    #[serde(default)]
    pub focus: crate::focus::FocusState,
    /// What the person chose as Today's one thing, until it is done or they let it go.
    #[serde(default)]
    pub one_thing: Option<crate::today_live::OnePin>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_version() -> u32 {
    DATA_VERSION
}

impl LearnerData {
    pub fn fresh(username: &str) -> Self {
        let t = now();
        let mut data = Self {
            version: DATA_VERSION,
            username: username.to_string(),
            settings: Settings::default(),
            created_at: t,
            updated_at: t,
            ..Default::default()
        };
        data.ensure_main_thread();
        data
    }

    pub fn subject(&self, id: &str) -> Option<&Subject> {
        self.subjects.iter().find(|s| s.id == id)
    }

    pub fn active_subjects(&self) -> Vec<&Subject> {
        let mut v: Vec<&Subject> = self.subjects.iter().filter(|s| !s.archived).collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        v
    }

    pub fn thread_key(subject_id: Option<&str>) -> String {
        match subject_id {
            Some(SCHEDULER_THREAD) => SCHEDULER_THREAD.to_string(),
            Some(id) if !id.is_empty() && id != GENERAL_THREAD => format!("subject:{id}"),
            _ => GENERAL_THREAD.to_string(),
        }
    }

    pub fn thread_mut(&mut self, subject_id: Option<&str>) -> &mut Thread {
        let key = Self::thread_key(subject_id);
        let subject = subject_id
            .filter(|id| !id.is_empty() && *id != GENERAL_THREAD && *id != SCHEDULER_THREAD)
            .map(str::to_string);
        let t = now();
        self.threads.entry(key.clone()).or_insert_with(|| Thread {
            key,
            subject_id: subject,
            updated_at: t,
            ..Default::default()
        })
    }

    pub fn thread(&self, subject_id: Option<&str>) -> Option<&Thread> {
        self.threads.get(&Self::thread_key(subject_id))
    }

    /// The storage key for a chat thread id (`general`, `th_…`). Empty or `general`
    /// always means the main conversation; this is the only thread selector the life UI uses.
    pub fn chat_thread_key(thread_id: &str) -> String {
        let id = thread_id.trim();
        if id.is_empty() || id == GENERAL_THREAD {
            GENERAL_THREAD.to_string()
        } else {
            format!("thread:{id}")
        }
    }

    /// Pull a plain thread id out of a storage key. Main is always `general`.
    pub fn chat_thread_id(key: &str) -> String {
        if key == GENERAL_THREAD {
            GENERAL_THREAD.to_string()
        } else {
            key.strip_prefix("thread:").unwrap_or(key).to_string()
        }
    }

    pub fn chat_thread(&self, id: &str) -> Option<&ChatThread> {
        let id = Self::chat_thread_id(id.trim());
        if id.is_empty() || id == GENERAL_THREAD {
            return None;
        }
        self.chat_threads.iter().find(|t| t.id == id)
    }

    pub fn chat_thread_mut(&mut self, id: &str) -> Option<&mut ChatThread> {
        let id = Self::chat_thread_id(id.trim());
        self.chat_threads.iter_mut().find(|t| t.id == id)
    }

    pub fn thread_for_chat(&self, id: &str) -> Option<&Thread> {
        self.threads.get(&Self::chat_thread_key(id))
    }

    pub fn thread_for_chat_mut(&mut self, id: &str) -> &mut Thread {
        let key = Self::chat_thread_key(id);
        let t = now();
        self.threads.entry(key.clone()).or_insert_with(|| Thread {
            key,
            context_started_at: t,
            updated_at: t,
            ..Default::default()
        })
    }

    /// The main thread always exists on first use and keeps the context clock in
    /// `life.context_started_at` for backwards compatibility.
    pub fn ensure_main_thread(&mut self) {
        let t = now();
        if self.life.context_started_at == 0 {
            self.life.context_started_at = t;
        }
        let started = self.life.context_started_at;
        self.threads
            .entry(GENERAL_THREAD.to_string())
            .or_insert_with(|| Thread {
                key: GENERAL_THREAD.to_string(),
                context_started_at: started,
                updated_at: t,
                ..Default::default()
            });
    }

    /// Resolve a requested thread id, rejecting unknown sub-threads instead of silently
    /// dumping their message into the main chat.
    pub fn resolve_chat_thread(&self, requested: Option<&str>) -> Result<String, String> {
        let id = requested.unwrap_or("").trim();
        if id.is_empty() || id == GENERAL_THREAD {
            return Ok(GENERAL_THREAD.to_string());
        }
        let id = Self::chat_thread_id(id);
        if self.chat_thread(&id).is_some_and(|t| !t.archived) {
            Ok(id)
        } else {
            Err("That thread no longer exists. Choose another one.".to_string())
        }
    }

    pub fn add_chat_thread(
        &mut self,
        title: &str,
        purpose: &str,
        emoji: &str,
        color: &str,
    ) -> ChatThread {
        let t = now();
        let thread = ChatThread {
            id: new_id("th"),
            title: title.trim().chars().take(60).collect(),
            purpose: purpose.trim().chars().take(500).collect(),
            emoji: emoji.trim().chars().take(4).collect(),
            color: match color.trim() {
                "coral" | "lilac" | "sun" | "mint" => color.trim().to_string(),
                _ => "mint".to_string(),
            },
            archived: false,
            kind: String::new(),
            project: String::new(),
            created_at: t,
            updated_at: t,
        };
        self.chat_threads.push(thread.clone());
        let key = Self::chat_thread_key(&thread.id);
        self.threads.insert(
            key.clone(),
            Thread {
                key,
                context_started_at: t,
                updated_at: t,
                ..Default::default()
            },
        );
        thread
    }

    /// The Build thread for someone on Chalk Pro. Created on first use and never archived.
    pub fn ensure_build_thread(&mut self) -> &mut ChatThread {
        if !self.chat_threads.iter().any(|t| t.id == BUILD_THREAD) {
            let t = now();
            self.chat_threads.push(ChatThread {
                id: BUILD_THREAD.to_string(),
                title: "Build".to_string(),
                purpose: String::new(),
                emoji: String::new(),
                color: "lilac".to_string(),
                archived: false,
                kind: "build".to_string(),
                project: String::new(),
                created_at: t,
                updated_at: t,
            });
            let key = Self::chat_thread_key(BUILD_THREAD);
            self.threads.entry(key.clone()).or_insert_with(|| Thread {
                key,
                context_started_at: t,
                updated_at: t,
                ..Default::default()
            });
        }
        let thread = self
            .chat_threads
            .iter_mut()
            .find(|t| t.id == BUILD_THREAD)
            .expect("build thread was just ensured");
        thread.archived = false;
        thread.kind = "build".to_string();
        thread
    }

    pub fn add_subject(&mut self, name: &str, description: &str) -> Subject {
        let palette = [
            "#2f6fed", "#7c5cff", "#0f9d8a", "#d9822b", "#d6457a", "#5b8c2a",
        ];
        let s = Subject {
            id: new_id("subj"),
            name: name.trim().to_string(),
            description: description.trim().to_string(),
            emoji: subject_emoji(name),
            color: palette[self.subjects.len() % palette.len()].to_string(),
            goals: Vec::new(),
            tutor_notes: String::new(),
            archived: false,
            created_at: now(),
        };
        self.subjects.push(s.clone());
        s
    }

    pub fn add_memory(&mut self, system: &str, mut item: MemoryItem) -> (String, bool) {
        item.confidence = clamp01(item.confidence);
        item.text = item.text.trim().to_string();
        item.title = if item.title.trim().is_empty() {
            title_from_text(&item.text)
        } else {
            item.title.trim().to_string()
        };
        if item.provenance.is_empty() {
            item.provenance.push(Provenance {
                source: if item.provenance.is_empty() {
                    "user".into()
                } else {
                    "user".into()
                },
                reference: None,
                note: None,
                at: now(),
            });
        }
        if item.created_at == 0 {
            item.created_at = now();
        }
        item.updated_at = now();
        if item.id.is_empty() {
            item.id = new_id("mem");
        }
        item.evidence_count = item.evidence_count.max(1);

        let list = match system {
            "subject" => &mut self.memories.subject,
            "episodic" => &mut self.memories.episodic,
            _ => &mut self.memories.core,
        };

        // Deduplicate by meaning, not by exact string. Episodic events are kept
        // separate unless they are near-identical.
        let threshold = if system == "episodic" { 0.86 } else { 0.72 };
        if let Some(existing) = list.iter_mut().find(|e| {
            !e.archived
                && e.subject_id == item.subject_id
                && normalized(&e.text) == normalized(&item.text)
                || (!e.archived
                    && e.subject_id == item.subject_id
                    && e.category == item.category
                    && similarity(&e.text, &item.text) >= threshold)
        }) {
            // Keep the more informative wording, raise confidence toward the
            // strongest evidence, and retain every source.
            if item.text.chars().count() > existing.text.chars().count() + 8 {
                existing.text = item.text.clone();
            }
            existing.confidence =
                clamp01((existing.confidence.max(item.confidence) + 0.04).min(1.0));
            existing.evidence_count += 1;
            existing.updated_at = now();
            existing.provenance.extend(item.provenance);
            if existing.provenance.len() > 20 {
                let keep = existing.provenance.len() - 20;
                existing.provenance.drain(0..keep);
            }
            if !item.tags.is_empty() {
                for tag in item.tags {
                    if !existing.tags.contains(&tag) {
                        existing.tags.push(tag);
                    }
                }
            }
            return (existing.id.clone(), true);
        }
        let id = item.id.clone();
        list.push(item);
        (id, false)
    }

    pub fn find_memory(&self, id: &str) -> Option<(&str, &MemoryItem)> {
        for (system, list) in [
            ("core", &self.memories.core),
            ("subject", &self.memories.subject),
            ("episodic", &self.memories.episodic),
        ] {
            if let Some(m) = list.iter().find(|m| m.id == id) {
                return Some((system, m));
            }
        }
        None
    }

    pub fn find_memory_mut(&mut self, id: &str) -> Option<(&str, &mut MemoryItem)> {
        if let Some(i) = self.memories.core.iter().position(|m| m.id == id) {
            return Some(("core", &mut self.memories.core[i]));
        }
        if let Some(i) = self.memories.subject.iter().position(|m| m.id == id) {
            return Some(("subject", &mut self.memories.subject[i]));
        }
        if let Some(i) = self.memories.episodic.iter().position(|m| m.id == id) {
            return Some(("episodic", &mut self.memories.episodic[i]));
        }
        None
    }

    pub fn remove_memory(&mut self, id: &str) -> bool {
        for list in [
            &mut self.memories.core,
            &mut self.memories.subject,
            &mut self.memories.episodic,
        ] {
            if let Some(i) = list.iter().position(|m| m.id == id) {
                list.remove(i);
                return true;
            }
        }
        false
    }

    pub fn due_reviews(&self, subject_id: Option<&str>) -> Vec<&ReviewItem> {
        let today = today_local();
        let mut v: Vec<&ReviewItem> = self
            .review_items
            .iter()
            .filter(|r| {
                !r.archived
                    && r.due.as_str() <= today.as_str()
                    && subject_id.is_none_or(|id| r.subject_id == id)
            })
            .collect();
        v.sort_by(|a, b| a.due.cmp(&b.due).then_with(|| a.topic.cmp(&b.topic)));
        v
    }

    pub fn subject_mastery(&self, subject_id: &str) -> f32 {
        let cards: Vec<&ReviewItem> = self
            .review_items
            .iter()
            .filter(|r| r.subject_id == subject_id && !r.archived)
            .collect();
        if cards.is_empty() {
            // No cards yet: lean on observed session accuracy if there is any.
            let mut answered = 0u32;
            let mut correct = 0u32;
            for s in self
                .sessions
                .iter()
                .filter(|s| s.status == "completed" && s.subject_id.as_deref() == Some(subject_id))
            {
                answered += s.questions_answered;
                correct += s.questions_correct;
            }
            return if answered == 0 {
                0.0
            } else {
                correct as f32 / answered as f32
            };
        }
        let mut total = 0.0;
        let mut observed = 0.0;
        for r in &cards {
            if r.history.is_empty() && r.repetitions == 0 {
                // A freshly generated card is not evidence of mastery.
                continue;
            }
            let stability = (r.interval_days.max(1) as f32 / 30.0).min(1.0);
            let success = if r.history.is_empty() {
                0.5
            } else {
                let good = r
                    .history
                    .iter()
                    .filter(|h| matches!(h.grade.as_str(), "good" | "easy"))
                    .count() as f32;
                good / r.history.len() as f32
            };
            total += (0.45 * stability + 0.55 * success).clamp(0.0, 1.0);
            observed += 1.0;
        }
        if observed == 0.0 {
            0.0
        } else {
            (total / observed).min(0.98)
        }
    }

    pub fn completed_sessions(&self) -> Vec<&StudySession> {
        let mut v: Vec<&StudySession> = self
            .sessions
            .iter()
            .filter(|s| s.status == "completed")
            .collect();
        v.sort_by_key(|s| s.completed_at.unwrap_or(0));
        v
    }

    pub fn study_streak(&self) -> u32 {
        let mut days: Vec<String> = self
            .completed_sessions()
            .iter()
            .filter_map(|s| s.completed_at)
            .map(|t| {
                chrono::DateTime::from_timestamp(t, 0)
                    .map(|d| d.with_timezone(&Local).format("%Y-%m-%d").to_string())
                    .unwrap_or_default()
            })
            .filter(|s| !s.is_empty())
            .collect();
        days.sort();
        days.dedup();
        if days.is_empty() {
            return 0;
        }
        let today = today_local();
        let yesterday = add_days(&today, -1);
        let last = days.last().cloned().unwrap_or_default();
        if last != today && last != yesterday {
            return 0;
        }
        let mut streak = 1;
        let mut cursor = parse_date(&last).unwrap();
        let set: std::collections::HashSet<String> = days.into_iter().collect();
        loop {
            cursor = cursor - Duration::days(1);
            let key = cursor.format("%Y-%m-%d").to_string();
            if set.contains(&key) {
                streak += 1;
            } else {
                break;
            }
        }
        streak
    }

    pub fn total_study_minutes(&self) -> i64 {
        self.completed_sessions()
            .iter()
            .map(|s| session_seconds(s) / 60)
            .sum()
    }

    pub fn accuracy(&self) -> Option<f32> {
        let answered: u32 = self
            .completed_sessions()
            .iter()
            .map(|s| s.questions_answered)
            .sum();
        if answered == 0 {
            return None;
        }
        let correct: u32 = self
            .completed_sessions()
            .iter()
            .map(|s| s.questions_correct)
            .sum();
        Some(correct as f32 / answered as f32)
    }

    /// A lightweight, deterministic capture of durable preferences and struggles
    /// expressed in the current user message. The model can also call the memory
    /// tools for richer facts; this keeps adaptation working even if it doesn't.
    pub fn capture_explicit_memory(
        &mut self,
        message: &str,
        subject_id: Option<&str>,
        source_ref: &str,
    ) {
        let lower = message.to_lowercase();
        let triggers = [
            ("i prefer", "preference"),
            ("i always want", "preference"),
            ("i want you to", "preference"),
            ("from now on", "preference"),
            ("i like", "preference"),
            ("i don't like", "preference"),
            ("i hate", "preference"),
            ("i struggle", "academic"),
            ("i'm struggling", "academic"),
            ("i am struggling", "academic"),
            ("i don't understand", "misconception"),
            ("i dont understand", "misconception"),
            ("i need to", "commitment"),
            ("my goal", "goal"),
            ("remember that", "academic"),
            ("please remember", "academic"),
            ("i have a test", "event"),
            ("i have an exam", "event"),
        ];
        let Some((_, category)) = triggers
            .iter()
            .find(|(t, _)| lower.contains(*t) || lower.contains(&t.replace('’', "'")))
        else {
            return;
        };
        if message.len() < 12 || message.len() > 700 {
            return;
        }
        let mut text = clean_user_text(message, 500);
        for prefix in [
            "please remember that ",
            "remember that ",
            "please remember ",
            "remember ",
        ] {
            if text.to_lowercase().starts_with(prefix) {
                text = text[prefix.len()..].trim().to_string();
                break;
            }
        }
        if text.is_empty() {
            return;
        }
        let item = MemoryItem {
            id: new_id("mem"),
            category: category.to_string(),
            title: title_from_text(&text),
            text,
            subject_id: if *category == "misconception" || *category == "academic" {
                subject_id.map(str::to_string)
            } else {
                subject_id.map(str::to_string)
            },
            confidence: if source_ref.starts_with("chat") {
                0.58
            } else {
                0.6
            },
            provenance: vec![Provenance {
                source: "conversation".into(),
                reference: Some(source_ref.to_string()),
                note: Some("explicit statement in chat".into()),
                at: now(),
            }],
            tags: vec![category.to_string()],
            ..Default::default()
        };
        let system = if *category == "misconception" || *category == "academic" {
            "subject"
        } else {
            "core"
        };
        self.add_memory(system, item);
    }

    pub fn update_working(&mut self, subject_id: Option<&str>, topic_hint: &str) {
        self.working.current_thread = Self::thread_key(subject_id);
        self.working.current_subject = subject_id.map(str::to_string);
        self.working.updated_at = now();
        if !topic_hint.is_empty() {
            let topic = title_from_text(topic_hint);
            self.working.recent_topics.retain(|t| t != &topic);
            self.working.recent_topics.insert(0, topic);
            self.working.recent_topics.truncate(8);
        }
    }

    pub fn goal(&self, id: &str) -> Option<&Goal> {
        self.profile.goals.iter().find(|g| g.id == id)
    }

    pub fn upcoming_events(&self, days: i64) -> Vec<CalendarEvent> {
        let today = today_local();
        let until = add_days(&today, days);
        let mut out = Vec::new();
        for e in &self.events {
            for date in expand_dates(e, &today, &until) {
                let mut occ = e.clone();
                occ.date = date;
                out.push(occ);
            }
        }
        out.sort_by(|a, b| {
            a.date
                .cmp(&b.date)
                .then_with(|| a.start_time.cmp(&b.start_time))
        });
        out
    }

    pub fn session(&self, id: &str) -> Option<&StudySession> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn session_mut(&mut self, id: &str) -> Option<&mut StudySession> {
        self.sessions.iter_mut().find(|s| s.id == id)
    }
}

pub fn session_seconds(s: &StudySession) -> i64 {
    let live = s.last_resumed_at.map(|t| now() - t).unwrap_or(0).max(0);
    s.accumulated_secs + live
}

fn subject_emoji(name: &str) -> String {
    let n = name.to_lowercase();
    let e = if n.contains("math")
        || n.contains("calc")
        || n.contains("algebra")
        || n.contains("stat")
    {
        "∑"
    } else if n.contains("phys") {
        "⚛"
    } else if n.contains("chem") {
        "⚗"
    } else if n.contains("bio") {
        "🧬"
    } else if n.contains("comp") || n.contains("code") || n.contains("program") {
        "⌘"
    } else if n.contains("hist") {
        "🏛"
    } else if n.contains("english") || n.contains("liter") || n.contains("writ") {
        "✎"
    } else if n.contains("span")
        || n.contains("french")
        || n.contains("latin")
        || n.contains("lang")
    {
        "🌍"
    } else if n.contains("econ") || n.contains("business") {
        "📈"
    } else if n.contains("art") || n.contains("music") {
        "♪"
    } else {
        "◆"
    };
    e.to_string()
}

pub fn title_from_text(text: &str) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= 56 {
        return clean.trim_end_matches(['.', ',', '!']).to_string();
    }
    let mut s: String = clean.chars().take(53).collect();
    s.push('…');
    s
}

fn clean_user_text(text: &str, max: usize) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max {
        clean
    } else {
        let mut s: String = clean.chars().take(max.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

// ---- retrieval -------------------------------------------------------------------------

fn stopword(w: &str) -> bool {
    matches!(
        w,
        "the"
            | "and"
            | "for"
            | "that"
            | "this"
            | "with"
            | "have"
            | "has"
            | "was"
            | "were"
            | "are"
            | "you"
            | "your"
            | "but"
            | "not"
            | "from"
            | "they"
            | "them"
            | "what"
            | "when"
            | "where"
            | "how"
            | "why"
            | "can"
            | "could"
            | "would"
            | "should"
            | "about"
            | "into"
            | "than"
            | "then"
            | "there"
            | "their"
            | "its"
            | "it's"
            | "i'm"
            | "im"
            | "a"
            | "an"
            | "to"
            | "of"
            | "in"
            | "on"
            | "at"
            | "is"
            | "it"
            | "my"
            | "me"
            | "we"
    )
}

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 1 && !stopword(w))
        .map(str::to_string)
        .collect()
}

fn normalized(text: &str) -> String {
    let mut t = tokens(text);
    t.sort();
    t.join(" ")
}

pub fn similarity(a: &str, b: &str) -> f32 {
    let na = normalized(a);
    let nb = normalized(b);
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    if na.contains(&nb) || nb.contains(&na) {
        let ratio = na.len().min(nb.len()) as f32 / na.len().max(nb.len()) as f32;
        if ratio > 0.72 {
            return 0.78 + 0.2 * ratio;
        }
    }
    let ta: std::collections::HashSet<&str> = na.split(' ').collect();
    let tb: std::collections::HashSet<&str> = nb.split(' ').collect();
    let inter = ta.intersection(&tb).count() as f32;
    let union = ta.union(&tb).count() as f32;
    if union == 0.0 { 0.0 } else { inter / union }
}

/// Lexical retrieval over all four memory spaces. This is intentionally
/// local and model-independent; it keeps the prompt small while still pulling
/// older relevant facts back into context.
#[allow(dead_code)]
pub fn retrieve_memories<'a>(
    data: &'a LearnerData,
    query: &str,
    subject_id: Option<&str>,
    limit_core: usize,
    limit_subject: usize,
    limit_episodic: usize,
) -> (
    Vec<&'a MemoryItem>,
    Vec<&'a MemoryItem>,
    Vec<&'a MemoryItem>,
) {
    let q: std::collections::HashSet<String> = tokens(query).into_iter().collect();
    let score = |m: &MemoryItem| -> f32 {
        let mt: std::collections::HashSet<String> =
            tokens(&format!("{} {} {}", m.title, m.text, m.tags.join(" ")))
                .into_iter()
                .collect();
        let overlap = q.intersection(&mt).count() as f32;
        let base = overlap * 1.7 + m.confidence * 0.8;
        let pin = if m.pinned { 2.5 } else { 0.0 };
        let recency = {
            let age_days = ((now() - m.updated_at).max(0) as f32) / 86_400.0;
            (1.0 / (1.0 + age_days / 45.0)) * 0.4
        };
        base + pin + recency
    };
    let mut core: Vec<&MemoryItem> = data.memories.core.iter().filter(|m| !m.archived).collect();
    let mut subject: Vec<&MemoryItem> = data
        .memories
        .subject
        .iter()
        .filter(|m| !m.archived && subject_id.is_none_or(|id| m.subject_id.as_deref() == Some(id)))
        .collect();
    let mut episodic: Vec<&MemoryItem> = data
        .memories
        .episodic
        .iter()
        .filter(|m| !m.archived && subject_id.is_none_or(|id| m.subject_id.as_deref() == Some(id)))
        .collect();
    core.sort_by(|a, b| {
        score(b)
            .partial_cmp(&score(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    subject.sort_by(|a, b| {
        score(b)
            .partial_cmp(&score(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    episodic.sort_by(|a, b| {
        score(b)
            .partial_cmp(&score(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    core.truncate(limit_core);
    subject.truncate(limit_subject);
    episodic.truncate(limit_episodic);
    (core, subject, episodic)
}

#[allow(dead_code)]
pub fn memory_line(m: &MemoryItem) -> String {
    let conf = (m.confidence * 100.0).round() as i32;
    let source = m
        .provenance
        .last()
        .map(|p| p.source.as_str())
        .unwrap_or("unknown");
    format!("- [{}% · {}] {} — {}", conf, source, m.title, m.text)
}

// ---- calendar expansion ----------------------------------------------------------------

pub fn expand_dates(event: &CalendarEvent, from: &str, to: &str) -> Vec<String> {
    let Some(start) = parse_date(&event.date) else {
        return Vec::new();
    };
    let Some(from) = parse_date(from) else {
        return Vec::new();
    };
    let Some(to) = parse_date(to) else {
        return Vec::new();
    };
    let until = event.recurrence_until.as_deref().and_then(parse_date);
    let mut out = Vec::new();
    // Jump into the requested window for long-running recurring events. Starting
    // at the original date would hit the safety guard before reaching today.
    let recurring = !matches!(event.recurrence.as_str(), "" | "none");
    let mut d = if recurring { start.max(from) } else { start };
    let mut guard = 0;
    while d <= to && guard < 800 {
        guard += 1;
        if d >= from && until.is_none_or(|u| d <= u) {
            let keep = match event.recurrence.as_str() {
                "daily" => true,
                "weekly" => d.weekday() == start.weekday(),
                "monthly" => d.day() == start.day(),
                "weekdays" => matches!(
                    d.weekday(),
                    chrono::Weekday::Mon
                        | chrono::Weekday::Tue
                        | chrono::Weekday::Wed
                        | chrono::Weekday::Thu
                        | chrono::Weekday::Fri
                ),
                _ => d == start,
            };
            if keep {
                out.push(d.format("%Y-%m-%d").to_string());
            }
        }
        if event.recurrence == "none" || event.recurrence.is_empty() {
            break;
        }
        d += Duration::days(1);
    }
    out
}

fn minutes_of(hhmm: &str) -> Option<i32> {
    let (h, m) = hhmm.split_once(':')?;
    let h: i32 = h.trim().parse().ok()?;
    let m: i32 = m.trim().parse().ok()?;
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    Some(h * 60 + m)
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Conflict {
    pub event_id: String,
    pub title: String,
    pub date: String,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
}

/// Returns real overlaps between the given draft and existing events, expanding
/// recurring events inside a 14-month window around the draft date.
pub fn conflicts_for(
    data: &LearnerData,
    draft: &CalendarEvent,
    ignore_id: Option<&str>,
) -> Vec<Conflict> {
    let Some(d) = parse_date(&draft.date) else {
        return Vec::new();
    };
    let from = (d - Duration::days(62)).format("%Y-%m-%d").to_string();
    let to = (d + Duration::days(400)).format("%Y-%m-%d").to_string();
    let mut out = Vec::new();
    let Some(ds) = draft.start_time.as_deref().and_then(minutes_of) else {
        return out;
    };
    let de = draft
        .end_time
        .as_deref()
        .and_then(minutes_of)
        .unwrap_or(ds + 60);
    for e in &data.events {
        if Some(e.id.as_str()) == ignore_id {
            continue;
        }
        let Some(es) = e.start_time.as_deref().and_then(minutes_of) else {
            continue;
        };
        let ee = e
            .end_time
            .as_deref()
            .and_then(minutes_of)
            .unwrap_or(es + 60);
        for date in expand_dates(e, &from, &to) {
            if date != draft.date {
                continue;
            }
            if ds < ee && es < de {
                out.push(Conflict {
                    event_id: e.id.clone(),
                    title: e.title.clone(),
                    date,
                    start_time: e.start_time.clone(),
                    end_time: e.end_time.clone(),
                });
                break;
            }
        }
    }
    // Scheduled study sessions occupy calendar time too.
    for s in &data.sessions {
        if !matches!(s.status.as_str(), "scheduled" | "active" | "paused") {
            continue;
        }
        if s.scheduled_date.as_deref() != Some(draft.date.as_str()) {
            continue;
        }
        let Some(st) = s.scheduled_time.as_deref().and_then(minutes_of) else {
            continue;
        };
        let en = st + s.planned_minutes.max(5);
        if ds < en && st < de {
            out.push(Conflict {
                event_id: s.id.clone(),
                title: format!("Study session: {}", s.title),
                date: draft.date.clone(),
                start_time: s.scheduled_time.clone(),
                end_time: None,
            });
        }
    }
    out
}

// ---- store -----------------------------------------------------------------------------

/// One JSON file per student. Writes are atomic, permissions are 0600, and a
/// per-user lock makes read-modify-write operations safe across concurrent
/// requests (chat, calendar, study timer).
pub struct LearnerStore {
    dir: PathBuf,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl LearnerStore {
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        Ok(Self {
            dir,
            locks: Mutex::new(HashMap::new()),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Existing learner files. The worker uses this so background work does not
    /// depend on a browser session.
    pub fn list_users(&self) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                out.push(stem.to_string());
            }
        }
        out.sort();
        Ok(out)
    }

    /// Directory for a student's original uploaded files.
    pub fn files_dir(&self, username: &str) -> PathBuf {
        let safe: String = username
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        self.dir.join("files").join(safe)
    }

    /// The long-term memory file the model sees in every new context window.
    pub fn memory_path(&self, username: &str) -> PathBuf {
        let safe: String = username
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        self.dir.join("memory").join(format!("{safe}.md"))
    }

    pub fn read_memory(&self, username: &str) -> io::Result<String> {
        match fs::read_to_string(self.memory_path(username)) {
            Ok(text) => Ok(text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e),
        }
    }

    /// Memory for a sub-thread. Kept beside the main file, never merged into it, so a
    /// focused thread can remember its own facts without leaking into the main context.
    pub fn scoped_memory_path(&self, username: &str, scope: &str) -> PathBuf {
        let base = self.memory_path(username);
        let scope: String = scope
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(80)
            .collect();
        if scope.is_empty() || scope == GENERAL_THREAD {
            return base;
        }
        base.with_file_name(format!(
            "{}.{}.md",
            base.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("memory"),
            scope
        ))
    }

    pub fn read_scoped_memory(&self, username: &str, scope: &str) -> io::Result<String> {
        match fs::read_to_string(self.scoped_memory_path(username, scope)) {
            Ok(text) => Ok(text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e),
        }
    }

    pub fn write_scoped_memory(
        &self,
        username: &str,
        scope: &str,
        content: &str,
    ) -> io::Result<()> {
        let path = self.scoped_memory_path(username, scope);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let tmp = path.with_extension("md.tmp");
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, &path)
    }

    pub fn write_memory(&self, username: &str, content: &str) -> io::Result<()> {
        let path = self.memory_path(username);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let tmp = path.with_extension("md.tmp");
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, &path)
    }

    fn path(&self, username: &str) -> PathBuf {
        // Usernames are already validated to ASCII alphanumerics + underscore.
        let safe: String = username
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        self.dir.join(format!("{safe}.json"))
    }

    fn lock_for(&self, username: &str) -> Arc<Mutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(username.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn load_file(&self, username: &str) -> io::Result<LearnerData> {
        let path = self.path(username);
        match fs::read_to_string(&path) {
            Ok(text) if !text.trim().is_empty() => {
                let mut data: LearnerData = serde_json::from_str(&text).map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{} is not valid JSON ({e}); fix or move it", path.display()),
                    )
                })?;
                // The account is the source of truth for the file path; this
                // also keeps imported/renamed learner files from writing back
                // into another student's file.
                data.username = username.to_string();
                data.ensure_main_thread();
                Ok(data)
            }
            Ok(_) => Ok(LearnerData::fresh(username)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(LearnerData::fresh(username)),
            Err(e) => Err(e),
        }
    }

    fn persist(&self, data: &mut LearnerData) -> io::Result<()> {
        data.updated_at = now();
        let path = self.path(&data.username);
        let json = serde_json::to_vec_pretty(data).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        fs::rename(&tmp, &path)
    }

    pub fn read<T>(&self, username: &str, f: impl FnOnce(&LearnerData) -> T) -> io::Result<T> {
        let lock = self.lock_for(username);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let data = self.load_file(username)?;
        Ok(f(&data))
    }

    /// Runs a read-modify-write under the student's lock. Closure errors are
    /// human-readable strings (shown to the user / model); storage I/O errors are
    /// converted to the same form so no partial state is ever written.
    pub fn update<T>(
        &self,
        username: &str,
        f: impl FnOnce(&mut LearnerData) -> Result<T, String>,
    ) -> Result<T, String> {
        let lock = self.lock_for(username);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self
            .load_file(username)
            .map_err(|e| format!("storage: {e}"))?;
        let out = f(&mut data)?;
        self.persist(&mut data)
            .map_err(|e| format!("storage: {e}"))?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem(text: &str, category: &str) -> MemoryItem {
        MemoryItem {
            id: new_id("mem"),
            category: category.into(),
            title: title_from_text(text),
            text: text.into(),
            confidence: 0.6,
            ..Default::default()
        }
    }

    #[test]
    fn repeating_followups_advance_their_next_run() {
        let t = 1_000_000;
        assert_eq!(next_occurrence(t, "daily"), Some(t + 86_400));
        assert_eq!(next_occurrence(t, "weekly"), Some(t + 7 * 86_400));
        assert_eq!(next_occurrence(t, "none"), None);
    }

    #[test]
    fn captures_how_the_student_wants_to_be_taught() {
        let mut d = LearnerData::fresh("trig");
        d.capture_explicit_memory(
            "I always want you to explain first, then quiz me",
            None,
            "chat:test",
        );
        assert!(d.memories.core.iter().any(|m| {
            m.category == "preference" && m.text.to_lowercase().contains("explain first")
        }));
    }

    #[test]
    fn dedupes_near_duplicate_memories() {
        let mut d = LearnerData::fresh("trig");
        let (_, merged) = d.add_memory(
            "core",
            mem("Prefers step-by-step worked examples in math", "preference"),
        );
        assert!(!merged);
        let (_, merged) = d.add_memory(
            "core",
            mem("Prefers step by step worked examples in math", "preference"),
        );
        assert!(merged);
        assert_eq!(d.memories.core.len(), 1);
        assert_eq!(d.memories.core[0].evidence_count, 2);
        assert!(d.memories.core[0].confidence > 0.6);
    }

    #[test]
    fn keeps_unrelated_memories_separate() {
        let mut d = LearnerData::fresh("trig");
        d.add_memory(
            "core",
            mem(
                "Wants to finish the biology lab report by Friday",
                "commitment",
            ),
        );
        d.add_memory(
            "core",
            mem("Dislikes being interrupted while studying", "preference"),
        );
        assert_eq!(d.memories.core.len(), 2);
    }

    #[test]
    fn thread_keys_are_distinct() {
        assert_eq!(LearnerData::thread_key(None), "general");
        assert_eq!(LearnerData::thread_key(Some("subj_1")), "subject:subj_1");
        assert_eq!(LearnerData::thread_key(Some("general")), "general");
    }

    #[test]
    fn expands_recurrence() {
        let e = CalendarEvent {
            id: "e".into(),
            title: "Practice".into(),
            date: "2026-01-05".into(), // Monday
            recurrence: "weekdays".into(),
            recurrence_until: Some("2026-01-09".into()),
            ..Default::default()
        };
        assert_eq!(
            expand_dates(&e, "2026-01-01", "2026-01-12"),
            vec![
                "2026-01-05",
                "2026-01-06",
                "2026-01-07",
                "2026-01-08",
                "2026-01-09"
            ]
        );
        let w = CalendarEvent {
            recurrence: "weekly".into(),
            recurrence_until: None,
            ..e
        };
        assert_eq!(expand_dates(&w, "2026-01-01", "2026-01-19").len(), 3);
        // A daily event that began years ago must still expand into this month.
        let old = CalendarEvent {
            id: "old".into(),
            title: "Practice".into(),
            date: "2020-01-01".into(),
            recurrence: "daily".into(),
            ..Default::default()
        };
        assert_eq!(expand_dates(&old, "2026-11-29", "2026-12-01").len(), 3);
    }

    #[test]
    fn detects_overlap() {
        let mut d = LearnerData::fresh("trig");
        d.events.push(CalendarEvent {
            id: "a".into(),
            title: "Lecture".into(),
            date: "2026-02-02".into(),
            start_time: Some("10:00".into()),
            end_time: Some("11:00".into()),
            ..Default::default()
        });
        let draft = CalendarEvent {
            id: "b".into(),
            title: "Study".into(),
            date: "2026-02-02".into(),
            start_time: Some("10:30".into()),
            end_time: Some("11:30".into()),
            ..Default::default()
        };
        assert_eq!(conflicts_for(&d, &draft, None).len(), 1);
        let after = CalendarEvent {
            start_time: Some("11:00".into()),
            end_time: Some("12:00".into()),
            ..draft
        };
        assert!(conflicts_for(&d, &after, None).is_empty());
    }

    #[test]
    fn detects_study_session_overlap() {
        let mut d = LearnerData::fresh("trig");
        d.sessions.push(StudySession {
            id: "sess".into(),
            title: "Physics practice".into(),
            status: "scheduled".into(),
            scheduled_date: Some("2026-02-02".into()),
            scheduled_time: Some("16:00".into()),
            planned_minutes: 30,
            created_at: now(),
            updated_at: now(),
            ..Default::default()
        });
        let draft = CalendarEvent {
            id: "new".into(),
            title: "Exam prep".into(),
            date: "2026-02-02".into(),
            start_time: Some("16:15".into()),
            end_time: Some("17:00".into()),
            ..Default::default()
        };
        let conflicts = conflicts_for(&d, &draft, None);
        assert_eq!(conflicts.len(), 1);
        assert!(conflicts[0].title.contains("Physics practice"));
    }

    #[test]
    fn schedules_and_scores_reviews() {
        let mut d = LearnerData::fresh("trig");
        d.subjects.push(Subject {
            id: "s".into(),
            name: "Math".into(),
            ..Default::default()
        });
        let r = ReviewItem {
            id: "r".into(),
            subject_id: "s".into(),
            topic: "Derivatives".into(),
            question: "d/dx x^2?".into(),
            answer: "2x".into(),
            due: today_local(),
            interval_days: 1,
            ease: 2.5,
            repetitions: 1,
            source: "user".into(),
            created_at: now(),
            updated_at: now(),
            ..Default::default()
        };
        d.review_items.push(r);
        assert_eq!(d.due_reviews(Some("s")).len(), 1);
        d.review_items[0].due = add_days(&today_local(), 2);
        assert!(d.due_reviews(Some("s")).is_empty());
    }
}
