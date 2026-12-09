//! The HTTP client for the four agent endpoints of Chalk Cloud.
//!
//! Everything is an **outbound** request over HTTPS (rustls). The device token is sent as a
//! bearer token and is never logged, never part of an error message and never put in a URL.

use super::error::{TransportError, classify};
use chalk_protocol::{
    ClaimRequest, ClaimResponse, CommandBatch, DEFAULT_POLL_SECS, EventAck, EventBatch, EventEnvelope, Hello, HelloResponse,
    routes,
};
use serde::{Serialize, de::DeserializeOwned};
use std::time::Duration;

/// Tunables for [`CloudClient`].
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// How long the server holds a command poll open when nothing is queued (`wait=`).
    pub poll_wait: Duration,
    /// Extra time, on top of `poll_wait`, before a command poll counts as timed out.
    pub poll_grace: Duration,
    /// Time limit for every other request.
    pub request_timeout: Duration,
    pub connect_timeout: Duration,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            poll_wait: Duration::from_secs(DEFAULT_POLL_SECS),
            poll_grace: Duration::from_secs(15),
            request_timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
        }
    }
}

/// Talks to one Chalk Cloud server as one device.
#[derive(Clone)]
pub struct CloudClient {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
    config: ClientConfig,
}

impl std::fmt::Debug for CloudClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The token must never reach a log through `{:?}`.
        f.debug_struct("CloudClient").field("base", &self.base).field("token", &self.token.as_ref().map(|_| "<hidden>")).finish()
    }
}

/// Validate and normalise a server URL: `https://host[:port]`, or `http://` only for this computer
/// (`localhost`, `127.0.0.1`, `[::1]`) so a bearer token never crosses the internet in clear text.
pub fn normalize_server_url(raw: &str) -> Result<String, TransportError> {
    let url = raw.trim().trim_end_matches('/');
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = url.strip_prefix("http://") {
        ("http", r)
    } else {
        return Err(TransportError::InvalidServer(format!(
            "'{raw}' is not a server address. Use something like https://chalk.vortice.app."
        )));
    };
    if rest.is_empty() || rest.contains('@') || rest.contains(char::is_whitespace) || rest.contains('?') || rest.contains('#') {
        return Err(TransportError::InvalidServer(format!("'{raw}' is not a usable server address.")));
    }
    let authority = rest.split('/').next().unwrap_or("");
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Err(TransportError::InvalidServer(format!("'{raw}' has no host name.")));
    }
    if scheme == "http" && !matches!(host, "localhost" | "127.0.0.1" | "::1") && !host.ends_with(".localhost") {
        return Err(TransportError::InvalidServer(format!(
            "'{raw}' is not secure. Only https:// servers are accepted (plain http:// is allowed for this computer only)."
        )));
    }
    Ok(url.to_string())
}

fn describe(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut text = e.to_string();
    let mut source = std::error::Error::source(&e);
    let mut depth = 0;
    while let Some(s) = source {
        let part = s.to_string();
        if !text.contains(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        source = s.source();
        depth += 1;
        if depth > 4 {
            break;
        }
    }
    text
}

async fn read_capped(mut resp: reqwest::Response, cap: usize) -> Result<String, TransportError> {
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if bytes.len() + chunk.len() > cap {
                    let room = cap.saturating_sub(bytes.len());
                    bytes.extend_from_slice(&chunk[..room]);
                    break;
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => return Err(TransportError::Network(describe(e))),
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

impl CloudClient {
    /// A client for `server_url`, authenticated as a paired device when `token` is given.
    pub fn new(server_url: &str, token: Option<String>) -> Result<Self, TransportError> {
        Self::with_config(server_url, token, ClientConfig::default())
    }

    pub fn with_config(server_url: &str, token: Option<String>, config: ClientConfig) -> Result<Self, TransportError> {
        let base = normalize_server_url(server_url)?;
        let http = reqwest::Client::builder()
            .connect_timeout(config.connect_timeout)
            .timeout(config.request_timeout)
            .user_agent(format!("chalk-agent/{}", crate::VERSION))
            .build()
            .map_err(|e| TransportError::InvalidServer(format!("could not set up the HTTPS client: {}", describe(e))))?;
        Ok(Self { http, base, token, config })
    }

    pub fn server_url(&self) -> &str {
        &self.base
    }

    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    fn url(&self, route: &str) -> String {
        format!("{}{route}", self.base)
    }

    fn authed(&self, req: reqwest::RequestBuilder) -> Result<reqwest::RequestBuilder, TransportError> {
        match &self.token {
            Some(t) => Ok(req.bearer_auth(t)),
            None => Err(TransportError::Unauthorized("This computer is not paired.".to_string())),
        }
    }

    async fn run<T: DeserializeOwned>(&self, req: reqwest::RequestBuilder) -> Result<T, TransportError> {
        let resp = req.send().await.map_err(|e| TransportError::Network(describe(e)))?;
        let status = resp.status();
        if status.is_success() {
            let body = read_capped(resp, 16 * 1024 * 1024).await?;
            serde_json::from_str(&body).map_err(|e| TransportError::Decode(e.to_string()))
        } else {
            let body = read_capped(resp, 64 * 1024).await.unwrap_or_default();
            Err(classify(status.as_u16(), &body))
        }
    }

    async fn post<B: Serialize, T: DeserializeOwned>(&self, route: &str, body: &B, authed: bool) -> Result<T, TransportError> {
        let mut req = self.http.post(self.url(route)).json(body);
        if authed {
            req = self.authed(req)?;
        }
        self.run(req).await
    }

    /// `POST /api/agent/claim`: exchange a one-time pairing code for a device token.
    pub async fn claim(&self, request: &ClaimRequest) -> Result<ClaimResponse, TransportError> {
        self.post(routes::CLAIM, request, false).await
    }

    /// `POST /api/agent/hello`: report capabilities, projects and running tasks. Sent again on
    /// every (re)connect.
    pub async fn hello(&self, hello: &Hello) -> Result<HelloResponse, TransportError> {
        self.post(routes::HELLO, hello, true).await
    }

    /// `GET /api/agent/commands?after=N&wait=S`: long-poll for commands; also the heartbeat.
    /// `after` acknowledges everything up to and including that sequence number.
    pub async fn commands(&self, after: u64) -> Result<CommandBatch, TransportError> {
        self.commands_waiting(after, self.config.poll_wait).await
    }

    /// [`commands`](Self::commands) with an explicit `wait` (`0` returns immediately).
    pub async fn commands_waiting(&self, after: u64, wait: Duration) -> Result<CommandBatch, TransportError> {
        let secs = wait.as_secs();
        let url = format!("{}?after={after}&wait={secs}", self.url(routes::COMMANDS));
        let req = self.authed(self.http.get(url))?.timeout(wait + self.config.poll_grace);
        self.run(req).await
    }

    /// `POST /api/agent/events`: deliver a batch. The server de-duplicates by `(task, seq)`, so a
    /// batch that may or may not have arrived is simply sent again.
    pub async fn send_events(&self, events: &[EventEnvelope]) -> Result<EventAck, TransportError> {
        let batch = EventBatch { events: events.to_vec() };
        self.post(routes::EVENTS, &batch, true).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_loopback_http_is_accepted() {
        assert_eq!(normalize_server_url("https://chalk.vortice.app/").unwrap(), "https://chalk.vortice.app");
        assert_eq!(normalize_server_url(" http://127.0.0.1:8080 ").unwrap(), "http://127.0.0.1:8080");
        assert!(normalize_server_url("http://localhost:3000").is_ok());
        assert!(normalize_server_url("http://[::1]:3000").is_ok());
        for bad in [
            "http://chalk.vortice.app",
            "ftp://x",
            "chalk.vortice.app",
            "https://",
            "https://user:pw@host",
            "http://127.0.0.1.evil.com",
            "https://a b",
        ] {
            assert!(normalize_server_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_token_is_not_in_debug_output() {
        let c = CloudClient::new("https://example.com", Some("tok_supersecret".into())).unwrap();
        assert!(!format!("{c:?}").contains("supersecret"));
    }
}
