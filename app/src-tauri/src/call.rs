use tauri::{AppHandle, Manager};

#[cfg(target_os = "macos")]
use tauri::{LogicalPosition, LogicalSize, Position, Size, WebviewUrl, WebviewWindowBuilder};

const CALL_LABEL: &str = "call";
#[cfg(target_os = "macos")]
const CALL_COLLAPSED: f64 = 64.0;
#[cfg(target_os = "macos")]
const CALL_EXPANDED_WIDTH: f64 = 320.0;
#[cfg(target_os = "macos")]
const CALL_MARGIN: f64 = 12.0;

/// Top-right corner of the main window's monitor work area, in logical pixels.
#[cfg(target_os = "macos")]
fn call_anchor(app: &AppHandle) -> (f64, f64) {
    let monitor = app
        .get_webview_window("main")
        .and_then(|window| window.current_monitor().ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());
    match monitor {
        Some(monitor) => {
            let scale = monitor.scale_factor();
            let work = monitor.work_area();
            let right = (work.position.x as f64 + work.size.width as f64) / scale;
            let top = work.position.y as f64 / scale;
            (right, top)
        }
        None => (1440.0, 40.0),
    }
}

#[tauri::command]
pub fn open_call_window(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(window) = app.get_webview_window(CALL_LABEL) {
            let _ = window.show();
            return Ok(());
        }

        let (right, top) = call_anchor(&app);
        let x = right - CALL_COLLAPSED - CALL_MARGIN;
        let y = top + CALL_MARGIN;

        let window = WebviewWindowBuilder::new(
            &app,
            CALL_LABEL,
            WebviewUrl::App("call.html".into()),
        )
        .title("Call Chalk")
        .inner_size(CALL_COLLAPSED, CALL_COLLAPSED)
        .position(x, y)
        .transparent(true)
        .decorations(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .shadow(false)
        .focused(false)
        .accept_first_mouse(true)
        .background_throttling(tauri::utils::config::BackgroundThrottlingPolicy::Disabled)
        .visible(false)
        .build()
        .map_err(|e| format!("Could not open the Call Chalk window: {e}"))?;

        window.show().map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("The Call Chalk window is only available on Mac.".into())
    }
}

/// Expand the little call window downward/leftward while keeping the Chalk mark pinned top-right.
#[tauri::command]
pub fn call_window_set_expanded(
    app: AppHandle,
    expanded: bool,
    height: Option<f64>,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let Some(window) = app.get_webview_window(CALL_LABEL) else {
            return Ok(());
        };
        let (right, top) = call_anchor(&app);
        let (width, height) = if expanded {
            (
                CALL_EXPANDED_WIDTH,
                height.unwrap_or(260.0).clamp(120.0, 600.0),
            )
        } else {
            (CALL_COLLAPSED, CALL_COLLAPSED)
        };
        let x = right - width - CALL_MARGIN;
        let y = top + CALL_MARGIN;
        window
            .set_size(Size::Logical(LogicalSize::new(width, height)))
            .map_err(|e| e.to_string())?;
        window
            .set_position(Position::Logical(LogicalPosition::new(x, y)))
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, expanded, height);
        Ok(())
    }
}

#[tauri::command]
pub fn close_call_window(app: AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(CALL_LABEL) {
        window.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}
