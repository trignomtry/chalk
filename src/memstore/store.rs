//! Segmented JSON storage with a per-user lock.
//!
//! Layout under the learners directory:
//!
//! ```text
//! memstore/<user>/general.json     the main thread's entries
//! memstore/<user>/th_<id>.json     one segment per sub-thread
//! memstore/<user>/shared.json      entries available to every thread
//! memstore/<user>/index.json       derived, rebuildable compact index
//! memstore/<user>/migration.json   manifest of imported legacy files
//! memstore/<user>/tombstones.json  hashes of facts the person deleted
//! ```
//!
//! Every read and every read-modify-write goes through [`MemStore::txn`], which holds one
//! mutex per user for its whole duration, so concurrent appends cannot lose each other (the
//! legacy `memory.md` writes were not under any lock). Writes are atomic (temp file + rename,
//! mode 0600). Entries are never deleted except by an explicit user or tool action; expired
//! temporary entries are archived, not destroyed.

use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{
    index::{IndexFile, ScopeIndex, build_nodes},
    model::{
        Entry, GENERAL, NewEntry, SHARED, SourceKind, Status, Visibility, is_thread_scope,
        merge_keywords, norm_scope,
    },
    text,
};

const RESERVED: [&str; 3] = ["index", "migration", "tombstones"];
const SEGMENT_VERSION: u32 = 1;

/// A cheap handle: just the learners directory. All state lives on disk.
#[derive(Clone, Debug)]
pub struct MemStore {
    dir: PathBuf,
    now: Option<i64>,
}

fn locks() -> &'static Mutex<HashMap<String, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn safe_user(user: &str) -> String {
    user.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect()
}

impl MemStore {
    /// `learners_dir` is the directory the `LearnerStore` was opened on.
    pub fn new(learners_dir: &Path) -> Self {
        Self {
            dir: learners_dir.to_path_buf(),
            now: None,
        }
    }

    /// A store whose clock is fixed. Used by tests so recency and expiry are deterministic.
    pub fn with_now(mut self, now: i64) -> Self {
        self.now = Some(now);
        self
    }

    pub fn now(&self) -> i64 {
        self.now.unwrap_or_else(crate::learner::now)
    }

    pub fn learners_dir(&self) -> &Path {
        &self.dir
    }

    pub fn user_dir(&self, user: &str) -> io::Result<PathBuf> {
        let safe = safe_user(user);
        if safe.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty user name",
            ));
        }
        Ok(self.dir.join("memstore").join(safe))
    }

    /// Run `f` while holding the user's lock. Everything `f` changes is written when it
    /// returns `Ok`; when it returns `Err` nothing is written.
    pub fn txn<R>(
        &self,
        user: &str,
        f: impl FnOnce(&mut Txn) -> io::Result<R>,
    ) -> io::Result<R> {
        let dir = self.user_dir(user)?;
        let key = dir.to_string_lossy().to_string();
        let lock = {
            let mut map = locks().lock().unwrap_or_else(|e| e.into_inner());
            map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
        };
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut txn = Txn {
            dir,
            user: safe_user(user),
            segs: BTreeMap::new(),
            all_loaded: false,
            dirty: Vec::new(),
            reindex: Vec::new(),
            tomb: None,
            tomb_dirty: false,
            now: self.now(),
        };
        let out = f(&mut txn)?;
        txn.commit()?;
        Ok(out)
    }
}

// ---- files -------------------------------------------------------------------------

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(None),
        Ok(text) => serde_json::from_str(&text).map(Some).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not valid JSON ({e})", path.display()),
            )
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            if let Some(grand) = parent.parent() {
                if grand.file_name().is_some_and(|n| n == "memstore") {
                    let _ = fs::set_permissions(grand, fs::Permissions::from_mode(0o700));
                }
            }
        }
    }
    let tmp = path.with_file_name(format!(
        "{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("memstore")
    ));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, path)
}

// ---- segments ----------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub scope: String,
    /// The thread's title and purpose when the segment was last touched with that knowledge;
    /// lets retrieval recognise a thread's subject without the learner file.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

// ---- tombstones --------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Tombstone {
    /// SHA-256 of the normalised fact. The text itself is not kept: forgetting means forgetting.
    pub key: String,
    pub scope: String,
    pub at: i64,
    pub reason: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Tombstones {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub items: Vec<Tombstone>,
}

impl Tombstones {
    pub fn key_of(norm: &str) -> String {
        text::sha_hex(norm)
    }

    pub fn has(&self, norm: &str) -> bool {
        let k = Self::key_of(norm);
        self.items.iter().any(|t| t.key == k)
    }

    pub fn add(&mut self, norm: &str, scope: &str, at: i64, reason: &str) {
        if norm.is_empty() || self.has(norm) {
            return;
        }
        self.items.push(Tombstone {
            key: Self::key_of(norm),
            scope: scope.to_string(),
            at,
            reason: reason.to_string(),
        });
    }

    pub fn remove(&mut self, norm: &str) -> bool {
        let k = Self::key_of(norm);
        let before = self.items.len();
        self.items.retain(|t| t.key != k);
        self.items.len() != before
    }
}

// ---- operations ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct AddOptions {
    /// Do not re-add a fact the person deleted (automatic writers: capture, summaries,
    /// migration and background runs).
    pub respect_tombstones: bool,
    /// Skip a fact that is already stored in a scope the writer can read.
    pub dedupe: bool,
}

impl Default for AddOptions {
    fn default() -> Self {
        Self {
            respect_tombstones: false,
            dedupe: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddKind {
    Created,
    /// Already stored; the existing entry was kept (and refreshed).
    Duplicate,
    /// The new text contains the old one and the old one was machine-written, so it was
    /// refined in place.
    Upgraded,
    Tombstoned,
    Skipped,
}

#[derive(Clone, Debug)]
pub struct AddResult {
    pub kind: AddKind,
    pub id: String,
    /// The scope the entry lives in (it may differ from the requested one for shared facts).
    pub scope: String,
}

#[derive(Clone, Debug, Default)]
pub struct EntryPatch {
    pub text: Option<String>,
    pub category: Option<String>,
    pub subcategory: Option<String>,
    pub title: Option<Option<String>>,
    pub keywords: Option<Vec<String>>,
    pub pinned: Option<bool>,
    pub visibility: Option<Visibility>,
    pub temporal: Option<super::model::Temporal>,
    pub refs: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromoteTo {
    /// Available to every thread (moves the entry to the `shared` scope).
    Shared,
    /// Like `Shared`, and also filed under the `core` category.
    Core,
    /// Move a thread's entry into the main thread's scope.
    General,
}

impl PromoteTo {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "shared" | "all" | "everywhere" | "global" => Some(PromoteTo::Shared),
            "core" | "profile" | "long_term" => Some(PromoteTo::Core),
            "general" | "main" => Some(PromoteTo::General),
            _ => None,
        }
    }
}

pub fn parse_date_ts(date: &str) -> Option<i64> {
    let d = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    Some(d.and_hms_opt(12, 0, 0)?.and_utc().timestamp())
}

pub struct Txn {
    dir: PathBuf,
    user: String,
    segs: BTreeMap<String, Segment>,
    all_loaded: bool,
    /// Scopes to write, destination before source so a crash between two files never loses
    /// an entry that was being moved.
    dirty: Vec<String>,
    reindex: Vec<String>,
    tomb: Option<Tombstones>,
    tomb_dirty: bool,
    now: i64,
}

impl Txn {
    pub fn now(&self) -> i64 {
        self.now
    }

    pub fn user(&self) -> &str {
        &self.user
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn seg_path(&self, scope: &str) -> PathBuf {
        self.dir.join(format!("{scope}.json"))
    }

    pub fn path_of(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn mark(&mut self, scope: &str) {
        if !self.dirty.iter().any(|s| s == scope) {
            self.dirty.push(scope.to_string());
        }
    }

    /// Load one scope's segment (an empty one when no file exists yet).
    pub fn load(&mut self, scope: &str) -> io::Result<&mut Segment> {
        let scope = norm_scope(scope);
        if !self.segs.contains_key(&scope) {
            let mut seg: Segment = read_json(&self.seg_path(&scope))?.unwrap_or_default();
            seg.scope = scope.clone();
            seg.version = SEGMENT_VERSION;
            let now = self.now;
            let mut swept = false;
            for e in &mut seg.entries {
                if e.status == Status::Active && e.is_expired(now) {
                    e.status = Status::Archived;
                    e.archived_reason = Some("expired".into());
                    swept = true;
                }
            }
            self.segs.insert(scope.clone(), seg);
            if swept {
                self.mark(&scope);
            }
        }
        Ok(self.segs.get_mut(&scope).expect("just inserted"))
    }

    /// Does a segment file exist (or has one been created in this transaction)?
    pub fn has_segment(&self, scope: &str) -> bool {
        let scope = norm_scope(scope);
        self.segs.get(&scope).is_some_and(|s| !s.entries.is_empty())
            || self.seg_path(&scope).exists()
    }

    /// Load every segment on disk.
    pub fn load_all(&mut self) -> io::Result<()> {
        if self.all_loaded {
            return Ok(());
        }
        let mut scopes: Vec<String> = Vec::new();
        if let Ok(rd) = fs::read_dir(&self.dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if RESERVED.contains(&stem) {
                    continue;
                }
                scopes.push(stem.to_string());
            }
        }
        scopes.sort();
        for s in scopes {
            self.load(&s)?;
        }
        self.all_loaded = true;
        Ok(())
    }

    /// Scopes that exist (after loading everything).
    pub fn scopes(&mut self) -> io::Result<Vec<String>> {
        self.load_all()?;
        Ok(self.segs.keys().cloned().collect())
    }

    /// Every entry of every scope, including hidden ones. Call `is_hidden` to filter.
    pub fn all_entries(&mut self) -> io::Result<Vec<Entry>> {
        self.load_all()?;
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        // `shared` first: should a crash ever leave one id in two files, the shared copy wins.
        let mut order: Vec<&String> = self.segs.keys().collect();
        order.sort_by_key(|s| (s.as_str() != SHARED, (*s).clone()));
        for scope in order {
            for e in &self.segs[scope].entries {
                if seen.insert(e.id.clone()) {
                    out.push(e.clone());
                }
            }
        }
        Ok(out)
    }

    pub fn find(&mut self, id: &str) -> io::Result<Option<(String, usize)>> {
        self.load_all()?;
        for (scope, seg) in &self.segs {
            if let Some(i) = seg.entries.iter().position(|e| e.id == id) {
                return Ok(Some((scope.clone(), i)));
            }
        }
        Ok(None)
    }

    pub fn get(&mut self, id: &str) -> io::Result<Option<Entry>> {
        Ok(self
            .find(id)?
            .map(|(scope, i)| self.segs[&scope].entries[i].clone()))
    }

    pub fn tombstones(&mut self) -> io::Result<&Tombstones> {
        self.tomb_mut().map(|t| &*t)
    }

    fn tomb_mut(&mut self) -> io::Result<&mut Tombstones> {
        if self.tomb.is_none() {
            let t: Tombstones = read_json(&self.dir.join("tombstones.json"))?.unwrap_or_default();
            self.tomb = Some(t);
        }
        Ok(self.tomb.as_mut().expect("just loaded"))
    }

    pub fn is_tombstoned(&mut self, norm: &str) -> io::Result<bool> {
        Ok(self.tomb_mut()?.has(norm))
    }

    pub fn tombstone(&mut self, norm: &str, scope: &str, reason: &str) -> io::Result<()> {
        let now = self.now;
        self.tomb_mut()?.add(norm, scope, now, reason);
        self.tomb_dirty = true;
        Ok(())
    }

    pub fn clear_tombstone(&mut self, norm: &str) -> io::Result<()> {
        if self.tomb_mut()?.remove(norm) {
            self.tomb_dirty = true;
        }
        Ok(())
    }

    /// Remember a thread's title and purpose on its segment.
    pub fn set_thread_meta(&mut self, scope: &str, title: &str, purpose: &str) -> io::Result<()> {
        let scope = norm_scope(scope);
        if !is_thread_scope(&scope) {
            return Ok(());
        }
        let changed = {
            let seg = self.load(&scope)?;
            if seg.title != title || seg.purpose != purpose {
                seg.title = title.to_string();
                seg.purpose = purpose.to_string();
                true
            } else {
                false
            }
        };
        if changed {
            self.mark(&scope);
        }
        Ok(())
    }

    /// Add a fact. See [`AddKind`] for the possible outcomes.
    pub fn add(&mut self, new: NewEntry, opts: AddOptions) -> io::Result<AddResult> {
        let now = self.now;
        let text_in = new.text.trim().to_string();
        let norm = text::norm_fact(&text_in);
        let mut scope = norm_scope(&new.scope);
        let skipped = |scope: &str| AddResult {
            kind: AddKind::Skipped,
            id: String::new(),
            scope: scope.to_string(),
        };
        if norm.is_empty() {
            return Ok(skipped(&scope));
        }
        // A deterministic id that already exists is the same entry: never duplicate on rerun.
        if let Some(id) = &new.id
            && let Some((sc, _)) = self.find(id)?
        {
            return Ok(AddResult {
                kind: AddKind::Duplicate,
                id: id.clone(),
                scope: sc,
            });
        }
        if opts.respect_tombstones && self.tomb_mut()?.has(&norm) {
            return Ok(AddResult {
                kind: AddKind::Tombstoned,
                id: String::new(),
                scope,
            });
        }

        // Shared facts live in the shared segment. Remember where they were said.
        let mut origin: Option<String> = None;
        let mut visibility = new.visibility;
        if visibility == Visibility::Shared && scope != SHARED {
            if is_thread_scope(&scope) {
                origin = Some(scope.clone());
            }
            scope = SHARED.to_string();
        }
        if scope == SHARED {
            visibility = Visibility::Shared;
        }

        let mut related: Vec<String> = new.refs.clone();
        if opts.dedupe {
            let mut readable: Vec<String> = vec![scope.clone()];
            if scope != SHARED {
                readable.push(SHARED.to_string());
            }
            if is_thread_scope(&scope) {
                readable.push(GENERAL.to_string());
            }
            for sc in readable {
                let core_only = sc == GENERAL && scope != GENERAL;
                let hit: Option<(usize, bool)> = {
                    let seg = self.load(&sc)?;
                    let mut found = None;
                    for (i, e) in seg.entries.iter().enumerate() {
                        if e.is_hidden(now) || (core_only && e.category != super::model::CORE) {
                            continue;
                        }
                        if core_only && e.visibility == Visibility::Sealed {
                            continue;
                        }
                        let en = e.norm();
                        if en == norm {
                            found = Some((i, false));
                            break;
                        }
                        let long = en.chars().count() > 12 && norm.chars().count() > 12;
                        if long && en.contains(&norm) {
                            found = Some((i, false));
                            break;
                        }
                        if long && norm.contains(&en) {
                            found = Some((i, true));
                            break;
                        }
                    }
                    found
                };
                let Some((i, superset)) = hit else { continue };
                let same_scope = sc == scope;
                if superset {
                    let upgradable = {
                        let seg = self.load(&sc)?;
                        same_scope && seg.entries[i].source.kind.is_automatic()
                    };
                    if upgradable {
                        let seg = self.load(&sc)?;
                        let e = &mut seg.entries[i];
                        e.text = text_in.clone();
                        e.keywords = merge_keywords(
                            &new.keywords,
                            text::extract_keywords(text::strip_date_prefix(&text_in), 8)
                                .into_iter()
                                .chain(e.keywords.clone())
                                .collect(),
                            12,
                        );
                        e.summary = auto_summary(text::strip_date_prefix(&text_in));
                        e.updated_at = now;
                        let id = e.id.clone();
                        self.mark(&sc);
                        return Ok(AddResult {
                            kind: AddKind::Upgraded,
                            id,
                            scope: sc,
                        });
                    }
                    // Keep both, linked: the new text is richer than a person-written one.
                    let other = self.load(&sc)?.entries[i].id.clone();
                    if !related.contains(&other) {
                        related.push(other);
                    }
                    continue;
                }
                let seg = self.load(&sc)?;
                let e = &mut seg.entries[i];
                e.keywords = merge_keywords(&e.keywords.clone(), new.keywords.clone(), 12);
                e.model_keywords = merge_keywords(&e.model_keywords.clone(), new.keywords.clone(), 12);
                e.updated_at = now;
                let id = e.id.clone();
                self.mark(&sc);
                return Ok(AddResult {
                    kind: AddKind::Duplicate,
                    id,
                    scope: sc,
                });
            }
            // The main thread restating a fact a thread already holds: keep both, linked.
            if scope == GENERAL {
                let others: Vec<String> = {
                    self.load_all()?;
                    self.segs
                        .iter()
                        .filter(|(s, _)| is_thread_scope(s))
                        .flat_map(|(_, seg)| seg.entries.iter())
                        .filter(|e| !e.is_hidden(now) && e.visibility != Visibility::Sealed)
                        .filter(|e| e.norm() == norm)
                        .map(|e| e.id.clone())
                        .collect()
                };
                for o in others {
                    if !related.contains(&o) {
                        related.push(o);
                    }
                }
            }
        }

        let body = text::strip_date_prefix(&text_in).to_string();
        let category = new.category.clone();
        let pinned = new.pinned.unwrap_or(
            category == super::model::CORE && matches!(new.subcategory.as_str(), "about" | "preferences"),
        );
        let created_at = new
            .created_at
            .or_else(|| text::date_prefix(&text_in).and_then(parse_date_ts).filter(|t| *t <= now))
            .unwrap_or(now);
        let entry = Entry {
            id: new.id.clone().unwrap_or_else(|| crate::learner::new_id("mem")),
            scope: scope.clone(),
            category,
            subcategory: new.subcategory.clone(),
            title: new.title.clone().filter(|t| !t.trim().is_empty()),
            summary: new.summary.clone().or_else(|| auto_summary(&body)),
            keywords: merge_keywords(&new.keywords, text::extract_keywords(&body, 8), 12),
            model_keywords: merge_keywords(&new.keywords, Vec::new(), 12),
            text: text_in,
            source: new.source.clone(),
            created_at,
            updated_at: if new.created_at.is_some() { created_at } else { now },
            last_used_at: 0,
            use_count: 0,
            temporal: new.temporal,
            visibility,
            refs: related,
            pinned,
            migrated_from: new.migrated_from.clone(),
            status: new.status,
            archived_reason: new.archived_reason.clone(),
            origin_scope: origin,
        };
        let id = entry.id.clone();
        let seg = self.load(&scope)?;
        seg.entries.push(entry);
        self.mark(&scope);
        Ok(AddResult {
            kind: AddKind::Created,
            id,
            scope,
        })
    }

    /// Delete one entry. The fact's hash is tombstoned so automatic writers do not bring it back.
    pub fn delete(&mut self, id: &str, reason: &str) -> io::Result<Option<Entry>> {
        let Some((scope, i)) = self.find(id)? else {
            return Ok(None);
        };
        let entry = {
            let seg = self.segs.get_mut(&scope).expect("found");
            seg.entries.remove(i)
        };
        self.mark(&scope);
        self.tombstone(&entry.norm(), &scope, reason)?;
        for sc in self.segs.keys().cloned().collect::<Vec<_>>() {
            let mut touched = false;
            for e in &mut self.segs.get_mut(&sc).expect("key").entries {
                let before = e.refs.len();
                e.refs.retain(|r| r != id);
                touched |= e.refs.len() != before;
            }
            if touched {
                self.mark(&sc);
            }
        }
        Ok(Some(entry))
    }

    /// Delete the active entries of one scope whose text contains the phrase (the `forget`
    /// tool). Returns the deleted ids.
    pub fn delete_matching(
        &mut self,
        scope: &str,
        needle_norm: &str,
        reason: &str,
    ) -> io::Result<Vec<String>> {
        if needle_norm.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.now;
        let ids: Vec<String> = self
            .load(scope)?
            .entries
            .iter()
            .filter(|e| !e.is_hidden(now) && e.norm().contains(needle_norm))
            .map(|e| e.id.clone())
            .collect();
        for id in &ids {
            self.delete(id, reason)?;
        }
        Ok(ids)
    }

    /// Remove every entry of one scope (an explicit, scoped user action).
    pub fn clear_scope(&mut self, scope: &str, reason: &str) -> io::Result<usize> {
        let scope = norm_scope(scope);
        let removed: Vec<Entry> = {
            let seg = self.load(&scope)?;
            std::mem::take(&mut seg.entries)
        };
        if removed.is_empty() {
            return Ok(0);
        }
        self.mark(&scope);
        for e in &removed {
            self.tombstone(&e.norm(), &scope, reason)?;
        }
        let ids: std::collections::HashSet<String> = removed.iter().map(|e| e.id.clone()).collect();
        for sc in self.segs.keys().cloned().collect::<Vec<_>>() {
            let mut touched = false;
            for e in &mut self.segs.get_mut(&sc).expect("key").entries {
                let before = e.refs.len();
                e.refs.retain(|r| !ids.contains(r));
                touched |= e.refs.len() != before;
            }
            if touched {
                self.mark(&sc);
            }
        }
        Ok(removed.len())
    }

    /// Apply an explicit edit to an entry.
    pub fn update(&mut self, id: &str, patch: EntryPatch) -> io::Result<Option<Entry>> {
        let now = self.now;
        let Some((scope, i)) = self.find(id)? else {
            return Ok(None);
        };
        {
            let seg = self.segs.get_mut(&scope).expect("found");
            let e = &mut seg.entries[i];
            if let Some(t) = patch.text.as_ref() {
                let t = t.trim();
                if !t.is_empty() && t != e.text {
                    let old_norm = e.norm();
                    e.text = t.to_string();
                    e.summary = auto_summary(e.body());
                    e.keywords = merge_keywords(
                        &e.keywords.clone(),
                        text::extract_keywords(e.body(), 8),
                        12,
                    );
                    let new_norm = e.norm();
                    if old_norm != new_norm {
                        // An edit is not a deletion: no tombstone, the new text lives on.
                    }
                    e.updated_at = now;
                }
            }
            if let Some(c) = patch.category.as_ref() {
                e.category = super::model::canon_category(c);
                e.updated_at = now;
            }
            if let Some(c) = patch.subcategory.as_ref() {
                e.subcategory = text::slug_path(c);
                e.updated_at = now;
            }
            if let Some(t) = patch.title.as_ref() {
                e.title = t.clone().filter(|t| !t.trim().is_empty());
            }
            if let Some(k) = patch.keywords.as_ref() {
                e.keywords = merge_keywords(k, Vec::new(), 16);
                e.model_keywords = e.keywords.clone();
            }
            if let Some(p) = patch.pinned {
                e.pinned = p;
            }
            if let Some(t) = patch.temporal {
                e.temporal = t;
                if e.status == Status::Archived && e.archived_reason.as_deref() == Some("expired") && !e.is_expired(now) {
                    e.status = Status::Active;
                    e.archived_reason = None;
                }
            }
            if let Some(r) = patch.refs.as_ref() {
                e.refs = r.clone();
            }
        }
        self.mark(&scope);
        let mut id_now = id.to_string();
        if let Some(v) = patch.visibility {
            let current = self.get(&id_now)?.map(|e| (e.scope, e.visibility));
            if let Some((sc, cur)) = current
                && cur != v
            {
                match v {
                    Visibility::Shared => {
                        self.move_entry(&id_now, SHARED, Visibility::Shared)?;
                    }
                    Visibility::Thread | Visibility::Sealed => {
                        // Leaving shared: go back to where the fact came from, else main.
                        let target = if sc == SHARED {
                            self.get(&id_now)?
                                .and_then(|e| e.origin_scope)
                                .unwrap_or_else(|| GENERAL.to_string())
                        } else {
                            sc
                        };
                        self.move_entry(&id_now, &target, v)?;
                    }
                }
            }
        }
        if id_now.is_empty() {
            id_now = id.to_string();
        }
        self.get(&id_now)
    }

    /// Move an entry to another scope and visibility (the same entry, never a copy).
    pub fn move_entry(
        &mut self,
        id: &str,
        to_scope: &str,
        visibility: Visibility,
    ) -> io::Result<Option<Entry>> {
        let now = self.now;
        let to_scope = norm_scope(to_scope);
        let Some((from, i)) = self.find(id)? else {
            return Ok(None);
        };
        let mut entry = self.segs.get(&from).expect("found").entries[i].clone();
        if from == to_scope {
            let out = {
                let seg = self.segs.get_mut(&from).expect("found");
                seg.entries[i].visibility = visibility;
                seg.entries[i].clone()
            };
            self.mark(&from);
            return Ok(Some(out));
        }
        if is_thread_scope(&from) && entry.origin_scope.is_none() {
            entry.origin_scope = Some(from.clone());
        }
        entry.scope = to_scope.clone();
        entry.visibility = if to_scope == SHARED {
            Visibility::Shared
        } else if visibility == Visibility::Shared {
            Visibility::Thread
        } else {
            visibility
        };
        entry.updated_at = now;
        // Destination first, then remove from the source.
        let dest = self.load(&to_scope)?;
        dest.entries.push(entry.clone());
        self.mark(&to_scope);
        let src = self.segs.get_mut(&from).expect("found");
        src.entries.retain(|e| e.id != id);
        self.mark(&from);
        Ok(Some(entry))
    }

    /// Promote an entry without copying it. If the target already holds the same fact the
    /// entry stays where it is and gains a reference to the existing one.
    pub fn promote(&mut self, id: &str, to: PromoteTo) -> io::Result<Option<(Entry, bool)>> {
        let now = self.now;
        let Some(entry) = self.get(id)? else {
            return Ok(None);
        };
        let (target_scope, vis) = match to {
            PromoteTo::Shared | PromoteTo::Core => (SHARED, Visibility::Shared),
            PromoteTo::General => (GENERAL, Visibility::Thread),
        };
        // Same fact already there? Link instead of copying.
        let norm = entry.norm();
        let existing = self
            .load(target_scope)?
            .entries
            .iter()
            .find(|e| e.id != entry.id && !e.is_hidden(now) && e.norm() == norm)
            .map(|e| e.id.clone());
        if let Some(other) = existing {
            let (sc, i) = self.find(id)?.expect("exists");
            let e = &mut self.segs.get_mut(&sc).expect("scope").entries[i];
            if !e.refs.contains(&other) {
                e.refs.push(other);
            }
            let out = e.clone();
            self.mark(&sc);
            return Ok(Some((out, false)));
        }
        let moved = self.move_entry(id, target_scope, vis)?;
        let Some(mut moved) = moved else {
            return Ok(None);
        };
        if to == PromoteTo::Core {
            let (sc, i) = self.find(id)?.expect("moved");
            let e = &mut self.segs.get_mut(&sc).expect("scope").entries[i];
            e.category = super::model::CORE.to_string();
            if e.subcategory.is_empty() {
                e.subcategory = "general".into();
            }
            moved = e.clone();
            self.mark(&sc);
        }
        // The move recorded who promoted it.
        let (sc, i) = self.find(id)?.expect("moved");
        let e = &mut self.segs.get_mut(&sc).expect("scope").entries[i];
        if e.source.kind != SourceKind::Migration {
            e.source.kind = SourceKind::Promotion;
        }
        moved.source = e.source.clone();
        self.mark(&sc);
        Ok(Some((moved, true)))
    }

    /// Record that entries were used (feeds the use-frequency prior).
    pub fn touch(&mut self, ids: &[String]) -> io::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.load_all()?;
        let now = self.now;
        let want: std::collections::HashSet<&String> = ids.iter().collect();
        let scopes: Vec<String> = self.segs.keys().cloned().collect();
        for sc in scopes {
            let mut touched = false;
            for e in &mut self.segs.get_mut(&sc).expect("key").entries {
                if want.contains(&e.id) {
                    e.use_count = e.use_count.saturating_add(1);
                    e.last_used_at = now;
                    touched = true;
                }
            }
            if touched {
                self.mark(&sc);
            }
        }
        Ok(())
    }

    /// Keep only the newest `keep` active summary entries of a scope; older ones are archived
    /// (hidden, never destroyed).
    pub fn bound_summaries(&mut self, scope: &str, subcategory: &str, keep: usize) -> io::Result<usize> {
        let now = self.now;
        let scope = norm_scope(scope);
        let seg = self.load(&scope)?;
        let mut idx: Vec<usize> = seg
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.source.kind == SourceKind::Summary
                    && e.subcategory == subcategory
                    && !e.is_hidden(now)
            })
            .map(|(i, _)| i)
            .collect();
        if idx.len() <= keep {
            return Ok(0);
        }
        idx.sort_by_key(|i| std::cmp::Reverse(seg.entries[*i].created_at));
        let mut archived = 0;
        for i in idx.into_iter().skip(keep) {
            let e = &mut seg.entries[i];
            e.status = Status::Archived;
            e.archived_reason = Some("superseded".into());
            archived += 1;
        }
        if archived > 0 {
            self.mark(&scope);
        }
        Ok(archived)
    }

    /// The compact index, rebuilding any scope whose cached copy is stale.
    pub fn index(&mut self) -> io::Result<IndexFile> {
        self.load_all()?;
        let mut file: IndexFile = read_json(&self.dir.join("index.json"))
            .ok()
            .flatten()
            .unwrap_or_default();
        let now = self.now;
        let scopes: Vec<String> = self.segs.keys().cloned().collect();
        let mut stale = false;
        for sc in &scopes {
            let seg = &self.segs[sc];
            let fresh = file.scopes.get(sc).is_some_and(|s| s.rev == seg.rev)
                && !self.dirty.contains(sc);
            if !fresh {
                file.scopes.insert(
                    sc.clone(),
                    ScopeIndex {
                        rev: seg.rev,
                        title: seg.title.clone(),
                        nodes: build_nodes(sc, seg.entries.iter(), now),
                    },
                );
                if !self.reindex.contains(sc) {
                    self.reindex.push(sc.clone());
                }
                stale = true;
            }
        }
        let before = file.scopes.len();
        file.scopes.retain(|k, _| scopes.contains(k));
        if stale || file.scopes.len() != before {
            file.version = 1;
            file.generated_at = now;
        }
        Ok(file)
    }

    fn commit(mut self) -> io::Result<()> {
        let now = self.now;
        let mut index_changed = !self.reindex.is_empty();
        let mut index: Option<IndexFile> = None;
        let dirty = std::mem::take(&mut self.dirty);
        for scope in &dirty {
            let seg = self.segs.get_mut(scope).expect("dirty scope is loaded");
            seg.rev += 1;
            seg.updated_at = now;
            seg.version = SEGMENT_VERSION;
            let path = self.dir.join(format!("{scope}.json"));
            // Entries are ordered by creation so the file reads like a log.
            let bytes = serde_json::to_vec_pretty(&*seg).map_err(io::Error::other)?;
            write_atomic(&path, &bytes)?;
            index_changed = true;
        }
        if index_changed {
            let mut file: IndexFile = match index.take() {
                Some(f) => f,
                None => read_json(&self.dir.join("index.json"))
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            };
            let mut to_refresh: Vec<String> = dirty.clone();
            to_refresh.extend(self.reindex.iter().cloned());
            for scope in to_refresh {
                if let Some(seg) = self.segs.get(&scope) {
                    file.scopes.insert(
                        scope.clone(),
                        ScopeIndex {
                            rev: seg.rev,
                            title: seg.title.clone(),
                            nodes: build_nodes(&scope, seg.entries.iter(), now),
                        },
                    );
                }
            }
            file.version = 1;
            file.generated_at = now;
            let bytes = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
            write_atomic(&self.dir.join("index.json"), &bytes)?;
        }
        if self.tomb_dirty
            && let Some(t) = self.tomb.as_mut()
        {
            t.version = 1;
            let bytes = serde_json::to_vec_pretty(&*t).map_err(io::Error::other)?;
            write_atomic(&self.dir.join("tombstones.json"), &bytes)?;
        }
        Ok(())
    }
}

/// A one-line summary for long entries, so lists and the prompt can show a gist.
pub fn auto_summary(body: &str) -> Option<String> {
    if body.chars().count() > 240 {
        Some(text::first_sentence(body, 160))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memstore::model::{Source, SourceKind, Temporal};

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chalk-memstore-{name}-{}-{}",
            std::process::id(),
            crate::learner::new_id("t")
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ne(scope: &str, cat: &str, sub: &str, text: &str) -> NewEntry {
        NewEntry::new(scope, cat, sub, text, Source::new(SourceKind::Tool, scope))
    }

    #[test]
    fn add_dedupes_and_stores_segments_on_disk() {
        let dir = tmp("add");
        let ms = MemStore::new(&dir).with_now(1_000_000);
        ms.txn("sam", |t| {
            let a = t.add(ne("general", "core", "about", "Sam lives in Chicago."), AddOptions::default())?;
            assert_eq!(a.kind, AddKind::Created);
            let b = t.add(ne("general", "core", "about", "(2026-12-05) sam lives in chicago"), AddOptions::default())?;
            assert_eq!(b.kind, AddKind::Duplicate);
            assert_eq!(a.id, b.id);
            Ok(())
        })
        .unwrap();
        let seg: Segment = read_json(&dir.join("memstore/sam/general.json")).unwrap().unwrap();
        assert_eq!(seg.entries.len(), 1);
        assert!(seg.entries[0].pinned, "core/about defaults to pinned");
        assert!(dir.join("memstore/sam/index.json").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join("memstore/sam/general.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn promotion_moves_the_same_entry_without_copying() {
        let dir = tmp("promote");
        let ms = MemStore::new(&dir).with_now(1_000_000);
        let id = ms
            .txn("sam", |t| {
                let r = t.add(ne("th_a", "subject", "chemistry", "Prefers worked examples over theory."), AddOptions::default())?;
                Ok(r.id)
            })
            .unwrap();
        ms.txn("sam", |t| {
            let (e, moved) = t.promote(&id, PromoteTo::Shared)?.unwrap();
            assert!(moved);
            assert_eq!(e.scope, SHARED);
            assert_eq!(e.origin_scope.as_deref(), Some("th_a"));
            Ok(())
        })
        .unwrap();
        ms.txn("sam", |t| {
            let all = t.all_entries()?;
            assert_eq!(all.len(), 1, "promotion must not duplicate");
            assert_eq!(all[0].id, id);
            assert!(t.load("th_a")?.entries.is_empty());
            Ok(())
        })
        .unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn deletes_leave_tombstones_and_expired_entries_are_archived_not_destroyed() {
        let dir = tmp("tomb");
        let ms = MemStore::new(&dir).with_now(1_000);
        ms.txn("sam", |t| {
            let mut n = ne("general", "working", "trip", "Packing list draft for the trip.");
            n.temporal = Temporal::Temporary { expires_at: Some(1_500) };
            t.add(n, AddOptions::default())?;
            let r = t.add(ne("general", "core", "about", "Sam is allergic to peanuts."), AddOptions::default())?;
            t.delete(&r.id, "user_edit")?;
            assert!(t.is_tombstoned(&text::norm_fact("Sam is allergic to peanuts"))?);
            let again = t.add(
                ne("general", "core", "about", "Sam is allergic to peanuts."),
                AddOptions { respect_tombstones: true, dedupe: true },
            )?;
            assert_eq!(again.kind, AddKind::Tombstoned);
            Ok(())
        })
        .unwrap();
        let later = MemStore::new(&dir).with_now(2_000);
        later
            .txn("sam", |t| {
                let seg = t.load("general")?;
                assert_eq!(seg.entries.len(), 1, "expired entry is kept");
                assert_eq!(seg.entries[0].status, Status::Archived);
                assert_eq!(seg.entries[0].archived_reason.as_deref(), Some("expired"));
                Ok(())
            })
            .unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn index_is_rebuilt_when_a_segment_changes_behind_its_back() {
        let dir = tmp("index");
        let ms = MemStore::new(&dir).with_now(1_000);
        ms.txn("sam", |t| {
            t.add(ne("general", "working", "goals", "Run a half marathon in April."), AddOptions::default())?;
            Ok(())
        })
        .unwrap();
        // Hand-edit: bump the segment revision as an external tool would.
        let path = dir.join("memstore/sam/general.json");
        let mut seg: Segment = read_json(&path).unwrap().unwrap();
        seg.rev += 5;
        seg.entries.push(seg.entries[0].clone());
        seg.entries[1].id = "mem_hand".into();
        seg.entries[1].text = "Learn to bake sourdough.".into();
        write_atomic(&path, &serde_json::to_vec(&seg).unwrap()).unwrap();
        let idx = ms.txn("sam", |t| t.index()).unwrap();
        let goals = idx.scopes["general"].nodes.iter().find(|n| n.subcategory == "goals").unwrap();
        assert_eq!(goals.count, 2);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn parallel_appends_lose_nothing() {
        let dir = tmp("parallel");
        let ms = MemStore::new(&dir);
        let mut handles = Vec::new();
        for t in 0..8 {
            let ms = ms.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..10 {
                    ms.txn("sam", |tx| {
                        tx.add(
                            ne("general", "episodic", "notes", &format!("Distinct fact number {t}-{i} about topic{t}{i}.")),
                            AddOptions::default(),
                        )
                    })
                    .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let n = ms.txn("sam", |t| Ok(t.load("general")?.entries.len())).unwrap();
        assert_eq!(n, 80);
        let _ = fs::remove_dir_all(dir);
    }
}
