//! The project registry against real repositories and real folders.

mod common;

use chalk_agent::policy::{AuthorizedRoots, LocalAuthority};
use chalk_agent::registry::{
    Availability, CommandKind, ConnectError, ConnectOptions, ConnectOutcome, DiscoveryError, DiscoveryLimits,
    IdentityKind, RefreshOutcome, Registry, RegistryError, RelocateOutcome,
};
use chalk_protocol::{Capability, Freshness, GrantMode};
use common::*;
use std::path::{Path, PathBuf};

fn registry(t: &Tmp) -> Registry {
    Registry::open(&dev(t)).unwrap()
}

fn roots(paths: &[&Path]) -> AuthorizedRoots {
    AuthorizedRoots::in_memory(paths.iter().map(|p| std::fs::canonicalize(p).unwrap()).collect())
}

async fn connect_id(reg: &mut Registry, path: &Path) -> String {
    match reg.connect(path).await.unwrap() {
        ConnectOutcome::Connected { id } => id,
        other => panic!("expected a new connection, got {other:?}"),
    }
}

#[tokio::test]
async fn connect_detects_the_project_and_reports_it_safely() {
    let t = tmp();
    let repo = init_repo_in(&t.path, "widget", "s1");
    git(&repo, &["remote", "add", "origin", "https://user:ghp_SECRET@github.com/acme/widget.git"]);
    write(&repo, ".env", "TOKEN=abc123\n");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &repo).await;
    assert!(id.starts_with("prj_") && id.len() == 20, "{id}");

    let p = reg.get(&id).unwrap();
    assert_eq!(p.name, "widget");
    assert_eq!(p.path, repo);
    assert_eq!(p.identity.kind, IdentityKind::Git);
    assert_eq!(p.identity.root_commits.len(), 1);
    assert_eq!(p.identity.remote.as_deref(), Some("https://github.com/acme/widget"));
    assert_eq!(p.language.as_deref(), Some("Rust"));
    assert_eq!(p.description, "A test project");
    assert_eq!(p.entry_points, vec!["src/main.rs", "src/lib.rs"]);
    assert_eq!(p.freshness, Freshness::Current);
    // Detected commands are candidates: nothing counts as verified until the runner runs it.
    assert_eq!(p.build_commands[0].command, "cargo build");
    assert!(p.build_commands[0].verified_at.is_none() && p.build_commands[0].last_ok.is_none());
    assert_eq!(p.grants, chalk_protocol::default_grants());

    // The report: display path, git info, no secrets or file contents.
    let report = reg.report(&id).unwrap();
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("SECRET") && !json.contains("abc123"), "{json}");
    // Inside home the path is shown as `~/…`; elsewhere it stays absolute (display only).
    assert!(report.display_path.starts_with('~') || report.display_path.starts_with('/'), "{}", report.display_path);
    let git = report.git.unwrap();
    assert_eq!(git.remote.as_deref(), Some("https://github.com/acme/widget"));
    assert_eq!(git.branch.as_deref(), Some("main"));
    assert!(git.dirty && git.changed_files == 1, "{git:?}"); // the untracked .env
    // Persisted: a fresh registry reads the same project.
    let again = registry(&t);
    assert_eq!(again.get(&id).unwrap().identity, reg.get(&id).unwrap().identity);
    assert_eq!(again.list().len(), 1);
}

#[test]
fn display_paths_are_home_relative() {
    // The report never exposes the account name through an absolute path inside home.
    let home = Path::new("/Users/someone");
    let shown = chalk_agent::util::display_path_with_home(&home.join("dev/site"), Some(home));
    assert_eq!(shown, "~/dev/site");
    assert_eq!(chalk_agent::util::display_path_with_home(Path::new("/srv/site"), Some(home)), "/srv/site");
}

#[tokio::test]
async fn connect_refuses_what_is_not_a_project_folder() {
    let t = tmp();
    let mut reg = registry(&t);
    write(&t.path, "afile.txt", "x");
    assert!(matches!(reg.connect(&t.join("missing")).await, Err(ConnectError::NotADirectory(_))));
    assert!(matches!(reg.connect(&t.join("afile.txt")).await, Err(ConnectError::NotADirectory(_))));
    assert!(matches!(reg.connect(Path::new("/")).await, Err(ConnectError::TooBroad(_))));
    // A subfolder of a repository is not the repository.
    let repo = init_repo_in(&t.path, "mono", "m1");
    match reg.connect(&repo.join("src")).await {
        Err(ConnectError::NotRepositoryRoot { toplevel, .. }) => assert_eq!(toplevel, repo),
        other => panic!("{other:?}"),
    }
    assert!(reg.list().is_empty());
}

#[tokio::test]
async fn connecting_twice_is_idempotent_and_a_second_clone_is_refused() {
    let t = tmp();
    let repo = init_repo_in(&t.path, "app", "a1");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &repo).await;
    assert_eq!(reg.connect(&repo).await.unwrap(), ConnectOutcome::AlreadyConnected { id: id.clone() });
    assert_eq!(reg.list().len(), 1);

    // The same repository from another folder is refused with a typed, displayable error.
    let clone_parent = t.join("elsewhere");
    std::fs::create_dir_all(&clone_parent).unwrap();
    git(&clone_parent, &["clone", "-q", repo.to_str().unwrap(), "app-copy"]);
    let copy = std::fs::canonicalize(clone_parent.join("app-copy")).unwrap();
    match reg.connect(&copy).await {
        Err(e @ ConnectError::SameRepositoryElsewhere { .. }) => {
            let ConnectError::SameRepositoryElsewhere { existing_id, existing_available, .. } = &e else { unreachable!() };
            assert_eq!(existing_id, &id);
            assert!(*existing_available);
            assert!(e.to_string().contains("already connected"), "{e}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(reg.list().len(), 1);
    // ... unless the person explicitly wants a second copy.
    let second = reg
        .connect_with(&copy, ConnectOptions { allow_same_repository_elsewhere: true })
        .await
        .unwrap();
    assert_ne!(second.id(), id);
    assert_eq!(reg.list().len(), 2);
}

#[tokio::test]
async fn a_different_repository_at_the_same_path_is_never_attached() {
    let t = tmp();
    let path = init_repo_in(&t.path, "project", "original");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &path).await;
    let original_roots = reg.get(&id).unwrap().identity.root_commits.clone();

    // Someone deletes the repository and creates another one with the same folder name.
    std::fs::remove_dir_all(&path).unwrap();
    let path2 = init_repo_in(&t.path, "project", "something-else");
    assert_eq!(path, path2);
    assert_eq!(reg.verify_available(&id).await.unwrap(), Availability::DifferentRepository);
    let p = reg.get(&id).unwrap();
    assert_eq!(p.freshness, Freshness::Unavailable);
    assert!(p.freshness_note.as_deref().unwrap().contains("different repository"));
    assert_eq!(p.identity.root_commits, original_roots, "identity must not be replaced by the impostor");
    // Neither refresh nor connect silently adopts it.
    assert_eq!(
        reg.refresh(&id).await.unwrap(),
        RefreshOutcome::Unavailable(Availability::DifferentRepository)
    );
    match reg.connect(&path).await {
        Err(ConnectError::DifferentRepositoryAtPath { existing_id, .. }) => assert_eq!(existing_id, id),
        other => panic!("{other:?}"),
    }
    assert_eq!(reg.get(&id).unwrap().identity.root_commits, original_roots);
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::Unavailable);
}

#[tokio::test]
async fn two_different_repositories_with_the_same_folder_name_are_two_projects() {
    let t = tmp();
    let a = init_repo_in(&t.join("work"), "project", "alpha");
    let b = init_repo_in(&t.join("play"), "project", "beta");
    let mut reg = registry(&t);
    let ia = connect_id(&mut reg, &a).await;
    let ib = connect_id(&mut reg, &b).await;
    assert_ne!(ia, ib);
    assert_ne!(reg.get(&ia).unwrap().identity.root_commits, reg.get(&ib).unwrap().identity.root_commits);

    // When A vanishes, searching for it must not pick B just because the name matches.
    std::fs::remove_dir_all(&a).unwrap();
    let outcome = reg.relocate_search(&ia, &roots(&[&t.path])).await.unwrap();
    assert_eq!(outcome, RelocateOutcome::NotFound);
    assert_eq!(reg.get(&ia).unwrap().path, a);
    assert_eq!(reg.get(&ib).unwrap().path, b);
}

#[tokio::test]
async fn discovery_only_looks_inside_authorised_roots_and_within_limits() {
    let t = tmp();
    let code = t.join("code");
    init_repo_in(&code, "one", "d1");
    init_repo_in(&code.join("group"), "two", "d2");
    init_repo_in(&code.join("node_modules"), "pkg", "d3"); // noise folder
    init_repo_in(&code.join(".hidden"), "secret", "d4"); // hidden folder
    init_repo_in(&code.join("a/b/c/d"), "too-deep", "d5"); // beyond the depth limit
    init_repo_in(&t.join("elsewhere"), "outside", "d6"); // not authorised
    #[cfg(unix)]
    std::os::unix::fs::symlink(t.join("elsewhere"), code.join("link-out")).unwrap(); // never followed
    // A plain folder with no repository is not a candidate.
    std::fs::create_dir_all(code.join("not-a-repo/src")).unwrap();

    let mut reg = registry(&t);
    let authorised = roots(&[&code]);
    let d = reg.discover(&authorised, &[], &DiscoveryLimits::default()).await.unwrap();
    let mut names: Vec<&str> = d.candidates.iter().map(|c| c.name.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["one", "two"], "{:?}", d.candidates);
    assert!(!d.truncated);
    for c in &d.candidates {
        assert!(c.candidate_id.starts_with("cand_") && !c.candidate_id.contains('/'), "{}", c.candidate_id);
        assert_eq!(c.language.as_deref(), Some("Rust"));
        assert!(c.matches_project.is_none());
    }

    // A path outside the authorised roots is refused outright; nothing is scanned.
    let refused = reg.discover(&authorised, &[t.join("elsewhere")], &DiscoveryLimits::default()).await;
    assert!(matches!(refused, Err(DiscoveryError::NotAuthorized(_))), "{refused:?}");
    let parent = reg.discover(&authorised, std::slice::from_ref(&t.path), &DiscoveryLimits::default()).await;
    assert!(matches!(parent, Err(DiscoveryError::NotAuthorized(_))));
    // With no authorised roots at all there is nothing to scan.
    let none = reg.discover(&AuthorizedRoots::in_memory(vec![]), &[], &DiscoveryLimits::default()).await;
    assert!(matches!(none, Err(DiscoveryError::NoAuthorizedRoots)));
    // A sub-root of an authorised root is fine.
    let sub = reg.discover(&authorised, &[code.join("group")], &DiscoveryLimits::default()).await.unwrap();
    assert_eq!(sub.candidates.len(), 1);

    // Caps: a tiny entry budget stops the scan and says so.
    let tiny = DiscoveryLimits { max_entries: 2, ..DiscoveryLimits::default() };
    let capped = reg.discover(&authorised, &[], &tiny).await.unwrap();
    assert!(capped.truncated);
    let shallow = DiscoveryLimits { max_depth: 1, ..DiscoveryLimits::default() };
    let d1 = reg.discover(&authorised, &[], &shallow).await.unwrap();
    assert_eq!(d1.candidates.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["one"]);
}

#[tokio::test]
async fn candidates_can_be_connected_only_from_the_latest_discovery() {
    let t = tmp();
    let code = t.join("code");
    let one = init_repo_in(&code, "one", "c1");
    let mut reg = registry(&t);
    let authorised = roots(&[&code]);
    assert!(matches!(
        reg.connect_candidate("cand_000000000000", &authorised).await,
        Err(ConnectError::UnknownCandidate(_))
    ));
    let d = reg.discover(&authorised, &[], &DiscoveryLimits::default()).await.unwrap();
    let cand = d.candidates[0].candidate_id.clone();
    assert_eq!(reg.candidate_path(&cand), Some(one.as_path()));
    // Authorisation is re-checked at connect time.
    assert!(matches!(
        reg.connect_candidate(&cand, &AuthorizedRoots::in_memory(vec![t.join("other")])).await,
        Err(ConnectError::NotAuthorized(_))
    ));
    let id = match reg.connect_candidate(&cand, &authorised).await.unwrap() {
        ConnectOutcome::Connected { id } => id,
        o => panic!("{o:?}"),
    };
    assert_eq!(reg.get(&id).unwrap().path, one);
    // Connected projects no longer show up as candidates.
    let again = reg.discover(&authorised, &[], &DiscoveryLimits::default()).await.unwrap();
    assert!(again.candidates.is_empty());
}

#[tokio::test]
async fn a_moved_project_is_found_again_by_identity() {
    let t = tmp();
    let old = init_repo_in(&t.join("code/old-place"), "shop", "r1");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &old).await;
    let roots_ = roots(&[&t.join("code")]);
    assert_eq!(reg.relocate_search(&id, &roots_).await.unwrap(), RelocateOutcome::StillAvailable);

    // Move and rename the folder.
    let new_parent = t.join("code/new-place");
    std::fs::create_dir_all(&new_parent).unwrap();
    let new = new_parent.join("shop-renamed");
    std::fs::rename(&old, &new).unwrap();
    let new = std::fs::canonicalize(&new).unwrap();

    assert_eq!(reg.verify_available(&id).await.unwrap(), Availability::FolderMissing);
    assert_eq!(reg.get(&id).unwrap().freshness, Freshness::Unavailable);

    // Discovery marks the candidate as this project's new home.
    let d = reg.discover(&roots_, &[], &DiscoveryLimits::default()).await.unwrap();
    assert_eq!(d.candidates.len(), 1);
    assert_eq!(d.candidates[0].matches_project.as_deref(), Some(id.as_str()));

    let outcome = reg.relocate_search(&id, &roots_).await.unwrap();
    assert_eq!(outcome, RelocateOutcome::Relocated { new_path: new.clone() });
    let p = reg.get(&id).unwrap();
    assert_eq!(p.path, new);
    assert_eq!(p.id, id, "the stable id survives the move");
    assert_eq!(p.freshness, Freshness::Stale);
    assert_eq!(reg.refresh(&id).await.unwrap(), RefreshOutcome::Refreshed { summary_invalidated: false });
    assert_eq!(reg.get(&id).unwrap().freshness, Freshness::Current);
}

#[tokio::test]
async fn relocation_via_a_discovered_candidate_and_ambiguity() {
    let t = tmp();
    let old = init_repo_in(&t.join("code/a"), "svc", "x1");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &old).await;
    let roots_ = roots(&[&t.join("code")]);
    let new = t.join("code/b/svc");
    std::fs::create_dir_all(new.parent().unwrap()).unwrap();
    std::fs::rename(&old, &new).unwrap();
    // Also leave a byte-for-byte copy: two folders now match.
    let copy = t.join("code/c/svc");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    assert!(std::process::Command::new("cp").args(["-R"]).arg(&new).arg(&copy).status().unwrap().success());
    match reg.relocate_search(&id, &roots_).await.unwrap() {
        RelocateOutcome::Ambiguous { candidates } => assert_eq!(candidates.len(), 2),
        other => panic!("{other:?}"),
    }
    let p = reg.get(&id).unwrap();
    assert_eq!(p.freshness, Freshness::NeedsAttention);
    assert_eq!(p.path, old, "no guess was made");
    // The person picks one via discovery.
    let d = reg.discover(&roots_, &[], &DiscoveryLimits::default()).await.unwrap();
    let pick = d.candidates.iter().find(|c| c.display_path.ends_with("/b/svc")).unwrap();
    assert_eq!(pick.matches_project.as_deref(), Some(id.as_str()));
    reg.relocate_to_candidate(&id, &pick.candidate_id, &roots_).await.unwrap();
    assert_eq!(reg.get(&id).unwrap().path, std::fs::canonicalize(&new).unwrap());
}

#[tokio::test]
async fn a_project_that_cannot_be_found_is_marked_unavailable_with_a_note() {
    let t = tmp();
    let repo = init_repo_in(&t.join("code"), "gone", "g1");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &repo).await;
    std::fs::remove_dir_all(&repo).unwrap();
    let outcome = reg.relocate_search(&id, &roots(&[&t.join("code")])).await.unwrap();
    assert_eq!(outcome, RelocateOutcome::NotFound);
    let p = reg.get(&id).unwrap();
    assert_eq!(p.freshness, Freshness::Unavailable);
    let note = p.freshness_note.as_deref().unwrap();
    assert!(note.contains("gone") && note.to_lowercase().contains("reconnect"), "{note}");
    // The cloud sees it as unavailable too.
    assert_eq!(reg.report(&id).unwrap().freshness, Freshness::Unavailable);
    // And with no authorised roots the answer is the same: ask the person to reconnect.
    assert_eq!(
        reg.relocate_search(&id, &AuthorizedRoots::in_memory(vec![])).await.unwrap(),
        RelocateOutcome::NotFound
    );
}

#[tokio::test]
async fn update_location_checks_identity_and_only_local_force_overrides() {
    let t = tmp();
    let a = init_repo_in(&t.join("one"), "app", "u1");
    let other = init_repo_in(&t.join("two"), "app", "u2");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &a).await;

    // A different repository is refused, whatever its folder is called.
    match reg.update_location(&id, &other).await {
        Err(RegistryError::IdentityMismatch { reason, .. }) => assert!(reason.contains("different repository"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(reg.get(&id).unwrap().path, a);
    // A plain folder is refused too.
    let plain = t.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert!(matches!(reg.update_location(&id, &plain).await, Err(RegistryError::IdentityMismatch { .. })));
    assert!(matches!(reg.update_location(&id, &t.join("nope")).await, Err(RegistryError::NotADirectory(_))));

    // The same repository at a new path is accepted.
    let moved = t.join("three/app");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(&a, &moved).unwrap();
    reg.update_location(&id, &moved).await.unwrap();
    assert_eq!(reg.get(&id).unwrap().path, std::fs::canonicalize(&moved).unwrap());
    // A path used by another project is refused.
    let other_id = connect_id(&mut reg, &other).await;
    assert!(matches!(reg.update_location(&id, &other).await, Err(RegistryError::PathInUse { project_id, .. }) if project_id == other_id));

    // Only local code can force a different repository.
    reg.force_update_location(&id, &plain, LocalAuthority::assert_local()).await.unwrap();
    let p = reg.get(&id).unwrap();
    assert_eq!(p.path, std::fs::canonicalize(&plain).unwrap());
    assert_eq!(p.identity.kind, IdentityKind::Folder);
    assert!(p.recent_activity.iter().any(|a| a.text.contains("different repository")));
}

#[tokio::test]
async fn plain_folders_are_projects_identified_by_path() {
    let t = tmp();
    let folder = t.join("notes-site");
    write(&folder, "index.html", "<h1>hi</h1>");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &folder).await;
    let p = reg.get(&id).unwrap();
    assert_eq!(p.identity.kind, IdentityKind::Folder);
    assert_eq!(p.language.as_deref(), Some("HTML"));
    assert!(p.git.is_none());
    assert_eq!(p.freshness, Freshness::Current);
    // Edits are noticed without git.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    write(&folder, "about.html", "<p>about</p>");
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::ChangesDetected);
    // A moved plain folder cannot be tracked automatically.
    let moved = t.join("moved-site");
    std::fs::rename(&folder, &moved).unwrap();
    assert_eq!(reg.verify_available(&id).await.unwrap(), Availability::FolderMissing);
    assert!(matches!(reg.update_location(&id, &moved).await, Err(RegistryError::IdentityMismatch { .. })));
    assert_eq!(reg.relocate_search(&id, &roots(&[&t.path])).await.unwrap(), RelocateOutcome::NotFound);
}

#[tokio::test]
async fn freshness_follows_the_real_repository() {
    let t = tmp();
    let repo = init_repo_in(&t.path, "live", "f1");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &repo).await;
    assert_eq!(reg.get(&id).unwrap().freshness, Freshness::Current);
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::Current);

    // A new dirty file: changes detected.
    write(&repo, "scratch.txt", "work in progress\n");
    let e = reg.check_freshness(&id).await.unwrap();
    assert_eq!(e.state, Freshness::ChangesDetected, "{}", e.note);
    assert_eq!(reg.get(&id).unwrap().git.as_ref().unwrap().changed_files, 1);
    // Editing the already-dirty file again keeps it ChangesDetected (and the report reflects it).
    assert_eq!(reg.report(&id).unwrap().freshness, Freshness::ChangesDetected);

    // A branch switch outside the agent: stale, with a note naming both branches.
    git(&repo, &["checkout", "-q", "-b", "feature"]);
    let e = reg.check_freshness(&id).await.unwrap();
    assert_eq!(e.state, Freshness::Stale);
    assert!(e.note.contains("main") && e.note.contains("feature"), "{}", e.note);
    assert_eq!(reg.get(&id).unwrap().git.as_ref().unwrap().branch.as_deref(), Some("feature"));

    // Refreshing absorbs it.
    assert!(matches!(reg.refresh(&id).await.unwrap(), RefreshOutcome::Refreshed { .. }));
    assert_eq!(reg.get(&id).unwrap().freshness, Freshness::Current);
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::Current);

    // A commit outside the agent: stale.
    commit_all(&repo, "outside commit");
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::Stale);
    reg.refresh(&id).await.unwrap();

    // Age over the TTL: stale.
    reg.set_ttl_secs(-1);
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::Stale);
    reg.set_ttl_secs(900);
    reg.refresh(&id).await.unwrap();

    // The folder disappears: unavailable. It comes back: stale, until refreshed.
    let parked = t.join("parked");
    std::fs::rename(&repo, &parked).unwrap();
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::Unavailable);
    std::fs::rename(&parked, &repo).unwrap();
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::Stale);
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::Stale, "stays stale until a refresh");
    reg.refresh(&id).await.unwrap();
    assert_eq!(reg.check_freshness(&id).await.unwrap().state, Freshness::Current);
}

#[tokio::test]
async fn verified_commands_are_only_set_by_recorded_runs() {
    let t = tmp();
    let repo = init_repo_in(&t.path, "cmds", "v1");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &repo).await;
    assert!(reg.get(&id).unwrap().test_commands.iter().all(|c| c.verified_at.is_none()));
    assert!(reg.record_command_result(&id, CommandKind::Test, "cargo test", true).unwrap());
    let c = &reg.get(&id).unwrap().test_commands[0];
    assert_eq!((c.command.as_str(), c.last_ok), ("cargo test", Some(true)));
    assert!(c.verified_at.is_some());
    reg.record_command_result(&id, CommandKind::Test, "cargo test", false).unwrap();
    assert_eq!(reg.get(&id).unwrap().test_commands[0].last_ok, Some(false));
    // An unknown command that was really run is remembered too.
    assert!(!reg.record_command_result(&id, CommandKind::Build, "make dist", true).unwrap());
    // A refresh keeps verification records of unchanged commands.
    reg.refresh(&id).await.unwrap();
    let tests = &reg.get(&id).unwrap().test_commands;
    assert!(tests.iter().any(|c| c.command == "cargo test" && c.verified_at.is_some() && c.last_ok == Some(false)));
    assert!(reg.get(&id).unwrap().build_commands.iter().any(|c| c.command == "make dist"));
    // It survives a restart.
    let again = registry(&t);
    assert!(again.get(&id).unwrap().test_commands.iter().any(|c| c.verified_at.is_some()));
}

#[tokio::test]
async fn refresh_rereads_manifests_and_invalidates_the_summary_on_head_change() {
    let t = tmp();
    let repo = init_repo_in(&t.path, "evolving", "e1");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &repo).await;
    reg.set_summary(&id, "A small Rust library with one binary.").unwrap();
    assert_eq!(reg.report(&id).unwrap().summary.as_deref(), Some("A small Rust library with one binary."));

    // A new manifest appears and the project gains a framework.
    write(&repo, "package.json", r#"{"name":"ui","scripts":{"build":"vite build","test":"vitest"},"dependencies":{"vue":"3"}}"#);
    commit_all(&repo, "add a web ui");
    let out = reg.refresh(&id).await.unwrap();
    assert_eq!(out, RefreshOutcome::Refreshed { summary_invalidated: true });
    let p = reg.get(&id).unwrap();
    assert!(p.summary_stale);
    assert!(reg.report(&id).unwrap().summary.is_none(), "a stale summary is not reported");
    assert!(p.build_commands.iter().any(|c| c.command == "npm run build"));
    assert!(p.test_commands.iter().any(|c| c.command == "npm test"));
    reg.set_summary(&id, "Rust core plus a Vue UI.").unwrap();
    assert!(!reg.get(&id).unwrap().summary_stale);

    // The file index tells the registry when a manifest changed.
    let mut index = chalk_agent::index::FileIndex::build(&repo, &id, Default::default()).await.unwrap();
    write(&repo, "src/util.rs", "pub fn x() {}\n");
    let u = index.reindex_incremental(&["src/util.rs".to_string()]).await;
    assert!(!reg.apply_index_update(&id, &u).unwrap());
    write(&repo, "Cargo.toml", "[package]\nname = \"evolving\"\ndescription = \"changed\"\n");
    let u = index.reindex_incremental(&["Cargo.toml".to_string()]).await;
    assert!(u.invalidates_summary());
    assert!(reg.apply_index_update(&id, &u).unwrap());
    assert!(reg.get(&id).unwrap().summary_stale);
}

#[tokio::test]
async fn grants_are_per_project_persistent_and_tighten_only_from_the_cloud() {
    let t = tmp();
    let repo = init_repo_in(&t.path, "granted", "p1");
    let mut reg = registry(&t);
    let id = connect_id(&mut reg, &repo).await;
    use chalk_agent::policy::TightenOutcome::*;
    assert!(matches!(reg.tighten_grant(&id, Capability::EditFiles, GrantMode::Ask).unwrap(), Applied { .. }));
    assert!(matches!(reg.tighten_grant(&id, Capability::Network, GrantMode::Allow).unwrap(), IgnoredWidening { .. }));
    assert_eq!(reg.get(&id).unwrap().grants[&Capability::EditFiles], GrantMode::Ask);
    assert_eq!(reg.get(&id).unwrap().grants[&Capability::Network], GrantMode::Ask);
    assert_eq!(registry(&t).get(&id).unwrap().grants[&Capability::EditFiles], GrantMode::Ask);
    reg.set_grant_local(&id, Capability::Network, GrantMode::Allow, LocalAuthority::assert_local()).unwrap();
    assert_eq!(reg.policy(&id).unwrap().mode(Capability::Network), GrantMode::Allow);
    // Disconnecting forgets the project but never touches the folder.
    let removed = reg.disconnect(&id).unwrap();
    assert_eq!(removed.path, repo);
    assert!(repo.join("src/main.rs").exists());
    assert!(registry(&t).get(&id).is_none());
    assert!(matches!(reg.disconnect(&id), Err(RegistryError::NotFound(_))));
}

#[tokio::test]
async fn a_corrupt_registry_file_is_set_aside_not_trusted() {
    let t = tmp();
    let d = dev(&t);
    std::fs::write(d.registry_path(), "{ this is not json").unwrap();
    let reg = Registry::open(&d).unwrap();
    assert!(reg.list().is_empty());
    assert!(reg.was_reset().unwrap().contains("unreadable"));
    let kept: Vec<PathBuf> = std::fs::read_dir(d.root())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().contains("registry.json.corrupt"))
        .collect();
    assert_eq!(kept.len(), 1);
}
