//! Scheduled runs: an application asks (through the `schedule` capability) to be run later or
//! repeatedly, and this loop runs it. Schedules are stored with the application, count against
//! the same usage limits as button presses, and run through exactly the same sandboxed path.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, Duration as Dur, Local, NaiveTime, TimeZone, Weekday};
use crate::{AppState, learner::now};

fn parse_weekday(s: &str) -> Option<Weekday> {
    match s.trim().to_ascii_lowercase().as_str() {
        "mon" | "monday" => Some(Weekday::Mon),
        "tue" | "tues" | "tuesday" => Some(Weekday::Tue),
        "wed" | "wednesday" => Some(Weekday::Wed),
        "thu" | "thur" | "thurs" | "thursday" => Some(Weekday::Thu),
        "fri" | "friday" => Some(Weekday::Fri),
        "sat" | "saturday" => Some(Weekday::Sat),
        "sun" | "sunday" => Some(Weekday::Sun),
        _ => None,
    }
}

fn parse_time(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()
}

fn at_local(date: chrono::NaiveDate, time: NaiveTime) -> Option<DateTime<Local>> {
    Local.from_local_datetime(&date.and_time(time)).earliest()
}

/// The next run time strictly after `after` for a recurring spec (`None` for one-shot specs).
pub fn next_after(spec: &str, after: DateTime<Local>) -> Option<i64> {
    let parts: Vec<&str> = spec.split_whitespace().collect();
    match parts.as_slice() {
        ["hourly"] => Some((after + Dur::hours(1)).timestamp()),
        ["daily", t] => {
            let time = parse_time(t)?;
            let today = at_local(after.date_naive(), time)?;
            Some(if today > after {
                today
            } else {
                at_local(after.date_naive().succ_opt()?, time)?
            }
            .timestamp())
        }
        ["weekly", d, t] => {
            let (wd, time) = (parse_weekday(d)?, parse_time(t)?);
            for offset in 0..=7 {
                let date = after.date_naive() + Dur::days(offset);
                if date.weekday() == wd {
                    let at = at_local(date, time)?;
                    if at > after {
                        return Some(at.timestamp());
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// Validates a spec and returns `(first run, one_shot)`.
pub fn first_run(spec: &str, from: DateTime<Local>) -> Result<(i64, bool), String> {
    let spec = spec.trim().to_ascii_lowercase();
    let parts: Vec<&str> = spec.split_whitespace().collect();
    if let ["in", n, unit] = parts.as_slice() {
        let n: i64 = n.parse().map_err(|_| "`in` needs a whole number, e.g. \"in 30 minutes\"".to_string())?;
        let minutes = match *unit {
            "minute" | "minutes" | "min" | "mins" => n,
            "hour" | "hours" | "h" => n * 60,
            "day" | "days" => n * 1440,
            _ => return Err("use minutes, hours or days: \"in 2 hours\"".into()),
        };
        if !(1..=10_080).contains(&minutes) {
            return Err("a one-time schedule must be between 1 minute and 7 days away".into());
        }
        return Ok(((from + Dur::minutes(minutes)).timestamp(), true));
    }
    next_after(&spec, from)
        .map(|t| (t, false))
        .ok_or_else(|| "use \"hourly\", \"daily 08:00\", \"weekly mon 09:00\" or \"in 30 minutes\"".to_string())
}

/// Starts the loop that runs due schedules (every 30 seconds).
pub fn spawn(st: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        loop {
            run_due(&st).await;
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });
}

pub async fn run_due(st: &Arc<AppState>) {
    if !st.build.can_run() {
        return;
    }
    let t = now();
    for user in st.build.store.users() {
        for meta in st.build.store.list(&user) {
            if meta.status != "ready" || meta.logic_version == 0 || meta.needs_review() {
                continue;
            }
            // Running in the background is itself a permission: when it is off, nothing fires.
            if !meta.permissions.iter().any(|c| c == "schedule") {
                continue;
            }
            for sched in meta.schedules.iter().filter(|s| s.next_at > 0 && s.next_at <= t) {
                let outcome = super::runtime::run_scheduled(st, &user, &meta.id, &sched.id, &sched.action).await;
                if let Err(e) = outcome {
                    eprintln!("chalk build: scheduled run of {}/{} failed: {e}", user, meta.id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, min, 0).earliest().unwrap()
    }

    #[test]
    fn daily_and_weekly_specs_find_the_next_occurrence() {
        let from = at(2026, 12, 8, 9, 30); // a Tuesday
        let next = |s: &str| next_after(s, from).map(|t| Local.timestamp_opt(t, 0).unwrap());
        assert_eq!(next("daily 08:00").unwrap(), at(2026, 12, 9, 8, 0));
        assert_eq!(next("daily 18:15").unwrap(), at(2026, 12, 8, 18, 15));
        assert_eq!(next("weekly mon 09:00").unwrap(), at(2026, 12, 14, 9, 0));
        assert_eq!(next("weekly tue 09:00").unwrap(), at(2026, 12, 15, 9, 0));
        assert_eq!(next("weekly tue 10:00").unwrap(), at(2026, 12, 8, 10, 0));
        assert_eq!(next("hourly").unwrap(), at(2026, 12, 8, 10, 30));
        assert!(next("daily 25:00").is_none());
        assert!(next("every second").is_none());
    }

    #[test]
    fn first_run_validates_and_marks_one_shots() {
        let from = at(2026, 12, 8, 9, 30);
        let (t, one) = first_run("in 45 minutes", from).unwrap();
        assert!(one);
        assert_eq!(t, (from + Dur::minutes(45)).timestamp());
        let (_, one) = first_run("Daily 08:00", from).unwrap();
        assert!(!one);
        for bad in ["in 0 minutes", "in 99999 minutes", "in x hours", "in 5 fortnights", "whenever", "daily"] {
            assert!(first_run(bad, from).is_err(), "{bad}");
        }
    }
}
