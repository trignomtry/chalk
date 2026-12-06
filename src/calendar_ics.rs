//! Optional calendar integration over iCalendar (ICS).
//!
//! Google, Apple and Outlook all expose a private "secret address in iCal format" link. Pasting
//! that link into Settings gives Chalk a read-only view of the real calendar. Chalk also exports
//! its own events as a standards-compliant `.ics` file, so the sync can be one-way or two-way
//! depending on how the person sets it up.

use std::{sync::Arc, time::Duration};

use chrono::{Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

use crate::{
    AppState,
    learner::{CalendarEvent, LearnerData, new_id, now},
};

pub async fn sync(st: &Arc<AppState>, username: &str) -> Result<usize, String> {
    let feed = st
        .learners
        .read(username, |d| d.life.calendar_feed_url.clone())
        .map_err(|e| e.to_string())?;
    if feed.trim().is_empty() {
        return Err("Add a private iCal address in Settings first.".into());
    }
    let response = st
        .http
        .get(feed.trim())
        .header(
            reqwest::header::USER_AGENT,
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Chalk/0.1",
        )
        .header(reqwest::header::ACCEPT, "text/calendar,text/plain,*/*")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("Couldn't reach the calendar feed: {}", e.without_url()))?;
    if !response.status().is_success() {
        return Err(format!(
            "The calendar feed returned HTTP {}.",
            response.status()
        ));
    }
    let body = response.bytes().await.map_err(|e| e.to_string())?;
    if body.len() > 8_000_000 {
        return Err("That calendar feed is too large.".into());
    }
    let text = String::from_utf8_lossy(&body);
    let parsed = parse_ics(&text);
    if parsed.is_empty() {
        return Err("No events were found in that calendar feed.".into());
    }
    let count = parsed.len();
    let result = st.learners.update(username, |data| {
        let t = now();
        for mut incoming in parsed.clone() {
            if let Some(existing) = data.events.iter_mut().find(|e| {
                e.external_id.as_deref() == incoming.external_id.as_deref() && e.source == "ics"
            }) {
                let completed = existing.completed;
                let local_notes = existing.notes.clone();
                incoming.id = existing.id.clone();
                incoming.created_at = existing.created_at;
                incoming.completed = completed;
                if incoming.notes.is_empty() {
                    incoming.notes = local_notes;
                }
                *existing = incoming;
            } else {
                data.events.push(incoming);
            }
        }
        data.life.calendar_feed_last_sync = t;
        data.life.calendar_feed_status = format!("Synced {count} events");
        data.updated_at = t;
        Ok(())
    });
    result.map_err(|e| e.to_string())?;
    Ok(count)
}

/// Parse VEVENT blocks into Chalk calendar events. Deliberately handles the common subset:
/// all-day and timed events, location, description, and daily/weekly recurrence.
pub fn parse_ics(text: &str) -> Vec<CalendarEvent> {
    let unfolded = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace("\n ", "")
        .replace("\n\t", "");
    let mut events = Vec::new();
    let mut in_event = false;
    let mut props: Vec<(String, String)> = Vec::new();
    for line in unfolded.lines() {
        let line = line.trim_end();
        if line.eq_ignore_ascii_case("BEGIN:VEVENT") {
            in_event = true;
            props.clear();
            continue;
        }
        if line.eq_ignore_ascii_case("END:VEVENT") {
            if in_event {
                if let Some(event) = event_from_props(&props) {
                    events.push(event);
                }
            }
            in_event = false;
            continue;
        }
        if !in_event {
            continue;
        }
        if let Some((key, value)) = split_property(line) {
            props.push((key, value));
        }
    }
    events
}

fn split_property(line: &str) -> Option<(String, String)> {
    let (head, value) = line.split_once(':')?;
    let key = head.split(';').next()?.trim().to_uppercase();
    Some((key, value.to_string()))
}

fn prop<'a>(props: &'a [(String, String)], key: &str) -> Option<&'a str> {
    props
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn event_from_props(props: &[(String, String)]) -> Option<CalendarEvent> {
    let summary = prop(props, "SUMMARY").map(unescape_ics).unwrap_or_default();
    if summary.trim().is_empty() {
        return None;
    }
    if prop(props, "STATUS").is_some_and(|s| s.trim().eq_ignore_ascii_case("CANCELLED")) {
        return None;
    }
    let start_raw = prop(props, "DTSTART")?;
    let (date, start_time) = parse_ics_datetime(start_raw)?;
    let end_time = prop(props, "DTEND")
        .and_then(parse_ics_datetime)
        .filter(|(d, _)| d == &date)
        .and_then(|(_, t)| t)
        .or_else(|| {
            prop(props, "DURATION").and_then(|dur| {
                start_time
                    .as_deref()
                    .and_then(|start| add_duration(start, dur))
            })
        });
    let uid = prop(props, "UID").unwrap_or("").trim().to_string();
    let external_id = if uid.is_empty() {
        Some(format!("ics:{}:{}", summary, date))
    } else {
        Some(format!("ics:{uid}"))
    };
    let recurrence = prop(props, "RRULE")
        .map(|r| {
            let upper = r.to_uppercase();
            if upper.contains("FREQ=DAILY") {
                "daily"
            } else if upper.contains("FREQ=WEEKLY") {
                "weekly"
            } else if upper.contains("FREQ=MONTHLY") {
                "monthly"
            } else {
                "none"
            }
        })
        .unwrap_or("none")
        .to_string();
    let recurrence_until = prop(props, "RRULE").and_then(|r| {
        r.split(';').find_map(|part| {
            part.strip_prefix("UNTIL=")
                .and_then(|v| parse_ics_datetime(v).map(|(d, _)| d))
        })
    });
    let description = prop(props, "DESCRIPTION")
        .map(unescape_ics)
        .unwrap_or_default();
    let location = prop(props, "LOCATION")
        .map(unescape_ics)
        .unwrap_or_default();
    let kind = infer_kind(&summary);
    let t = now();
    Some(CalendarEvent {
        id: new_id("ev"),
        title: summary.chars().take(180).collect(),
        date,
        start_time,
        end_time,
        kind,
        subject_id: None,
        notes: description.chars().take(1000).collect(),
        source: "ics".into(),
        updated_by: Some("ics".into()),
        confirmed: true,
        recurrence,
        recurrence_until,
        reminder_minutes: None,
        completed: false,
        external_id,
        subtasks: Vec::new(),
        document_ids: Vec::new(),
        location: location.chars().take(300).collect(),
        created_at: t,
        updated_at: t,
    })
}

fn infer_kind(summary: &str) -> String {
    let s = summary.to_lowercase();
    if s.contains("birthday") || s.contains("anniversary") || s.contains("dinner") {
        "personal".into()
    } else if s.contains("flight") || s.contains("train") || s.contains("pickup") {
        "travel".into()
    } else if s.contains("due") || s.contains("deadline") || s.contains("submit") {
        "deadline".into()
    } else if s.contains("meeting")
        || s.contains("appointment")
        || s.contains("call")
        || s.contains("dentist")
        || s.contains("doctor")
    {
        "appointment".into()
    } else if s.contains("focus")
        || s.contains("deep work")
        || s.contains("workout")
        || s.contains("gym")
    {
        "focus".into()
    } else {
        "other".into()
    }
}

fn parse_ics_datetime(raw: &str) -> Option<(String, Option<String>)> {
    let raw = raw.trim();
    if raw.len() == 8 && raw.chars().all(|c| c.is_ascii_digit()) {
        let d = NaiveDate::parse_from_str(raw, "%Y%m%d").ok()?;
        return Some((d.format("%Y-%m-%d").to_string(), None));
    }
    let cleaned = raw.trim_end_matches('Z');
    let formats = ["%Y%m%dT%H%M%S", "%Y%m%dT%H%M"];
    for fmt in formats {
        if let Ok(dt) = NaiveDateTime::parse_from_str(cleaned, fmt) {
            if raw.ends_with('Z') {
                let utc = Utc.from_utc_datetime(&dt);
                let local = utc.with_timezone(&Local);
                return Some((
                    local.format("%Y-%m-%d").to_string(),
                    Some(local.format("%H:%M").to_string()),
                ));
            }
            return Some((
                dt.date().format("%Y-%m-%d").to_string(),
                Some(dt.time().format("%H:%M").to_string()),
            ));
        }
    }
    None
}

fn add_duration(start: &str, duration: &str) -> Option<String> {
    let duration = duration.trim().to_uppercase();
    let minutes: i64 = duration
        .trim_start_matches("PT")
        .split(|c: char| !c.is_ascii_digit())
        .find_map(|n| n.parse().ok())?;
    let t = NaiveTime::parse_from_str(start, "%H:%M").ok()?;
    let dt = NaiveDateTime::new(Local::now().date_naive(), t) + chrono::Duration::minutes(minutes);
    Some(dt.time().format("%H:%M").to_string())
}

fn unescape_ics(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape_ics(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace(',', "\\,")
        .replace(';', "\\;")
}

pub fn export(data: &LearnerData) -> String {
    let mut out = String::new();
    out.push_str("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Chalk//Life assistant//EN\r\nCALSCALE:GREGORIAN\r\n");
    let stamp = Local::now().format("%Y%m%dT%H%M%S").to_string();
    for e in &data.events {
        out.push_str("BEGIN:VEVENT\r\n");
        out.push_str(&format!("UID:{}\r\n", escape_ics(&e.id)));
        out.push_str(&format!("DTSTAMP:{stamp}\r\n"));
        let date = e.date.replace('-', "");
        match &e.start_time {
            Some(start) => {
                out.push_str(&format!("DTSTART:{date}T{}\r\n", start.replace(':', "")));
                let end = e.end_time.clone().or_else(|| add_duration(start, "PT60M"));
                if let Some(end) = end {
                    out.push_str(&format!("DTEND:{date}T{}\r\n", end.replace(':', "")));
                }
            }
            None => {
                out.push_str(&format!("DTSTART;VALUE=DATE:{date}\r\n"));
            }
        }
        out.push_str(&format!("SUMMARY:{}\r\n", escape_ics(&e.title)));
        if !e.notes.trim().is_empty() {
            out.push_str(&format!("DESCRIPTION:{}\r\n", escape_ics(&e.notes)));
        }
        if !e.location.trim().is_empty() {
            out.push_str(&format!("LOCATION:{}\r\n", escape_ics(&e.location)));
        }
        match e.recurrence.as_str() {
            "daily" => out.push_str("RRULE:FREQ=DAILY\r\n"),
            "weekly" => out.push_str("RRULE:FREQ=WEEKLY\r\n"),
            "weekdays" => out.push_str("RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR\r\n"),
            _ => {}
        }
        if e.completed {
            out.push_str("X-CHALK-COMPLETED:TRUE\r\n");
        }
        out.push_str("END:VEVENT\r\n");
    }
    out.push_str("END:VCALENDAR\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_timed_event() {
        let ics = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:abc\nSUMMARY:Dentist\nDTSTART:20261205T153000\nDTEND:20261205T163000\nLOCATION:123 Main St\nEND:VEVENT\nEND:VCALENDAR";
        let events = parse_ics(ics);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "Dentist");
        assert_eq!(events[0].date, "2026-12-05");
        assert_eq!(events[0].start_time.as_deref(), Some("15:30"));
        assert_eq!(events[0].end_time.as_deref(), Some("16:30"));
    }

    #[test]
    fn parses_an_all_day_event() {
        let ics =
            "BEGIN:VEVENT\nUID:xyz\nSUMMARY:Birthday\nDTSTART;VALUE=DATE:20261212\nEND:VEVENT";
        let events = parse_ics(ics);
        assert_eq!(events[0].date, "2026-12-12");
        assert!(events[0].start_time.is_none());
    }

    #[test]
    fn exports_a_valid_calendar() {
        let data = LearnerData::fresh("x");
        let out = export(&data);
        assert!(out.contains("BEGIN:VCALENDAR"));
        assert!(out.contains("END:VCALENDAR"));
    }
}
