//! Importing the legacy `memory/<user>.md` files (and every `memory/<user>.<scope>.md`).
//!
//! Guarantees:
//! * The original files are never modified or deleted. They stay as the preserved backup.
//! * Categorisation comes only from the file's own structure (its `##` headings, see
//!   [`map_section`]). Entry text is the original bullet verbatim; nothing is invented, merged
//!   or paraphrased. Keywords are words that occur in the text. Content under an unknown
//!   heading, or before any heading, is kept in `core/uncategorised`: nothing is dropped.
//! * Ids are deterministic (scope, section, normalised text), so a rerun never duplicates, and a
//!   fact the person deleted after migration (a tombstone) is never resurrected.
//! * Unchanged files are skipped by hash (cheap size+mtime check first); a changed file is
//!   imported again with upsert semantics.
//! * After an import, every legacy bullet must be present in the store (by normalised text, by
//!   its recorded origin if the person edited it since, or as a tombstone). Only then is the
//!   store marked validated and made primary. Until then callers stay on the legacy path and
//!   the import is retried on later requests.
//! * A bullet that is nothing but a calendar action note ("Scheduled …", "Removed from the
//!   calendar …") is stored but archived: the calendar is authoritative and such notes leaked
//!   into memory before. It stays inspectable and counts as present for validation.

use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};

use super::{
    model::{
        CORE, EPISODIC, MigratedFrom, NewEntry, SHARED, Source, SourceKind, Status, Temporal,
        WORKING, GENERAL, is_thread_scope, norm_scope,
    },
    store::{AddOptions, MemStore, Txn, read_json, write_atomic},
    text,
};

pub const MANIFEST_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Validation {
    pub checked: u32,
    pub present: u32,
    #[serde(default)]
    pub missing: Vec<String>,
    pub ok: bool,
    #[serde(default)]
    pub at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct SourceRecord {
    pub scope: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub mtime_ns: u64,
    #[serde(default)]
    pub imported_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    /// `validated` or `failed`.
    pub state: String,
    #[serde(default)]
    pub bullets: u32,
    #[serde(default)]
    pub created: u32,
    #[serde(default)]
    pub already_present: u32,
    #[serde(default)]
    pub skipped_tombstoned: u32,
    #[serde(default)]
    pub archived_calendar_notes: u32,
    #[serde(default)]
    pub entry_ids: Vec<String>,
    #[serde(default)]
    pub validation: Validation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    /// The store is the source of truth for this person (every source validated).
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub validated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Scopes that were seeded (from the profile or a thread's purpose) once.
    #[serde(default)]
    pub seeded: Vec<String>,
    #[serde(default)]
    pub sources: BTreeMap<String, SourceRecord>,
}

pub fn read_manifest(t: &Txn) -> io::Result<Manifest> {
    Ok(read_json(&t.path_of("migration.json"))?.unwrap_or_default())
}

fn write_manifest(t: &Txn, m: &Manifest) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(m).map_err(io::Error::other)?;
    write_atomic(&t.path_of("migration.json"), &bytes)
}

// ---- legacy files -------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct LegacyFile {
    /// Relative to the learners directory, e.g. `memory/sam.md`.
    pub rel: String,
    pub path: PathBuf,
    pub scope: String,
}

/// The legacy memory files that exist for a user: the main file and every sub-thread file.
pub fn discover(learners_dir: &Path, user: &str) -> Vec<LegacyFile> {
    let safe = super::store::safe_user(user);
    let mut out = Vec::new();
    if safe.is_empty() {
        return out;
    }
    let dir = learners_dir.join("memory");
    let main = dir.join(format!("{safe}.md"));
    if main.is_file() {
        out.push(LegacyFile {
            rel: format!("memory/{safe}.md"),
            path: main,
            scope: GENERAL.to_string(),
        });
    }
    let prefix = format!("{safe}.");
    if let Ok(rd) = fs::read_dir(&dir) {
        let mut scoped: Vec<(String, PathBuf)> = Vec::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(rest) = name.strip_prefix(&prefix)
                && let Some(scope) = rest.strip_suffix(".md")
                && !scope.is_empty()
                && !scope.contains('.')
            {
                scoped.push((name.clone(), entry.path()));
            }
        }
        scoped.sort();
        for (name, path) in scoped {
            let scope = name[prefix.len()..name.len() - 3].to_string();
            out.push(LegacyFile {
                rel: format!("memory/{name}"),
                path,
                scope: norm_scope(&scope),
            });
        }
    }
    out
}

/// One bullet (or plain line) of a legacy file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyItem {
    /// The `##` heading it sat under; empty before the first heading.
    pub section: String,
    /// The text verbatim (bullet marker removed, date prefix kept).
    pub text: String,
}

fn bullet_text(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if t.starts_with("---") || t.starts_with("***") {
        return None;
    }
    if let Some(r) = t.strip_prefix('-') {
        return Some(r.trim());
    }
    if let Some(r) = t.strip_prefix("* ") {
        return Some(r.trim());
    }
    if let Some(r) = t.strip_prefix('•') {
        return Some(r.trim());
    }
    None
}

/// Parse a legacy memory file into items. File chrome (the `# Title` line and the standard
/// description blockquote) is not a fact and is skipped; everything else is kept.
pub fn parse_legacy(content: &str) -> Vec<LegacyItem> {
    let mut out = Vec::new();
    let mut section = String::new();
    for raw in content.lines() {
        let line = raw.trim_end();
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(h) = t.strip_prefix('#') {
            let level = 1 + h.chars().take_while(|c| *c == '#').count();
            let title = h.trim_start_matches('#').trim();
            if level == 1 {
                continue;
            }
            section = title.to_string();
            continue;
        }
        if let Some(q) = t.strip_prefix('>') {
            let q = q.trim();
            if q.starts_with("What Chalk remembers") || q.is_empty() {
                continue;
            }
            out.push(LegacyItem {
                section: section.clone(),
                text: q.to_string(),
            });
            continue;
        }
        let text = match bullet_text(line) {
            Some(b) => b.to_string(),
            None if t.starts_with("---") || t.starts_with("***") => continue,
            None => t.to_string(),
        };
        if text.is_empty() || text::norm_fact(&text).is_empty() {
            continue;
        }
        out.push(LegacyItem {
            section: section.clone(),
            text,
        });
    }
    out
}

/// Where a legacy section's bullets go. Documented in `docs/MEMORY.md`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub category: &'static str,
    pub subcategory: &'static str,
    pub pinned: bool,
    pub temporary: bool,
}

pub fn map_section(section: &str) -> Mapping {
    let s = text::normalize(section);
    let m = |category, subcategory, pinned, temporary| Mapping {
        category,
        subcategory,
        pinned,
        temporary,
    };
    match s.as_str() {
        "about" | "profile" => m(CORE, "about", true, false),
        "preferences" => m(CORE, "preferences", true, false),
        "people" => m(CORE, "people", false, false),
        "purpose" => m(CORE, "purpose", true, false),
        "goals projects" | "goals" | "projects" | "goals and projects" => {
            m(WORKING, "goals", false, false)
        }
        "important dates" | "dates" => m(EPISODIC, "dates", false, false),
        "notes" => m(EPISODIC, "notes", false, false),
        "recent context" | "recent" => m(WORKING, "recent", false, true),
        _ => m(CORE, "uncategorised", false, false),
    }
}

/// The deterministic id of a legacy bullet.
pub fn legacy_id(scope: &str, section: &str, norm: &str) -> String {
    let h = text::sha_hex(&format!("{scope}|{}|{norm}", text::normalize(section)));
    format!("mem_{}", &h[..16])
}

#[derive(Default, Debug, Clone)]
pub struct ImportStats {
    pub bullets: u32,
    pub created: u32,
    pub already_present: u32,
    pub skipped_tombstoned: u32,
    pub archived_calendar_notes: u32,
    pub entry_ids: Vec<String>,
}

/// Import items into a scope. `file` is `(relative path, sha256)` for legacy files and `None`
/// for a profile seed.
pub fn import_items(
    t: &mut Txn,
    scope: &str,
    items: &[LegacyItem],
    kind: SourceKind,
    file: Option<(&str, &str)>,
    default_created: i64,
) -> io::Result<ImportStats> {
    let scope = norm_scope(scope);
    let mut stats = ImportStats::default();
    let existing: Vec<(String, String)> = t
        .load(&scope)?
        .entries
        .iter()
        .map(|e| (e.norm(), e.id.clone()))
        .collect();
    let mut seen: std::collections::HashMap<String, String> = existing.into_iter().collect();
    for item in items {
        let norm = text::norm_fact(&item.text);
        if norm.is_empty() {
            continue;
        }
        stats.bullets += 1;
        if let Some(id) = seen.get(&norm) {
            stats.already_present += 1;
            if !stats.entry_ids.contains(id) {
                stats.entry_ids.push(id.clone());
            }
            continue;
        }
        let id = legacy_id(&scope, &item.section, &norm);
        if t.is_tombstoned(&norm)? {
            stats.skipped_tombstoned += 1;
            continue;
        }
        let map = map_section(&item.section);
        let mut n = NewEntry::new(
            &scope,
            map.category,
            map.subcategory,
            &item.text,
            Source::new(kind, &scope),
        );
        n.id = Some(id.clone());
        n.pinned = Some(map.pinned);
        if map.temporary {
            n.temporal = Temporal::Temporary { expires_at: None };
        }
        n.created_at = Some(
            text::date_prefix(&item.text)
                .and_then(super::store::parse_date_ts)
                .unwrap_or(default_created),
        );
        if let Some((rel, hash)) = file {
            n.migrated_from = Some(MigratedFrom {
                file: rel.to_string(),
                section: item.section.clone(),
                norm_hash: text::sha_hex(&norm),
                file_hash: hash.to_string(),
            });
        }
        let body = text::strip_date_prefix(&item.text);
        if kind == SourceKind::Migration && crate::memory::drop_calendar_sentences(body).is_empty()
        {
            n.status = Status::Archived;
            n.archived_reason = Some("calendar_note".into());
            stats.archived_calendar_notes += 1;
        }
        let r = t.add(
            n,
            AddOptions {
                respect_tombstones: false,
                dedupe: false,
            },
        )?;
        seen.insert(norm, r.id.clone());
        stats.created += 1;
        stats.entry_ids.push(r.id);
    }
    Ok(stats)
}

/// Check that every item is present in the store.
pub fn validate(t: &mut Txn, items: &[LegacyItem]) -> io::Result<Validation> {
    let all = t.all_entries()?;
    let mut norms: HashSet<String> = HashSet::new();
    let mut hashes: HashSet<String> = HashSet::new();
    for e in &all {
        norms.insert(e.norm());
        if let Some(m) = &e.migrated_from {
            hashes.insert(m.norm_hash.clone());
        }
    }
    let mut v = Validation {
        at: t.now(),
        ..Default::default()
    };
    for item in items {
        let norm = text::norm_fact(&item.text);
        if norm.is_empty() {
            continue;
        }
        v.checked += 1;
        if norms.contains(&norm)
            || hashes.contains(&text::sha_hex(&norm))
            || t.is_tombstoned(&norm)?
        {
            v.present += 1;
        } else if v.missing.len() < 20 {
            v.missing.push(text::truncate_chars(&item.text, 120));
        }
    }
    v.ok = v.present == v.checked;
    Ok(v)
}

fn mtime_ns(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Bring the store up to date with the legacy files, inside an open transaction. Returns whether
/// the store is primary (every source imported and validated). Cheap when nothing changed:
/// one small JSON read and a `stat` per recorded source.
pub fn activate_in(t: &mut Txn, learners_dir: &Path, rescan: bool) -> io::Result<bool> {
    let now = t.now();
    let user = t.user().to_string();
    let mut m = read_manifest(t)?;
    let before = serde_json::to_string(&m).unwrap_or_default();
    if m.version == 0 {
        m.version = MANIFEST_VERSION;
        m.user = user.clone();
        m.created_at = now;
    }
    let files: Vec<LegacyFile> = if rescan || !m.primary {
        discover(learners_dir, &user)
    } else {
        m.sources
            .iter()
            .map(|(rel, rec)| LegacyFile {
                rel: rel.clone(),
                path: learners_dir.join(rel),
                scope: rec.scope.clone(),
            })
            .collect()
    };
    for f in files {
        let meta = match fs::metadata(&f.path) {
            Ok(meta) => meta,
            Err(_) => continue, // a vanished backup is not an error; the store keeps the data
        };
        let (size, mt) = (meta.len(), mtime_ns(&meta));
        if let Some(rec) = m.sources.get(&f.rel)
            && rec.state == "validated"
            && rec.size == size
            && rec.mtime_ns == mt
        {
            continue;
        }
        let bytes = match fs::read(&f.path) {
            Ok(b) => b,
            Err(e) => {
                let rec = m.sources.entry(f.rel.clone()).or_default();
                rec.scope = f.scope.clone();
                rec.state = "failed".into();
                rec.error = Some(format!("could not read {}: {e}", f.rel));
                continue;
            }
        };
        let hash = text::sha_hex_bytes(&bytes);
        if let Some(rec) = m.sources.get_mut(&f.rel)
            && rec.state == "validated"
            && rec.sha256 == hash
        {
            rec.size = size;
            rec.mtime_ns = mt;
            continue;
        }
        let content = String::from_utf8_lossy(&bytes).to_string();
        let items = parse_legacy(&content);
        let default_created = (mt / 1_000_000_000) as i64;
        let default_created = if default_created > 0 { default_created } else { now };
        let imported = import_items(
            t,
            &f.scope,
            &items,
            SourceKind::Migration,
            Some((&f.rel, &hash)),
            default_created,
        );
        let rec = m.sources.entry(f.rel.clone()).or_default();
        rec.scope = f.scope.clone();
        rec.sha256 = hash;
        rec.size = size;
        rec.mtime_ns = mt;
        rec.updated_at = now;
        if rec.imported_at == 0 {
            rec.imported_at = now;
        }
        match imported {
            Ok(stats) => {
                rec.bullets = stats.bullets;
                rec.created = stats.created;
                rec.already_present = stats.already_present;
                rec.skipped_tombstoned = stats.skipped_tombstoned;
                rec.archived_calendar_notes = stats.archived_calendar_notes;
                for id in stats.entry_ids {
                    if !rec.entry_ids.contains(&id) {
                        rec.entry_ids.push(id);
                    }
                }
                let v = validate(t, &items)?;
                rec.error = if v.ok {
                    None
                } else {
                    Some(format!("{} legacy bullet(s) are not in the store", v.checked - v.present))
                };
                rec.state = if v.ok { "validated".into() } else { "failed".into() };
                rec.validation = v;
            }
            Err(e) => {
                rec.state = "failed".into();
                rec.error = Some(e.to_string());
                m.last_error = Some(e.to_string());
            }
        }
    }
    let all_ok = m.sources.values().all(|r| r.state == "validated");
    m.validated = all_ok;
    if all_ok {
        m.primary = true;
        m.last_error = None;
    } else if !m.primary {
        let failing: Vec<String> = m
            .sources
            .iter()
            .filter(|(_, r)| r.state != "validated")
            .map(|(k, r)| format!("{k}: {}", r.error.clone().unwrap_or_default()))
            .collect();
        let msg = failing.join("; ");
        if m.last_error.as_deref() != Some(msg.as_str()) {
            eprintln!("chalk: memory migration for {user} did not validate, staying on memory.md: {msg}");
        }
        m.last_error = Some(msg);
    }
    let after = serde_json::to_string(&m).unwrap_or_default();
    if after != before {
        m.updated_at = now;
        write_manifest(t, &m)?;
    }
    Ok(m.primary)
}

/// Seed the main scope from the profile-derived Markdown, once, if it holds nothing yet.
pub fn seed_general_in(t: &mut Txn, markdown: &str) -> io::Result<()> {
    let mut m = read_manifest(t)?;
    if m.seeded.iter().any(|s| s == GENERAL) {
        return Ok(());
    }
    let has_entries = !t.load(GENERAL)?.entries.is_empty();
    if !has_entries {
        let items = parse_legacy(markdown);
        let now = t.now();
        import_items(t, GENERAL, &items, SourceKind::Seed, None, now)?;
    }
    m.seeded.push(GENERAL.to_string());
    if m.version == 0 {
        m.version = MANIFEST_VERSION;
        m.user = t.user().to_string();
        m.created_at = t.now();
    }
    m.updated_at = t.now();
    write_manifest(t, &m)
}

/// Seed a sub-thread's scope from its purpose, once.
pub fn seed_thread_in(t: &mut Txn, scope: &str, title: &str, purpose: &str) -> io::Result<()> {
    let scope = norm_scope(scope);
    if !is_thread_scope(&scope) || scope == SHARED {
        return Ok(());
    }
    t.set_thread_meta(&scope, title, purpose)?;
    let mut m = read_manifest(t)?;
    if m.seeded.iter().any(|s| *s == scope) {
        return Ok(());
    }
    let purpose = purpose.trim();
    if !purpose.is_empty() && t.load(&scope)?.entries.is_empty() {
        let mut n = NewEntry::new(
            &scope,
            CORE,
            "purpose",
            &format!("Purpose of this thread: {purpose}"),
            Source::new(SourceKind::Seed, &scope),
        );
        n.pinned = Some(true);
        t.add(
            n,
            AddOptions {
                respect_tombstones: true,
                dedupe: true,
            },
        )?;
    }
    m.seeded.push(scope);
    if m.version == 0 {
        m.version = MANIFEST_VERSION;
        m.user = t.user().to_string();
        m.created_at = t.now();
    }
    m.updated_at = t.now();
    write_manifest(t, &m)
}

/// Explicit migration (the `POST /api/memory/migrate` endpoint): rescan for legacy files and
/// return the manifest.
pub fn migrate_now(ms: &MemStore, user: &str) -> io::Result<Manifest> {
    let dir = ms.learners_dir().to_path_buf();
    ms.txn(user, |t| {
        activate_in(t, &dir, true)?;
        read_manifest(t)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bullets_headings_and_plain_lines_verbatim() {
        let md = "# Memory\n\n> What Chalk remembers about Sam. This file is read at the start.\n\n## About\n- Preferred name: Sam\n- (2026-12-05) Lives in Chicago.\n\n## Hobbies\n* Pottery on Sundays\nA loose note the person typed\n\n## Notes\n  - nested bullet\n---\n";
        let items = parse_legacy(md);
        let texts: Vec<(&str, &str)> = items.iter().map(|i| (i.section.as_str(), i.text.as_str())).collect();
        assert_eq!(
            texts,
            vec![
                ("About", "Preferred name: Sam"),
                ("About", "(2026-12-05) Lives in Chicago."),
                ("Hobbies", "Pottery on Sundays"),
                ("Hobbies", "A loose note the person typed"),
                ("Notes", "nested bullet"),
            ]
        );
    }

    #[test]
    fn sections_map_deterministically() {
        assert_eq!(map_section("About").category, "core");
        assert!(map_section("Preferences").pinned);
        assert_eq!(map_section("Goals & projects").subcategory, "goals");
        assert_eq!(map_section("Goals & projects").category, "working");
        assert_eq!(map_section("Important dates").category, "episodic");
        assert!(map_section("Recent context").temporary);
        let u = map_section("Random heading");
        assert_eq!((u.category, u.subcategory), ("core", "uncategorised"));
        assert_eq!(map_section("").subcategory, "uncategorised");
    }

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chalk-migrate-{name}-{}-{}",
            std::process::id(),
            crate::learner::new_id("t")
        ));
        fs::create_dir_all(dir.join("memory")).unwrap();
        dir
    }

    const MAIN_MD: &str = "# Memory\n\n> What Chalk remembers about Sam. This file is read at the start of every new context window and can be edited by hand.\n\n## About\n- Preferred name: Sam\n- Lives in Chicago and works as a nurse.\n\n## Preferences\n- Reply style: short and conversational\n- Prefers explanations that are visual.\n\n## People\n- Sister Ana lives in Denver.\n\n## Goals & projects\n- Run a half marathon in April.\n- (2026-11-02) User is shopping for a used hybrid around $15k.\n\n## Important dates\n- My birthday is March 3.\n\n## Notes\n- Scheduled “Family Dinner” — Today 14:00–17:00\n- Removed from the calendar: “Dentist”\n- Decided to skip the gym membership.\n\n## Recent context\n- (2026-12-05) Car search with a $15k budget and adaptive cruise.\n\n## Gardening\n- Tomatoes need staking in June.\n";

    const THREAD_MD: &str = "# Chemistry tutor — memory\n\n## Purpose\n- Help me prepare for the AP chemistry exam\n\n## Notes\n- Scored 62% on the unit 3 quiz.\n";

    fn write_legacy(dir: &Path) {
        fs::write(dir.join("memory/sam.md"), MAIN_MD).unwrap();
        fs::write(dir.join("memory/sam.th_chem.md"), THREAD_MD).unwrap();
    }

    fn all_entries(ms: &MemStore) -> Vec<super::super::model::Entry> {
        ms.txn("sam", |t| t.all_entries()).unwrap()
    }

    #[test]
    fn migration_keeps_every_legacy_bullet_verbatim_and_invents_nothing() {
        let dir = tmp("verbatim");
        write_legacy(&dir);
        let before_main = fs::read(dir.join("memory/sam.md")).unwrap();
        let before_thread = fs::read(dir.join("memory/sam.th_chem.md")).unwrap();
        let mtime_before = fs::metadata(dir.join("memory/sam.md")).unwrap().modified().unwrap();
        let ms = MemStore::new(&dir).with_now(1_800_000_000);
        assert_eq!(crate::memstore::with_active_at(&ms, "sam", |_| Ok(())).unwrap().unwrap(), ());
        let m = ms.txn("sam", |t| read_manifest(t)).unwrap();
        assert!(m.primary && m.validated, "{m:?}");
        assert_eq!(m.sources.len(), 2);
        assert!(m.sources.values().all(|r| r.state == "validated" && r.validation.ok));

        let entries = all_entries(&ms);
        let expect: Vec<(&str, &str)> = vec![
            ("general", "Preferred name: Sam"),
            ("general", "Lives in Chicago and works as a nurse."),
            ("general", "Reply style: short and conversational"),
            ("general", "Prefers explanations that are visual."),
            ("general", "Sister Ana lives in Denver."),
            ("general", "Run a half marathon in April."),
            ("general", "(2026-11-02) User is shopping for a used hybrid around $15k."),
            ("general", "My birthday is March 3."),
            ("general", "Scheduled “Family Dinner” — Today 14:00–17:00"),
            ("general", "Removed from the calendar: “Dentist”"),
            ("general", "Decided to skip the gym membership."),
            ("general", "(2026-12-05) Car search with a $15k budget and adaptive cruise."),
            ("general", "Tomatoes need staking in June."),
            ("th_chem", "Help me prepare for the AP chemistry exam"),
            ("th_chem", "Scored 62% on the unit 3 quiz."),
        ];
        assert_eq!(entries.len(), expect.len(), "one entry per bullet, nothing extra");
        for (scope, text) in &expect {
            let e = entries
                .iter()
                .find(|e| e.text == *text)
                .unwrap_or_else(|| panic!("bullet missing verbatim: {text}"));
            assert_eq!(e.scope, *scope, "{text}");
            assert_eq!(e.source.kind, SourceKind::Migration);
            // Keywords come only from words in the text.
            let low = e.text.to_lowercase();
            for k in &e.keywords {
                assert!(low.contains(k.as_str()), "keyword {k} is not in “{text}”");
            }
            assert!(e.model_keywords.is_empty(), "nothing was supplied by a model");
            assert_eq!(e.migrated_from.as_ref().unwrap().norm_hash, text::sha_hex(&text::norm_fact(text)));
        }
        let by = |t: &str| entries.iter().find(|e| e.text == t).unwrap();
        assert_eq!((by("Preferred name: Sam").category.as_str(), by("Preferred name: Sam").subcategory.as_str()), ("core", "about"));
        assert!(by("Preferred name: Sam").pinned && by("Reply style: short and conversational").pinned);
        assert!(!by("Sister Ana lives in Denver.").pinned);
        assert_eq!(by("Run a half marathon in April.").category, "working");
        assert_eq!(by("My birthday is March 3.").category, "episodic");
        assert_eq!(by("Decided to skip the gym membership.").subcategory, "notes");
        assert!(by("(2026-12-05) Car search with a $15k budget and adaptive cruise.").temporal.is_temporary());
        let garden = by("Tomatoes need staking in June.");
        assert_eq!((garden.category.as_str(), garden.subcategory.as_str()), ("core", "uncategorised"));
        assert_eq!(garden.migrated_from.as_ref().unwrap().section, "Gardening");
        // The date prefix is kept in the text and parsed into created_at.
        let dated = by("(2026-11-02) User is shopping for a used hybrid around $15k.");
        assert_eq!(dated.created_at, crate::memstore::store::parse_date_ts("2026-11-02").unwrap());
        // Calendar action notes are stored but archived: the calendar is authoritative.
        for t in ["Scheduled “Family Dinner” — Today 14:00–17:00", "Removed from the calendar: “Dentist”"] {
            let e = by(t);
            assert_eq!(e.status, Status::Archived, "{t}");
            assert_eq!(e.archived_reason.as_deref(), Some("calendar_note"));
        }
        assert_eq!(by("Decided to skip the gym membership.").status, Status::Active);

        // The originals are untouched: same bytes, same modification time.
        assert_eq!(fs::read(dir.join("memory/sam.md")).unwrap(), before_main);
        assert_eq!(fs::read(dir.join("memory/sam.th_chem.md")).unwrap(), before_thread);
        assert_eq!(fs::metadata(dir.join("memory/sam.md")).unwrap().modified().unwrap(), mtime_before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migration_is_idempotent_and_survives_a_file_change() {
        let dir = tmp("idem");
        write_legacy(&dir);
        let ms = MemStore::new(&dir).with_now(1_800_000_000);
        let run = || {
            migrate_now(&ms, "sam").unwrap();
        };
        run();
        let first: Vec<String> = all_entries(&ms).iter().map(|e| e.id.clone()).collect();
        run();
        run();
        let again: Vec<String> = all_entries(&ms).iter().map(|e| e.id.clone()).collect();
        assert_eq!(first.len(), again.len(), "a rerun never duplicates");
        let mut a = first.clone();
        let mut b = again.clone();
        a.sort();
        b.sort();
        assert_eq!(a, b, "ids are deterministic");

        // The file changes (e.g. restored from a backup with one more bullet).
        let mut changed = MAIN_MD.to_string();
        changed.push_str("- Started learning the cello.\n");
        fs::write(dir.join("memory/sam.md"), &changed).unwrap();
        let m = migrate_now(&ms, "sam").unwrap();
        let rec = &m.sources["memory/sam.md"];
        assert_eq!(rec.created, 1, "only the new bullet is imported: {rec:?}");
        assert_eq!(rec.already_present as usize, rec.bullets as usize - 1);
        assert!(m.primary && rec.state == "validated");
        assert_eq!(all_entries(&ms).len(), first.len() + 1);
        assert!(all_entries(&ms).iter().any(|e| e.text == "Started learning the cello."));
        // The lazy path skips unchanged files by hash without touching the manifest.
        let before = fs::read(dir.join("memstore/sam/migration.json")).unwrap();
        crate::memstore::with_active_at(&ms, "sam", |_| Ok(())).unwrap().unwrap();
        assert_eq!(fs::read(dir.join("memstore/sam/migration.json")).unwrap(), before);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn deleted_entries_are_not_resurrected_and_edited_ones_still_validate() {
        let dir = tmp("tomb");
        write_legacy(&dir);
        let ms = MemStore::new(&dir).with_now(1_800_000_000);
        migrate_now(&ms, "sam").unwrap();
        let entries = all_entries(&ms);
        let gym = entries.iter().find(|e| e.text.contains("gym")).unwrap().id.clone();
        let nurse = entries.iter().find(|e| e.text.contains("nurse")).unwrap().id.clone();
        ms.txn("sam", |t| {
            t.delete(&gym, "user_edit")?;
            t.update(
                &nurse,
                crate::memstore::store::EntryPatch {
                    text: Some("Lives in Chicago and works night shifts as a nurse.".into()),
                    ..Default::default()
                },
            )?;
            Ok(())
        })
        .unwrap();
        // The legacy file changes, forcing a re-import of everything in it.
        let mut changed = MAIN_MD.to_string();
        changed.push_str("- Started learning the cello.\n");
        fs::write(dir.join("memory/sam.md"), &changed).unwrap();
        let m = migrate_now(&ms, "sam").unwrap();
        let rec = &m.sources["memory/sam.md"];
        assert!(m.primary && rec.state == "validated", "{rec:?}");
        assert_eq!(rec.skipped_tombstoned, 1);
        let after = all_entries(&ms);
        assert!(!after.iter().any(|e| e.text.contains("gym")), "deleted facts stay deleted");
        assert!(after.iter().any(|e| e.text == "Lives in Chicago and works night shifts as a nurse."));
        assert!(!after.iter().any(|e| e.text == "Lives in Chicago and works as a nurse."), "the edit is not undone");
        assert_eq!(after.iter().filter(|e| e.text.contains("cello")).count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_user_without_legacy_files_starts_on_the_store() {
        let dir = tmp("fresh");
        let ms = MemStore::new(&dir);
        assert!(crate::memstore::with_active_at(&ms, "newbie", |_| Ok(())).is_some());
        let m = ms.txn("newbie", |t| read_manifest(t)).unwrap();
        assert!(m.primary && m.sources.is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unvalidated_store_is_not_primary_and_is_retried() {
        let dir = tmp("retry");
        // A source whose import cannot be validated: pretend the manifest already marks it failed.
        write_legacy(&dir);
        let ms = MemStore::new(&dir).with_now(1_800_000_000);
        // Break validation by making the import unable to create the first entry: a tombstone-free
        // way is a corrupt segment file that cannot be parsed.
        fs::create_dir_all(dir.join("memstore/sam")).unwrap();
        fs::write(dir.join("memstore/sam/general.json"), "{ not json").unwrap();
        assert!(
            crate::memstore::with_active_at(&ms, "sam", |_| Ok(())).is_none(),
            "a store that cannot be read must not become primary"
        );
        // Repair it: the next request retries and succeeds.
        fs::remove_file(dir.join("memstore/sam/general.json")).unwrap();
        assert!(crate::memstore::with_active_at(&ms, "sam", |_| Ok(())).is_some());
        assert_eq!(all_entries(&ms).iter().filter(|e| e.scope == "general").count(), 13);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn ids_are_deterministic() {
        assert_eq!(
            legacy_id("general", "About", "sam lives in chicago"),
            legacy_id("general", "about", "sam lives in chicago")
        );
        assert_ne!(
            legacy_id("general", "About", "x y"),
            legacy_id("th_a", "About", "x y")
        );
    }
}
