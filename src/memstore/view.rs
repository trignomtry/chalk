//! The Markdown view of one scope, and reconciling an edited view back into entries.
//!
//! `GET /api/memory-file` renders a scope as Markdown grouped `## category / subcategory`.
//! `POST /api/memory-file` reads the edited text back: a line that is gone is deleted (by an
//! explicit user edit, with a tombstone), a new line becomes a `user_edit` entry filed under
//! its heading, an unchanged line is left alone, and nothing outside the edited scope (or
//! outside the lines the person was shown) is ever touched.

use std::{collections::HashSet, io};

use super::{
    index::category_rank,
    migrate::{map_section, parse_legacy},
    model::{CORE, Entry, NewEntry, Source, SourceKind, canon_category},
    store::{AddOptions, EntryPatch, Txn},
    text,
};

pub struct View {
    pub content: String,
    pub facts: usize,
}

/// Render the active entries of one scope.
pub fn render(entries: &[Entry], scope: &str, now: i64, name: &str, title: Option<&str>) -> View {
    let mut groups: std::collections::BTreeMap<(usize, String, String), Vec<&Entry>> =
        std::collections::BTreeMap::new();
    for e in entries {
        if e.scope != scope || e.is_hidden(now) {
            continue;
        }
        groups
            .entry((category_rank(&e.category), e.category.clone(), e.subcategory.clone()))
            .or_default()
            .push(e);
    }
    let mut s = String::new();
    match title {
        Some(t) => s.push_str(&format!("# {t} — memory\n\n")),
        None => s.push_str("# Memory\n\n"),
    }
    s.push_str(&format!(
        "> What Chalk remembers about {name}{}. Organised by topic: each `##` heading is a category / subcategory. Delete a line to forget it; add a line under a heading to remember it.\n\n",
        if title.is_some() { " in this thread" } else { "" }
    ));
    let mut facts = 0;
    for ((_, cat, sub), mut es) in groups {
        es.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        if sub.is_empty() {
            s.push_str(&format!("## {cat}\n"));
        } else {
            s.push_str(&format!("## {cat} / {sub}\n"));
        }
        for e in es {
            // One fact per line: the view is line-based.
            let line: String = e.text.split_whitespace().collect::<Vec<_>>().join(" ");
            s.push_str(&format!("- {line}\n"));
            facts += 1;
        }
        s.push('\n');
    }
    View { content: s, facts }
}

/// Where a heading in the view files its lines: `category / subcategory`, a bare category, a
/// legacy section name, or (new heading) `core/<heading>`.
pub fn heading_target(h: &str) -> (String, String) {
    let h = h.trim();
    if let Some((c, s)) = h.split_once(" / ") {
        return (canon_category(c), text::slug_path(s));
    }
    let low = text::slug(h);
    if matches!(low.as_str(), "core" | "working" | "episodic" | "subject" | "project") {
        return (low, String::new());
    }
    let m = map_section(h);
    if !(m.category == CORE && m.subcategory == "uncategorised") {
        return (m.category.to_string(), m.subcategory.to_string());
    }
    if h.is_empty() {
        return (CORE.to_string(), "uncategorised".to_string());
    }
    (CORE.to_string(), text::slug_path(h))
}

#[derive(Clone, Debug)]
struct Line {
    norm: String,
    text: String,
    target: (String, String),
}

fn parse_view(content: &str) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let mut seen = HashSet::new();
    for item in parse_legacy(content) {
        let norm = text::norm_fact(&item.text);
        if norm.is_empty() || !seen.insert(norm.clone()) {
            continue;
        }
        out.push(Line {
            norm,
            text: item.text,
            target: heading_target(&item.section),
        });
    }
    out
}

fn jaccard(a: &str, b: &str) -> f32 {
    let sa: HashSet<String> = text::content_stems(a).into_iter().collect();
    let sb: HashSet<String> = text::content_stems(b).into_iter().collect();
    if sa.is_empty() || sb.is_empty() {
        return 0.0;
    }
    sa.intersection(&sb).count() as f32 / sa.union(&sb).count() as f32
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Reconciled {
    pub added: usize,
    pub removed: usize,
    pub updated: usize,
    pub unchanged: usize,
}

/// Apply an edited view to a scope. `base` is the text the person started from (when the client
/// sends it), so lines the model added in the meantime are not mistaken for deletions.
/// Returns `Err(message)` for an edit that would silently wipe the scope.
pub fn reconcile(
    t: &mut Txn,
    scope: &str,
    posted: &str,
    base: Option<&str>,
) -> io::Result<Result<Reconciled, String>> {
    let now = t.now();
    let posted_lines = parse_view(posted);
    let posted_norms: HashSet<String> = posted_lines.iter().map(|l| l.norm.clone()).collect();
    let shown: Vec<Entry> = t
        .load(scope)?
        .entries
        .iter()
        .filter(|e| !e.is_hidden(now))
        .cloned()
        .collect();
    let shown_norms: HashSet<String> = shown.iter().map(|e| e.norm()).collect();
    let base_norms: HashSet<String> = match base {
        Some(b) => parse_view(b).into_iter().map(|l| l.norm).collect(),
        None => shown_norms.clone(),
    };
    let removed_candidates: Vec<&Entry> = shown
        .iter()
        .filter(|e| {
            let n = e.norm();
            base_norms.contains(&n) && !posted_norms.contains(&n)
        })
        .collect();
    if posted_lines.is_empty() && !removed_candidates.is_empty() {
        return Ok(Err(
            "That would remove every memory line in this scope. If you really want to clear it, use “Clear memory” instead."
                .into(),
        ));
    }
    let mut result = Reconciled::default();

    // New lines: posted but not currently stored in this scope.
    let mut additions: Vec<&Line> = posted_lines
        .iter()
        .filter(|l| !shown_norms.contains(&l.norm))
        .collect();
    let mut used_add: HashSet<String> = HashSet::new();

    // An edited line is a removed line plus a similar new one under the same heading: keep the
    // entry (id, history, keywords) and change its text.
    let mut to_delete: Vec<&Entry> = Vec::new();
    for r in &removed_candidates {
        let mut best: Option<(usize, f32)> = None;
        for (i, a) in additions.iter().enumerate() {
            if used_add.contains(&a.norm) {
                continue;
            }
            if a.target != (r.category.clone(), r.subcategory.clone()) {
                continue;
            }
            let j = jaccard(r.body(), text::strip_date_prefix(&a.text));
            if j >= 0.5 && best.is_none_or(|(_, b)| j > b) {
                best = Some((i, j));
            }
        }
        match best {
            Some((i, _)) => {
                let a = additions[i];
                used_add.insert(a.norm.clone());
                t.update(
                    &r.id,
                    EntryPatch {
                        text: Some(a.text.clone()),
                        ..Default::default()
                    },
                )?;
                t.clear_tombstone(&a.norm)?;
                result.updated += 1;
            }
            None => to_delete.push(r),
        }
    }
    for e in to_delete {
        t.delete(&e.id, "user_edit")?;
        result.removed += 1;
    }
    additions.retain(|a| !used_add.contains(&a.norm));
    for a in additions {
        let mut n = NewEntry::new(
            scope,
            &a.target.0,
            &a.target.1,
            &a.text,
            Source::new(SourceKind::UserEdit, scope),
        );
        n.created_at = None;
        t.clear_tombstone(&a.norm)?;
        let r = t.add(
            n,
            AddOptions {
                respect_tombstones: false,
                dedupe: false,
            },
        )?;
        if r.kind == super::store::AddKind::Created {
            result.added += 1;
        }
    }

    // Lines that moved under another heading are re-filed.
    for l in &posted_lines {
        if let Some(e) = shown.iter().find(|e| e.norm() == l.norm)
            && (e.category.clone(), e.subcategory.clone()) != l.target
            && !(l.target.0 == CORE && l.target.1 == "uncategorised")
        {
            t.update(
                &e.id,
                EntryPatch {
                    category: Some(l.target.0.clone()),
                    subcategory: Some(l.target.1.clone()),
                    ..Default::default()
                },
            )?;
            result.updated += 1;
        } else if shown.iter().any(|e| e.norm() == l.norm) {
            result.unchanged += 1;
        }
    }
    Ok(Ok(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memstore::store::MemStore;

    fn tmp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chalk-view-{name}-{}-{}",
            std::process::id(),
            crate::learner::new_id("t")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn add(t: &mut Txn, scope: &str, cat: &str, sub: &str, text: &str) {
        t.add(
            NewEntry::new(scope, cat, sub, text, Source::new(SourceKind::Tool, scope)),
            AddOptions::default(),
        )
        .unwrap();
    }

    fn view_of(ms: &MemStore, scope: &str) -> String {
        ms.txn("sam", |t| {
            let all = t.all_entries()?;
            Ok(render(&all, scope, t.now(), "Sam", None).content)
        })
        .unwrap()
    }

    #[test]
    fn render_edit_reconcile_round_trips() {
        let dir = tmp("rt");
        let ms = MemStore::new(&dir).with_now(5_000_000);
        ms.txn("sam", |t| {
            add(t, "general", "core", "about", "Preferred name: Sam");
            add(t, "general", "core", "preferences", "Prefers short answers.");
            add(t, "general", "working", "car-shopping", "Shopping for a used hybrid around $15k.");
            add(t, "th_a", "subject", "chemistry", "Thread-only chemistry fact about moles.");
            add(t, "shared", "core", "people", "Sister is named Ana.");
            Ok(())
        })
        .unwrap();
        let v1 = view_of(&ms, "general");
        assert!(v1.contains("## core / about"));
        assert!(v1.contains("## working / car-shopping"));
        assert!(!v1.contains("chemistry fact"), "other scopes are not shown");
        assert!(!v1.contains("Sister"), "shared is not part of the main view");

        // Unchanged: nothing happens.
        let r = ms.txn("sam", |t| reconcile(t, "general", &v1, None)).unwrap().unwrap();
        assert_eq!((r.added, r.removed, r.updated), (0, 0, 0));

        // Edit: remove one line, reword one, add one under a new heading, move one.
        let edited = v1
            .replace("- Prefers short answers.\n", "")
            .replace("around $15k", "around $16k")
            .replace(
                "## working / car-shopping",
                "## working / car-shopping\n- Wants adaptive cruise control.",
            );
        let edited = format!("{edited}\n## Hobbies\n- Pottery on Sundays\n");
        let r = ms.txn("sam", |t| reconcile(t, "general", &edited, None)).unwrap().unwrap();
        assert_eq!(r.removed, 1, "{r:?}");
        assert_eq!(r.updated, 1, "reworded line keeps its entry: {r:?}");
        assert_eq!(r.added, 2, "{r:?}");
        let v2 = view_of(&ms, "general");
        assert!(!v2.contains("short answers"));
        assert!(v2.contains("$16k") && !v2.contains("$15k"));
        assert!(v2.contains("adaptive cruise"));
        assert!(v2.contains("## core / hobbies") && v2.contains("Pottery on Sundays"));
        // Other scopes survived untouched.
        ms.txn("sam", |t| {
            assert_eq!(t.load("th_a")?.entries.len(), 1);
            assert_eq!(t.load("shared")?.entries.len(), 1);
            assert!(t.is_tombstoned(&text::norm_fact("Prefers short answers."))?);
            Ok(())
        })
        .unwrap();
        // The reworded line is the same entry (id kept), now user-edited text.
        let again = ms.txn("sam", |t| reconcile(t, "general", &v2, None)).unwrap().unwrap();
        assert_eq!((again.added, again.removed, again.updated), (0, 0, 0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_stale_editor_does_not_delete_what_the_model_added_meanwhile() {
        let dir = tmp("stale");
        let ms = MemStore::new(&dir).with_now(5_000_000);
        ms.txn("sam", |t| {
            add(t, "general", "episodic", "notes", "Visited the dentist office downtown.");
            Ok(())
        })
        .unwrap();
        let base = view_of(&ms, "general");
        ms.txn("sam", |t| {
            add(t, "general", "episodic", "notes", "Started learning the cello this week.");
            Ok(())
        })
        .unwrap();
        // The person saved without touching anything: a view loaded before the new fact.
        let r = ms
            .txn("sam", |t| reconcile(t, "general", &base, Some(&base)))
            .unwrap()
            .unwrap();
        assert_eq!(r.removed, 0);
        assert!(view_of(&ms, "general").contains("cello"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn emptying_the_editor_is_refused_not_applied() {
        let dir = tmp("empty");
        let ms = MemStore::new(&dir).with_now(5_000_000);
        ms.txn("sam", |t| {
            add(t, "general", "core", "about", "Preferred name: Sam");
            Ok(())
        })
        .unwrap();
        let r = ms.txn("sam", |t| reconcile(t, "general", "  \n", None)).unwrap();
        assert!(r.is_err());
        assert!(view_of(&ms, "general").contains("Sam"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn headings_map_to_categories() {
        assert_eq!(heading_target("core / about"), ("core".into(), "about".into()));
        assert_eq!(heading_target("subject / chemistry/unit-3"), ("subject".into(), "chemistry/unit-3".into()));
        assert_eq!(heading_target("Goals & projects"), ("working".into(), "goals".into()));
        assert_eq!(heading_target("Working"), ("working".into(), String::new()));
        assert_eq!(heading_target("Hobbies"), ("core".into(), "hobbies".into()));
    }
}
