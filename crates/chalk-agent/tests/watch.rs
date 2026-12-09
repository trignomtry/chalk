//! The filesystem watcher against real folders and repositories.

mod common;

use chalk_agent::watch::{ChangeSet, PollState, WatchMode, Watcher, WatcherConfig, poll_once};
use common::*;
use std::time::Duration;
use tokio::sync::mpsc;

/// Wait for a change set that satisfies `pred`, collecting everything seen for diagnostics.
async fn wait_for(rx: &mut mpsc::Receiver<ChangeSet>, timeout: Duration, pred: impl Fn(&ChangeSet) -> bool) -> Result<ChangeSet, Vec<ChangeSet>> {
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Some(set)) => {
                if pred(&set) {
                    return Ok(set);
                }
                seen.push(set);
            }
            _ => return Err(seen),
        }
    }
}

fn fast() -> WatcherConfig {
    WatcherConfig { debounce: Duration::from_millis(150), max_batch: Duration::from_secs(1), poll_interval: Duration::from_millis(200) }
}

#[tokio::test]
async fn detects_an_external_file_edit_and_ignores_noise() {
    let r = init_repo();
    let (tx, mut rx) = mpsc::channel(64);
    let mut w = Watcher::with_config(tx, fast());
    let mode = w.start("prj_a", &r.path).unwrap();
    assert_eq!(mode, WatchMode::Native, "the OS watcher should start on a normal folder");
    assert!(w.is_watching("prj_a"));
    tokio::time::sleep(Duration::from_millis(500)).await; // let the stream settle

    // Noise first: nothing may be reported for it.
    write(&r.path, "node_modules/dep/index.js", "x");
    write(&r.path, "target/debug/out", "x");
    write(&r.path, "src/.main.rs.swp", "x");
    // Then a real edit by "somebody else".
    write(&r.path, "src/main.rs", "fn main() { println!(\"edited\"); }\n");

    let set = wait_for(&mut rx, Duration::from_secs(15), |s| s.paths.iter().any(|p| p == "src/main.rs"))
        .await
        .unwrap_or_else(|seen| panic!("no change for src/main.rs; saw {seen:?}"));
    assert_eq!(set.project_id, "prj_a");
    assert!(set.paths.iter().all(|p| !p.starts_with("node_modules") && !p.starts_with("target") && !p.ends_with(".swp")), "{:?}", set.paths);
    assert!(!set.git_state_changed);
    w.stop("prj_a");
    assert!(!w.is_watching("prj_a"));
}

#[tokio::test]
async fn detects_a_branch_switch_through_git_head() {
    let r = init_repo();
    git(&r.path, &["branch", "feature"]);
    let (tx, mut rx) = mpsc::channel(64);
    let mut w = Watcher::with_config(tx, fast());
    w.start("prj_b", &r.path).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    git(&r.path, &["checkout", "-q", "feature"]);
    let set = wait_for(&mut rx, Duration::from_secs(15), |s| s.git_state_changed)
        .await
        .unwrap_or_else(|seen| panic!("branch switch not seen; saw {seen:?}"));
    assert!(set.paths.iter().any(|p| p == ".git/HEAD"), "{:?}", set.paths);
    assert!(set.paths.iter().all(|p| !p.starts_with(".git/objects")), "{:?}", set.paths);
}

#[tokio::test]
async fn a_burst_of_writes_is_debounced_into_few_batches() {
    let r = init_repo();
    let (tx, mut rx) = mpsc::channel(64);
    let mut w = Watcher::with_config(tx, fast());
    w.start("prj_c", &r.path).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    for i in 0..20 {
        write(&r.path, &format!("burst/file{i}.txt"), "x");
    }
    let first = wait_for(&mut rx, Duration::from_secs(15), |s| s.paths.iter().any(|p| p.starts_with("burst/")))
        .await
        .unwrap_or_else(|seen| panic!("{seen:?}"));
    // Give stragglers time, then count how many batches carried the burst.
    let mut batches = 1;
    let mut paths: std::collections::BTreeSet<String> = first.paths.iter().cloned().collect();
    while let Ok(Some(more)) = tokio::time::timeout(Duration::from_millis(800), rx.recv()).await {
        batches += 1;
        paths.extend(more.paths);
    }
    assert!((0..20).all(|i| paths.contains(&format!("burst/file{i}.txt"))), "{paths:?}");
    assert!(batches <= 4, "20 quick writes produced {batches} batches");
}

#[tokio::test]
async fn watching_can_be_stopped_per_project_and_restarted() {
    let a = init_repo();
    let b = init_repo();
    let (tx, mut rx) = mpsc::channel(64);
    let mut w = Watcher::with_config(tx, fast());
    w.start("prj_a", &a.path).unwrap();
    w.start("prj_b", &b.path).unwrap();
    assert!(w.stop("prj_a"));
    assert!(!w.stop("prj_a"));
    tokio::time::sleep(Duration::from_millis(500)).await;
    write(&a.path, "stopped.txt", "x");
    write(&b.path, "watched.txt", "x");
    let set = wait_for(&mut rx, Duration::from_secs(15), |s| !s.paths.is_empty()).await.unwrap_or_else(|s| panic!("{s:?}"));
    assert_eq!(set.project_id, "prj_b");
    assert!(w.start("prj_a", &a.path).is_ok());
    w.stop_all();
    assert!(!w.is_watching("prj_a") && !w.is_watching("prj_b"));
    assert!(w.start("prj_x", &a.path.join("missing")).is_err());
}

#[tokio::test]
async fn polling_fallback_sees_edits_and_branch_switches() {
    let r = init_repo();
    git(&r.path, &["branch", "other"]);
    let mut state = PollState::default();
    assert_eq!(poll_once("prj_p", &r.path, &mut state).await.unwrap(), None, "first call only records a baseline");
    assert_eq!(poll_once("prj_p", &r.path, &mut state).await.unwrap(), None, "nothing changed");

    write(&r.path, "src/lib.rs", "pub fn changed() {}\n");
    let set = poll_once("prj_p", &r.path, &mut state).await.unwrap().expect("edit seen");
    assert_eq!(set.paths, vec!["src/lib.rs".to_string()]);
    assert!(!set.git_state_changed);
    assert_eq!(poll_once("prj_p", &r.path, &mut state).await.unwrap(), None);

    git(&r.path, &["stash", "-q"]); // clean tree so the switch is the only change
    let _ = poll_once("prj_p", &r.path, &mut state).await.unwrap();
    git(&r.path, &["checkout", "-q", "other"]);
    let set = poll_once("prj_p", &r.path, &mut state).await.unwrap().expect("branch switch seen");
    assert!(set.git_state_changed);

    // Plain folders are polled by file stamps.
    let folder = tmp();
    write(&folder.path, "a.txt", "a");
    let mut st2 = PollState::default();
    poll_once("prj_f", &folder.path, &mut st2).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    write(&folder.path, "b.txt", "b");
    let set = poll_once("prj_f", &folder.path, &mut st2).await.unwrap().unwrap();
    assert_eq!(set.paths, vec!["b.txt".to_string()]);
}

#[tokio::test]
async fn forced_polling_mode_emits_change_sets_too() {
    let r = init_repo();
    let (tx, mut rx) = mpsc::channel(64);
    let mut w = Watcher::with_config(tx, fast());
    let mode = w.start_polling("prj_q", &r.path, "testing the fallback").unwrap();
    assert!(matches!(mode, WatchMode::Polling { ref reason } if reason.contains("fallback")));
    assert_eq!(w.mode("prj_q"), Some(&mode));
    tokio::time::sleep(Duration::from_millis(500)).await;
    write(&r.path, "polled.txt", "x");
    let set = wait_for(&mut rx, Duration::from_secs(10), |s| s.paths.iter().any(|p| p == "polled.txt"))
        .await
        .unwrap_or_else(|s| panic!("{s:?}"));
    assert_eq!(set.project_id, "prj_q");
}
