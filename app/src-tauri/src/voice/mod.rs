//! Call Chalk's on-device voice: Whisper hears, Kokoro speaks.
//!
//! The call itself (turn-taking, captions, the little call window) stays in `tauri.js`;
//! these commands replace the WebView's `SpeechRecognition` and `speechSynthesis` with:
//! - `voice_prepare`: download (first call only) and load both models;
//! - `voice_listen { on }`: open the microphone and hear / stop hearing, emitting
//!   `voice-heard { text, final }` and `voice-error { message }` to the main window;
//! - `voice_speak { text }`: a WAV of Chalk saying `text`;
//! - `voice_hang_up`: close the microphone; models unload after a few idle minutes.
//!
//! Only Apple-silicon Macs have it (see Cargo.toml). Elsewhere `voice_available` is false
//! and the call keeps using the WebView's speech APIs.

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod listen;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod models;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod speak;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub use imp::*;
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
pub use stub::*;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod imp {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::json;
    use tauri::{AppHandle, Emitter, Manager, State};

    use super::listen::{Heard, Listener, Stt};
    use super::models;
    use super::speak::Tts;

    /// Models stay loaded this long after a call, so calling back is instant.
    const IDLE_UNLOAD: Duration = Duration::from_secs(10 * 60);

    struct Loaded {
        stt: Arc<Stt>,
        tts: Arc<Tts>,
    }

    #[derive(Default)]
    pub struct VoiceState {
        prepare: tokio::sync::Mutex<()>,
        loaded: Mutex<Option<Loaded>>,
        listener: Mutex<Option<Listener>>,
        /// Bumped by every prepare and hang-up, so a stale idle-unload timer does nothing.
        epoch: AtomicU64,
    }

    fn model_dir(app: &AppHandle) -> Result<PathBuf, String> {
        Ok(app.path().app_cache_dir().map_err(|e| e.to_string())?.join("voice-models"))
    }

    fn models_loaded(state: &VoiceState) -> Option<(Arc<Stt>, Arc<Tts>)> {
        state.loaded.lock().ok()?.as_ref().map(|l| (l.stt.clone(), l.tts.clone()))
    }

    #[tauri::command]
    pub fn voice_available() -> bool {
        true
    }

    /// Downloads any missing model (emitting `voice-models { done, total }`), then loads both.
    #[tauri::command]
    pub async fn voice_prepare(app: AppHandle, state: State<'_, VoiceState>) -> Result<(), String> {
        state.epoch.fetch_add(1, Ordering::SeqCst);
        let _one_at_a_time = state.prepare.lock().await;
        // Ask for microphone access now so the system prompt appears when the call starts
        // rather than halfway through the first utterance. A refusal is reported by
        // voice_listen, so spoken answers still work either way.
        let _ = tauri::async_runtime::spawn_blocking(super::listen::ensure_microphone_permission).await;
        if models_loaded(&state).is_some() {
            return Ok(());
        }
        let root = model_dir(&app)?;
        let client = reqwest::Client::builder()
            .user_agent(concat!("Chalk/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;
        let progress_app = app.clone();
        models::ensure_all(&client, &root, move |done, total| {
            let _ = progress_app.emit_to("main", "voice-models", json!({ "done": done, "total": total }));
        })
        .await?;
        let loaded = tauri::async_runtime::spawn_blocking(move || -> Result<Loaded, String> {
            let stt = Stt::load(&models::WHISPER_BASE_EN.path(&root))?;
            let voices = models::KOKORO_VOICE.path(&root).parent().map(PathBuf::from).ok_or("no voices folder")?;
            let tts = Tts::load(&models::KOKORO_MODEL.path(&root), &voices, models::VOICE_ID)?;
            Ok(Loaded { stt: Arc::new(stt), tts: Arc::new(tts) })
        })
        .await
        .map_err(|e| e.to_string())??;
        *state.loaded.lock().map_err(|_| "voice state poisoned")? = Some(loaded);
        Ok(())
    }

    /// Starts (opening the microphone on first use) or pauses hearing.
    #[tauri::command]
    pub async fn voice_listen(app: AppHandle, state: State<'_, VoiceState>, on: bool) -> Result<(), String> {
        {
            let guard = state.listener.lock().map_err(|_| "voice state poisoned")?;
            if let Some(listener) = guard.as_ref() {
                listener.set_listening(on);
                return Ok(());
            }
        }
        if !on {
            return Ok(());
        }
        let (stt, _) = models_loaded(&state).ok_or("Chalk's voice is not loaded yet")?;
        let epoch = state.epoch.load(Ordering::SeqCst);
        let emit_app = app.clone();
        let listener = tauri::async_runtime::spawn_blocking(move || {
            Listener::start(stt, move |heard| {
                let _ = match heard {
                    Heard::Partial(text) => emit_app.emit_to("main", "voice-heard", json!({ "text": text, "final": false })),
                    Heard::Final(text) => emit_app.emit_to("main", "voice-heard", json!({ "text": text, "final": true })),
                    Heard::Error(message) => emit_app.emit_to("main", "voice-error", json!({ "message": message })),
                };
            })
        })
        .await
        .map_err(|e| e.to_string())??;
        if state.epoch.load(Ordering::SeqCst) != epoch {
            // Hung up while the microphone was opening.
            std::thread::spawn(move || listener.stop());
            return Ok(());
        }
        listener.set_listening(true);
        let mut guard = state.listener.lock().map_err(|_| "voice state poisoned")?;
        if let Some(old) = guard.replace(listener) {
            // Two starts raced; keep the newer one.
            std::thread::spawn(move || old.stop());
        }
        Ok(())
    }

    /// Chalk saying `text`, as WAV bytes (an ArrayBuffer in JS).
    #[tauri::command]
    pub async fn voice_speak(state: State<'_, VoiceState>, text: String) -> Result<tauri::ipc::Response, String> {
        let (_, tts) = models_loaded(&state).ok_or("Chalk's voice is not loaded yet")?;
        let wav = tauri::async_runtime::spawn_blocking(move || tts.wav(&text)).await.map_err(|e| e.to_string())??;
        Ok(tauri::ipc::Response::new(wav))
    }

    /// The call ended: close the microphone now, and free the models if no call follows soon.
    #[tauri::command]
    pub async fn voice_hang_up(app: AppHandle, state: State<'_, VoiceState>) -> Result<(), String> {
        let listener = state.listener.lock().map_err(|_| "voice state poisoned")?.take();
        if let Some(listener) = listener {
            tauri::async_runtime::spawn_blocking(move || listener.stop()).await.map_err(|e| e.to_string())?;
        }
        let epoch = state.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(IDLE_UNLOAD).await;
            let state = app.state::<VoiceState>();
            let idle = state.listener.lock().map(|l| l.is_none()).unwrap_or(false);
            if idle && state.epoch.load(Ordering::SeqCst) == epoch {
                if let Ok(mut loaded) = state.loaded.lock() {
                    *loaded = None;
                }
            }
        });
        Ok(())
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
mod stub {
    const NONE: &str = "On-device voice needs a Mac with Apple silicon.";

    #[derive(Default)]
    pub struct VoiceState;

    #[tauri::command]
    pub fn voice_available() -> bool {
        false
    }
    #[tauri::command]
    pub async fn voice_prepare() -> Result<(), String> {
        Err(NONE.into())
    }
    #[tauri::command]
    pub async fn voice_listen(on: bool) -> Result<(), String> {
        let _ = on;
        Err(NONE.into())
    }
    #[tauri::command]
    pub async fn voice_speak(text: String) -> Result<tauri::ipc::Response, String> {
        let _ = text;
        Err(NONE.into())
    }
    #[tauri::command]
    pub async fn voice_hang_up() -> Result<(), String> {
        Ok(())
    }
}
