//! Short-lived one-time codes used internally when a native app finishes Vortice sign-in.
//!
//! The person never types one: the server redirects the browser sheet back to the app's URL
//! scheme with a code, and the app exchanges it for its normal 30-day Chalk session. Codes are
//! single-use, expire quickly, and are kept only in memory.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const CODE_TTL_SECS: i64 = 10 * 60;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Default)]
pub struct Pairing {
    codes: Mutex<HashMap<String, (String, i64)>>,
}

impl Pairing {
    /// Starts a new one-time app sign-in code for `username`. The code is 8 hex characters,
    /// shown as XXXX-XXXX only in logs.
    pub fn start(&self, username: &str) -> (String, i64) {
        let mut raw = [0u8; 4];
        rand::fill(&mut raw);
        let code: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let expires_at = now() + CODE_TTL_SECS;
        let mut codes = self.codes.lock().unwrap_or_else(|e| e.into_inner());
        codes.retain(|_, (_, exp)| *exp > now());
        codes.insert(code.clone(), (username.to_string(), expires_at));
        (code, expires_at)
    }

    /// Consumes a code. `None` means it was wrong, expired, or already used.
    pub fn claim(&self, code: &str) -> Option<String> {
        let normalized: String = code
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let mut codes = self.codes.lock().unwrap_or_else(|e| e.into_inner());
        codes.retain(|_, (_, exp)| *exp > now());
        let (username, expires_at) = codes.remove(&normalized)?;
        (expires_at > now()).then_some(username)
    }
}

/// `XXXX-XXXX`, for display only.
pub fn display_code(code: &str) -> String {
    if code.len() == 8 {
        format!("{}-{}", &code[..4], &code[4..])
    } else {
        code.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_works_once() {
        let pairing = Pairing::default();
        let (code, _) = pairing.start("alice");
        assert_eq!(
            pairing.claim(&display_code(&code)).as_deref(),
            Some("alice")
        );
        assert!(pairing.claim(&code).is_none());
    }

    #[test]
    fn codes_are_scoped_to_their_user() {
        let pairing = Pairing::default();
        let (a, _) = pairing.start("alice");
        let (b, _) = pairing.start("bob");
        assert_eq!(pairing.claim(&a).as_deref(), Some("alice"));
        assert_eq!(pairing.claim(&b).as_deref(), Some("bob"));
    }
}
