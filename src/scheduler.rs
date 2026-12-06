//! Chalk Scheduler: the school-life agent.
//!
//! When any agent hears about a test or exam, the scheduler opens a small plan for it. It asks
//! about the parts only the student knows — study hall, the next few weeks, whether they take
//! senior early out — then pre-schedules check-ins and revises them whenever the calendar or the
//! student's answers change. It deliberately stays deterministic: the model can talk to the
//! student, but dates, conflicts and delivered messages come from this module.

use chrono::{Datelike, Local, NaiveDate, NaiveTime, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    learner::{
        self, CalendarEvent, LearnerData, SCHEDULER_THREAD, add_days, days_between, new_id, now,
        today_local,
    },
    workspace,
};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct StudyHall {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub days: Vec<String>,
    /// HH:MM, empty when only the period is known.
    #[serde(default)]
    pub start: String,
    #[serde(default)]
    pub end: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct EarlyOut {
    #[serde(default)]
    pub available: bool,
    /// HH:MM the student may leave.
    #[serde(default)]
    pub time: String,
    #[serde(default)]
    pub days: Vec<String>,
    #[serde(default)]
    pub note: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ExamPlan {
    pub id: String,
    #[serde(default)]
    pub subject_id: Option<String>,
    #[serde(default)]
    pub event_id: Option<String>,
    pub title: String,
    /// YYYY-MM-DD, empty while the scheduler is still asking.
    #[serde(default)]
    pub exam_date: String,
    #[serde(default)]
    pub topics: Vec<String>,
    /// collecting, planned, done, cancelled
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub early_out_advice: String,
    #[serde(default)]
    pub advice_reason: String,
    #[serde(default)]
    pub last_planned_at: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledMessage {
    pub id: String,
    #[serde(default)]
    pub plan_id: String,
    /// intake, plan, week, three_day, day_before, morning, after
    #[serde(default)]
    pub kind: String,
    pub body: String,
    #[serde(default)]
    pub deliver_at: i64,
    /// pending, sent, cancelled, superseded
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub source_key: String,
    #[serde(default)]
    pub revision: u32,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub sent_at: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SchedulerState {
    #[serde(default = "default_school_days")]
    pub school_days: Vec<String>,
    #[serde(default)]
    pub school_start: String,
    #[serde(default)]
    pub school_end: String,
    #[serde(default)]
    pub study_halls: Vec<StudyHall>,
    #[serde(default)]
    pub early_out: EarlyOut,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub plans: Vec<ExamPlan>,
    #[serde(default)]
    pub messages: Vec<ScheduledMessage>,
    /// Unix seconds. Suppresses all scheduler/proactive messages until this time.
    #[serde(default)]
    pub pause_until: i64,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_school_days() -> Vec<String> {
    ["Mon", "Tue", "Wed", "Thu", "Fri"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

impl Default for SchedulerState {
    fn default() -> Self {
        Self {
            school_days: default_school_days(),
            school_start: "08:00".into(),
            school_end: "15:00".into(),
            study_halls: Vec::new(),
            early_out: EarlyOut::default(),
            notes: String::new(),
            plans: Vec::new(),
            messages: Vec::new(),
            pause_until: 0,
            updated_at: 0,
        }
    }
}

impl SchedulerState {
    pub fn configured(&self) -> bool {
        !self.study_halls.is_empty()
            || self.early_out.available
            || !self.early_out.time.is_empty()
            || !self.notes.trim().is_empty()
    }

    pub fn pending(&self) -> Vec<&ScheduledMessage> {
        let t = now();
        let mut out: Vec<&ScheduledMessage> = self
            .messages
            .iter()
            .filter(|m| m.status == "pending" && m.deliver_at <= t)
            .collect();
        out.sort_by_key(|m| m.deliver_at);
        out
    }
}

fn parse_date_loose(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    for fmt in ["%Y-%m-%d", "%m/%d/%Y", "%m/%d/%y", "%m/%d"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
            if fmt == "%m/%d" {
                let today = Local::now().date_naive();
                return NaiveDate::from_ymd_opt(today.year(), d.month(), d.day());
            }
            return Some(d);
        }
    }
    None
}

fn weekday_index(name: &str) -> Option<u32> {
    Some(match name.to_lowercase().as_str() {
        "mon" | "monday" => 0,
        "tue" | "tues" | "tuesday" => 1,
        "wed" | "wednesday" => 2,
        "thu" | "thur" | "thurs" | "thursday" => 3,
        "fri" | "friday" => 4,
        "sat" | "saturday" => 5,
        "sun" | "sunday" => 6,
        _ => return None,
    })
}

fn normalize_day(day: &str) -> String {
    weekday_index(day)
        .map(day_short)
        .unwrap_or(day.trim())
        .to_string()
}

fn day_short(weekday: u32) -> &'static str {
    ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        .get(weekday as usize)
        .copied()
        .unwrap_or("")
}

fn date_for_weekday(from: NaiveDate, weekday: u32, include_today: bool) -> NaiveDate {
    let cur = from.weekday().num_days_from_monday();
    let mut delta = (weekday + 7 - cur) % 7;
    if delta == 0 && !include_today {
        delta = 7;
    }
    from + chrono::Duration::days(delta as i64)
}

fn at_local(date: NaiveDate, time: &str) -> Option<i64> {
    let t = NaiveTime::parse_from_str(time, "%H:%M").ok()?;
    Local
        .from_local_datetime(&date.and_time(t))
        .single()
        .map(|dt| dt.timestamp())
}

fn today_date() -> NaiveDate {
    Local::now().date_naive()
}

fn find_exam_event<'a>(
    data: &'a LearnerData,
    subject_id: Option<&str>,
    text: &str,
) -> Option<&'a CalendarEvent> {
    let lower = text.to_lowercase();
    let today = today_local();
    data.events
        .iter()
        .filter(|e| e.kind == "exam" && !e.completed && e.date >= today)
        .filter(|e| subject_id.is_none_or(|s| e.subject_id.as_deref() == Some(s)))
        .filter(|e| {
            let title = e.title.to_lowercase();
            title.contains(&lower) || lower.contains(&title)
        })
        .min_by_key(|e| e.date.clone())
}

fn find_subject(data: &LearnerData, text: &str) -> Option<String> {
    crate::intent::match_subject(data, text)
}

/// Detect a test/exam mention and the most likely date. Used by every agent, so a student only
/// has to say it once.
pub fn detect_exam(
    data: &LearnerData,
    message: &str,
    subject_id: Option<&str>,
) -> Option<(String, String, Option<String>, Vec<String>)> {
    let lower = message.to_lowercase();
    let is_exam = [
        "exam",
        "test",
        "midterm",
        "final",
        "unit test",
        "assessment",
    ]
    .iter()
    .any(|w| lower.contains(w))
        && !lower.contains("quiz me")
        && !lower.contains("practice test");
    if !is_exam {
        return None;
    }
    let subject = subject_id
        .map(str::to_string)
        .or_else(|| find_subject(data, message));
    let event = find_exam_event(data, subject.as_deref(), message);
    if let Some(e) = event {
        return Some((
            e.title.clone(),
            e.date.clone(),
            Some(e.id.clone()),
            subject.into_iter().collect(),
        ));
    }
    // Fall back to a date in the sentence, then to a weekday name.
    let mut date = String::new();
    for token in
        message.split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';' | ':' | '!' | '?'))
    {
        if let Some(d) = parse_date_loose(token) {
            date = d.format("%Y-%m-%d").to_string();
            break;
        }
    }
    if date.is_empty() {
        let today = today_date();
        for word in message.split(|c: char| !c.is_alphanumeric()) {
            if let Some(w) = weekday_index(word) {
                date = date_for_weekday(today, w, false)
                    .format("%Y-%m-%d")
                    .to_string();
                break;
            }
        }
    }
    if date.is_empty() && lower.contains("tomorrow") {
        date = add_days(&today_local(), 1);
    }
    // Prefer a clean class + assessment title over echoing the whole sentence.
    let kind = if lower.contains("midterm") {
        "midterm"
    } else if lower.contains("final") {
        "final"
    } else if lower.contains("test") {
        "test"
    } else {
        "exam"
    };
    let title = subject
        .as_deref()
        .and_then(|id| data.subject(id))
        .map(|s| format!("{} {kind}", s.name))
        .unwrap_or_else(|| {
            message
                .split(|c| c == '.' || c == '!' || c == '?')
                .next()
                .unwrap_or(message)
                .trim()
                .chars()
                .take(90)
                .collect::<String>()
        });
    Some((title, date, None, subject.into_iter().collect()))
}

/// Create or refresh a scheduler plan. Returns true when the scheduler should tell the student
/// about it for the first time.
pub fn ensure_intake(
    data: &mut LearnerData,
    subject_id: Option<&str>,
    event_id: Option<&str>,
    title: &str,
    exam_date: &str,
    topics: &[String],
) -> bool {
    let t = now();
    let existing = data
        .scheduler
        .plans
        .iter()
        .position(|p| {
            (event_id.is_some() && p.event_id.as_deref() == event_id)
                || (event_id.is_none()
                    && p.subject_id.as_deref() == subject_id
                    && p.title.eq_ignore_ascii_case(title))
        })
        .or_else(|| {
            // One active plan per class unless the event is explicit; re-running preparation
            // must not create a second intake question for the same exam.
            if event_id.is_none() {
                data.scheduler.plans.iter().position(|p| {
                    p.subject_id.as_deref() == subject_id
                        && p.status != "done"
                        && p.status != "cancelled"
                })
            } else {
                None
            }
        });
    let first = existing.is_none();
    if let Some(i) = existing {
        let p = &mut data.scheduler.plans[i];
        if !exam_date.is_empty() {
            p.exam_date = exam_date.to_string();
        }
        if !title.is_empty() {
            p.title = title.to_string();
        }
        for topic in topics {
            if !p.topics.iter().any(|t| t.eq_ignore_ascii_case(topic)) {
                p.topics.push(topic.clone());
            }
        }
        p.updated_at = t;
    } else {
        let id = new_id("plan");
        data.scheduler.plans.push(ExamPlan {
            id: id.clone(),
            subject_id: subject_id.map(str::to_string),
            event_id: event_id.map(str::to_string),
            title: title.to_string(),
            exam_date: exam_date.to_string(),
            topics: topics.to_vec(),
            status: "collecting".into(),
            created_at: t,
            updated_at: t,
            ..Default::default()
        });
        let body = intake_question(data, title, exam_date);
        let key = format!("scheduler_intake:{id}");
        data.scheduler.messages.push(ScheduledMessage {
            id: new_id("smsg"),
            plan_id: id.clone(),
            kind: "intake".into(),
            body: body.clone(),
            deliver_at: t,
            // The message is posted into the scheduler thread immediately; the worker only
            // needs to deliver the notification/check-ins, not this body again.
            status: "sent".into(),
            source_key: key,
            revision: 1,
            created_at: t,
            sent_at: Some(t),
        });
        // Put the intake in the scheduler thread immediately; the student sees a real message,
        // not a hidden job. The worker will still emit a notification on delivery.
        workspace::agent_message(
            data,
            SCHEDULER_THREAD,
            &body,
            &format!("scheduler_intake:{id}"),
            None,
        );
    }
    if let Some(i) = existing
        && let Some(plan) = data.scheduler.plans.get_mut(i)
    {
        plan.status = if plan.exam_date.is_empty() {
            "collecting".into()
        } else {
            "planned".into()
        };
    }
    data.scheduler.updated_at = t;
    first
}

/// Add a study hall, or refine the label of an identical existing block. Avoids duplicate
/// rows when the model and the deterministic parser both save the same schedule.
fn upsert_hall(halls: &mut Vec<StudyHall>, mut hall: StudyHall) -> bool {
    let hall_days: Vec<String> = hall.days.iter().map(|d| normalize_day(d)).collect();
    let same_days =
        |days: &[String]| days.iter().map(|d| normalize_day(d)).collect::<Vec<_>>() == hall_days;
    if halls.iter().any(|h| {
        h.label.eq_ignore_ascii_case(&hall.label)
            && same_days(&h.days)
            && h.start == hall.start
            && h.end == hall.end
    }) {
        return false;
    }
    if let Some(existing) = halls
        .iter_mut()
        .find(|h| same_days(&h.days) && h.start == hall.start && h.end == hall.end)
    {
        existing.label = hall.label.clone();
        existing.days = hall_days;
        return false;
    }
    hall.days = hall_days;
    halls.push(hall);
    true
}

fn intake_question(data: &LearnerData, title: &str, exam_date: &str) -> String {
    let subject = data
        .scheduler
        .plans
        .iter()
        .find(|p| p.title.eq_ignore_ascii_case(title))
        .and_then(|p| p.subject_id.as_deref())
        .and_then(|id| data.subject(id))
        .map(|s| s.name.clone())
        .unwrap_or_else(|| "this class".into());
    let when = if exam_date.is_empty() {
        "date still open".to_string()
    } else {
        format!("{exam_date} ({})", human_date(exam_date))
    };
    format!(
        "I've got {title} on my board for {when}. I'll keep {subject} study time around your real week — not on top of it.\n\nTwo things I need: which days do you have study hall (and which period/time), and do you take senior early out? If you do, when can you leave? Anything big in the next few weeks I should plan around? Reply in your own words and I'll build the check-ins."
    )
}

fn human_date(date: &str) -> String {
    parse_date_loose(date)
        .map(|d| d.format("%A, %b %-d").to_string())
        .unwrap_or_else(|| date.to_string())
}

/// Merge a free-form scheduler answer into the structured schedule. Returns true when
/// something changed (so the caller can replan).
pub fn capture_schedule_answer(data: &mut LearnerData, message: &str) -> bool {
    let lower = message.to_lowercase();
    let mut changed = false;
    let days: Vec<String> = message
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(weekday_index)
        .map(day_short)
        .map(str::to_string)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();

    // "study hall Wednesday 2nd period 10:15-11:00"
    if lower.contains("study hall")
        || lower.contains("free period")
        || lower.contains("study period")
    {
        let times = find_time_range(message);
        let label = if lower.contains("2nd") || lower.contains("second") {
            "2nd period".to_string()
        } else if lower.contains("3rd") || lower.contains("third") {
            "3rd period".to_string()
        } else if lower.contains("4th") || lower.contains("fourth") {
            "4th period".to_string()
        } else if lower.contains("1st") || lower.contains("first") {
            "1st period".to_string()
        } else {
            "Study hall".to_string()
        };
        let hall = StudyHall {
            label,
            days: if days.is_empty() {
                data.scheduler.school_days.clone()
            } else {
                days.clone()
            },
            start: times.0,
            end: times.1,
        };
        if upsert_hall(&mut data.scheduler.study_halls, hall) {
            changed = true;
        }
    }

    // "senior early out", "I leave at 12:30", "I don't take early out"
    if lower.contains("early out")
        || lower.contains("senior out")
        || lower.contains("early release")
        || lower.contains("leave at")
    {
        let no = [
            "don't", "do not", "dont", "no ", "not ", "never", "nope", "full day", "stay",
        ]
        .iter()
        .any(|n| lower.contains(n));
        let yes = [
            "yes", "yeah", "yep", "i do", "i take", "i have", "senior", "leave at", "out at",
        ]
        .iter()
        .any(|y| lower.contains(y));
        // Look at the early-out clause specifically, so a study-hall time earlier in the
        // sentence does not become "early out at 11:00".
        let time = time_in_clause(
            message,
            &["early out", "early release", "leave at", "out at"],
        )
        .or_else(|| {
            let times = find_time_range(message);
            (!times.0.is_empty()).then(|| if times.1.is_empty() { times.0 } else { times.1 })
        })
        .unwrap_or_else(|| data.scheduler.early_out.time.clone());
        // Only use weekdays named in the early-out clause; "study hall Wed/Fri ... early out
        // at 12:30" must not make senior early out Wed/Fri-only.
        let early_days = days_in_clause(
            message,
            &["early out", "early release", "leave at", "out at"],
        );
        if no && !yes {
            if data.scheduler.early_out.available {
                data.scheduler.early_out.available = false;
                data.scheduler.early_out.note = "Student stays the full day.".into();
                changed = true;
            }
        } else if yes {
            data.scheduler.early_out.available = true;
            if !time.is_empty() {
                data.scheduler.early_out.time = time;
            }
            data.scheduler.early_out.days = early_days;
            changed = true;
        }
    }

    // School day boundaries: "school is 8:15 to 3:05".
    if lower.contains("school")
        && (lower.contains("start") || lower.contains("end") || lower.contains("to "))
    {
        let times = find_time_range(message);
        if !times.0.is_empty() {
            data.scheduler.school_start = times.0;
            data.scheduler.school_end = times.1;
            changed = true;
        }
    }

    if changed {
        data.scheduler.updated_at = now();
    }
    changed
}

fn find_time_range(text: &str) -> (String, String) {
    let mut times: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_digit() || chars[i] == ':' || chars[i] == '.')
            {
                i += 1;
            }
            let raw: String = chars[start..i].iter().collect();
            let normalized = raw.replace('.', ":");
            let mut bits = normalized.split(':');
            let h = bits.next().and_then(|x| x.parse::<u32>().ok());
            let m = bits.next().and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
            if let Some(h) = h
                && h < 24
                && m < 60
                && (raw.contains(':') || (12..=23).contains(&h))
            {
                // 12-hour clock after noon? Explicit pm wins; a bare 1:00–5:59 in a school
                // schedule is almost always afternoon, so infer PM rather than 1 AM.
                let mut hour = h;
                let after = text[i..].trim_start().to_lowercase();
                if hour < 12 && (after.starts_with("pm") || after.starts_with("p.m")) {
                    hour += 12;
                } else if (1..=6).contains(&hour)
                    && !after.starts_with("am")
                    && !after.starts_with("a.m")
                {
                    hour += 12;
                }
                times.push(format!("{hour:02}:{m:02}"));
            }
        } else {
            i += 1;
        }
    }
    times.dedup();
    match times.len() {
        0 => (String::new(), String::new()),
        1 => (times[0].clone(), String::new()),
        _ => (times[0].clone(), times[1].clone()),
    }
}

/// Weekday names inside the clause that starts at one of `needles`.
fn days_in_clause(text: &str, needles: &[&str]) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut best: Option<usize> = None;
    for needle in needles {
        if let Some(i) = lower.find(needle) {
            best = Some(best.map_or(i, |b| b.min(i)));
        }
    }
    let Some(start) = best else {
        return Vec::new();
    };
    let rest: String = text.chars().skip(start).take(120).collect();
    let mut days: Vec<String> = rest
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(weekday_index)
        .map(day_short)
        .map(str::to_string)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    days.truncate(7);
    days
}

/// The first clock time in the clause that starts at one of `needles`.
fn time_in_clause(text: &str, needles: &[&str]) -> Option<String> {
    let lower = text.to_lowercase();
    let mut best: Option<usize> = None;
    for needle in needles {
        if let Some(i) = lower.find(needle) {
            best = Some(best.map_or(i, |b| b.min(i)));
        }
    }
    let start = best?;
    let rest: String = text.chars().skip(start).take(90).collect();
    let (first, _) = find_time_range(&rest);
    (!first.is_empty()).then_some(first)
}

fn add_window(
    data: &LearnerData,
    date: &str,
    start: &str,
    minutes: i32,
    label: &str,
) -> Option<String> {
    let start_t = NaiveTime::parse_from_str(start, "%H:%M").ok()?;
    if start_t.hour() >= 21 {
        return None;
    }
    if date == today_local() {
        let now = Local::now();
        let now_min = now.hour() * 60 + now.minute();
        if (start_t.hour() * 60 + start_t.minute()) as u32 <= now_min {
            return None;
        }
    }
    let end = start_t + chrono::Duration::minutes(minutes as i64);
    let draft = CalendarEvent {
        id: "scheduler_window".into(),
        title: label.into(),
        date: date.into(),
        start_time: Some(start.to_string()),
        end_time: Some(format!("{:02}:{:02}", end.hour(), end.minute())),
        ..Default::default()
    };
    if !learner::conflicts_for(data, &draft, None).is_empty() {
        return None;
    }
    Some(format!(
        "{} {start}–{:02}:{:02}",
        human_date(date),
        end.hour(),
        end.minute()
    ))
}

/// Concrete windows the scheduler can honestly recommend, based on study hall and after-school
/// time that is actually free.
pub fn study_windows(data: &LearnerData, plan: &ExamPlan, limit: usize) -> Vec<String> {
    let today = today_date();
    let exam =
        parse_date_loose(&plan.exam_date).unwrap_or_else(|| today + chrono::Duration::days(7));
    let days = (exam - today).num_days().clamp(0, 21);
    let mut out: Vec<String> = Vec::new();

    for hall in &data.scheduler.study_halls {
        for offset in 0..=days.min(14) {
            let date = today + chrono::Duration::days(offset);
            let ws = day_short(date.weekday().num_days_from_monday());
            if !hall.days.is_empty() && !hall.days.iter().any(|d| normalize_day(d) == ws) {
                continue;
            }
            if date == exam {
                continue;
            }
            let date_s = date.format("%Y-%m-%d").to_string();
            let (start, minutes) = if !hall.start.is_empty() {
                let start = NaiveTime::parse_from_str(&hall.start, "%H:%M").ok();
                let end = NaiveTime::parse_from_str(&hall.end, "%H:%M").ok();
                let mins = match (start, end) {
                    (Some(s), Some(e)) => (e - s).num_minutes().clamp(20, 90) as i32,
                    _ => 40,
                };
                (hall.start.clone(), mins)
            } else if !data.scheduler.school_start.is_empty() {
                (add_minutes(&data.scheduler.school_start, 90), 40)
            } else {
                ("10:00".into(), 40)
            };
            if let Some(w) = add_window(
                data,
                &date_s,
                &start,
                minutes,
                &format!("{} study hall", hall.label),
            ) {
                out.push(format!("{w} (study hall)"));
            }
            if out.len() >= limit {
                return out;
            }
        }
    }

    // After-school windows if there is no study hall on a day.
    for offset in 0..=days.min(10) {
        let date = today + chrono::Duration::days(offset);
        let ws = day_short(date.weekday().num_days_from_monday());
        if !data
            .scheduler
            .school_days
            .iter()
            .any(|d| normalize_day(d) == ws)
            && !data.scheduler.school_days.is_empty()
        {
            continue;
        }
        if date == exam {
            continue;
        }
        let date_s = date.format("%Y-%m-%d").to_string();
        let start = if data.scheduler.school_end.is_empty() {
            "16:00".to_string()
        } else {
            add_minutes(&data.scheduler.school_end, 45)
        };
        if let Some(w) = add_window(data, &date_s, &start, 45, "After school") {
            if !out.iter().any(|x| x.contains(&human_date(&date_s))) {
                out.push(w);
            }
        }
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn add_minutes(time: &str, minutes: i32) -> String {
    let Ok(t) = NaiveTime::parse_from_str(time, "%H:%M") else {
        return "16:00".into();
    };
    let t = t + chrono::Duration::minutes(minutes as i64);
    format!("{:02}:{:02}", t.hour(), t.minute())
}

fn early_out_advice(data: &LearnerData, plan: &ExamPlan, windows: &[String]) -> (String, String) {
    let Some(exam) = parse_date_loose(&plan.exam_date) else {
        return (
            "I can advise on senior early out once I know the exam date.".into(),
            "The date is still open.".into(),
        );
    };
    let today = today_date();
    let days = (exam - today).num_days();
    let has_exam_day_window = windows
        .iter()
        .any(|w| w.contains(&human_date(&plan.exam_date)) || w.contains("study hall"));
    let early = &data.scheduler.early_out;
    if !early.available {
        return (
            "You don't take senior early out, so there is nothing to trade off — I'll keep your study blocks inside the school day and after it.".into(),
            if windows.is_empty() {
                "I don't have a free study window yet. Reply with your study hall days and I'll place one.".into()
            } else {
                format!("Best options I can see: {}.", windows.join("; "))
            },
        );
    }
    if days <= 3 && has_exam_day_window {
        (
            format!(
                "Stay for the study hall window on {} and take the early out on a lighter day. The exam is in {days} day{}, and that supervised block is the most reliable focused time you have.",
                windows
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "your next free window".into()),
                if days == 1 { "" } else { "s" }
            ),
            format!(
                "Free windows: {}. Leaving early would remove at least one of them.",
                windows.join("; ")
            ),
        )
    } else if days <= 3 {
        (
            "Take the early out only if you will actually study at home; otherwise stay for the study hall. I don't see a free supervised block before this exam.".into(),
            format!("Early out at {}. No conflict-free school-day window was found, so the decision is about where you focus best.", if early.time.is_empty() { "your usual time" } else { &early.time }),
        )
    } else {
        (
            format!(
                "Keep the early out for now. {} is {} days out, and the free windows I found are {}.",
                plan.title,
                days,
                if windows.is_empty() {
                    "not scheduled yet".into()
                } else {
                    windows.first().cloned().unwrap_or_default()
                }
            ),
            "Revisit this three days before the exam, when the trade-off is clearer.".into(),
        )
    }
}

/// Recompute check-ins and advice for every active plan. Old pending messages for a plan are
/// replaced only when their content or timing actually changed, so the student is never spammed.
pub fn replan(data: &mut LearnerData) -> usize {
    let t = now();
    let today = today_local();
    let mut revised = 0;
    let plan_ids: Vec<String> = data.scheduler.plans.iter().map(|p| p.id.clone()).collect();
    for plan_id in plan_ids {
        let Some(idx) = data.scheduler.plans.iter().position(|p| p.id == plan_id) else {
            continue;
        };
        let mut plan = data.scheduler.plans[idx].clone();
        if plan.status == "done" || plan.status == "cancelled" {
            continue;
        }
        if !plan.exam_date.is_empty() && plan.exam_date < today {
            plan.status = "done".into();
            plan.updated_at = t;
            data.scheduler.plans[idx] = plan.clone();
            for m in data
                .scheduler
                .messages
                .iter_mut()
                .filter(|m| m.plan_id == plan.id && m.status == "pending")
            {
                m.status = "cancelled".into();
            }
            continue;
        }
        if plan.exam_date.is_empty() {
            continue;
        }
        plan.status = "planned".into();
        let windows = study_windows(data, &plan, 3);
        let (advice, reason) = early_out_advice(data, &plan, &windows);
        plan.early_out_advice = advice.clone();
        plan.advice_reason = reason;
        plan.last_planned_at = t;
        plan.updated_at = t;

        let exam = parse_date_loose(&plan.exam_date).unwrap_or_else(|| today_date());
        let plan_title = plan.title.clone();
        let subject_name = plan
            .subject_id
            .as_deref()
            .and_then(|id| data.subject(id))
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "this class".into());
        let window_text = if windows.is_empty() {
            "I don't have a verified free window yet. Send me your study hall days and I'll place one.".to_string()
        } else {
            format!("Best free windows: {}.", windows.join("; "))
        };
        let mut wanted: Vec<(String, String, i64)> = Vec::new();
        let intake_exists = data
            .scheduler
            .messages
            .iter()
            .any(|m| m.plan_id == plan.id && m.kind == "intake");
        if !intake_exists {
            wanted.push((
                "intake".into(),
                intake_question(data, &plan_title, &plan.exam_date),
                t,
            ));
        }
        let plan_at = at_local(today_date(), "16:00")
            .unwrap_or(t + 3600)
            .max(t + 300);
        if exam > today_date() {
            wanted.push((
                "plan".into(),
                format!(
                    "{} is on {}. Plan: {} I'd also put a 25-minute retrieval block on the day before. {}",
                    plan_title,
                    human_date(&plan.exam_date),
                    window_text,
                    advice
                ),
                plan_at,
            ));
        }
        for (kind, days_before, hour) in [
            ("week", 7, "16:00"),
            ("three_day", 3, "16:00"),
            ("day_before", 1, "17:00"),
            ("morning", 0, "07:00"),
            ("after", 0, "18:00"),
        ] {
            if kind == "after" {
                if (exam - today_date()).num_days() > 0 {
                    continue;
                }
            }
            let date = exam - chrono::Duration::days(days_before);
            if date < today_date() && days_before > 0 {
                continue;
            }
            let Some(at) = at_local(date, hour) else {
                continue;
            };
            if at <= t {
                continue;
            }
            let body = match kind {
                "week" => format!(
                    "One week until {}. {window_text} This week's move: two 25-minute retrieval blocks, then a full practice quiz. {}",
                    plan_title, advice
                ),
                "three_day" => format!(
                    "Three days out from {subject_name}. I'd stop re-reading and switch to blank-page recall: write the three biggest ideas, then check them against your guide. {window_text}"
                ),
                "day_before" => format!(
                    "Tomorrow is {}. Do one short retrieval pass tonight, then stop. Pack your review sheet, sleep, and eat breakfast. I'll check in in the morning.",
                    plan_title
                ),
                "morning" => format!(
                    "Morning of {}. You're not learning anything new now. Skim your guide's headings, say the three big ideas out loud, and go in calm. You've done the work.",
                    plan_title
                ),
                "after" => format!(
                    "{} is done. Tell me how it felt and what tripped you up; I'll turn the misses into next week's retrieval cards and adjust your plan.",
                    plan_title
                ),
                _ => String::new(),
            };
            wanted.push((kind.into(), body, at));
        }
        // Refresh existing pending messages that match a wanted kind; add the missing ones.
        for (kind, body, at) in wanted {
            let key = format!("plan:{}:{kind}:{}", plan.id, plan.exam_date);
            // A check-in for this plan/date is sent once. New information after that must not
            // queue the same message again on every worker pass.
            let already_sent = data
                .scheduler
                .messages
                .iter()
                .any(|m| m.source_key == key && m.status == "sent");
            if already_sent {
                continue;
            }
            if let Some(existing) = data
                .scheduler
                .messages
                .iter_mut()
                .find(|m| m.source_key == key && m.status == "pending")
            {
                let changed = existing.body != body || (existing.deliver_at - at).abs() > 60;
                if changed {
                    existing.body = body;
                    existing.deliver_at = at;
                    existing.revision += 1;
                    revised += 1;
                }
            } else {
                data.scheduler.messages.push(ScheduledMessage {
                    id: new_id("smsg"),
                    plan_id: plan.id.clone(),
                    kind: kind.clone(),
                    body,
                    deliver_at: at,
                    status: "pending".into(),
                    source_key: key,
                    revision: 1,
                    created_at: t,
                    sent_at: None,
                });
                revised += 1;
            }
        }
        data.scheduler.plans[idx] = plan;
    }
    // Keep the message list bounded, but never delete a pending delivery.
    if data.scheduler.messages.len() > 300 {
        data.scheduler
            .messages
            .retain(|m| m.status == "pending" || m.sent_at.is_some());
        let excess = data.scheduler.messages.len().saturating_sub(300);
        if excess > 0 {
            data.scheduler.messages.drain(0..excess);
        }
    }
    data.scheduler.updated_at = t;
    revised
}

/// Deliver at most one due check-in per worker pass. Returns true when a message was sent.
pub fn deliver_due(data: &mut LearnerData) -> bool {
    let t = now();
    if data.scheduler.pause_until > t {
        return false;
    }
    if !data.settings.proactive_enabled || !data.agent.proactive_enabled {
        return false;
    }
    if workspace::in_quiet_hours(&data.agent) {
        return false;
    }
    // Even a backlog of check-ins should never arrive as a burst. One useful note every
    // half hour is enough; later ones wait for the next pass.
    if data.agent.last_proactive_at > 0 && t - data.agent.last_proactive_at < 1800 {
        return false;
    }
    let Some(msg) = data
        .scheduler
        .messages
        .iter()
        .filter(|m| m.status == "pending" && m.deliver_at <= t)
        .min_by_key(|m| m.deliver_at)
        .cloned()
    else {
        return false;
    };
    if let Some(m) = data.scheduler.messages.iter_mut().find(|m| m.id == msg.id) {
        m.status = "sent".into();
        m.sent_at = Some(t);
    }
    workspace::agent_message(
        data,
        SCHEDULER_THREAD,
        &msg.body,
        &format!("scheduler:{id}", id = msg.id),
        None,
    );
    workspace::notify_action(
        data,
        &format!("scheduler:{}:{}", msg.plan_id, msg.id),
        "schedule",
        match msg.kind.as_str() {
            "intake" => "Chalk Scheduler has a question",
            "morning" => "Exam this morning",
            "day_before" => "Exam tomorrow",
            _ => "Chalk Scheduler updated your plan",
        },
        &msg.body,
        78,
        "Open Scheduler",
        "open_scheduler",
        SCHEDULER_THREAD,
    );
    data.agent.last_proactive_at = t;
    true
}

/// Prompt block for the scheduler agent.
pub fn context(data: &LearnerData) -> String {
    let s = &data.scheduler;
    let mut out = String::new();
    out.push_str(&format!(
        "SCHOOL WEEK: {} · school {}–{}.\n",
        if s.school_days.is_empty() {
            "no school days saved".into()
        } else {
            s.school_days.join(", ")
        },
        if s.school_start.is_empty() {
            "?"
        } else {
            &s.school_start
        },
        if s.school_end.is_empty() {
            "?"
        } else {
            &s.school_end
        },
    ));
    if s.study_halls.is_empty() {
        out.push_str("STUDY HALL: not saved yet. Ask which days and period/time.\n");
    } else {
        let halls: Vec<String> = s
            .study_halls
            .iter()
            .map(|h| {
                format!(
                    "{} on {}{}",
                    h.label,
                    h.days.join(", "),
                    if h.start.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " {}{}",
                            h.start,
                            if h.end.is_empty() {
                                String::new()
                            } else {
                                format!("–{}", h.end)
                            }
                        )
                    }
                )
            })
            .collect();
        out.push_str(&format!("STUDY HALL: {}.\n", halls.join("; ")));
    }
    out.push_str(&format!(
        "SENIOR EARLY OUT: {}.\n",
        if !s.early_out.available {
            "no / not taking it".into()
        } else if s.early_out.time.is_empty() {
            "yes, time unknown".into()
        } else {
            format!("yes, leaves at {}", s.early_out.time)
        }
    ));
    if !s.notes.trim().is_empty() {
        out.push_str(&format!("SCHEDULE NOTES: {}\n", s.notes.trim()));
    }
    let today = today_local();
    let mut plans: Vec<&ExamPlan> = s
        .plans
        .iter()
        .filter(|p| p.status != "done" && p.status != "cancelled")
        .collect();
    plans.sort_by_key(|p| p.exam_date.clone());
    if plans.is_empty() {
        out.push_str("NO EXAM PLANS YET. When the student mentions a test, open one and ask about study hall + early out.\n");
    } else {
        out.push_str("EXAM PLANS:\n");
        for p in plans.iter().take(10) {
            out.push_str(&format!(
                "- {} · {} · {} · status {}\n",
                p.title,
                if p.exam_date.is_empty() {
                    "date unknown"
                } else {
                    &p.exam_date
                },
                p.subject_id
                    .as_deref()
                    .and_then(|id| data.subject(id))
                    .map(|s| s.name.as_str())
                    .unwrap_or("no class"),
                p.status
            ));
            if !p.early_out_advice.is_empty() {
                out.push_str(&format!("  Advice: {}\n", p.early_out_advice));
            }
        }
    }
    let mut upcoming: Vec<String> = data
        .events
        .iter()
        .filter(|e| e.kind == "commitment" && !e.completed && e.date >= today)
        .take(8)
        .map(|e| format!("{} {}", e.date, e.title))
        .collect();
    if !upcoming.is_empty() {
        out.push_str(&format!("COMMITMENTS: {}.\n", upcoming.join("; ")));
        upcoming.clear();
    }
    if let Some(next) = s
        .messages
        .iter()
        .filter(|m| m.status == "pending")
        .min_by_key(|m| m.deliver_at)
    {
        let d = Local
            .timestamp_opt(next.deliver_at, 0)
            .single()
            .map(|x| x.format("%a %b %-d, %-I:%M %p").to_string())
            .unwrap_or_default();
        out.push_str(&format!("NEXT CHECK-IN I'VE QUEUED: {d}.\n"));
    }
    out
}

pub fn plan_json(data: &LearnerData, p: &ExamPlan) -> Value {
    let next = data
        .scheduler
        .messages
        .iter()
        .filter(|m| m.plan_id == p.id && m.status == "pending" && m.deliver_at >= now() - 60)
        .min_by_key(|m| m.deliver_at);
    json!({
        "id": p.id,
        "title": p.title,
        "subjectId": p.subject_id,
        "subjectName": p.subject_id.as_deref().and_then(|id| data.subject(id)).map(|s| s.name.clone()),
        "eventId": p.event_id,
        "examDate": p.exam_date,
        "daysUntil": if p.exam_date.is_empty() { None } else { Some(days_between(&today_local(), &p.exam_date)) },
        "status": p.status,
        "topics": p.topics,
        "earlyOutAdvice": p.early_out_advice,
        "adviceReason": p.advice_reason,
        "studyWindows": study_windows(data, p, 3),
        "nextCheckin": next.map(|m| json!({
            "id": m.id, "kind": m.kind, "body": m.body, "deliverAt": m.deliver_at,
            "at": Local.timestamp_opt(m.deliver_at, 0).single().map(|x| x.format("%a %b %-d, %-I:%M %p").to_string()),
        })),
    })
}

/// Dashboard/`/api/week` payload.
pub fn summary(data: &LearnerData) -> Value {
    let mut plans: Vec<Value> = data
        .scheduler
        .plans
        .iter()
        .filter(|p| p.status != "done" && p.status != "cancelled")
        .map(|p| plan_json(data, p))
        .collect();
    plans.sort_by(|a, b| {
        a["examDate"]
            .as_str()
            .unwrap_or("9999")
            .cmp(b["examDate"].as_str().unwrap_or("9999"))
    });
    let next = data
        .scheduler
        .messages
        .iter()
        .filter(|m| m.status == "pending" && m.deliver_at >= now() - 60)
        .min_by_key(|m| m.deliver_at);
    json!({
        "configured": data.scheduler.configured(),
        "schoolDays": data.scheduler.school_days,
        "schoolStart": data.scheduler.school_start,
        "schoolEnd": data.scheduler.school_end,
        "studyHalls": data.scheduler.study_halls,
        "earlyOut": data.scheduler.early_out,
        "plans": plans,
        "pendingCount": data.scheduler.messages.iter().filter(|m| m.status == "pending").count(),
        "nextCheckin": next.map(|m| json!({
            "id": m.id, "kind": m.kind, "body": m.body, "deliverAt": m.deliver_at,
            "at": Local.timestamp_opt(m.deliver_at, 0).single().map(|x| x.format("%a %b %-d, %-I:%M %p").to_string()),
        })),
        "pauseUntil": data.scheduler.pause_until,
    })
}

/// Save structured schedule fields from the tool. Returns true when anything changed.
pub fn save_schedule(
    data: &mut LearnerData,
    school_days: Vec<String>,
    school_start: &str,
    school_end: &str,
    study_hall: Option<StudyHall>,
    early_out: Option<EarlyOut>,
    notes: &str,
) -> bool {
    let mut changed = false;
    let s = &mut data.scheduler;
    let school_days: Vec<String> = school_days.iter().map(|d| normalize_day(d)).collect();
    let study_hall = study_hall.map(|mut h| {
        h.days = h.days.iter().map(|d| normalize_day(d)).collect();
        h
    });
    if !school_days.is_empty() && s.school_days != school_days {
        s.school_days = school_days;
        changed = true;
    }
    if !school_start.is_empty() && s.school_start != school_start {
        s.school_start = school_start.into();
        changed = true;
    }
    if !school_end.is_empty() && s.school_end != school_end {
        s.school_end = school_end.into();
        changed = true;
    }
    if let Some(h) = study_hall {
        if upsert_hall(&mut s.study_halls, h) {
            changed = true;
        }
    }
    if let Some(e) = early_out {
        if s.early_out.available != e.available
            || s.early_out.time != e.time
            || s.early_out.days != e.days
        {
            s.early_out = e;
            changed = true;
        }
    }
    if !notes.trim().is_empty() && s.notes != notes.trim() {
        s.notes = notes.trim().into();
        changed = true;
    }
    if changed {
        s.updated_at = now();
    }
    changed
}

/// Pause/resume proactive scheduler messages. The UI exposes this as "Not now".
pub fn set_pause(data: &mut LearnerData, until: i64) {
    data.scheduler.pause_until = until;
    data.scheduler.updated_at = now();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learner::{CalendarEvent, Subject};

    fn learner() -> LearnerData {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        d
    }

    #[test]
    fn detects_an_exam_mention_and_date() {
        let d = learner();
        let hit = detect_exam(&d, "I have a Government exam on Friday", Some("gov"));
        assert!(hit.is_some());
        let (title, date, _, subjects) = hit.unwrap();
        assert!(title.to_lowercase().contains("government"));
        assert!(!date.is_empty());
        assert_eq!(subjects, vec!["gov"]);
    }

    #[test]
    fn quiz_me_is_not_an_exam_mention() {
        let d = learner();
        assert!(detect_exam(&d, "quiz me on Federalist 51", Some("gov")).is_none());
    }

    #[test]
    fn captures_study_hall_and_early_out() {
        let mut d = learner();
        assert!(capture_schedule_answer(
            &mut d,
            "I have study hall Wednesday and Friday 2nd period from 10:15 to 11:00. I take senior early out at 12:30."
        ));
        assert_eq!(d.scheduler.study_halls.len(), 1);
        assert!(d.scheduler.early_out.available);
        assert_eq!(d.scheduler.early_out.time, "12:30");
    }

    #[test]
    fn creates_plan_and_schedules_checkins() {
        let mut d = learner();
        let date = add_days(&today_local(), 10);
        ensure_intake(&mut d, Some("gov"), None, "Government exam", &date, &[]);
        assert_eq!(d.scheduler.plans.len(), 1);
        let revised = replan(&mut d);
        assert!(revised > 0);
        assert!(d.scheduler.messages.iter().any(|m| m.kind == "week"));
        assert!(d.scheduler.messages.iter().any(|m| m.kind == "day_before"));
        let plan = &d.scheduler.plans[0];
        assert!(!plan.early_out_advice.is_empty());
        // Replanning is idempotent: it updates pending messages, never duplicates them.
        let before = d.scheduler.messages.len();
        replan(&mut d);
        assert_eq!(before, d.scheduler.messages.len());
    }

    #[test]
    fn revises_when_study_hall_arrives() {
        let mut d = learner();
        let date = add_days(&today_local(), 6);
        ensure_intake(&mut d, Some("gov"), None, "Government exam", &date, &[]);
        replan(&mut d);
        let before = d
            .scheduler
            .messages
            .iter()
            .find(|m| m.kind == "three_day")
            .map(|m| m.body.clone())
            .unwrap_or_default();
        capture_schedule_answer(
            &mut d,
            "I have study hall Monday and Wednesday 2nd period 10:15-11:00",
        );
        replan(&mut d);
        let after = d
            .scheduler
            .messages
            .iter()
            .find(|m| m.kind == "three_day")
            .map(|m| m.body.clone())
            .unwrap_or_default();
        assert_ne!(before, after);
        assert!(after.contains("study hall") || after.contains("Free windows"));
    }

    #[test]
    fn rerunning_preparation_does_not_duplicate_a_plan() {
        let mut d = learner();
        let date = add_days(&today_local(), 5);
        ensure_intake(&mut d, Some("gov"), None, "Gov exam", &date, &[]);
        ensure_intake(&mut d, Some("gov"), None, "AP Government exam", &date, &[]);
        assert_eq!(d.scheduler.plans.len(), 1);
    }

    #[test]
    fn long_weekday_names_are_normalized_for_study_windows() {
        let mut d = learner();
        save_schedule(
            &mut d,
            vec!["Monday".into(), "Tuesday".into()],
            "",
            "",
            Some(StudyHall {
                label: "Study hall".into(),
                days: vec!["Wednesday".into()],
                start: "10:15".into(),
                end: "11:00".into(),
            }),
            None,
            "",
        );
        assert_eq!(d.scheduler.study_halls[0].days, vec!["Wed"]);
    }

    #[test]
    fn consultation_respects_conflicts() {
        let mut d = learner();
        let today = chrono::Local::now().date_naive();
        let tomorrow = today + chrono::Duration::days(1);
        d.scheduler.study_halls.push(StudyHall {
            label: "2nd period".into(),
            days: vec![tomorrow.format("%a").to_string()],
            start: "10:15".into(),
            end: "11:00".into(),
        });
        d.events.push(CalendarEvent {
            id: "ev1".into(),
            title: "Assembly".into(),
            date: tomorrow.format("%Y-%m-%d").to_string(),
            start_time: Some("10:00".into()),
            end_time: Some("11:30".into()),
            kind: "commitment".into(),
            source: "user".into(),
            confirmed: true,
            ..Default::default()
        });
        let plan = ExamPlan {
            id: "p1".into(),
            title: "Gov exam".into(),
            exam_date: add_days(&today_local(), 5),
            ..Default::default()
        };
        let windows = study_windows(&d, &plan, 3);
        assert!(!windows.iter().any(|w| w.contains("10:15")));
    }

    #[test]
    fn delivery_marks_sent_and_posts_a_message() {
        let mut d = learner();
        // Quiet hours are time-of-day dependent; a test must not fail at night.
        d.agent.quiet_start = "00:00".into();
        d.agent.quiet_end = "00:00".into();
        d.scheduler.messages.push(ScheduledMessage {
            id: "m1".into(),
            plan_id: "p1".into(),
            kind: "plan".into(),
            body: "Here is the plan.".into(),
            deliver_at: now() - 10,
            status: "pending".into(),
            ..Default::default()
        });
        assert!(deliver_due(&mut d));
        assert_eq!(d.scheduler.messages[0].status, "sent");
        let thread = d.threads.get(SCHEDULER_THREAD).unwrap();
        assert!(thread.messages.iter().any(|m| m.proactive));
    }
}
