//! Task leases: conflicts, scopes, stale reclamation, atomicity across threads.

mod common;

use chalk_agent::tasklock::{ConflictKind, LeaseInfo, LockConfig, LockManager};
use chalk_protocol::TaskKind::{Edit, Inspect};
use common::*;
use std::time::Duration;

fn manager(t: &Tmp) -> LockManager {
    LockManager::new(&dev(t))
}

fn s(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

fn now() -> i64 {
    chalk_agent::util::now_unix()
}

/// A process id that is certainly not running any more.
fn dead_pid() -> u32 {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

fn write_lease(t: &Tmp, project: &str, task: &str, pid: u32, kind: chalk_protocol::TaskKind, scopes: &[&str], heartbeat_age: i64) {
    let info = LeaseInfo {
        task_id: task.into(),
        project_id: project.into(),
        pid,
        kind,
        scopes: s(scopes),
        isolated: false,
        acquired_at: now() - heartbeat_age,
        heartbeat_at: now() - heartbeat_age,
        nonce: "foreign".into(),
    };
    let path = dev(t).locks_dir().join(format!("{project}--{task}.lease"));
    std::fs::write(path, serde_json::to_vec(&info).unwrap()).unwrap();
}

#[test]
fn overlapping_edit_scopes_conflict_with_a_readable_reason() {
    let t = tmp();
    let m = manager(&t);
    let first = m.acquire("prj_1", "task_a", Edit, &s(&["src/"])).unwrap();
    for (task, scopes) in [("task_b", vec!["src/app.rs"]), ("task_c", vec!["src/"]), ("task_d", vec!["docs/", "src/lib/"])] {
        let err = m.acquire("prj_1", task, Edit, &s(&scopes.to_vec())).unwrap_err();
        assert_eq!(err.kind, ConflictKind::Overlap, "{task}");
        assert_eq!(err.holder_task.as_deref(), Some("task_a"));
        assert!(!err.overlapping_paths.is_empty());
        assert!(err.reason.contains("task_a") && err.reason.contains("already editing"), "{}", err.reason);
        assert!(err.to_string().len() > 40);
    }
    let err = m.acquire("prj_1", "task_b", Edit, &s(&["src/app.rs"])).unwrap_err();
    assert_eq!(err.overlapping_paths, vec!["src/app.rs".to_string()]);
    assert_eq!(err.holder_pid, Some(std::process::id()));
    drop(first);
    // Released on drop.
    assert!(m.acquire("prj_1", "task_b", Edit, &s(&["src/app.rs"])).is_ok());
}

#[test]
fn disjoint_scopes_run_concurrently() {
    let t = tmp();
    let m = manager(&t);
    let a = m.acquire("prj_1", "task_a", Edit, &s(&["src/a.rs"])).unwrap();
    let b = m.acquire("prj_1", "task_b", Edit, &s(&["src/b.rs"])).unwrap();
    let c = m.acquire("prj_1", "task_c", Edit, &s(&["docs/"])).unwrap();
    assert_eq!(m.active("prj_1").len(), 3);
    // A prefix of a sibling name is not an overlap.
    let d = m.acquire("prj_1", "task_d", Edit, &s(&["src/a.rs.bak", "src/ab/"])).unwrap();
    drop((a, b, c, d));
    assert!(m.active("prj_1").is_empty());
}

#[test]
fn inspect_tasks_never_conflict_with_anything() {
    let t = tmp();
    let m = manager(&t);
    let editor = m.acquire("prj_1", "edit_all", Edit, &[]).unwrap(); // unknown scope: whole project
    let r1 = m.acquire("prj_1", "look_1", Inspect, &[]).unwrap();
    let r2 = m.acquire("prj_1", "look_2", Inspect, &s(&["src/"])).unwrap();
    // And an Edit is not blocked by readers.
    drop(editor);
    let e2 = m.acquire("prj_1", "edit_2", Edit, &s(&["src/"])).unwrap();
    let r3 = m.acquire("prj_1", "look_3", Inspect, &s(&["src/"])).unwrap();
    assert_eq!(m.active("prj_1").len(), 4);
    drop((r1, r2, r3, e2));
}

#[test]
fn an_unknown_scope_locks_the_whole_project_in_both_directions() {
    let t = tmp();
    let m = manager(&t);
    let unknown = m.acquire("prj_1", "mystery", Edit, &[]).unwrap();
    let err = m.acquire("prj_1", "narrow", Edit, &s(&["README.md"])).unwrap_err();
    assert_eq!(err.overlapping_paths, vec!["(the whole project)".to_string()]);
    assert!(err.reason.contains("whole project"), "{}", err.reason);
    drop(unknown);
    let narrow = m.acquire("prj_1", "narrow", Edit, &s(&["README.md"])).unwrap();
    let err = m.acquire("prj_1", "mystery2", Edit, &[]).unwrap_err();
    assert!(err.reason.contains("whole project") && err.reason.contains("README.md"), "{}", err.reason);
    drop(narrow);
    // "." declares the whole project too.
    let dot = m.acquire("prj_1", "dot", Edit, &s(&["."])).unwrap();
    assert!(m.acquire("prj_1", "other", Edit, &s(&["x.txt"])).is_err());
    drop(dot);
}

#[test]
fn projects_are_independent_and_a_task_cannot_run_twice() {
    let t = tmp();
    let m = manager(&t);
    let _a = m.acquire("prj_1", "task_a", Edit, &[]).unwrap();
    let _b = m.acquire("prj_2", "task_a", Edit, &[]).unwrap(); // other project: fine
    let err = m.acquire("prj_1", "task_a", Inspect, &[]).unwrap_err();
    assert_eq!(err.kind, ConflictKind::SameTask);
    assert!(err.reason.contains("already running"), "{}", err.reason);
    // A second manager (another agent process on the same directory) sees the same leases.
    let other = manager(&t);
    assert!(other.acquire("prj_1", "task_z", Edit, &[]).is_err());
}

#[test]
fn invalid_ids_and_scopes_are_rejected() {
    let t = tmp();
    let m = manager(&t);
    assert_eq!(m.acquire("../prj", "t", Edit, &[]).unwrap_err().kind, ConflictKind::Invalid);
    assert_eq!(m.acquire("prj_1", "a/b", Edit, &[]).unwrap_err().kind, ConflictKind::Invalid);
    assert_eq!(m.acquire("prj_1", "t", Edit, &s(&["../etc"])).unwrap_err().kind, ConflictKind::Invalid);
    assert_eq!(m.acquire("prj_1", "t", Edit, &s(&["/etc/passwd"])).unwrap_err().kind, ConflictKind::Invalid);
}

#[test]
fn a_lease_of_a_dead_process_is_reclaimed_and_reported() {
    let t = tmp();
    let m = manager(&t);
    write_lease(&t, "prj_1", "crashed_task", dead_pid(), Edit, &["src/"], 5);
    let lease = m.acquire("prj_1", "new_task", Edit, &s(&["src/main.rs"])).unwrap();
    let reclaimed = lease.reclaimed();
    assert_eq!(reclaimed.len(), 1);
    assert_eq!(reclaimed[0].task_id, "crashed_task");
    assert!(reclaimed[0].reason.contains("no longer running"), "{}", reclaimed[0].reason);
    assert!(!dev(&t).locks_dir().join("prj_1--crashed_task.lease").exists());
    // The restarted task itself can come back under its own id.
    write_lease(&t, "prj_2", "restarted", dead_pid(), Edit, &[], 1);
    let again = m.acquire("prj_2", "restarted", Edit, &[]).unwrap();
    assert_eq!(again.reclaimed().len(), 1);
}

#[test]
fn a_lease_without_heartbeat_is_reclaimed_even_if_its_process_is_alive() {
    let t = tmp();
    let m = LockManager::with_config(&dev(&t), LockConfig { stale_after: Duration::from_secs(30), ..LockConfig::default() });
    // Our own (alive) pid, but nobody has refreshed it for ten minutes.
    write_lease(&t, "prj_1", "hung", std::process::id(), Edit, &[], 600);
    assert!(m.active("prj_1").is_empty(), "stale leases are not active");
    let lease = m.acquire("prj_1", "fresh", Edit, &[]).unwrap();
    assert_eq!(lease.reclaimed().len(), 1);
    assert!(lease.reclaimed()[0].reason.contains("not been refreshed"), "{}", lease.reclaimed()[0].reason);
}

#[test]
fn a_live_foreign_process_holds_its_lease_until_it_dies() {
    let t = tmp();
    let m = manager(&t);
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    write_lease(&t, "prj_1", "other_agent_task", child.id(), Edit, &["src/"], 1);
    let err = m.acquire("prj_1", "mine", Edit, &s(&["src/a.rs"])).unwrap_err();
    assert_eq!(err.holder_pid, Some(child.id()));
    child.kill().unwrap();
    child.wait().unwrap();
    let lease = m.acquire("prj_1", "mine", Edit, &s(&["src/a.rs"])).unwrap();
    assert_eq!(lease.reclaimed()[0].task_id, "other_agent_task");
}

#[test]
fn sweep_reclaims_stale_leases_at_startup() {
    let t = tmp();
    let m = manager(&t);
    write_lease(&t, "prj_1", "old_1", dead_pid(), Edit, &[], 1);
    write_lease(&t, "prj_2", "old_2", dead_pid(), Inspect, &[], 1);
    let _live = m.acquire("prj_3", "live", Edit, &[]).unwrap();
    let mut reclaimed: Vec<String> = m.sweep().into_iter().map(|r| r.task_id).collect();
    reclaimed.sort();
    assert_eq!(reclaimed, vec!["old_1", "old_2"]);
    assert_eq!(m.active("prj_3").len(), 1);
    assert!(m.sweep().is_empty());
    // Garbage in the lock directory is cleaned up rather than blocking the project.
    std::fs::write(dev(&t).locks_dir().join("prj_4--junk.lease"), "not json").unwrap();
    let lease = m.acquire("prj_4", "task", Edit, &[]).unwrap();
    assert_eq!(lease.reclaimed().len(), 1);
}

#[test]
fn heartbeat_widen_and_lost_leases() {
    let t = tmp();
    let m = manager(&t);
    let mut a = m.acquire("prj_1", "task_a", Edit, &s(&["src/a.rs"])).unwrap();
    let mut b = m.acquire("prj_1", "task_b", Edit, &s(&["src/b.rs"])).unwrap();
    let before = a.info().heartbeat_at;
    std::thread::sleep(Duration::from_millis(1100));
    a.touch().unwrap();
    assert!(a.info().heartbeat_at > before);
    assert!(m.active("prj_1").iter().any(|i| i.task_id == "task_a" && i.heartbeat_at == a.info().heartbeat_at));

    // Widening into free territory works; into someone else's does not, and changes nothing.
    a.widen(&s(&["docs/"])).unwrap();
    assert_eq!(a.info().scopes, s(&["docs/", "src/a.rs"]));
    let err = a.widen(&s(&["src/b.rs"])).unwrap_err();
    assert_eq!(err.holder_task.as_deref(), Some("task_b"));
    assert_eq!(a.info().scopes, s(&["docs/", "src/a.rs"]));
    assert!(m.active("prj_1").iter().any(|i| i.task_id == "task_a" && i.scopes == s(&["docs/", "src/a.rs"])));
    // The other task can still not take what `a` widened into.
    assert!(b.widen(&s(&["docs/guide.md"])).is_err());
    // Widening to "." takes the whole project, which task_b blocks.
    assert!(a.widen(&s(&["."])).is_err());

    // If a lease is reclaimed behind its owner's back, the owner finds out on its next heartbeat and
    // dropping it does not delete whoever replaced it.
    let path = dev(&t).locks_dir().join("prj_1--task_a.lease");
    let replacement = LeaseInfo { nonce: "someone-else".into(), ..serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap() };
    std::fs::write(&path, serde_json::to_vec(&replacement).unwrap()).unwrap();
    assert!(matches!(a.touch(), Err(chalk_agent::tasklock::LeaseError::Lost)));
    drop(a);
    assert!(path.exists(), "a lost lease must not remove the file of its replacement");
}

#[test]
fn isolated_worktree_tasks_do_not_block_each_other() {
    let t = tmp();
    let m = manager(&t);
    let a = m.acquire_isolated("prj_wt", "task_a", Edit, &s(&["src/"])).unwrap();
    let b = m.acquire_isolated("prj_wt", "task_b", Edit, &s(&["src/"])).unwrap();
    let c = m.acquire_isolated("prj_wt", "task_c", Edit, &s(&["src/app.rs"])).unwrap();
    assert_eq!(m.active("prj_wt").len(), 3);
    // The same task still cannot run twice.
    assert!(m.acquire_isolated("prj_wt", "task_a", Edit, &[]).is_err());
    // A fallback edit in the main tree is not blocked by isolated tasks.
    let d = m.acquire("prj_wt", "fallback", Edit, &s(&["src/"])).unwrap();
    drop((a, b, c, d));
    assert!(m.active("prj_wt").is_empty());
}

#[test]
fn exactly_one_of_many_racing_acquirers_wins() {
    let t = tmp();
    let m = manager(&t);
    let winners = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let leases = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let handles: Vec<_> = (0..12)
        .map(|i| {
            let m = m.clone();
            let winners = winners.clone();
            let leases = leases.clone();
            std::thread::spawn(move || {
                if let Ok(l) = m.acquire("prj_race", &format!("task_{i}"), Edit, &[]) {
                    winners.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    leases.lock().unwrap().push(l);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(winners.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(m.active("prj_race").len(), 1);
    // No guard files are left behind.
    let guards = std::fs::read_dir(dev(&t).locks_dir()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".guard")).count();
    assert_eq!(guards, 0);
}
