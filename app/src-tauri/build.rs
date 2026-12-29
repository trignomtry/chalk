fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // Call Chalk asks AVFoundation for microphone access before opening CoreAudio.
        println!("cargo:rustc-link-lib=framework=AVFoundation");
    }
    tauri_build::build()
}
