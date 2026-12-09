//! Who may read what.
//!
//! * A sub-thread reads its own scope, everything `shared`, and the person's core profile
//!   (non-sealed `core` entries of the main scope). It never reads another sub-thread.
//! * The main thread reads the main scope and `shared`, and may additionally read other
//!   sub-threads' `thread`-visibility entries on demand, or automatically when the request
//!   clearly concerns that thread's subject (decided by the retriever).
//! * Heartbeat, daily and other background contexts read only the main scope and `shared`.
//! * `sealed` entries are returned only to the thread that owns them.
//! * Archived (or unknown) threads' entries are readable only by explicit user action
//!   (`Reader::user`), never by the model.

use super::{
    model::{Entry, GENERAL, SHARED, Visibility, is_thread_scope, norm_scope},
    text,
};

#[derive(Clone, Debug, Default)]
pub struct ThreadInfo {
    pub id: String,
    pub title: String,
    pub purpose: String,
    pub archived: bool,
}

/// Everything a reader could possibly see, loaded once: all entries (including hidden ones,
/// which the retriever skips) and what is known about the threads.
#[derive(Clone, Debug, Default)]
pub struct Corpus {
    pub entries: Vec<Entry>,
    pub threads: Vec<ThreadInfo>,
}

impl Corpus {
    pub fn thread(&self, id: &str) -> Option<&ThreadInfo> {
        self.threads.iter().find(|t| t.id == id)
    }

    /// A human label for a scope.
    pub fn label(&self, scope: &str) -> String {
        match scope {
            GENERAL => "main".to_string(),
            SHARED => "shared".to_string(),
            other => self
                .thread(other)
                .map(|t| t.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| other.to_string()),
        }
    }

    /// Find a thread by id, exact title or a title that contains the reference.
    pub fn resolve_thread(&self, reference: &str, include_archived: bool) -> Option<String> {
        let r = reference.trim();
        let r = r.strip_prefix("thread:").unwrap_or(r).trim();
        if r.is_empty() {
            return None;
        }
        let live = |t: &&ThreadInfo| include_archived || !t.archived;
        if let Some(t) = self.threads.iter().filter(live).find(|t| t.id == r) {
            return Some(t.id.clone());
        }
        let want = text::normalize(r);
        if let Some(t) = self
            .threads
            .iter()
            .filter(live)
            .find(|t| text::normalize(&t.title) == want)
        {
            return Some(t.id.clone());
        }
        self.threads
            .iter()
            .filter(live)
            .find(|t| {
                let tn = text::normalize(&t.title);
                !want.is_empty() && (tn.contains(&want) || want.contains(&tn) && !tn.is_empty())
            })
            .map(|t| t.id.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReaderKind {
    Main,
    Thread(String),
    Background,
}

#[derive(Clone, Debug)]
pub struct Reader {
    pub kind: ReaderKind,
    /// The person themselves is looking (the memory settings): archived threads are readable.
    pub allow_archived: bool,
}

impl Reader {
    pub fn main() -> Self {
        Self {
            kind: ReaderKind::Main,
            allow_archived: false,
        }
    }

    pub fn background() -> Self {
        Self {
            kind: ReaderKind::Background,
            allow_archived: false,
        }
    }

    /// `general` / empty is the main thread; anything else a sub-thread.
    pub fn for_thread(thread_id: &str) -> Self {
        let scope = norm_scope(thread_id);
        if scope == GENERAL {
            Self::main()
        } else {
            Self {
                kind: ReaderKind::Thread(scope),
                allow_archived: false,
            }
        }
    }

    /// The same reader acting on the person's explicit request.
    pub fn user(mut self) -> Self {
        self.allow_archived = true;
        self
    }

    pub fn is_main(&self) -> bool {
        self.kind == ReaderKind::Main
    }

    /// The scope this reader writes to and treats as "this thread".
    pub fn own_scope(&self) -> Option<&str> {
        match &self.kind {
            ReaderKind::Main => Some(GENERAL),
            ReaderKind::Thread(t) => Some(t.as_str()),
            ReaderKind::Background => None,
        }
    }

    /// Entries every reader of this kind may read without any special request.
    pub fn baseline(&self, e: &Entry) -> bool {
        if e.visibility == Visibility::Shared || e.scope == SHARED {
            return true;
        }
        match &self.kind {
            ReaderKind::Main => e.scope == GENERAL,
            ReaderKind::Thread(t) => {
                e.scope == *t
                    || (e.scope == GENERAL
                        && e.visibility != Visibility::Sealed
                        && e.category == super::model::CORE)
            }
            ReaderKind::Background => e.scope == GENERAL && e.visibility != Visibility::Sealed,
        }
    }

    /// Another sub-thread's entry, readable by the main thread when it asks (or when the
    /// request is clearly about that thread). Sealed entries never; archived threads only on
    /// the person's explicit request.
    pub fn cross(&self, e: &Entry, corpus: &Corpus) -> bool {
        if !self.is_main() || !is_thread_scope(&e.scope) || e.visibility != Visibility::Thread {
            return false;
        }
        match corpus.thread(&e.scope) {
            Some(t) => self.allow_archived || !t.archived,
            None => self.allow_archived,
        }
    }

    /// May this reader read this entry at all (ignoring topical relevance)?
    pub fn may_read(&self, e: &Entry, corpus: &Corpus) -> bool {
        self.baseline(e)
            || self.cross(e, corpus)
            || (self.allow_archived && e.visibility != Visibility::Sealed && is_thread_scope(&e.scope) && self.is_main())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memstore::model::*;

    fn e(scope: &str, cat: &str, vis: Visibility) -> Entry {
        Entry {
            id: format!("{scope}-{cat}-{}", vis.as_str()),
            scope: scope.into(),
            category: cat.into(),
            subcategory: String::new(),
            title: None,
            text: "x".into(),
            summary: None,
            keywords: vec![],
            source: Source::default(),
            created_at: 0,
            updated_at: 0,
            last_used_at: 0,
            use_count: 0,
            temporal: Temporal::LongTerm,
            visibility: vis,
            refs: vec![],
            pinned: false,
            migrated_from: None,
            status: Status::Active,
            archived_reason: None,
            origin_scope: None,
            model_keywords: vec![],
        }
    }

    fn corpus() -> Corpus {
        Corpus {
            entries: vec![],
            threads: vec![
                ThreadInfo { id: "th_a".into(), title: "Chemistry tutor".into(), ..Default::default() },
                ThreadInfo { id: "th_b".into(), title: "Spanish".into(), ..Default::default() },
                ThreadInfo { id: "th_old".into(), title: "Old".into(), archived: true, ..Default::default() },
            ],
        }
    }

    #[test]
    fn sub_threads_read_own_shared_and_core_only() {
        let c = corpus();
        let r = Reader::for_thread("th_a");
        assert!(r.may_read(&e("th_a", "subject", Visibility::Thread), &c));
        assert!(r.may_read(&e("th_a", "subject", Visibility::Sealed), &c));
        assert!(r.may_read(&e("shared", "core", Visibility::Shared), &c));
        assert!(r.may_read(&e("general", "core", Visibility::Thread), &c));
        assert!(!r.may_read(&e("general", "working", Visibility::Thread), &c));
        assert!(!r.may_read(&e("general", "core", Visibility::Sealed), &c));
        assert!(!r.may_read(&e("th_b", "subject", Visibility::Thread), &c));
        assert!(!r.may_read(&e("th_b", "subject", Visibility::Sealed), &c));
    }

    #[test]
    fn main_reads_threads_on_demand_but_never_sealed_or_archived() {
        let c = corpus();
        let r = Reader::main();
        assert!(r.baseline(&e("general", "working", Visibility::Thread)));
        assert!(!r.baseline(&e("th_a", "subject", Visibility::Thread)));
        assert!(r.cross(&e("th_a", "subject", Visibility::Thread), &c));
        assert!(!r.cross(&e("th_a", "subject", Visibility::Sealed), &c));
        assert!(!r.cross(&e("th_old", "subject", Visibility::Thread), &c));
        assert!(!r.cross(&e("th_unknown", "subject", Visibility::Thread), &c));
        let user = Reader::main().user();
        assert!(user.cross(&e("th_old", "subject", Visibility::Thread), &c));
        assert!(!user.cross(&e("th_old", "subject", Visibility::Sealed), &c));
    }

    #[test]
    fn background_reads_main_and_shared_only() {
        let c = corpus();
        let r = Reader::background();
        assert!(r.may_read(&e("general", "working", Visibility::Thread), &c));
        assert!(r.may_read(&e("shared", "core", Visibility::Shared), &c));
        assert!(!r.may_read(&e("general", "core", Visibility::Sealed), &c));
        assert!(!r.may_read(&e("th_a", "subject", Visibility::Thread), &c));
    }

    #[test]
    fn threads_resolve_by_id_or_title() {
        let c = corpus();
        assert_eq!(c.resolve_thread("th_a", false).as_deref(), Some("th_a"));
        assert_eq!(c.resolve_thread("chemistry", false).as_deref(), Some("th_a"));
        assert_eq!(c.resolve_thread("thread:Spanish", false).as_deref(), Some("th_b"));
        assert_eq!(c.resolve_thread("old", false), None);
        assert_eq!(c.resolve_thread("old", true).as_deref(), Some("th_old"));
    }
}
