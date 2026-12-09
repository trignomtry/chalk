//! Turning an engine's permission request into a decision, using the policy layer.
//!
//! The engine never decides anything: every read, edit, command, network use or outside-the-project
//! access it wants arrives as a [`PermissionRequest`] and is judged here against the project's
//! grants, the path guard and the shell command classifier.
//!
//! * **Allow** is answered quietly: ordinary development commands and in-project edits do not
//!   turn into prompts.
//! * **Ask** becomes an approval the person answers (on the phone, in the browser...).
//! * **Deny** is answered with a reason the engine can read.
//!
//! Hard rules, whatever the grants say: sensitive files are never read; writes outside the project
//! or inside `.git/` are refused; destructive commands, publishes, deploys and branch switches
//! always ask and can never be remembered.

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
        PermissionKind::External => judge_external(env, req),
        PermissionKind::Other => Judgement::Ask(
            ask(ApprovalKind::Other, None, format!("The coding assistant wants to do something Chalk does not recognise: {}.", req.title), false, req.command.as_deref().unwrap_or(""), req.paths.iter().map(|p| shown(p)).collect()),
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
    for p in &req.paths {
        match env.guard.resolve(p, Access::Read) {
            Ok(r) if r.sensitive => {
                return Judgement::Deny(format!(
                    "'{}' may hold passwords or keys, so Chalk never reads it. Work without it, or ask the person to tell you what you need to know.",
                    r.relative
                ));
            }
            Ok(_) => {}
            Err(PathError::OutsideProject { .. } | PathError::SymlinkEscape { .. }) => {
                if crate::policy::is_sensitive(p) {
                    return Judgement::Deny(format!("'{}' may hold passwords or keys, so Chalk never reads it.", shown(p)));
                }
                outside.push(shown(p));
            }
            Err(e) => return Judgement::Deny(format!("That path can't be used: {e}.")),
        }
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

fn judge_edit(env: &JudgeEnv<'_>, req: &PermissionRequest) -> Judgement {
    if env.kind == TaskKind::Inspect {
        return Judgement::Deny("This task is read-only, so it can't change files.".to_string());
    }
    let mode = env.policy.mode(Capability::EditFiles);
    if mode == GrantMode::Deny {
        return Judgement::Deny("Editing files is turned off for this project.".to_string());
    }
    let mut edited = Vec::new();
    let mut sensitive = Vec::new();
    for p in &req.paths {
        match env.guard.resolve(p, Access::Write) {
            Ok(r) => {
                if r.sensitive {
                    sensitive.push(r.relative.clone());
                }
                if !r.relative.is_empty() {
                    edited.push(r.relative);
                }
            }
            Err(PathError::GitInternal { .. }) => {
                return Judgement::Deny("Files inside .git are never changed directly. Use git commands instead.".to_string());
            }
            Err(PathError::OutsideProject { .. } | PathError::SymlinkEscape { .. } | PathError::DanglingSymlink { .. }) => {
                return Judgement::Deny(format!("'{}' is outside the project, so it can't be changed.", shown(p)));
            }
            Err(e) => return Judgement::Deny(format!("That path can't be used: {e}.")),
        }
    }
    let effects = Effects { edited, ..Effects::default() };
    if !sensitive.is_empty() {
        return Judgement::Ask(
            ask(
                ApprovalKind::SensitiveFile,
                Some(Capability::EditFiles),
                "The task wants to change a file that may hold passwords or keys. Its contents are never shown to Chalk.".to_string(),
                false,
                "",
                sensitive,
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
    if env.kind == TaskKind::Inspect && risk.has(RiskKind::BranchChange) {
        return Judgement::Deny("A read-only task can't switch branches.".to_string());
    }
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
        return Judgement::Deny("That location may hold passwords or keys, so Chalk never opens it.".to_string());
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
    fn sensitive_files_are_never_read_and_editing_them_asks() {
        let (_t, guard) = setup();
        let policy = Policy::default();
        assert!(matches!(judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Read, None, &[".env"])), Judgement::Deny(_)));
        assert!(matches!(judge_with(TaskKind::Inspect, &policy, &guard, &req(PermissionKind::Read, None, &["/etc/ssh/id_rsa"])), Judgement::Deny(_)));
        match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Edit, None, &[".env"])) {
            Judgement::Ask(info, _) => {
                assert_eq!(info.kind, ApprovalKind::SensitiveFile);
                assert!(!info.rememberable);
            }
            other => panic!("{other:?}"),
        }
        // A shell command that touches it also asks, and can not be remembered.
        match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Shell, Some("cat .env"), &[])) {
            Judgement::Ask(info, _) => assert!(!info.rememberable),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn writes_outside_the_project_and_inside_git_are_refused() {
        let (_t, guard) = setup();
        let policy = Policy::default();
        assert!(matches!(judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Edit, None, &["/etc/hosts"])), Judgement::Deny(_)));
        assert!(matches!(judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Edit, None, &["../elsewhere.txt"])), Judgement::Deny(_)));
        assert!(matches!(judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Edit, None, &[".git/hooks/pre-commit"])), Judgement::Deny(_)));
        // Reading outside the project asks (never remembered).
        match judge_with(TaskKind::Edit, &policy, &guard, &req(PermissionKind::Read, None, &["/usr/include/stdio.h"])) {
            Judgement::Ask(info, _) => assert!(!info.rememberable),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn inspect_tasks_cannot_edit_and_grants_are_respected() {
        let (_t, guard) = setup();
        let mut grants = default_grants();
        grants.insert(Capability::EditFiles, GrantMode::Ask);
        grants.insert(Capability::ReadFiles, GrantMode::Ask);
        let policy = Policy::new(grants);
        assert!(matches!(judge_with(TaskKind::Inspect, &Policy::default(), &guard, &req(PermissionKind::Edit, None, &["src/a.rs"])), Judgement::Deny(_)));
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
        assert!(matches!(judge_with(TaskKind::Inspect, &policy, &guard, &req(PermissionKind::Shell, Some("git checkout other"), &[])), Judgement::Deny(_)));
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
