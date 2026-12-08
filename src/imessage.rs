//! The Mac's own Messages app, behind a deliberately narrow door.
//!
//! Hard boundaries, not settings:
//!
//! - Reading is read-only and limited to one-to-one conversations the person explicitly
//!   allowlisted in the Messages panel. There is no "read everything" mode.
//! - Only the hard-coded Chalk account `trignomtry` can probe, read, draft or approve.
//!   Other local accounts get a locked panel and no tools.
//! - The model can never send. It can only put a draft in the outbox. A person must open
//!   the Messages panel, look at the exact text, and press "Send now". Each draft carries a
//!   secret approval token that is never given to the model or to any tool.
//! - iMessage tools are absent from heartbeat and follow-up runs, so background work can
//!   never wander into the person's texts.
//! - Attachments, group chats, tapbacks and the Contacts database are never read. The
//!   database is opened read-only; Chalk never marks anything read or writes to chat.db.
//! - Message bodies never appear in server logs or in the small activity summaries.

use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::RwLock,
};

use chrono::{Local, TimeZone};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::learner::{new_id, now};

/// Hard restriction: only this Chalk account may probe, read, draft or approve Messages.
/// It is intentionally a code constant, not a setting and not a tool. Other local Chalk
/// accounts get a locked panel and no Messages tools.
pub const ALLOWED_USER: &str = "trignomtry";

const FILE_VERSION: u32 = 1;
const DEFAULT_MESSAGES: usize = 10;
pub const MAX_MESSAGES: usize = 20;
const MAX_MESSAGE_CHARS: usize = 500;
const MAX_DRAFT_CHARS: usize = 2000;
const MAX_LABEL_CHARS: usize = 40;
const MAX_SEARCH_CHARS: usize = 80;
const MAX_ALLOWED: usize = 30;
const DRAFT_TTL_SECS: i64 = 30 * 60;
const MAX_PENDING_DRAFTS: usize = 5;
pub const MAX_SENDS_PER_HOUR: usize = 20;
const MIN_SEND_GAP_SECS: i64 = 3;
const HISTORY_KEEP: usize = 20;

fn allowed_user(username: &str) -> bool {
    username == ALLOWED_USER
}

fn restricted_message() -> String {
    format!("Messages is restricted to the “{ALLOWED_USER}” account on this Mac.")
}

// ───────────────────────── errors ─────────────────────────

#[derive(Debug)]
pub enum DbError {
    NeedsFullDiskAccess,
    Missing,
    Failed(String),
}

impl DbError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::NeedsFullDiskAccess => "needs_full_disk_access",
            Self::Missing => "missing",
            Self::Failed(_) => "error",
        }
    }

    /// Safe to show the person. Never contains message content.
    pub fn user_message(&self) -> String {
        match self {
            Self::NeedsFullDiskAccess => "Chalk needs Full Disk Access to read Messages. Add the app that actually runs Chalk (Chalk.app when it runs in the background, otherwise Terminal or iTerm) in System Settings → Privacy & Security → Full Disk Access, then restart Chalk.".into(),
            Self::Missing => "The Messages database was not found. Open Messages once on this Mac, then try again.".into(),
            Self::Failed(_) => "Chalk couldn't read the Messages database. Check the server log for details.".into(),
        }
    }
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NeedsFullDiskAccess => write!(f, "Full Disk Access is required"),
            Self::Missing => write!(f, "Messages database not found"),
            Self::Failed(e) => write!(f, "{e}"),
        }
    }
}

// ───────────────────────── persisted state ─────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct AllowedConversation {
    /// `chat.guid` from chat.db. It pins one exact one-to-one chat.
    pub id: String,
    /// The chat identifier (phone number or email) Messages uses.
    pub handle: String,
    pub label: String,
    pub service: String,
    #[serde(default)]
    pub added_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct AllowedInput {
    pub id: String,
    pub handle: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub service: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub handle: String,
    pub label: String,
    pub service: String,
    pub last_at: i64,
    pub allowed: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct Draft {
    id: String,
    /// Secret shown only to the authenticated UI. Required to edit, discard or send.
    #[serde(default)]
    token: String,
    conversation_id: String,
    handle: String,
    label: String,
    service: String,
    text: String,
    created_at: i64,
    expires_at: i64,
    /// pending | sending | sent | failed | discarded | expired
    status: String,
    #[serde(default)]
    error: String,
    #[serde(default)]
    sent_at: i64,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            id: String::new(),
            token: String::new(),
            conversation_id: String::new(),
            handle: String::new(),
            label: String::new(),
            service: String::new(),
            text: String::new(),
            created_at: 0,
            expires_at: 0,
            status: "pending".into(),
            error: String::new(),
            sent_at: 0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct State {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    enabled: bool,
    /// The first Chalk account that configured Messages owns it. Other local Chalk
    /// accounts can see the panel but not the conversations, drafts or tools.
    #[serde(default)]
    owner: String,
    #[serde(default)]
    conversations: Vec<AllowedConversation>,
    #[serde(default)]
    drafts: Vec<Draft>,
    /// Unix seconds of attempted sends, for a hard rate limit.
    #[serde(default)]
    send_log: Vec<i64>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            version: FILE_VERSION,
            enabled: false,
            owner: String::new(),
            conversations: Vec::new(),
            drafts: Vec::new(),
            send_log: Vec::new(),
        }
    }
}

// ───────────────────────── the service ─────────────────────────

pub struct Imessage {
    file: PathBuf,
    db: PathBuf,
    state: RwLock<State>,
}

impl Imessage {
    pub fn open(file: PathBuf) -> Self {
        Self::open_at(file, default_db_path())
    }

    fn open_at(file: PathBuf, db: PathBuf) -> Self {
        let mut state = load_state(&file);
        let changed = repair(&mut state);
        let service = Self {
            file,
            db,
            state: RwLock::new(state),
        };
        if changed {
            let _ = service.persist_locked();
        }
        service
    }

    fn read_state(&self) -> std::sync::RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_state(&self) -> std::sync::RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    fn persist_with(&self, state: &State) -> Result<(), String> {
        let text = serde_json::to_string_pretty(state)
            .map_err(|e| format!("could not encode Messages settings: {e}"))?;
        if let Some(dir) = self.file.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir).map_err(|e| format!("could not create data directory: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
        }
        let tmp = self
            .file
            .with_file_name(format!(".{}.tmp", new_id("imessage")));
        fs::write(&tmp, text).map_err(|e| format!("could not save Messages settings: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.file)
            .map_err(|e| format!("could not replace Messages settings: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.file, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    fn persist_locked(&self) -> Result<(), String> {
        let state = self.read_state();
        self.persist_with(&state)
    }

    /// Tools are offered only to the hard-coded account, after that person has enabled
    /// access and explicitly allowlisted at least one chat.
    pub fn tools_available(&self, username: &str) -> bool {
        if !allowed_user(username) {
            return false;
        }
        let state = self.read_state();
        state.enabled && !state.conversations.is_empty()
    }

    /// Labels used in tool descriptions and tool responses. Never handles.
    pub fn allowed_labels(&self, username: &str) -> Vec<String> {
        if !self.tools_available(username) {
            return Vec::new();
        }
        let state = self.read_state();
        state
            .conversations
            .iter()
            .map(|c| clean_label(&c.label, &c.handle))
            .collect()
    }

    /// `probe` opens chat.db (read-only) to report Full Disk Access health. The UI's
    /// background badge poll passes false, so merely having Chalk open never touches
    /// Messages; only opening the panel or saving a list does.
    pub fn status(&self, username: &str, probe: bool) -> Value {
        if !allowed_user(username) {
            return json!({
                "enabled": false,
                "configured": false,
                "ownerMismatch": true,
                "restrictedTo": ALLOWED_USER,
                "conversations": [],
                "pending": 0,
                "db": {
                    "state": "restricted",
                    "detail": format!("Messages is restricted to the “{ALLOWED_USER}” account on this Mac.")
                },
                "access": Self::access_info(),
                "limits": {
                    "maxMessages": MAX_MESSAGES,
                    "maxDrafts": MAX_PENDING_DRAFTS,
                    "draftTtlMinutes": DRAFT_TTL_SECS / 60,
                    "sendsPerHour": MAX_SENDS_PER_HOUR,
                }
            });
        }
        let state = self.read_state();
        let pending = state
            .drafts
            .iter()
            .filter(|d| d.status == "pending" && d.expires_at > now())
            .count();
        json!({
            "enabled": state.enabled,
            "configured": !state.conversations.is_empty(),
            "ownerMismatch": false,
            "restrictedTo": ALLOWED_USER,
            "conversations": state.conversations.iter().map(|c| json!({
                "id": c.id,
                "handle": c.handle,
                "label": clean_label(&c.label, &c.handle),
                "service": c.service,
                "addedAt": c.added_at,
            })).collect::<Vec<_>>(),
            "pending": pending,
            "db": if probe {
                self.db_health()
            } else {
                json!({
                    "state": "unknown",
                    "detail": "Open the Messages panel to check access."
                })
            },
            "access": Self::access_info(),
            "limits": {
                "maxMessages": MAX_MESSAGES,
                "maxDrafts": MAX_PENDING_DRAFTS,
                "draftTtlMinutes": DRAFT_TTL_SECS / 60,
                "sendsPerHour": MAX_SENDS_PER_HOUR,
            }
        })
    }

    fn db_health(&self) -> Value {
        match connect(&self.db) {
            Ok(_) => json!({
                "state": "ok",
                "detail": "Full Disk Access is granted and the Messages database is readable."
            }),
            Err(DbError::Failed(e)) => {
                eprintln!("chalk: Messages database error: {e}");
                json!({ "state": "error", "detail": DbError::Failed(e).user_message() })
            }
            Err(DbError::NeedsFullDiskAccess) => json!({
                "state": "needs_full_disk_access",
                "detail": Self::access_guidance(),
            }),
            Err(other) => json!({ "state": other.kind(), "detail": other.user_message() }),
        }
    }

    /// Where Chalk is actually running from. Terminals and background services are granted
    /// Full Disk Access separately on macOS, so "I allowed Terminal" is not enough once Chalk
    /// runs from launchd. This lets the UI point at the exact thing to add.
    pub fn access_info() -> Value {
        let exe = env::current_exe().ok();
        let bundle = app_bundle();
        let launchd = running_under_launchd();
        let recommended = bundle
            .clone()
            .or_else(|| exe.clone())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        json!({
            "executable": exe.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            "appBundle": bundle.map(|p| p.to_string_lossy().into_owned()),
            "launchd": launchd,
            "recommendedPath": recommended,
            "guidance": Self::access_guidance(),
        })
    }

    fn access_guidance() -> String {
        let exe = env::current_exe().ok();
        let bundle = app_bundle();
        let launchd = running_under_launchd();
        let target = bundle
            .as_ref()
            .map(|p| p.display().to_string())
            .or_else(|| exe.as_ref().map(|p| p.display().to_string()))
            .unwrap_or_else(|| "the Chalk binary".into());
        if bundle.is_some() {
            format!(
                "Chalk needs Full Disk Access for Chalk itself, not Terminal. Open System Settings → Privacy & Security → Full Disk Access, click +, choose “{target}”, turn it on, then restart Chalk."
            )
        } else if launchd {
            format!(
                "Chalk is running as a background service, so Terminal's Full Disk Access does not apply. Add this exact file in System Settings → Privacy & Security → Full Disk Access: {target} — then restart Chalk."
            )
        } else {
            format!(
                "Add the app that launched Chalk (Terminal or iTerm) to System Settings → Privacy & Security → Full Disk Access, then restart Chalk. Current executable: {target}."
            )
        }
    }

    /// Recent one-to-one conversations for the person's picker. This is a UI-only list:
    /// no message previews, no group chats, no attachments. The model never sees it.
    pub fn list_conversations(&self, username: &str) -> Result<Vec<Conversation>, String> {
        if !allowed_user(username) {
            return Err(restricted_message());
        }
        let state = self.read_state();
        let allowed: HashSet<String> = state.conversations.iter().map(|c| c.id.clone()).collect();
        drop(state);

        let conn = connect(&self.db).map_err(|e| e.user_message())?;
        let mut stmt = conn
            .prepare(
                "SELECT c.guid, c.chat_identifier,
                        COALESCE(NULLIF(c.display_name, ''), c.chat_identifier),
                        COALESCE(NULLIF(c.service_name, ''), 'iMessage'),
                        MAX(m.date)
                 FROM chat c
                 JOIN chat_message_join cmj ON cmj.chat_id = c.ROWID
                 JOIN message m ON m.ROWID = cmj.message_id
                 WHERE c.chat_identifier <> ''
                   AND c.chat_identifier NOT GLOB 'chat[0-9]*'
                 GROUP BY c.ROWID
                 ORDER BY MAX(m.date) DESC
                 LIMIT 60",
            )
            .map_err(|e| db_error(&self.db, e).user_message())?;
        let rows = stmt
            .query_map([], |row| {
                let id: String = row.get(0)?;
                let handle: String = row.get(1)?;
                let label: String = row.get(2)?;
                let service: String = row.get(3)?;
                let last_at: i64 = row.get(4)?;
                Ok((id, handle, label, service, last_at))
            })
            .map_err(|e| db_error(&self.db, e).user_message())?;
        let mut out = Vec::new();
        for row in rows {
            let (id, handle, label, service, last_at) =
                row.map_err(|e| db_error(&self.db, e).user_message())?;
            if !safe_handle(&handle) {
                continue;
            }
            out.push(Conversation {
                allowed: allowed.contains(&id),
                id,
                handle,
                label: clean_label(&label, "Conversation"),
                service: clean_service(&service),
                last_at: apple_date(last_at),
            });
        }
        Ok(out)
    }

    pub fn set_allowlist(
        &self,
        username: &str,
        enabled: bool,
        inputs: Vec<AllowedInput>,
    ) -> Result<Value, String> {
        if !allowed_user(username) {
            return Err(restricted_message());
        }
        if inputs.len() > MAX_ALLOWED {
            return Err(format!(
                "Keep the allowlist to {MAX_ALLOWED} conversations or fewer."
            ));
        }

        let existing = {
            let state = self.read_state();
            state.conversations.clone()
        };
        let mut next: Vec<AllowedConversation> = Vec::with_capacity(inputs.len());
        let mut seen = HashSet::new();
        for input in inputs {
            let id = input.id.trim();
            let handle = input.handle.trim();
            if id.is_empty() || handle.is_empty() {
                return Err("An allowlist entry is missing its conversation.".into());
            }
            if !seen.insert(id.to_string()) {
                continue;
            }
            if !safe_handle(handle) {
                return Err(
                    "Only one-to-one phone numbers or email addresses can be allowed.".into(),
                );
            }
            // Unchanged entries don't need the database, so removing or renaming a
            // conversation still works before Full Disk Access is granted. Adding a new
            // one does need the database, to prove it is a real one-to-one chat.
            let old = existing.iter().find(|c| c.id == id);
            let (db_handle, service) = match old {
                Some(old) if old.handle.eq_ignore_ascii_case(handle) => {
                    (old.handle.clone(), old.service.clone())
                }
                _ => {
                    let (db_handle, service) = lookup_chat(&self.db, id)?;
                    if !db_handle.eq_ignore_ascii_case(handle) {
                        return Err(
                            "That conversation no longer matches the Messages database. Refresh and pick it again."
                                .into(),
                        );
                    }
                    (db_handle, service)
                }
            };
            next.push(AllowedConversation {
                id: id.to_string(),
                handle: db_handle,
                label: clean_label(&input.label, handle),
                service: clean_service(&service),
                added_at: old.map(|c| c.added_at).unwrap_or_else(now),
            });
        }
        if enabled && next.is_empty() {
            return Err(
                "Choose at least one conversation before turning Messages access on.".into(),
            );
        }

        let mut state = self.write_state();
        let before = state.clone();
        // The owner field is legacy; normalize it to the only account allowed by code.
        state.owner = ALLOWED_USER.to_string();
        state.enabled = enabled;
        state.conversations = next;
        let allowed: HashSet<String> = state.conversations.iter().map(|c| c.id.clone()).collect();
        // Turning access off, or removing a conversation, immediately cancels its drafts.
        for draft in &mut state.drafts {
            if (draft.status == "pending" || draft.status == "failed")
                && (!enabled || !allowed.contains(&draft.conversation_id))
            {
                draft.status = "discarded".into();
                draft.token.clear();
            }
        }
        if let Err(e) = self.persist_with(&state) {
            *state = before;
            return Err(e);
        }
        drop(state);
        Ok(self.status(username, true))
    }

    pub fn outbox(&self, username: &str) -> Result<Value, String> {
        if !allowed_user(username) {
            return Err(restricted_message());
        }
        let state = self.read_state();
        let at = now();
        let mut drafts: Vec<&Draft> = state
            .drafts
            .iter()
            .filter(|d| {
                matches!(
                    d.status.as_str(),
                    "pending" | "failed" | "sent" | "expired" | "discarded"
                ) && (d.status != "discarded" || at - d.created_at < 300)
            })
            .collect();
        drafts.sort_by(|a, b| {
            let rank = |s: &str| match s {
                "pending" | "failed" => 0,
                "sent" => 1,
                "expired" => 2,
                _ => 3,
            };
            rank(&a.status)
                .cmp(&rank(&b.status))
                .then_with(|| b.created_at.cmp(&a.created_at))
        });
        let pending = drafts
            .iter()
            .filter(|d| d.status == "pending" && d.expires_at > at)
            .count();
        let list: Vec<Value> = drafts.iter().take(24).map(|d| draft_json(d, at)).collect();
        Ok(json!({
            "drafts": list,
            "pending": pending,
            "maxPending": MAX_PENDING_DRAFTS,
        }))
    }

    pub fn edit_draft(
        &self,
        username: &str,
        id: &str,
        token: &str,
        text: &str,
    ) -> Result<Value, String> {
        if !allowed_user(username) {
            return Err(restricted_message());
        }
        let text = clean_message(text)?;
        let mut state = self.write_state();
        let at = now();
        let before = state.clone();
        let Some(draft) = state.drafts.iter_mut().find(|d| d.id == id) else {
            return Err("That draft no longer exists. Refresh the Messages panel.".into());
        };
        if draft.status != "pending" && draft.status != "failed" {
            return Err("That draft can no longer be edited.".into());
        }
        if draft.expires_at <= at {
            return Err("That draft expired. Ask Chalk to draft it again.".into());
        }
        if draft.token.is_empty() || !same_token(&draft.token, token) {
            return Err("The Messages panel is out of date. Refresh it and try again.".into());
        }
        draft.text = text;
        draft.status = "pending".into();
        draft.error.clear();
        draft.token = new_token();
        draft.expires_at = at + DRAFT_TTL_SECS;
        if let Err(e) = self.persist_with(&state) {
            *state = before;
            return Err(e);
        }
        Ok(json!({ "ok": true, "status": "pending" }))
    }

    pub fn discard_draft(&self, username: &str, id: &str, token: &str) -> Result<Value, String> {
        if !allowed_user(username) {
            return Err(restricted_message());
        }
        let mut state = self.write_state();
        let before = state.clone();
        let Some(draft) = state.drafts.iter_mut().find(|d| d.id == id) else {
            return Err("That draft no longer exists. Refresh the Messages panel.".into());
        };
        if draft.status != "pending" && draft.status != "failed" {
            return Err("That draft can no longer be discarded.".into());
        }
        if draft.token.is_empty() || !same_token(&draft.token, token) {
            return Err("The Messages panel is out of date. Refresh it and try again.".into());
        }
        draft.status = "discarded".into();
        draft.error.clear();
        draft.token.clear();
        if let Err(e) = self.persist_with(&state) {
            *state = before;
            return Err(e);
        }
        Ok(json!({ "ok": true }))
    }

    /// The only path that can cause a real send. It is reached exclusively from the UI's
    /// authenticated approval endpoint, never from a model tool.
    pub async fn approve_draft(
        &self,
        username: &str,
        id: &str,
        token: &str,
        service: Option<&str>,
    ) -> Result<Value, String> {
        if !allowed_user(username) {
            return Err(restricted_message());
        }
        let (draft, service) = {
            let mut state = self.write_state();
            if !state.enabled {
                return Err("Messages access is turned off in the Messages panel.".into());
            }
            let at = now();
            let Some(index) = state.drafts.iter().position(|d| d.id == id) else {
                return Err("That draft no longer exists. Refresh the Messages panel.".into());
            };
            let draft = &state.drafts[index];
            if draft.status != "pending" && draft.status != "failed" {
                return Err("That draft has already been handled.".into());
            }
            if draft.expires_at <= at {
                return Err("That draft expired. Ask Chalk to draft it again.".into());
            }
            if draft.token.is_empty() || !same_token(&draft.token, token) {
                return Err("The Messages panel is out of date. Refresh it and try again.".into());
            }
            if !state
                .conversations
                .iter()
                .any(|c| c.id == draft.conversation_id)
            {
                return Err("That conversation is no longer allowlisted.".into());
            }
            if !safe_handle(&draft.handle) {
                return Err("That recipient is no longer a valid one-to-one address.".into());
            }
            let recent = state.send_log.iter().filter(|t| **t > at - 3600).count();
            if recent >= MAX_SENDS_PER_HOUR {
                return Err(format!(
                    "Chalk has sent {MAX_SENDS_PER_HOUR} texts in the last hour. That is the hard limit; try again later."
                ));
            }
            if let Some(last) = state.send_log.iter().max() {
                if at - *last < MIN_SEND_GAP_SECS {
                    return Err("Wait a moment before sending another text.".into());
                }
            }
            let service = match service.map(str::trim).filter(|s| !s.is_empty()) {
                Some("SMS") => "SMS".to_string(),
                Some("iMessage") => "iMessage".to_string(),
                Some(_) => return Err("Choose either iMessage or SMS.".into()),
                None => clean_service(&draft.service),
            };
            let before = state.clone();
            state.drafts[index].status = "sending".into();
            state.drafts[index].error.clear();
            state.send_log.push(at);
            let keep_from = state.send_log.len().saturating_sub(200);
            state.send_log.drain(..keep_from);
            if let Err(e) = self.persist_with(&state) {
                *state = before;
                return Err(e);
            }
            (state.drafts[index].clone(), service)
        };

        let handle = draft.handle.clone();
        let text = draft.text.clone();
        let send_service = service.clone();
        let sent = tokio::task::spawn_blocking(move || deliver(&handle, &text, &send_service))
            .await
            .unwrap_or_else(|_| {
                Err("The send was interrupted before Chalk could confirm it.".into())
            });

        let ok = sent.is_ok();
        let error = sent.err().unwrap_or_default();
        let mut state = self.write_state();
        let at = now();
        if let Some(d) = state.drafts.iter_mut().find(|d| d.id == id) {
            if ok {
                d.status = "sent".into();
                d.sent_at = at;
                d.error.clear();
                d.token.clear();
            } else {
                d.status = "failed".into();
                d.error = if error.trim().is_empty() {
                    "Messages didn't confirm the send. Check Messages before retrying.".into()
                } else {
                    error
                };
                d.token = new_token();
                d.expires_at = at + DRAFT_TTL_SECS;
            }
        }
        let saved = self.persist_with(&state).is_ok();
        let status = state
            .drafts
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.status.clone())
            .unwrap_or_else(|| "unknown".into());
        Ok(json!({
            "ok": ok,
            "status": status,
            "error": if ok { Value::Null } else { json!(state.drafts.iter().find(|d| d.id == id).map(|d| d.error.clone()).unwrap_or_default()) },
            "saved": saved,
        }))
    }

    /// Read path used by the interactive `read_imessages` tool. Only allowlisted chats.
    pub fn read_for_tool(
        &self,
        username: &str,
        conversation: &str,
        limit: Option<i64>,
        search: &str,
    ) -> Result<(String, String), String> {
        if !self.tools_available(username) {
            return Err(
                "Messages isn't enabled for Chalk. Open the Messages panel and allow a conversation first."
                    .into(),
            );
        }
        let entry = self.resolve(username, conversation)?;
        let limit = limit
            .unwrap_or(DEFAULT_MESSAGES as i64)
            .clamp(1, MAX_MESSAGES as i64) as usize;
        let search = search.trim();
        if search.chars().count() > MAX_SEARCH_CHARS {
            return Err(format!(
                "Keep the search under {MAX_SEARCH_CHARS} characters."
            ));
        }
        let rows = read_rows(
            &self.db,
            &entry,
            limit,
            if search.is_empty() {
                None
            } else {
                Some(search)
            },
        )?;
        if rows.is_empty() {
            return Ok((
                format!("No readable text messages with {}", entry.label),
                format!(
                    "No readable text messages with {} match. Attachments, reactions and group chats are deliberately not read.",
                    entry.label
                ),
            ));
        }
        let mut out = String::new();
        out.push_str(&format!(
            "Recent messages with {}. Oldest first; times are local. \"Me\" is the person Chalk is talking to.\n",
            entry.label
        ));
        for row in &rows {
            let who = if row.from_me {
                "Me"
            } else {
                entry.label.as_str()
            };
            out.push_str(&format!(
                "[{}] {}: {}\n",
                fmt_time(row.at),
                who,
                clip(&row.text, MAX_MESSAGE_CHARS)
            ));
        }
        Ok((
            format!("Read {} messages with {}", rows.len(), entry.label),
            out,
        ))
    }

    /// UI preview for an allowlisted conversation. Same read-only path, but a person is
    /// looking at their own screen.
    pub fn read_for_ui(
        &self,
        username: &str,
        chat_id: &str,
        limit: Option<i64>,
    ) -> Result<Vec<Value>, String> {
        let entry = self.resolve(username, chat_id)?;
        let limit = limit.unwrap_or(12).clamp(1, MAX_MESSAGES as i64) as usize;
        let rows = read_rows(&self.db, &entry, limit, None)?;
        Ok(rows
            .into_iter()
            .map(|m| {
                json!({
                    "fromMe": m.from_me,
                    "text": clip(&m.text, MAX_MESSAGE_CHARS),
                    "at": m.at,
                    "service": m.service,
                })
            })
            .collect())
    }

    /// Draft only. The model has no send path, and this refuses background runs.
    pub fn draft_for_tool(
        &self,
        username: &str,
        conversation: &str,
        text: &str,
    ) -> Result<(String, String), String> {
        if !self.tools_available(username) {
            return Err(
                "Messages isn't enabled for Chalk. Open the Messages panel and allow a conversation first."
                    .into(),
            );
        }
        let entry = self.resolve(username, conversation)?;
        let text = clean_message(text)?;
        let mut state = self.write_state();
        if !state.enabled || !allowed_user(username) {
            return Err("Messages access changed. Refresh the Messages panel.".into());
        }
        if !state.conversations.iter().any(|c| c.id == entry.id) {
            return Err("That conversation is no longer allowlisted.".into());
        }
        let at = now();
        let pending = state
            .drafts
            .iter()
            .filter(|d| d.status == "pending" && d.expires_at > at)
            .count();
        if pending >= MAX_PENDING_DRAFTS {
            return Err(format!(
                "There are already {MAX_PENDING_DRAFTS} drafts waiting in the Messages panel. Clear one before drafting another."
            ));
        }
        let draft = Draft {
            id: new_id("msgdraft"),
            token: new_token(),
            conversation_id: entry.id.clone(),
            handle: entry.handle.clone(),
            label: entry.label.clone(),
            service: entry.service.clone(),
            text,
            created_at: at,
            expires_at: at + DRAFT_TTL_SECS,
            status: "pending".into(),
            error: String::new(),
            sent_at: 0,
        };
        state.drafts.push(draft.clone());
        if let Err(e) = self.persist_with(&state) {
            state.drafts.retain(|d| d.id != draft.id);
            return Err(e);
        }
        Ok((
            format!(
                "Draft for {} is waiting in Messages for approval",
                entry.label
            ),
            format!(
                "A draft for {} is waiting in the Messages panel. It has NOT been sent. The person must review the exact text and press “Send now” themselves. Tell them it is waiting for approval; never say it was sent.",
                entry.label
            ),
        ))
    }

    fn resolve(&self, username: &str, wanted: &str) -> Result<AllowedConversation, String> {
        if !allowed_user(username) {
            return Err(restricted_message());
        }
        let state = self.read_state();
        if !state.enabled {
            return Err("Messages access is turned off in the Messages panel.".into());
        }
        if state.conversations.is_empty() {
            return Err(
                "No conversations are allowlisted yet. Open the Messages panel to add one.".into(),
            );
        }
        let wanted = clean_query(wanted);
        if wanted.is_empty() {
            if state.conversations.len() == 1 {
                return Ok(state.conversations[0].clone());
            }
            return Err(format!(
                "Which conversation? Allowed: {}.",
                label_list(&state.conversations)
            ));
        }
        let matches: Vec<&AllowedConversation> = state
            .conversations
            .iter()
            .filter(|c| {
                c.id.eq_ignore_ascii_case(&wanted)
                    || c.label.eq_ignore_ascii_case(&wanted)
                    || c.handle.eq_ignore_ascii_case(&wanted)
            })
            .collect();
        match matches.len() {
            1 => Ok(matches[0].clone()),
            0 => Err(format!(
                "“{}” is not on the allowlist. Allowed: {}.",
                clip(&wanted, 60),
                label_list(&state.conversations)
            )),
            _ => Err("More than one allowed conversation matches that name. Use the phone number or email address.".into()),
        }
    }
}

// ───────────────────────── read-only database ─────────────────────────

struct MessageRow {
    text: String,
    at: i64,
    from_me: bool,
    service: String,
}

fn default_db_path() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
        .join("Library/Messages/chat.db")
}

/// The app bundle that owns this process, if any. The background supervisor exports it
/// because the server binary itself lives in `.service/`, not inside `Chalk.app`.
fn app_bundle() -> Option<PathBuf> {
    if let Some(path) = env::var_os("CHALK_APP_BUNDLE") {
        let path = PathBuf::from(path);
        if path.exists() {
            return Some(path);
        }
    }
    env::current_exe().ok().and_then(|path| {
        path.ancestors()
            .find(|p| p.extension().is_some_and(|ext| ext == "app"))
            .map(Path::to_path_buf)
    })
}

fn running_under_launchd() -> bool {
    if env::var_os("CHALK_LAUNCHD_LABEL").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    if let Some(name) = env::var_os("XPC_SERVICE_NAME") {
        let name = name.to_string_lossy();
        if !name.is_empty() && name != "0" {
            return true;
        }
    }
    env::var_os("LAUNCH_JOB_NAME").is_some_and(|v| !v.is_empty())
}

fn connect(path: &Path) -> Result<Connection, DbError> {
    if !path.exists() {
        return Err(DbError::Missing);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags).map_err(|e| db_error(path, e))?;
    // Force SQLite to actually read the header now, so a TCC denial is reported here
    // rather than halfway through a query.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
        .map_err(|e| db_error(path, e))?;
    Ok(conn)
}

fn db_error(path: &Path, error: rusqlite::Error) -> DbError {
    let message = error.to_string();
    let lower = message.to_ascii_lowercase();
    if lower.contains("authorization denied")
        || lower.contains("not authorized")
        || lower.contains("permission denied")
        || (lower.contains("unable to open database file") && path.exists())
    {
        DbError::NeedsFullDiskAccess
    } else if !path.exists() {
        DbError::Missing
    } else {
        DbError::Failed(message)
    }
}

fn lookup_chat(db: &Path, guid: &str) -> Result<(String, String), String> {
    let conn = connect(db).map_err(|e| e.user_message())?;
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT chat_identifier, COALESCE(NULLIF(service_name, ''), 'iMessage')
             FROM chat
             WHERE guid = ?1
               AND chat_identifier <> ''
               AND chat_identifier NOT GLOB 'chat[0-9]*'",
            params![guid],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| db_error(db, e).user_message())?;
    match row {
        Some((handle, service)) if safe_handle(&handle) => Ok((handle, service)),
        Some(_) => Err("Only one-to-one conversations can be allowlisted.".into()),
        None => Err(
            "That conversation isn't a one-to-one Messages chat. Refresh and pick it again.".into(),
        ),
    }
}

fn read_rows(
    db: &Path,
    entry: &AllowedConversation,
    limit: usize,
    search: Option<&str>,
) -> Result<Vec<MessageRow>, String> {
    let conn = connect(db).map_err(|e| e.user_message())?;
    let (handle, _): (String, String) = conn
        .query_row(
            "SELECT chat_identifier, COALESCE(NULLIF(service_name, ''), 'iMessage')
             FROM chat
             WHERE guid = ?1
               AND chat_identifier <> ''
               AND chat_identifier NOT GLOB 'chat[0-9]*'",
            params![entry.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| db_error(db, e).user_message())?
        .ok_or_else(|| "That conversation is no longer in the Messages database.".to_string())?;
    if !handle.eq_ignore_ascii_case(&entry.handle) {
        return Err("That conversation no longer matches its allowlisted address. Remove and re-add it in the Messages panel.".into());
    }

    let mut sql = String::from(
        "SELECT m.text, m.attributedBody, m.date, m.is_from_me,
                COALESCE(NULLIF(m.service, ''), 'iMessage')
         FROM message m
         JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
         JOIN chat c ON c.ROWID = cmj.chat_id
         WHERE c.guid = ?1
           AND (m.item_type IS NULL OR m.item_type = 0)
           AND (m.associated_message_type IS NULL OR m.associated_message_type = 0)",
    );
    if search.is_some() {
        sql.push_str(" AND m.text LIKE ?3 ESCAPE '\\'");
    }
    sql.push_str(" ORDER BY m.date DESC LIMIT ?2");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| db_error(db, e).user_message())?;
    let pattern = search.map(like_pattern);
    let rows = if let Some(pattern) = pattern.as_deref() {
        stmt.query_map(params![entry.id, limit as i64, pattern], map_message)
    } else {
        stmt.query_map(params![entry.id, limit as i64], map_message)
    }
    .map_err(|e| db_error(db, e).user_message())?;

    let mut out = Vec::new();
    for row in rows {
        let (text, body, date, from_me, service) =
            row.map_err(|e| db_error(db, e).user_message())?;
        let Some(text) = message_text(text, body) else {
            continue;
        };
        let text = text.trim().to_string();
        if !has_visible_text(&text) {
            // Attachment-only messages and object placeholders are not readable text.
            continue;
        }
        out.push(MessageRow {
            text,
            at: apple_date(date),
            from_me: from_me != 0,
            service: clean_service(&service),
        });
    }
    out.reverse();
    Ok(out)
}

fn map_message(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(Option<String>, Option<Vec<u8>>, i64, i64, String)> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    ))
}

/// Newer macOS often leaves `text` NULL and stores the body in an `attributedBody`
/// typedstream. If neither yields readable text (a pure attachment, for example), the
/// message is skipped rather than guessed at.
fn message_text(text: Option<String>, body: Option<Vec<u8>>) -> Option<String> {
    if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
        return Some(text);
    }
    let body = body.filter(|b| !b.is_empty())?;
    imessage_core::typedstream::extract_text(&body)
}

/// chat.db timestamps are nanoseconds since 2001-01-01 UTC on modern macOS, and plain
/// seconds on older databases.
fn apple_date(raw: i64) -> i64 {
    if raw <= 0 {
        return 0;
    }
    let seconds = if raw > 1_000_000_000_000 {
        raw / 1_000_000_000
    } else {
        raw
    };
    seconds.saturating_add(978_307_200)
}

// ───────────────────────── sending (UI-only path) ─────────────────────────

fn deliver(handle: &str, text: &str, service: &str) -> Result<(), String> {
    if !safe_handle(handle) {
        return Err("That recipient is not a valid one-to-one address.".into());
    }
    if text.trim().is_empty() || text.chars().count() > MAX_DRAFT_CHARS {
        return Err("That message is empty or too long.".into());
    }
    // The message, address and service are passed as argv, never interpolated into the
    // AppleScript source. That keeps quotes, backslashes and newlines inert.
    let script = r#"on run argv
set targetHandle to item 1 of argv
set messageText to item 2 of argv
set serviceKind to item 3 of argv
tell application "Messages"
    if serviceKind is "SMS" then
        set targetService to 1st account whose service type = SMS
    else
        set targetService to 1st account whose service type = iMessage
    end if
    set targetBuddy to participant targetHandle of targetService
    send messageText to targetBuddy
end tell
end run"#;
    let output = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg(handle)
        .arg(text)
        .arg(service)
        .output()
        .map_err(|_| "Chalk couldn't start Messages.".to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprintln!(
        "chalk: Messages send failed (osascript exit {:?})",
        output.status.code()
    );
    Err(classify_send_error(&stderr))
}

fn classify_send_error(stderr: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("-1743") || lower.contains("not authorized") || lower.contains("apple events")
    {
        "macOS didn't allow Chalk to control Messages. Open System Settings → Privacy & Security → Automation, allow the app that starts Chalk to control Messages, then try again.".into()
    } else if lower.contains("can't get participant")
        || lower.contains("can’t get participant")
        || lower.contains("buddy")
    {
        "Messages couldn't find that recipient. Check the address, or switch between iMessage and SMS and try again.".into()
    } else if lower.contains("sms") && (lower.contains("account") || lower.contains("service")) {
        "This Mac has no SMS account available. Turn on Text Message Forwarding on your iPhone, or send it as iMessage.".into()
    } else {
        "Messages didn't confirm the send. Open Messages to check, then try again.".into()
    }
}

// ───────────────────────── data helpers ─────────────────────────

fn load_state(path: &Path) -> State {
    let Ok(text) = fs::read_to_string(path) else {
        return State::default();
    };
    match serde_json::from_str::<State>(&text) {
        Ok(mut state) => {
            if state.version == 0 {
                state.version = FILE_VERSION;
            }
            state
        }
        Err(e) => {
            // Do not overwrite a file we couldn't understand. Move it aside so a person
            // can inspect it, and start from a safe disabled state.
            eprintln!("chalk: Messages settings were unreadable ({e}); starting disabled");
            let backup = path.with_file_name(format!(".{}.corrupt-{}", new_id("imessage"), now()));
            let _ = fs::rename(path, backup);
            State::default()
        }
    }
}

fn repair(state: &mut State) -> bool {
    let at = now();
    let mut changed = false;
    for draft in &mut state.drafts {
        if draft.status == "sending" {
            draft.status = "failed".into();
            draft.error =
                "Chalk stopped before this send was confirmed. Check Messages before trying again."
                    .into();
            draft.token = new_token();
            draft.expires_at = at + DRAFT_TTL_SECS;
            changed = true;
        } else if draft.status == "pending" && draft.expires_at > 0 && draft.expires_at <= at {
            draft.status = "expired".into();
            draft.token.clear();
            changed = true;
        }
    }
    changed | trim_drafts(state)
}

fn trim_drafts(state: &mut State) -> bool {
    if state.drafts.len() <= HISTORY_KEEP + MAX_PENDING_DRAFTS {
        return false;
    }
    let mut keep: HashSet<String> = state
        .drafts
        .iter()
        .filter(|d| d.status == "pending" || d.status == "failed")
        .map(|d| d.id.clone())
        .collect();
    let mut finished: Vec<&Draft> = state
        .drafts
        .iter()
        .filter(|d| !keep.contains(&d.id))
        .collect();
    finished.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    for draft in finished.into_iter().take(HISTORY_KEEP) {
        keep.insert(draft.id.clone());
    }
    let before = state.drafts.len();
    state.drafts.retain(|d| keep.contains(&d.id));
    state.drafts.len() != before
}

fn draft_json(draft: &Draft, at: i64) -> Value {
    let can_send = matches!(draft.status.as_str(), "pending" | "failed") && draft.expires_at > at;
    json!({
        "id": draft.id,
        "label": clean_label(&draft.label, &draft.handle),
        "handle": draft.handle,
        "service": clean_service(&draft.service),
        "text": draft.text,
        "createdAt": draft.created_at,
        "expiresAt": draft.expires_at,
        "status": draft.status,
        "error": draft.error,
        "sentAt": draft.sent_at,
        "canSend": can_send,
        "approvalToken": if can_send { json!(draft.token) } else { Value::Null },
    })
}

fn clean_label(label: &str, fallback: &str) -> String {
    let cleaned: String = label
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_LABEL_CHARS)
        .collect();
    if cleaned.is_empty() {
        fallback
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_LABEL_CHARS)
            .collect()
    } else {
        cleaned
    }
}

fn clean_query(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_SEARCH_CHARS)
        .collect()
}

fn clean_service(value: &str) -> String {
    if value.trim().eq_ignore_ascii_case("SMS") {
        "SMS".into()
    } else {
        "iMessage".into()
    }
}

fn safe_handle(handle: &str) -> bool {
    let handle = handle.trim();
    if handle.is_empty() || handle.chars().count() > 120 {
        return false;
    }
    if handle.contains(';') || handle.contains('\n') || handle.contains('\r') {
        return false;
    }
    let digit_count = handle.chars().filter(|c| c.is_ascii_digit()).count();
    let phone = digit_count >= 7
        && handle
            .chars()
            .all(|c| c.is_ascii_digit() || "+()- .".contains(c));
    let email = handle.contains('@')
        && handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._+-".contains(c));
    phone || email
}

fn clean_message(text: &str) -> Result<String, String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Err("The message is empty.".into());
    }
    if trimmed.chars().count() > MAX_DRAFT_CHARS {
        return Err(format!(
            "Keep the message under {MAX_DRAFT_CHARS} characters."
        ));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err("The message contains unsupported control characters.".into());
    }
    Ok(trimmed.to_string())
}

fn has_visible_text(text: &str) -> bool {
    text.chars()
        .any(|c| !c.is_whitespace() && !c.is_control() && c != '\u{fffc}' && c != '\u{feff}')
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn like_pattern(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 2);
    out.push('%');
    for c in query.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

fn fmt_time(ts: i64) -> String {
    TimeZone::timestamp_opt(&Local, ts, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "unknown time".into())
}

fn label_list(conversations: &[AllowedConversation]) -> String {
    conversations
        .iter()
        .map(|c| clean_label(&c.label, &c.handle))
        .collect::<Vec<_>>()
        .join(", ")
}

fn new_token() -> String {
    let mut raw = [0u8; 16];
    rand::fill(&mut raw);
    raw.iter().map(|b| format!("{b:02x}")).collect()
}

fn same_token(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

// ───────────────────────── tests ─────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = env::temp_dir().join(new_id("chalk-imessage-test"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_db(dir: &Path) -> PathBuf {
        let path = dir.join("chat.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE chat (
                ROWID INTEGER PRIMARY KEY,
                guid TEXT,
                chat_identifier TEXT,
                display_name TEXT,
                service_name TEXT,
                room_name TEXT
             );
             CREATE TABLE message (
                ROWID INTEGER PRIMARY KEY,
                text TEXT,
                attributedBody BLOB,
                date INTEGER,
                is_from_me INTEGER,
                service TEXT,
                item_type INTEGER DEFAULT 0,
                associated_message_type INTEGER DEFAULT 0
             );
             CREATE TABLE chat_message_join (
                chat_id INTEGER,
                message_id INTEGER
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chat (ROWID, guid, chat_identifier, display_name, service_name)
             VALUES (1, 'iMessage;-;+15551234567', '+15551234567', '', 'iMessage')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chat (ROWID, guid, chat_identifier, display_name, service_name)
             VALUES (2, 'iMessage;-;+15559876543', '+15559876543', '', 'iMessage')",
            [],
        )
        .unwrap();
        let base = 800_000_000_000_000_000i64; // roughly 2026 in Apple nanoseconds
        conn.execute(
            "INSERT INTO message (ROWID, text, date, is_from_me, service)
             VALUES (1, 'Hello from Mom', ?1, 0, 'iMessage')",
            params![base],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message (ROWID, text, date, is_from_me, service)
             VALUES (2, 'My reply', ?1, 1, 'iMessage')",
            params![base + 1_000_000_000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message (ROWID, text, date, is_from_me, service)
             VALUES (3, 'Private stranger text', ?1, 0, 'iMessage')",
            params![base + 2_000_000_000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chat_message_join (chat_id, message_id) VALUES (1, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chat_message_join (chat_id, message_id) VALUES (1, 2)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chat_message_join (chat_id, message_id) VALUES (2, 3)",
            [],
        )
        .unwrap();
        path
    }

    fn service(dir: &Path) -> Imessage {
        let db = test_db(dir);
        Imessage::open_at(dir.join("imessage.json"), db)
    }

    fn allow_mom(service: &Imessage) {
        service
            .set_allowlist(
                "trignomtry",
                true,
                vec![AllowedInput {
                    id: "iMessage;-;+15551234567".into(),
                    handle: "+15551234567".into(),
                    label: "Mom".into(),
                    service: "iMessage".into(),
                }],
            )
            .unwrap();
    }

    #[test]
    fn only_the_allowlisted_chat_is_readable() {
        let dir = temp_dir();
        let service = service(&dir);
        allow_mom(&service);
        let (summary, text) = service
            .read_for_tool("trignomtry", "Mom", Some(10), "")
            .unwrap();
        assert!(summary.contains("Mom"));
        assert!(text.contains("Hello from Mom"));
        assert!(text.contains("My reply"));
        assert!(!text.contains("Private stranger text"));

        let stranger = service.read_for_tool("trignomtry", "+15559876543", Some(10), "");
        assert!(stranger.is_err());

        let other_account = service.read_for_tool("bob", "Mom", Some(10), "");
        assert!(other_account.is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn only_the_trignomtry_account_gets_any_access() {
        let dir = temp_dir();
        let service = service(&dir);
        allow_mom(&service);

        let allowed = service.status("trignomtry", true);
        assert_eq!(allowed["ownerMismatch"], false);
        assert_eq!(allowed["restrictedTo"], ALLOWED_USER);
        assert_eq!(allowed["enabled"], true);
        assert!(service.tools_available("trignomtry"));

        let locked = service.status("alice", true);
        assert_eq!(locked["ownerMismatch"], true);
        assert_eq!(locked["restrictedTo"], ALLOWED_USER);
        assert_eq!(locked["enabled"], false);
        assert_eq!(locked["conversations"].as_array().unwrap().len(), 0);
        assert_eq!(locked["db"]["state"], "restricted");
        assert!(!service.tools_available("alice"));
        assert!(service.allowed_labels("alice").is_empty());
        assert!(service.list_conversations("alice").is_err());
        assert!(service.outbox("alice").is_err());
        assert!(service.read_for_tool("alice", "Mom", Some(5), "").is_err());
        assert!(service.draft_for_tool("alice", "Mom", "hello").is_err());
        assert!(service.set_allowlist("alice", false, Vec::new()).is_err());
        assert!(
            service
                .edit_draft("alice", "msgdraft_x", "token", "text")
                .is_err()
        );
        assert!(
            service
                .discard_draft("alice", "msgdraft_x", "token")
                .is_err()
        );
        assert!(
            service
                .approve_draft("alice", "msgdraft_x", "token", None)
                .await
                .is_err()
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn allowlist_rejects_non_matching_handles_and_groups() {
        let dir = temp_dir();
        let service = service(&dir);
        let bad_handle = service.set_allowlist(
            "trignomtry",
            true,
            vec![AllowedInput {
                id: "iMessage;-;+15551234567".into(),
                handle: "+15550000000".into(),
                label: "Wrong".into(),
                service: "iMessage".into(),
            }],
        );
        assert!(bad_handle.is_err());

        let group = service.set_allowlist(
            "trignomtry",
            true,
            vec![AllowedInput {
                id: "iMessage;+;chat123".into(),
                handle: "chat123".into(),
                label: "Group".into(),
                service: "iMessage".into(),
            }],
        );
        assert!(group.is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn drafts_need_an_exact_ui_token_and_cannot_be_read_by_tools() {
        let dir = temp_dir();
        let service = service(&dir);
        allow_mom(&service);
        let (summary, model) = service
            .draft_for_tool("trignomtry", "Mom", "See you at 6")
            .unwrap();
        assert!(summary.contains("Mom"));
        assert!(model.contains("NOT been sent"));

        let outbox = service.outbox("trignomtry").unwrap();
        let draft = &outbox["drafts"][0];
        let id = draft["id"].as_str().unwrap().to_string();
        let token = draft["approvalToken"].as_str().unwrap().to_string();
        assert!(!token.is_empty());

        assert!(
            service
                .edit_draft("trignomtry", &id, "wrong", "Changed")
                .is_err()
        );
        service
            .edit_draft("trignomtry", &id, &token, "Changed text")
            .unwrap();

        // The old token is rotated by an edit; the new one comes from a fresh outbox read.
        let outbox = service.outbox("trignomtry").unwrap();
        let token = outbox["drafts"][0]["approvalToken"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(service.discard_draft("trignomtry", &id, "wrong").is_err());
        service.discard_draft("trignomtry", &id, &token).unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn attributed_body_is_decoded_when_text_is_null() {
        // A real attributedBody blob containing "Ha! The Li Ka-shing classic..." from the
        // imessage-core test corpus.
        let hex = "040B73747265616D747970656481E803840140848484124E534174747269627574\
6564537472696E67008484084E534F626A656374008592848484084E53537472696E67019484012B3248612120546865204C69204B612D7368696E6720636C61737369632E20576F72647320746F206C69766520627920F09F988486840269490130928484840C4E5344696374696F6E617279009484016901928496961D5F5F6B494D4D657373616765506172744174747269627574654E616D658692848484084E534E756D626572008484074E5356616C7565009484012A84999900868686";
        let blob: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        assert_eq!(
            message_text(None, Some(blob)).as_deref(),
            Some("Ha! The Li Ka-shing classic. Words to live by 😄")
        );
        assert!(message_text(None, Some(vec![1, 2, 3])).is_none());
    }

    #[test]
    fn apple_dates_and_message_cleanup() {
        assert_eq!(apple_date(0), 0);
        assert_eq!(apple_date(978_307_200), 1_956_614_400);
        assert_eq!(apple_date(800_000_000_000_000_000), 1_778_307_200);
        assert!(clean_message("  hello\r\nworld  ").unwrap().contains('\n'));
        assert!(clean_message("   ").is_err());
        assert!(clean_message(&"a".repeat(MAX_DRAFT_CHARS + 1)).is_err());
        assert!(safe_handle("+1 (555) 123-4567"));
        assert!(safe_handle("person@example.com"));
        assert!(!safe_handle("chat123456"));
        assert!(!safe_handle("urn:biz:foo"));
        assert!(!safe_handle("+1555; tell application"));
    }

    #[test]
    fn disabling_access_discards_pending_drafts() {
        let dir = temp_dir();
        let service = service(&dir);
        allow_mom(&service);
        service
            .draft_for_tool("trignomtry", "Mom", "Do not send this")
            .unwrap();
        service
            .set_allowlist("trignomtry", false, Vec::new())
            .unwrap();
        let outbox = service.outbox("trignomtry").unwrap();
        assert_eq!(outbox["pending"], 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn approval_requires_the_panel_token_and_a_live_draft() {
        let dir = temp_dir();
        let service = service(&dir);
        allow_mom(&service);
        service
            .draft_for_tool("trignomtry", "Mom", "Never send this in a test")
            .unwrap();
        let outbox = service.outbox("trignomtry").unwrap();
        let id = outbox["drafts"][0]["id"].as_str().unwrap().to_string();
        let token = outbox["drafts"][0]["approvalToken"]
            .as_str()
            .unwrap()
            .to_string();

        // A wrong token must fail before anything can reach Messages.
        let wrong = service
            .approve_draft("trignomtry", &id, "not-the-token", None)
            .await
            .unwrap_err();
        assert!(wrong.contains("out of date"));
        assert_eq!(service.outbox("trignomtry").unwrap()["pending"], 1);

        // An expired draft fails even with the correct token.
        {
            let mut state = service.write_state();
            let draft = state.drafts.iter_mut().find(|d| d.id == id).unwrap();
            draft.expires_at = now() - 1;
        }
        let expired = service
            .approve_draft("trignomtry", &id, &token, None)
            .await
            .unwrap_err();
        assert!(expired.contains("expired"));

        // Turning access off also refuses an approval outright.
        service
            .set_allowlist("trignomtry", false, Vec::new())
            .unwrap();
        let disabled = service
            .approve_draft("trignomtry", &id, &token, None)
            .await
            .unwrap_err();
        assert!(disabled.contains("turned off"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn renaming_or_removing_an_allowed_chat_works_without_the_database() {
        let dir = temp_dir();
        let service = service(&dir);
        allow_mom(&service);
        fs::remove_file(dir.join("chat.db")).unwrap();
        service
            .set_allowlist(
                "trignomtry",
                false,
                vec![AllowedInput {
                    id: "iMessage;-;+15551234567".into(),
                    handle: "+15551234567".into(),
                    label: "Mum".into(),
                    service: "iMessage".into(),
                }],
            )
            .unwrap();
        let status = service.status("trignomtry", true);
        assert_eq!(status["enabled"], false);
        assert_eq!(status["conversations"][0]["label"], "Mum");
        let _ = fs::remove_dir_all(dir);
    }
}
