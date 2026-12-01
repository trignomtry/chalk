use std::{env, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const INDEX_HTML: &str = include_str!("index.html");

struct AppState {
    http: reqwest::Client,
    ollama_url: String,
    model: String,
}

#[derive(Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    content: String,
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

    let state = Arc::new(AppState {
        // No overall timeout: chat responses are long-lived streams.
        http: reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("failed to build HTTP client"),
        ollama_url: ollama_url.clone(),
        model: model.clone(),
    });

    let app = Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route("/api/status", get(status))
        .route("/api/chat", post(chat))
        .with_state(state);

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
    axum::serve(listener, app).await.expect("server error");
}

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
                "ollama_url": st.ollama_url,
                "ollama_up": true,
                "model_installed": installed,
            }))
        }
        Err(e) => Json(json!({
            "model": st.model,
            "ollama_url": st.ollama_url,
            "ollama_up": false,
            "model_installed": false,
            "error": e.to_string(),
        })),
    }
}

/// Forwards the conversation to Ollama and streams its NDJSON reply straight
/// back to the browser. Dropping the response (e.g. the Stop button) drops the
/// upstream connection too, which makes Ollama stop generating.
async fn chat(State(st): State<Arc<AppState>>, Json(req): Json<ChatRequest>) -> Response {
    let body = json!({
        "model": st.model,
        "messages": req.messages,
        "stream": true,
    });

    let upstream = match st
        .http
        .post(format!("{}/api/chat", st.ollama_url))
        .json(&body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let msg = format!(
                "Can't reach Ollama at {} ({e}). Is `ollama serve` running?",
                st.ollama_url
            );
            return (StatusCode::BAD_GATEWAY, Json(json!({ "error": msg }))).into_response();
        }
    };

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(upstream.bytes_stream()))
        .expect("valid response")
}
