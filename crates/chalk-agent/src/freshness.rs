//! The freshness state machine.
//!
//! The registry caches what the agent knows about a project (language, commands, an architecture
//! summary). The filesystem and Git are the truth. [`Freshness`] records how far the cache has been
//! checked against them, and this module decides which of the six states applies:
//!
//! | State | Meaning |
//! |---|---|
//! | `Current` | checked recently, nothing changed since the last refresh |
//! | `ChangesDetected` | files changed since the last refresh (working-tree status differs) |
//! | `Refreshing` | a refresh is running |
//! | `Stale` | the branch or HEAD moved, or the cache is older than the TTL |
//! | `Unavailable` | the folder is gone, or it is a different repository now |
//! | `NeedsAttention` | something needs a human: unreadable repository, failed refresh |
//!
//! [`evaluate`] is a pure function of an [`EvalInput`], so every transition is unit-testable;
//! [`Observation::capture`] is the (async, read-only) probe that feeds it.

use crate::git::{self, GitError};
use crate::util::now_unix;
use chalk_protocol::Freshness;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default time after which cached knowledge counts as stale (15 minutes).
pub const DEFAULT_TTL_SECS: i64 = 15 * 60;

/// A cheap snapshot of the state a cache was built from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Observation {
    pub branch: Option<String>,
    pub head: Option<String>,
    /// Fingerprint of the changed files (codes, paths, sizes, modification times).
    pub status_hash: String,
    pub dirty_count: u32,
    /// Unix seconds when this was observed.
    pub at: i64,
}

impl Observation {
    /// Observe a git repository: branch, HEAD and the working-tree status fingerprint.
    pub async fn capture(root: &Path) -> Result<Observation, GitError> {
        let st = git::status(root).await?;
        Ok(Observation {
            branch: st.branch.clone(),
            head: st.head.clone(),
            status_hash: st.fingerprint(root),
            dirty_count: st.changed.len() as u32,
            at: now_unix(),
        })
    }

    /// Observe a folder that is not a repository: a fingerprint of file names, sizes and times
    /// (noise folders skipped, capped), so edits are still noticed.
    pub async fn capture_folder(root: &Path) -> Observation {
        let root = root.to_path_buf();
        tokio::task::spawn_blocking(move || {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            let mut stack = vec![root.clone()];
            let mut seen = 0usize;
            while let Some(dir) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                let mut entries: Vec<_> = rd.flatten().collect();
                entries.sort_by_key(|e| e.file_name());
                for e in entries {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let Ok(ft) = e.file_type() else { continue };
                    if ft.is_dir() {
                        if name != ".git" && !crate::index::is_noise_dir(&name) && !crate::index::is_generated_dir(&name) {
                            stack.push(e.path());
                        }
                    } else if ft.is_file() {
                        seen += 1;
                        if seen > 20_000 {
                            break;
                        }
                        if let Ok(meta) = e.metadata() {
                            let rel = e.path().strip_prefix(&root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                            hasher.update(format!("{rel} {} {}\n", meta.len(), crate::util::mtime_ms(&meta)).as_bytes());
                        }
                    }
                }
            }
            Observation {
                branch: None,
                head: None,
                status_hash: crate::util::hex(&hasher.finalize()),
                dirty_count: 0,
                at: now_unix(),
            }
        })
        .await
        .unwrap_or(Observation { branch: None, head: None, status_hash: String::new(), dirty_count: 0, at: now_unix() })
    }
}

/// Whether the project's folder is where it should be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    Present,
    FolderMissing,
    /// The folder exists but holds a different repository (or is no longer a repository).
    IdentityChanged(String),
    /// The repository could not be read (git failed, permission denied).
    Unreadable(String),
}

/// Inputs to [`evaluate`].
#[derive(Debug, Clone)]
pub struct EvalInput<'a> {
    /// The state recorded now.
    pub current: Freshness,
    /// The observation the cache was last built from (`None`: never refreshed).
    pub prev: Option<&'a Observation>,
    /// A fresh observation (`None`: it could not be taken).
    pub now: Option<&'a Observation>,
    /// Seconds since the cache was last refreshed.
    pub age_secs: i64,
    pub presence: Presence,
    pub refreshing: bool,
    /// Age after which the cache is stale.
    pub ttl_secs: i64,
}

/// The state and a one-sentence reason for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    pub state: Freshness,
    pub note: String,
}

fn ev(state: Freshness, note: impl Into<String>) -> Evaluation {
    Evaluation { state, note: note.into() }
}

fn short(rev: &Option<String>) -> String {
    rev.as_deref().map(|h| h.chars().take(8).collect::<String>()).unwrap_or_else(|| "no commits".to_string())
}

/// Decide the freshness state. Rules, first match wins:
///
/// 1. folder missing or different repository: `Unavailable`; unreadable: `NeedsAttention`
/// 2. a refresh is running: `Refreshing`
/// 3. already `NeedsAttention`: stays until a refresh succeeds
/// 4. was `Unavailable` and is back: `Stale` (nothing cached can be trusted yet)
/// 5. never refreshed, or no observation: `Stale`
/// 6. branch changed, or HEAD moved: `Stale`
/// 7. older than the TTL: `Stale`
/// 8. working-tree fingerprint differs: `ChangesDetected`
/// 9. otherwise `Current`
pub fn evaluate(input: &EvalInput<'_>) -> Evaluation {
    match &input.presence {
        Presence::FolderMissing => return ev(Freshness::Unavailable, "The project folder is gone. Reconnect it from where it moved to."),
        Presence::IdentityChanged(why) => return ev(Freshness::Unavailable, why.clone()),
        Presence::Unreadable(why) => return ev(Freshness::NeedsAttention, format!("The repository could not be read: {why}")),
        Presence::Present => {}
    }
    if input.refreshing {
        return ev(Freshness::Refreshing, "Refreshing what Chalk knows about this project.");
    }
    if input.current == Freshness::NeedsAttention {
        return ev(Freshness::NeedsAttention, "The last refresh did not finish. Refresh the project again.");
    }
    if input.current == Freshness::Unavailable {
        return ev(Freshness::Stale, "The folder is back; refresh before relying on what was remembered.");
    }
    let (Some(prev), Some(now)) = (input.prev, input.now) else {
        return ev(Freshness::Stale, "Not checked against the repository yet.");
    };
    if prev.branch != now.branch {
        let from = prev.branch.clone().unwrap_or_else(|| "a detached commit".to_string());
        let to = now.branch.clone().unwrap_or_else(|| "a detached commit".to_string());
        return ev(Freshness::Stale, format!("The branch changed from {from} to {to}."));
    }
    if prev.head != now.head {
        return ev(Freshness::Stale, format!("The latest commit changed ({} to {}).", short(&prev.head), short(&now.head)));
    }
    if input.age_secs > input.ttl_secs {
        return ev(Freshness::Stale, format!("Last checked {} minutes ago.", input.age_secs / 60));
    }
    if prev.status_hash != now.status_hash {
        return ev(
            Freshness::ChangesDetected,
            format!("Files changed since the last refresh ({} changed now).", now.dirty_count),
        );
    }
    ev(Freshness::Current, "Checked recently; nothing changed.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(branch: &str, head: &str, hash: &str) -> Observation {
        Observation {
            branch: Some(branch.into()),
            head: Some(head.into()),
            status_hash: hash.into(),
            dirty_count: 0,
            at: 0,
        }
    }

    fn input<'a>(prev: &'a Observation, now: &'a Observation) -> EvalInput<'a> {
        EvalInput {
            current: Freshness::Current,
            prev: Some(prev),
            now: Some(now),
            age_secs: 10,
            presence: Presence::Present,
            refreshing: false,
            ttl_secs: DEFAULT_TTL_SECS,
        }
    }

    #[test]
    fn transitions() {
        let base = obs("main", "aaaa", "h1");
        assert_eq!(evaluate(&input(&base, &base)).state, Freshness::Current);

        // New dirty file: hash differs.
        let dirty = obs("main", "aaaa", "h2");
        assert_eq!(evaluate(&input(&base, &dirty)).state, Freshness::ChangesDetected);

        // Branch switch beats everything else.
        let other = obs("feature", "aaaa", "h2");
        let e = evaluate(&input(&base, &other));
        assert_eq!(e.state, Freshness::Stale);
        assert!(e.note.contains("main") && e.note.contains("feature"), "{}", e.note);

        // New commit on the same branch.
        let moved = obs("main", "bbbb", "h1");
        assert_eq!(evaluate(&input(&base, &moved)).state, Freshness::Stale);

        // Age over the TTL.
        let mut old = input(&base, &base);
        old.age_secs = DEFAULT_TTL_SECS + 1;
        assert_eq!(evaluate(&old).state, Freshness::Stale);
        old.ttl_secs = 10_000;
        assert_eq!(evaluate(&old).state, Freshness::Current);

        // Folder or identity gone.
        let mut gone = input(&base, &base);
        gone.presence = Presence::FolderMissing;
        assert_eq!(evaluate(&gone).state, Freshness::Unavailable);
        gone.presence = Presence::IdentityChanged("different repository".into());
        assert_eq!(evaluate(&gone), Evaluation { state: Freshness::Unavailable, note: "different repository".into() });

        // Unreadable repository needs a human; refreshing wins over drift.
        let mut bad = input(&base, &base);
        bad.presence = Presence::Unreadable("corrupt index".into());
        assert_eq!(evaluate(&bad).state, Freshness::NeedsAttention);
        let mut refreshing = input(&base, &other);
        refreshing.refreshing = true;
        assert_eq!(evaluate(&refreshing).state, Freshness::Refreshing);

        // NeedsAttention is sticky; Unavailable recovers into Stale; never refreshed is Stale.
        let mut sticky = input(&base, &base);
        sticky.current = Freshness::NeedsAttention;
        assert_eq!(evaluate(&sticky).state, Freshness::NeedsAttention);
        let mut back = input(&base, &base);
        back.current = Freshness::Unavailable;
        assert_eq!(evaluate(&back).state, Freshness::Stale);
        let mut never = input(&base, &base);
        never.prev = None;
        assert_eq!(evaluate(&never).state, Freshness::Stale);
    }
}
