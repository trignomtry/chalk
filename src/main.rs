mod agent;
mod auth;
mod canvas;
mod store;

use std::{env, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{agent::AgentCtx, canvas::Canvas};

const INDEX_HTML: &str = include_str!("index.html");

pub struct AppState {
    pub http: reqwest::Client,
    pub ollama_url: String,
    pub model: String,
    /// Commit this build was made from (set by `run-local.sh` / `chalk-service.sh`), shown in the UI.
    pub version: Option<String>,
    pub store: store::Store,
    pub auth: auth::AuthConfig,
    pub limiter: auth::Limiter,
}

#[derive(Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Deserialize)]
struct ChatRequest {
    messages: Vec<ChatMessage>,
}

#[tokio::main]
async fn main() {
    let port = env::var("PORT").unwrap_or_else(|_| "8087".into());
    let bind = env::var("BIND").unwrap_or_else(|_| "127.0.0.1".into());
    let ollama_url = env::var("OLLAMA_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:11434".into())
        .trim_end_matches('/')
        .to_string();
    let model = env::var("MODEL").unwrap_or_else(|_| "gemma4:e2b".into());
    let data_path = env::var("CHALK_DATA").unwrap_or_else(|_| "data/chalk.json".into());

    let store = store::Store::open(&data_path).unwrap_or_else(|e| {
        eprintln!("Could not open data file {data_path}: {e}");
        std::process::exit(1);
    });
    auth::warm_up();

    let state = Arc::new(AppState {
        // No overall timeout: chat responses are long-lived streams.
        http: reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("failed to build HTTP client"),
        ollama_url: ollama_url.clone(),
        model: model.clone(),
        version: env::var("CHALK_VERSION").ok().filter(|v| !v.is_empty()),
        store,
        auth: auth::AuthConfig::from_env(),
        limiter: auth::Limiter::default(),
    });

    let app = Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route("/api/status", get(status))
        .route("/api/me", get(me))
        .route("/api/chat", post(chat))
        .route("/api/canvas", post(canvas_save).delete(canvas_disconnect))
        .route("/api/canvas/assignments", get(canvas_assignments))
        .route("/api/signup", post(auth::signup))
        .route("/api/login", post(auth::login))
        .route("/api/logout", post(auth::logout))
        .with_state(state.clone());

    let addr: SocketAddr = format!("{bind}:{port}")
        .parse()
        .unwrap_or_else(|e| panic!("bad BIND/PORT ({bind}:{port}): {e}"));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Could not listen on http://{addr}: {e}");
            std::process::exit(1);
        }
    };

    println!("Chalk is running at http://{addr}");
    println!("  model:  {model}");
    println!("  ollama: {ollama_url}");
    println!("  data:   {}", state.store.path().display());
    let legacy = state.store.passwordless_accounts();
    if legacy > 0 {
        println!(
            "  note:   {legacy} account(s) in the data file have no password (left over from the old Vortice \
             login). They can't log in and their usernames stay reserved; delete them from the file to free the names."
        );
    }
    // `ConnectInfo` gives the handlers the caller's address, used for rate limiting.
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .await
        .expect("server error");
}

// ---- helpers -------------------------------------------------------------------------

fn json_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn unauthorized() -> Response {
    json_error(StatusCode::UNAUTHORIZED, "Please log in.")
}

fn token_hint(token: &str) -> String {
    let tail: String = token.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("…{tail}")
}

// ---- status / session ----------------------------------------------------------------

/// Reports whether Ollama is reachable and whether the model has been pulled.
async fn status(State(st): State<Arc<AppState>>) -> Json<Value> {
    let url = format!("{}/api/tags", st.ollama_url);
    let result = async {
        let resp = st.http.get(&url).send().await?.error_for_status()?;
        resp.json::<Value>().await
    }
    .await;

    match result {
        Ok(tags) => {
            let latest = format!("{}:latest", st.model);
            let installed = tags["models"].as_array().is_some_and(|models| {
                models.iter().any(|m| {
                    m["name"]
                        .as_str()
                        .is_some_and(|n| n == st.model || n == latest)
                })
            });
            Json(json!({
                "model": st.model,
                "version": st.version,
                "ollama_url": st.ollama_url,
                "ollama_up": true,
                "model_installed": installed,
            }))
        }
        Err(e) => Json(json!({
            "model": st.model,
            "version": st.version,
            "ollama_url": st.ollama_url,
            "ollama_up": false,
            "model_installed": false,
            "error": e.without_url().to_string(),
        })),
    }
}

/// The profile JSON the UI uses. Never includes the password hash or the Canvas token.
pub fn me_json(user: &store::User) -> Value {
    let canvas = match &user.canvas {
        Some(c) => json!({ "connected": true, "base_url": c.base_url, "token_hint": token_hint(&c.token) }),
        None => json!({ "connected": false }),
    };
    json!({
        "logged_in": true,
        "user": { "username": user.username, "display_name": user.display_name },
        "canvas": canvas,
    })
}

/// Who am I, and is Canvas connected?
async fn me(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let body = match auth::current_user(&st, &headers) {
        None => json!({ "logged_in": false }),
        Some((_, user)) => me_json(&user),
    };
    let mut resp = Json(body).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    resp
}

// ---- Canvas (read-only) --------------------------------------------------------------

#[derive(Deserialize)]
struct CanvasSave {
    base_url: String,
    /// Leave blank to keep the token that's already saved (e.g. when only changing the address).
    #[serde(default)]
    token: String,
}

/// Saves the user's Canvas address + access token after proving they work with a
/// read-only request (GET /api/v1/users/self).
async fn canvas_save(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(body): Json<CanvasSave>) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else { return unauthorized() };

    let base_url = match canvas::normalize_base_url(&body.base_url) {
        Ok(u) => u,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let mut token = body.token.trim().to_string();
    if token.is_empty() {
        // Only reuse the saved token for the same Canvas address; never hand an old
        // token to a different host.
        match &user.canvas {
            Some(c) if c.base_url == base_url => token = c.token.clone(),
            Some(_) => {
                return json_error(StatusCode::BAD_REQUEST, "You changed the Canvas address, so paste a token for it.");
            }
            None => return json_error(StatusCode::BAD_REQUEST, "Paste your Canvas access token."),
        }
    }
    if token.len() > 512 || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return json_error(StatusCode::BAD_REQUEST, "That doesn't look like a Canvas access token.");
    }

    let client = match Canvas::new(&base_url, &token) {
        Ok(c) => c,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let canvas_name = match client.whoami().await {
        Ok(n) => n,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
    };

    if let Err(e) = st.store.set_canvas(&user.username, &base_url, &token) {
        eprintln!("could not save canvas config: {e}");
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't save that. Check the Chalk server log.");
    }
    Json(json!({ "ok": true, "canvas_user": canvas_name, "base_url": base_url, "token_hint": token_hint(&token) }))
        .into_response()
}

/// Forgets the saved Canvas address + token.
async fn canvas_disconnect(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else { return unauthorized() };
    match st.store.clear_canvas(&user.username) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            eprintln!("could not clear canvas config: {e}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "Couldn't save that. Check the Chalk server log.")
        }
    }
}

#[derive(Deserialize)]
struct MonthQuery {
    /// `YYYY-MM`; defaults to the current month.
    month: Option<String>,
}

/// The logged-in user's Canvas items due in a month (same data the chat tool reads).
async fn canvas_assignments(State(st): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<MonthQuery>) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else { return unauthorized() };
    let Some(cfg) = &user.canvas else {
        return json_error(StatusCode::CONFLICT, "Canvas isn't connected yet.");
    };
    let (year, month) = match canvas::parse_month(q.month.as_deref()) {
        Ok(ym) => ym,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
    };
    let client = match Canvas::new(&cfg.base_url, &cfg.token) {
        Ok(c) => c,
        Err(e) => return json_error(StatusCode::BAD_GATEWAY, e.to_string()),
    };
    match client.assignments_in_month(year, month).await {
        Ok(items) => Json(json!({ "month": format!("{year}-{month:02}"), "items": items })).into_response(),
        Err(e) => json_error(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

// ---- chat ----------------------------------------------------------------------------

/// Runs the conversation through the agent loop (Ollama + read-only tools) and
/// streams the reply back as NDJSON.
async fn chat(State(st): State<Arc<AppState>>, headers: HeaderMap, Json(req): Json<ChatRequest>) -> Response {
    let Some((_, user)) = auth::current_user(&st, &headers) else { return unauthorized() };

    // The browser may only supply the visible conversation; system/tool turns are ours.
    if req.messages.is_empty() || req.messages.iter().any(|m| m.role != "user" && m.role != "assistant") {
        return json_error(StatusCode::BAD_REQUEST, "Bad conversation.");
    }

    let canvas = user.canvas.as_ref().and_then(|c| Canvas::new(&c.base_url, &c.token).ok());
    let ctx = AgentCtx { user_name: user.display_name, canvas };
    agent::stream_chat(st, ctx, req.messages)
}
