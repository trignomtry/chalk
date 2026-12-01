//! Tiny persistent store: accounts (username + password hash), their saved Canvas
//! credentials, and login sessions.
//!
//! Everything lives in one JSON file (default `data/chalk.json`, override with
//! `CHALK_DATA`), written atomically and readable only by the account running Chalk
//! (mode 0600, in a 0700 directory). A Canvas access token is stored in plain text
//! in that file, so protect the file like you would the token itself.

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
    /// Lowercase username. This is the stable account id.
    pub username: String,
    /// The username as the person typed it (letters/digits/underscore only).
    pub display_name: String,
    /// Argon2id hash in PHC string format. Empty for accounts left over from the old
    /// Vortice login: those have no password, so they can't log in and can't be claimed.
    #[serde(default)]
    pub password_hash: String,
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
    /// Engine selection made in the UI (`ollama` or `mistralrs`). Overrides `MODEL_PROVIDER`
    /// on the next start so a switch survives restarts.
    #[serde(default)]
    model_provider: Option<String>,
    /// The model the in-process mistral.rs engine should load.
    #[serde(default)]
    mistral_model: Option<String>,
}

pub struct Store {
    path: PathBuf,
    db: Mutex<Db>,
}

pub enum CreateError {
    Taken,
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
        let db = match fs::read_to_string(&path) {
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
        Ok(Self {
            path,
            db: Mutex::new(db),
        })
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

    /// Creates an account. The name check and the insert happen under one lock, so two
    /// people can't both get the same username. Names of old passwordless accounts
    /// count as taken.
    pub fn create_user(
        &self,
        username: &str,
        display_name: &str,
        password_hash: &str,
    ) -> Result<(), CreateError> {
        let mut db = self.lock();
        if db.users.contains_key(username) {
            return Err(CreateError::Taken);
        }
        let t = now();
        db.users.insert(
            username.to_string(),
            User {
                username: username.to_string(),
                display_name: display_name.to_string(),
                password_hash: password_hash.to_string(),
                canvas: None,
                created_at: t,
                last_login: t,
            },
        );
        if let Err(e) = self.persist(&db) {
            db.users.remove(username);
            return Err(CreateError::Io(e));
        }
        Ok(())
    }

    /// The account's password hash, or `None` if there's no such account or it has no password.
    pub fn password_hash(&self, username: &str) -> Option<String> {
        let db = self.lock();
        let h = &db.users.get(username)?.password_hash;
        (!h.is_empty()).then(|| h.clone())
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
        // Accounts without a password (left over from the old Vortice login) are inert.
        db.users
            .get(&s.username)
            .filter(|u| !u.password_hash.is_empty())
            .cloned()
    }

    /// How many accounts exist without a password (left over from the old Vortice login).
    pub fn passwordless_accounts(&self) -> usize {
        self.lock()
            .users
            .values()
            .filter(|u| u.password_hash.is_empty())
            .count()
    }

    /// A copy of one account without exposing the password hash to callers.
    pub fn user(&self, username: &str) -> Option<User> {
        self.lock().users.get(username).cloned()
    }

    /// All accounts that can log in. Used by the background worker.
    pub fn usernames(&self) -> Vec<String> {
        self.lock()
            .users
            .values()
            .filter(|u| !u.password_hash.is_empty())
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

    /// The engine and mistral.rs model saved from the UI, if any.
    pub fn model_prefs(&self) -> (Option<String>, Option<String>) {
        let db = self.lock();
        (db.model_provider.clone(), db.mistral_model.clone())
    }

    pub fn set_model_prefs(&self, provider: &str, mistral_model: Option<&str>) -> io::Result<()> {
        let mut db = self.lock();
        db.model_provider = Some(provider.to_string());
        if let Some(model) = mistral_model.filter(|m| !m.trim().is_empty()) {
            db.mistral_model = Some(model.to_string());
        }
        self.persist(&db)
    }
}
