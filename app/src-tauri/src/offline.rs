//! Chat with no connection: a llama.cpp server running a model file on this Mac.
//!
//! Chalk starts `llama-server` (from Homebrew) as a child process on a random loopback port with
//! a random key, streams answers from it, and stops it when it is no longer needed, after
//! fifteen idle minutes, or when the app quits. Nothing here talks to the internet.

use serde::Serialize;

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct OfflineStatus {
    /// Path of llama-server, if installed.
    pub binary: Option<String>,
    pub models: Vec<ModelFile>,
    /// The chosen model file.
    pub model: Option<String>,
    /// off, starting, ready, failed
    pub state: String,
    pub error: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct ModelFile {
    pub path: String,
    pub size: u64,
}

#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
pub use other::*;

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashSet;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use futures_util::StreamExt;
    use serde_json::{json, Value};
    use tauri::ipc::Channel;
    use tauri::{AppHandle, Manager, State};
    use tokio::process::{Child, Command};

    use super::{ModelFile, OfflineStatus};

    /// Smaller than this is not a chat model (vision projectors, vocab-only files).
    const MIN_MODEL_BYTES: u64 = 150_000_000;
    const START_TIMEOUT: Duration = Duration::from_secs(240);
    const IDLE_STOP: Duration = Duration::from_secs(15 * 60);
    const MAX_TOKENS: u32 = 1024;
    const CANCEL_CHECK: Duration = Duration::from_millis(120);

    struct Running {
        child: Child,
        /// Ends the model if the app dies without quitting; see `leash`.
        _leash: Option<Child>,
        port: u16,
        key: String,
        model: String,
    }

    #[derive(Default)]
    pub struct OfflineState {
        running: Mutex<Option<Running>>,
        /// Held while starting, so two callers never load the model twice.
        starting: tokio::sync::Mutex<()>,
        is_starting: AtomicBool,
        error: Mutex<Option<String>>,
        found: Mutex<Vec<ModelFile>>,
        used: Mutex<Option<Instant>>,
        busy: Mutex<HashSet<String>>,
        cancelled: Mutex<HashSet<String>>,
    }

    fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn home() -> PathBuf {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
    }

    fn data_file(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
        let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(dir.join(name))
    }

    fn find_binary() -> Option<PathBuf> {
        let mut places = vec![
            PathBuf::from("/opt/homebrew/bin/llama-server"),
            PathBuf::from("/usr/local/bin/llama-server"),
            home().join(".local/bin/llama-server"),
        ];
        if let Some(p) = std::env::var_os("CHALK_LLAMA_SERVER") {
            places.insert(0, p.into());
        }
        places.into_iter().find(|p| p.is_file())
    }

    fn is_model(path: &Path) -> Option<ModelFile> {
        let name = path.file_name()?.to_str()?.to_lowercase();
        if !name.ends_with(".gguf") || name.contains("mmproj") {
            return None;
        }
        // A model split into parts is opened by its first part.
        if name.contains("-of-") && !name.contains("-00001-of-") {
            return None;
        }
        let meta = fs::metadata(path).ok()?;
        (meta.is_file() && meta.len() >= MIN_MODEL_BYTES).then(|| ModelFile {
            path: path.to_string_lossy().into_owned(),
            size: meta.len(),
        })
    }

    fn scan() -> Vec<ModelFile> {
        let mut out: Vec<ModelFile> = ["Downloads", "Models", "models", "Library/Caches/llama.cpp"]
            .iter()
            .filter_map(|d| fs::read_dir(home().join(d)).ok())
            .flat_map(|entries| entries.flatten().filter_map(|e| is_model(&e.path())))
            .collect();
        out.sort_by(|a, b| b.size.cmp(&a.size));
        // "Models" and "models" are the same folder on most Macs.
        let mut seen = HashSet::new();
        out.retain(|m| seen.insert(m.path.to_lowercase()));
        out
    }

    fn chosen(app: &AppHandle) -> Option<ModelFile> {
        let text = fs::read_to_string(data_file(app, "offline.json").ok()?).ok()?;
        let v: Value = serde_json::from_str(&text).ok()?;
        is_model(Path::new(v["model"].as_str()?))
    }

    fn remember(app: &AppHandle, path: &str) -> Result<(), String> {
        fs::write(data_file(app, "offline.json")?, json!({ "model": path }).to_string())
            .map_err(|e| format!("Couldn’t save that choice: {e}"))
    }

    fn status(app: &AppHandle, st: &OfflineState) -> OfflineStatus {
        let pick = chosen(app);
        let mut models = lock(&st.found).clone();
        if let Some(p) = &pick {
            if !models.iter().any(|m| m.path == p.path) {
                models.insert(0, p.clone());
            }
        }
        let mut running = lock(&st.running);
        // It may have been killed from outside, for example when memory ran out.
        if let Some(r) = running.as_mut() {
            if !matches!(r.child.try_wait(), Ok(None)) {
                *running = None;
            }
        }
        let error = lock(&st.error).clone();
        let state = if st.is_starting.load(Ordering::SeqCst) {
            "starting"
        } else if running.is_some() {
            "ready"
        } else if error.is_some() {
            "failed"
        } else {
            "off"
        };
        OfflineStatus {
            binary: find_binary().map(|p| p.to_string_lossy().into_owned()),
            models,
            model: pick.map(|p| p.path),
            state: state.into(),
            error,
        }
    }

    /// `scan` looks through Downloads, which makes macOS ask the person once. So it only happens
    /// when they open the model menu, open Settings, or lose their connection.
    #[tauri::command]
    pub async fn offline_status(
        app: AppHandle,
        st: State<'_, OfflineState>,
        scan: bool,
    ) -> Result<OfflineStatus, String> {
        if scan {
            let found = tauri::async_runtime::spawn_blocking(self::scan)
                .await
                .map_err(|e| e.to_string())?;
            if chosen(&app).is_none() {
                // The biggest one that still fits in this Mac's memory.
                let ram = memory_bytes();
                if let Some(best) = found.iter().find(|m| m.size < ram).or(found.last()) {
                    remember(&app, &best.path)?;
                }
            }
            *lock(&st.found) = found;
        }
        Ok(status(&app, &st))
    }

    fn memory_bytes() -> u64 {
        std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
            .unwrap_or(u64::MAX)
    }

    #[tauri::command]
    pub async fn offline_select(
        app: AppHandle,
        st: State<'_, OfflineState>,
        path: String,
    ) -> Result<OfflineStatus, String> {
        let file = is_model(Path::new(&path)).ok_or("That isn’t a chat model file (.gguf).")?;
        remember(&app, &file.path)?;
        *lock(&st.error) = None;
        Ok(status(&app, &st))
    }

    #[tauri::command]
    pub async fn offline_pick(
        app: AppHandle,
        st: State<'_, OfflineState>,
    ) -> Result<Option<OfflineStatus>, String> {
        use tauri_plugin_dialog::DialogExt;
        let dialog = app.dialog().clone();
        let picked = tauri::async_runtime::spawn_blocking(move || {
            dialog
                .file()
                .set_title("Choose a model file")
                .set_directory(home().join("Downloads"))
                .add_filter("Model", &["gguf"])
                .blocking_pick_file()
        })
        .await
        .map_err(|e| e.to_string())?;
        match picked.and_then(|f| f.into_path().ok()) {
            Some(p) => offline_select(app, st, p.to_string_lossy().into_owned()).await.map(Some),
            None => Ok(None),
        }
    }

    #[tauri::command]
    pub async fn offline_start(
        app: AppHandle,
        st: State<'_, OfflineState>,
    ) -> Result<OfflineStatus, String> {
        let _one = st.starting.lock().await;
        *lock(&st.used) = Some(Instant::now());
        let now = status(&app, &st);
        let model = now.model.clone().ok_or("Choose a model file first.")?;
        if now.state == "ready" && lock(&st.running).as_ref().is_some_and(|r| r.model == model) {
            return Ok(now);
        }
        stop(&app, &st);
        *lock(&st.error) = None;
        st.is_starting.store(true, Ordering::SeqCst);
        let started = launch(&app, &model).await;
        st.is_starting.store(false, Ordering::SeqCst);
        match started {
            Ok(r) => {
                *lock(&st.running) = Some(r);
                Ok(status(&app, &st))
            }
            Err(e) => {
                *lock(&st.error) = Some(e.clone());
                Err(e)
            }
        }
    }

    async fn launch(app: &AppHandle, model: &str) -> Result<Running, String> {
        let binary = find_binary().ok_or("This needs llama.cpp. In Terminal: brew install llama.cpp")?;
        reap_orphan(app);
        // Bind to learn a free port, then hand it over.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map_err(|e| e.to_string())?
            .port();
        let key = random_key()?;
        let log_path = data_file(app, "offline.log")?;
        let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
        let mut child = Command::new(binary)
            .args(["-m", model, "-ngl", "99", "--n-cpu-moe", "8", "-fa", "on", "-c", "8192"])
            .args(["--cache-type-k", "q4_0", "--cache-type-v", "q4_0"])
            .args(["--host", "127.0.0.1", "--port", &port.to_string()])
            // Texting wants a quick reply, not a long think first.
            .args(["--parallel", "1", "--reasoning", "off", "--no-ui"])
            // In the environment, not the arguments, so other users can't read it from `ps`.
            .env("LLAMA_API_KEY", &key)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
            .stderr(Stdio::from(log))
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("Couldn’t start llama-server: {e}"))?;
        if let (Some(pid), Ok(p)) = (child.id(), data_file(app, "offline.pid")) {
            let _ = fs::write(p, format!("{pid} {port}"));
        }
        let leash = child.id().and_then(leash);
        let http = client()?;
        let begun = Instant::now();
        loop {
            if let Ok(Some(_)) = child.try_wait() {
                return Err(explain(&log_path));
            }
            let up = http
                .get(format!("http://127.0.0.1:{port}/health"))
                .timeout(Duration::from_secs(3))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success());
            if up {
                return Ok(Running { child, _leash: leash, port, key, model: model.to_string() });
            }
            if begun.elapsed() > START_TIMEOUT {
                return Err("The model took too long to load. Close a few apps and try again.".into());
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    /// The model holds most of the Mac's memory, so it must not outlive a crashed or force-quit
    /// app. This shell waits on a pipe only the app holds: when the app goes, the pipe closes and
    /// the shell ends the model (-9: llama-server ignores a plain stop while loading). A normal
    /// stop kills the shell first (`kill_on_drop`).
    fn leash(pid: u32) -> Option<Child> {
        Command::new("/bin/sh")
            .args(["-c", "read -r _; kill -9 \"$1\" 2>/dev/null", "chalk-leash", &pid.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()
    }

    /// The last error line of the log, in place of a bare "it stopped".
    fn explain(log: &Path) -> String {
        let text = fs::read(log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let line = text
            .lines()
            .rev()
            .find(|l| l.to_lowercase().contains("error") || l.to_lowercase().contains("failed"))
            .unwrap_or("");
        if line.to_lowercase().contains("memory") {
            return "This Mac doesn’t have enough free memory for that model. Close a few apps, or pick a smaller one.".into();
        }
        let line: String = line.trim().chars().take(200).collect();
        if line.is_empty() {
            "The model stopped while loading.".into()
        } else {
            format!("The model couldn’t load: {line}")
        }
    }

    fn client() -> Result<reqwest::Client, String> {
        // Loopback only: a system proxy must never see this traffic.
        reqwest::Client::builder().no_proxy().build().map_err(|e| e.to_string())
    }

    fn random_key() -> Result<String, String> {
        use std::io::Read;
        let mut b = [0u8; 24];
        fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut b))
            .map_err(|e| e.to_string())?;
        Ok(b.iter().map(|x| format!("{x:02x}")).collect())
    }

    /// If Chalk was force-quit, its model server may still be holding gigabytes of memory.
    fn reap_orphan(app: &AppHandle) {
        let Ok(file) = data_file(app, "offline.pid") else { return };
        let Ok(text) = fs::read_to_string(&file) else { return };
        let _ = fs::remove_file(&file);
        let mut it = text.split_whitespace();
        let (Some(pid), Some(port)) = (it.next(), it.next()) else { return };
        if pid.parse::<u32>().is_err() {
            return;
        }
        // Only if that process is still the one Chalk started: same program, same port.
        let command = std::process::Command::new("/bin/ps")
            .args(["-p", pid, "-o", "command="])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        if command.contains("llama-server") && command.contains(&format!("--port {port} ")) {
            let _ = std::process::Command::new("/bin/kill").arg(pid).status();
        }
    }

    pub fn stop(app: &AppHandle, st: &OfflineState) {
        if let Some(mut r) = lock(&st.running).take() {
            let _ = r.child.start_kill();
            let _ = data_file(app, "offline.pid").map(fs::remove_file);
        }
    }

    #[tauri::command]
    pub async fn offline_stop(
        app: AppHandle,
        st: State<'_, OfflineState>,
    ) -> Result<OfflineStatus, String> {
        // Leave it alone while it is answering; the idle check will get it.
        if lock(&st.busy).is_empty() {
            stop(&app, &st);
        }
        Ok(status(&app, &st))
    }

    /// Frees the memory when nobody has asked anything for a while.
    pub fn watch_idle(app: AppHandle) {
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let st: State<'_, OfflineState> = app.state();
                let idle = lock(&st.used).is_some_and(|t| t.elapsed() > IDLE_STOP);
                if idle && lock(&st.busy).is_empty() {
                    stop(&app, &st);
                }
            }
        });
    }

    #[tauri::command]
    pub async fn offline_cancel(st: State<'_, OfflineState>, id: String) -> Result<(), String> {
        if lock(&st.busy).contains(&id) {
            lock(&st.cancelled).insert(id);
        }
        Ok(())
    }

    /// Streams one answer. Events: `{text}` pieces; the command returns when it is finished.
    #[tauri::command]
    pub async fn offline_chat(
        st: State<'_, OfflineState>,
        id: String,
        messages: Vec<Value>,
        on_event: Channel<Value>,
    ) -> Result<(), String> {
        let (port, key) = lock(&st.running)
            .as_ref()
            .map(|r| (r.port, r.key.clone()))
            .ok_or("The model isn’t running.")?;
        lock(&st.busy).insert(id.clone());
        let result = stream(&st, &id, port, &key, messages, &on_event).await;
        lock(&st.busy).remove(&id);
        lock(&st.cancelled).remove(&id);
        *lock(&st.used) = Some(Instant::now());
        result
    }

    async fn stream(
        st: &OfflineState,
        id: &str,
        port: u16,
        key: &str,
        messages: Vec<Value>,
        on_event: &Channel<Value>,
    ) -> Result<(), String> {
        let send = client()?
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth(key)
            .json(&json!({ "messages": messages, "stream": true, "max_tokens": MAX_TOKENS, "temperature": 0.7, "top_p": 0.8 }))
            .send();
        tokio::pin!(send);
        // Reading a long conversation can take a while before the first word; Stop must still work.
        let res = loop {
            match tokio::time::timeout(CANCEL_CHECK, &mut send).await {
                Ok(r) => break r.map_err(|e| format!("The model stopped answering: {e}"))?,
                Err(_) if lock(&st.cancelled).contains(id) => return Ok(()),
                Err(_) => {}
            }
        };
        if !res.status().is_success() {
            let text = res.text().await.unwrap_or_default();
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| "The model couldn’t answer that.".into());
            return Err(message);
        }
        let mut body = res.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        loop {
            // Dropping the response on return is what makes llama-server stop generating.
            let next = tokio::time::timeout(CANCEL_CHECK, body.next()).await;
            if lock(&st.cancelled).contains(id) {
                return Ok(());
            }
            let Ok(chunk) = next else { continue };
            let Some(chunk) = chunk else { return Ok(()) };
            buf.extend_from_slice(&chunk.map_err(|e| format!("The model stopped partway: {e}"))?);
            while let Some(nl) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=nl).collect();
                match parse_line(&String::from_utf8_lossy(&line)) {
                    Piece::Text(t) => {
                        let _ = on_event.send(json!({ "text": t }));
                    }
                    Piece::Error(e) => return Err(e),
                    Piece::Done => return Ok(()),
                    Piece::Nothing => {}
                }
            }
        }
    }

    #[derive(Debug, PartialEq)]
    enum Piece {
        Text(String),
        Error(String),
        Done,
        Nothing,
    }

    fn parse_line(line: &str) -> Piece {
        let Some(data) = line.trim().strip_prefix("data:").map(str::trim) else {
            return Piece::Nothing;
        };
        if data == "[DONE]" {
            return Piece::Done;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return Piece::Nothing;
        };
        if let Some(e) = v["error"]["message"].as_str() {
            return Piece::Error(e.to_string());
        }
        match v["choices"][0]["delta"]["content"].as_str() {
            Some(t) if !t.is_empty() => Piece::Text(t.to_string()),
            _ => Piece::Nothing,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_the_stream_llama_server_sends() {
            let t = r#"data: {"choices":[{"delta":{"content":"hey"}}]}"#;
            assert_eq!(parse_line(t), Piece::Text("hey".into()));
            assert_eq!(parse_line(r#"data: {"choices":[{"delta":{"role":"assistant","content":null}}]}"#), Piece::Nothing);
            assert_eq!(parse_line("data: [DONE]"), Piece::Done);
            assert_eq!(parse_line(r#"data: {"error":{"message":"too long"}}"#), Piece::Error("too long".into()));
            assert_eq!(parse_line(": ping"), Piece::Nothing);
        }

        #[test]
        fn only_whole_chat_models_are_offered() {
            let dir = std::env::temp_dir().join(format!("chalk-offline-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let make = |name: &str, len: u64| {
                let p = dir.join(name);
                fs::File::create(&p).unwrap().set_len(len).unwrap();
                is_model(&p).is_some()
            };
            assert!(make("Qwen.gguf", MIN_MODEL_BYTES));
            assert!(make("big-00001-of-00002.gguf", MIN_MODEL_BYTES));
            assert!(!make("big-00002-of-00002.gguf", MIN_MODEL_BYTES));
            assert!(!make("mmproj-Qwen.gguf", MIN_MODEL_BYTES));
            assert!(!make("tiny.gguf", 10));
            assert!(!make("notes.txt", MIN_MODEL_BYTES));
            fs::remove_dir_all(&dir).unwrap();
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod other {
    use super::OfflineStatus;
    use serde_json::Value;
    use tauri::ipc::Channel;
    use tauri::AppHandle;

    const NO: &str = "Offline chat runs on the Mac app.";

    #[derive(Default)]
    pub struct OfflineState;

    pub fn stop(_app: &AppHandle, _st: &OfflineState) {}
    pub fn watch_idle(_app: AppHandle) {}

    #[tauri::command]
    pub async fn offline_status(scan: bool) -> Result<OfflineStatus, String> {
        let _ = scan;
        Err(NO.into())
    }
    #[tauri::command]
    pub async fn offline_select(path: String) -> Result<OfflineStatus, String> {
        let _ = path;
        Err(NO.into())
    }
    #[tauri::command]
    pub async fn offline_pick() -> Result<Option<OfflineStatus>, String> {
        Err(NO.into())
    }
    #[tauri::command]
    pub async fn offline_start() -> Result<OfflineStatus, String> {
        Err(NO.into())
    }
    #[tauri::command]
    pub async fn offline_stop() -> Result<OfflineStatus, String> {
        Err(NO.into())
    }
    #[tauri::command]
    pub async fn offline_cancel(id: String) -> Result<(), String> {
        let _ = id;
        Err(NO.into())
    }
    #[tauri::command]
    pub async fn offline_chat(id: String, messages: Vec<Value>, on_event: Channel<Value>) -> Result<(), String> {
        let _ = (id, messages, on_event);
        Err(NO.into())
    }
}
