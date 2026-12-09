//! What can go wrong talking to Chalk Cloud, sorted by what the agent should *do* about it.

use std::fmt;

/// A failed request, classified for the connect loop.
///
/// | Variant | Cause | The agent |
/// |---|---|---|
/// | [`Network`](Self::Network) | no route, DNS, TLS, timeout | retries with backoff |
/// | [`Server`](Self::Server) | 5xx, 408, 429 | retries with backoff |
/// | [`Decode`](Self::Decode) | a 2xx that is not the JSON we expect (captive portal, proxy) | retries with backoff |
/// | [`Unauthorized`](Self::Unauthorized) | 401: the device token was revoked | **stops** and tells the person to pair again |
/// | [`ProRequired`](Self::ProRequired) | 403 `pro_required` / `pro_suspended` | backs off for a long time and shows the server's message |
/// | [`ProtocolUnsupported`](Self::ProtocolUnsupported) | agent and server speak different protocol versions | backs off for a long time and asks for an update |
/// | [`Rejected`](Self::Rejected) | any other 4xx: the request itself was refused | logs it; never retried verbatim forever |
/// | [`InvalidServer`](Self::InvalidServer) | the configured server URL is unusable or insecure | stops |
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    Network(String),
    Server { status: u16, message: String },
    Decode(String),
    Unauthorized(String),
    ProRequired { code: String, message: String },
    ProtocolUnsupported(String),
    Rejected { status: u16, code: Option<String>, message: String },
    InvalidServer(String),
}

impl TransportError {
    /// Worth trying again after a pause (the problem is probably temporary).
    pub fn is_retryable(&self) -> bool {
        matches!(self, TransportError::Network(_) | TransportError::Server { .. } | TransportError::Decode(_))
    }

    /// The device token is no longer valid: nothing will work until the computer is paired again.
    pub fn is_revoked(&self) -> bool {
        matches!(self, TransportError::Unauthorized(_))
    }

    /// The account is not (or no longer) allowed to use Build Pro, or the agent is too old.
    /// The connection stays closed for a long while, but the agent keeps running.
    pub fn is_long_backoff(&self) -> bool {
        matches!(self, TransportError::ProRequired { .. } | TransportError::ProtocolUnsupported(_))
    }

    /// A sentence for the person at the computer. Never contains tokens.
    pub fn user_message(&self) -> String {
        match self {
            TransportError::Network(e) => format!("Can't reach Chalk Cloud right now ({e}). The agent will keep trying."),
            TransportError::Server { status, message } => {
                format!("Chalk Cloud had a problem (HTTP {status}: {message}). The agent will try again shortly.")
            }
            TransportError::Decode(e) => format!("Chalk Cloud sent an answer the agent could not read ({e}). The agent will try again shortly."),
            TransportError::Unauthorized(m) => format!(
                "{m} This computer is no longer paired. Create a new code in Chalk and run `chalk-agent pair <code>`."
            ),
            TransportError::ProRequired { message, .. } => message.clone(),
            TransportError::ProtocolUnsupported(m) => m.clone(),
            TransportError::Rejected { status, message, .. } => format!("Chalk Cloud refused a request (HTTP {status}): {message}"),
            TransportError::InvalidServer(m) => m.clone(),
        }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.user_message())
    }
}

impl std::error::Error for TransportError {}

/// Classify an HTTP error status and body (`{"error": "...", "code": "..."}`).
pub(crate) fn classify(status: u16, body: &str) -> TransportError {
    #[derive(serde::Deserialize, Default)]
    struct Body {
        error: Option<String>,
        code: Option<String>,
    }
    let parsed: Body = serde_json::from_str(body).unwrap_or_default();
    let code = parsed.code.filter(|c| !c.is_empty());
    let message = parsed
        .error
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| default_message(status));
    match status {
        401 => TransportError::Unauthorized(if message == default_message(401) {
            "Chalk Cloud no longer accepts this computer's pairing.".to_string()
        } else {
            message
        }),
        403 if matches!(code.as_deref(), Some("pro_required" | "pro_suspended")) => {
            TransportError::ProRequired { code: code.unwrap_or_default(), message }
        }
        426 => TransportError::ProtocolUnsupported(message),
        _ if matches!(code.as_deref(), Some("protocol_unsupported" | "protocol_mismatch")) => {
            TransportError::ProtocolUnsupported(message)
        }
        408 | 425 | 429 | 500..=599 => TransportError::Server { status, message },
        _ => TransportError::Rejected { status, code, message },
    }
}

fn default_message(status: u16) -> String {
    match status {
        401 => "unauthorized".to_string(),
        403 => "forbidden".to_string(),
        s => format!("HTTP {s}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_are_classified_by_what_to_do() {
        assert!(classify(401, "").is_revoked());
        assert!(matches!(
            classify(403, r#"{"error":"Pro is suspended","code":"pro_suspended"}"#),
            TransportError::ProRequired { ref message, .. } if message == "Pro is suspended"
        ));
        // A 403 that is not about Pro is just a refused request.
        assert!(matches!(classify(403, r#"{"error":"nope","code":"other"}"#), TransportError::Rejected { status: 403, .. }));
        assert!(classify(503, "").is_retryable());
        assert!(classify(429, "").is_retryable());
        assert!(matches!(classify(400, r#"{"error":"bad body"}"#), TransportError::Rejected { status: 400, .. }));
        assert!(classify(426, r#"{"error":"update the agent"}"#).is_long_backoff());
        assert!(classify(400, r#"{"error":"old","code":"protocol_unsupported"}"#).is_long_backoff());
        assert!(!classify(400, "").is_retryable());
    }
}
