//! HTTP endpoints for Chalk Build, shared by the web, iPhone and Mac clients.
//!
//! ```text
//! GET    /api/apps                       status, apps, proposals waiting, jobs
//! POST   /api/apps                       {description, name?}  person-initiated build
//! GET    /api/apps/{id}                  one app
//! DELETE /api/apps/{id}
//! GET    /api/apps/{id}/canvas           the resolved Chalk Canvas tree
//! POST   /api/apps/{id}/event            {action, payload?, inputs?} → new canvas tree
//! POST   /api/apps/{id}/change           {instruction, scope?: "ui"|"both"}   person-initiated change
//! POST   /api/apps/{id}/permissions      {permissions: [...]}  the ones to allow; every other
//!                                        permission the app asks for is turned off
//! GET    /api/apps/{id}/source           logic source and interface document, for transparency
//! GET    /api/apps/{id}/files            files attached to the bit, with sizes
//! POST   /api/apps/{id}/files            raw body; `x-file-name` and `content-type` headers
//! DELETE /api/apps/{id}/files/{file_id}  remove one attached file
//! POST   /api/apps/proposals/{id}/approve
//! POST   /api/apps/proposals/{id}/dismiss
//! GET    /api/apps/jobs/{id}             build progress
//! ```
//!
//! Every route needs the signed-in person; every app and proposal is looked up under that
//! person's own directory, so ids from another account simply do not exist.

use std::sync::Arc;

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chalk_sandbox::policy::Capability;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    generate::{self, CodeModel, GenRequest, Scope},
    runtime::{self, RunEvent},
    spec::{AppMeta, Proposal, valid_app_id, valid_job_id, valid_proposal_id},
    store::{FileMeta, valid_file_id},
};
use crate::{
    AppState, auth,
    chalk_canvas::doc,
    json_error, limit_response,
    learner::{new_id, now},
    unauthorized,
    usage::Metric,
};

fn permission_json(ids: &[String]) -> Vec<Value> {
    ids.iter()
        .filter_map(|id| Capability::from_id(id))
        .map(|c| json!({ "id": c.id(), "label": c.describe() }))
        .collect()
}

/// Every permission the person has a say over for this app, with where it stands:
/// `pending` (not decided yet: the app is inert), `granted` or `denied`.
fn review_json(m: &AppMeta) -> Vec<Value> {
    m.all_capabilities()
        .iter()
        .filter_map(|id| Capability::from_id(id))
        .map(|c| {
            let state = if m.permissions.iter().any(|p| p == c.id()) {
                "granted"
            } else if m.denied.iter().any(|p| p == c.id()) {
                "denied"
            } else {
                "pending"
            };
            json!({
                "id": c.id(),
                "label": c.describe(),
                "reason": m.permission_reasons.get(c.id()).cloned().unwrap_or_default(),
                "state": state,
            })
        })
        .collect()
}

pub fn app_json(m: &AppMeta) -> Value {
    json!({
        "id": m.id, "name": m.name, "description": m.description, "icon": m.icon, "accent": m.accent,
        "status": m.status, "lastError": m.last_error,
        "permissions": permission_json(&m.permissions),
        "permissionReview": review_json(m),
        "needsReview": m.needs_review(),
        "packages": m.packages,
        "schedules": m.schedules.iter().map(|s| json!({ "id": s.id, "action": s.action, "spec": s.spec, "nextAt": s.next_at, "lastError": s.last_error })).collect::<Vec<_>>(),
        "logicVersion": m.logic_version, "uiVersion": m.ui_version,
        "createdAt": m.created_at, "updatedAt": m.updated_at, "lastRunAt": m.last_run_at,
        "storageBytes": m.storage_bytes,
        "sdkVersion": m.sdk_version, "abiVersion": m.abi_version,
    })
}

pub fn proposal_json(p: &Proposal) -> Value {
    json!({
        "id": p.id, "kind": p.kind, "appId": p.app_id, "name": p.name, "description": p.description,
        "why": p.why, "permissions": permission_json(&p.permissions), "status": p.status,
        "requestedBy": p.requested_by, "createdAt": p.created_at, "jobId": p.job_id, "error": p.error,
    })
}

fn require_user(st: &Arc<AppState>, headers: &HeaderMap) -> Result<crate::store::User, Response> {
    auth::current_user(st, headers).map(|(_, u)| u).ok_or_else(unauthorized)
}

fn unavailable(st: &AppState) -> Response {
    let why = st.build.status();
    json_error(
        StatusCode::SERVICE_UNAVAILABLE,
        if why.is_empty() { "Chalk Build isn't ready yet. Try again in a moment.".to_string() } else { why },
    )
}

fn no_such_app() -> Response {
    json_error(StatusCode::NOT_FOUND, "That bit doesn't exist.")
}

/// Validates a list of capability ids from a client (unknown ids are an error, duplicates collapse).
fn parse_capability_ids(list: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for id in list {
        let cap = Capability::from_id(id).ok_or_else(|| format!("`{id}` is not a permission."))?;
        if !out.contains(&cap.id().to_string()) {
            out.push(cap.id().to_string());
        }
    }
    Ok(out)
}

fn code_model(st: &Arc<AppState>, user: &str) -> Arc<dyn CodeModel> {
    let selected = st.learners.read(user, |d| d.settings.model.clone()).unwrap_or_default();
    Arc::new(st.model_for_operation(user, crate::routing::Operation::Build, &selected))
}

// ---- listing -----------------------------------------------------------------------------------

pub async fn apps_list(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let apps: Vec<Value> = st.build.store.list(&user.username).iter().map(app_json).collect();
    let proposals: Vec<Value> = st
        .build
        .store
        .proposals(&user.username)
        .iter()
        .filter(|p| p.status == "pending")
        .map(proposal_json)
        .collect();
    let jobs: Vec<Value> = st.build.active_jobs(&user.username).iter().map(|j| j.to_json()).collect();
    Json(json!({
        "build": st.build.status_json(),
        "apps": apps,
        "proposals": proposals,
        "jobs": jobs,
        "capabilities": Capability::ALL.iter().map(|c| json!({ "id": c.id(), "label": c.describe() })).collect::<Vec<_>>(),
        "canvasVersion": doc::VERSION,
    }))
    .into_response()
}

pub async fn app_get(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.build.store.get(&user.username, &id) {
        Some(m) => Json(app_json(&m)).into_response(),
        None => no_such_app(),
    }
}

pub async fn app_delete(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !valid_app_id(&id) || st.build.store.get(&user.username, &id).is_none() {
        return no_such_app();
    }
    // Wait for any run of this app to finish before its files disappear.
    let lock = st.build.run_lock(&user.username, &id);
    let _g = lock.lock().await;
    match st.build.store.delete(&user.username, &id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Couldn't delete the bit: {e}")),
    }
}

// ---- creating and changing ---------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRequest {
    pub description: String,
    #[serde(default)]
    pub name: String,
}

/// Starts building from a person's own explicit request (the New app sheet in a client).
/// Permissions are not chosen up front: the builder works out what the app needs and the person
/// accepts or denies each one when it is finished.
pub async fn app_create(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<CreateRequest>) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !st.build.can_build() {
        return unavailable(&st);
    }
    let description = body.description.trim().to_string();
    if description.chars().count() < 10 || description.chars().count() > 1500 {
        return json_error(StatusCode::BAD_REQUEST, "Describe what the bit should do in 10–1500 characters.");
    }
    let proposal = match generate::create_proposal(
        &st,
        &user.username,
        "new",
        "",
        if body.name.trim().is_empty() { "New bit" } else { body.name.trim() },
        &description,
        "",
        &[],
        "user",
    ) {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::TOO_MANY_REQUESTS, e),
    };
    start_from_proposal(&st, &user.username, proposal).await
}

pub async fn proposal_approve(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !valid_proposal_id(&id) {
        return json_error(StatusCode::NOT_FOUND, "That suggestion doesn't exist.");
    }
    if !st.build.can_build() {
        return unavailable(&st);
    }
    let list = st.build.store.proposals(&user.username);
    let Some(proposal) = list.into_iter().find(|p| p.id == id) else {
        return json_error(StatusCode::NOT_FOUND, "That suggestion doesn't exist.");
    };
    if proposal.status != "pending" {
        return json_error(StatusCode::CONFLICT, "That suggestion was already handled.");
    }
    start_from_proposal(&st, &user.username, proposal).await
}

/// The one place a proposal turns into work. Reached only from a person's own request.
async fn start_from_proposal(st: &Arc<AppState>, user: &str, proposal: Proposal) -> Response {
    let is_new = proposal.kind == "new";
    let limits = st.usage.limits_for(user);
    if is_new && limits.caps.build_apps > 0 && !limits.is_unlimited(user) && st.build.store.list(user).len() as u64 >= limits.caps.build_apps {
        return json_error(StatusCode::CONFLICT, "You've reached the limit on bits. Delete one first.");
    }
    if !is_new {
        let Some(app) = st.build.store.get(user, &proposal.app_id) else {
            return no_such_app();
        };
        if app.status != "ready" {
            return json_error(StatusCode::CONFLICT, "That bit isn't ready to be changed.");
        }
        if app.needs_review() {
            return json_error(StatusCode::CONFLICT, "Accept or deny this bit's permissions before changing it.");
        }
    }
    if let Err(hit) = st.usage.consume(user, Metric::BuildGenerations, 1) {
        return limit_response(&hit);
    }
    let app_id = if is_new { new_id("app") } else { proposal.app_id.clone() };
    let job = match st.build.start_job(user, &app_id, if is_new { "create" } else { "change" }) {
        Ok(j) => j,
        Err(e) => return json_error(StatusCode::CONFLICT, e),
    };
    if is_new {
        let meta = AppMeta {
            id: app_id.clone(),
            name: proposal.name.clone(),
            description: proposal.description.chars().take(400).collect(),
            icon: "✨".into(),
            accent: "mint".into(),
            created_at: now(),
            updated_at: now(),
            status: "building".into(),
            proposal_id: proposal.id.clone(),
            ..Default::default()
        };
        if let Err(e) = st.build.store.save(user, &meta) {
            job.fail("Couldn't create the bit's storage.");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Couldn't create the bit: {e}"));
        }
    }
    // Record the decision before any work starts.
    {
        let mut list = st.build.store.proposals(user);
        if let Some(p) = list.iter_mut().find(|p| p.id == proposal.id) {
            p.status = "building".into();
            p.app_id = app_id.clone();
            p.job_id = job.id.clone();
            p.decided_at = now();
        }
        let _ = st.build.store.save_proposals(user, &list);
    }
    let req = GenRequest {
        app_id: app_id.clone(),
        is_new,
        scope: if proposal.kind == "ui" { Scope::UiOnly } else { Scope::Full },
        name: proposal.name.clone(),
        description: proposal.description.clone(),
        // The builder may use any capability; nothing is granted until the person reviews the app.
        approved: generate::all_capabilities(),
        proposal_id: proposal.id.clone(),
    };
    let model = code_model(st, user);
    let (st2, job2) = (st.clone(), job.clone());
    tokio::spawn(async move {
        generate::run_job(st2, job2, req, model).await;
    });
    (StatusCode::ACCEPTED, Json(json!({ "ok": true, "appId": app_id, "job": job.to_json() }))).into_response()
}

pub async fn proposal_dismiss(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let mut list = st.build.store.proposals(&user.username);
    let Some(p) = list.iter_mut().find(|p| p.id == id) else {
        return json_error(StatusCode::NOT_FOUND, "That suggestion doesn't exist.");
    };
    if p.status != "pending" {
        return json_error(StatusCode::CONFLICT, "That suggestion was already handled.");
    }
    p.status = "dismissed".into();
    p.decided_at = now();
    let out = proposal_json(p);
    let _ = st.build.store.save_proposals(&user.username, &list);
    Json(json!({ "ok": true, "proposal": out })).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequest {
    pub instruction: String,
    /// `ui` changes only the interface; anything else may change logic too.
    #[serde(default)]
    pub scope: String,
}

pub async fn app_change(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ChangeRequest>,
) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !st.build.can_build() {
        return unavailable(&st);
    }
    let Some(app) = st.build.store.get(&user.username, &id) else {
        return no_such_app();
    };
    let instruction = body.instruction.trim().to_string();
    if instruction.chars().count() < 4 || instruction.chars().count() > 1500 {
        return json_error(StatusCode::BAD_REQUEST, "Describe the change in 4–1500 characters.");
    }
    let kind = if body.scope == "ui" { "ui" } else { "update" };
    let proposal = match generate::create_proposal(&st, &user.username, kind, &id, &app.name, &instruction, "", &[], "user") {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::TOO_MANY_REQUESTS, e),
    };
    start_from_proposal(&st, &user.username, proposal).await
}

pub async fn job_get(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !valid_job_id(&id) {
        return json_error(StatusCode::NOT_FOUND, "That job doesn't exist.");
    }
    match st.build.job(&user.username, &id) {
        Some(j) => Json(j.to_json()).into_response(),
        None => json_error(StatusCode::NOT_FOUND, "That job has finished and is no longer tracked."),
    }
}

// ---- Canvas and events -------------------------------------------------------------------------

fn canvas_for(st: &AppState, user: &str, meta: &AppMeta, model: &Value) -> Result<Value, String> {
    let ui = st
        .build
        .store
        .read_ui(user, &meta.id, meta.ui_version)
        .ok_or_else(|| "The bit's interface is missing.".to_string())?;
    doc::resolve(&ui, model, &doc::AppInfo { name: &meta.name })
}

pub async fn app_canvas(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(meta) = st.build.store.get(&user.username, &id) else {
        return no_such_app();
    };
    if meta.status != "ready" {
        return json_error(StatusCode::CONFLICT, if meta.status == "building" { "This bit is still being built." } else { "This bit didn't finish building." });
    }
    if meta.needs_review() {
        // Clients that know about review open the review card instead (the app list says
        // `needsReview`); older clients just show this sentence.
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "This bit is waiting for you to accept or deny its permissions. Open Bits in Chalk on the web to review them.",
                "needsReview": true,
                "app": app_json(&meta),
            })),
        )
            .into_response();
    }
    let model = match st.build.store.read_model(&user.username, &id) {
        Some(m) => m,
        None => {
            let r = runtime::run_app(&st, &user.username, &id, RunEvent::init()).await;
            match (r.ok, r.model) {
                (true, Some(m)) => m,
                _ => return json_error(StatusCode::UNPROCESSABLE_ENTITY, r.error.unwrap_or_else(|| "The bit didn't start.".into())),
            }
        }
    };
    match canvas_for(&st, &user.username, &meta, &model) {
        Ok(tree) => Json(json!({ "ok": true, "app": app_json(&meta), "canvas": tree })).into_response(),
        Err(e) => json_error(StatusCode::UNPROCESSABLE_ENTITY, e),
    }
}

#[derive(Deserialize)]
pub struct EventRequest {
    pub action: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub inputs: Value,
}

pub async fn app_event(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<EventRequest>,
) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !doc::valid_action(&body.action) {
        return json_error(StatusCode::BAD_REQUEST, "That isn't a valid action name.");
    }
    if body.payload.to_string().len() > 16 * 1024 || body.inputs.to_string().len() > 64 * 1024 {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "That event is too large.");
    }
    if !valid_app_id(&id) {
        return no_such_app();
    }
    let Some(meta) = st.build.store.get(&user.username, &id) else {
        return no_such_app();
    };
    // Whatever the client says, the trigger is `user`: only the server can say `schedule`.
    let result = runtime::run_app(
        &st,
        &user.username,
        &id,
        RunEvent {
            action: body.action,
            payload: body.payload,
            inputs: if body.inputs.is_object() { body.inputs } else { Value::Null },
            trigger: "user",
        },
    )
    .await;
    if !result.ok {
        return Json(json!({ "ok": false, "error": result.error.unwrap_or_else(|| "The bit reported a problem.".into()), "crashed": result.crashed })).into_response();
    }
    let model = result.model.unwrap_or(Value::Null);
    match canvas_for(&st, &user.username, &st.build.store.get(&user.username, &id).unwrap_or(meta), &model) {
        Ok(tree) => Json(json!({ "ok": true, "canvas": tree, "toast": result.toast, "fuelUsed": result.fuel_used })).into_response(),
        Err(e) => Json(json!({ "ok": false, "error": format!("The bit's screen couldn't be drawn: {e}"), "crashed": true })).into_response(),
    }
}

// ---- permissions and source --------------------------------------------------------------------

#[derive(Deserialize)]
pub struct PermissionRequest {
    pub permissions: Vec<String>,
}

/// The person's decision about an app's permissions: `permissions` are the ones to **allow**,
/// and every other permission the app asks for is turned off. Works for the first review after a
/// build and for changing their mind later. Turned-off permissions do not stop the app: the
/// calls to them fail and the app carries on without that feature.
pub async fn app_permissions(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PermissionRequest>,
) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !valid_app_id(&id) || st.build.store.get(&user.username, &id).is_none() {
        return no_such_app();
    }
    let wanted = match parse_capability_ids(&body.permissions) {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let lock = st.build.run_lock(&user.username, &id);
    let _g = lock.lock().await;
    let Some(mut meta) = st.build.store.get(&user.username, &id) else {
        return no_such_app();
    };
    // Only what the compiled program can actually use is the person's to decide.
    let usable: Vec<String> = st
        .build
        .store
        .read_build_report(&user.username, &id, meta.logic_version)
        .and_then(|r| r["capabilities"].as_array().map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()))
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| meta.all_capabilities());
    if let Some(bad) = wanted.iter().find(|c| !usable.contains(c)) {
        return json_error(StatusCode::BAD_REQUEST, format!("This bit doesn't use `{bad}`."));
    }
    meta.permissions = usable.iter().filter(|c| wanted.contains(c)).cloned().collect();
    meta.denied = usable.iter().filter(|c| !wanted.contains(c)).cloned().collect();
    meta.requested = usable;
    // Background runs are a permission too: without it nothing stays scheduled.
    if !meta.permissions.iter().any(|c| c == "schedule") {
        meta.schedules.clear();
    }
    meta.updated_at = now();
    match st.build.store.save(&user.username, &meta) {
        Ok(()) => Json(app_json(&meta)).into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn app_source(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(meta) = st.build.store.get(&user.username, &id) else {
        return no_such_app();
    };
    Json(json!({
        "app": app_json(&meta),
        "source": st.build.store.read_source(&user.username, &id, meta.logic_version).unwrap_or_default(),
        "ui": st.build.store.read_ui(&user.username, &id, meta.ui_version).unwrap_or(Value::Null),
        "build": st.build.store.read_build_report(&user.username, &id, meta.logic_version).unwrap_or(Value::Null),
    }))
    .into_response()
}

// ---- attached files --------------------------------------------------------------------------

fn uses_files(meta: &AppMeta) -> bool {
    meta.all_capabilities().iter().any(|c| c == "files")
}

fn files_response(st: &AppState, user: &str, meta: &AppMeta) -> Response {
    let files = st.build.store.list_files(user, &meta.id);
    let bytes: u64 = files.iter().map(|f| f.size).sum();
    Json(json!({
        "files": files,
        "bytes": bytes,
        "limit": st.usage.limits_for(user).caps.build_files_bytes_per_app,
    }))
    .into_response()
}

pub async fn app_files(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !valid_app_id(&id) {
        return no_such_app();
    }
    let Some(meta) = st.build.store.get(&user.username, &id) else {
        return no_such_app();
    };
    files_response(&st, &user.username, &meta)
}

pub async fn app_file_upload(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !valid_app_id(&id) {
        return no_such_app();
    }
    let Some(meta) = st.build.store.get(&user.username, &id) else {
        return no_such_app();
    };
    if !uses_files(&meta) {
        return json_error(StatusCode::BAD_REQUEST, "This bit doesn't take files.");
    }
    if body.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "The file is empty.");
    }
    let caps = st.usage.limits_for(&user.username).caps;
    if caps.build_file_bytes > 0 && body.len() as u64 > caps.build_file_bytes {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("Files for a bit are limited to {} MB.", caps.build_file_bytes / (1024 * 1024)),
        );
    }
    let files = st.build.store.list_files(&user.username, &id);
    if caps.build_files_per_app > 0 && files.len() as u64 >= caps.build_files_per_app {
        return json_error(
            StatusCode::BAD_REQUEST,
            format!("This bit may keep at most {} files.", caps.build_files_per_app),
        );
    }
    let total: u64 = files.iter().map(|f| f.size).sum::<u64>() + body.len() as u64;
    if caps.build_files_bytes_per_app > 0 && total > caps.build_files_bytes_per_app {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("This bit's files are limited to {} MB in total.", caps.build_files_bytes_per_app / (1024 * 1024)),
        );
    }
    let raw_name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .map(crate::percent_decode)
        .unwrap_or_default();
    if raw_name.trim().is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Missing file name.");
    }
    let mime = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .chars()
        .take(120)
        .collect::<String>();
    let file = FileMeta {
        id: new_id("file"),
        name: crate::docs::safe_file_name(&raw_name),
        size: body.len() as u64,
        mime: if mime.trim().is_empty() { "application/octet-stream".into() } else { mime },
        created_at: now(),
    };
    match st.build.store.save_file(&user.username, &id, &file, &body) {
        Ok(()) => Json(json!(file)).into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn app_file_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, file_id)): Path<(String, String)>,
) -> Response {
    let user = match require_user(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !valid_app_id(&id) || !valid_file_id(&file_id) {
        return no_such_app();
    }
    if st.build.store.get(&user.username, &id).is_none() {
        return no_such_app();
    }
    match st.build.store.delete_file(&user.username, &id, &file_id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
