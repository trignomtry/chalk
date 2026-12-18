//! One-click Build Pro setup on the Mac. The app carries the Chalk Desktop Agent and OpenCode
//! in `Contents/Helpers`; these commands copy the agent to Application Support, point the login
//! service at the bundled OpenCode, pair this Mac, allow a folder, and install the login service.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Manager};

const AGENT_LABEL: &str = "app.vortice.chalk-agent";
const OPENCODE_ENV: &str = "CHALK_OPENCODE_BIN";

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct LocalAgentStatus {
    pub available: bool,
    pub paired_here: bool,
    pub device_id: Option<String>,
    pub service_installed: bool,
    pub helpers_current: bool,
    pub has_git: bool,
    pub apple_silicon: bool,
    pub install_dir: String,
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn install_dir() -> PathBuf {
    home().join("Library/Application Support/Chalk/Agent")
}

fn agent_exe() -> PathBuf {
    install_dir().join("chalk-agent")
}

fn credentials_url() -> PathBuf {
    home().join(".chalk/build-pro/credentials.json")
}

fn service_plist() -> PathBuf {
    home().join("Library/LaunchAgents").join(format!("{AGENT_LABEL}.plist"))
}

fn has_helpers(candidate: &Path) -> bool {
    candidate.join("chalk-agent").is_file() && candidate.join("opencode").is_file()
}

fn bundled_helpers(app: &AppHandle) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(contents) = exe.parent().and_then(|p| p.parent()) {
            let candidate = contents.join("Helpers");
            if has_helpers(&candidate) {
                return Some(candidate);
            }
        }
    }
    if let Ok(dir) = std::env::var("CHALK_HELPERS_DIR") {
        let candidate = PathBuf::from(dir);
        if has_helpers(&candidate) {
            return Some(candidate);
        }
    }
    // Tauri resources copy under Contents/Resources/Helpers when configured that way.
    if let Ok(resource) = app.path().resource_dir() {
        let candidate = resource.join("Helpers");
        if has_helpers(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
}

fn read_manifest(path: &Path) -> Option<serde_json::Value> {
    let data = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

fn helpers_current(bundled: &Path, target: &Path) -> bool {
    let Some(bundled_manifest) = read_manifest(&bundled.join("helpers.json")) else {
        return false;
    };
    let Some(installed_manifest) = read_manifest(&target.join("helpers.json")) else {
        return false;
    };
    bundled_manifest == installed_manifest
        && is_executable(&target.join("chalk-agent"))
        && is_executable(&bundled.join("opencode"))
}

fn bundled_opencode(app: &AppHandle) -> Result<PathBuf, String> {
    let bundled = bundled_helpers(app).ok_or_else(|| {
        "This copy of Chalk doesn't include the Build Pro helper. Download the latest Chalk for Mac from the Chalk website.".to_string()
    })?;
    let opencode = bundled.join("opencode");
    if !is_executable(&opencode) {
        return Err(format!("The coding engine is missing from {}. Reinstall Chalk for Mac.", opencode.display()));
    }
    Ok(opencode)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn service_plist_uses_opencode(opencode: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(service_plist()) else {
        return false;
    };
    let entry = format!(
        "<key>{OPENCODE_ENV}</key>\n        <string>{}</string>",
        xml_escape(&opencode.to_string_lossy())
    );
    text.contains(&entry)
}

fn paired_device_id() -> Option<String> {
    let data = std::fs::read_to_string(credentials_url()).ok()?;
    let value: serde_json::Value = serde_json::from_str(&data).ok()?;
    value
        .get("deviceId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

fn status_inner(app: &AppHandle) -> LocalAgentStatus {
    let bundled = bundled_helpers(app);
    let available = bundled.is_some();
    let device_id = paired_device_id();
    let service_installed = service_plist().is_file();
    let current = bundled
        .as_ref()
        .map(|b| helpers_current(b, &install_dir()))
        .unwrap_or(false);
    LocalAgentStatus {
        available,
        paired_here: device_id.is_some(),
        device_id,
        service_installed,
        helpers_current: current,
        has_git: has_git(),
        apple_silicon: cfg!(target_arch = "aarch64"),
        install_dir: install_dir().to_string_lossy().into_owned(),
    }
}

fn has_git() -> bool {
    if is_executable(Path::new("/opt/homebrew/bin/git")) || is_executable(Path::new("/usr/local/bin/git")) {
        return true;
    }
    std::process::Command::new("/usr/bin/xcode-select")
        .arg("-p")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn prepare_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Couldn't make {} runnable: {e}", path.display()))?;
    let _ = std::process::Command::new("/usr/bin/xattr")
        .args(["-d", "com.apple.quarantine"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    Ok(())
}

fn install_helpers_blocking(app: &AppHandle) -> Result<(), String> {
    let Some(bundled) = bundled_helpers(app) else {
        return Err("This copy of Chalk doesn't include the Build Pro helper. Download the latest Chalk for Mac from the Chalk website.".into());
    };
    let target = install_dir();
    let current = helpers_current(&bundled, &target);
    if !current {
        std::fs::create_dir_all(&target)
            .map_err(|e| format!("Couldn't create the helper folder: {e}"))?;

        // The agent: copy beside the old one, then swap, so a running agent keeps its file.
        let agent_tmp = target.join("chalk-agent.new");
        let _ = std::fs::remove_file(&agent_tmp);
        std::fs::copy(bundled.join("chalk-agent"), &agent_tmp)
            .map_err(|e| format!("Couldn't copy the Chalk helper: {e}"))?;
        prepare_executable(&agent_tmp)?;
        let agent = target.join("chalk-agent");
        if agent.exists() {
            let _ = std::fs::remove_file(&agent);
        }
        std::fs::rename(&agent_tmp, &agent).map_err(|e| format!("Couldn't install the Chalk helper: {e}"))?;

        let manifest = target.join("helpers.json");
        let _ = std::fs::remove_file(&manifest);
        std::fs::copy(bundled.join("helpers.json"), &manifest)
            .map_err(|e| format!("Couldn't finish installing the helper: {e}"))?;
    }

    // Older versions unpacked OpenCode into Application Support. It now runs from the app bundle,
    // so remove the stale copy and any interrupted unpack folder.
    let _ = std::fs::remove_file(target.join("opencode"));
    let _ = std::fs::remove_dir_all(target.join("engine-unpack"));
    Ok(())
}

struct CmdOutput {
    status: i32,
    output: String,
}

async fn run_cmd(
    program: &str,
    args: &[String],
    envs: &[(String, String)],
    timeout_secs: u64,
) -> Result<CmdOutput, String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let child = cmd
        .output();
    let out = match tokio::time::timeout(Duration::from_secs(timeout_secs), child).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(e.to_string()),
        Err(_) => return Err(format!("{program} took too long to answer.")),
    };
    let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.trim().is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&err);
    }
    Ok(CmdOutput {
        status: out.status.code().unwrap_or(-1),
        output: combined,
    })
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

async fn run_agent(args: &[String], envs: &[(String, String)]) -> Result<String, String> {
    let exe = agent_exe();
    if !is_executable(&exe) {
        return Err("The Chalk helper isn't installed yet.".into());
    }
    let out = run_cmd(&exe.to_string_lossy(), args, envs, 120).await?;
    if out.status != 0 {
        let text = out.output.trim();
        return Err(if text.is_empty() {
            format!("The Chalk helper stopped with an error ({}).", out.status)
        } else {
            last_lines(text, 3)
        });
    }
    Ok(out.output)
}

async fn login_shell_path() -> Option<String> {
    let out = run_cmd(
        "/bin/zsh",
        &["-lc".into(), "printf %s \"$PATH\"".into()],
        &[],
        5,
    )
    .await
    .ok()?;
    let value = out.output.trim().to_string();
    if out.status == 0 && !value.is_empty() { Some(value) } else { None }
}

async fn install_helpers(app: &AppHandle) -> Result<(), String> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || install_helpers_blocking(&app))
        .await
        .map_err(|e| e.to_string())?
}

async fn service_envs(app: &AppHandle) -> Result<Vec<(String, String)>, String> {
    let opencode = bundled_opencode(app)?;
    let mut envs = vec![(OPENCODE_ENV.to_string(), opencode.to_string_lossy().into_owned())];
    if let Some(path) = login_shell_path().await {
        envs.push(("PATH".to_string(), path));
    }
    Ok(envs)
}

// ───────────────────────── commands ─────────────────────────

#[tauri::command]
pub fn local_agent_status(app: AppHandle) -> LocalAgentStatus {
    status_inner(&app)
}

#[tauri::command]
pub async fn local_agent_install(app: AppHandle) -> Result<LocalAgentStatus, String> {
    install_helpers(&app).await?;
    Ok(status_inner(&app))
}

#[tauri::command]
pub async fn local_agent_pick_folder(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let home = home();
    let candidates = [
        "dev",
        "Developer",
        "Projects",
        "Code",
        "src",
        "Documents/GitHub",
    ];
    let start = candidates
        .iter()
        .map(|name| home.join(name))
        .find(|path| path.is_dir())
        .unwrap_or_else(|| home.clone());
    let res = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Where are your projects?")
            .set_directory(&start)
            .blocking_pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(res
        .and_then(|f| f.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn local_agent_pair(app: AppHandle, code: String, server: String) -> Result<LocalAgentStatus, String> {
    install_helpers(&app).await?;
    let mut args = vec!["pair".to_string(), code];
    if !server.trim().is_empty() {
        args.push("--server".into());
        args.push(server.trim().trim_end_matches('/').to_string());
    }
    run_agent(&args, &[]).await?;
    Ok(status_inner(&app))
}

#[tauri::command]
pub async fn local_agent_add_folder(app: AppHandle, path: String) -> Result<(), String> {
    install_helpers(&app).await?;
    run_agent(&["roots".into(), "add".into(), path], &[]).await?;
    Ok(())
}

#[tauri::command]
pub async fn local_agent_install_service(app: AppHandle) -> Result<(), String> {
    install_helpers(&app).await?;
    let envs = service_envs(&app).await?;
    run_agent(
        &["install-service".into(), "--enable".into()],
        &envs,
    )
    .await?;
    Ok(())
}

#[tauri::command]
pub async fn local_agent_restart_service(app: AppHandle) -> Result<(), String> {
    install_helpers(&app).await?;
    let opencode = bundled_opencode(&app)?;
    if service_plist().is_file() && service_plist_uses_opencode(&opencode) {
        let uid = unsafe { libc_getuid() };
        let label = format!("gui/{uid}/{AGENT_LABEL}");
        if let Ok(out) = run_cmd("/bin/launchctl", &["kickstart".into(), "-k".into(), label], &[], 30).await {
            if out.status == 0 {
                return Ok(());
            }
        }
    }
    let envs = service_envs(&app).await?;
    run_agent(&["install-service".into(), "--enable".into()], &envs).await?;
    Ok(())
}

/// Tasks the running agent is working on (or holding in its queue), from its `status.json`. Empty
/// when no agent runs.
fn agent_running_tasks() -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(home().join(".chalk/build-pro/status.json")) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
    let pid = v.get("pid").and_then(|p| p.as_i64()).unwrap_or(0);
    // SAFETY: signal 0 only checks that the process exists.
    if pid <= 1 || unsafe { libc_kill(pid as i32, 0) } != 0 {
        return Vec::new();
    }
    v.get("runningTasks")
        .and_then(|t| t.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

/// Whether a refresh waits for running tasks already (so app launches don't start a second waiter).
static REFRESH_WAITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[tauri::command]
pub async fn local_agent_refresh_if_needed(app: AppHandle) -> Result<bool, String> {
    if !refresh_needed(&app)? {
        return Ok(false);
    }
    // Updating restarts the agent, which interrupts every task it runs. Wait until it is idle.
    if !agent_running_tasks().is_empty() {
        if !REFRESH_WAITING.swap(true, std::sync::atomic::Ordering::SeqCst) {
            tauri::async_runtime::spawn(async move {
                while !agent_running_tasks().is_empty() {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
                REFRESH_WAITING.store(false, std::sync::atomic::Ordering::SeqCst);
                if refresh_needed(&app).unwrap_or(false) {
                    let _ = refresh_now(&app).await;
                }
            });
        }
        return Ok(false);
    }
    refresh_now(&app).await?;
    Ok(true)
}

/// The installed agent or its login service is older than what this app carries.
fn refresh_needed(app: &AppHandle) -> Result<bool, String> {
    let status = status_inner(app);
    if !status.available || !status.paired_here || !status.service_installed {
        return Ok(false);
    }
    let opencode = bundled_opencode(app)?;
    Ok(!(status.helpers_current && service_plist_uses_opencode(&opencode)))
}

async fn refresh_now(app: &AppHandle) -> Result<(), String> {
    install_helpers(app).await?;
    let envs = service_envs(app).await?;
    run_agent(&["install-service".into(), "--enable".into()], &envs).await?;
    Ok(())
}

#[tauri::command]
pub async fn local_agent_install_dev_tools() -> Result<(), String> {
    tokio::process::Command::new("/usr/bin/xcode-select")
        .arg("--install")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Couldn't open the developer tools installer: {e}"))?;
    Ok(())
}

extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}
