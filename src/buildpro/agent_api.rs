//! What the Chalk Desktop Agent calls: `claim`, `hello`, `commands` (long-poll) and `events`.
//!
//! Every route except `claim` authenticates with the device token, and **every** route (claim
//! included) also asks the entitlement store whether the owner is still an active Chalk Pro
//! person: a suspension or revocation reaches the agent as `403 pro_suspended` / `pro_required`
//! with a sentence it can show, on the very next call. Nothing the agent sends can influence that
//! decision.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Json,
    extract::{ConnectInfo, Query, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use chalk_protocol::{
    ClaimRequest, ClaimResponse, CommandBatch, DEFAULT_POLL_SECS, EventBatch, Hello, MAX_EVENT_BATCH, PROTOCOL_VERSION,
};
use serde::Deserialize;
use serde_json::json;

use super::{Deps, ProState, devices::{AuthFail, MAX_DEVICES, clip}, dispatch, err, err_with, pro_denied_for_agent, pro_state};
use crate::AppState;

/// Longest a command long-poll is held open.
pub const MAX_POLL_SECS: u64 = 30;
/// Pairing attempts per address in `CLAIM_WINDOW`.
const CLAIM_ATTEMPTS: usize = 10;
const CLAIM_WINDOW: Duration = Duration::from_secs(600);

pub(crate) fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim()).filter(|t| !t.is_empty())
}

fn bad_json(e: JsonRejection) -> Response {
    let status = if e.status() == StatusCode::PAYLOAD_TOO_LARGE { StatusCode::PAYLOAD_TOO_LARGE } else { StatusCode::BAD_REQUEST };
    err(status, "bad_request", "The request was not valid JSON of the expected shape.")
}

/// The refusal for an agent whose protocol this server cannot serve.
fn protocol_mismatch(theirs: u32) -> Response {
    let message = if theirs < PROTOCOL_VERSION {
        "This version of the Chalk Desktop Agent is out of date. Update it, then try again."
    } else {
        "This Chalk server is older than your Chalk Desktop Agent and cannot work with it yet. Use an older agent or wait for the server to be updated."
    };
    err_with(
        StatusCode::UPGRADE_REQUIRED,
        "protocol_mismatch",
        message,
        json!({ "serverProtocol": PROTOCOL_VERSION, "agentProtocol": theirs }),
    )
}

/// An agent that is signed in: which computer and whose.
pub(crate) struct Agent {
    pub device_id: String,
}

/// Device token → computer, then the owner's Chalk Pro standing. The response is what to send.
pub(crate) fn authenticate(st: &Arc<AppState>, headers: &HeaderMap) -> Result<Agent, Response> {
    let Some(token) = bearer(headers) else {
        return Err(err(StatusCode::UNAUTHORIZED, "invalid_token", "Send the device token as a Bearer token."));
    };
    let found = st.buildpro.read(|c, _| {
        c.authenticate(token).map(|id| {
            let owner = c.devices.get(&id).map(|d| d.username.clone()).unwrap_or_default();
            (id, owner)
        })
    });
    let (device_id, owner) = match found {
        Ok(x) => x,
        Err(AuthFail::Invalid) => {
            return Err(err(StatusCode::UNAUTHORIZED, "invalid_token", "This device token is not valid. Pair the computer again."));
        }
        Err(AuthFail::Revoked) => {
            return Err(err(
                StatusCode::UNAUTHORIZED,
                "device_revoked",
                "This computer was disconnected from Chalk. Run the pairing command again with a new code to reconnect it.",
            ));
        }
    };
    match pro_state(&st.entitlements, &owner) {
        ProState::Active => Ok(Agent { device_id }),
        other => {
            // Still counts as contact: the computer is there, it just may not work.
            st.buildpro.run(|c, now| c.touch(&device_id, now));
            Err(pro_denied_for_agent(other))
        }
    }
}

/// `POST /api/agent/claim`: the one unauthenticated agent route. Trades a pairing code for a
/// device token. Rate limited per address; a wrong code, an expired one and a used one all answer
/// the same.
pub async fn claim(
    State(st): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Result<Json<ClaimRequest>, JsonRejection>,
) -> Response {
    let key = format!("buildpro-claim:{}", crate::auth::client_ip(&headers, peer));
    if let Some(wait) = st.limiter.blocked(&key, CLAIM_ATTEMPTS, CLAIM_WINDOW) {
        let secs = wait.as_secs().max(1);
        let mut resp = err_with(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many pairing attempts. Wait a few minutes, then try again with a fresh code.",
            json!({ "retryAfter": secs }),
        );
        if let Ok(v) = secs.to_string().parse() {
            resp.headers_mut().insert(header::RETRY_AFTER, v);
        }
        return resp;
    }
    st.limiter.hit(&key);
    let Json(req) = match body {
        Ok(b) => b,
        Err(e) => return bad_json(e),
    };
    // Before the code is spent, so an out-of-date agent can update and use the same code.
    if req.protocol != PROTOCOL_VERSION {
        return protocol_mismatch(req.protocol);
    }
    let name = clip(&req.device_name, 60);
    let name = if name.is_empty() { "My computer".to_string() } else { name };
    let platform = clip(&req.platform, 40);
    let version = clip(&req.agent_version, 40);
    let outcome = st.buildpro.run(|core, now| {
        let Some(user) = core.take_code(&req.code, now) else {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "invalid_code",
                "That code isn't valid or has expired. Create a new one in Chalk and try again.",
            ));
        };
        if pro_state(&st.entitlements, &user) != ProState::Active {
            return Err(pro_denied_for_agent(pro_state(&st.entitlements, &user)));
        }
        if core.active_device_count(&user) >= MAX_DEVICES {
            return Err(err(StatusCode::CONFLICT, "device_limit", "This account already has the most computers it can connect."));
        }
        let (dev, token) = core.create_device(&user, &name, &platform, &version, now);
        Ok(ClaimResponse {
            device_id: dev.id,
            token,
            username: user,
            poll_secs: DEFAULT_POLL_SECS,
            server_time: now,
        })
    });
    match outcome.0 {
        Ok(resp) => Json(resp).into_response(),
        Err(resp) => resp,
    }
}

/// `POST /api/agent/hello`
pub async fn hello(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<Hello>, JsonRejection>,
) -> Response {
    let agent = match authenticate(&st, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Json(h) = match body {
        Ok(b) => b,
        Err(e) => return bad_json(e),
    };
    if h.protocol != PROTOCOL_VERSION {
        return protocol_mismatch(h.protocol);
    }
    let deps = Deps::of(&st);
    let resp = st.buildpro.run_fx(&st, |core, now| core.hello(&deps, &agent.device_id, h, now));
    Json(resp).into_response()
}

#[derive(Deserialize)]
pub struct PollQuery {
    #[serde(default)]
    after: u64,
    wait: Option<u64>,
}

/// `GET /api/agent/commands?after=N&wait=25`: the heartbeat and the command channel. Returns as
/// soon as there is something past `after`, or empty once `wait` seconds (at most 30) have
/// passed. Everything up to `after` is acknowledged and dropped from the queue.
pub async fn commands(State(st): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<PollQuery>) -> Response {
    let agent = match authenticate(&st, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let wait = q.wait.unwrap_or(DEFAULT_POLL_SECS).min(MAX_POLL_SECS);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
    let notify = st.buildpro.notify_for(&agent.device_id);
    let deps = Deps::of(&st);
    loop {
        // Register for a wake-up *before* looking, so a command queued in between is not missed.
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let (cmds, fx) = st.buildpro.run(|core, now| {
            core.contact(&agent.device_id, now);
            core.take_commands(&deps, &agent.device_id, q.after, now)
        });
        dispatch(&st, fx);
        if !cmds.is_empty() || wait == 0 || tokio::time::Instant::now() >= deadline {
            return Json(CommandBatch { commands: cmds, server_time: st.buildpro.now() }).into_response();
        }
        tokio::select! {
            _ = &mut notified => {}
            _ = tokio::time::sleep_until(deadline) => {}
        }
        // The computer may have been disconnected, or its owner cut off, while this waited.
        if let Err(r) = authenticate(&st, &headers) {
            return r;
        }
    }
}

/// `POST /api/agent/events`: a batch of events. Re-sending is safe: per-task sequence numbers make
/// anything already applied a counted duplicate that changes nothing.
pub async fn events(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<EventBatch>, JsonRejection>,
) -> Response {
    let agent = match authenticate(&st, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Json(batch) = match body {
        Ok(b) => b,
        Err(e) => return bad_json(e),
    };
    if batch.events.len() > MAX_EVENT_BATCH {
        return err_with(
            StatusCode::PAYLOAD_TOO_LARGE,
            "batch_too_large",
            &format!("Send at most {MAX_EVENT_BATCH} events at a time."),
            json!({ "maxBatch": MAX_EVENT_BATCH }),
        );
    }
    let deps = Deps::of(&st);
    let stats = st.buildpro.run_fx(&st, |core, now| core.apply_events(&deps, &agent.device_id, batch.events, now));
    Json(json!({
        "accepted": stats.accepted,
        "duplicates": stats.duplicates,
        "rejected": stats.rejected,
        "errors": stats.errors,
    }))
    .into_response()
}
