//! The compact index: a cheap, always-current summary of what memory holds, by
//! category → subcategory. It is derived from the entries (never the other way round), kept
//! per scope, rebuilt incrementally when one scope changes, and small enough to render into
//! every prompt so the model knows what exists without loading it.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use super::model::{Entry, KNOWN_CATEGORIES, Visibility};
use super::text;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Node {
    pub scope: String,
    pub category: String,
    pub subcategory: String,
    /// Active, non-expired entries in this node (sealed ones included).
    pub count: u32,
    /// How many of them are sealed. Hidden from everyone but the owning thread.
    #[serde(default)]
    pub sealed: u32,
    #[serde(default)]
    pub pinned: u32,
    /// One-line gist, taken from a non-sealed entry.
    #[serde(default)]
    pub gist: String,
    /// Most frequent keywords of the non-sealed entries.
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub updated_at: i64,
}

impl Node {
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.scope, self.category, self.subcategory)
    }

    pub fn path(&self) -> String {
        if self.subcategory.is_empty() {
            self.category.clone()
        } else {
            format!("{}/{}", self.category, self.subcategory)
        }
    }

    /// Entries a reader outside the owning thread can see.
    pub fn visible_count(&self, owner: bool) -> u32 {
        if owner {
            self.count
        } else {
            self.count.saturating_sub(self.sealed)
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScopeIndex {
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub nodes: Vec<Node>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct IndexFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub generated_at: i64,
    #[serde(default)]
    pub scopes: BTreeMap<String, ScopeIndex>,
}

/// Build the nodes of one scope from its entries. Hidden entries are skipped.
pub fn build_nodes<'a>(
    scope: &str,
    entries: impl IntoIterator<Item = &'a Entry>,
    now: i64,
) -> Vec<Node> {
    let mut groups: BTreeMap<(String, String), Vec<&Entry>> = BTreeMap::new();
    for e in entries {
        if e.is_hidden(now) {
            continue;
        }
        groups
            .entry((e.category.clone(), e.subcategory.clone()))
            .or_default()
            .push(e);
    }
    let mut out = Vec::new();
    for ((category, subcategory), group) in groups {
        let open: Vec<&&Entry> = group
            .iter()
            .filter(|e| e.visibility != Visibility::Sealed)
            .collect();
        // (count, best position in an entry's keyword list, surface). Model-supplied keywords
        // come first in an entry, so among equally frequent ones the earlier is the more telling.
        let mut kw_count: HashMap<String, (usize, usize, String)> = HashMap::new();
        for e in &open {
            for (pos, k) in e.keywords.iter().enumerate() {
                let st = text::stem(k);
                let slot = kw_count.entry(st).or_insert_with(|| (0, pos, k.clone()));
                slot.0 += 1;
                slot.1 = slot.1.min(pos);
            }
        }
        let mut kws: Vec<(usize, usize, String)> = kw_count.into_values().collect();
        kws.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        let gist_src = open
            .iter()
            .max_by_key(|e| (e.pinned, e.updated_at))
            .map(|e| e.gist(70))
            .unwrap_or_default();
        out.push(Node {
            scope: scope.to_string(),
            category,
            subcategory,
            count: group.len() as u32,
            sealed: (group.len() - open.len()) as u32,
            pinned: group.iter().filter(|e| e.pinned).count() as u32,
            gist: gist_src,
            keywords: kws.into_iter().take(5).map(|(_, _, k)| k).collect(),
            updated_at: group.iter().map(|e| e.updated_at).max().unwrap_or(0),
        });
    }
    out
}

pub fn category_rank(c: &str) -> usize {
    KNOWN_CATEGORIES
        .iter()
        .position(|k| *k == c)
        .unwrap_or(KNOWN_CATEGORIES.len())
}

/// One line per sub-thread, for the main thread's index.
#[derive(Clone, Debug, Default)]
pub struct ThreadLine {
    pub title: String,
    pub scope: String,
    pub count: u32,
    pub top: Vec<String>,
    pub keywords: Vec<String>,
}

fn kw_part(node: &Node, level: u8, max: usize) -> String {
    if level == 0 || node.keywords.is_empty() {
        return String::new();
    }
    format!(" [{}]", node.keywords.iter().take(max).cloned().collect::<Vec<_>>().join(", "))
}

fn category_lines(nodes: &[Node], owner: bool, level: u8, max_subs: usize, kw: usize) -> Vec<String> {
    let mut by_cat: BTreeMap<usize, (String, Vec<&Node>)> = BTreeMap::new();
    for n in nodes {
        if n.visible_count(owner) == 0 {
            continue;
        }
        let rank = category_rank(&n.category) * 1000;
        let key = if rank < KNOWN_CATEGORIES.len() * 1000 {
            rank
        } else {
            // Unknown categories sort after the known ones, alphabetically.
            KNOWN_CATEGORIES.len() * 1000
                + n.category.bytes().take(2).fold(0usize, |a, b| a * 256 + b as usize)
        };
        by_cat
            .entry(key)
            .or_insert_with(|| (n.category.clone(), Vec::new()))
            .1
            .push(n);
    }
    let mut lines = Vec::new();
    for (_, (cat, mut ns)) in by_cat {
        ns.sort_by(|a, b| {
            b.visible_count(owner)
                .cmp(&a.visible_count(owner))
                .then(b.updated_at.cmp(&a.updated_at))
        });
        let total: u32 = ns.iter().map(|n| n.visible_count(owner)).sum();
        let shown = ns.len().min(max_subs);
        let mut parts: Vec<String> = ns
            .iter()
            .take(shown)
            .map(|n| {
                let name = if n.subcategory.is_empty() {
                    "(general)".to_string()
                } else {
                    n.subcategory.clone()
                };
                format!("{} {}{}", name, n.visible_count(owner), kw_part(n, level, kw))
            })
            .collect();
        if ns.len() > shown {
            parts.push(format!("+{} more", ns.len() - shown));
        }
        lines.push(format!("{cat} ({total}): {}", parts.join(", ")));
    }
    lines
}

/// Render the compact index, degrading gracefully until it fits the budget.
pub fn render_compact(
    own: &[Node],
    own_is_owner: bool,
    shared: &[Node],
    threads: &[ThreadLine],
    budget: usize,
) -> String {
    for (level, max_subs, kw) in [(1u8, 12usize, 3usize), (1, 8, 2), (0, 8, 0), (0, 5, 0), (0, 3, 0)] {
        let mut lines = category_lines(own, own_is_owner, level, max_subs, kw);
        let sh = category_lines(shared, false, level, max_subs.min(6), kw);
        if !sh.is_empty() {
            lines.push(format!(
                "shared with every thread: {}",
                sh.iter()
                    .map(|l| l.trim().to_string())
                    .collect::<Vec<_>>()
                    .join(" · ")
            ));
        }
        if !threads.is_empty() {
            let mut parts = Vec::new();
            for t in threads.iter().take(10) {
                let mut s = format!("{} ({}) {} entries", t.title, t.scope, t.count);
                if !t.top.is_empty() {
                    s.push_str(&format!(" — {}", t.top.iter().take(3).cloned().collect::<Vec<_>>().join(", ")));
                }
                if level > 0 && !t.keywords.is_empty() {
                    s.push_str(&format!(" [{}]", t.keywords.iter().take(3).cloned().collect::<Vec<_>>().join(", ")));
                }
                parts.push(s);
            }
            if threads.len() > 10 {
                parts.push(format!("+{} more threads", threads.len() - 10));
            }
            lines.push(format!("other threads (searchable on demand): {}", parts.join("; ")));
        }
        let out = lines.join("\n");
        if out.chars().count() <= budget {
            return out;
        }
        if level == 0 && max_subs == 3 {
            return text::truncate_chars(&out, budget);
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memstore::model::*;

    fn e(id: &str, scope: &str, cat: &str, sub: &str, text: &str, vis: Visibility) -> Entry {
        Entry {
            id: id.into(),
            scope: scope.into(),
            category: cat.into(),
            subcategory: sub.into(),
            title: None,
            text: text.into(),
            summary: None,
            keywords: text::extract_keywords(text, 4),
            source: Source::default(),
            created_at: 1,
            updated_at: 10,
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

    #[test]
    fn nodes_count_and_hide_sealed_content() {
        let items = vec![
            e("1", "general", "working", "car-shopping", "Shopping for a used hybrid", Visibility::Thread),
            e("2", "general", "working", "car-shopping", "Hybrid budget is $15k", Visibility::Thread),
            e("3", "general", "core", "about", "Secret diary phrase zebra", Visibility::Sealed),
        ];
        let nodes = build_nodes("general", &items, 100);
        assert_eq!(nodes.len(), 2);
        let car = nodes.iter().find(|n| n.subcategory == "car-shopping").unwrap();
        assert_eq!(car.count, 2);
        let about = nodes.iter().find(|n| n.subcategory == "about").unwrap();
        assert_eq!((about.count, about.sealed), (1, 1));
        assert!(about.keywords.is_empty() && about.gist.is_empty());
        let rendered = render_compact(&nodes, false, &[], &[], 1500);
        assert!(rendered.contains("car-shopping 2"));
        assert!(!rendered.contains("zebra"));
        assert!(!rendered.contains("about"), "a sealed-only node is invisible to others");
    }

    #[test]
    fn rendering_fits_the_budget() {
        let mut items = Vec::new();
        for i in 0..60 {
            items.push(e(
                &format!("m{i}"),
                "general",
                "subject",
                &format!("topic-number-{i}"),
                &format!("A fact about topic number {i} with several distinctive words alpha{i} beta{i}"),
                Visibility::Thread,
            ));
        }
        let nodes = build_nodes("general", &items, 100);
        let out = render_compact(&nodes, true, &[], &[], 1200);
        assert!(out.chars().count() <= 1200, "{}", out.chars().count());
        assert!(out.contains("subject (60)"));
    }
}
