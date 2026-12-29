//! Routines Chalk may offer, once.
//!
//! Nothing here runs by default. A suggestion is an example of something Chalk could do on a
//! schedule. Saying yes turns it into an ordinary follow-up, which the person can change or stop
//! by asking in chat. Saying no is final: it is never offered again.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path as AxumPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::Duration;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState, auth, json_error,
    learner::{LearnerData, ScheduledTask, local_now, new_id, now},
    unauthorized,
};

/// Messages the person must have sent in the main chat before Chalk offers anything.
const MIN_MESSAGES: usize = 4;

struct Suggestion {
    id: &'static str,
    title: &'static str,
    body: &'static str,
    /// The follow-up created on yes.
    prompt: &'static str,
    hour: u32,
    recurrence: &'static str,
    accepted: &'static str,
}

const CATALOG: &[Suggestion] = &[Suggestion {
    id: "morning-rundown",
    title: "Want a quick rundown each morning?",
    body: "I could text you at 8 with what’s on your calendar and anything still open. Totally optional.",
    prompt: "Send a short, friendly morning rundown: what is on the calendar today and any open tasks worth knowing about. If there is nothing on, stay quiet.",
    hour: 8,
    recurrence: "daily",
    accepted: "You got it. I’ll text you around 8 each morning. Just tell me if you want to change it or stop.",
}];

/// The one suggestion worth showing now, or `null`.
pub fn pending(data: &LearnerData) -> Value {
    if !data.settings.proactive_enabled {
        return Value::Null;
    }
    let sent = data
        .thread(None)
        .map(|t| t.messages.iter().filter(|m| m.role == "user").take(MIN_MESSAGES).count())
        .unwrap_or(0);
    if sent < MIN_MESSAGES {
        return Value::Null;
    }
    CATALOG
        .iter()
        .find(|s| !data.life.suggestions.contains_key(s.id))
        .map(|s| json!({ "id": s.id, "title": s.title, "body": s.body }))
        .unwrap_or(Value::Null)
}

fn respond(data: &mut LearnerData, s: &Suggestion, yes: bool) {
    // The first answer stands: a double tap or a second device must not schedule it twice.
    if data.life.suggestions.contains_key(s.id) {
        return;
    }
    data.life
        .suggestions
        .insert(s.id.into(), if yes { "accepted" } else { "declined" }.into());
    if !yes {
        return;
    }
    let local = local_now(data);
    let mut first = local
        .date_naive()
        .and_hms_opt(s.hour, 0, 0)
        .and_then(|t| t.and_local_timezone(local.timezone()).single())
        .unwrap_or(local);
    if first <= local {
        first += Duration::days(1);
    }
    data.scheduled_tasks.push(ScheduledTask {
        id: new_id("task"),
        prompt: s.prompt.into(),
        at: first.timestamp(),
        recurrence: s.recurrence.into(),
        notify: true,
        created_at: now(),
        source: "user".into(),
        ..Default::default()
    });
}

#[derive(Deserialize)]
pub struct Answer {
    accept: bool,
}

/// `POST /api/suggestions/{id}` `{accept}`
pub async fn answer(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Answer>,
) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else {
        return unauthorized();
    };
    let Some(s) = CATALOG.iter().find(|s| s.id == id) else {
        return json_error(StatusCode::NOT_FOUND, "That suggestion is gone.");
    };
    match st.learners.update(&user.username, |d| {
        respond(d, s, body.accept);
        Ok(())
    }) {
        Ok(()) => Json(json!({
            "ok": true,
            "message": if body.accept { s.accepted } else { "" },
        }))
        .into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learner::StoredMessage;

    fn chatty() -> LearnerData {
        let mut d = LearnerData::fresh("sam");
        for i in 0..MIN_MESSAGES {
            d.thread_mut(None).messages.push(StoredMessage {
                id: format!("m{i}"),
                role: "user".into(),
                content: "hi".into(),
                ..Default::default()
            });
        }
        d
    }

    #[test]
    fn nothing_is_offered_to_someone_who_just_arrived() {
        assert!(pending(&LearnerData::fresh("sam")).is_null());
        assert_eq!(pending(&chatty())["id"], "morning-rundown");
    }

    #[test]
    fn a_no_is_final_and_schedules_nothing() {
        let mut d = chatty();
        respond(&mut d, &CATALOG[0], false);
        assert!(pending(&d).is_null());
        assert!(d.scheduled_tasks.is_empty());
        // The answer survives being saved, and a stray later yes does not undo it.
        let mut d: LearnerData = serde_json::from_value(serde_json::to_value(&d).unwrap()).unwrap();
        respond(&mut d, &CATALOG[0], true);
        assert!(pending(&d).is_null());
        assert!(d.scheduled_tasks.is_empty());
    }

    #[test]
    fn a_yes_schedules_one_daily_text_at_eight_local() {
        let mut d = chatty();
        d.settings.tz_offset_minutes = Some(-300);
        respond(&mut d, &CATALOG[0], true);
        respond(&mut d, &CATALOG[0], true);
        assert_eq!(d.scheduled_tasks.len(), 1);
        let t = &d.scheduled_tasks[0];
        assert!(t.at > now() && t.at <= now() + 86_400);
        assert_eq!((t.at - 300 * 60).rem_euclid(86_400), 8 * 3600);
        assert_eq!(t.recurrence, "daily");
    }
}
