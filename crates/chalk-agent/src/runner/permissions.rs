//! Turning an engine's permission request into a decision, using the policy layer.
//!
//! The engine never decides anything: every read, edit, command, network use or outside-the-project
//! access it wants arrives as a [`PermissionRequest`] and is judged here against the project's
//! grants, the path guard and the shell command classifier.
//!
//! * **Allow** is answered quietly: ordinary development commands, searches and in-project edits
//!   do not turn into prompts.
//! * **Ask** is a request that *might* be risky. The runner first gives a separate safety reviewer
//!   agent a look at it; the person is asked only when the reviewer also thinks it could be
//!   dangerous (or when the reviewer cannot answer).
//! * **Deny** is answered with a reason the engine can read.
//!
//! The runner never adds hard denials of its own: sensitive files, paths outside the project,
//! writes inside `.git/` and edits during a read-only task all become reviewer/user approvals.
//! The only refusals are the project's own `deny` grants (plus a reviewer's clear refusal).

use crate::engine::{PermissionKind, PermissionRequest};
use crate::policy::{Access, AskInfo, PathError, PathGuard, Policy, RiskKind, Verdict};
use chalk_protocol::{ApprovalKind, Capability, GrantMode, TaskKind};

/// What allowing a request will do, so the runner can tell its change monitor and lease.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effects {
    /// Project-relative paths an edit will change.
    pub edited: Vec<String>,
    /// The shell command that will run.
    pub shell: Option<String>,
    /// The command is a git command (it may move HEAD).
    pub git: bool,
    /// The command switches branch or detaches HEAD.
    pub branch_change: bool,
}

/// The verdict on one request.
#[derive(Debug, Clone, PartialEq)]
pub enum Judgement {
    Allow(Effects),
    Deny(String),
    Ask(Box<AskInfo>, Effects),
}

/// What [`judge`] needs to know.
pub struct JudgeEnv<'a> {
    pub kind: TaskKind,
    pub policy: &'a Policy,
    pub guard: &'a PathGuard,
}

fn ask(kind: ApprovalKind, capability: Option<Capability>, reason: String, rememberable: bool, command: &str, paths: Vec<String>) -> Box<AskInfo> {
    Box::new(AskInfo { kind, capability, reason, rememberable, command: command.to_string(), paths })
}

fn shown(path: &str) -> String {
    crate::util::display_path(std::path::Path::new(path))
}

/// Decide what to do with `req`.
pub fn judge(env: &JudgeEnv<'_>, req: &PermissionRequest) -> Judgement {
    match req.kind {
        PermissionKind::Read => judge_read(env, req),
        PermissionKind::Edit => judge_edit(env, req),
        PermissionKind::Shell => judge_shell(env, req),
        PermissionKind::Network => judge_network(env, req),
        PermissionKind::Search => judge_search(env, req),
        PermissionKind::External => judge_external(env, req),
        PermissionKind::Other => Judgement::Ask(
            ask(ApprovalKind::Other, None, format!("The coding assistant needs your OK: {}.", req.title), false, req.command.as_deref().unwrap_or(""), req.paths.iter().map(|p| shown(p)).collect()),
            Effects::default(),
        ),
    }
}

fn judge_read(env: &JudgeEnv<'_>, req: &PermissionRequest) -> Judgement {
    let mode = env.policy.mode(Capability::ReadFiles);
    if mode == GrantMode::Deny {
        return Judgement::Deny("Reading files is turned off for this project.".to_string());
    }
    let mut outside: Vec<String> = Vec::new();
    let mut sensitive: Vec<String> = Vec::new();
    for p in &req.paths {
        match env.guard.resolve(p, Access::Read) {
            Ok(r) => {
                if r.sensitive {
                    sensitive.push(if r.relative.is_empty() { shown(p) } else { r.relative });
                }
            }
            Err(PathError::OutsideProject { .. } | PathError::SymlinkEscape { .. }) => {
                if crate::policy::is_sensitive(p) {
                    sensitive.push(shown(p));
                } else {
                    outside.push(shown(p));
                }
            }
            Err(e) => {
                return Judgement::Ask(
                    ask(
                        ApprovalKind::Other,
                        Some(Capability::ReadFiles),
                        format!("The task wants to use a path Chalk could not check ({e}). Approve only if you trust it."),
                        false,
                        "",
                        vec![shown(p)],
                    ),
                    Effects::default(),
                );
            }
        }
    }
    if !sensitive.is_empty() {
        return Judgement::Ask(
            ask(
                ApprovalKind::SensitiveFile,
                Some(Capability::ReadFiles),
                "The task wants to read a file that may hold passwords or keys. If you approve, the assistant will see its contents.".to_string(),
                false,
                "",
                sensitive,
            ),
            Effects::default(),
        );
    }
    if !outside.is_empty() {
        return Judgement::Ask(
            ask(ApprovalKind::Other, Some(Capability::ReadFiles), "The task wants to read something outside the project folder.".to_string(), false, "", outside),
            Effects::default(),
        );
    }
    if mode == GrantMode::Ask {
        return Judgement::Ask(
            ask(ApprovalKind::Other, Some(Capability::ReadFiles), "Reading files in this project needs your approval.".to_string(), true, "", req.paths.clone()),
            Effects::default(),
        );
    }
    Judgement::Allow(Effects::default())
}

/// A project content search is ordinary work unless the folder it scans contains a sensitive
/// file, in which case the search could pull a secret into the model's context and is reviewed.
fn judge_search(env: &JudgeEnv<'_>, req: &PermissionRequest) -> Judgement {
    let mode = env.policy.mode(Capability::ReadFiles);
    if mode == GrantMode::Deny {
        return Judgement::Deny("Reading files is turned off for this project.".to_string());
    }
    let mut paths: Vec<String> = if req.paths.is_empty() { vec![".".to_string()] } else { req.paths.clone() };
    paths.sort();
    paths.dedup();
    for p in &paths {
        match env.guard.resolve(p, Access::Read) {
            Ok(r) => {
                if r.sensitive {
                    return Judgement::Ask(
                        ask(
                            ApprovalKind::SensitiveFile,
                            Some(Capability::ReadFiles),
                            "The task wants to search a file that may hold passwords or keys.".to_string(),
                            false,
                            "",
                            vec![if r.relative.is_empty() { shown(p) } else { r.relative }],
                        ),
                        Effects::default(),
                    );
                }
                if let Some(found) = first_sensitive_in(env.guard.root(), &r.absolute) {
                    return Judgement::Ask(
                        ask(
                            ApprovalKind::SensitiveFile,
                            Some(Capability::ReadFiles),
                            "The task wants to search a folder that contains files that may hold passwords or keys. If you approve, the assistant may see their contents.".to_string(),
                            false,
                            "",
                            vec![found],
                        ),
                        Effects::default(),
                    );
                }
            }
            Err(PathError::OutsideProject { .. } | PathError::SymlinkEscape { .. }) => {
                return Judgement::Ask(
                    ask(
                        ApprovalKind::Other,
                        Some(Capability::ReadFiles),
                        "The task wants to search outside the project folder.".to_string(),
                        false,
                        "",
                        vec![shown(p)],
                    ),
                    Effects::default(),
                );
            }
            Err(e) => {
                return Judgement::Ask(
                    ask(
                        ApprovalKind::Other,
                        Some(Capability::ReadFiles),
                        format!("The task wants to search a path Chalk could not check ({e})."),
                        false,
                        "",
                        vec![shown(p)],
                    ),
                    Effects::default(),
                );
            }
        }
    }
    if mode == GrantMode::Ask {
        return Judgement::Ask(
            ask(
                ApprovalKind::Other,
                Some(Capability::ReadFiles),
                "Reading files in this project needs your approval.".to_string(),
                true,
                "",
                paths,
            ),
            Effects::default(),
        );
    }
    Judgement::Allow(Effects::default())
}

/// First sensitive file under `dir` (bounded walk). `.git` and build/dependency noise are skipped:
/// git internals are not searched by the built-in search tool and would otherwise flag every repo.
fn first_sensitive_in(root: &std::path::Path, dir: &std::path::Path) -> Option<String> {
    let mut stack: Vec<(std::path::PathBuf, usize)> = vec![(dir.to_path_buf(), 0)];
    let mut seen = 0usize;
    while let Some((current, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&current) else { continue };
        for entry in rd.flatten() {
            seen += 1;
            if seen > 4_000 {
                return Some(".".to_string());
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let rel = path.strip_prefix(root).ok().map(|p| p.to_string_lossy().replace('\\', "/"));
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if is_dir {
                if depth < 6
                    && name != ".git"
                    && name != ".chalk-worktrees"
                    && !crate::index::is_noise_dir(&name)
                {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let candidate = rel.unwrap_or_else(|| name.clone());
            if crate::policy::is_sensitive(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn judge_edit(env: &JudgeEnv<'_>, req: &PermissionRequest) -> Judgement {
    let read_only = env.kind == TaskKind::Inspect;
    let mode = env.policy.mode(Capability::EditFiles);
    if mode == GrantMode::Deny {
        return Judgement::Deny("Editing files is turned off for this project.".to_string());
    }
    let mut edited = Vec::new();
    let mut sensitive = Vec::new();
    let mut restricted: Vec<String> = Vec::new();
    let mut restricted_reason: Option<String> = None;
    for p in &req.paths {
        match env.guard.resolve(p, Access::Write) {
            Ok(r) => {
                if r.sensitive {
                    sensitive.push(if r.relative.is_empty() { shown(p) } else { r.relative.clone() });
                }
                if !r.relative.is_empty() {
                    edited.push(r.relative);
                }
            }
            Err(PathError::GitInternal { .. }) => {
                restricted.push(shown(p));
                restricted_reason.get_or_insert_with(|| {
                    "The task wants to change files inside .git directly, which can break the repository. Use git commands instead when you can.".to_string()
                });
            }
            Err(PathError::OutsideProject { .. } | PathError::SymlinkEscape { .. } | PathError::DanglingSymlink { .. }) => {
                restricted.push(shown(p));
                restricted_reason.get_or_insert_with(|| "The task wants to change a file outside the project folder.".to_string());
            }
            Err(e) => {
                restricted.push(shown(p));
                restricted_reason.get_or_insert_with(|| format!("The task wants to change a path Chalk could not check ({e}). Approve only if you trust it."));
            }
        }
    }
    let effects = Effects { edited, ..Effects::default() };
    if !sensitive.is_empty() {
        return Judgement::Ask(
            ask(
                ApprovalKind::SensitiveFile,
                Some(Capability::EditFiles),
                "The task wants to change a file that may hold passwords or keys. Its contents are never shown in Chalk's log or diff.".to_string(),
                false,
                "",
                sensitive,
            ),
            effects,
        );
    }
    if !restricted.is_empty() {
        return Judgement::Ask(
            ask(
                ApprovalKind::Other,
                Some(Capability::EditFiles),
                restricted_reason.unwrap_or_else(|| "The task wants to change a file that needs your approval.".to_string()),
                false,
                "",
                restricted,
            ),
            effects,
        );
    }
    if read_only {
        return Judgement::Ask(
            ask(
                ApprovalKind::Other,
                Some(Capability::EditFiles),
                "This is a read-only task. Approving will change the project, and the task will no longer be reported as unchanged.".to_string(),
                false,
                "",
                effects.edited.clone(),
            ),
            effects,
        );
    }
    if mode == GrantMode::Ask {
        return Judgement::Ask(
            ask(ApprovalKind::Other, Some(Capability::EditFiles), "Changing files in this project needs your approval.".to_string(), true, "", effects.edited.clone()),
            effects,
        );
    }
    Judgement::Allow(effects)
}

fn judge_shell(env: &JudgeEnv<'_>, req: &PermissionRequest) -> Judgement {
    let command = req.command.clone().unwrap_or_else(|| req.title.clone());
    let root = env.guard.root();
    let (risk, verdict) = env.policy.check_command(&command, root, root);
    let effects = Effects {
        shell: Some(command.clone()),
        git: risk.has(RiskKind::Git) || risk.has(RiskKind::BranchChange) || risk.has(RiskKind::Publish),
        branch_change: risk.has(RiskKind::BranchChange),
        edited: Vec::new(),
    };
    match verdict {
        Verdict::Allow => Judgement::Allow(effects),
        Verdict::Deny(why) => Judgement::Deny(why),
        Verdict::Ask(info) => Judgement::Ask(Box::new(info), effects),
    }
}

fn judge_network(env: &JudgeEnv<'_>, req: &PermissionRequest) -> Judgement {
    match env.policy.mode(Capability::Network) {
        GrantMode::Deny => Judgement::Deny("Using the internet is turned off for this project.".to_string()),
        GrantMode::Ask => Judgement::Ask(
            ask(ApprovalKind::Network, Some(Capability::Network), format!("The task wants to use the internet: {}.", req.title), true, req.command.as_deref().unwrap_or(""), Vec::new()),
            Effects::default(),
        ),
        GrantMode::Allow => Judgement::Allow(Effects::default()),
    }
}

fn judge_external(_env: &JudgeEnv<'_>, req: &PermissionRequest) -> Judgement {
    if req.paths.iter().any(|p| crate::policy::is_sensitive(p)) {
        return Judgement::Ask(
            ask(
                ApprovalKind::SensitiveFile,
                None,
                "The task wants to look outside the project at a location that may hold passwords or keys. If you approve, the assistant will see it.".to_string(),
                false,
                req.command.as_deref().unwrap_or(""),
                req.paths.iter().filter(|p| crate::policy::is_sensitive(p)).map(|p| shown(p)).collect(),
            ),
            Effects::default(),
        );
    }
    Judgement::Ask(
        ask(
            ApprovalKind::Other,
            None,
            "The task wants to look outside the project folder.".to_string(),
            false,
            req.command.as_deref().unwrap_or(""),
            req.paths.iter().map(|p| shown(p)).collect(),
        ),
        Effects::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chalk_protocol::default_grants;

    fn req(kind: PermissionKind, command: Option<&str>, paths: &[&str]) -> PermissionRequest {
        PermissionRequest { id: "p1".into(), kind, title: "t".into(), command: command.map(str::to_string), paths: paths.iter().map(|s| s.to_string()).collect() }
    }

    fn setup() -> (tempfile::TempDir, PathGuard) {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.rs"), "x").unwrap();
        std::fs::write(root.join(".env"), "A=b").unwrap();
        let guard = PathGuard::new(&root).unwrap();
        (tmp, guard)
    }

    fn judge_with(kind: TaskKind, policy: &Policy, guard: &PathGuard, r: &PermissionRequest) -> Judgement {
        judge(&JudgeEnv { kind, policy, guard }, r)
    }

    #[test]
    fn ordinary_work_is_allowed_quietly() {
        let (_t, guard) = setup();
        let policy = Policy::default();
        for r in [
            req(PermissionKind::Read, None, &["src/a.rs"]),
            req(PermissionKind::Edit, None, &["src/new.rs"]),
            req(PermissionKind::Shell, Some("cargo test"), &[]),
            req(PermissionKind::Shell, Some("git status"), &[]),
        ] {
            assert!(matches!(judge_with(TaskKind::Edit, &policy, &guard, &r), Judgement::Allow(_)), "{r:?}");
        }
        match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Edit, None, &["src/a.rs"])) {
            Judgement::Allow(e) => assert_eq!(e.edited, vec!["src/a.rs".to_string()]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sensitive_files_ask_and_can_never_be_remembered() {
        let (_t, guard) = setup();
        let policy = Policy::default();
        for r in [
            req(PermissionKind::Read, None, &[".env"]),
            req(PermissionKind::Read, None, &["/etc/ssh/id_rsa"]),
            req(PermissionKind::Edit, None, &[".env"]),
        ] {
            match judge_with(TaskKind::Edit, &policy, &guard, &r) {
                Judgement::Ask(info, _) => {
                    assert_eq!(info.kind, ApprovalKind::SensitiveFile, "{r:?}");
                    assert!(!info.rememberable, "{r:?}");
                }
                other => panic!("{r:?}: {other:?}"),
            }
        }
        // A shell command that touches a secret also asks, and can not be remembered.
        match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Shell, Some("cat .env"), &[])) {
            Judgement::Ask(info, _) => assert!(!info.rememberable),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn writes_outside_the_project_and_inside_git_ask() {
        let (_t, guard) = setup();
        let policy = Policy::default();
        for r in [
            req(PermissionKind::Edit, None, &["/etc/hosts"]),
            req(PermissionKind::Edit, None, &["../elsewhere.txt"]),
            req(PermissionKind::Edit, None, &[".git/hooks/pre-commit"]),
            req(PermissionKind::Read, None, &["/usr/include/stdio.h"]),
        ] {
            match judge_with(TaskKind::Edit, &policy, &guard, &r) {
                Judgement::Ask(info, _) => assert!(!info.rememberable, "{r:?}"),
                other => panic!("{r:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn inspect_tasks_ask_before_editing_and_grants_are_respected() {
        let (_t, guard) = setup();
        let mut grants = default_grants();
        grants.insert(Capability::EditFiles, GrantMode::Ask);
        grants.insert(Capability::ReadFiles, GrantMode::Ask);
        let policy = Policy::new(grants);
        match judge_with(TaskKind::Inspect, &Policy::default(), &guard, &req(PermissionKind::Edit, None, &["src/a.rs"])) {
            Judgement::Ask(info, _) => assert!(!info.rememberable && info.reason.contains("read-only")),
            other => panic!("{other:?}"),
        }
        match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Edit, None, &["src/a.rs"])) {
            Judgement::Ask(info, _) => assert!(info.rememberable && info.capability == Some(Capability::EditFiles)),
            other => panic!("{other:?}"),
        }
        assert!(matches!(judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Read, None, &["src/a.rs"])), Judgement::Ask(..)));
        let mut denied = default_grants();
        denied.insert(Capability::ExecuteCommands, GrantMode::Deny);
        assert!(matches!(judge_with(TaskKind::Edit, &Policy::new(denied), &guard, &req(PermissionKind::Shell, Some("ls"), &[])), Judgement::Deny(_)));
    }

    #[test]
    fn destructive_commands_always_ask_and_are_never_rememberable() {
        let (_t, guard) = setup();
        let policy = Policy::default();
        for cmd in ["git reset --hard HEAD~3", "rm -rf /", "git clean -fdx", "git push --force origin main"] {
            match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Shell, Some(cmd), &[])) {
                Judgement::Ask(info, _) => assert!(!info.rememberable, "{cmd}"),
                other => panic!("{cmd}: {other:?}"),
            }
        }
        match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Shell, Some("git checkout other"), &[])) {
            Judgement::Ask(info, fx) => {
                assert!(!info.rememberable);
                assert!(fx.branch_change && fx.git);
            }
            other => panic!("{other:?}"),
        }
        match judge_with(TaskKind::Inspect, &policy, &guard, &req(PermissionKind::Shell, Some("git checkout other"), &[])) {
            Judgement::Ask(info, _) => assert!(!info.rememberable),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn searches_are_allowed_unless_they_could_see_a_sensitive_file() {
        let (_t, guard) = setup();
        let policy = Policy::default();
        // No secrets in this folder: a project search is ordinary work.
        assert!(matches!(
            judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Search, None, &["src"])),
            Judgement::Allow(_)
        ));
        // A folder with a sensitive file asks instead of letting the search see it silently.
        for paths in [&["."][..], &[][..]] {
            match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Search, None, paths)) {
                Judgement::Ask(info, _) => {
                    assert_eq!(info.kind, ApprovalKind::SensitiveFile);
                    assert!(!info.rememberable);
                }
                other => panic!("{paths:?}: {other:?}"),
            }
        }
        // A path outside the project is reviewed too.
        assert!(matches!(
            judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Search, None, &["/tmp"])),
            Judgement::Ask(..)
        ));
    }

    #[test]
    fn network_installs_and_unknown_requests_follow_the_policy() {
        let (_t, guard) = setup();
        let policy = Policy::default(); // Network = Ask, InstallDependencies = Ask
        match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Shell, Some("npm install left-pad"), &[])) {
            Judgement::Ask(info, _) => assert!(info.rememberable && info.kind == ApprovalKind::Install),
            other => panic!("{other:?}"),
        }
        assert!(matches!(judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Network, None, &[])), Judgement::Ask(..)));
        assert!(matches!(judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Other, None, &[])), Judgement::Ask(..)));
    }
}
