//! JSON endpoints for the memory controls. Every handler requires the signed-in user and only
//! ever touches that user's data.
//!
//! * `GET    /api/memory/index?thread=`
//! * `GET    /api/memory/entries?thread=&category=&q=&include=archived&limit=`
//! * `POST   /api/memory/search`          {query, thread?, categories?, subcategories?, scope?, deep?, limit?}
//! * `PATCH  /api/memory/entries/{id}`
//! * `DELETE /api/memory/entries/{id}`
//! * `POST   /api/memory/promote`         {id, to}
//! * `POST   /api/memory/clear`           {scope}
//! * `GET    /api/memory/migration`
//! * `POST   /api/memory/migrate`

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{AppState, auth, learner::LearnerData};

use super::{
    access::{Corpus, Reader, ThreadInfo},
    corpus_in,
    index::category_rank,
    interpret::RuleInterpreter,
    migrate,
    model::{Entry, GENERAL, SHARED, Temporal, Visibility, norm_scope},
    prompt,
    retrieve::{Mode, Request, ScopeSel, retrieve},
    store::{EntryPatch, MemStore, PromoteTo},
    text, with_active_at,
};

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/memory/index", get(index_get))
        .route("/api/memory/entries", get(entries_get))
        .route(
            "/api/memory/entries/{id}",
            axum::routing::patch(entry_patch).delete(entry_delete),
        )
        .route("/api/memory/search", post(search_post))
        .route("/api/memory/promote", post(promote_post))
        .route("/api/memory/clear", post(clear_post))
        .route("/api/memory/migration", get(migration_get))
        .route("/api/memory/migrate", post(migrate_post))
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn username(st: &AppState, headers: &HeaderMap) -> Result<String, Response> {
    auth::current_user(st, headers)
        .map(|(_, u)| u.username)
        .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "Please log in."))
}

fn io_failure(e: impl std::fmt::Display) -> Response {
    eprintln!("memory api error: {e}");
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Couldn't read or save your memory. Check the server log.",
    )
}

fn unavailable() -> Response {
    err(
        StatusCode::SERVICE_UNAVAILABLE,
        "The segmented memory store is not active yet (migration has not validated). Memory still works from memory.md; see /api/memory/migration.",
    )
}

fn load(st: &AppState, user: &str) -> Result<LearnerData, Response> {
    st.learners
        .read(user, |d| d.clone())
        .map_err(io_failure)
}

pub fn thread_infos(data: &LearnerData) -> Vec<ThreadInfo> {
    data.chat_threads
        .iter()
        .map(|t| ThreadInfo {
            id: t.id.clone(),
            title: t.title.clone(),
            purpose: t.purpose.clone(),
            archived: t.archived,
        })
        .collect()
}

/// Resolve a `thread` / `scope` parameter to a scope id the person owns. Archived threads are
/// fine (their memory stays inspectable); unknown ids are not.
fn resolve_scope(st: &AppState, user: &str, data: &LearnerData, raw: &str) -> Result<String, Response> {
    let scope = norm_scope(raw);
    if scope == GENERAL || scope == SHARED {
        return Ok(scope);
    }
    if data.chat_thread(&scope).is_some() {
        return Ok(scope);
    }
    let ms = MemStore::new(st.learners.dir());
    let exists = ms
        .txn(user, |t| Ok(t.has_segment(&scope)))
        .map_err(io_failure)?;
    if exists {
        Ok(scope)
    } else {
        Err(err(StatusCode::NOT_FOUND, "No memory for that thread."))
    }
}

pub fn entry_json(corpus: &Corpus, e: &Entry) -> Value {
    let mut v = serde_json::to_value(e).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.insert("scopeLabel".into(), json!(corpus.label(&e.scope)));
        o.insert("node".into(), json!(e.node()));
    }
    v
}

fn manifest_json(m: &migrate::Manifest, ms: &MemStore, user: &str) -> Value {
    let sources: Vec<Value> = m
        .sources
        .iter()
        .map(|(file, r)| {
            let on_disk = ms.learners_dir().join(file);
            json!({
                "file": file,
                "scope": r.scope,
                "state": r.state,
                "sha256": r.sha256,
                "bytes": r.size,
                "bullets": r.bullets,
                "created": r.created,
                "alreadyPresent": r.already_present,
                "skippedTombstoned": r.skipped_tombstoned,
                "archivedCalendarNotes": r.archived_calendar_notes,
                "entries": r.entry_ids.len(),
                "importedAt": r.imported_at,
                "updatedAt": r.updated_at,
                "validation": r.validation,
                "error": r.error,
                "originalPreserved": on_disk.is_file(),
            })
        })
        .collect();
    json!({
        "user": user,
        "primary": m.primary,
        "validated": m.validated,
        "createdAt": m.created_at,
        "updatedAt": m.updated_at,
        "lastError": m.last_error,
        "seeded": m.seeded,
        "sources": sources,
        "note": "Original memory.md files are never modified or deleted by migration.",
    })
}

#[derive(Deserialize, Default)]
struct ThreadQuery {
    #[serde(default)]
    thread: Option<String>,
}

async fn index_get(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ThreadQuery>,
) -> Response {
    let user = match username(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let data = match load(&st, &user) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let scope = match resolve_scope(&st, &user, &data, q.thread.as_deref().unwrap_or("")) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let threads = thread_infos(&data);
    let ms = MemStore::new(st.learners.dir());
    let reader = Reader::for_thread(&scope);
    let out = with_active_at(&ms, &user, |t| {
        let corpus = corpus_in(t, &threads)?;
        let idx = t.index()?;
        let now = t.now();
        let rendered = prompt::index_for(&corpus, &reader, now, 2000);
        let mut scopes = Vec::new();
        for (sc, si) in &idx.scopes {
            let count: u32 = si.nodes.iter().map(|n| n.count).sum();
            scopes.push(json!({
                "scope": sc,
                "label": corpus.label(sc),
                "archived": corpus.thread(sc).is_some_and(|t| t.archived),
                "entries": count,
                "nodes": si.nodes,
            }));
        }
        let total = corpus.entries.iter().filter(|e| !e.is_hidden(now)).count();
        let archived = corpus.entries.iter().filter(|e| e.is_hidden(now)).count();
        Ok(json!({
            "thread": scope,
            "rendered": rendered,
            "scopes": scopes,
            "totals": { "entries": total, "archived": archived },
            "generatedAt": idx.generated_at,
        }))
    });
    match out {
        Some(Ok(v)) => Json(v).into_response(),
        Some(Err(e)) => io_failure(e),
        None => unavailable(),
    }
}

#[derive(Deserialize, Default)]
struct EntriesQuery {
    #[serde(default)]
    thread: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    include: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn entries_get(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<EntriesQuery>,
) -> Response {
    let user = match username(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let data = match load(&st, &user) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let raw = q.thread.as_deref().unwrap_or("");
    let all_scopes = raw.trim() == "all";
    let scope = if all_scopes {
        String::new()
    } else {
        match resolve_scope(&st, &user, &data, raw) {
            Ok(s) => s,
            Err(r) => return r,
        }
    };
    let threads = thread_infos(&data);
    let ms = MemStore::new(st.learners.dir());
    let want_cat = q.category.as_deref().map(super::model::canon_category);
    let needle = text::normalize(q.q.as_deref().unwrap_or(""));
    let include_archived = q.include.as_deref() == Some("archived");
    let limit = q.limit.unwrap_or(500).clamp(1, 2000);
    let out = with_active_at(&ms, &user, |t| {
        let corpus = corpus_in(t, &threads)?;
        let now = t.now();
        let mut list: Vec<&Entry> = corpus
            .entries
            .iter()
            .filter(|e| all_scopes || e.scope == scope)
            .filter(|e| include_archived || !e.is_hidden(now))
            .filter(|e| want_cat.as_ref().is_none_or(|c| *c == e.category))
            .filter(|e| {
                needle.is_empty() || {
                    let hay = text::normalize(&format!(
                        "{} {} {} {}",
                        e.text,
                        e.keywords.join(" "),
                        e.subcategory,
                        e.title.as_deref().unwrap_or("")
                    ));
                    needle.split(' ').all(|w| hay.contains(w))
                }
            })
            .collect();
        list.sort_by(|a, b| {
            category_rank(&a.category)
                .cmp(&category_rank(&b.category))
                .then(a.category.cmp(&b.category))
                .then(a.subcategory.cmp(&b.subcategory))
                .then(a.created_at.cmp(&b.created_at))
        });
        let total = list.len();
        let entries: Vec<Value> = list.iter().take(limit).map(|e| entry_json(&corpus, e)).collect();
        Ok(json!({ "thread": if all_scopes { "all".to_string() } else { scope.clone() }, "entries": entries, "total": total }))
    });
    match out {
        Some(Ok(v)) => Json(v).into_response(),
        Some(Err(e)) => io_failure(e),
        None => unavailable(),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SearchBody {
    #[serde(default)]
    query: String,
    #[serde(default)]
    thread: Option<String>,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    subcategories: Vec<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    deep: bool,
    #[serde(default)]
    limit: Option<usize>,
}

async fn search_post(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<SearchBody>,
) -> Response {
    let user = match username(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let data = match load(&st, &user) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let scope = match resolve_scope(&st, &user, &data, body.thread.as_deref().unwrap_or("")) {
        Ok(s) => s,
        Err(r) => return r,
    };
    if body.query.trim().is_empty() && body.categories.is_empty() && body.subcategories.is_empty() {
        return err(StatusCode::BAD_REQUEST, "Give a query, categories or subcategories.");
    }
    let threads = thread_infos(&data);
    let ms = MemStore::new(st.learners.dir());
    let reader = Reader::for_thread(&scope);
    let mut req = Request::new(&body.query, Mode::Tool, body.limit.unwrap_or(10));
    req.categories = body.categories.clone();
    req.subcategories = body.subcategories.clone();
    req.scope = ScopeSel::parse(body.scope.as_deref().unwrap_or(""));
    req.deep = body.deep;
    let out = with_active_at(&ms, &user, |t| {
        let corpus = corpus_in(t, &threads)?;
        let r = retrieve(&corpus, &reader, &req, &RuleInterpreter, t.now());
        let hits: Vec<Value> = r
            .hits
            .iter()
            .map(|h| {
                let mut v = entry_json(&corpus, &h.entry);
                if let Some(o) = v.as_object_mut() {
                    o.insert("why".into(), json!(h.why));
                    o.insert("score".into(), json!(h.score));
                    o.insert("kind".into(), json!(format!("{:?}", h.kind).to_lowercase()));
                    o.insert("pass".into(), json!(h.pass));
                }
                v
            })
            .collect();
        Ok(json!({
            "hits": hits,
            "omitted": r.omitted,
            "secondPass": r.second_pass,
            "topics": r.topics,
            "threads": r.threads,
            "denied": r.denied,
            "readable": r.readable,
        }))
    });
    match out {
        Some(Ok(v)) => Json(v).into_response(),
        Some(Err(e)) => io_failure(e),
        None => unavailable(),
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PatchBody {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    subcategory: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    keywords: Option<Vec<String>>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    visibility: Option<String>,
    /// `long_term` or `temporary`.
    #[serde(default)]
    temporal: Option<String>,
    #[serde(default)]
    expires_in_days: Option<i64>,
}

async fn entry_patch(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PatchBody>,
) -> Response {
    let user = match username(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let data = match load(&st, &user) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let threads = thread_infos(&data);
    let visibility = match body.visibility.as_deref() {
        None | Some("") => None,
        Some(v) => match Visibility::parse(v) {
            Some(v) => Some(v),
            None => return err(StatusCode::BAD_REQUEST, "visibility must be thread, shared or sealed."),
        },
    };
    let ms = MemStore::new(st.learners.dir());
    let out = with_active_at(&ms, &user, |t| {
        let now = t.now();
        let temporal = match body.temporal.as_deref() {
            Some("long_term") | Some("longterm") => Some(Temporal::LongTerm),
            Some("temporary") => Some(Temporal::Temporary {
                expires_at: body.expires_in_days.filter(|d| *d > 0).map(|d| now + d * 86_400),
            }),
            _ => None,
        };
        let patch = EntryPatch {
            text: body.text.clone(),
            category: body.category.clone(),
            subcategory: body.subcategory.clone(),
            title: body.title.clone().map(Some),
            keywords: body.keywords.clone(),
            pinned: body.pinned,
            visibility,
            temporal,
            refs: None,
        };
        let updated = t.update(&id, patch)?;
        let corpus = corpus_in(t, &threads)?;
        Ok(updated.map(|e| entry_json(&corpus, &e)))
    });
    match out {
        Some(Ok(Some(v))) => Json(json!({ "entry": v })).into_response(),
        Some(Ok(None)) => err(StatusCode::NOT_FOUND, "No memory with that id."),
        Some(Err(e)) => io_failure(e),
        None => unavailable(),
    }
}

async fn entry_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let user = match username(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let ms = MemStore::new(st.learners.dir());
    let out = with_active_at(&ms, &user, |t| t.delete(&id, "user_edit"));
    match out {
        Some(Ok(Some(_))) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Some(Ok(None)) => err(StatusCode::NOT_FOUND, "No memory with that id."),
        Some(Err(e)) => io_failure(e),
        None => unavailable(),
    }
}

#[derive(Deserialize)]
struct PromoteBody {
    id: String,
    #[serde(default)]
    to: String,
}

async fn promote_post(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<PromoteBody>,
) -> Response {
    let user = match username(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let data = match load(&st, &user) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let to = if body.to.trim().is_empty() {
        PromoteTo::Shared
    } else {
        match PromoteTo::parse(&body.to) {
            Some(t) => t,
            None => return err(StatusCode::BAD_REQUEST, "`to` must be shared, core or general."),
        }
    };
    let threads = thread_infos(&data);
    let ms = MemStore::new(st.learners.dir());
    let out = with_active_at(&ms, &user, |t| {
        let r = t.promote(&body.id, to)?;
        let corpus = corpus_in(t, &threads)?;
        Ok(r.map(|(e, moved)| (entry_json(&corpus, &e), moved)))
    });
    match out {
        Some(Ok(Some((v, moved)))) => Json(json!({ "entry": v, "moved": moved })).into_response(),
        Some(Ok(None)) => err(StatusCode::NOT_FOUND, "No memory with that id."),
        Some(Err(e)) => io_failure(e),
        None => unavailable(),
    }
}

#[derive(Deserialize)]
struct ClearBody {
    #[serde(default)]
    scope: String,
}

async fn clear_post(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ClearBody>,
) -> Response {
    let user = match username(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let raw = body.scope.trim();
    if raw.is_empty() || raw == "all" {
        return err(
            StatusCode::BAD_REQUEST,
            "Name the scope to clear: general, shared or a thread id. Clearing everything at once is not offered.",
        );
    }
    let data = match load(&st, &user) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let scope = match resolve_scope(&st, &user, &data, raw) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let ms = MemStore::new(st.learners.dir());
    let out = with_active_at(&ms, &user, |t| t.clear_scope(&scope, "clear"));
    match out {
        Some(Ok(n)) => Json(json!({ "cleared": n, "scope": scope })).into_response(),
        Some(Err(e)) => io_failure(e),
        None => unavailable(),
    }
}

async fn migration_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = match username(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let ms = MemStore::new(st.learners.dir());
    // Reading the status also gives a lazy migration its chance to run.
    let _ = with_active_at(&ms, &user, |_| Ok(()));
    match ms.txn(&user, |t| migrate::read_manifest(t)) {
        Ok(m) => Json(manifest_json(&m, &ms, &user)).into_response(),
        Err(e) => io_failure(e),
    }
}

async fn migrate_post(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let user = match username(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let ms = MemStore::new(st.learners.dir());
    match migrate::migrate_now(&ms, &user) {
        Ok(m) => Json(manifest_json(&m, &ms, &user)).into_response(),
        Err(e) => io_failure(e),
    }
}
