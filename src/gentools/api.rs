//! HTTP endpoints for generated tools (`/api/tools/*`), shared by the web, iPhone and Mac
//! clients.
//!
//! ```text
//! GET    /api/tools                              overview: tools, connections, built-ins, limits
//! GET    /api/tools/{id}                         one tool + versions + latest runs
//! PATCH  /api/tools/{id}   {enabled}             switch a tool on or off
//! DELETE /api/tools/{id}                         delete tool, versions, storage and logs
//! POST   /api/tools/{id}/permissions             {capabilities:[id], network:[{host,write}], connections:[id]} — exactly what to ALLOW
//! POST   /api/tools/{id}/versions/{n}/activate   roll back to, or approve, a version
//! GET    /api/tools/{id}/versions/{n}            one version, incl. source, schemas, examples
//! GET    /api/tools/{id}/runs?limit=&before=     execution history
//! POST   /api/tools/{id}/run     {args}          the person runs it by hand (trigger "user")
//! GET    /api/tools/connections                  connections (never the secret)
//! POST   /api/tools/connections                  {id?, label, hosts, auth:{type,name?}, secret}
//! DELETE /api/tools/connections/{id}
//! ```
//!
//! Every route needs the signed-in person; everything is looked up under that person's own
//! directory, so another account's ids simply do not exist (404).

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::runtime::run_tool;
use super::spec::{
    Connection, ConnectionAuth, Decisions, NetworkItem, Probation, Requested, ToolMeta, VersionMeta, capability_label, is_tool_capability,
    review, slugify, valid_connection_id, valid_host_pattern, valid_tool_id,
};
use crate::learner::now;
use crate::{AppState, auth, json_error, unauthorized};

fn require_user(st: &Arc<AppState>, headers: &HeaderMap) -> Result<crate::store::User, Response> {
    auth::current_user(st, headers).map(|(_, u)| u).ok_or_else(unauthorized)
}

fn not_found() -> Response {
    json_error(StatusCode::NOT_FOUND, "No such tool.")
}

// ---- views -------------------------------------------------------------------------------------

/// `active | needs_approval | update_pending | disabled | broken`
pub fn status_of(meta: &ToolMeta) -> &'static str {
    if !meta.enabled {
        return "disabled";
    }
    if meta.pending_version.is_some() && meta.active_version == 0 {
        return "needs_approval";
    }
    if meta.pending_version.is_some() {
        return "update_pending";
    }
    if meta.active_version == 0 {
        return "needs_approval";
    }
    if meta.consecutive_crashes >= 3 {
        return "broken";
    }
    "active"
}

pub fn status_label<'a>(status: &'a str) -> &'a str {
    match status {
        "active" => "Ready",
        "needs_approval" => "Needs your approval",
        "update_pending" => "Update waiting for you",
        "disabled" => "Off",
        "broken" => "Not working",
        _ => status,
    }
}

/// What the tool currently asks for: the pending version's request when one waits, else the
/// active version's.
pub fn requested_for(st: &AppState, user: &str, meta: &ToolMeta) -> Requested {
    let n = meta.pending_version.unwrap_or(meta.active_version);
    if n == 0 {
        return Requested::default();
    }
    st.tool_hub.store.version(user, &meta.id, n).map(|v| v.requested).unwrap_or_default()
}

fn requested_json(st: &AppState, user: &str, req: &Requested) -> Value {
    json!({
        "capabilities": req.capabilities.iter().map(|c| json!({
            "id": c.id, "label": capability_label(&c.id), "reason": c.reason,
        })).collect::<Vec<_>>(),
        "network": req.network.iter().map(|n| json!({
            "host": n.host, "write": n.write, "reason": n.reason,
        })).collect::<Vec<_>>(),
        "connections": req.connections.iter().map(|c| {
            let conn = st.tool_hub.store.connection(user, &c.id);
            json!({
                "id": c.id,
                "label": conn.as_ref().map(|x| x.label.clone()).unwrap_or_else(|| c.id.clone()),
                "reason": c.reason,
                "exists": conn.is_some(),
            })
        }).collect::<Vec<_>>(),
    })
}

fn granted_json(dec: &Decisions) -> Value {
    json!({
        "capabilities": dec.capabilities,
        "network": dec.network.iter().map(|n| json!({ "host": n.host, "write": n.write })).collect::<Vec<_>>(),
        "connections": dec.connections,
    })
}

/// The client-facing tool record (see docs/CHALK_TOOLS.md). Also used for chat artifact cards.
pub fn tool_view(st: &AppState, user: &str, meta: &ToolMeta) -> Value {
    let store = &st.tool_hub.store;
    let requested = requested_for(st, user, meta);
    let review = review(&requested, &meta.granted, &meta.denied);
    let version_n = if meta.active_version > 0 { meta.active_version } else { meta.pending_version.unwrap_or(0) };
    let version = if version_n > 0 { store.version(user, &meta.id, version_n) } else { None };
    let versions = store.versions(user, &meta.id);
    let status = status_of(meta);
    let connection_label = |id: &str| store.connection(user, id).map(|c| c.label).unwrap_or_else(|| id.to_string());
    json!({
        "id": meta.id,
        "name": meta.name,
        "description": meta.description,
        "category": "generated",
        "icon": meta.icon,
        "tags": meta.tags,
        "scope": meta.scope,
        "threadId": if meta.scope == "thread" { meta.thread_id.clone() } else { String::new() },
        "enabled": meta.enabled,
        "status": status,
        "statusLabel": status_label(status),
        "activeVersion": meta.active_version,
        "pendingVersion": meta.pending_version,
        "versionCount": versions.len(),
        "createdAt": meta.created_at,
        "updatedAt": meta.updated_at,
        "lastUsedAt": meta.last_used_at,
        "runCount": meta.run_count,
        "failureCount": meta.failure_count,
        "lastError": meta.last_error,
        "storageBytes": meta.storage_bytes,
        "origin": serde_json::to_value(&meta.origin).unwrap_or(Value::Null),
        "inputSchema": version.as_ref().map(|v| v.input_schema.clone()).unwrap_or(Value::Null),
        "outputSchema": version.as_ref().map(|v| v.output_schema.clone()).unwrap_or(Value::Null),
        "inputFields": version.as_ref().map(|v| super::schema::describe_fields(&v.input_schema)).unwrap_or_default(),
        "outputFields": version.as_ref().map(|v| super::schema::describe_fields(&v.output_schema)).unwrap_or_default(),
        "permissions": {
            "requested": requested_json(st, user, &requested),
            "granted": granted_json(&meta.granted),
            "denied": granted_json(&meta.denied),
            "needsReview": review.undecided > 0,
        },
        "probationVersion": meta.probation.as_ref().map(|p| p.version),
        "connectionsUsed": meta.granted.connections.iter().map(|id| json!({ "id": id, "label": connection_label(id) })).collect::<Vec<_>>(),
    })
}

pub fn version_view(st: &AppState, user: &str, meta: &ToolMeta, v: &VersionMeta) -> Value {
    let status = if v.n == meta.active_version && meta.active_version > 0 {
        "active"
    } else if Some(v.n) == meta.pending_version {
        "pending_approval"
    } else if v.outcome == "rolled_back" {
        "rolled_back"
    } else if v.outcome == "failed" {
        "failed"
    } else {
        "superseded"
    };
    json!({
        "n": v.n,
        "status": status,
        "createdAt": v.created_at,
        "createdBy": v.created_by,
        "note": v.note,
        "description": v.description,
        "sha256": v.sha256,
        "sizeBytes": v.size_bytes,
        "requested": requested_json(st, user, &v.requested),
        "examples": v.examples.len(),
        "active": v.n == meta.active_version && meta.active_version > 0,
        "error": v.error,
    })
}

fn run_view(r: &super::spec::RunRecord) -> Value {
    serde_json::to_value(r).unwrap_or(Value::Null)
}

pub fn connections_view(st: &AppState, user: &str) -> Vec<Value> {
    let tools = st.tool_hub.store.list(user);
    st.tool_hub
        .store
        .connections(user)
        .iter()
        .map(|c| {
            let used_by: Vec<String> = tools.iter().filter(|t| t.granted.connections.contains(&c.id)).map(|t| t.id.clone()).collect();
            c.view(&used_by)
        })
        .collect()
}

/// Built-in capability areas Chalk ships with (read-only in the Tools screen).
pub fn builtins() -> Vec<Value> {
    [
        ("calendar", "Calendar", "Your calendar: seeing, adding, changing and removing events."),
        ("memory", "Memory", "What Chalk remembers about you, and searching past conversations."),
        ("web", "Web search & browsing", "Looking things up on the web, and browser tasks you ask Chalk to run."),
        ("schedule", "Reminders & follow-ups", "Scheduled check-ins and things Chalk should do later."),
        ("bits", "Bits", "Small apps Chalk builds for you to use (see the Bits screen)."),
    ]
    .iter()
    .map(|(id, label, description)| json!({ "id": id, "label": label, "description": description, "category": "built-in" }))
    .collect()
}

/// After grants change: a waiting version whose every request is now decided (granted or
/// denied) becomes active. Returns the (possibly updated) meta.
pub fn maybe_activate_pending(st: &Arc<AppState>, user: &str, meta: &ToolMeta) -> ToolMeta {
    let Some(pending) = meta.pending_version else { return meta.clone() };
    let Some(version) = st.tool_hub.store.version(user, &meta.id, pending) else { return meta.clone() };
    if review(&version.requested, &meta.granted, &meta.denied).undecided > 0 {
        return meta.clone();
    }
    let previous = meta.active_version;
    let mut next = meta.clone();
    next.active_version = pending;
    next.pending_version = None;
    next.updated_at = now();
    next.last_error = String::new();
    next.probation = (previous > 0 && previous != pending).then_some(Probation { version: pending, previous, runs: 0, crashes: 0 });
    let _ = st.tool_hub.store.save(user, &next);
    next
}

fn availability(st: &AppState) -> (bool, bool, String) {
    let can_run = st.build.can_run();
    let can_build = st.build.can_build();
    let status = if !can_run {
        "Generated tools can't run on this server yet: the sandbox helper is not installed.".to_string()
    } else if !can_build {
        "Chalk can use its existing tools, but can't build new ones on this server right now.".to_string()
    } else {
        String::new()
    };
    (can_run, can_build, status)
}

// ---- handlers ----------------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ListQuery {
    limit: Option<usize>,
    before: Option<i64>,
}

async fn tools_overview(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    let (available, can_build, status) = availability(&st);
    let tools = st.tool_hub.store.list(&user.username);
    let caps = st.usage.limits_for(&user.username).caps;
    Json(json!({
        "available": available,
        "canBuild": can_build,
        "status": status,
        "tools": tools.iter().map(|t| tool_view(&st, &user.username, t)).collect::<Vec<_>>(),
        "connections": connections_view(&st, &user.username),
        "builtins": builtins(),
        "limits": { "tools": caps.tools, "toolsUsed": tools.len() },
    }))
    .into_response()
}

async fn tool_get(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    if !valid_tool_id(&id) {
        return not_found();
    }
    let Some(meta) = st.tool_hub.store.get(&user.username, &id) else { return not_found() };
    let mut view = tool_view(&st, &user.username, &meta);
    let versions: Vec<Value> = st
        .tool_hub
        .store
        .versions(&user.username, &id)
        .iter()
        .map(|v| version_view(&st, &user.username, &meta, v))
        .collect();
    view.as_object_mut().map(|o| {
        o.insert("versions".into(), Value::Array(versions));
        o.insert("latestRuns".into(), json!(st.tool_hub.store.runs(&user.username, &id, 12, None).iter().map(run_view).collect::<Vec<_>>()));
    });
    Json(view).into_response()
}

#[derive(Deserialize)]
struct EnabledBody {
    enabled: bool,
}

async fn tool_patch(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>, Json(body): Json<EnabledBody>) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    if !valid_tool_id(&id) {
        return not_found();
    }
    match st.tool_hub.store.update(&user.username, &id, |m| {
        m.enabled = body.enabled;
        m.updated_at = now();
    }) {
        Ok(Some((meta, _))) => Json(tool_view(&st, &user.username, &meta)).into_response(),
        _ => not_found(),
    }
}

async fn tool_delete(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    if !valid_tool_id(&id) {
        return not_found();
    }
    match st.tool_hub.store.delete(&user.username, &id) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(_) => not_found(),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct PermissionsBody {
    capabilities: Vec<String>,
    network: Vec<NetworkItem>,
    connections: Vec<String>,
}

async fn tool_permissions(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PermissionsBody>,
) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    if !valid_tool_id(&id) {
        return not_found();
    }
    let Some(meta) = st.tool_hub.store.get(&user.username, &id) else { return not_found() };

    // The body is exactly the set to ALLOW. Anything requested but not allowed is turned off.
    let mut granted = Decisions::default();
    for cap in &body.capabilities {
        let cap = cap.trim().to_ascii_lowercase();
        if !is_tool_capability(&cap) {
            return json_error(StatusCode::BAD_REQUEST, format!("`{cap}` is not a capability a tool can be granted."));
        }
        if !granted.capabilities.contains(&cap) {
            granted.capabilities.push(cap);
        }
    }
    for item in &body.network {
        let host = item.host.trim().to_ascii_lowercase();
        if !valid_host_pattern(&host) {
            return json_error(StatusCode::BAD_REQUEST, format!("`{}` is not a valid host.", item.host));
        }
        let write = item.write;
        match granted.network.iter_mut().find(|n| n.host == host) {
            Some(existing) => existing.write |= write,
            None => granted.network.push(NetworkItem { host, write, reason: item.reason.clone() }),
        }
    }
    for conn in &body.connections {
        let conn = conn.trim().to_string();
        if !valid_connection_id(&conn) || st.tool_hub.store.connection(&user.username, &conn).is_none() {
            return json_error(StatusCode::BAD_REQUEST, format!("There is no connection called `{conn}`."));
        }
        if !granted.connections.contains(&conn) {
            granted.connections.push(conn);
        }
    }

    // Denied = everything the active or pending version asked for that was not allowed.
    let mut asked = Requested::default();
    for n in [meta.active_version, meta.pending_version.unwrap_or(0)] {
        if n > 0 {
            if let Some(v) = st.tool_hub.store.version(&user.username, &id, n) {
                for c in &v.requested.capabilities {
                    if !asked.capabilities.iter().any(|x| x.id == c.id) {
                        asked.capabilities.push(c.clone());
                    }
                }
                for c in &v.requested.connections {
                    if !asked.connections.iter().any(|x| x.id == c.id) {
                        asked.connections.push(c.clone());
                    }
                }
                for nw in &v.requested.network {
                    if !asked.network.iter().any(|x| x.host == nw.host) {
                        asked.network.push(nw.clone());
                    }
                }
            }
        }
    }
    let mut denied = Decisions::default();
    for c in &asked.capabilities {
        if !granted.capabilities.contains(&c.id) {
            denied.capabilities.push(c.id.clone());
        }
    }
    for c in &asked.connections {
        if !granted.connections.contains(&c.id) {
            denied.connections.push(c.id.clone());
        }
    }
    for n in &asked.network {
        if !granted.network.iter().any(|g| g.host == n.host && (g.write || !n.write)) {
            denied.network.push(NetworkItem { host: n.host.clone(), write: n.write, reason: n.reason.clone() });
        }
    }

    let updated = st
        .tool_hub
        .store
        .update(&user.username, &id, |m| {
            m.granted = granted.clone();
            m.denied = denied.clone();
            m.updated_at = now();
        })
        .ok()
        .flatten()
        .map(|(m, _)| m);
    let Some(meta) = updated else { return not_found() };
    let meta = maybe_activate_pending(&st, &user.username, &meta);
    Json(tool_view(&st, &user.username, &meta)).into_response()
}

async fn version_activate(State(st): State<Arc<AppState>>, headers: HeaderMap, Path((id, n)): Path<(String, u32)>) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    if !valid_tool_id(&id) {
        return not_found();
    }
    let Some(meta) = st.tool_hub.store.get(&user.username, &id) else { return not_found() };
    let Some(version) = st.tool_hub.store.version(&user.username, &id, n) else { return not_found() };
    if Some(n) == meta.pending_version {
        if review(&version.requested, &meta.granted, &meta.denied).undecided > 0 {
            return json_error(
                StatusCode::CONFLICT,
                "This version still has undecided permissions. Review what it asks for first, then it can go live.",
            );
        }
    }
    let previous = meta.active_version;
    let updated = st
        .tool_hub
        .store
        .update(&user.username, &id, |m| {
            if Some(n) == m.pending_version {
                m.probation = (previous > 0 && previous != n).then_some(Probation { version: n, previous, runs: 0, crashes: 0 });
                m.pending_version = None;
            } else {
                m.probation = None;
            }
            m.active_version = n;
            m.updated_at = now();
            m.last_error = String::new();
            m.consecutive_crashes = 0;
        })
        .ok()
        .flatten()
        .map(|(m, _)| m);
    let Some(meta) = updated else { return not_found() };
    Json(tool_view(&st, &user.username, &meta)).into_response()
}

async fn version_get(State(st): State<Arc<AppState>>, headers: HeaderMap, Path((id, n)): Path<(String, u32)>) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    if !valid_tool_id(&id) {
        return not_found();
    }
    let Some(meta) = st.tool_hub.store.get(&user.username, &id) else { return not_found() };
    let Some(version) = st.tool_hub.store.version(&user.username, &id, n) else { return not_found() };
    let mut view = version_view(&st, &user.username, &meta, &version);
    view.as_object_mut().map(|o| {
        o.insert("source".into(), json!(st.tool_hub.store.read_source(&user.username, &id, n).unwrap_or_default()));
        o.insert("behavior".into(), json!(version.behavior));
        o.insert("inputSchema".into(), version.input_schema.clone());
        o.insert("outputSchema".into(), version.output_schema.clone());
        o.insert("packages".into(), json!(version.packages));
        o.insert("examples".into(), serde_json::to_value(&version.examples).unwrap_or(Value::Null));
    });
    Json(view).into_response()
}

async fn tool_runs(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<ListQuery>,
) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    if !valid_tool_id(&id) {
        return not_found();
    }
    let limit = q.limit.unwrap_or(30).clamp(1, 300);
    let runs = st.tool_hub.store.runs(&user.username, &id, limit, q.before);
    Json(json!({ "runs": runs.iter().map(run_view).collect::<Vec<_>>() })).into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RunBody {
    args: Option<Value>,
}

async fn tool_run(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>, Json(body): Json<RunBody>) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    if !valid_tool_id(&id) {
        return not_found();
    }
    let args = body.args.unwrap_or(json!({}));
    if !args.is_object() {
        return json_error(StatusCode::BAD_REQUEST, "The arguments must be a JSON object.");
    }
    match run_tool(&st, &user.username, &id, args, "user", "", "The person ran it by hand from the Tools screen.").await {
        Ok(outcome) => Json(json!({
            "ok": outcome.ok,
            "crashed": outcome.crashed,
            "error": outcome.error,
            "result": outcome.result,
            "summary": outcome.summary,
            "version": outcome.version,
            "millis": outcome.millis,
            "hostCalls": serde_json::to_value(&outcome.host_calls).unwrap_or(Value::Null),
            "rolledBackTo": outcome.rolled_back_to,
        }))
        .into_response(),
        Err(e) => json_error(StatusCode::BAD_REQUEST, e),
    }
}

async fn connections_list(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    Json(json!({ "connections": connections_view(&st, &user.username) })).into_response()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ConnectionBody {
    id: Option<String>,
    label: String,
    hosts: Vec<String>,
    auth: Option<ConnectionAuthBody>,
    secret: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ConnectionAuthBody {
    #[serde(rename = "type", default)]
    kind: String,
    name: String,
}

async fn connection_create(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<ConnectionBody>) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    let label = body.label.trim().chars().take(80).collect::<String>();
    if label.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Give the connection a label, like `Vortice API key`.");
    }
    if body.hosts.is_empty() || body.hosts.len() > 12 {
        return json_error(StatusCode::BAD_REQUEST, "Say which hosts this connection may be sent to (1–12).");
    }
    let mut hosts = Vec::new();
    for h in &body.hosts {
        let h = h.trim().to_ascii_lowercase();
        if !valid_host_pattern(&h) {
            return json_error(StatusCode::BAD_REQUEST, format!("`{}` is not a valid host. Use a host name like `api.example.com`, no scheme or path.", h));
        }
        if !hosts.contains(&h) {
            hosts.push(h);
        }
    }
    let auth = body.auth.unwrap_or_default();
    let kind = auth.kind.trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "bearer" | "header" | "basic" | "query") {
        return json_error(StatusCode::BAD_REQUEST, "Say how the secret is sent: bearer token, a named header, basic auth, or a query parameter.");
    }
    let name = auth.name.trim().chars().take(80).collect::<String>();
    if matches!(kind.as_str(), "header" | "query") && name.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Say which header or query name the secret uses.");
    }
    let secret = body.secret.trim().to_string();
    if secret.is_empty() || secret.len() > 1024 {
        return json_error(StatusCode::BAD_REQUEST, "Paste the secret. It is stored only on this server and never shown again.");
    }
    let existing = st.tool_hub.store.connections(&user.username);
    let id = match body.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(want) => {
            let want = want.to_ascii_lowercase();
            if !valid_connection_id(&want) {
                return json_error(StatusCode::BAD_REQUEST, "Connection ids use lower-case letters, digits, _ or -, starting with a letter.");
            }
            want
        }
        None => {
            let base = slugify(&label);
            let base = if base.is_empty() { "connection".to_string() } else { base };
            let mut id = base.clone();
            let mut n = 2;
            while existing.iter().any(|c| c.id == id) {
                id = format!("{base}_{n}");
                n += 1;
            }
            id
        }
    };
    let conn = Connection {
        id: id.clone(),
        label,
        hosts,
        auth: ConnectionAuth { kind, name },
        secret,
        created_at: existing.iter().find(|c| c.id == id).map(|c| c.created_at).unwrap_or_else(now),
        last_used_at: existing.iter().find(|c| c.id == id).map(|c| c.last_used_at).unwrap_or(0),
    };
    match st.tool_hub.store.save_connection(&user.username, conn) {
        Ok(()) => {
            let tools = st.tool_hub.store.list(&user.username);
            let used_by: Vec<String> = tools.iter().filter(|t| t.granted.connections.contains(&id)).map(|t| t.id.clone()).collect();
            let saved = st.tool_hub.store.connection(&user.username, &id).unwrap();
            Json(saved.view(&used_by)).into_response()
        }
        Err(e) => json_error(StatusCode::BAD_REQUEST, format!("That connection could not be saved: {e}")),
    }
}

async fn connection_delete(State(st): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Ok(user) = require_user(&st, &headers) else { return unauthorized() };
    if !valid_connection_id(&id) {
        return json_error(StatusCode::NOT_FOUND, "No such connection.");
    }
    match st.tool_hub.store.delete_connection(&user.username, &id) {
        Ok(true) => {
            // Tools keep the grant in their record, but it now resolves to nothing: the broker
            // checks existence on every call, so the secret simply stops being attached.
            Json(json!({ "ok": true })).into_response()
        }
        _ => json_error(StatusCode::NOT_FOUND, "No such connection."),
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/tools", get(tools_overview))
        .route("/api/tools/connections", get(connections_list).post(connection_create))
        .route("/api/tools/connections/{id}", delete(connection_delete))
        .route("/api/tools/{id}", get(tool_get).patch(tool_patch).delete(tool_delete))
        .route("/api/tools/{id}/permissions", post(tool_permissions))
        .route("/api/tools/{id}/versions/{n}/activate", post(version_activate))
        .route("/api/tools/{id}/versions/{n}", get(version_get))
        .route("/api/tools/{id}/runs", get(tool_runs))
        .route("/api/tools/{id}/run", post(tool_run))
}
