//! APNs delivery for the native Chalk clients.
//!
//! The phone registers its APNs device token with `/api/push/register`. Background notes
//! (the `notify_user` tool, heartbeat deliveries and follow-ups) are then pushed as normal
//! alert notifications, so the phone does not need background fetch, a socket, or any
//! polling while the app is closed.
//!
//! Configuration is entirely optional. Without an APNs key, registration still works and
//! push sends are simply skipped, exactly like a browser without notification permission.
//!
//! Environment:
//!   APNS_KEY_PATH=/path/to/AuthKey_ABC123.p8   (or APNS_KEY with the PEM text)
//!   APNS_KEY_ID=ABC123
//!   APNS_TEAM_ID=TEAM123456
//!   APNS_TOPIC=app.chalk.ios                  (default)
//!   APNS_ENV=production|sandbox               (default: sandbox for debug builds)

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, RwLock},
    time::{Duration, Instant},
};

use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::store::now;

const FILE_VERSION: u32 = 1;
const MAX_DEVICES_PER_USER: usize = 8;
const TOKEN_TTL: Duration = Duration::from_secs(50 * 60);

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub token: String,
    /// sandbox or production.
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub bundle_id: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub added_at: i64,
    #[serde(default)]
    pub last_ok: Option<i64>,
    #[serde(default)]
    pub last_error: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    devices: Vec<Device>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            version: FILE_VERSION,
            devices: Vec::new(),
        }
    }
}

pub struct Push {
    file: PathBuf,
    state: RwLock<State>,
    token: Mutex<Option<(String, Instant)>>,
}

struct ApnsConfig {
    key_id: String,
    team_id: String,
    topic: String,
    environment: String,
    pem: String,
}

fn env_text(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

impl Push {
    pub fn open(file: PathBuf) -> Self {
        let state = load_state(&file);
        Self {
            file,
            state: RwLock::new(state),
            token: Mutex::new(None),
        }
    }

    fn config() -> Option<ApnsConfig> {
        let key_id = env_text("APNS_KEY_ID")?;
        let team_id = env_text("APNS_TEAM_ID")?;
        let pem = match env_text("APNS_KEY") {
            Some(text) => text,
            None => {
                let path = env_text("APNS_KEY_PATH")?;
                fs::read_to_string(path).ok()?
            }
        };
        let environment = env_text("APNS_ENV")
            .map(|v| v.to_ascii_lowercase())
            .filter(|v| v == "production" || v == "sandbox")
            .unwrap_or_else(|| "sandbox".into());
        Some(ApnsConfig {
            key_id,
            team_id,
            topic: env_text("APNS_TOPIC").unwrap_or_else(|| "app.chalk.ios".into()),
            environment,
            pem,
        })
    }

    pub fn configured(&self) -> bool {
        Self::config().is_some()
    }

    pub fn register(
        &self,
        username: &str,
        token: &str,
        environment: Option<&str>,
        bundle_id: Option<&str>,
        device_name: Option<&str>,
    ) -> Result<Value, String> {
        let token: String = token
            .trim()
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .take(256)
            .collect();
        if token.len() < 32 {
            return Err(
                "That APNs token looks incomplete. Try connecting the iPhone again.".into(),
            );
        }
        let fallback_environment = Self::config()
            .map(|config| config.environment)
            .unwrap_or_else(|| "sandbox".into());
        let environment = match environment.map(str::trim).map(str::to_ascii_lowercase) {
            Some(v) if v == "production" => "production".to_string(),
            Some(v) if v == "sandbox" => "sandbox".to_string(),
            _ => fallback_environment,
        };
        let mut state = self.write_state();
        let before = state.devices.clone();
        // A token identifies one install. Re-registering from the same phone replaces its row.
        state.devices.retain(|d| d.token != token);
        let mine = state
            .devices
            .iter()
            .filter(|d| d.username == username)
            .count();
        if mine >= MAX_DEVICES_PER_USER {
            let drop_index = state
                .devices
                .iter()
                .position(|d| d.username == username)
                .unwrap_or(0);
            state.devices.remove(drop_index);
        }
        state.devices.push(Device {
            token: token.clone(),
            environment,
            bundle_id: bundle_id
                .map(|s| s.trim().chars().take(120).collect())
                .unwrap_or_default(),
            device_name: device_name
                .map(|s| s.trim().chars().take(80).collect())
                .unwrap_or_default(),
            username: username.to_string(),
            added_at: now(),
            last_ok: None,
            last_error: String::new(),
        });
        if let Err(e) = self.persist(&state) {
            state.devices = before;
            return Err(e);
        }
        Ok(json!({ "ok": true, "pushConfigured": self.configured() }))
    }

    pub fn unregister(&self, username: &str, token: &str) -> Result<Value, String> {
        let mut state = self.write_state();
        let before = state.devices.clone();
        state
            .devices
            .retain(|d| !(d.username == username && d.token == token.trim()));
        if let Err(e) = self.persist(&state) {
            state.devices = before;
            return Err(e);
        }
        Ok(json!({ "ok": true }))
    }

    pub fn status(&self, username: &str) -> Value {
        let state = self.read_state();
        let devices: Vec<&Device> = state
            .devices
            .iter()
            .filter(|d| d.username == username)
            .collect();
        json!({
            "configured": self.configured(),
            "devices": devices.iter().map(|d| json!({
                "deviceName": d.device_name,
                "environment": d.environment,
                "addedAt": d.added_at,
                "lastOk": d.last_ok,
                "lastError": d.last_error,
            })).collect::<Vec<_>>(),
            "count": devices.len(),
        })
    }

    /// Fire-and-forget delivery to every device the person registered. Errors are stored on
    /// the device row and never surfaced in chat; push is a convenience, not a promise.
    pub async fn send(&self, http: &reqwest::Client, username: &str, title: &str, body: &str) {
        let Some(config) = Self::config() else {
            return;
        };
        let targets: Vec<(String, String)> = {
            let state = self.read_state();
            state
                .devices
                .iter()
                .filter(|d| d.username == username)
                .map(|d| (d.token.clone(), d.environment.clone()))
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        let jwt = match self.jwt(&config) {
            Ok(jwt) => jwt,
            Err(e) => {
                eprintln!("chalk: APNs token error: {e}");
                return;
            }
        };
        let payload = json!({
            "aps": {
                "alert": { "title": title, "body": body },
                "sound": "default",
                "thread-id": "chalk",
                "mutable-content": 1
            },
            "chalk": {
                "type": if title.to_lowercase().contains("day is ready") { "today" } else { "note" }
            }
        });
        for (token, environment) in targets {
            let host = if environment == "production" {
                "api.push.apple.com"
            } else {
                "api.sandbox.push.apple.com"
            };
            let url = format!("https://{host}/3/device/{token}");
            let result = http
                .post(url)
                .version(reqwest::Version::HTTP_2)
                .header("authorization", format!("Bearer {jwt}"))
                .header("apns-topic", &config.topic)
                .header("apns-push-type", "alert")
                .header("apns-priority", "10")
                .header("apns-id", new_apns_id())
                .json(&payload)
                .timeout(Duration::from_secs(12))
                .send()
                .await;
            let mut remove = false;
            let mut outcome: Result<(), String> = Ok(());
            match result {
                Ok(response) if response.status().is_success() => {}
                Ok(response) => {
                    let status = response.status();
                    let reason = response
                        .json::<Value>()
                        .await
                        .ok()
                        .and_then(|v| v["reason"].as_str().map(str::to_string))
                        .unwrap_or_default();
                    if status.as_u16() == 410
                        || reason == "BadDeviceToken"
                        || reason == "Unregistered"
                    {
                        remove = true;
                    }
                    outcome = Err(format!("HTTP {status} {reason}").trim().to_string());
                }
                Err(e) => outcome = Err(e.without_url().to_string()),
            }
            let mut state = self.write_state();
            if remove {
                state.devices.retain(|d| d.token != token);
            } else if let Some(device) = state.devices.iter_mut().find(|d| d.token == token) {
                match &outcome {
                    Ok(()) => {
                        device.last_ok = Some(now());
                        device.last_error.clear();
                    }
                    Err(e) => device.last_error = e.chars().take(160).collect(),
                }
            }
            let _ = self.persist(&state);
        }
    }

    fn jwt(&self, config: &ApnsConfig) -> Result<String, String> {
        {
            let cached = self.token.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((jwt, at)) = cached.as_ref() {
                if at.elapsed() < TOKEN_TTL {
                    return Ok(jwt.clone());
                }
            }
        }
        let der = pem_private_key(&config.pem)?;
        let rng = SystemRandom::new();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &rng)
            .map_err(|e| format!("bad APNs private key: {e}"))?;
        let issued = now();
        let header = json!({ "alg": "ES256", "kid": config.key_id });
        let claims = json!({ "iss": config.team_id, "iat": issued });
        let signing_input = format!(
            "{}.{}",
            b64url(header.to_string().as_bytes()),
            b64url(claims.to_string().as_bytes())
        );
        let signature = key
            .sign(&rng, signing_input.as_bytes())
            .map_err(|e| format!("couldn't sign the APNs token: {e}"))?;
        let jwt = format!("{signing_input}.{}", b64url(signature.as_ref()));
        let mut cached = self.token.lock().unwrap_or_else(|e| e.into_inner());
        *cached = Some((jwt.clone(), Instant::now()));
        Ok(jwt)
    }

    fn read_state(&self) -> std::sync::RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_state(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    fn persist(&self, state: &State) -> Result<(), String> {
        let text = serde_json::to_string_pretty(state)
            .map_err(|e| format!("could not encode push settings: {e}"))?;
        if let Some(dir) = self.file.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir).map_err(|e| format!("could not create push directory: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
        }
        let tmp = self.file.with_extension("json.tmp");
        fs::write(&tmp, text).map_err(|e| format!("could not save push settings: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.file)
            .map_err(|e| format!("could not replace push settings: {e}"))?;
        Ok(())
    }
}

fn load_state(path: &Path) -> State {
    let Ok(text) = fs::read_to_string(path) else {
        return State::default();
    };
    serde_json::from_str::<State>(&text).unwrap_or_default()
}

fn pem_private_key(pem: &str) -> Result<Vec<u8>, String> {
    let body: String = pem
        .lines()
        .filter(|line| !line.trim_start().starts_with("-----"))
        .collect::<Vec<_>>()
        .join("");
    if body.is_empty() {
        return Err("the APNs key file is empty".into());
    }
    base64::decode(body.trim()).map_err(|e| format!("the APNs key isn't valid base64: {e}"))
}

fn b64url(bytes: &[u8]) -> String {
    base64::encode_config(bytes, base64::URL_SAFE_NO_PAD)
}

fn new_apns_id() -> String {
    let mut raw = [0u8; 16];
    rand::fill(&mut raw);
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_has_no_padding_or_plus() {
        let encoded = b64url(&[0xfb, 0xff, 0xef]);
        assert!(!encoded.contains('='));
        assert!(!encoded.contains('+'));
        assert!(!encoded.contains('/'));
    }

    #[test]
    fn device_tokens_are_scoped_to_their_user() {
        let dir = std::env::temp_dir().join(crate::learner::new_id("chalk-push-test"));
        fs::create_dir_all(&dir).unwrap();
        let push = Push::open(dir.join("push.json"));
        push.register(
            "alice",
            &"ab".repeat(32),
            Some("sandbox"),
            None,
            Some("iPhone"),
        )
        .unwrap();
        assert_eq!(push.status("alice")["count"], 1);
        assert_eq!(push.status("bob")["count"], 0);
        push.unregister("bob", &"ab".repeat(32)).unwrap();
        assert_eq!(push.status("alice")["count"], 1);
    }

    #[test]
    fn es256_provider_token_is_signed() {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
            base64::encode(pkcs8.as_ref())
        );
        let dir = std::env::temp_dir().join(crate::learner::new_id("chalk-push-jwt"));
        fs::create_dir_all(&dir).unwrap();
        let push = Push::open(dir.join("push.json"));
        let config = ApnsConfig {
            key_id: "ABC123".into(),
            team_id: "TEAM123456".into(),
            topic: "app.chalk.ios".into(),
            environment: "sandbox".into(),
            pem,
        };
        let jwt = push.jwt(&config).unwrap();
        assert_eq!(jwt.split('.').count(), 3);
    }
}
