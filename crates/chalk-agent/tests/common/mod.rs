//! Shared helpers for the integration tests: real temporary git repositories.
#![allow(dead_code)]

pub mod agent_rt;
pub mod mock_model;

use chalk_agent::devdir::DevDir;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Run the real `git` CLI in `dir` with the person's global configuration out of the way.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_output(dir, args);
    assert!(
        out.status.success(),
        "git {args:?} failed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn git_output(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Chalk Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "core.autocrlf=false",
            "-c",
            "advice.detachedHead=false",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git is installed")
}

/// A temporary directory with its canonical path (macOS temp dirs are symlinks).
pub struct Tmp {
    pub dir: TempDir,
    pub path: PathBuf,
}

pub fn tmp() -> Tmp {
    let dir = tempfile::Builder::new().prefix("chalk-agent-test-").tempdir().unwrap();
    let path = std::fs::canonicalize(dir.path()).unwrap();
    Tmp { dir, path }
}

impl Tmp {
    pub fn join(&self, rel: &str) -> PathBuf {
        self.path.join(rel)
    }
}

pub fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, content).unwrap();
}

pub fn read(dir: &Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap()
}

/// A git repository with one commit on `main`.
pub struct Repo {
    pub tmp: Tmp,
    pub path: PathBuf,
}

/// Create a repository named `name` under a fresh temporary directory. `seed` makes the first
/// commit unique, so two repositories never share a root commit by accident.
pub fn init_repo_in(parent: &Path, name: &str, seed: &str) -> PathBuf {
    let path = parent.join(name);
    std::fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    write(&path, "README.md", &format!("# {name}\n\nseed {seed}\n"));
    write(&path, "src/main.rs", "fn main() {\n    println!(\"hello\");\n}\n");
    write(&path, "src/lib.rs", "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n");
    write(&path, ".gitignore", "target/\nnode_modules/\n");
    write(
        &path,
        "Cargo.toml",
        &format!("[package]\nname = \"{name}\"\ndescription = \"A test project\"\nversion = \"0.1.0\"\n"),
    );
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-q", "-m", &format!("initial commit {seed}")]);
    std::fs::canonicalize(&path).unwrap()
}

pub fn init_repo() -> Repo {
    let tmp = tmp();
    let seed = chalk_agent::util::random_hex(6);
    let path = init_repo_in(&tmp.path, "project", &seed);
    Repo { tmp, path }
}

pub fn commit_all(dir: &Path, msg: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

pub fn dev(tmp: &Tmp) -> DevDir {
    DevDir::open(tmp.path.join("agent-home")).unwrap()
}

/// SHA-256 of every file under `.git` that a read-only command must not change (index, HEAD, refs).
pub fn git_state_fingerprint(repo: &Path) -> String {
    let mut parts = Vec::new();
    for rel in [".git/index", ".git/HEAD"] {
        parts.push(chalk_agent::util::hash_file(&repo.join(rel), u64::MAX).unwrap_or_default());
    }
    parts.push(git(repo, &["for-each-ref"]));
    parts.push(git(repo, &["--no-optional-locks", "status", "--porcelain=v2", "--branch", "-z"]));
    parts.join("|")
}
