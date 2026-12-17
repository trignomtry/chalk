//! Thin platform glue. macOS uses ordinary processes / native APIs; iOS calls into the
//! small Objective-C++ shim in `gen/apple/Sources/chalk/main.mm` for the few things a
//! WKWebView cannot do on its own (ASWebAuthenticationSession, APNs, share sheet).

#[cfg(target_os = "ios")]
use std::ffi::{CStr, CString};
#[cfg(target_os = "ios")]
use std::os::raw::c_char;

/// Open a URL outside the app (browser, mail, etc.).
pub fn open_url(url: &str) {
    #[cfg(target_os = "ios")]
    {
        if let Ok(c) = CString::new(url) {
            unsafe { chalk_open_url(c.as_ptr()) }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
    }
    #[cfg(not(any(target_os = "ios", target_os = "macos")))]
    {
        let _ = url;
    }
}

/// Start the Vortice sign-in flow with the best available surface.
/// On iOS this presents an in-app `ASWebAuthenticationSession`; on macOS the default browser
/// opens and macOS hands the `chalkmac://` link back to the app.
pub fn start_web_auth(url: &str) {
    #[cfg(target_os = "ios")]
    {
        if let Ok(c) = CString::new(url) {
            unsafe { chalk_start_webauth(c.as_ptr()) }
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        open_url(url);
    }
}

/// The person-facing device name sent with app sign-in and push registration.
pub fn device_name() -> String {
    #[cfg(target_os = "ios")]
    {
        unsafe {
            let ptr = chalk_device_name();
            if !ptr.is_null() {
                let value = CStr::from_ptr(ptr).to_string_lossy().into_owned();
                chalk_free_string(ptr);
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
        "iPhone".to_string()
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
        {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
        std::env::var("HOSTNAME").unwrap_or_else(|_| "Mac".to_string())
    }
    #[cfg(not(any(target_os = "ios", target_os = "macos")))]
    {
        "Computer".to_string()
    }
}

/// Ask iOS for notification permission and an APNs device token.
pub fn request_push() {
    #[cfg(target_os = "ios")]
    unsafe {
        chalk_request_push();
    }
}

/// Install the push delegate hooks. Safe to call once during app setup on iOS.
pub fn install_push() {
    #[cfg(target_os = "ios")]
    unsafe {
        chalk_install_push();
    }
}

/// Present the iOS share sheet for a saved export file.
#[allow(dead_code)]
pub fn share_file(path: &str) {
    #[cfg(target_os = "ios")]
    {
        if let Ok(c) = CString::new(path) {
            unsafe { chalk_share_file(c.as_ptr()) }
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = path;
    }
}

#[cfg(target_os = "ios")]
extern "C" {
    fn chalk_open_url(url: *const c_char);
    fn chalk_start_webauth(url: *const c_char);
    fn chalk_device_name() -> *mut c_char;
    fn chalk_free_string(ptr: *mut c_char);
    fn chalk_install_push();
    fn chalk_request_push();
    fn chalk_share_file(path: *const c_char);
}
