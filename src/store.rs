//! Tiny persistent store: accounts (linked to Vortice), their saved Canvas
//! credentials, and login sessions.
//!
//! Everything lives in one JSON file (default `data/chalk.json`, override with
//! `CHALK_DATA`), written atomically and readable only by the account running Chalk
//! (mode 0600, in a 0700 directory). A Canvas access token is stored in plain text
//! in that file, so protect the file like you would the token itself.
//!
//! Accounts no longer have passwords. `vortice_sub` is the stable key from
//! `/oauth/userinfo`; the lowercase username is the local data key so existing
//! files keep working.

use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

pub const SESSION_TTL_SECS: i64 = 30 * 24 * 60 * 60;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Serialize, Deserialize, Clone)]
pub struct CanvasConfig {
    /// `https://school.instructure.com`
    pub base_url: String,
    /// Canvas personal access token. Never sent to the browser.
    pub token: String,
    pub saved_at: i64,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct User {
    /// Lowercase username. This is also the local data key.
    pub username: String,
    /// The case-preserving name from Vortice (letters/digits/underscore only).
    pub display_name: String,
    /// Stable Vortice account id from `/oauth/userinfo`. Older local accounts
    /// start without one and are linked on their first Vortice sign-in.
    #[serde(default)]
    pub vortice_sub: Option<String>,
    #[serde(default)]
    pub canvas: Option<CanvasConfig>,
    pub created_at: i64,
    pub last_login: i64,
}

#[derive(Serialize, Deserialize, Clone)]
struct Session {
    username: String,
    expires_at: i64,
}

#[derive(Serialize, Deserialize, Default)]
struct Db {
    #[serde(default)]
    users: HashMap<String, User>,
    #[serde(default)]
    sessions: HashMap<String, Session>,
    /// Engine selection made in the UI (`opencode`, or `ollama` / `mistralrs` when those are
    /// enabled). Overrides `MODEL_PROVIDER` on the next start so a switch survives restarts. A
    /// saved local engine is ignored while its `*_ENABLED` variable is unset.
    #[serde(default)]
    model_provider: Option<String>,
    /// The model the in-process mistral.rs engine should load.
    #[serde(default)]
    mistral_model: Option<String>,
    /// The model the OpenCode Go engine should use.
    #[serde(default)]
    opencode_model: Option<String>,
    /// Bumped when the sign-in scheme changes. Version 2 means "Vortice only".
    #[serde(default)]
    auth_version: u32,
}

/// Password-era sessions are cleared once when the data file is opened.
const AUTH_VERSION: u32 = 2;

pub struct Store {
    path: PathBuf,
    db: Mutex<Db>,
}

/// Why a Vortice identity could not be attached to a local account.
#[derive(Debug)]
pub enum LinkError {
    /// The matching local username is linked to a different Vortice account.
    UsernameLinked,
    Io(io::Error),
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::fill(&mut buf[..]);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// Fresh unguessable value (used for session ids and login `state`).
pub fn random_token() -> String {
    random_hex(32)
}

impl Store {
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // Best effort: lock the directory down if we created / own it.
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
        }
        let mut db = match fs::read_to_string(&path) {
            Ok(text) if !text.trim().is_empty() => serde_json::from_str(&text).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} is not valid JSON ({e}); fix or move it", path.display()),
                )
            })?,
            Ok(_) => Db::default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Db::default(),
            Err(e) => return Err(e),
        };
        let migrated = db.auth_version < AUTH_VERSION;
        let cleared = if migrated {
            let cleared = db.sessions.len();
            // Old password cookies must not outlive the switch to Vortice.
            db.sessions.clear();
            // Removing `password_hash` from `User` above also drops the hashes
            // on the next save; this migration persists that rewrite.
            db.auth_version = AUTH_VERSION;
            cleared
        } else {
            0
        };
        let store = Self {
            path,
            db: Mutex::new(db),
        };
        if migrated {
            store.persist(&store.lock())?;
            if cleared > 0 {
                println!("auth: cleared {cleared} session(s) from the password sign-in era");
            }
        }
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Db> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Atomic write: temp file (0600) then rename over the real one.
    fn persist(&self, db: &Db) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(db).map_err(io::Error::other)?;
        let tmp = self.path.with_extension("json.tmp");
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        fs::rename(&tmp, &self.path)
    }

    /// Links a Vortice identity to a local account, creating the account if
    /// this is its first visit.
    ///
    /// A first sign-in whose username already exists locally claims that
    /// account. That is how the original `trignomtry` data (memory, calendar,
    /// Messages allowlist) survives the switch. Later sign-ins use the stable
    /// Vortice `sub`, so a changed display name doesn't move the data.
    pub fn link_vortice_user(
        &self,
        sub: &str,
        username: &str,
        display_name: &str,
    ) -> Result<User, LinkError> {
        let mut db = self.lock();
        let t = now();

        // Already linked: refresh the casing and last login, but keep the
        // local username (and therefore the data paths) as they are.
        if let Some(owner) = db
            .users
            .values()
            .find(|u| u.vortice_sub.as_deref() == Some(sub))
            .map(|u| u.username.clone())
        {
            let previous = db.users.get(&owner).cloned();
            let user = db.users.get_mut(&owner).expect("owner exists");
            user.display_name = display_name.to_string();
            user.last_login = t;
            let out = user.clone();
            if let Err(e) = self.persist(&db) {
                if let Some(previous) = previous {
                    db.users.insert(owner, previous);
                }
                return Err(LinkError::Io(e));
            }
            return Ok(out);
        }

        if let Some(previous) = db.users.get(username).cloned() {
            if previous.vortice_sub.is_some() {
                return Err(LinkError::UsernameLinked);
            }
            let user = db.users.get_mut(username).expect("checked above");
            user.vortice_sub = Some(sub.to_string());
            user.display_name = display_name.to_string();
            user.last_login = t;
            let out = user.clone();
            if let Err(e) = self.persist(&db) {
                db.users.insert(username.to_string(), previous);
                return Err(LinkError::Io(e));
            }
            return Ok(out);
        }

        let user = User {
            username: username.to_string(),
            display_name: display_name.to_string(),
            vortice_sub: Some(sub.to_string()),
            canvas: None,
            created_at: t,
            last_login: t,
        };
        db.users.insert(username.to_string(), user.clone());
        if let Err(e) = self.persist(&db) {
            db.users.remove(username);
            return Err(LinkError::Io(e));
        }
        Ok(user)
    }

    /// Starts a login session for an existing account and returns its id.
    pub fn start_session(&self, username: &str) -> io::Result<String> {
        let mut db = self.lock();
        let t = now();
        db.sessions.retain(|_, s| s.expires_at > t);
        let user = db
            .users
            .get_mut(username)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown user"))?;
        user.last_login = t;

        let sid = random_token();
        db.sessions.insert(
            sid.clone(),
            Session {
                username: username.to_string(),
                expires_at: t + SESSION_TTL_SECS,
            },
        );
        self.persist(&db)?;
        Ok(sid)
    }

    pub fn session_user(&self, sid: &str) -> Option<User> {
        let db = self.lock();
        let s = db.sessions.get(sid)?;
        if s.expires_at <= now() {
            return None;
        }
        // Only accounts that have completed a Vortice sign-in are live.
        db.users
            .get(&s.username)
            .filter(|u| u.vortice_sub.is_some())
            .cloned()
    }

    /// A copy of one account.
    pub fn user(&self, username: &str) -> Option<User> {
        self.lock().users.get(username).cloned()
    }

    /// All accounts that can log in. Used by the background worker.
    pub fn usernames(&self) -> Vec<String> {
        self.lock()
            .users
            .values()
            .filter(|u| u.vortice_sub.is_some())
            .map(|u| u.username.clone())
            .collect()
    }

    pub fn end_session(&self, sid: &str) {
        let mut db = self.lock();
        if db.sessions.remove(sid).is_some() {
            let _ = self.persist(&db);
        }
    }

    pub fn set_canvas(&self, username: &str, base_url: &str, token: &str) -> io::Result<()> {
        let mut db = self.lock();
        let user = db
            .users
            .get_mut(username)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown user"))?;
        user.canvas = Some(CanvasConfig {
            base_url: base_url.to_string(),
            token: token.to_string(),
            saved_at: now(),
        });
        self.persist(&db)
    }

    pub fn clear_canvas(&self, username: &str) -> io::Result<()> {
        let mut db = self.lock();
        if let Some(user) = db.users.get_mut(username) {
            user.canvas = None;
        }
        self.persist(&db)
    }

    /// The engine and the per-engine model saved from the UI, if any.
    pub fn model_prefs(&self) -> (Option<String>, Option<String>, Option<String>) {
        let db = self.lock();
        (
            db.model_provider.clone(),
            db.mistral_model.clone(),
            db.opencode_model.clone(),
        )
    }

    /// Save the engine choice and (for server-wide engines) its model.
    pub fn set_model_prefs(&self, provider: &str, model: Option<&str>) -> io::Result<()> {
        let mut db = self.lock();
        db.model_provider = Some(provider.to_string());
        if let Some(model) = model.filter(|m| !m.trim().is_empty()) {
            match provider {
                "opencode" => db.opencode_model = Some(model.to_string()),
                _ => db.mistral_model = Some(model.to_string()),
            }
        }
        self.persist(&db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn temp_path(tag: &str) -> PathBuf {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("chalk-store-{tag}-{}-{n}.json", std::process::id()))
    }

    fn legacy_user(username: &str) -> User {
        User {
            username: username.into(),
            display_name: username.into(),
            vortice_sub: None,
            canvas: None,
            created_at: 1,
            last_login: 1,
        }
    }

    #[test]
    fn first_login_claims_the_matching_username() {
        let path = temp_path("claim");
        let store = Store::open(&path).unwrap();
        {
            let mut db = store.lock();
            db.users
                .insert("trignomtry".into(), legacy_user("trignomtry"));
            store.persist(&db).unwrap();
        }

        let user = store
            .link_vortice_user("sub-1", "trignomtry", "Trignomtry")
            .unwrap();
        assert_eq!(user.username, "trignomtry");
        assert_eq!(user.vortice_sub.as_deref(), Some("sub-1"));
        assert_eq!(user.display_name, "Trignomtry");
        assert_eq!(user.created_at, 1, "the local account keeps its history");

        // The same Vortice sub always wins, even if the passed username differs.
        let again = store
            .link_vortice_user("sub-1", "someone_else", "Trignomtry")
            .unwrap();
        assert_eq!(again.username, "trignomtry");

        let sid = store.start_session("trignomtry").unwrap();
        assert!(store.session_user(&sid).is_some());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_username_linked_to_another_sub_is_rejected() {
        let path = temp_path("conflict");
        let store = Store::open(&path).unwrap();
        store.link_vortice_user("sub-a", "alice", "Alice").unwrap();
        store.link_vortice_user("sub-b", "bob", "Bob").unwrap();

        assert!(matches!(
            store.link_vortice_user("sub-c", "bob", "Bob"),
            Err(LinkError::UsernameLinked)
        ));
        // The sub is authoritative, so asking for a different username with an
        // existing sub still returns the original account.
        let alice = store.link_vortice_user("sub-a", "bob", "Alice").unwrap();
        assert_eq!(alice.username, "alice");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn migration_clears_password_sessions_and_hashes() {
        let path = temp_path("migrate");
        let raw = serde_json::json!({
            "users": {
                "trignomtry": {
                    "username": "trignomtry",
                    "display_name": "trignomtry",
                    "password_hash": "$argon2id$legacy",
                    "created_at": 1,
                    "last_login": 1
                }
            },
            "sessions": {
                "old-session": {
                    "username": "trignomtry",
                    "expires_at": 9_999_999_999_i64
                }
            },
            "auth_version": 0
        });
        fs::write(&path, raw.to_string()).unwrap();

        let store = Store::open(&path).unwrap();
        assert!(store.lock().sessions.is_empty());
        assert!(store.session_user("old-session").is_none());
        assert_eq!(store.lock().auth_version, AUTH_VERSION);

        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("password_hash"));
        assert!(saved.contains("\"auth_version\": 2"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn unlinked_accounts_cannot_hold_a_session() {
        let path = temp_path("unlinked");
        let store = Store::open(&path).unwrap();
        {
            let mut db = store.lock();
            db.users.insert("old".into(), legacy_user("old"));
            db.sessions.insert(
                "sid".into(),
                Session {
                    username: "old".into(),
                    expires_at: now() + 60,
                },
            );
            store.persist(&db).unwrap();
        }
        assert!(store.session_user("sid").is_none());
        assert!(store.usernames().is_empty());

        let linked = store.link_vortice_user("sub", "new", "New").unwrap();
        assert_eq!(linked.vortice_sub.as_deref(), Some("sub"));
        assert_eq!(store.usernames(), vec!["new".to_string()]);
        let _ = fs::remove_file(&path);
    }
}
