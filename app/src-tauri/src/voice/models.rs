//! The model files Call Chalk's voice runs on, downloaded on first use.
//!
//! Nothing here ships in the app bundle or in git. Each file is pinned to a commit of its
//! Hugging Face repository and checked against its SHA-256 before it is used; a file that
//! does not match is deleted, never loaded. A verified file gets a `<name>.sha256` stamp
//! beside it so later launches check its size and stamp instead of hashing it again.

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

/// One pinned model file.
#[derive(Debug, Clone, Copy)]
pub struct ModelFile {
    /// Where it lives under the voice-model cache folder.
    pub rel: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
}

/// whisper.cpp's `base.en` (English-only Whisper, 74M parameters, GGML).
pub const WHISPER_BASE_EN: ModelFile = ModelFile {
    rel: "whisper/ggml-base.en.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base.en.bin",
    sha256: "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002",
    bytes: 147_964_211,
};

/// Kokoro-82M v1.0, the fp16 ONNX export (Apache-2.0). On an M1 Pro it speaks as fast as
/// the fp32 export at half the download; the int8 export is ~2.7× slower on the CPU.
pub const KOKORO_MODEL: ModelFile = ModelFile {
    rel: "kokoro/model_fp16.onnx",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/onnx/model_fp16.onnx",
    sha256: "ba4527a874b42b21e35f468c10d326fdff3c7fc8cac1f85e9eb6c0dfc35c334a",
    bytes: 163_234_740,
};

/// Chalk's voice: Kokoro's `af_heart` style pack.
pub const KOKORO_VOICE: ModelFile = ModelFile {
    rel: "kokoro/voices/af_heart.bin",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/1939ad2a8e416c0acfeecc08a694d14ef25f2231/voices/af_heart.bin",
    sha256: "d583ccff3cdca2f7fae535cb998ac07e9fcb90f09737b9a41fa2734ec44a8f0b",
    bytes: 522_240,
};

/// The Kokoro voice id that matches [`KOKORO_VOICE`].
pub const VOICE_ID: &str = "af_heart";

/// Everything a call needs, in download order (small first, so progress moves at once).
pub const ALL: [ModelFile; 3] = [KOKORO_VOICE, WHISPER_BASE_EN, KOKORO_MODEL];

pub fn total_bytes() -> u64 {
    ALL.iter().map(|f| f.bytes).sum()
}

impl ModelFile {
    pub fn path(&self, root: &Path) -> PathBuf {
        root.join(self.rel)
    }

    fn stamp(&self, root: &Path) -> PathBuf {
        let mut p = self.path(root).into_os_string();
        p.push(".sha256");
        PathBuf::from(p)
    }

    /// True when the file is on disk at its pinned size with a matching verification stamp.
    pub fn is_ready(&self, root: &Path) -> bool {
        let size_ok = std::fs::metadata(self.path(root)).map(|m| m.len() == self.bytes).unwrap_or(false);
        size_ok && std::fs::read_to_string(self.stamp(root)).map(|s| s.trim() == self.sha256).unwrap_or(false)
    }
}

/// Downloads every missing file under `root`. `progress(done, total)` is called as bytes
/// arrive, counting files already on disk as done.
pub async fn ensure_all(
    client: &reqwest::Client,
    root: &Path,
    mut progress: impl FnMut(u64, u64),
) -> Result<(), String> {
    let total = total_bytes();
    let mut done: u64 = ALL.iter().filter(|f| f.is_ready(root)).map(|f| f.bytes).sum();
    progress(done, total);
    for file in ALL {
        if file.is_ready(root) {
            continue;
        }
        let base = done;
        download(client, root, &file, |got| progress(base + got, total)).await?;
        done += file.bytes;
        progress(done, total);
    }
    Ok(())
}

async fn download(
    client: &reqwest::Client,
    root: &Path,
    file: &ModelFile,
    mut progress: impl FnMut(u64),
) -> Result<(), String> {
    let dest = file.path(root);
    if let Some(dir) = dest.parent() {
        tokio::fs::create_dir_all(dir).await.map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    }
    let mut part = dest.clone().into_os_string();
    part.push(".part");
    let part = PathBuf::from(part);

    let response = client
        .get(file.url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("could not download {}: {e}", file.rel))?;
    let mut out = tokio::fs::File::create(&part).await.map_err(|e| format!("could not write {}: {e}", part.display()))?;
    let mut hasher = Sha256::new();
    let mut got: u64 = 0;
    let mut stream = response.bytes_stream();
    let mut last_report = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("download of {} was interrupted: {e}", file.rel))?;
        got += chunk.len() as u64;
        if got > file.bytes {
            drop(out);
            let _ = tokio::fs::remove_file(&part).await;
            return Err(format!("{} is larger than its pinned size", file.rel));
        }
        hasher.update(&chunk);
        out.write_all(&chunk).await.map_err(|e| format!("could not write {}: {e}", part.display()))?;
        if got - last_report >= 1 << 20 {
            last_report = got;
            progress(got);
        }
    }
    out.flush().await.map_err(|e| e.to_string())?;
    drop(out);

    let actual = hex(&hasher.finalize());
    if got != file.bytes || actual != file.sha256 {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(format!(
            "{} failed its checksum ({} bytes, sha256 {actual}); it was deleted",
            file.rel, got
        ));
    }
    tokio::fs::rename(&part, &dest).await.map_err(|e| format!("could not move {} into place: {e}", file.rel))?;
    tokio::fs::write(file.stamp(root), file.sha256).await.map_err(|e| e.to_string())?;
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_are_well_formed() {
        for f in ALL {
            assert_eq!(f.sha256.len(), 64, "{}", f.rel);
            assert!(f.sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
            assert!(f.url.starts_with("https://huggingface.co/"), "{}", f.rel);
            // Pinned to a 40-hex commit, never a moving branch.
            let rev = f.url.split("/resolve/").nth(1).unwrap().split('/').next().unwrap();
            assert_eq!(rev.len(), 40, "{}", f.rel);
            assert!(f.bytes > 0);
        }
        assert!(KOKORO_VOICE.rel.ends_with(&format!("{VOICE_ID}.bin")));
    }

    #[test]
    fn a_file_is_ready_only_with_its_size_and_stamp() {
        let root = std::env::temp_dir().join(format!("chalk-voice-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let f = ModelFile { rel: "x/tiny.bin", url: "", sha256: "ab", bytes: 3 };
        assert!(!f.is_ready(&root));
        std::fs::create_dir_all(root.join("x")).unwrap();
        std::fs::write(f.path(&root), b"abc").unwrap();
        assert!(!f.is_ready(&root), "no stamp yet");
        std::fs::write(f.stamp(&root), "ab").unwrap();
        assert!(f.is_ready(&root));
        std::fs::write(f.path(&root), b"abcd").unwrap();
        assert!(!f.is_ready(&root), "wrong size");
        let _ = std::fs::remove_dir_all(&root);
    }
}
