//! HTTP endpoints for Chalk Build, shared by the web, iPhone and Mac clients.
//!
//! ```text
//! GET    /api/apps                       status, apps, proposals waiting, jobs
//! POST   /api/apps                       {description, name?, permissions?}  person-initiated build
//! GET    /api/apps/{id}                  one app
//! DELETE /api/apps/{id}
//! GET    /api/apps/{id}/canvas           the resolved Chalk Canvas tree
//! POST   /api/apps/{id}/event            {action, payload?, inputs?} → new canvas tree
//! POST   /api/apps/{id}/change           {instruction, scope?: "ui"|"both"}   person-initiated change
//! POST   /api/apps/{id}/permissions      {permissions: [...]}
//! GET    /api/apps/{id}/source           logic source and interface document, for transparency
//! POST   /api/apps/proposals/{id}/approve   {permissions?}
//! POST   /api/apps/proposals/{id}/dismiss
//! GET    /api/apps/jobs/{id}             build progress
//! ```
//!
//! Every route needs the signed-in person; every app and proposal is looked up under that
//! person's own directory, so ids from another account simply do not exist.

use std::sync::Arc;

use axum::{
    Json,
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

pub fn app_json(m: &AppMeta) -> Value {
    json!({
        "id": m.id, "name": m.name, "description": m.description, "icon": m.icon, "accent": m.accent,
        "status": m.status, "lastError": m.last_error,
        "permissions": permission_json(&m.permissions),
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
    json_error(StatusCode::NOT_FOUND, "That app doesn't exist.")
}

fn parse_permissions(ids: Option<&Vec<String>>, default: &[&str]) -> Result<Vec<String>, String> {
    let list: Vec<String> = match ids {
        Some(v) => v.clone(),
        None => default.iter().map(|s| s.to_string()).collect(),
    };
    let mut out = Vec::new();
    for id in list {
        let cap = Capability::from_id(&id).ok_or_else(|| format!("`{id}` is not a permission."))?;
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
        Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Couldn't delete the app: {e}")),
    }
}

// ---- creating and changing ---------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRequest {
    pub description: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub permissions: Option<Vec<String>>,
}

/// Starts building from a person's own explicit request (the New app sheet in a client).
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
        return json_error(StatusCode::BAD_REQUEST, "Describe what the app should do in 10–1500 characters.");
    }
    let permissions = match parse_permissions(body.permissions.as_ref(), &["storage"]) {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let proposal = match generate::create_proposal(
        &st,
        &user.username,
        "new",
        "",
        if body.name.trim().is_empty() { "New app" } else { body.name.trim() },
        &description,
        "",
        &permissions,
        "user",
    ) {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::TOO_MANY_REQUESTS, e),
    };
    start_from_proposal(&st, &user.username, proposal, permissions).await
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ApproveRequest {
    #[serde(default)]
    pub permissions: Option<Vec<String>>,
}

pub async fn proposal_approve(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<ApproveRequest>>,
) -> Response {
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
    // The person may approve fewer permissions than were suggested, never more.
    let approved = match body.and_then(|b| b.0.permissions) {
        Some(chosen) => {
            let chosen = match parse_permissions(Some(&chosen), &[]) {
                Ok(c) => c,
                Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
            };
            if let Some(extra) = chosen.iter().find(|c| !proposal.permissions.contains(c)) {
                return json_error(StatusCode::BAD_REQUEST, format!("`{extra}` wasn't part of this suggestion."));
            }
            chosen
        }
        None => proposal.permissions.clone(),
    };
    start_from_proposal(&st, &user.username, proposal, approved).await
}

/// The one place a proposal turns into work. Reached only from a person's own request.
async fn start_from_proposal(st: &Arc<AppState>, user: &str, proposal: Proposal, approved: Vec<String>) -> Response {
    let is_new = proposal.kind == "new";
    let limits = st.usage.limits_for(user);
    if is_new && limits.caps.build_apps > 0 && !limits.is_unlimited(user) && st.build.store.list(user).len() as u64 >= limits.caps.build_apps {
        return json_error(StatusCode::CONFLICT, "You've reached the limit on apps. Delete one first.");
    }
    if !is_new {
        let Some(app) = st.build.store.get(user, &proposal.app_id) else {
            return no_such_app();
        };
        if app.status != "ready" {
            return json_error(StatusCode::CONFLICT, "That app isn't ready to be changed.");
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
            job.fail("Couldn't create the app's storage.");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Couldn't create the app: {e}"));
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
            p.permissions = approved.clone();
        }
        let _ = st.build.store.save_proposals(user, &list);
    }
    let mut approved_all = approved.clone();
    if !is_new {
        if let Some(app) = st.build.store.get(user, &app_id) {
            for p in app.permissions {
                if !approved_all.contains(&p) {
                    approved_all.push(p);
                }
            }
        }
    }
    let req = GenRequest {
        app_id: app_id.clone(),
        is_new,
        scope: if proposal.kind == "ui" { Scope::UiOnly } else { Scope::Full },
        name: proposal.name.clone(),
        description: proposal.description.clone(),
        approved: approved_all,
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
    /// Extra permissions the person grants for this change.
    #[serde(default)]
    pub permissions: Option<Vec<String>>,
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
    let extra = match parse_permissions(body.permissions.as_ref(), &[]) {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let kind = if body.scope == "ui" { "ui" } else { "update" };
    let proposal = match generate::create_proposal(&st, &user.username, kind, &id, &app.name, &instruction, "", &extra, "user") {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::TOO_MANY_REQUESTS, e),
    };
    start_from_proposal(&st, &user.username, proposal, extra).await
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
        .ok_or_else(|| "The app's interface is missing.".to_string())?;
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
        return json_error(StatusCode::CONFLICT, if meta.status == "building" { "This app is still being built." } else { "This app didn't finish building." });
    }
    let model = match st.build.store.read_model(&user.username, &id) {
        Some(m) => m,
        None => {
            let r = runtime::run_app(&st, &user.username, &id, RunEvent::init()).await;
            match (r.ok, r.model) {
                (true, Some(m)) => m,
                _ => return json_error(StatusCode::UNPROCESSABLE_ENTITY, r.error.unwrap_or_else(|| "The app didn't start.".into())),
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
        return Json(json!({ "ok": false, "error": result.error.unwrap_or_else(|| "The app reported a problem.".into()), "crashed": result.crashed })).into_response();
    }
    let model = result.model.unwrap_or(Value::Null);
    match canvas_for(&st, &user.username, &st.build.store.get(&user.username, &id).unwrap_or(meta), &model) {
        Ok(tree) => Json(json!({ "ok": true, "canvas": tree, "toast": result.toast, "fuelUsed": result.fuel_used })).into_response(),
        Err(e) => Json(json!({ "ok": false, "error": format!("The app's screen couldn't be drawn: {e}"), "crashed": true })).into_response(),
    }
}

// ---- permissions and source --------------------------------------------------------------------

#[derive(Deserialize)]
pub struct PermissionRequest {
    pub permissions: Vec<String>,
}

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
    let Some(mut meta) = st.build.store.get(&user.username, &id) else {
        return no_such_app();
    };
    let wanted = match parse_permissions(Some(&body.permissions), &[]) {
        Ok(p) => p,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    // Only what the compiled program can actually use may be granted.
    let usable: Vec<String> = st
        .build
        .store
        .read_build_report(&user.username, &id, meta.logic_version)
        .and_then(|r| r["capabilities"].as_array().map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()))
        .unwrap_or_default();
    if let Some(bad) = wanted.iter().find(|c| !usable.contains(c)) {
        return json_error(StatusCode::BAD_REQUEST, format!("This app doesn't use `{bad}`."));
    }
    let lock = st.build.run_lock(&user.username, &id);
    let _g = lock.lock().await;
    meta.permissions = wanted;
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
