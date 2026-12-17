//! Mac computer control for Chalk for Mac.
//!
//! The server's `use_computer` tool has already had its AppleScript reviewed by the separate
//! safety reviewer before it is queued on the signed-in person's `/api/computer/poll`. This
//! background loop polls with the app's own session, runs each script with `/usr/bin/osascript`
//! (never through a shell), stops it if it takes too long, and posts the result back. Doing the
//! poll in Rust keeps it working when the WKWebView is backgrounded behind another app, which is
//! exactly when Chalk is using the computer.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::Inner;

const POLL_INTERVAL: Duration = Duration::from_millis(600);
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_TEXT: usize = 4_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScriptOutcome {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

fn clip(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= MAX_TEXT {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(MAX_TEXT - 1).collect::<String>())
    }
}

/// Starts the background poller. Only the Mac app runs AppleScript for computer control.
pub fn spawn(inner: Arc<Inner>) {
    #[cfg(target_os = "macos")]
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            let Some(session) = inner.session() else {
                continue;
            };
            let url = format!("{}/api/computer/poll", inner.server);
            let resp = match inner.http.get(&url).bearer_auth(&session).send().await {
                Ok(r) => r,
                Err(_) => continue,
            };
            if resp.status().as_u16() == 401 {
                crate::auth::delete_session(&inner.session_path);
                if let Ok(mut slot) = inner.session.lock() {
                    *slot = None;
                }
                continue;
            }
            if !resp.status().is_success() {
                continue;
            }
            let value: serde_json::Value = match resp.json().await {
                Ok(v) => v,
                Err(_) => continue,
            };
            let Some(commands) = value.get("commands").and_then(|v| v.as_array()) else {
                continue;
            };
            for command in commands {
                let id = command.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                let script = command.get("script").and_then(|v| v.as_str()).unwrap_or("");
                if id == 0 || script.trim().is_empty() {
                    continue;
                }
                let outcome = run_script(script).await;
                let body = json!({
                    "id": id,
                    "ok": outcome.ok,
                    "stdout": outcome.stdout,
                    "stderr": outcome.stderr,
                });
                let _ = inner
                    .http
                    .post(format!("{}/api/computer/result", inner.server))
                    .bearer_auth(&session)
                    .json(&body)
                    .send()
                    .await;
            }
        }
    });
    #[cfg(not(target_os = "macos"))]
    {
        let _ = inner;
    }
}

pub(crate) async fn run_script(script: &str) -> ScriptOutcome {
    #[cfg(target_os = "macos")]
    {
        use std::process::Stdio;
        use tokio::io::AsyncWriteExt;

        let mut child = match tokio::process::Command::new("/usr/bin/osascript")
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                return ScriptOutcome {
                    ok: false,
                    stdout: String::new(),
                    stderr: format!("Couldn't start osascript: {e}"),
                };
            }
        };
        if let Some(mut stdin) = child.stdin.take() {
            let mut bytes = script.as_bytes().to_vec();
            if !bytes.ends_with(b"\n") {
                bytes.push(b'\n');
            }
            if let Err(e) = stdin.write_all(&bytes).await {
                let _ = child.kill().await;
                return ScriptOutcome {
                    ok: false,
                    stdout: String::new(),
                    stderr: format!("Couldn't send the script to osascript: {e}"),
                };
            }
        }
        match tokio::time::timeout(SCRIPT_TIMEOUT, child.wait_with_output()).await {
            Ok(Ok(output)) => ScriptOutcome {
                ok: output.status.success(),
                stdout: clip(&String::from_utf8_lossy(&output.stdout)),
                stderr: clip(&String::from_utf8_lossy(&output.stderr)),
            },
            Ok(Err(e)) => ScriptOutcome {
                ok: false,
                stdout: String::new(),
                stderr: format!("osascript failed: {e}"),
            },
            Err(_) => ScriptOutcome {
                ok: false,
                stdout: String::new(),
                stderr: "The script took too long and was stopped.".to_string(),
            },
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = script;
        ScriptOutcome {
            ok: false,
            stdout: String::new(),
            stderr: "Computer control is only available in Chalk for Mac.".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_keeps_short_text_and_truncates_long_text_on_char_boundaries() {
        assert_eq!(clip("  hi  "), "hi");
        let long = "é".repeat(MAX_TEXT + 10);
        let out = clip(&long);
        assert_eq!(out.chars().count(), MAX_TEXT);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn script_runs_through_osascript() {
        #[cfg(target_os = "macos")]
        tauri::async_runtime::block_on(async {
            let out = run_script("return 6 * 7").await;
            assert!(out.ok, "{:?}", out.stderr);
            assert_eq!(out.stdout.trim(), "42");
            let bad = run_script("this is not apple script {{{").await;
            assert!(!bad.ok);
            assert!(!bad.stderr.is_empty());
        });
    }
}
