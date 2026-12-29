//! Keeps the interest feed fresh.
//!
//! The feed itself is built in `feed.rs`; this file only decides when: once per local day
//! (prepared during quiet hours), again when it has gone stale, and only for people who are
//! actually using Chalk, so it stays cheap.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use chrono::{FixedOffset, Local, Timelike, Utc};

use crate::{
    AppState, feed,
    learner::{add_days, now},
    workspace,
};

const RETRY_SECS: i64 = 10 * 60;
/// A ready feed is refreshed on its own at most this often, and only for someone who has used
/// Chalk in the last two days. (They can always pull to refresh.)
const REFRESH_SECS: i64 = 12 * 60 * 60;
const ACTIVE_WINDOW_SECS: i64 = 2 * 24 * 60 * 60;

static PREPARING: AtomicBool = AtomicBool::new(false);

pub fn spawn(st: Arc<AppState>) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(12)).await;
        loop {
            tick(&st);
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
}

fn tick(st: &Arc<AppState>) {
    for username in st.learners.list_users().unwrap_or_default() {
        let Ok((enabled, quiet_start, quiet_end, tz_minutes, last_user, feed)) =
            st.learners.read(&username, |d| {
                (
                    d.settings.feed_enabled,
                    d.settings.quiet_start.clone(),
                    d.settings.quiet_end.clone(),
                    d.settings.tz_offset_minutes,
                    d.life.last_user_at,
                    d.feed.clone(),
                )
            })
        else {
            continue;
        };
        let at = now();
        // Someone who has not opened Chalk for days gets no feed prepared: nobody is reading it.
        if !enabled || last_user == 0 || at - last_user >= ACTIVE_WINDOW_SECS {
            continue;
        }
        let tz = offset_from_minutes(tz_minutes);
        let target = target_date(&quiet_start, &quiet_end, tz);
        let due = feed.date != target
            || feed.version < feed::FEED_VERSION
            || (feed.status != "ready" && at - feed.generated_at > RETRY_SECS);
        let stale = feed.status == "ready"
            && !quiet_now(&quiet_start, &quiet_end, tz)
            && at - feed.generated_at > REFRESH_SECS;
        if !(due || stale) || PREPARING.swap(true, Ordering::SeqCst) {
            continue;
        }
        let st = st.clone();
        tokio::spawn(async move {
            prepare(&st, &username, &target).await;
            PREPARING.store(false, Ordering::SeqCst);
        });
    }
}

async fn prepare(st: &Arc<AppState>, username: &str, target: &str) {
    let _ = st.learners.update(username, |d| {
        d.feed.status = "refreshing".into();
        d.feed.generated_at = now();
        Ok(())
    });
    let Ok(data) = st.learners.read(username, |d| d.clone()) else {
        return;
    };
    match feed::build(st, &data, target).await {
        Ok(built) => {
            let explicit = feed::explicit_topics(&data);
            let _ = st.learners.update(username, move |d| {
                // Votes made while this was being built stay on stories that are still here.
                let votes: std::collections::HashMap<String, String> = d
                    .feed
                    .items
                    .iter()
                    .filter(|i| !i.vote.is_empty())
                    .map(|i| (i.url.clone(), i.vote.clone()))
                    .collect();
                d.feed = built.feed.clone();
                for item in &mut d.feed.items {
                    if let Some(v) = votes.get(&item.url) {
                        item.vote = v.clone();
                    }
                }
                feed::absorb(&mut d.feed_taste, &explicit, &built);
                Ok(())
            });
        }
        Err(e) => {
            eprintln!("feed {username}: {e}");
            let _ = st.learners.update(username, |d| {
                // Keep what the person already has; just say the refresh did not finish.
                d.feed.status = if d.feed.items.is_empty() { "failed" } else { "ready" }.into();
                d.feed.generated_at = now();
                Ok(())
            });
        }
    }
}

/// Rebuild the feed on demand. Unlike the background tick this ignores the existing date, so
/// the Refresh button always produces a new feed.
pub fn refresh(st: &Arc<AppState>, username: &str) {
    let st = st.clone();
    let username = username.to_string();
    tokio::spawn(async move {
        if !acquire().await {
            return;
        }
        let (start, end, tz_minutes) = st
            .learners
            .read(&username, |d| {
                (
                    d.settings.quiet_start.clone(),
                    d.settings.quiet_end.clone(),
                    d.settings.tz_offset_minutes,
                )
            })
            .unwrap_or_else(|_| ("22:00".to_string(), "07:00".to_string(), None));
        let target = target_date(&start, &end, offset_from_minutes(tz_minutes));
        prepare(&st, &username, &target).await;
        PREPARING.store(false, Ordering::SeqCst);
    });
}

async fn acquire() -> bool {
    for _ in 0..240 {
        if !PREPARING.swap(true, Ordering::SeqCst) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

fn offset_from_minutes(minutes: Option<i32>) -> FixedOffset {
    let minutes = minutes
        .unwrap_or_else(|| Local::now().offset().local_minus_utc() / 60)
        .clamp(-14 * 60, 14 * 60);
    FixedOffset::east_opt(minutes * 60)
        .unwrap_or_else(|| FixedOffset::east_opt(0).expect("UTC offset is valid"))
}

fn target_date(quiet_start: &str, quiet_end: &str, tz: FixedOffset) -> String {
    let now = Utc::now().with_timezone(&tz);
    let now_min = now.hour() as i32 * 60 + now.minute() as i32;
    let today = now.format("%Y-%m-%d").to_string();
    match (
        workspace::minutes_of(quiet_start),
        workspace::minutes_of(quiet_end),
    ) {
        (Some(start), Some(end)) if start > end && now_min >= start => add_days(&today, 1),
        _ => today,
    }
}

fn quiet_now(quiet_start: &str, quiet_end: &str, tz: FixedOffset) -> bool {
    let now = Utc::now().with_timezone(&tz);
    let at = now.hour() as i32 * 60 + now.minute() as i32;
    let (Some(start), Some(end)) = (
        workspace::minutes_of(quiet_start),
        workspace::minutes_of(quiet_end),
    ) else {
        return false;
    };
    if start <= end {
        at >= start && at < end
    } else {
        at >= start || at < end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_quiet_times_mean_no_quiet_hours() {
        assert!(!quiet_now("08:00", "08:00", offset_from_minutes(Some(0))));
    }

    #[test]
    fn target_is_a_date() {
        assert_eq!(target_date("22:00", "07:00", offset_from_minutes(None)).len(), 10);
    }
}
