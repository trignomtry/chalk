//! Focus blocks: a timed stretch of work on one thing, owned by the server so the Mac, the
//! phone and the browser all see the same running timer.
//!
//! A block can be tied to a task, an event or a goal. Steps come from the task's subtasks, and
//! ticking a step ticks the subtask, so progress made in a block is progress on the task.
//! Elapsed time is derived from timestamps (nothing ticks on the server).

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as AxumPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState, auth, json_error,
    learner::{LearnerData, new_id, now, today_local},
    unauthorized,
};

pub const DEFAULT_MINUTES: i32 = 25;
pub const MIN_MINUTES: i32 = 5;
pub const MAX_MINUTES: i32 = 180;
const HISTORY_LIMIT: usize = 60;
/// A forgotten running block stops counting this long after its planned end.
const OVERTIME_CAP_SECS: i64 = 3600;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FocusStep {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    /// The calendar subtask this step mirrors.
    #[serde(default)]
    pub subtask_id: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FocusBlock {
    pub id: String,
    pub title: String,
    /// task, event, goal or free.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub source_id: String,
    pub planned_minutes: i32,
    /// active, paused, completed or cancelled.
    pub status: String,
    pub started_at: i64,
    #[serde(default)]
    pub accumulated_secs: i64,
    /// Set while the clock is running.
    #[serde(default)]
    pub last_resumed_at: Option<i64>,
    #[serde(default)]
    pub completed_at: Option<i64>,
    #[serde(default)]
    pub steps: Vec<FocusStep>,
    #[serde(default)]
    pub note: String,
    /// Local day it started (YYYY-MM-DD).
    #[serde(default)]
    pub date: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FocusState {
    #[serde(default)]
    pub active: Option<FocusBlock>,
    /// Finished blocks, newest last.
    #[serde(default)]
    pub history: Vec<FocusBlock>,
}

impl FocusBlock {
    fn planned_secs(&self) -> i64 {
        self.planned_minutes as i64 * 60
    }

    pub fn running(&self) -> bool {
        self.status == "active" && self.last_resumed_at.is_some()
    }

    pub fn elapsed_secs(&self, at: i64) -> i64 {
        let live = self.last_resumed_at.map(|r| (at - r).max(0)).unwrap_or(0);
        (self.accumulated_secs + live).min(self.planned_secs() + OVERTIME_CAP_SECS)
    }

    pub fn remaining_secs(&self, at: i64) -> i64 {
        self.planned_secs() - self.elapsed_secs(at)
    }

    /// Steps done over steps, else time used over time planned.
    pub fn progress(&self, at: i64) -> f32 {
        if !self.steps.is_empty() {
            let done = self.steps.iter().filter(|s| s.done).count();
            return done as f32 / self.steps.len() as f32;
        }
        (self.elapsed_secs(at) as f32 / self.planned_secs().max(1) as f32).clamp(0.0, 1.0)
    }

    pub fn to_json(&self, at: i64) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(o) = v.as_object_mut() {
            o.insert("running".into(), json!(self.running()));
            o.insert("elapsedSecs".into(), json!(self.elapsed_secs(at)));
            o.insert("remainingSecs".into(), json!(self.remaining_secs(at)));
            o.insert("progress".into(), json!(self.progress(at)));
            o.insert("stepsDone".into(), json!(self.steps.iter().filter(|s| s.done).count()));
            o.insert("stepsTotal".into(), json!(self.steps.len()));
        }
        v
    }

    fn pause_clock(&mut self, at: i64) {
        if let Some(r) = self.last_resumed_at.take() {
            self.accumulated_secs += (at - r).max(0);
        }
    }
}

impl FocusState {
    /// `(minutes, blocks)` focused on the given local day, the running block included.
    pub fn today(&self, day: &str, at: i64) -> (i64, usize) {
        let mut secs = 0;
        let mut blocks = 0;
        for b in self.history.iter().filter(|b| b.date == day && b.status == "completed") {
            secs += b.elapsed_secs(at);
            blocks += 1;
        }
        if let Some(a) = self.active.as_ref().filter(|a| a.date == day) {
            secs += a.elapsed_secs(at);
            blocks += 1;
        }
        (secs / 60, blocks)
    }

    /// Minutes spent today on one task, event or goal.
    pub fn minutes_on(&self, day: &str, source_id: &str, at: i64) -> i64 {
        let all = self.history.iter().chain(self.active.iter());
        all.filter(|b| b.date == day && !source_id.is_empty() && b.source_id == source_id && b.status != "cancelled")
            .map(|b| b.elapsed_secs(at))
            .sum::<i64>()
            / 60
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StartInput {
    pub title: Option<String>,
    /// task, event, goal or free.
    pub source: Option<String>,
    pub source_id: Option<String>,
    pub minutes: Option<i32>,
    pub steps: Option<Vec<String>>,
}

#[derive(Debug)]
pub enum FocusError {
    Busy(Box<FocusBlock>),
    Invalid(String),
    Missing,
}

fn clamp_minutes(m: i32) -> i32 {
    m.clamp(MIN_MINUTES, MAX_MINUTES)
}

pub fn start(data: &mut LearnerData, input: StartInput, at: i64) -> Result<FocusBlock, FocusError> {
    if let Some(active) = &data.focus.active {
        return Err(FocusError::Busy(Box::new(active.clone())));
    }
    let source = input.source.clone().unwrap_or_default();
    let source_id = input.source_id.clone().unwrap_or_default();
    let mut title = input.title.clone().unwrap_or_default().trim().to_string();
    let mut steps: Vec<FocusStep> = Vec::new();
    let kind = match source.as_str() {
        "task" | "event" if !source_id.is_empty() => {
            let ev = data
                .events
                .iter()
                .find(|e| e.id == source_id)
                .ok_or(FocusError::Missing)?;
            if title.is_empty() {
                title = ev.title.clone();
            }
            for s in ev.subtasks.iter().filter(|s| !s.done).take(8) {
                steps.push(FocusStep {
                    id: new_id("fs"),
                    text: s.text.clone(),
                    done: false,
                    subtask_id: Some(s.id.clone()),
                });
            }
            source.clone()
        }
        "goal" if !source_id.is_empty() => {
            let g = data.goal(&source_id).ok_or(FocusError::Missing)?;
            if title.is_empty() {
                title = g.text.clone();
            }
            "goal".to_string()
        }
        _ => "free".to_string(),
    };
    if title.is_empty() {
        return Err(FocusError::Invalid("Name what you are focusing on.".into()));
    }
    if let Some(custom) = &input.steps {
        steps = custom
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .take(8)
            .map(|t| FocusStep { id: new_id("fs"), text: t.chars().take(160).collect(), done: false, subtask_id: None })
            .collect();
    }
    let block = FocusBlock {
        id: new_id("fb"),
        title: title.chars().take(160).collect(),
        source: kind,
        source_id: if source_id.is_empty() { String::new() } else { source_id },
        planned_minutes: clamp_minutes(input.minutes.unwrap_or(DEFAULT_MINUTES)),
        status: "active".into(),
        started_at: at,
        accumulated_secs: 0,
        last_resumed_at: Some(at),
        completed_at: None,
        steps,
        note: String::new(),
        date: today_local(),
    };
    data.focus.active = Some(block.clone());
    Ok(block)
}

fn active_mut<'a>(data: &'a mut LearnerData, id: &str) -> Result<&'a mut FocusBlock, FocusError> {
    data.focus.active.as_mut().filter(|b| b.id == id).ok_or(FocusError::Missing)
}

pub fn pause(data: &mut LearnerData, id: &str, at: i64) -> Result<FocusBlock, FocusError> {
    let b = active_mut(data, id)?;
    b.pause_clock(at);
    Ok(b.clone())
}

pub fn resume(data: &mut LearnerData, id: &str, at: i64) -> Result<FocusBlock, FocusError> {
    let b = active_mut(data, id)?;
    if b.last_resumed_at.is_none() {
        b.last_resumed_at = Some(at);
    }
    Ok(b.clone())
}

fn archive(data: &mut LearnerData, mut block: FocusBlock, status: &str, at: i64) -> FocusBlock {
    block.pause_clock(at);
    block.status = status.into();
    block.completed_at = Some(at);
    data.focus.active = None;
    data.focus.history.push(block.clone());
    let extra = data.focus.history.len().saturating_sub(HISTORY_LIMIT);
    data.focus.history.drain(..extra);
    block
}

pub fn complete(data: &mut LearnerData, id: &str, complete_task: bool, at: i64) -> Result<FocusBlock, FocusError> {
    active_mut(data, id)?;
    let block = data.focus.active.take().ok_or(FocusError::Missing)?;
    let (source, source_id) = (block.source.clone(), block.source_id.clone());
    let done = archive(data, block, "completed", at);
    if complete_task && matches!(source.as_str(), "task" | "event") {
        if let Some(ev) = data.events.iter_mut().find(|e| e.id == source_id) {
            ev.completed = true;
            ev.updated_at = at;
        }
    }
    if complete_task && source == "goal" {
        if let Some(g) = data.profile.goals.iter_mut().find(|g| g.id == source_id) {
            g.status = "completed".into();
            g.completed_at = Some(at);
        }
        if data.one_thing.as_ref().is_some_and(|p| p.id == source_id) {
            data.one_thing = None;
        }
    }
    Ok(done)
}

pub fn cancel(data: &mut LearnerData, id: &str, at: i64) -> Result<FocusBlock, FocusError> {
    active_mut(data, id)?;
    let block = data.focus.active.take().ok_or(FocusError::Missing)?;
    Ok(archive(data, block, "cancelled", at))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PatchInput {
    /// Change the plan by this many minutes (negative shortens).
    pub add_minutes: Option<i32>,
    /// Set the plan to exactly this many minutes.
    pub planned_minutes: Option<i32>,
    pub note: Option<String>,
    pub add_step: Option<String>,
    pub toggle_step: Option<String>,
}

pub fn patch(data: &mut LearnerData, id: &str, p: PatchInput, at: i64) -> Result<FocusBlock, FocusError> {
    // Resolve the mirrored subtask before borrowing the block.
    let mut mirror: Option<(String, String, bool)> = None;
    {
        let b = active_mut(data, id)?;
        if let Some(m) = p.planned_minutes {
            b.planned_minutes = clamp_minutes(m);
        }
        if let Some(m) = p.add_minutes {
            b.planned_minutes = clamp_minutes(b.planned_minutes + m);
        }
        // Never plan less than what is already used.
        let used_min = (b.elapsed_secs(at) / 60) as i32 + 1;
        if b.planned_minutes < used_min {
            b.planned_minutes = clamp_minutes(used_min);
        }
        if let Some(n) = &p.note {
            b.note = n.chars().take(600).collect();
        }
        if let Some(t) = p.add_step.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            if b.steps.len() >= 12 {
                return Err(FocusError::Invalid("That is plenty of steps for one block.".into()));
            }
            b.steps.push(FocusStep { id: new_id("fs"), text: t.chars().take(160).collect(), done: false, subtask_id: None });
        }
        if let Some(step_id) = &p.toggle_step {
            let step = b.steps.iter_mut().find(|s| &s.id == step_id).ok_or(FocusError::Missing)?;
            step.done = !step.done;
            if let Some(sub) = &step.subtask_id {
                mirror = Some((b.source_id.clone(), sub.clone(), step.done));
            }
        }
    }
    if let Some((event_id, sub_id, done)) = mirror {
        if let Some(ev) = data.events.iter_mut().find(|e| e.id == event_id) {
            if let Some(s) = ev.subtasks.iter_mut().find(|s| s.id == sub_id) {
                s.done = done;
                ev.updated_at = at;
            }
        }
    }
    Ok(data.focus.active.clone().ok_or(FocusError::Missing)?)
}

// ---- HTTP ------------------------------------------------------------------------------

fn summary(data: &LearnerData, at: i64) -> Value {
    let day = today_local();
    let (minutes, blocks) = data.focus.today(&day, at);
    json!({
        "active": data.focus.active.as_ref().map(|b| b.to_json(at)),
        "todayMinutes": minutes,
        "blocksToday": blocks,
        "serverNow": at,
    })
}

fn reply(r: Result<FocusBlock, FocusError>, data: &LearnerData, at: i64, status: StatusCode) -> Response {
    match r {
        Ok(_) => (status, Json(summary(data, at))).into_response(),
        Err(FocusError::Busy(b)) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "A focus block is already running.", "code": "focus_active", "active": b.to_json(at) })),
        )
            .into_response(),
        Err(FocusError::Invalid(m)) => json_error(StatusCode::BAD_REQUEST, m),
        Err(FocusError::Missing) => json_error(StatusCode::NOT_FOUND, "No running focus block with that id."),
    }
}

/// Run one change under the person's lock and answer with the fresh summary.
fn run(
    st: &AppState,
    headers: &HeaderMap,
    status: StatusCode,
    f: impl FnOnce(&mut LearnerData, i64) -> Result<FocusBlock, FocusError>,
) -> Response {
    let Some((_, user)) = auth::current_user(st, headers) else {
        return unauthorized();
    };
    let at = now();
    let mut outcome: Option<Result<FocusBlock, FocusError>> = None;
    let saved = st.learners.update(&user.username, |d| {
        let r = f(d, at);
        let ok = r.is_ok();
        outcome = Some(r);
        if !ok {
            // Nothing to save, but update() persists regardless; the data is unchanged.
        }
        Ok(d.clone())
    });
    match (saved, outcome) {
        (Ok(data), Some(r)) => reply(r, &data, at, status),
        (Err(e), _) => {
            eprintln!("focus: {e}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't save your focus block.")
        }
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't save your focus block."),
    }
}

pub async fn get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    match st.learners.read(&user.username, |d| summary(d, now())) {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            eprintln!("focus: {e}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't read your focus block.")
        }
    }
}

pub async fn start_route(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<StartInput>) -> Response {
    run(&st, &headers, StatusCode::CREATED, move |d, at| start(d, body, at))
}

pub async fn patch_route(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PatchInput>,
) -> Response {
    run(&st, &headers, StatusCode::OK, move |d, at| patch(d, &id, body, at))
}

pub async fn pause_route(State(st): State<Arc<AppState>>, headers: HeaderMap, AxumPath(id): AxumPath<String>) -> Response {
    run(&st, &headers, StatusCode::OK, move |d, at| pause(d, &id, at))
}

pub async fn resume_route(State(st): State<Arc<AppState>>, headers: HeaderMap, AxumPath(id): AxumPath<String>) -> Response {
    run(&st, &headers, StatusCode::OK, move |d, at| resume(d, &id, at))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CompleteInput {
    #[serde(default)]
    pub complete_task: bool,
}

pub async fn complete_route(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<CompleteInput>>,
) -> Response {
    let ct = body.map(|b| b.0.complete_task).unwrap_or(false);
    run(&st, &headers, StatusCode::OK, move |d, at| complete(d, &id, ct, at))
}

pub async fn cancel_route(State(st): State<Arc<AppState>>, headers: HeaderMap, AxumPath(id): AxumPath<String>) -> Response {
    run(&st, &headers, StatusCode::OK, move |d, at| cancel(d, &id, at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{learner::CalendarEvent, workspace::Subtask};

    fn data_with_task() -> LearnerData {
        let mut d = LearnerData::fresh("t");
        d.events.push(CalendarEvent {
            id: "e1".into(),
            title: "Draft".into(),
            date: today_local(),
            kind: "task".into(),
            subtasks: vec![
                Subtask { id: "s1".into(), text: "Outline".into(), ..Default::default() },
                Subtask { id: "s2".into(), text: "Write".into(), ..Default::default() },
            ],
            ..Default::default()
        });
        d
    }

    fn task_input() -> StartInput {
        StartInput { source: Some("task".into()), source_id: Some("e1".into()), ..Default::default() }
    }

    #[test]
    fn starts_from_a_task_with_its_subtasks_as_steps() {
        let mut d = data_with_task();
        let b = start(&mut d, task_input(), 1000).unwrap();
        assert_eq!(b.title, "Draft");
        assert_eq!(b.planned_minutes, DEFAULT_MINUTES);
        assert_eq!(b.steps.len(), 2);
        assert!(matches!(start(&mut d, task_input(), 1001), Err(FocusError::Busy(_))));
    }

    #[test]
    fn timer_pauses_resumes_and_caps_forgotten_blocks() {
        let mut d = data_with_task();
        let b = start(&mut d, task_input(), 1000).unwrap();
        assert_eq!(b.remaining_secs(1000 + 600), 25 * 60 - 600);
        let p = pause(&mut d, &b.id, 1000 + 600).unwrap();
        assert_eq!(p.elapsed_secs(1000 + 9999), 600, "paused time does not count");
        resume(&mut d, &b.id, 5000).unwrap();
        let live = d.focus.active.as_ref().unwrap();
        assert_eq!(live.elapsed_secs(5100), 700);
        assert_eq!(live.elapsed_secs(5000 + 10 * 86_400), live.planned_secs() + OVERTIME_CAP_SECS);
    }

    #[test]
    fn ticking_a_step_ticks_the_subtask_and_progress_follows() {
        let mut d = data_with_task();
        let b = start(&mut d, task_input(), 1000).unwrap();
        let step = b.steps[0].id.clone();
        let after = patch(&mut d, &b.id, PatchInput { toggle_step: Some(step), ..Default::default() }, 1100).unwrap();
        assert!((after.progress(1100) - 0.5).abs() < 1e-6);
        assert!(d.events[0].subtasks[0].done);
    }

    #[test]
    fn completing_can_finish_the_task_and_counts_minutes() {
        let mut d = data_with_task();
        let b = start(&mut d, task_input(), 1000).unwrap();
        let done = complete(&mut d, &b.id, true, 1000 + 20 * 60).unwrap();
        assert_eq!(done.status, "completed");
        assert!(d.events[0].completed);
        assert!(d.focus.active.is_none());
        let (minutes, blocks) = d.focus.today(&today_local(), 1000 + 20 * 60);
        assert_eq!((minutes, blocks), (20, 1));
    }

    #[test]
    fn plan_can_be_shortened_but_not_below_time_used() {
        let mut d = data_with_task();
        let b = start(&mut d, task_input(), 1000).unwrap();
        let p = patch(&mut d, &b.id, PatchInput { planned_minutes: Some(5), ..Default::default() }, 1000 + 15 * 60).unwrap();
        assert!(p.planned_minutes >= 16);
    }
}
