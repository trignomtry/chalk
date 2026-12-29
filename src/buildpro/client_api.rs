//! `/api/buildpro/*`: what the web, iPhone and Mac clients call. The contract is
//! `docs/BUILD_PRO.md`; JSON is camelCase.
//!
//! Every route needs a signed-in person, and everything except [`overview`] and [`plan`] needs an
//! active Chalk Pro entitlement (`entitlements::require_feature`, decided only by the entitlement
//! store, never by anything in the request). Ids that belong to another account answer exactly as
//! ids that do not exist.

use std::{convert::Infallible, sync::Arc};

use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use chalk_protocol::{Capability, Command, Decision, GrantMode, TaskKind, TaskState};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::{
    Deps, ProState, devices::{CONTROL_TTL_SECS, clip, is_online}, dispatch, err, err_with, memory, pro_state,
    store::{Core, DeviceRec, TaskRec, valid_id},
    tasks::{
        ApprovalError, CreateError, NewMessage, NewTask, QUEUE_WAIT_SECS, SendError, can_always_allow, create_task,
        needs_attention, pending_approvals, send_message, state_label,
    },
};
use crate::{
    AppState,
    entitlements::{self, Feature},
};
use chalk_protocol::ProjectReport;

const NOT_FOUND_TASK: &str = "No such task.";
const NOT_FOUND_PROJECT: &str = "No such project.";
const NOT_FOUND_DEVICE: &str = "No such computer.";

fn not_found(message: &str) -> Response {
    err(StatusCode::NOT_FOUND, "not_found", message)
}

/// A signed-in person with Build Pro, or the response to send.
fn pro(st: &Arc<AppState>, headers: &HeaderMap) -> Result<String, Response> {
    entitlements::require_feature(st, headers, Feature::BuildPro).map(|(user, _)| user.username)
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().expect("static header"));
    resp
}

fn ok_json(status: StatusCode, body: Value) -> Response {
    no_store((status, Json(body)).into_response())
}

fn accepted() -> Response {
    ok_json(StatusCode::ACCEPTED, json!({ "ok": true }))
}

/// Drops the `null` fields of a JSON object (optional fields are absent, not null).
fn compact(mut v: Value) -> Value {
    if let Value::Object(m) = &mut v {
        m.retain(|_, x| !x.is_null());
    }
    v
}

// ---- views -----------------------------------------------------------------------------------------

fn user_devices<'a>(core: &'a Core, user: &str) -> Vec<&'a DeviceRec> {
    let mut devs: Vec<&DeviceRec> = core.devices.values().filter(|d| d.username == user && d.revoked_at.is_none()).collect();
    devs.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    devs
}

fn device_json(dev: &DeviceRec, now: i64) -> Value {
    compact(json!({
        "id": dev.id,
        "name": dev.name,
        "platform": dev.platform,
        "agentVersion": dev.agent_version,
        "online": is_online(dev, now),
        "lastSeenAt": dev.last_seen_at,
        "createdAt": dev.created_at,
        "engines": dev.capabilities.engines,
        "authorizedRoots": dev.authorized_roots,
        "revokedAt": dev.revoked_at,
    }))
}

fn project_json(core: &Core, dev: &DeviceRec, p: &ProjectReport, now: i64) -> Value {
    let online = is_online(dev, now);
    let mut v = serde_json::to_value(p).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut v {
        m.insert("deviceId".into(), json!(dev.id));
        m.insert("deviceName".into(), json!(dev.name));
        m.insert("online".into(), json!(online));
        m.insert("usable".into(), json!(online && p.freshness != chalk_protocol::Freshness::Unavailable));
        m.insert("lastSeenAt".into(), json!(dev.last_seen_at));
        if let Some(t) = core.active_task_of(&dev.id, &p.id) {
            m.insert("activeTaskId".into(), json!(t.id));
        }
    }
    v
}

fn all_projects(core: &Core, user: &str, now: i64) -> Vec<Value> {
    let mut rows: Vec<(String, Value)> = Vec::new();
    for dev in user_devices(core, user) {
        if let Some(m) = core.mirrors.get(&dev.id) {
            for p in &m.projects {
                rows.push((p.name.to_lowercase(), project_json(core, dev, p, now)));
            }
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter().map(|(_, v)| v).collect()
}

fn device_name_of(core: &Core, rec: &TaskRec) -> String {
    core.devices.get(&rec.device_id).map_or_else(|| rec.device_name.clone(), |d| d.name.clone())
}

fn device_online_of(core: &Core, rec: &TaskRec, now: i64) -> bool {
    core.devices.get(&rec.device_id).is_some_and(|d| is_online(d, now))
}

fn task_summary(core: &Core, rec: &TaskRec, now: i64) -> Value {
    compact(json!({
        "id": rec.id,
        "projectId": rec.project_id,
        "projectName": rec.project_name,
        "deviceId": rec.device_id,
        "deviceName": device_name_of(core, rec),
        "kind": rec.kind,
        "instruction": clip(&rec.instruction, 200),
        "state": rec.state,
        "stateLabel": state_label(rec, device_online_of(core, rec, now)),
        "needsAttention": needs_attention(rec),
        "createdAt": rec.created_at,
        "updatedAt": rec.updated_at,
        "finishedAt": rec.finished_at,
        "changedFileCount": rec.changed_files.len(),
        "planDone": rec.plan.iter().filter(|s| matches!(s.status, chalk_protocol::PlanStatus::Done | chalk_protocol::PlanStatus::Skipped)).count(),
        "planTotal": rec.plan.len(),
        "turnCount": rec.turns,
        "summary": rec.outcome.as_ref().map(|o| clip(&o.summary, 300)).filter(|s| !s.is_empty()),
    }))
}

fn offline_note(core: &Core, rec: &TaskRec, now: i64) -> Option<String> {
    let name = device_name_of(core, rec);
    match rec.state {
        TaskState::Queued if !device_online_of(core, rec, now) && rec.delivered_at.is_none() => Some(format!(
            "Waiting for {name} to come online. This task starts by itself within {} minutes, or it is cancelled.",
            QUEUE_WAIT_SECS / 60
        )),
        s if s.is_final() => rec.reason_detail.clone().filter(|_| rec.reason.is_some() || s == TaskState::Interrupted),
        _ if rec.lost_contact => Some(format!(
            "Lost contact with {name}. The task may still be running there; Chalk is waiting for it to come back."
        )),
        TaskState::Cancelling => rec.reason_detail.clone(),
        _ => None,
    }
}

fn task_view(core: &Core, rec: &TaskRec, now: i64) -> Value {
    let mut v = task_summary(core, rec, now);
    let approvals: Vec<Value> = pending_approvals(rec)
        .into_iter()
        .map(|a| {
            let mut x = serde_json::to_value(a).unwrap_or(Value::Null);
            if let Value::Object(m) = &mut x {
                m.insert("canAlwaysAllow".into(), json!(can_always_allow(a.kind)));
            }
            x
        })
        .collect();
    let started = rec.started_at.unwrap_or(rec.created_at);
    let elapsed = match rec.finished_at {
        Some(f) => rec.elapsed_secs.max((f - started).max(0) as u64),
        None if rec.started_at.is_some() => rec.elapsed_secs.max((now - started).max(0) as u64),
        None => rec.elapsed_secs,
    };
    let outcome = rec.outcome.clone().map(|mut o| {
        if let Some(d) = &mut o.diff {
            if rec.has_patch {
                d.patch = core.read_patch(&rec.id).unwrap_or_default();
            }
        }
        o
    });
    if let Value::Object(m) = &mut v {
        let extra = compact(json!({
            "parentTaskId": rec.parent_task_id,
            "instruction": rec.instruction,
            "activity": rec.activity.as_ref().filter(|_| rec.is_live()).map(|a| compact(json!({ "label": a.label, "tool": a.tool, "at": a.at }))),
            "plan": rec.plan,
            "pendingApprovals": approvals,
            "changedFiles": rec.changed_files,
            "outcome": outcome,
            "branch": rec.branch,
            "headBefore": rec.head_before,
            "headAfter": rec.head_after,
            "commandsRun": rec.commands_run,
            "elapsedSecs": elapsed,
            "offlineNote": offline_note(core, rec, now),
        }));
        if let Value::Object(extra) = extra {
            for (k, val) in extra {
                m.insert(k, val);
            }
        }
    }
    v
}

fn agent_json(devs: &[&DeviceRec], now: i64) -> Value {
    let primary = devs
        .iter()
        .filter(|d| is_online(d, now))
        .max_by_key(|d| d.last_seen_at)
        .or_else(|| devs.iter().max_by_key(|d| d.last_seen_at));
    match primary {
        None => json!({
            "state": "none",
            "explanation": "No computer is connected yet. Connect one to let Chalk read, change and test your projects.",
        }),
        Some(d) if is_online(d, now) => json!({
            "state": "online", "deviceId": d.id, "deviceName": d.name, "lastSeenAt": d.last_seen_at,
            "explanation": format!("The Chalk Desktop Agent on {} is running, so Chalk can read, change and test your connected projects.", d.name),
        }),
        Some(d) => json!({
            "state": "offline", "deviceId": d.id, "deviceName": d.name, "lastSeenAt": d.last_seen_at,
            "explanation": offline_explanation(&d.name),
        }),
    }
}

/// The plain explanation of what an offline agent means.
pub fn offline_explanation(device_name: &str) -> String {
    format!(
        "I can still talk about the project from what I last knew, but I can't read, change or test the repository until the Chalk Desktop Agent is running on {device_name}."
    )
}

fn capabilities_json() -> Value {
    Value::Array(
        Capability::ALL
            .iter()
            .map(|c| {
                let (label, description) = c.describe();
                json!({ "id": c.id(), "label": label, "description": description })
            })
            .collect(),
    )
}

fn build_pro_meters(st: &AppState, user: &str) -> Vec<Value> {
    st.usage.snapshot(user)["meters"]
        .as_array()
        .map(|a| a.iter().filter(|m| m["id"].as_str().is_some_and(|id| id.starts_with("buildPro"))).cloned().collect())
        .unwrap_or_default()
}

// ---- overview and plan -------------------------------------------------------------------------------

/// `GET /api/buildpro`
pub async fn overview(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = match entitlements::require_user(&st, &headers) {
        Ok(u) => u.username,
        Err(r) => return r,
    };
    let plan = entitlements::plan_for(&st, &user);
    let now = st.buildpro.now();
    if pro_state(&st.entitlements, &user) != ProState::Active {
        return ok_json(
            StatusCode::OK,
            json!({
                "entitled": false,
                "inviteOnly": true,
                "message": plan.message,
                "plan": plan,
                "agent": { "state": "none", "explanation": "" },
                "devices": [], "projects": [], "tasks": [], "capabilities": [], "usage": [],
                "serverNow": now,
            }),
        );
    }
    let usage = build_pro_meters(&st, &user);
    let body = st.buildpro.read(|core, now| {
        let devs = user_devices(core, &user);
        let mut tasks: Vec<&TaskRec> = core.tasks.values().map(|s| &s.rec).filter(|t| t.username == user).collect();
        tasks.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        json!({
            "entitled": true,
            "inviteOnly": true,
            "message": plan.message,
            "plan": plan,
            "agent": agent_json(&devs, now),
            "devices": devs.iter().map(|d| device_json(d, now)).collect::<Vec<_>>(),
            "projects": all_projects(core, &user, now),
            "tasks": tasks.iter().take(25).map(|t| task_summary(core, t, now)).collect::<Vec<_>>(),
            "capabilities": capabilities_json(),
            "usage": usage,
            "serverNow": now,
        })
    });
    ok_json(StatusCode::OK, body)
}

/// `GET /api/buildpro/plan`: the cheap check clients use.
pub async fn plan(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = match entitlements::require_user(&st, &headers) {
        Ok(u) => u.username,
        Err(r) => return r,
    };
    let entitled = pro_state(&st.entitlements, &user) == ProState::Active;
    ok_json(StatusCode::OK, json!({ "entitled": entitled, "plan": entitlements::plan_for(&st, &user) }))
}

// ---- devices ---------------------------------------------------------------------------------------

/// `POST /api/buildpro/devices/pair`
pub async fn device_pair(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let key = format!("buildpro-pair:{user}");
    if let Some(wait) = st.limiter.blocked(&key, 20, std::time::Duration::from_secs(3600)) {
        return err_with(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "That's a lot of pairing codes. Wait a little before making another.",
            json!({ "retryAfter": wait.as_secs().max(1) }),
        );
    }
    let (minted, _) = st.buildpro.run(|core, now| core.mint_code(&user, now));
    match minted {
        Ok((code, expires_at)) => {
            st.limiter.hit(&key);
            let command = format!("chalk-agent pair {code} --server {}", st.buildpro.public_url());
            ok_json(StatusCode::OK, json!({ "code": code, "expiresAt": expires_at, "command": command }))
        }
        Err(msg) => err(StatusCode::CONFLICT, "device_limit", &msg),
    }
}

/// `GET /api/buildpro/devices`
pub async fn devices_list(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let devices = st.buildpro.read(|core, now| user_devices(core, &user).iter().map(|d| device_json(d, now)).collect::<Vec<_>>());
    ok_json(StatusCode::OK, json!({ "devices": devices }))
}

#[derive(Deserialize)]
pub struct RenameBody {
    name: String,
}

/// `PATCH /api/buildpro/devices/{id}`
pub async fn device_rename(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<RenameBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json(body)) = body else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "Send {\"name\": \"…\"}.");
    };
    let name = clip(&body.name, 60);
    if name.is_empty() {
        return err(StatusCode::BAD_REQUEST, "bad_request", "A computer needs a name.");
    }
    let (found, _) = st.buildpro.run(|core, now| {
        let dev = core.devices.get_mut(&id).filter(|d| d.username == user && d.revoked_at.is_none())?;
        dev.name = name.clone();
        let out = device_json(dev, now);
        core.mark_hub();
        Some(out)
    });
    match found {
        Some(device) => ok_json(StatusCode::OK, json!({ "device": device })),
        None => not_found(NOT_FOUND_DEVICE),
    }
}

/// `DELETE /api/buildpro/devices/{id}`: the computer's token stops working at once and its live
/// tasks end as interrupted.
pub async fn device_revoke(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let deps = Deps::of(&st);
    let found = st.buildpro.run_fx(&st, |core, now| {
        if core.devices.get(&id).is_none_or(|d| d.username != user) {
            return false;
        }
        core.revoke_device(&deps, &id, now)
    });
    if found { ok_json(StatusCode::OK, json!({ "ok": true })) } else { not_found(NOT_FOUND_DEVICE) }
}

enum ControlError {
    NotFound(&'static str),
    Offline(String),
    Full,
}

impl ControlError {
    fn response(self) -> Response {
        match self {
            ControlError::NotFound(what) => not_found(what),
            ControlError::Offline(name) => err(StatusCode::CONFLICT, "agent_offline", &offline_explanation(&name)),
            ControlError::Full => err(StatusCode::TOO_MANY_REQUESTS, "queue_full", "Too many requests are waiting for this computer. Try again in a moment."),
        }
    }
}

/// Queues a control command for one of `user`'s computers, which has to be in contact.
fn send_control(core: &mut Core, user: &str, device_id: &str, command: Command, now: i64) -> Result<(), ControlError> {
    let dev = core
        .devices
        .get(device_id)
        .filter(|d| d.username == user && d.revoked_at.is_none())
        .ok_or(ControlError::NotFound(NOT_FOUND_DEVICE))?;
    if !is_online(dev, now) {
        return Err(ControlError::Offline(dev.name.clone()));
    }
    core.queue_command(device_id, command, now, CONTROL_TTL_SECS, None)
        .map(|_| ())
        .map_err(|_| ControlError::Full)
}

/// `POST /api/buildpro/devices/{id}/discover`
pub async fn device_discover(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (res, _) = st.buildpro.run(|core, now| send_control(core, &user, &id, Command::DiscoverProjects, now));
    match res {
        Ok(()) => accepted(),
        Err(e) => e.response(),
    }
}

/// `GET /api/buildpro/devices/{id}/candidates`
pub async fn device_candidates(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = st.buildpro.read(|core, _| {
        core.devices.get(&id).filter(|d| d.username == user && d.revoked_at.is_none())?;
        let m = core.mirrors.get(&id);
        Some(json!({
            "candidates": m.map(|m| m.candidates.clone()).unwrap_or_default(),
            "at": m.and_then(|m| m.candidates_at),
        }))
    });
    match body {
        Some(b) => ok_json(StatusCode::OK, b),
        None => not_found(NOT_FOUND_DEVICE),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateBody {
    candidate_id: String,
}

fn candidate_known(core: &Core, device_id: &str, candidate_id: &str) -> bool {
    core.mirrors.get(device_id).is_some_and(|m| m.candidates.iter().any(|c| c.candidate_id == candidate_id))
}

/// `POST /api/buildpro/devices/{id}/connect`: only a repository the agent itself found inside a
/// folder the person authorised can be connected from here.
pub async fn device_connect(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<CandidateBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json(body)) = body else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "Send {\"candidateId\": \"…\"}.");
    };
    let (res, _) = st.buildpro.run(|core, now| {
        if !candidate_known(core, &id, &body.candidate_id) {
            // Same answer whether the computer is someone else's or the candidate is gone.
            return Err(ControlError::NotFound("That folder is no longer in the scan results. Scan again."));
        }
        send_control(core, &user, &id, Command::ConnectDiscovered { candidate_id: body.candidate_id.clone() }, now)
    });
    match res {
        Ok(()) => accepted(),
        Err(e) => e.response(),
    }
}

// ---- projects --------------------------------------------------------------------------------------

/// `GET /api/buildpro/projects`
pub async fn projects_list(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let projects = st.buildpro.read(|core, now| all_projects(core, &user, now));
    ok_json(StatusCode::OK, json!({ "projects": projects }))
}

/// `GET /api/buildpro/projects/{id}`
pub async fn project_get(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = st.buildpro.read(|core, now| {
        let (dev, p) = core.find_project(&user, &id)?;
        let mut tasks: Vec<&TaskRec> = core
            .tasks
            .values()
            .map(|s| &s.rec)
            .filter(|t| t.username == user && t.project_id == id && t.device_id == dev.id)
            .collect();
        tasks.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        Some(json!({
            "project": project_json(core, dev, p, now),
            "tasks": tasks.iter().take(10).map(|t| task_summary(core, t, now)).collect::<Vec<_>>(),
        }))
    });
    let Some(mut body) = body else { return not_found(NOT_FOUND_PROJECT) };
    body["memory"] = Value::Array(memory::notes_for(&st, &user, &id));
    ok_json(StatusCode::OK, body)
}

/// Runs a control command for a project of `user` and answers 202.
fn project_command(st: &Arc<AppState>, user: &str, id: &str, make: impl FnOnce(&Core, &str) -> Result<Command, Response>) -> Response {
    let (res, _) = st.buildpro.run(|core, now| {
        let device_id = core
            .find_project(user, id)
            .map(|(d, _)| d.id.clone())
            .ok_or(ControlError::NotFound(NOT_FOUND_PROJECT))?;
        let command = match make(core, &device_id) {
            Ok(c) => c,
            Err(resp) => return Ok(Err(resp)),
        };
        send_control(core, user, &device_id, command, now).map(|()| Ok(()))
    });
    match res {
        Ok(Ok(())) => accepted(),
        Ok(Err(resp)) => resp,
        Err(e) => e.response(),
    }
}

/// `POST /api/buildpro/projects/{id}/refresh`
pub async fn project_refresh(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let pid = id.clone();
    project_command(&st, &user, &id, move |_, _| Ok(Command::RefreshProject { project_id: pid }))
}

/// `POST /api/buildpro/projects/{id}/disconnect`: refused while a task is working on it.
pub async fn project_disconnect(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let pid = id.clone();
    project_command(&st, &user, &id, move |core, device_id| {
        if let Some(t) = core.active_task_of(device_id, &pid) {
            return Err(err_with(
                StatusCode::CONFLICT,
                "project_busy",
                "A task is still working on this project. Cancel it first.",
                json!({ "holderTaskId": t.id }),
            ));
        }
        Ok(Command::DisconnectProject { project_id: pid })
    })
}

/// `POST /api/buildpro/projects/{id}/relocate`
pub async fn project_relocate(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<CandidateBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json(body)) = body else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "Send {\"candidateId\": \"…\"}.");
    };
    let pid = id.clone();
    project_command(&st, &user, &id, move |core, device_id| {
        if !candidate_known(core, device_id, &body.candidate_id) {
            return Err(not_found("That folder is no longer in the scan results. Scan again."));
        }
        Ok(Command::RelocateProject { project_id: pid, candidate_id: body.candidate_id })
    })
}

#[derive(Deserialize)]
pub struct GrantBody {
    capability: String,
    mode: String,
}

/// `POST /api/buildpro/projects/{id}/grants`: tighten only. Allowing something more, or something
/// that was turned off, is done on the computer itself.
pub async fn project_grants(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<GrantBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json(body)) = body else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "Send {\"capability\": \"…\", \"mode\": \"ask\" or \"deny\"}.");
    };
    let mode = match body.mode.as_str() {
        "ask" => GrantMode::Ask,
        "deny" => GrantMode::Deny,
        _ => return err(StatusCode::BAD_REQUEST, "bad_request", "Only ask or deny can be set from here."),
    };
    let Ok(capability) = serde_json::from_value::<Capability>(json!(body.capability)) else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "That isn't a permission Chalk knows.");
    };
    let pid = id.clone();
    project_command(&st, &user, &id, move |core, device_id| {
        let current = core
            .mirrors
            .get(device_id)
            .and_then(|m| m.projects.iter().find(|p| p.id == pid))
            .and_then(|p| p.grants.get(&capability).copied());
        if current == Some(GrantMode::Deny) && mode == GrantMode::Ask {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "cannot_widen",
                "That permission is turned off. Turn it back on from the Chalk Desktop Agent on your computer, not from here.",
            ));
        }
        Ok(Command::SetGrant { project_id: pid, capability, mode })
    })
}

// ---- tasks -----------------------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListQuery {
    project_id: Option<String>,
    limit: Option<usize>,
    before: Option<i64>,
}

/// `GET /api/buildpro/tasks?projectId=&limit=&before=` (`before` is a unix-seconds `createdAt`).
pub async fn tasks_list(State(st): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<ListQuery>) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let limit = q.limit.unwrap_or(25).clamp(1, 100);
    let tasks = st.buildpro.read(|core, now| {
        let mut rows: Vec<&TaskRec> = core
            .tasks
            .values()
            .map(|s| &s.rec)
            .filter(|t| t.username == user)
            .filter(|t| q.project_id.as_deref().is_none_or(|p| t.project_id == p))
            .filter(|t| q.before.is_none_or(|b| t.created_at < b))
            .collect();
        rows.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        rows.iter().take(limit).map(|t| task_summary(core, t, now)).collect::<Vec<_>>()
    });
    ok_json(StatusCode::OK, json!({ "tasks": tasks }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBody {
    project_id: String,
    instruction: String,
    kind: Option<TaskKind>,
    #[serde(default)]
    intent_paths: Vec<String>,
    parent_task_id: Option<String>,
    #[serde(default)]
    queue_if_offline: bool,
}

/// The answer for a refused `create_task`; shared with the chat tool's wording where it matters.
pub fn create_error_response(e: CreateError, st: &AppState) -> Response {
    match e {
        CreateError::Pro(state) => super::pro_denied_for_agent(state),
        CreateError::NoProject => not_found(NOT_FOUND_PROJECT),
        CreateError::NoParent => not_found(NOT_FOUND_TASK),
        CreateError::Offline { device } => err(StatusCode::CONFLICT, "agent_offline", &offline_explanation(&device)),
        CreateError::Unavailable => err(
            StatusCode::CONFLICT,
            "project_unavailable",
            "The folder for this project is missing on your computer. Reconnect it from the Chalk Desktop Agent, or find it again from the Projects page.",
        ),
        CreateError::Usage(hit) => crate::limit_response(&hit),
        CreateError::NoModel => err(StatusCode::SERVICE_UNAVAILABLE, "model_unavailable", "Build Pro's model isn't available right now. Try again in a moment."),
        CreateError::QueueFull => err(StatusCode::TOO_MANY_REQUESTS, "queue_full", "Too many requests are waiting for this computer. Try again in a moment."),
        CreateError::Invalid(msg) => {
            let _ = st;
            err(StatusCode::BAD_REQUEST, "bad_request", &msg)
        }
    }
}

/// `POST /api/buildpro/tasks`
pub async fn task_create(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<CreateBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json(b)) = body else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "Send projectId and instruction (kind is \"edit\" or \"inspect\").");
    };
    let new = NewTask {
        project_id: b.project_id,
        instruction: b.instruction,
        kind: b.kind.unwrap_or(TaskKind::Edit),
        intent_paths: b.intent_paths,
        parent_task_id: b.parent_task_id,
        queue_if_offline: b.queue_if_offline,
    };
    match create_task(&st, &user, new) {
        Ok(rec) => {
            let view = st.buildpro.read(|core, now| task_view(core, &rec, now));
            ok_json(StatusCode::ACCEPTED, json!({ "task": view }))
        }
        Err(e) => create_error_response(e, &st),
    }
}

fn task_response(st: &Arc<AppState>, user: &str, id: &str) -> Response {
    let view = st.buildpro.read(|core, now| core.task_of(user, id).map(|t| task_view(core, t, now)));
    match view {
        Some(task) => ok_json(StatusCode::OK, json!({ "task": task })),
        None => not_found(NOT_FOUND_TASK),
    }
}

/// `GET /api/buildpro/tasks/{id}`
pub async fn task_get(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    task_response(&st, &user, &id)
}

#[derive(Deserialize, Default)]
pub struct EventsQuery {
    #[serde(default)]
    offset: usize,
}

/// Everything of a task's log from `from`, whether the task has ended, and a receiver that wakes
/// on the next change. Taken under one lock, so nothing is missed between the two.
fn snapshot(core: &mut Core, user: &str, id: &str, from: usize) -> Option<(Vec<String>, bool, tokio::sync::watch::Receiver<u64>)> {
    core.task_of(user, id)?;
    core.ensure_lines(id);
    let slot = core.tasks.get(id)?;
    let lines = slot.lines.as_ref()?;
    let from = from.min(lines.len());
    Some((lines[from..].to_vec(), slot.rec.state.is_final(), slot.tx.subscribe()))
}

/// `GET /api/buildpro/tasks/{id}/events?offset=N`: NDJSON, one `{seq,at,event}` per line. Replays
/// from `offset` (a count of **events**), sends `{"type":"resume"}` once (never counted), then
/// follows live until the task has ended. Reconnect with the number of events already received.
pub async fn task_events(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<EventsQuery>,
) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (first, _) = st.buildpro.run(|core, _| snapshot(core, &user, &id, q.offset));
    let Some((mut batch, mut done, mut changed)) = first else { return not_found(NOT_FOUND_TASK) };
    let mut offset = q.offset;
    let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(256);
    tokio::spawn(async move {
        let mut resumed = false;
        loop {
            // `batch` starts at `offset`, clamped to what exists.
            for line in &batch {
                let mut text = line.clone();
                text.push('\n');
                if tx.send(Ok(Bytes::from(text))).await.is_err() {
                    return;
                }
            }
            offset += batch.len();
            if !resumed {
                // Everything above was stored; from here on it is live.
                if tx.send(Ok(Bytes::from_static(b"{\"type\":\"resume\"}\n"))).await.is_err() {
                    return;
                }
                resumed = true;
            }
            if done {
                return;
            }
            tokio::select! {
                r = changed.changed() => if r.is_err() { return },
                _ = tx.closed() => return,
            }
            let (next, _) = st.buildpro.run(|core, _| snapshot(core, &user, &id, offset));
            match next {
                Some((b, d, _)) => {
                    batch = b;
                    done = d;
                }
                None => return,
            }
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(ReceiverStream::new(rx)))
        .unwrap_or_else(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Couldn't open the stream."))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBody {
    message: String,
    #[serde(default)]
    queue_if_offline: bool,
}

fn send_error_response(e: SendError, st: &AppState) -> Response {
    match e {
        SendError::Pro(state) => super::pro_denied_for_agent(state),
        SendError::NoTask => not_found(NOT_FOUND_TASK),
        SendError::Offline { device } => err(StatusCode::CONFLICT, "agent_offline", &offline_explanation(&device)),
        SendError::Unavailable => err(
            StatusCode::CONFLICT,
            "project_unavailable",
            "The folder for this project is missing on your computer, so your message was not sent. Reconnect it from the Chalk Desktop Agent.",
        ),
        SendError::Usage(hit) => crate::limit_response(&hit),
        SendError::NoModel => err(StatusCode::SERVICE_UNAVAILABLE, "model_unavailable", "Build Pro's model isn't available right now. Try again in a moment."),
        SendError::QueueFull => err(StatusCode::TOO_MANY_REQUESTS, "queue_full", "Too many requests are waiting for this computer. Try again in a moment."),
        SendError::Stopping => err(StatusCode::CONFLICT, "task_stopping", "This task is stopping, so it cannot take a new message."),
        SendError::Invalid(msg) => {
            let _ = st;
            err(StatusCode::BAD_REQUEST, "bad_request", &msg)
        }
    }
}

/// `POST /api/buildpro/tasks/{id}/messages` `{ message, queueIfOffline? }`: a chat message while
/// the task is live steers the assistant; after it ended, the task reopens and continues from the
/// same session and worktree.
pub async fn task_message(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<MessageBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json(b)) = body else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "Send {\"message\": \"…\"}.");
    };
    let new = NewMessage { task_id: id, message: b.message, queue_if_offline: b.queue_if_offline };
    match send_message(&st, &user, new) {
        Ok(rec) => {
            let view = st.buildpro.read(|core, now| task_view(core, &rec, now));
            ok_json(StatusCode::ACCEPTED, json!({ "task": view }))
        }
        Err(e) => send_error_response(e, &st),
    }
}

/// `POST /api/buildpro/tasks/{id}/cancel`
pub async fn task_cancel(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let deps = Deps::of(&st);
    let found = st.buildpro.run_fx(&st, |core, now| core.cancel_task(&deps, &user, &id, now));
    if !found {
        return not_found(NOT_FOUND_TASK);
    }
    task_response(&st, &user, &id)
}

#[derive(Deserialize)]
pub struct ApprovalBody {
    decision: String,
    #[serde(default)]
    answer: Option<serde_json::Value>,
}

/// `POST /api/buildpro/tasks/{id}/approvals/{approvalId}`
pub async fn task_approval(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, approval)): Path<(String, String)>,
    body: Result<Json<ApprovalBody>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let user = match pro(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(Json(body)) = body else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "Send {\"decision\": \"approve\", \"approve_always\" or \"deny\"}.");
    };
    let decision = match body.decision.as_str() {
        "approve" => Decision::Approve,
        "approve_always" => Decision::ApproveAlways,
        "deny" => Decision::Deny,
        _ => return err(StatusCode::BAD_REQUEST, "bad_request", "Unknown decision."),
    };
    if !valid_id("tsk", &id) {
        return not_found(NOT_FOUND_TASK);
    }
    let (res, fx) = st.buildpro.run(|core, now| core.answer_approval(&user, &id, &approval, decision, body.answer, now));
    dispatch(&st, fx);
    match res {
        Ok(()) => task_response(&st, &user, &id),
        Err(ApprovalError::NoTask) => not_found(NOT_FOUND_TASK),
        Err(ApprovalError::NoApproval) => not_found("That approval was already answered."),
        Err(ApprovalError::TaskFinished) => err(StatusCode::CONFLICT, "task_finished", "This task has already ended."),
        Err(ApprovalError::AlreadyAnswered) => err(StatusCode::CONFLICT, "already_answered", "That approval was already answered differently."),
        Err(ApprovalError::CannotAlways) => err(
            StatusCode::BAD_REQUEST,
            "cannot_always_allow",
            "This kind of approval can't be remembered, because it deletes something or sends something out. Approve it just this once instead.",
        ),
        Err(ApprovalError::MissingAnswer) => err(
            StatusCode::BAD_REQUEST,
            "missing_answer",
            "Send your answer to the assistant's question as an object keyed by field.",
        ),
        Err(ApprovalError::Unavailable) => err(StatusCode::CONFLICT, "agent_unavailable", "That computer is no longer connected."),
    }
}
