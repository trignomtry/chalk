//! Chalk Pro: who has it, what it includes, and who may change that.
//!
//! Chalk itself is open to anyone who can sign in. **Chalk Pro is invite-only**: a person is on the
//! Pro tier only while an *active, unexpired invite* for their username exists in the entitlement
//! store, or when they are the owner. There is no self-service upgrade and nothing a client sends
//! can change a tier; every decision is made here, on the server, from this one store.
//!
//! * [`is_owner`] is the single source of truth for who the owner is. The owner is implicitly Pro,
//!   is never limited, and is the only account that can use the admin API below.
//! * [`EntitlementStore`] keeps the invites (`data/entitlements.json`, override with
//!   `CHALK_ENTITLEMENTS`), written atomically with mode `0600`, read from memory, and re-read when
//!   the file is edited. Every admin action is also appended to an audit log.
//! * [`plan_for`] answers "which plan is this person on?" and [`require_feature`] is what a handler
//!   calls to guard a Pro-only feature (`401` signed out, `403 pro_required` / `pro_suspended`
//!   otherwise). Nothing else in Chalk compares a tier or a username to decide this.
//! * Limits and model routing look the tier up through the same store: `usage.rs` through the
//!   [`PlanSource`] it is given, `routing.rs` through [`EntitlementStore::tier_of`].
//! * Cutting someone off (`suspend` / `revoke`) is effective on their very next request, and
//!   long-running work can poll [`EntitlementStore::is_active_pro`] to stop mid-task.

use std::{
    collections::BTreeMap,
    fs, io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path as AxumPath, RawQuery, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AppState, auth,
    hotfile::atomic_write,
    store::{User, now},
    usage::{self, Metric, PlanSource},
};

// ---- who is the owner ----------------------------------------------------------------------

/// The Chalk owner's username. This is the only place it is written down.
pub const OWNER_USERNAME: &str = "trignomtry";

/// Is this the owner? The owner is implicitly Pro, never limited, and runs the admin API.
pub fn is_owner(username: &str) -> bool {
    username.trim().eq_ignore_ascii_case(OWNER_USERNAME)
}

// ---- tiers, features, statuses -------------------------------------------------------------

/// What a person's account includes. Free is "Chalk"; Pro is invite-only.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Free,
    Pro,
}

impl Tier {
    pub const ALL: [Tier; 2] = [Tier::Free, Tier::Pro];

    pub fn id(self) -> &'static str {
        match self {
            Tier::Free => "free",
            Tier::Pro => "pro",
        }
    }

    /// How the plan is named to a person.
    pub fn label(self) -> &'static str {
        match self {
            Tier::Free => "Chalk",
            Tier::Pro => "Chalk Pro",
        }
    }

    pub fn from_id(id: &str) -> Option<Tier> {
        Tier::ALL.into_iter().find(|t| t.id().eq_ignore_ascii_case(id.trim()))
    }

    /// Does this tier include `feature`?
    pub fn allows(self, feature: Feature) -> bool {
        self >= feature.min_tier()
    }

    /// Everything this tier includes beyond Chalk's own plan.
    pub fn features(self) -> Vec<Feature> {
        Feature::ALL.into_iter().filter(|f| self.allows(*f)).collect()
    }
}

/// Something only some tiers include. Add a variant here, give it a `min_tier`, and guard its
/// handler with [`require_feature`]; nothing else needs to know.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Feature {
    /// The desktop coding agent and its model, command and time quotas.
    BuildPro,
    /// The more capable models and larger output budgets configured for Pro in `routing.json`.
    AdvancedModels,
    /// The higher usage limits in `limits.json` `tiers.pro`.
    HigherLimits,
}

impl Feature {
    pub const ALL: [Feature; 3] = [Feature::BuildPro, Feature::AdvancedModels, Feature::HigherLimits];

    pub fn id(self) -> &'static str {
        match self {
            Feature::BuildPro => "buildPro",
            Feature::AdvancedModels => "advancedModels",
            Feature::HigherLimits => "higherLimits",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Feature::BuildPro => "Build Pro",
            Feature::AdvancedModels => "Advanced models",
            Feature::HigherLimits => "Higher usage limits",
        }
    }

    /// The lowest tier that includes this feature.
    pub fn min_tier(self) -> Tier {
        Tier::Pro
    }
}

/// The state of an invite.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProStatus {
    Active,
    /// Paused by the owner: the person is on the Free tier until reinstated.
    Suspended,
    /// Withdrawn by the owner. A new invite is needed.
    Revoked,
}

// ---- the store -----------------------------------------------------------------------------

/// One thing that happened to an invite.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Event {
    pub at: i64,
    /// Who did it (always the owner).
    pub by: String,
    /// `invite`, `reinvite`, `suspend`, `reinstate`, `revoke` or `update`.
    pub action: String,
    #[serde(default)]
    pub detail: Value,
}

/// An entry in the append-only audit log: an [`Event`] plus whom it was about.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AuditEntry {
    pub seq: u64,
    pub username: String,
    #[serde(flatten)]
    pub event: Event,
}

/// An invitation to Chalk Pro, keyed by lowercase username. It can exist before the person has
/// signed up: it applies the moment an account with that username does.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    pub tier: Tier,
    pub status: ProStatus,
    pub invited_by: String,
    pub invited_at: i64,
    pub note: String,
    /// Unix time after which the invite no longer grants Pro. `null` never expires.
    pub expires_at: Option<i64>,
    pub suspended_at: Option<i64>,
    pub revoked_at: Option<i64>,
    /// Sparse per-person limit overrides, applied over the Pro limits (`{"daily": {...}}`).
    pub overrides: Option<Value>,
    pub history: Vec<Event>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct EntFile {
    version: u32,
    invites: BTreeMap<String, Invite>,
    audit: Vec<AuditEntry>,
}

impl Default for EntFile {
    fn default() -> Self {
        EntFile {
            version: 1,
            invites: BTreeMap::new(),
            audit: Vec::new(),
        }
    }
}

/// Parses the file's text and checks it. Usernames are lower-cased; overrides must be valid.
fn parse_file(text: &str) -> Result<EntFile, String> {
    if text.trim().is_empty() {
        return Ok(EntFile::default());
    }
    let mut file: EntFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut invites = BTreeMap::new();
    for (name, mut invite) in std::mem::take(&mut file.invites) {
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err("an invite has an empty username".into());
        }
        if let Some(ov) = &invite.overrides {
            invite.overrides = Some(usage::validate_overrides(ov).map_err(|e| format!("{key}: {e}"))?);
        }
        invites.insert(key, invite);
    }
    file.invites = invites;
    Ok(file)
}

struct Inner {
    file: EntFile,
    mtime: Option<SystemTime>,
    /// When the file was last looked at. `None` forces the next read.
    checked: Option<Instant>,
}

/// How often the file's modification time is looked at.
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// Why an admin action did not happen.
#[derive(Debug)]
pub enum AdminError {
    BadRequest(String),
    NotFound,
    Conflict(String),
    Io(io::Error),
}

impl AdminError {
    pub fn into_response(self) -> Response {
        match self {
            AdminError::BadRequest(m) => err(StatusCode::BAD_REQUEST, "bad_request", &m),
            AdminError::NotFound => err(StatusCode::NOT_FOUND, "not_found", "There is no Chalk Pro invite for that username."),
            AdminError::Conflict(m) => err(StatusCode::CONFLICT, "conflict", &m),
            AdminError::Io(e) => {
                eprintln!("entitlements: could not save: {e}");
                err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "save_failed",
                    "Couldn't save the change. Check the server log.",
                )
            }
        }
    }
}

/// A person's standing right now.
#[derive(Clone, Debug, PartialEq)]
pub struct Standing {
    pub tier: Tier,
    /// The invite's status, or `None` when there is no invite (the owner reads as `Active`).
    pub status: Option<ProStatus>,
    /// The invite is active but past its expiry (so the person is on the Free tier).
    pub expired: bool,
    pub invited: bool,
    pub expires_at: Option<i64>,
    pub overrides: Option<Value>,
    pub is_owner: bool,
}

/// An invite as the admin API lists it.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InviteRow {
    pub username: String,
    #[serde(flatten)]
    pub invite: Invite,
    /// What the invite means right now: `active`, `suspended`, `revoked` or `expired`.
    pub effective: &'static str,
    /// The tier the person is actually on right now.
    pub current_tier: Tier,
}

/// A change to an invite that is not a state change. Absent fields are left alone; a present
/// `null` clears `expiresAt` / `overrides`.
#[derive(Default, Debug)]
pub struct InvitePatch {
    pub note: Option<String>,
    pub expires_at: Option<Option<i64>>,
    pub overrides: Option<Option<Value>>,
}

pub struct EntitlementStore {
    path: Option<PathBuf>,
    inner: Mutex<Inner>,
}

fn effective_at(invite: &Invite, at: i64) -> &'static str {
    match invite.status {
        ProStatus::Suspended => "suspended",
        ProStatus::Revoked => "revoked",
        ProStatus::Active if invite.expires_at.is_some_and(|t| t <= at) => "expired",
        ProStatus::Active => "active",
    }
}

fn clean_note(note: &str) -> Result<String, AdminError> {
    let note = note.trim();
    if note.chars().count() > 500 {
        return Err(AdminError::BadRequest("The note can be at most 500 characters.".into()));
    }
    Ok(note.to_string())
}

fn check_expiry(expires_at: Option<i64>) -> Result<(), AdminError> {
    match expires_at {
        Some(t) if t <= now() => Err(AdminError::BadRequest("The expiry must be in the future.".into())),
        Some(t) if t > now() + 20 * 365 * 86_400 => Err(AdminError::BadRequest("The expiry is too far away.".into())),
        _ => Ok(()),
    }
}

fn clean_overrides(overrides: Option<Value>) -> Result<Option<Value>, AdminError> {
    match overrides {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let clean = usage::validate_overrides(&v).map_err(AdminError::BadRequest)?;
            Ok(clean.as_object().is_some_and(|o| !o.is_empty()).then_some(clean))
        }
    }
}

impl EntitlementStore {
    /// Opens the store at `path`, creating the file if it does not exist. A file that is not
    /// valid is an error: starting with no invites would silently drop everyone's Pro access,
    /// and the next admin action would then overwrite the file.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let (file, existed) = match fs::read_to_string(&path) {
            Ok(text) => (
                parse_file(&text).map_err(|e| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("{} is not valid ({e}); fix or move it", path.display()))
                })?,
                true,
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (EntFile::default(), false),
            Err(e) => return Err(e),
        };
        let store = EntitlementStore {
            path: Some(path),
            inner: Mutex::new(Inner {
                file,
                mtime: None,
                checked: Some(Instant::now()),
            }),
        };
        {
            let mut inner = store.lock();
            if existed {
                inner.mtime = store.file_mtime();
            } else {
                store.persist(&mut inner)?;
            }
        }
        Ok(store)
    }

    /// A store with no file. For tests.
    pub fn in_memory() -> Self {
        EntitlementStore {
            path: None,
            inner: Mutex::new(Inner {
                file: EntFile::default(),
                mtime: None,
                checked: Some(Instant::now()),
            }),
        }
    }

    /// Opens the store at `$CHALK_ENTITLEMENTS`, else `<data dir>/entitlements.json`.
    pub fn open_from_env(data_dir: &std::path::Path) -> io::Result<Self> {
        Self::open(crate::hotfile::path_from_env("CHALK_ENTITLEMENTS", data_dir, "entitlements.json"))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn file_mtime(&self) -> Option<SystemTime> {
        self.path.as_ref().and_then(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
    }

    /// Picks up a hand edit of the file. A file that is not valid keeps the previous invites.
    fn refresh(&self, inner: &mut Inner) {
        let Some(path) = &self.path else { return };
        if inner.checked.is_some_and(|t| t.elapsed() < CHECK_EVERY) {
            return;
        }
        inner.checked = Some(Instant::now());
        let mtime = self.file_mtime();
        if mtime == inner.mtime {
            return;
        }
        match fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| parse_file(&t)) {
            Ok(file) => {
                println!("entitlements: reloaded {}", path.display());
                inner.file = file;
            }
            Err(e) => eprintln!(
                "entitlements: {} is not usable ({e}); keeping the previous invites",
                path.display()
            ),
        }
        inner.mtime = mtime;
    }

    fn persist(&self, inner: &mut Inner) -> io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        let json = serde_json::to_vec_pretty(&inner.file).map_err(io::Error::other)?;
        atomic_write(path, &json)?;
        inner.mtime = self.file_mtime();
        inner.checked = Some(Instant::now());
        Ok(())
    }

    /// Makes the next read look at the file regardless of the check interval. For tests.
    #[cfg(test)]
    pub fn invalidate(&self) {
        let mut inner = self.lock();
        inner.checked = None;
        inner.mtime = None;
    }

    // ---- reading ---------------------------------------------------------------------------

    /// Where `username` stands now. The owner is always Active Pro; everyone else is Pro only
    /// while an active, unexpired invite exists.
    pub fn standing(&self, username: &str) -> Standing {
        self.standing_at(username, now())
    }

    /// [`EntitlementStore::standing`] at a given time (for expiry).
    pub fn standing_at(&self, username: &str, at: i64) -> Standing {
        if is_owner(username) {
            return Standing {
                tier: Tier::Pro,
                status: Some(ProStatus::Active),
                expired: false,
                invited: false,
                expires_at: None,
                overrides: None,
                is_owner: true,
            };
        }
        let key = username.trim().to_ascii_lowercase();
        let mut inner = self.lock();
        self.refresh(&mut inner);
        match inner.file.invites.get(&key) {
            None => Standing {
                tier: Tier::Free,
                status: None,
                expired: false,
                invited: false,
                expires_at: None,
                overrides: None,
                is_owner: false,
            },
            Some(invite) => {
                let active = effective_at(invite, at) == "active";
                Standing {
                    tier: if active { invite.tier } else { Tier::Free },
                    status: Some(invite.status),
                    expired: invite.status == ProStatus::Active && !active,
                    invited: true,
                    expires_at: invite.expires_at,
                    overrides: if active { invite.overrides.clone() } else { None },
                    is_owner: false,
                }
            }
        }
    }

    /// The tier `username` is on right now.
    pub fn tier_of(&self, username: &str) -> Tier {
        self.standing(username).tier
    }

    /// Cheap check for long-running work: is this person still on Chalk Pro? A task that polls
    /// this stops within moments of a suspension or revocation.
    pub fn is_active_pro(&self, username: &str) -> bool {
        self.tier_of(username) == Tier::Pro
    }

    fn row(&self, name: &str, invite: &Invite, at: i64) -> InviteRow {
        let effective = effective_at(invite, at);
        InviteRow {
            username: name.to_string(),
            invite: invite.clone(),
            effective,
            current_tier: if effective == "active" { invite.tier } else { Tier::Free },
        }
    }

    /// Every invite, by username.
    pub fn list(&self) -> Vec<InviteRow> {
        let at = now();
        let mut inner = self.lock();
        self.refresh(&mut inner);
        inner.file.invites.iter().map(|(n, i)| self.row(n, i, at)).collect()
    }

    pub fn get(&self, username: &str) -> Option<InviteRow> {
        let key = username.trim().to_ascii_lowercase();
        let mut inner = self.lock();
        self.refresh(&mut inner);
        inner.file.invites.get(&key).map(|i| self.row(&key, i, now()))
    }

    /// The audit log, newest first, optionally for one username.
    pub fn audit(&self, username: Option<&str>, limit: usize) -> Vec<AuditEntry> {
        let key = username.map(|u| u.trim().to_ascii_lowercase());
        let mut inner = self.lock();
        self.refresh(&mut inner);
        inner
            .file
            .audit
            .iter()
            .rev()
            .filter(|a| key.as_deref().is_none_or(|k| a.username == k))
            .take(limit)
            .cloned()
            .collect()
    }

    // ---- admin actions ---------------------------------------------------------------------

    /// Runs `f` on the file; if it fails, or the result cannot be saved, nothing changes.
    fn mutate<R>(&self, f: impl FnOnce(&mut EntFile) -> Result<R, AdminError>) -> Result<R, AdminError> {
        let mut inner = self.lock();
        self.refresh(&mut inner);
        let before = inner.file.clone();
        match f(&mut inner.file) {
            Ok(out) => match self.persist(&mut inner) {
                Ok(()) => Ok(out),
                Err(e) => {
                    inner.file = before;
                    Err(AdminError::Io(e))
                }
            },
            Err(e) => {
                inner.file = before;
                Err(e)
            }
        }
    }

    fn log(file: &mut EntFile, admin: &str, username: &str, action: &str, detail: Value) {
        let event = Event {
            at: now(),
            by: admin.to_string(),
            action: action.to_string(),
            detail,
        };
        if let Some(invite) = file.invites.get_mut(username) {
            invite.history.push(event.clone());
        }
        let seq = file.audit.last().map_or(1, |a| a.seq + 1);
        file.audit.push(AuditEntry {
            seq,
            username: username.to_string(),
            event,
        });
    }

    /// Invites `username` to Chalk Pro (or invites them again after a revocation or an expiry).
    /// The account does not have to exist yet. Returns the invite and whether it is new.
    pub fn invite(
        &self,
        admin: &str,
        username: &str,
        note: &str,
        expires_at: Option<i64>,
        overrides: Option<Value>,
    ) -> Result<(InviteRow, bool), AdminError> {
        let key = username.trim().to_ascii_lowercase();
        if is_owner(&key) {
            return Err(AdminError::BadRequest("The owner always has Chalk Pro; there is nothing to invite.".into()));
        }
        let note = clean_note(note)?;
        check_expiry(expires_at)?;
        let overrides = clean_overrides(overrides)?;
        let created = self.mutate(|file| {
            let t = now();
            let existing = file.invites.get(&key).map(|i| (effective_at(i, t), i.history.clone()));
            let (created, history) = match existing {
                Some(("active", _)) => return Err(AdminError::Conflict("That person already has an active Chalk Pro invite.".into())),
                Some(("suspended", _)) => {
                    return Err(AdminError::Conflict("That invite is suspended. Reinstate it instead.".into()));
                }
                Some((_, history)) => (false, history),
                None => (true, Vec::new()),
            };
            file.invites.insert(
                key.clone(),
                Invite {
                    tier: Tier::Pro,
                    status: ProStatus::Active,
                    invited_by: admin.to_string(),
                    invited_at: t,
                    note: note.clone(),
                    expires_at,
                    suspended_at: None,
                    revoked_at: None,
                    overrides: overrides.clone(),
                    history,
                },
            );
            Self::log(
                file,
                admin,
                &key,
                if created { "invite" } else { "reinvite" },
                json!({ "note": note, "expiresAt": expires_at, "overrides": overrides }),
            );
            Ok(created)
        })?;
        let row = self.get(&key).expect("the invite was just saved");
        Ok((row, created))
    }

    fn transition(
        &self,
        admin: &str,
        username: &str,
        action: &str,
        reason: &str,
        from: &[ProStatus],
        to: ProStatus,
    ) -> Result<InviteRow, AdminError> {
        let key = username.trim().to_ascii_lowercase();
        let reason = clean_note(reason)?;
        self.mutate(|file| {
            let invite = file.invites.get_mut(&key).ok_or(AdminError::NotFound)?;
            if !from.contains(&invite.status) {
                let now_is = match invite.status {
                    ProStatus::Active => "active",
                    ProStatus::Suspended => "suspended",
                    ProStatus::Revoked => "revoked",
                };
                return Err(AdminError::Conflict(format!("That invite is {now_is}, so it can't be {action}d.")));
            }
            let t = now();
            invite.status = to;
            match to {
                ProStatus::Active => invite.suspended_at = None,
                ProStatus::Suspended => invite.suspended_at = Some(t),
                ProStatus::Revoked => invite.revoked_at = Some(t),
            }
            Self::log(file, admin, &key, action, json!({ "reason": reason }));
            Ok(())
        })?;
        Ok(self.get(&key).expect("the invite exists"))
    }

    /// Pauses an active invite. The person is on the Free tier from their next request.
    pub fn suspend(&self, admin: &str, username: &str, reason: &str) -> Result<InviteRow, AdminError> {
        self.transition(admin, username, "suspend", reason, &[ProStatus::Active], ProStatus::Suspended)
    }

    /// Lifts a suspension.
    pub fn reinstate(&self, admin: &str, username: &str, reason: &str) -> Result<InviteRow, AdminError> {
        self.transition(admin, username, "reinstate", reason, &[ProStatus::Suspended], ProStatus::Active)
    }

    /// Withdraws an invite. A new invite is needed to give the person Pro again.
    pub fn revoke(&self, admin: &str, username: &str, reason: &str) -> Result<InviteRow, AdminError> {
        self.transition(
            admin,
            username,
            "revoke",
            reason,
            &[ProStatus::Active, ProStatus::Suspended],
            ProStatus::Revoked,
        )
    }

    /// Changes the note, expiry or limit overrides of an invite that has not been revoked.
    pub fn update(&self, admin: &str, username: &str, patch: InvitePatch) -> Result<InviteRow, AdminError> {
        let key = username.trim().to_ascii_lowercase();
        let note = patch.note.as_deref().map(clean_note).transpose()?;
        if let Some(e) = patch.expires_at {
            check_expiry(e)?;
        }
        let overrides = match patch.overrides {
            Some(o) => Some(clean_overrides(o)?),
            None => None,
        };
        self.mutate(|file| {
            let invite = file.invites.get_mut(&key).ok_or(AdminError::NotFound)?;
            if invite.status == ProStatus::Revoked {
                return Err(AdminError::Conflict("That invite was revoked. Invite the person again instead.".into()));
            }
            let mut changed = serde_json::Map::new();
            if let Some(n) = note {
                changed.insert("note".into(), json!({ "from": invite.note, "to": n }));
                invite.note = n;
            }
            if let Some(e) = patch.expires_at {
                changed.insert("expiresAt".into(), json!({ "from": invite.expires_at, "to": e }));
                invite.expires_at = e;
            }
            if let Some(o) = overrides {
                changed.insert("overrides".into(), json!({ "from": invite.overrides, "to": o }));
                invite.overrides = o;
            }
            if changed.is_empty() {
                return Err(AdminError::BadRequest("Nothing to change: send note, expiresAt or overrides.".into()));
            }
            Self::log(file, admin, &key, "update", Value::Object(changed));
            Ok(())
        })?;
        Ok(self.get(&key).expect("the invite exists"))
    }
}

/// Usage limits resolve through the same store that decides the tier.
impl PlanSource for EntitlementStore {
    fn plan_of(&self, username: &str) -> (Tier, Option<Value>) {
        let s = self.standing(username);
        (s.tier, s.overrides)
    }
}

// ---- the plan a person sees ------------------------------------------------------------------

/// What `GET /api/plan`, `/api/me`, `/api/bootstrap` and `/api/usage` tell a client. The client
/// only displays it; it can never choose its own.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub tier: Tier,
    /// `Chalk` or `Chalk Pro`.
    pub label: &'static str,
    /// The invite's status; `null` when the person was never invited.
    pub status: Option<ProStatus>,
    /// The invite is past its expiry.
    pub expired: bool,
    pub invited: bool,
    /// Chalk Pro can only be had by invitation. Always `true`.
    pub invite_only: bool,
    pub is_owner: bool,
    pub features: Vec<Feature>,
    pub expires_at: Option<i64>,
    /// A summary of the limits that apply to this person.
    pub limits: Value,
    /// A sentence the client can show as is.
    pub message: String,
}

const INVITE_ONLY_MESSAGE: &str = "Chalk Pro is invite-only \u{2014} it includes substantially higher usage limits, more capable models and Build Pro.";

fn plan_message(s: &Standing) -> String {
    if s.is_owner {
        return "You're the Chalk owner: Chalk Pro with no usage limits.".into();
    }
    match (s.tier, s.status) {
        (Tier::Pro, _) => match s.expires_at {
            Some(t) => format!(
                "You have Chalk Pro. Your access runs until {}.",
                chrono::DateTime::from_timestamp(t, 0)
                    .map(|d| d.format("%B %-d, %Y").to_string())
                    .unwrap_or_default()
            ),
            None => "You have Chalk Pro.".into(),
        },
        (_, Some(ProStatus::Suspended)) => "Your Chalk Pro access is suspended for now. Ask the Chalk owner to reinstate it.".into(),
        (_, Some(ProStatus::Revoked)) => format!("Your Chalk Pro access has ended. {INVITE_ONLY_MESSAGE}"),
        (_, Some(ProStatus::Active)) if s.expired => format!("Your Chalk Pro invitation has expired. {INVITE_ONLY_MESSAGE}"),
        _ => INVITE_ONLY_MESSAGE.into(),
    }
}

/// The limits a person is held to, without server internals and without quotas their plan does
/// not include.
fn limits_summary(st: &AppState, username: &str, tier: Tier) -> Value {
    let limits = st.usage.limits_for(username);
    let mut daily = serde_json::to_value(&limits.daily).unwrap_or(Value::Null);
    let mut monthly = serde_json::to_value(&limits.monthly).unwrap_or(Value::Null);
    for m in Metric::ALL {
        if m.feature().is_some_and(|f| !tier.allows(f)) {
            for section in [&mut daily, &mut monthly] {
                if let Some(o) = section.as_object_mut() {
                    o.remove(m.id());
                }
            }
        }
    }
    json!({
        "unlimited": limits.is_unlimited(username),
        "daily": daily,
        "monthly": monthly,
        "caps": limits.caps,
    })
}

/// The one answer to "which plan is this person on?".
pub fn plan_for(st: &AppState, username: &str) -> Plan {
    let s = st.entitlements.standing(username);
    Plan {
        tier: s.tier,
        label: s.tier.label(),
        status: s.status,
        expired: s.expired,
        invited: s.invited,
        invite_only: true,
        is_owner: s.is_owner,
        features: s.tier.features(),
        expires_at: s.expires_at,
        limits: limits_summary(st, username, s.tier),
        message: plan_message(&s),
    }
}

// ---- guards ----------------------------------------------------------------------------------

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "error": message, "code": code }))).into_response()
}

fn unauthorized() -> Response {
    err(StatusCode::UNAUTHORIZED, "unauthorized", "Please log in.")
}

/// The signed-in person, or the `401` to answer with.
pub fn require_user(st: &AppState, headers: &HeaderMap) -> Result<User, Response> {
    auth::current_user(st, headers).map(|(_, user)| user).ok_or_else(unauthorized)
}

/// The owner, or `401` (signed out) / `403 owner_only` (anyone else).
pub fn require_owner(st: &AppState, headers: &HeaderMap) -> Result<User, Response> {
    let user = require_user(st, headers)?;
    if is_owner(&user.username) {
        Ok(user)
    } else {
        Err(err(StatusCode::FORBIDDEN, "owner_only", "Only the Chalk owner can do that."))
    }
}

/// Guards a handler that needs a plan feature. Returns the signed-in person and their plan, or
/// the response to send: `401` when signed out, `403 {code: "pro_required"}` when the plan does
/// not include the feature (Chalk Pro is invite-only), or `403 {code: "pro_suspended"}` when the
/// person's access is paused. The decision comes only from the entitlement store: nothing in the
/// request, such as a header, query or body field, can influence it.
#[allow(dead_code)] // the guard for Build Pro's endpoints, which arrive in a later change
pub fn require_feature(st: &AppState, headers: &HeaderMap, feature: Feature) -> Result<(User, Plan), Response> {
    let user = require_user(st, headers)?;
    let plan = plan_for(st, &user.username);
    if plan.tier.allows(feature) {
        return Ok((user, plan));
    }
    let (code, message) = match plan.status {
        Some(ProStatus::Suspended) => (
            "pro_suspended",
            format!(
                "{} is unavailable because your Chalk Pro access is suspended. Ask the Chalk owner to reinstate it.",
                feature.label()
            ),
        ),
        _ => (
            "pro_required",
            if plan.invited {
                format!("{} is part of Chalk Pro. {}", feature.label(), plan.message)
            } else {
                format!("{} is part of Chalk Pro, which is invite-only.", feature.label())
            },
        ),
    };
    Err((
        StatusCode::FORBIDDEN,
        Json(json!({
            "error": message,
            "code": code,
            "feature": feature.id(),
            "inviteOnly": true,
            "plan": { "tier": plan.tier, "label": plan.label, "status": plan.status },
        })),
    )
        .into_response())
}

// ---- HTTP ------------------------------------------------------------------------------------

/// `GET /api/plan` and the owner-only admin API under `/api/admin/pro`. Merged into the main
/// router with one line.
pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/plan", get(plan_get))
        .route("/api/admin/pro", get(admin_list))
        .route("/api/admin/pro/invite", post(admin_invite).patch(patch_named_invite))
        .route("/api/admin/pro/audit", get(admin_audit).patch(patch_named_audit))
        .route("/api/admin/pro/{username}", patch(admin_patch))
        .route("/api/admin/pro/{username}/suspend", post(admin_suspend))
        .route("/api/admin/pro/{username}/reinstate", post(admin_reinstate))
        .route("/api/admin/pro/{username}/revoke", post(admin_revoke))
        .route("/api/admin/pro/{username}/usage", get(admin_usage))
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().expect("static header"));
    resp
}

async fn plan_get(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    match require_user(&st, &headers) {
        Ok(user) => no_store(Json(plan_for(&st, &user.username)).into_response()),
        Err(r) => r,
    }
}

/// Validates a username from a path or body with the same rules as accounts.
fn valid_username(raw: &str) -> Result<String, Response> {
    auth::clean_username(raw)
        .map(|(key, _)| key)
        .map_err(|m| err(StatusCode::BAD_REQUEST, "bad_username", m))
}

fn row_json(st: &AppState, row: &InviteRow, with_usage: bool) -> Value {
    let mut v = serde_json::to_value(row).unwrap_or(Value::Null);
    let account = st.store.user(&row.username).filter(|u| u.vortice_sub.is_some());
    if let Some(o) = v.as_object_mut() {
        o.insert("signedUp".into(), json!(account.is_some()));
        if let Some(a) = &account {
            o.insert("displayName".into(), json!(a.display_name));
        }
        if with_usage {
            o.insert("usage".into(), st.usage.snapshot(&row.username));
        }
    }
    v
}

async fn admin_list(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(r) = require_owner(&st, &headers) {
        return r;
    }
    let rows: Vec<Value> = st.entitlements.list().iter().map(|r| row_json(&st, r, true)).collect();
    no_store(Json(json!({ "invites": rows, "count": rows.len(), "serverNow": now() })).into_response())
}

/// A JSON object body, or `{}` when it is empty.
fn json_body(body: &Bytes) -> Result<serde_json::Map<String, Value>, Response> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(serde_json::Map::new());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(o)) => Ok(o),
        _ => Err(err(StatusCode::BAD_REQUEST, "bad_request", "Send a JSON object.")),
    }
}

fn optional_text(body: &serde_json::Map<String, Value>, key: &str) -> Result<Option<String>, Response> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(err(StatusCode::BAD_REQUEST, "bad_request", &format!("`{key}` must be text."))),
    }
}

/// `Absent`, `Null` (clear) or a whole number of seconds.
fn expiry_field(body: &serde_json::Map<String, Value>) -> Result<Option<Option<i64>>, Response> {
    match body.get("expiresAt") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(v) => v
            .as_i64()
            .map(|t| Some(Some(t)))
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, "bad_request", "`expiresAt` must be a Unix time in seconds, or null.")),
    }
}

async fn admin_invite(State(st): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    let admin = match require_owner(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let username = match body.get("username").and_then(Value::as_str).map(valid_username) {
        Some(Ok(u)) => u,
        Some(Err(r)) => return r,
        None => return err(StatusCode::BAD_REQUEST, "bad_username", "Send the username to invite."),
    };
    let (note, expires) = match (optional_text(&body, "note"), expiry_field(&body)) {
        (Ok(n), Ok(e)) => (n.unwrap_or_default(), e.flatten()),
        (Err(r), _) | (_, Err(r)) => return r,
    };
    match st
        .entitlements
        .invite(&admin.username, &username, &note, expires, body.get("overrides").cloned())
    {
        Ok((row, created)) => (
            if created { StatusCode::CREATED } else { StatusCode::OK },
            Json(json!({ "ok": true, "created": created, "invite": row_json(&st, &row, false) })),
        )
            .into_response(),
        Err(e) => e.into_response(),
    }
}

async fn state_change(
    st: Arc<AppState>,
    headers: HeaderMap,
    raw_username: String,
    body: Bytes,
    change: fn(&EntitlementStore, &str, &str, &str) -> Result<InviteRow, AdminError>,
) -> Response {
    let admin = match require_owner(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let username = match valid_username(&raw_username) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let reason = match json_body(&body).and_then(|b| optional_text(&b, "note").map(|n| n.unwrap_or_default())) {
        Ok(r) => r,
        Err(r) => return r,
    };
    match change(&st.entitlements, &admin.username, &username, &reason) {
        Ok(row) => Json(json!({ "ok": true, "invite": row_json(&st, &row, false) })).into_response(),
        Err(e) => e.into_response(),
    }
}

async fn admin_suspend(State(st): State<Arc<AppState>>, headers: HeaderMap, AxumPath(u): AxumPath<String>, body: Bytes) -> Response {
    state_change(st, headers, u, body, EntitlementStore::suspend).await
}

async fn admin_reinstate(State(st): State<Arc<AppState>>, headers: HeaderMap, AxumPath(u): AxumPath<String>, body: Bytes) -> Response {
    state_change(st, headers, u, body, EntitlementStore::reinstate).await
}

async fn admin_revoke(State(st): State<Arc<AppState>>, headers: HeaderMap, AxumPath(u): AxumPath<String>, body: Bytes) -> Response {
    state_change(st, headers, u, body, EntitlementStore::revoke).await
}

async fn admin_patch(State(st): State<Arc<AppState>>, headers: HeaderMap, AxumPath(u): AxumPath<String>, body: Bytes) -> Response {
    patch_invite(st, headers, u, body).await
}

// `invite` and `audit` are also valid usernames, so a PATCH to those two static paths is still a
// PATCH of that person's invite.
async fn patch_named_invite(State(st): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    patch_invite(st, headers, "invite".into(), body).await
}

async fn patch_named_audit(State(st): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    patch_invite(st, headers, "audit".into(), body).await
}

async fn patch_invite(st: Arc<AppState>, headers: HeaderMap, raw_username: String, body: Bytes) -> Response {
    let admin = match require_owner(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let username = match valid_username(&raw_username) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = match json_body(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let patch = InvitePatch {
        note: match optional_text(&body, "note") {
            Ok(n) => n,
            Err(r) => return r,
        },
        expires_at: match expiry_field(&body) {
            Ok(e) => e,
            Err(r) => return r,
        },
        overrides: body.get("overrides").cloned().map(|v| (!v.is_null()).then_some(v)),
    };
    match st.entitlements.update(&admin.username, &username, patch) {
        Ok(row) => Json(json!({ "ok": true, "invite": row_json(&st, &row, false) })).into_response(),
        Err(e) => e.into_response(),
    }
}

async fn admin_usage(State(st): State<Arc<AppState>>, headers: HeaderMap, AxumPath(raw): AxumPath<String>) -> Response {
    if let Err(r) = require_owner(&st, &headers) {
        return r;
    }
    let username = match valid_username(&raw) {
        Ok(u) => u,
        Err(r) => return r,
    };
    no_store(
        Json(json!({
            "username": username,
            "signedUp": st.store.user(&username).is_some_and(|u| u.vortice_sub.is_some()),
            "invite": st.entitlements.get(&username).map(|r| row_json(&st, &r, false)),
            "plan": plan_for(&st, &username),
            "usage": st.usage.snapshot(&username),
        }))
        .into_response(),
    )
}

async fn admin_audit(State(st): State<Arc<AppState>>, headers: HeaderMap, RawQuery(query): RawQuery) -> Response {
    if let Err(r) = require_owner(&st, &headers) {
        return r;
    }
    let (mut username, mut limit) = (None, 200usize);
    for pair in query.unwrap_or_default().split('&').filter(|p| !p.is_empty()) {
        match pair.split_once('=') {
            Some(("username", v)) if !v.is_empty() => match valid_username(v) {
                Ok(u) => username = Some(u),
                Err(r) => return r,
            },
            Some(("limit", v)) => limit = v.parse::<usize>().unwrap_or(200).clamp(1, 1000),
            _ => {}
        }
    }
    let entries = st.entitlements.audit(username.as_deref(), limit);
    no_store(Json(json!({ "audit": entries, "count": entries.len() })).into_response())
}

// ---- tests -----------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::path::Path;

    use axum::routing::any;
    use reqwest::Method;

    use super::*;
    use crate::{build::BuildHub, usage::Limits};

    const OWNER: &str = OWNER_USERNAME;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chalk-pro-{tag}-{}", crate::learner::new_id("t")));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn future(secs: i64) -> i64 {
        now() + secs
    }

    // ---- the store ---------------------------------------------------------------------

    #[test]
    fn the_owner_is_implicitly_pro_and_cannot_be_invited() {
        let s = EntitlementStore::in_memory();
        for name in ["trignomtry", "TrigNomtry", " trignomtry "] {
            assert!(is_owner(name));
            let standing = s.standing(name);
            assert_eq!((standing.tier, standing.is_owner), (Tier::Pro, true), "{name}");
            assert!(s.is_active_pro(name));
        }
        assert!(!is_owner("trignomtry2") && !is_owner("") && !is_owner("someone"));
        assert!(matches!(s.invite(OWNER, "trignomtry", "", None, None), Err(AdminError::BadRequest(_))));
        assert!(s.list().is_empty());
        assert!(s.audit(None, 10).is_empty());
    }

    #[test]
    fn tier_is_pro_only_while_an_active_unexpired_invite_exists() {
        let s = EntitlementStore::in_memory();
        assert_eq!(s.tier_of("ada"), Tier::Free);
        assert_eq!(s.standing("ada").status, None);
        let (row, created) = s.invite(OWNER, "Ada", "beta", Some(future(1_000)), None).unwrap();
        assert!(created);
        assert_eq!((row.username.as_str(), row.effective), ("ada", "active"));
        assert_eq!(s.tier_of("ADA"), Tier::Pro);
        assert!(s.is_active_pro("ada"));

        // Suspended: Free immediately, and reinstating restores it.
        s.suspend(OWNER, "ada", "paused").unwrap();
        let standing = s.standing("ada");
        assert_eq!((standing.tier, standing.status), (Tier::Free, Some(ProStatus::Suspended)));
        assert!(!s.is_active_pro("ada"));
        s.reinstate(OWNER, "ada", "").unwrap();
        assert!(s.is_active_pro("ada"));

        // Revoked: Free, and it takes a new invite to come back.
        s.revoke(OWNER, "ada", "").unwrap();
        assert_eq!(s.standing("ada").status, Some(ProStatus::Revoked));
        assert!(!s.is_active_pro("ada"));
        assert!(matches!(s.reinstate(OWNER, "ada", ""), Err(AdminError::Conflict(_))));
        let (_, created) = s.invite(OWNER, "ada", "again", None, None).unwrap();
        assert!(!created, "the same entry is invited again, history intact");
        assert!(s.is_active_pro("ada"));
        assert_eq!(s.get("ada").unwrap().invite.history.len(), 5);

        // Expired: Free once the expiry passes, whatever the status says.
        s.update(OWNER, "ada", InvitePatch { expires_at: Some(Some(future(60))), ..Default::default() }).unwrap();
        assert!(s.standing_at("ada", future(30)).tier == Tier::Pro);
        let late = s.standing_at("ada", future(61));
        assert_eq!((late.tier, late.expired, late.status), (Tier::Free, true, Some(ProStatus::Active)));
        assert_eq!(s.get("ada").unwrap().effective, "active", "the wall clock has not moved");
        // An expired invite can be renewed with a fresh invite, without a revoke first.
        // (Simulated by editing the stored expiry into the past, as time passing would.)
        {
            let mut inner = s.lock();
            inner.file.invites.get_mut("ada").unwrap().expires_at = Some(now() - 5);
        }
        assert_eq!(s.tier_of("ada"), Tier::Free);
        assert_eq!(s.get("ada").unwrap().effective, "expired");
        let (_, created) = s.invite(OWNER, "ada", "renewed", Some(future(3_600)), None).unwrap();
        assert!(!created);
        assert_eq!(s.tier_of("ada"), Tier::Pro);
        // Only the invite itself grants Pro; other people are untouched.
        assert_eq!(s.tier_of("bob"), Tier::Free);
    }

    #[test]
    fn admin_actions_are_validated_and_failures_change_nothing() {
        let s = EntitlementStore::in_memory();
        s.invite(OWNER, "ada", "", None, None).unwrap();
        let audit_len = s.audit(None, 100).len();
        assert!(matches!(s.invite(OWNER, "ada", "", None, None), Err(AdminError::Conflict(_))));
        assert!(matches!(s.reinstate(OWNER, "ada", ""), Err(AdminError::Conflict(_))), "active, not suspended");
        assert!(matches!(s.suspend(OWNER, "ghost", ""), Err(AdminError::NotFound)));
        assert!(matches!(s.revoke(OWNER, "ghost", ""), Err(AdminError::NotFound)));
        assert!(matches!(s.invite(OWNER, "bob", "", Some(now() - 1), None), Err(AdminError::BadRequest(_))));
        assert!(matches!(s.invite(OWNER, "bob", &"x".repeat(501), None, None), Err(AdminError::BadRequest(_))));
        assert!(matches!(
            s.invite(OWNER, "bob", "", None, Some(json!({ "daily": { "nope": 1 } }))),
            Err(AdminError::BadRequest(_))
        ));
        assert!(matches!(s.update(OWNER, "ada", InvitePatch::default()), Err(AdminError::BadRequest(_))));
        s.suspend(OWNER, "ada", "").unwrap();
        assert!(matches!(s.suspend(OWNER, "ada", ""), Err(AdminError::Conflict(_))), "already suspended");
        assert!(matches!(s.invite(OWNER, "ada", "", None, None), Err(AdminError::Conflict(_))));
        s.revoke(OWNER, "ada", "").unwrap();
        assert!(matches!(s.update(OWNER, "ada", InvitePatch { note: Some("n".into()), ..Default::default() }), Err(AdminError::Conflict(_))));
        assert!(s.get("bob").is_none(), "nothing was created by the refused invites");
        // Only the two successful actions after the first invite were logged.
        assert_eq!(s.audit(None, 100).len(), audit_len + 2);
    }

    #[test]
    fn every_admin_action_is_audited_in_order_and_survives_a_restart() {
        let dir = temp_dir("audit");
        let path = dir.join("entitlements.json");
        {
            let s = EntitlementStore::open(&path).unwrap();
            // A new file is written straight away, private to the account running Chalk.
            assert!(path.exists());
            s.invite(OWNER, "ada", "first", Some(future(86_400)), Some(json!({ "daily": { "chatMessages": 50 } }))).unwrap();
            s.invite(OWNER, "bob", "", None, None).unwrap();
            s.suspend(OWNER, "ada", "testing").unwrap();
            s.reinstate(OWNER, "ada", "").unwrap();
            s.update(OWNER, "bob", InvitePatch { note: Some("updated".into()), overrides: Some(Some(json!({ "caps": { "buildApps": 9 } }))), ..Default::default() }).unwrap();
            s.revoke(OWNER, "bob", "left").unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Restart: everything is still there.
        let s = EntitlementStore::open(&path).unwrap();
        assert_eq!(s.tier_of("ada"), Tier::Pro);
        assert_eq!(s.tier_of("bob"), Tier::Free);
        let actions: Vec<(String, String)> = s
            .audit(None, 100)
            .into_iter()
            .rev()
            .map(|a| (a.username, a.event.action))
            .collect();
        let expect = [("ada", "invite"), ("bob", "invite"), ("ada", "suspend"), ("ada", "reinstate"), ("bob", "update"), ("bob", "revoke")];
        assert_eq!(actions, expect.iter().map(|(u, a)| (u.to_string(), a.to_string())).collect::<Vec<_>>());
        let log = s.audit(None, 100);
        assert!(log.iter().all(|a| a.event.by == OWNER && a.event.at > 0));
        let seqs: Vec<u64> = log.iter().rev().map(|a| a.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6], "sequence numbers are gapless and ordered");
        assert_eq!(s.audit(Some("ADA"), 100).len(), 3, "audit can be filtered by username");
        assert_eq!(s.audit(None, 2).len(), 2);
        let bob = s.get("bob").unwrap().invite;
        assert_eq!(bob.note, "updated");
        assert_eq!(bob.history.iter().map(|e| e.action.as_str()).collect::<Vec<_>>(), ["invite", "update", "revoke"]);
        assert_eq!(bob.history[2].detail["reason"], "left");
        assert!(bob.revoked_at.is_some() && bob.suspended_at.is_none());
        assert_eq!(s.get("ada").unwrap().invite.overrides, Some(json!({ "daily": { "chatMessages": 50 } })));
        // The persisted file has the documented shape.
        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["version"], 1);
        for key in ["tier", "status", "invitedBy", "invitedAt", "note", "expiresAt", "suspendedAt", "overrides", "history"] {
            assert!(raw["invites"]["ada"].get(key).is_some(), "{key} missing");
        }
        assert_eq!(raw["audit"][0]["username"], "ada");
        assert_eq!(raw["audit"][0]["action"], "invite");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hand_edits_are_hot_reloaded_and_a_bad_edit_keeps_the_previous_invites() {
        let dir = temp_dir("hot");
        let path = dir.join("e.json");
        let s = EntitlementStore::open(&path).unwrap();
        s.invite(OWNER, "ada", "", None, None).unwrap();
        assert_eq!(s.tier_of("ada"), Tier::Pro);
        // The owner edits the file by hand (names in any case) to add an invite and drop another.
        let edited = json!({
            "version": 1,
            "invites": { "Bob": {
                "tier": "pro", "status": "active", "invitedBy": "trignomtry", "invitedAt": 1,
                "note": "", "expiresAt": null, "suspendedAt": null, "revokedAt": null,
                "overrides": null, "history": []
            } },
            "audit": []
        });
        fs::write(&path, edited.to_string()).unwrap();
        s.invalidate();
        assert_eq!(s.tier_of("bob"), Tier::Pro);
        assert_eq!(s.tier_of("ada"), Tier::Free);
        // A broken or invalid edit is ignored; the last good state stays in force.
        fs::write(&path, "{ nope").unwrap();
        s.invalidate();
        assert_eq!(s.tier_of("bob"), Tier::Pro);
        let bad_override = edited.to_string().replace("\"overrides\":null", "\"overrides\":{\"daily\":{\"nope\":1}}");
        fs::write(&path, bad_override).unwrap();
        s.invalidate();
        assert_eq!(s.tier_of("bob"), Tier::Pro);
        // At start-up, though, a file that is not valid is an error rather than "no invites".
        assert!(EntitlementStore::open(&path).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_save_rolls_the_change_back() {
        let dir = temp_dir("rollback");
        let path = dir.join("e.json");
        let s = EntitlementStore::open(&path).unwrap();
        s.invite(OWNER, "ada", "", None, None).unwrap();
        // Make saving impossible: a directory where the file should be.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(matches!(s.suspend(OWNER, "ada", ""), Err(AdminError::Io(_))));
        assert!(s.is_active_pro("ada"), "the suspension was not applied because it could not be recorded");
        assert_eq!(s.audit(None, 10).len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- over HTTP ---------------------------------------------------------------------

    struct Harness {
        st: Arc<AppState>,
        base: String,
        http: reqwest::Client,
        dir: PathBuf,
    }

    /// `any` handler that guards Build Pro with the real `require_feature`. Nothing about the
    /// request, other than the session, is read.
    async fn probe_build_pro(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
        match require_feature(&st, &headers, Feature::BuildPro) {
            Ok((user, plan)) => Json(json!({ "ok": true, "user": user.username, "tier": plan.tier })).into_response(),
            Err(r) => r,
        }
    }

    /// The same counting a chat message goes through, with the real 429 response.
    async fn probe_chat(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
        let user = match require_user(&st, &headers) {
            Ok(u) => u,
            Err(r) => return r,
        };
        match st.usage.consume(&user.username, Metric::ChatMessages, 1) {
            Ok(()) => Json(json!({ "ok": true })).into_response(),
            Err(hit) => crate::limit_response(&hit),
        }
    }

    async fn harness(limits: Limits) -> Harness {
        let dir = temp_dir("http");
        let st = crate::build::test_state(&dir, BuildHub::for_tests(&dir), limits);
        let app = Router::new()
            .route("/probe/build-pro", any(probe_build_pro))
            .route("/probe/chat", any(probe_chat))
            .route("/api/usage", get(crate::usage_get))
            .route("/api/me", get(crate::me))
            .route("/api/models/select", post(crate::models_select))
            .route("/api/models/provider", post(crate::models_provider))
            .route("/api/models/install", post(crate::models_install))
            .merge(routes())
            .with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app.into_make_service()).await.unwrap();
        });
        Harness {
            st,
            base: format!("http://{addr}"),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            dir,
        }
    }

    impl Harness {
        /// Creates an account and a session, as a Vortice sign-in would, and returns its token.
        fn sign_in(&self, username: &str) -> String {
            self.st
                .store
                .link_vortice_user(&format!("sub-{username}"), username, username)
                .unwrap_or_else(|_| panic!("account {username}"));
            self.st.store.start_session(username).unwrap()
        }

        async fn call(&self, method: Method, path: &str, token: Option<&str>, body: Option<Value>) -> (u16, Value) {
            self.call_with(method, path, token, body, &[]).await
        }

        async fn call_with(
            &self,
            method: Method,
            path: &str,
            token: Option<&str>,
            body: Option<Value>,
            headers: &[(&str, &str)],
        ) -> (u16, Value) {
            let mut req = self.http.request(method, format!("{}{path}", self.base));
            if let Some(t) = token {
                req = req.bearer_auth(t);
            }
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            if let Some(b) = body {
                req = req.json(&b);
            }
            let resp = req.send().await.unwrap();
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap();
            (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    /// Every admin request there is, as (method, path, body).
    fn admin_requests() -> Vec<(Method, &'static str, Option<Value>)> {
        vec![
            (Method::GET, "/api/admin/pro", None),
            (Method::POST, "/api/admin/pro/invite", Some(json!({ "username": "mallory", "note": "let me in" }))),
            (Method::GET, "/api/admin/pro/audit", None),
            (Method::PATCH, "/api/admin/pro/pat", Some(json!({ "note": "x", "overrides": { "daily": { "chatMessages": 999999 } } }))),
            (Method::POST, "/api/admin/pro/pat/suspend", None),
            (Method::POST, "/api/admin/pro/pat/reinstate", None),
            (Method::POST, "/api/admin/pro/pat/revoke", None),
            (Method::GET, "/api/admin/pro/pat/usage", None),
            (Method::PATCH, "/api/admin/pro/invite", Some(json!({ "note": "x" }))),
            (Method::PATCH, "/api/admin/pro/audit", Some(json!({ "note": "x" }))),
        ]
    }

    #[tokio::test]
    async fn non_owners_cannot_call_any_admin_endpoint() {
        let h = harness(Limits::default()).await;
        let (owner, ada, pat) = (h.sign_in(OWNER), h.sign_in("ada"), h.sign_in("pat"));
        // Pro is not admin: pat has an invite, and still may not touch any of this.
        let (status, _) = h.call(Method::POST, "/api/admin/pro/invite", Some(&owner), Some(json!({ "username": "pat" }))).await;
        assert_eq!(status, 201);
        let log_before = h.st.entitlements.audit(None, 100).len();

        for (method, path, body) in admin_requests() {
            let (status, _) = h.call(method.clone(), path, None, body.clone()).await;
            assert_eq!(status, 401, "signed out: {method} {path}");
            for (who, token) in [("free", &ada), ("pro", &pat)] {
                let (status, resp) = h.call(method.clone(), path, Some(token), body.clone()).await;
                assert_eq!(status, 403, "{who} user: {method} {path}");
                assert_eq!(resp["code"], "owner_only");
            }
        }
        // Nothing happened: no new invite, no new audit entry, pat is still Pro and ada is not.
        assert_eq!(h.st.entitlements.audit(None, 100).len(), log_before);
        assert!(h.st.entitlements.get("mallory").is_none());
        assert_eq!(h.st.entitlements.tier_of("pat"), Tier::Pro);
        assert_eq!(h.st.entitlements.tier_of("ada"), Tier::Free);
        // The refusal reveals nothing about who exists: an invited, an unknown and an invalid
        // username all get the same answer.
        let (a, b) = (
            h.call(Method::POST, "/api/admin/pro/pat/suspend", Some(&ada), None).await,
            h.call(Method::POST, "/api/admin/pro/ghost/suspend", Some(&ada), None).await,
        );
        let c = h.call(Method::POST, "/api/admin/pro/..%2Fetc/suspend", Some(&ada), None).await;
        assert_eq!(a, b);
        assert_eq!(a.0, c.0);
        // Impersonation does not work either: the owner's name in a header or the body is nothing.
        let (status, _) = h
            .call_with(Method::GET, "/api/admin/pro", Some(&ada), None, &[("x-user", OWNER), ("x-chalk-owner", "1"), ("x-forwarded-user", OWNER)])
            .await;
        assert_eq!(status, 403);
        let (status, _) = h
            .call(Method::POST, "/api/admin/pro/invite", Some(&ada), Some(json!({ "username": "ada", "invitedBy": OWNER, "isOwner": true })))
            .await;
        assert_eq!(status, 403);
        assert_eq!(h.st.entitlements.tier_of("ada"), Tier::Free);
    }

    #[tokio::test]
    async fn the_owner_manages_invites_and_each_change_is_audited_and_immediate() {
        let h = harness(Limits::default()).await;
        let (owner, pat) = (h.sign_in(OWNER), h.sign_in("pat"));
        // Before any invite pat is on Chalk (Free) and the Build Pro guard says so.
        let (_, body) = h.call(Method::GET, "/api/plan", Some(&pat), None).await;
        assert_eq!((body["tier"].as_str(), body["label"].as_str()), (Some("free"), Some("Chalk")));
        let (status, body) = h.call(Method::GET, "/probe/build-pro", Some(&pat), None).await;
        assert_eq!((status, body["code"].as_str()), (403, Some("pro_required")));

        // Invite.
        let (status, body) = h
            .call(
                Method::POST,
                "/api/admin/pro/invite",
                Some(&owner),
                Some(json!({ "username": "Pat", "note": "friend", "overrides": { "daily": { "chatMessages": 33 } } })),
            )
            .await;
        assert_eq!(status, 201, "{body}");
        assert_eq!(body["invite"]["username"], "pat");
        assert_eq!(body["invite"]["signedUp"], true);
        assert_eq!(body["invite"]["invitedBy"], OWNER);
        let (_, body) = h.call(Method::GET, "/api/plan", Some(&pat), None).await;
        assert_eq!((body["tier"].as_str(), body["label"].as_str(), body["status"].as_str()), (Some("pro"), Some("Chalk Pro"), Some("active")));
        assert_eq!(body["inviteOnly"], true);
        assert_eq!(body["limits"]["daily"]["chatMessages"], 33, "the per-person override shows in the plan");
        let (status, body) = h.call(Method::GET, "/probe/build-pro", Some(&pat), None).await;
        assert_eq!((status, body["user"].as_str()), (200, Some("pat")));
        // A second invite for an active invitee is a conflict.
        let (status, _) = h.call(Method::POST, "/api/admin/pro/invite", Some(&owner), Some(json!({ "username": "pat" }))).await;
        assert_eq!(status, 409);

        // Suspend: effective on the very next call, and the work-in-progress poll sees it.
        assert!(h.st.entitlements.is_active_pro("pat"));
        let (status, body) = h.call(Method::POST, "/api/admin/pro/pat/suspend", Some(&owner), Some(json!({ "note": "billing review" }))).await;
        assert_eq!((status, body["invite"]["effective"].as_str()), (200, Some("suspended")));
        assert!(!h.st.entitlements.is_active_pro("pat"));
        let (status, body) = h.call(Method::GET, "/probe/build-pro", Some(&pat), None).await;
        assert_eq!((status, body["code"].as_str()), (403, Some("pro_suspended")));
        assert!(body["error"].as_str().unwrap().contains("suspended"));
        let (_, body) = h.call(Method::GET, "/api/plan", Some(&pat), None).await;
        assert_eq!((body["tier"].as_str(), body["status"].as_str()), (Some("free"), Some("suspended")));
        assert!(body["message"].as_str().unwrap().contains("suspended"));
        // Suspended people are on the base limits (the override went with the Pro tier).
        assert_eq!(body["limits"]["daily"]["chatMessages"], 400);

        // Reinstate.
        let (status, _) = h.call(Method::POST, "/api/admin/pro/pat/reinstate", Some(&owner), None).await;
        assert_eq!(status, 200);
        let (status, _) = h.call(Method::GET, "/probe/build-pro", Some(&pat), None).await;
        assert_eq!(status, 200);

        // Update: new override and an expiry.
        let (status, _) = h
            .call(
                Method::PATCH,
                "/api/admin/pro/pat",
                Some(&owner),
                Some(json!({ "note": "family", "expiresAt": future(86_400), "overrides": { "daily": { "chatMessages": 44 } } })),
            )
            .await;
        assert_eq!(status, 200);
        let (_, body) = h.call(Method::GET, "/api/plan", Some(&pat), None).await;
        assert_eq!(body["limits"]["daily"]["chatMessages"], 44);
        assert!(body["expiresAt"].as_i64().unwrap() > now());
        assert!(body["message"].as_str().unwrap().contains("runs until"));
        // ... and clearing them with null.
        let (status, _) = h.call(Method::PATCH, "/api/admin/pro/pat", Some(&owner), Some(json!({ "expiresAt": null, "overrides": null }))).await;
        assert_eq!(status, 200);
        let (_, body) = h.call(Method::GET, "/api/plan", Some(&pat), None).await;
        assert_eq!(body["limits"]["daily"]["chatMessages"], 2_000);
        assert!(body["expiresAt"].is_null());

        // Revoke: Free again, with the `pro_required` wording, and the audit log has it all.
        let (status, _) = h.call(Method::POST, "/api/admin/pro/pat/revoke", Some(&owner), Some(json!({ "note": "bye" }))).await;
        assert_eq!(status, 200);
        let (status, body) = h.call(Method::GET, "/probe/build-pro", Some(&pat), None).await;
        assert_eq!((status, body["code"].as_str()), (403, Some("pro_required")));
        assert!(body["error"].as_str().unwrap().contains("invite-only"));
        let (status, _) = h.call(Method::POST, "/api/admin/pro/pat/reinstate", Some(&owner), None).await;
        assert_eq!(status, 409, "a revoked invite cannot be reinstated");
        let (status, body) = h.call(Method::POST, "/api/admin/pro/invite", Some(&owner), Some(json!({ "username": "pat" }))).await;
        assert_eq!((status, body["created"].as_bool()), (200, Some(false)), "inviting again after a revoke");

        let (status, body) = h.call(Method::GET, "/api/admin/pro/audit", Some(&owner), None).await;
        assert_eq!(status, 200);
        let actions: Vec<&str> = body["audit"].as_array().unwrap().iter().rev().map(|a| a["action"].as_str().unwrap()).collect();
        assert_eq!(actions, ["invite", "suspend", "reinstate", "update", "update", "revoke", "reinvite"]);
        assert!(body["audit"].as_array().unwrap().iter().all(|a| a["by"] == OWNER && a["username"] == "pat"));
        let (_, body) = h.call(Method::GET, "/api/admin/pro/audit?username=nobody&limit=5", Some(&owner), None).await;
        assert_eq!(body["count"], 0);
        let (_, body) = h.call(Method::GET, "/api/admin/pro/audit?limit=3", Some(&owner), None).await;
        assert_eq!(body["count"], 3);

        // The owner's monitoring views: all invites with live usage, and one person's usage.
        h.st.usage.consume("pat", Metric::ChatMessages, 4).unwrap();
        let (status, body) = h.call(Method::GET, "/api/admin/pro", Some(&owner), None).await;
        assert_eq!((status, body["count"].as_u64()), (200, Some(1)));
        let row = &body["invites"][0];
        assert_eq!((row["username"].as_str(), row["effective"].as_str(), row["currentTier"].as_str()), (Some("pat"), Some("active"), Some("pro")));
        let chat = row["usage"]["meters"].as_array().unwrap().iter().find(|m| m["id"] == "chatMessages").unwrap();
        assert_eq!((chat["used"].as_u64(), chat["limit"].as_u64()), (Some(4), Some(2_000)));
        let (status, body) = h.call(Method::GET, "/api/admin/pro/pat/usage", Some(&owner), None).await;
        assert_eq!(status, 200);
        assert_eq!((body["plan"]["tier"].as_str(), body["usage"]["tier"].as_str()), (Some("pro"), Some("pro")));
        // An invite for someone who has not signed up yet is listed as such.
        let (status, body) = h.call(Method::POST, "/api/admin/pro/invite", Some(&owner), Some(json!({ "username": "later_ada" }))).await;
        assert_eq!((status, body["invite"]["signedUp"].as_bool()), (201, Some(false)));

        // Bad requests.
        for (path, body) in [
            ("/api/admin/pro/invite", json!({ "username": "../etc" })),
            ("/api/admin/pro/invite", json!({ "username": "ab" })),
            ("/api/admin/pro/invite", json!({ "username": "9lives" })),
            ("/api/admin/pro/invite", json!({})),
            ("/api/admin/pro/invite", json!({ "username": "ok_name", "expiresAt": 5 })),
            ("/api/admin/pro/invite", json!({ "username": "ok_name", "overrides": { "daily": { "chatMessages": -1 } } })),
            ("/api/admin/pro/invite", json!({ "username": OWNER })),
        ] {
            let (status, _) = h.call(Method::POST, path, Some(&owner), Some(body.clone())).await;
            assert_eq!(status, 400, "{body}");
        }
        let (status, _) = h.call(Method::POST, "/api/admin/pro/ghost/suspend", Some(&owner), None).await;
        assert_eq!(status, 404);
        // `audit` and `invite` are also valid usernames: PATCHing them is a PATCH of that person.
        let (status, _) = h.call(Method::PATCH, "/api/admin/pro/audit", Some(&owner), Some(json!({ "note": "x" }))).await;
        assert_eq!(status, 404);
        assert!(h.st.entitlements.get("mallory").is_none());
    }

    #[tokio::test]
    async fn a_free_user_cannot_reach_a_pro_feature_by_sending_pro_headers_or_fields() {
        let h = harness(Limits::default()).await;
        let (owner, ada, pat) = (h.sign_in(OWNER), h.sign_in("ada"), h.sign_in("pat"));
        h.call(Method::POST, "/api/admin/pro/invite", Some(&owner), Some(json!({ "username": "pat" }))).await;

        // Signed out: 401 and nothing else.
        let (status, _) = h.call(Method::GET, "/probe/build-pro", None, None).await;
        assert_eq!(status, 401);

        // Everything a client could plausibly send to claim Pro or the owner's identity.
        let spoofs: &[(&str, &str)] = &[
            ("x-chalk-tier", "pro"),
            ("x-chalk-plan", "pro"),
            ("x-tier", "pro"),
            ("x-plan", "Chalk Pro"),
            ("x-pro", "1"),
            ("x-chalk-owner", "true"),
            ("x-user", OWNER),
            ("x-username", OWNER),
            ("x-forwarded-user", OWNER),
            ("x-authenticated-user", OWNER),
            ("x-feature", "buildPro"),
            ("x-entitlements", "buildPro,advancedModels"),
        ];
        let (status, body) = h.call_with(Method::GET, "/probe/build-pro", Some(&ada), None, spoofs).await;
        assert_eq!(status, 403, "{body}");
        assert_eq!(body["code"], "pro_required");
        assert_eq!(body["feature"], "buildPro");
        assert_eq!(body["inviteOnly"], true);
        assert!(body["error"].as_str().unwrap().contains("invite-only"));
        // ... as query parameters ...
        let (status, body) = h
            .call(Method::GET, "/probe/build-pro?tier=pro&plan=pro&user=trignomtry&username=trignomtry&isOwner=true&feature=buildPro", Some(&ada), None)
            .await;
        assert_eq!((status, body["code"].as_str()), (403, Some("pro_required")));
        // ... and as body fields, with any method.
        for method in [Method::POST, Method::PUT, Method::PATCH] {
            let (status, body) = h
                .call_with(
                    method.clone(),
                    "/probe/build-pro",
                    Some(&ada),
                    Some(json!({ "tier": "pro", "plan": { "tier": "pro" }, "isOwner": true, "username": OWNER, "features": ["buildPro"] })),
                    spoofs,
                )
                .await;
            assert_eq!((status, body["code"].as_str()), (403, Some("pro_required")), "{method}");
        }
        // The owner's name in a cookie is not a session either.
        let (status, _) = h.call_with(Method::GET, "/probe/build-pro", None, None, &[("cookie", "chalk_session=trignomtry")]).await;
        assert_eq!(status, 401);
        // The same guard lets in a person who really has an invite, and the owner.
        let (status, body) = h.call(Method::GET, "/probe/build-pro", Some(&pat), None).await;
        assert_eq!((status, body["tier"].as_str()), (200, Some("pro")));
        let (status, body) = h.call(Method::GET, "/probe/build-pro", Some(&owner), None).await;
        assert_eq!((status, body["user"].as_str()), (200, Some(OWNER)));
        // A person invited later, who signs up afterwards, is let in by the invite alone.
        h.call(Method::POST, "/api/admin/pro/invite", Some(&owner), Some(json!({ "username": "newcomer" }))).await;
        let newcomer = h.sign_in("newcomer");
        let (status, _) = h.call(Method::GET, "/probe/build-pro", Some(&newcomer), None).await;
        assert_eq!(status, 200);
    }

    #[tokio::test]
    async fn model_mutating_endpoints_reject_everyone_but_the_owner() {
        let h = harness(Limits::default()).await;
        let (owner, ada, pat) = (h.sign_in(OWNER), h.sign_in("ada"), h.sign_in("pat"));
        h.call(Method::POST, "/api/admin/pro/invite", Some(&owner), Some(json!({ "username": "pat" }))).await;
        let before = (h.st.current_model().provider, h.st.current_model().model);
        for (path, body) in [
            ("/api/models/provider", json!({ "provider": "opencode" })),
            ("/api/models/select", json!({ "model": "some-other-model" })),
            ("/api/models/install", json!({ "model": "some-other-model" })),
        ] {
            let (status, _) = h.call(Method::POST, path, None, Some(body.clone())).await;
            assert_eq!(status, 401, "{path}");
            for token in [&ada, &pat] {
                let (status, resp) = h.call(Method::POST, path, Some(token), Some(body.clone())).await;
                assert_eq!((status, resp["code"].as_str()), (403, Some("owner_only")), "{path}");
            }
        }
        // The server-wide model is exactly as it was.
        assert_eq!((h.st.current_model().provider, h.st.current_model().model), before);
        // The owner is let through the guard: these requests are rejected on their content.
        let (status, body) = h.call(Method::POST, "/api/models/provider", Some(&owner), Some(json!({ "provider": "no-such-engine" }))).await;
        assert_eq!(status, 400, "{body}");
        let (status, _) = h.call(Method::POST, "/api/models/select", Some(&owner), Some(json!({ "model": "not a valid name!" }))).await;
        assert_eq!(status, 400);
        let (status, _) = h.call(Method::POST, "/api/models/install", Some(&owner), Some(json!({ "model": "not a valid name!" }))).await;
        assert_eq!(status, 400);
    }

    #[tokio::test]
    async fn plan_usage_and_me_reflect_the_tier() {
        let h = harness(Limits::default()).await;
        let (owner, ada) = (h.sign_in(OWNER), h.sign_in("ada"));
        let ids = |usage: &Value| -> Vec<String> {
            usage["meters"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect()
        };

        // A Free person.
        let (status, plan) = h.call(Method::GET, "/api/plan", Some(&ada), None).await;
        assert_eq!(status, 200);
        assert_eq!((plan["tier"].as_str(), plan["label"].as_str(), plan["inviteOnly"].as_bool()), (Some("free"), Some("Chalk"), Some(true)));
        assert_eq!(plan["features"], json!([]));
        assert_eq!(plan["isOwner"], false);
        assert!(plan["message"].as_str().unwrap().starts_with("Chalk Pro is invite-only"));
        assert_eq!(plan["limits"]["daily"]["chatMessages"], 400);
        assert!(plan["limits"]["daily"].get("buildProTasks").is_none(), "Pro-only quotas are not shown to Free");
        let (_, usage) = h.call(Method::GET, "/api/usage", Some(&ada), None).await;
        assert_eq!((usage["plan"]["tier"].as_str(), usage["tier"].as_str(), usage["label"].as_str()), (Some("free"), Some("free"), Some("Chalk")));
        assert!(ids(&usage).contains(&"memoryOps".to_string()));
        assert!(!ids(&usage).iter().any(|i| i.starts_with("buildPro")));
        let chat = usage["meters"].as_array().unwrap().iter().find(|m| m["id"] == "chatMessages").unwrap();
        assert_eq!(chat["limit"], 400);
        let (_, me) = h.call(Method::GET, "/api/me", Some(&ada), None).await;
        assert_eq!((me["plan"]["tier"].as_str(), me["isOwner"].as_bool()), (Some("free"), Some(false)));
        let (status, _) = h.call(Method::GET, "/api/plan", None, None).await;
        assert_eq!(status, 401);

        // The same person with an invite.
        h.call(Method::POST, "/api/admin/pro/invite", Some(&owner), Some(json!({ "username": "ada" }))).await;
        let (_, plan) = h.call(Method::GET, "/api/plan", Some(&ada), None).await;
        assert_eq!((plan["tier"].as_str(), plan["label"].as_str()), (Some("pro"), Some("Chalk Pro")));
        let features: Vec<&str> = plan["features"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
        assert_eq!(features, ["buildPro", "advancedModels", "higherLimits"]);
        assert_eq!(plan["limits"]["daily"]["chatMessages"], 2_000);
        assert_eq!(plan["limits"]["daily"]["buildProTasks"], 100);
        let (_, usage) = h.call(Method::GET, "/api/usage", Some(&ada), None).await;
        assert_eq!(usage["plan"]["tier"], "pro");
        for id in ["buildProTasks", "buildProMinutes", "buildProCommands", "buildProModelTokens", "buildProModelTokensMonth"] {
            assert!(ids(&usage).contains(&id.to_string()), "{id}");
        }
        let chat = usage["meters"].as_array().unwrap().iter().find(|m| m["id"] == "chatMessages").unwrap();
        assert_eq!(chat["limit"], 2_000);
        let (_, me) = h.call(Method::GET, "/api/me", Some(&ada), None).await;
        assert_eq!((me["plan"]["tier"].as_str(), me["isOwner"].as_bool()), (Some("pro"), Some(false)));

        // The owner.
        let (_, me) = h.call(Method::GET, "/api/me", Some(&owner), None).await;
        assert_eq!((me["isOwner"].as_bool(), me["plan"]["isOwner"].as_bool(), me["plan"]["tier"].as_str()), (Some(true), Some(true), Some("pro")));
        let (_, usage) = h.call(Method::GET, "/api/usage", Some(&owner), None).await;
        assert_eq!(usage["unlimited"], true);
        assert_eq!(usage["plan"]["limits"]["unlimited"], true);
    }

    #[tokio::test]
    async fn pro_exceeds_the_free_cap_and_free_gets_a_429_usage_limit() {
        let mut limits = Limits::default();
        limits.daily.chat_messages = 2;
        let h = harness(limits).await;
        let (owner, ada, pat) = (h.sign_in(OWNER), h.sign_in("ada"), h.sign_in("pat"));
        h.call(Method::POST, "/api/admin/pro/invite", Some(&owner), Some(json!({ "username": "pat" }))).await;
        for _ in 0..2 {
            assert_eq!(h.call(Method::POST, "/probe/chat", Some(&ada), None).await.0, 200);
        }
        let (status, body) = h.call(Method::POST, "/probe/chat", Some(&ada), None).await;
        assert_eq!(status, 429);
        assert_eq!((body["code"].as_str(), body["metric"].as_str(), body["limit"].as_u64()), (Some("usage_limit"), Some("chatMessages"), Some(2)));
        assert!(body["resetsAt"].as_i64().unwrap() > now());
        // Pro goes well past the number that stopped Free.
        for _ in 0..10 {
            assert_eq!(h.call(Method::POST, "/probe/chat", Some(&pat), None).await.0, 200);
        }
        // Cut off, and the very next message is held to the Free limit again.
        h.call(Method::POST, "/api/admin/pro/pat/suspend", Some(&owner), None).await;
        let (status, body) = h.call(Method::POST, "/probe/chat", Some(&pat), None).await;
        assert_eq!((status, body["code"].as_str()), (429, Some("usage_limit")));
        // The owner is never refused.
        for _ in 0..5 {
            assert_eq!(h.call(Method::POST, "/probe/chat", Some(&owner), None).await.0, 200);
        }
    }

    #[test]
    fn a_pro_only_usage_refusal_is_a_403_pro_required() {
        let dir = temp_dir("plain");
        let st = crate::build::test_state(&dir, BuildHub::for_tests(&dir), Limits::default());
        let hit = st.usage.consume("ada", Metric::BuildProTasks, 1).unwrap_err();
        let resp = crate::limit_response(&hit);
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(hit.to_json()["code"], "pro_required");
        let hit = {
            let mut l = Limits::default();
            l.daily.chat_messages = 1;
            let s = usage::UsageStore::in_memory(l);
            s.consume("ada", Metric::ChatMessages, 1).unwrap();
            s.consume("ada", Metric::ChatMessages, 1).unwrap_err()
        };
        assert_eq!(crate::limit_response(&hit).status(), StatusCode::TOO_MANY_REQUESTS);
        let _ = fs::remove_dir_all(Path::new(&dir));
    }
}
