//! The data model of the hierarchical memory store.

use serde::{Deserialize, Serialize};

use super::text;

/// The main conversation's scope. (Legacy code used the empty string; both mean this.)
pub const GENERAL: &str = "general";
/// Entries available to every thread.
pub const SHARED: &str = "shared";

pub const CORE: &str = "core";
pub const SUBJECT: &str = "subject";
pub const EPISODIC: &str = "episodic";
pub const WORKING: &str = "working";
pub const PROJECT: &str = "project";

/// Known categories, in display order. The set is open: any other slug is a valid category.
pub const KNOWN_CATEGORIES: [&str; 5] = [CORE, WORKING, EPISODIC, SUBJECT, PROJECT];

/// Normalise a scope id. `""`, `general` and `main` are the main thread; anything else is a
/// sanitised thread id (`th_…`) or `shared`.
pub fn norm_scope(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() || t == GENERAL || t == "main" {
        return GENERAL.to_string();
    }
    let t = t.strip_prefix("thread:").unwrap_or(t);
    let cleaned: String = t
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(80)
        .collect();
    if cleaned.is_empty() || cleaned == GENERAL {
        GENERAL.to_string()
    } else {
        cleaned
    }
}

/// True for `th_…` style sub-thread scopes.
pub fn is_thread_scope(scope: &str) -> bool {
    scope != GENERAL && scope != SHARED
}

/// Map free-form category words onto the known ones; unknown words become slugs.
pub fn canon_category(s: &str) -> String {
    let slug = text::slug(s);
    match slug.as_str() {
        "" => EPISODIC.to_string(),
        "core" | "long-term" | "longterm" | "profile" | "identity" | "background" | "about"
        | "preferences" | "preference" => CORE.to_string(),
        "subject" | "subjects" | "knowledge" | "topic" | "topics" | "expertise" => {
            SUBJECT.to_string()
        }
        "episodic" | "event" | "events" | "history" | "decisions" | "outcomes" | "episode" => {
            EPISODIC.to_string()
        }
        "working" | "current" | "tasks" | "plans" | "in-progress" | "active" => {
            WORKING.to_string()
        }
        "project" | "projects" | "coding" | "code" | "build" | "dev" => PROJECT.to_string(),
        _ => slug,
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    #[default]
    Tool,
    Capture,
    Migration,
    UserEdit,
    Summary,
    Promotion,
    Seed,
    /// Brought over from another assistant (`import.rs`).
    Import,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SourceKind::Tool => "tool",
            SourceKind::Capture => "capture",
            SourceKind::Migration => "migration",
            SourceKind::UserEdit => "user_edit",
            SourceKind::Summary => "summary",
            SourceKind::Promotion => "promotion",
            SourceKind::Seed => "seed",
            SourceKind::Import => "import",
        }
    }

    /// Sources that the machine produced by itself and may therefore refine in place.
    pub fn is_automatic(self) -> bool {
        matches!(
            self,
            SourceKind::Tool | SourceKind::Capture | SourceKind::Summary
        )
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    #[serde(default)]
    pub kind: SourceKind,
    /// The thread the fact originated in (`general` or a `th_…` id).
    #[serde(default)]
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
}

impl Source {
    pub fn new(kind: SourceKind, thread: &str) -> Self {
        Self {
            kind,
            thread: norm_scope(thread),
            message_id: None,
            turn: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Temporal {
    #[default]
    LongTerm,
    Temporary {
        #[serde(default, rename = "expiresAt", skip_serializing_if = "Option::is_none")]
        expires_at: Option<i64>,
    },
}

impl Temporal {
    pub fn temporary_for_days(now: i64, days: i64) -> Self {
        Temporal::Temporary {
            expires_at: Some(now + days.max(1) * 86_400),
        }
    }

    pub fn is_temporary(&self) -> bool {
        matches!(self, Temporal::Temporary { .. })
    }

    pub fn expires_at(&self) -> Option<i64> {
        match self {
            Temporal::Temporary { expires_at } => *expires_at,
            Temporal::LongTerm => None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    /// Private to its thread; the main thread may search it on demand.
    #[default]
    Thread,
    /// Available to every thread.
    Shared,
    /// Strictly the owning thread; never retrieved anywhere else.
    Sealed,
}

impl Visibility {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "thread" | "private" | "this" => Some(Visibility::Thread),
            "shared" | "global" | "all" | "public" => Some(Visibility::Shared),
            "sealed" | "secret" | "strict" => Some(Visibility::Sealed),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Visibility::Thread => "thread",
            Visibility::Shared => "shared",
            Visibility::Sealed => "sealed",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Active,
    /// Hidden from retrieval and views but never destroyed (expired, superseded, or a stale
    /// calendar note from a legacy file).
    Archived,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedFrom {
    /// Legacy file, relative to the learners directory (`memory/<user>.md`).
    pub file: String,
    /// The `##` heading the bullet sat under.
    pub section: String,
    /// SHA-256 of the normalised bullet text. Survives later edits of the entry.
    pub norm_hash: String,
    /// SHA-256 of the whole legacy file at import time.
    #[serde(default)]
    pub file_hash: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub scope: String,
    pub category: String,
    #[serde(default)]
    pub subcategory: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The fact, verbatim.
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    /// The keywords the model supplied when it wrote the fact (a subset of `keywords`). They
    /// are its own statement of what the fact relates to and drive cross-category retrieval.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_keywords: Vec<String>,
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub last_used_at: i64,
    #[serde(default)]
    pub use_count: u32,
    #[serde(default)]
    pub temporal: Temporal,
    #[serde(default)]
    pub visibility: Visibility,
    #[serde(default)]
    pub refs: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrated_from: Option<MigratedFrom>,
    #[serde(default)]
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_reason: Option<String>,
    /// Set when the entry was promoted out of a thread: where it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_scope: Option<String>,
}

impl Entry {
    pub fn is_expired(&self, now: i64) -> bool {
        self.temporal.expires_at().is_some_and(|t| t <= now)
    }

    /// Hidden from retrieval and views (archived, or a temporary entry past its expiry).
    pub fn is_hidden(&self, now: i64) -> bool {
        self.status == Status::Archived || self.is_expired(now)
    }

    /// The text that is indexed and matched: the fact without its capture-date prefix.
    pub fn body(&self) -> &str {
        text::strip_date_prefix(&self.text)
    }

    pub fn norm(&self) -> String {
        text::norm_fact(&self.text)
    }

    /// `category/subcategory`.
    pub fn node(&self) -> String {
        if self.subcategory.is_empty() {
            self.category.clone()
        } else {
            format!("{}/{}", self.category, self.subcategory)
        }
    }

    /// A short line for lists: the title, summary or the start of the text.
    pub fn gist(&self, max: usize) -> String {
        if let Some(t) = self.title.as_deref().filter(|t| !t.trim().is_empty()) {
            return text::truncate_chars(t, max);
        }
        if let Some(s) = self.summary.as_deref().filter(|t| !t.trim().is_empty()) {
            return text::truncate_chars(s, max);
        }
        text::first_sentence(&self.text, max)
    }
}

/// An entry to be created. Everything except `scope`, `category` and `text` is optional.
#[derive(Clone, Debug)]
pub struct NewEntry {
    pub id: Option<String>,
    pub scope: String,
    pub category: String,
    pub subcategory: String,
    pub title: Option<String>,
    pub text: String,
    pub summary: Option<String>,
    pub keywords: Vec<String>,
    pub source: Source,
    pub temporal: Temporal,
    pub visibility: Visibility,
    pub pinned: Option<bool>,
    pub refs: Vec<String>,
    pub created_at: Option<i64>,
    pub migrated_from: Option<MigratedFrom>,
    pub status: Status,
    pub archived_reason: Option<String>,
}

impl NewEntry {
    pub fn new(scope: &str, category: &str, subcategory: &str, text: &str, source: Source) -> Self {
        Self {
            id: None,
            scope: norm_scope(scope),
            category: canon_category(category),
            subcategory: text::slug_path(subcategory),
            title: None,
            text: text.trim().to_string(),
            summary: None,
            keywords: Vec::new(),
            source,
            temporal: Temporal::LongTerm,
            visibility: Visibility::Thread,
            pinned: None,
            refs: Vec::new(),
            created_at: None,
            migrated_from: None,
            status: Status::Active,
            archived_reason: None,
        }
    }
}

/// Merge model-supplied keywords with ones extracted from the text. Model keywords come
/// first. Everything is lower-case, deduplicated by stem and capped.
pub fn merge_keywords(supplied: &[String], extracted: Vec<String>, cap: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut stems: Vec<String> = Vec::new();
    for k in supplied.iter().cloned().chain(extracted) {
        let k = k.trim().to_lowercase();
        if k.chars().count() < 2 || k.chars().count() > 40 {
            continue;
        }
        let s = text::stem(&k);
        if stems.contains(&s) {
            continue;
        }
        stems.push(s);
        out.push(k);
        if out.len() >= cap {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_normalise() {
        assert_eq!(norm_scope(""), GENERAL);
        assert_eq!(norm_scope("general"), GENERAL);
        assert_eq!(norm_scope(" th_ab12 "), "th_ab12");
        assert_eq!(norm_scope("thread:th_ab12"), "th_ab12");
        assert_eq!(norm_scope("../../etc"), "etc");
        assert!(is_thread_scope("th_x"));
        assert!(!is_thread_scope(SHARED));
    }

    #[test]
    fn categories_map_known_words_and_keep_new_ones() {
        assert_eq!(canon_category("Preferences"), CORE);
        assert_eq!(canon_category("projects"), PROJECT);
        assert_eq!(canon_category("Health & Fitness"), "health-fitness");
    }

    #[test]
    fn entries_round_trip_through_json() {
        let mut n = NewEntry::new("th_a", "subject", "chemistry/unit-3", "Quiz 62%", Source::new(SourceKind::Tool, "th_a"));
        n.temporal = Temporal::Temporary { expires_at: Some(5) };
        let e = Entry {
            id: "mem_1".into(),
            scope: n.scope.clone(),
            category: n.category.clone(),
            subcategory: n.subcategory.clone(),
            title: None,
            text: n.text.clone(),
            summary: None,
            keywords: vec![],
            source: n.source.clone(),
            created_at: 1,
            updated_at: 1,
            last_used_at: 0,
            use_count: 0,
            temporal: n.temporal,
            visibility: Visibility::Sealed,
            refs: vec![],
            pinned: false,
            migrated_from: None,
            status: Status::Active,
            archived_reason: None,
            origin_scope: None,
            model_keywords: vec![],
        };
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("\"expiresAt\":5"));
        assert!(json.contains("\"visibility\":\"sealed\""));
        let back: Entry = serde_json::from_str(&json).unwrap();
        assert_eq!(back.temporal.expires_at(), Some(5));
        assert!(back.is_expired(6) && !back.is_expired(4));
    }
}
