//! Small helpers shared by the workspace modules: time, hashing, ids and display paths.

use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

/// Current Unix time in whole seconds.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Lower-case hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Lower-case hex encoding.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0xf) as usize] as char);
    }
    out
}

/// `n_bytes` of OS randomness as lower-case hex (`2 * n_bytes` characters).
pub fn random_hex(n_bytes: usize) -> String {
    let mut buf = vec![0u8; n_bytes];
    if getrandom::fill(&mut buf).is_err() {
        // Extremely unlikely; fall back to a hash of the clock, pid and an address so ids stay unique.
        let seed = format!(
            "{:?}-{}-{:p}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH),
            std::process::id(),
            &buf
        );
        let digest = Sha256::digest(seed.as_bytes());
        for (i, b) in buf.iter_mut().enumerate() {
            *b = digest[i % digest.len()];
        }
    }
    hex(&buf)
}

/// A new id such as `prj_3f9a0c1d2e4b5a69`.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", random_hex(8))
}

/// The person's home directory, if the environment says where it is.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = "USERPROFILE";
    #[cfg(not(windows))]
    let var = "HOME";
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Home-relative display form of a path (`~/dev/site`); paths outside home stay absolute.
/// Display only: never parse this back into a path.
pub fn display_path(path: &Path) -> String {
    display_path_with_home(path, home_dir().as_deref())
}

/// [`display_path`] with an explicit home directory (also tries the canonical form of home, so a
/// path under a symlinked home still displays as `~/…`).
pub fn display_path_with_home(path: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home {
        let mut candidates = vec![home.to_path_buf()];
        if let Ok(c) = std::fs::canonicalize(home)
            && c != home {
                candidates.push(c);
            }
        for h in candidates {
            if let Ok(rest) = path.strip_prefix(&h) {
                let rest = rest.to_string_lossy().replace('\\', "/");
                return if rest.is_empty() { "~".to_string() } else { format!("~/{rest}") };
            }
        }
    }
    path.to_string_lossy().into_owned()
}

/// Lexically normalise a path: drop `.`, resolve `..` against earlier components (never above the
/// root of an absolute path). No filesystem access, so symlinks are *not* considered.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let popped = matches!(out.components().next_back(), Some(Component::Normal(_)));
                if popped {
                    out.pop();
                } else if !matches!(out.components().next_back(), Some(Component::RootDir | Component::Prefix(_))) {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Normalise a project-relative, `/`-separated path: no leading `./`, no duplicate slashes.
/// A trailing `/` is preserved because it marks a directory scope.
pub fn normalize_rel(path: &str) -> String {
    let trailing = path.ends_with('/');
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    let mut joined = parts.join("/");
    if trailing && !joined.is_empty() {
        joined.push('/');
    }
    joined
}

/// Modification time in milliseconds since the epoch (0 when unknown).
pub fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// True when the leading bytes look binary (a NUL byte). Used before treating a file as text.
pub fn looks_binary(head: &[u8]) -> bool {
    head.contains(&0)
}

/// SHA-256 of a file's content, streaming. `None` if it cannot be read or is larger than `cap`.
pub fn hash_file(path: &Path, cap: u64) -> Option<String> {
    use std::io::Read;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > cap {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hex(&hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_normalize_collapses_dots() {
        assert_eq!(lexical_normalize(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(lexical_normalize(Path::new("/../..")), PathBuf::from("/"));
        assert_eq!(lexical_normalize(Path::new("a/../../b")), PathBuf::from("../b"));
        assert_eq!(lexical_normalize(Path::new("a/..")), PathBuf::from("."));
    }

    #[test]
    fn display_path_is_home_relative() {
        let home = Path::new("/Users/me");
        assert_eq!(display_path_with_home(Path::new("/Users/me/dev/site"), Some(home)), "~/dev/site");
        assert_eq!(display_path_with_home(Path::new("/Users/me"), Some(home)), "~");
        assert_eq!(display_path_with_home(Path::new("/opt/x"), Some(home)), "/opt/x");
        assert_eq!(display_path_with_home(Path::new("/Users/mean/x"), Some(home)), "/Users/mean/x");
    }

    #[test]
    fn normalize_rel_keeps_directory_marker() {
        assert_eq!(normalize_rel("./src//app/"), "src/app/");
        assert_eq!(normalize_rel("src/main.rs"), "src/main.rs");
        assert_eq!(normalize_rel("./"), "");
    }

    #[test]
    fn ids_are_unique_and_prefixed() {
        let a = new_id("prj");
        let b = new_id("prj");
        assert!(a.starts_with("prj_") && a.len() == 4 + 16);
        assert_ne!(a, b);
    }
}
