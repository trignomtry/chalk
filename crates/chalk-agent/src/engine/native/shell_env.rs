//! The environment shell commands run in: the person's own.
//!
//! The agent is started by launchd or systemd, whose environment has little in common with a
//! terminal. A build that works in the person's terminal has to work here too, so their login shell
//! is asked once for its environment. Variables that look like secrets are left out: a command that
//! really needs one can still get it the way the project does (a `.env` file, a keychain).

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;

/// The shell commands run with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shell {
    pub path: String,
    pub name: String,
}

/// The person's shell when it understands ordinary command lines, else bash or sh.
pub(crate) fn detect() -> Shell {
    let own = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).or_else(login_shell);
    let mut candidates: Vec<String> = own.into_iter().filter(|s| s.ends_with("/zsh") || s.ends_with("/bash")).collect();
    candidates.extend(["/bin/bash", "/usr/bin/bash", "/bin/sh"].map(String::from));
    let path = candidates.into_iter().find(|p| Path::new(p).is_file()).unwrap_or_else(|| "/bin/sh".into());
    let name = path.rsplit('/').next().unwrap_or("sh").to_string();
    Shell { path, name }
}

#[cfg(unix)]
fn login_shell() -> Option<String> {
    // SAFETY: getpwuid returns a pointer to static storage or null; it is read at once.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() || (*pw).pw_shell.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr((*pw).pw_shell).to_string_lossy().into_owned())
    }
}

#[cfg(not(unix))]
fn login_shell() -> Option<String> {
    None
}

/// Does this variable's name say it holds a secret?
pub(crate) fn looks_secret(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    if matches!(n.as_str(), "SSH_AUTH_SOCK" | "SSH_AGENT_PID" | "KEYTIMEOUT") {
        return false;
    }
    ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "PASSPHRASE", "CREDENTIAL", "APIKEY", "_KEY", "PRIVATE_KEY", "_AUTH", "_PAT", "DATABASE_URL"]
        .iter()
        .any(|w| if w.starts_with('_') { n.ends_with(w) || n.contains(&format!("{w}_")) } else { n.contains(w) })
}

const MARK: &str = "__chalk_env__";

async fn ask_login_shell(shell: &Shell) -> Option<Vec<(String, String)>> {
    let script = format!("printf '%s' {MARK}; /usr/bin/env -0; printf '%s' {MARK}");
    let mut cmd = tokio::process::Command::new(&shell.path);
    // Interactive too: many people set PATH in .zshrc or .bashrc.
    cmd.args(["-l", "-i", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("TERM", "dumb")
        .env("DISABLE_AUTO_UPDATE", "true")
        .env("CHALK_RESOLVING_ENVIRONMENT", "1")
        .kill_on_drop(true);
    if let Some(home) = crate::util::home_dir() {
        cmd.current_dir(home);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().ok()?;
    let mut guard = super::util::GroupGuard::new(child.id().unwrap_or(0) as i32);
    let mut out = child.stdout.take()?;
    let read = async {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = out.read(&mut chunk).await.ok()?;
            bytes.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&bytes);
            // Don't wait for the shell to exit: a start-up file may leave something running.
            if text.matches(MARK).count() >= 2 {
                return Some(text.into_owned());
            }
            if n == 0 || bytes.len() > 4 * 1024 * 1024 {
                return None;
            }
        }
    };
    let text = tokio::time::timeout(Duration::from_secs(8), read).await.ok().flatten()?;
    if tokio::time::timeout(Duration::from_millis(500), child.wait()).await.is_ok() {
        guard.disarm();
    }
    parse(&text)
}

fn parse(text: &str) -> Option<Vec<(String, String)>> {
    let from = text.find(MARK)? + MARK.len();
    let to = text.rfind(MARK)?;
    let vars: Vec<(String, String)> = text
        .get(from..to)?
        .split('\0')
        .filter_map(|line| line.split_once('='))
        .filter(|(k, _)| !k.is_empty() && !matches!(*k, "_" | "SHLVL" | "PWD" | "OLDPWD" | "TERM" | "DISABLE_AUTO_UPDATE" | "CHALK_RESOLVING_ENVIRONMENT"))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    vars.iter().any(|(k, _)| k == "PATH").then_some(vars)
}

/// The environment for shell commands. The login shell is asked once per agent process.
pub(crate) async fn environment(shell: &Shell, extra: &[(String, String)]) -> Vec<(String, String)> {
    static LOGIN: tokio::sync::OnceCell<Option<Vec<(String, String)>>> = tokio::sync::OnceCell::const_new();
    let login = LOGIN.get_or_init(|| ask_login_shell(shell)).await;
    let own: Vec<(String, String)> = std::env::vars().collect();
    let mut env: std::collections::BTreeMap<String, String> = own.iter().cloned().collect();
    if let Some(login) = login {
        env.extend(login.iter().cloned());
        // Keep the places only the agent's own PATH knows about.
        if let (Some(theirs), Some((_, ours))) = (env.get("PATH").cloned(), own.iter().find(|(k, _)| k == "PATH")) {
            let mut parts: Vec<&str> = theirs.split(':').collect();
            for p in ours.split(':') {
                if !parts.contains(&p) {
                    parts.push(p);
                }
            }
            env.insert("PATH".into(), parts.join(":"));
        }
    }
    env.retain(|k, _| !looks_secret(k));
    // Nobody is at the keyboard: no pagers, editors, prompts or colours.
    for (k, v) in [
        ("TERM", "dumb"),
        ("NO_COLOR", "1"),
        ("PAGER", "cat"),
        ("GIT_PAGER", "cat"),
        ("GIT_EDITOR", "true"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("CHALK_BUILD", "1"),
    ] {
        env.insert(k.into(), v.into());
    }
    for (k, v) in extra {
        env.insert(k.clone(), v.clone());
    }
    env.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_recognised_by_name() {
        for n in ["OPENAI_API_KEY", "GITHUB_TOKEN", "AWS_SECRET_ACCESS_KEY", "DB_PASSWORD", "NPM_CONFIG__AUTH", "GH_PAT", "DATABASE_URL"] {
            assert!(looks_secret(n), "{n}");
        }
        for n in ["PATH", "HOME", "SSH_AUTH_SOCK", "KEYBOARD", "CARGO_HOME", "LANG", "PATTERN", "MONKEY"] {
            assert!(!looks_secret(n), "{n}");
        }
    }

    #[test]
    fn noise_around_the_environment_is_ignored() {
        let text = format!("Welcome!\n{MARK}PATH=/a:/b\0MULTI=one\ntwo\0PWD=/x\0{MARK}bye");
        let vars = parse(&text).unwrap();
        assert_eq!(vars, vec![("PATH".to_string(), "/a:/b".to_string()), ("MULTI".to_string(), "one\ntwo".to_string())]);
        assert!(parse("no marks").is_none());
    }
}
