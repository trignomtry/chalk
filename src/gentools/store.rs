//! On-disk storage for generated tools, kept apart from Bits and from the rest of a person's data.
//!
//! ```text
//! data/tools/<username>/connections.json         connections, including their secrets (0600)
//! data/tools/<username>/<tool>/tool.json         ToolMeta: identity, grants, status, stats
//! data/tools/<username>/<tool>/v<n>/source.rs    the version's Rust source
//! data/tools/<username>/<tool>/v<n>/tool.wasm    the validated component
//! data/tools/<username>/<tool>/v<n>/version.json VersionMeta: schemas, examples, what it asks for
//! data/tools/<username>/<tool>/kv.json           the tool's private storage
//! data/tools/<username>/<tool>/runs.jsonl        execution history (newest ~300 kept)
//! ```
//!
//! Every write is atomic (temp file + rename), mode `0600` in a `0700` directory. A version's code
//! never changes once written; activating, rolling back and approving only move pointers in
//! `tool.json`. One lock serialises the small metadata read-modify-write cycles so a run finishing
//! while the person changes a permission cannot lose either change.

use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Serialize, de::DeserializeOwned};

use super::spec::{Connection, RunRecord, ToolMeta, VersionMeta, valid_connection_id, valid_tool_id};
use crate::build::store::write_atomic;

const KEEP_RUNS: usize = 300;
const TRIM_AT: usize = 420;

pub struct ToolStore {
    root: PathBuf,
    meta_lock: Mutex<()>,
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("invalid {what}"))
}

fn safe_user(user: &str) -> io::Result<&str> {
    if !user.is_empty() && user.len() <= 64 && user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        Ok(user)
    } else {
        Err(bad("user name"))
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(value).map_err(io::Error::other)?)
}

impl ToolStore {
    pub fn open(root: impl Into<PathBuf>) -> io::Result<ToolStore> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&root, fs::Permissions::from_mode(0o700));
        }
        Ok(ToolStore { root, meta_lock: Mutex::new(()) })
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.meta_lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn user_dir(&self, user: &str) -> io::Result<PathBuf> {
        Ok(self.root.join(safe_user(user)?))
    }

    pub fn tool_dir(&self, user: &str, id: &str) -> io::Result<PathBuf> {
        if !valid_tool_id(id) {
            return Err(bad("tool id"));
        }
        Ok(self.user_dir(user)?.join(id))
    }

    fn version_dir(&self, user: &str, id: &str, n: u32) -> io::Result<PathBuf> {
        Ok(self.tool_dir(user, id)?.join(format!("v{n}")))
    }

    // ---- tools ------------------------------------------------------------------------------

    pub fn list(&self, user: &str) -> Vec<ToolMeta> {
        let Ok(dir) = self.user_dir(user) else { return Vec::new() };
        let mut tools: Vec<ToolMeta> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| read_json::<ToolMeta>(&e.path().join("tool.json")))
            .filter(|m| valid_tool_id(&m.id))
            .collect();
        tools.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(&b.id)));
        tools
    }

    pub fn get(&self, user: &str, id: &str) -> Option<ToolMeta> {
        read_json(&self.tool_dir(user, id).ok()?.join("tool.json"))
    }

    pub fn save(&self, user: &str, meta: &ToolMeta) -> io::Result<()> {
        let _g = self.guard();
        write_json(&self.tool_dir(user, &meta.id)?.join("tool.json"), meta)
    }

    /// Read-modify-write of one tool's metadata under the lock. `None` when the tool is gone.
    pub fn update<R>(&self, user: &str, id: &str, f: impl FnOnce(&mut ToolMeta) -> R) -> io::Result<Option<(ToolMeta, R)>> {
        let _g = self.guard();
        let path = self.tool_dir(user, id)?.join("tool.json");
        let Some(mut meta) = read_json::<ToolMeta>(&path) else { return Ok(None) };
        let r = f(&mut meta);
        write_json(&path, &meta)?;
        Ok(Some((meta, r)))
    }

    pub fn delete(&self, user: &str, id: &str) -> io::Result<()> {
        let _g = self.guard();
        let dir = self.tool_dir(user, id)?;
        if dir.exists() { fs::remove_dir_all(dir) } else { Ok(()) }
    }

    pub fn users(&self) -> Vec<String> {
        fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    }

    // ---- versions ---------------------------------------------------------------------------

    pub fn write_version(&self, user: &str, id: &str, source: &str, component: &[u8], meta: &VersionMeta) -> io::Result<()> {
        let dir = self.version_dir(user, id, meta.n)?;
        write_atomic(&dir.join("source.rs"), source.as_bytes())?;
        write_atomic(&dir.join("tool.wasm"), component)?;
        write_json(&dir.join("version.json"), meta)
    }

    pub fn version(&self, user: &str, id: &str, n: u32) -> Option<VersionMeta> {
        read_json(&self.version_dir(user, id, n).ok()?.join("version.json"))
    }

    pub fn save_version(&self, user: &str, id: &str, meta: &VersionMeta) -> io::Result<()> {
        let _g = self.guard();
        write_json(&self.version_dir(user, id, meta.n)?.join("version.json"), meta)
    }

    pub fn versions(&self, user: &str, id: &str) -> Vec<VersionMeta> {
        let Ok(dir) = self.tool_dir(user, id) else { return Vec::new() };
        let mut out: Vec<VersionMeta> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with('v')))
            .filter_map(|e| read_json::<VersionMeta>(&e.path().join("version.json")))
            .collect();
        out.sort_by_key(|v| v.n);
        out
    }

    pub fn read_component(&self, user: &str, id: &str, n: u32) -> io::Result<Vec<u8>> {
        fs::read(self.version_dir(user, id, n)?.join("tool.wasm"))
    }

    pub fn read_source(&self, user: &str, id: &str, n: u32) -> Option<String> {
        fs::read_to_string(self.version_dir(user, id, n).ok()?.join("source.rs")).ok()
    }

    // ---- private storage --------------------------------------------------------------------

    pub fn load_kv(&self, user: &str, id: &str) -> BTreeMap<String, String> {
        self.tool_dir(user, id).ok().and_then(|d| read_json(&d.join("kv.json"))).unwrap_or_default()
    }

    pub fn save_kv(&self, user: &str, id: &str, kv: &BTreeMap<String, String>) -> io::Result<()> {
        write_json(&self.tool_dir(user, id)?.join("kv.json"), kv)
    }

    // ---- execution history ------------------------------------------------------------------

    pub fn append_run(&self, user: &str, id: &str, run: &RunRecord) -> io::Result<()> {
        let _g = self.guard();
        let path = self.tool_dir(user, id)?.join("runs.jsonl");
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut opts = fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut line = serde_json::to_string(run).map_err(io::Error::other)?;
        line.push('\n');
        opts.open(&path)?.write_all(line.as_bytes())?;
        // Keep the log bounded: rewrite it with only the newest entries once it grows past TRIM_AT.
        let text = fs::read_to_string(&path).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() > TRIM_AT {
            let kept = lines[lines.len() - KEEP_RUNS..].join("\n") + "\n";
            write_atomic(&path, kept.as_bytes())?;
        }
        Ok(())
    }

    /// Newest first. `before` is a unix time: only runs strictly older are returned.
    pub fn runs(&self, user: &str, id: &str, limit: usize, before: Option<i64>) -> Vec<RunRecord> {
        let Ok(dir) = self.tool_dir(user, id) else { return Vec::new() };
        let text = fs::read_to_string(dir.join("runs.jsonl")).unwrap_or_default();
        text.lines()
            .rev()
            .filter_map(|l| serde_json::from_str::<RunRecord>(l).ok())
            .filter(|r| before.is_none_or(|b| r.at < b))
            .take(limit)
            .collect()
    }

    // ---- connections ------------------------------------------------------------------------

    fn connections_path(&self, user: &str) -> io::Result<PathBuf> {
        Ok(self.user_dir(user)?.join("connections.json"))
    }

    pub fn connections(&self, user: &str) -> Vec<Connection> {
        self.connections_path(user).ok().and_then(|p| read_json(&p)).unwrap_or_default()
    }

    pub fn connection(&self, user: &str, id: &str) -> Option<Connection> {
        self.connections(user).into_iter().find(|c| c.id == id)
    }

    pub fn save_connection(&self, user: &str, c: Connection) -> io::Result<()> {
        if !valid_connection_id(&c.id) {
            return Err(bad("connection id"));
        }
        let _g = self.guard();
        let mut all = self.connections(user);
        match all.iter().position(|x| x.id == c.id) {
            Some(i) => all[i] = c,
            None => all.push(c),
        }
        write_json(&self.connections_path(user)?, &all)
    }

    pub fn touch_connection(&self, user: &str, id: &str, at: i64) {
        let _g = self.guard();
        let mut all = self.connections(user);
        if let Some(c) = all.iter_mut().find(|c| c.id == id) {
            c.last_used_at = at;
            if let Ok(p) = self.connections_path(user) {
                let _ = write_json(&p, &all);
            }
        }
    }

    pub fn delete_connection(&self, user: &str, id: &str) -> io::Result<bool> {
        let _g = self.guard();
        let mut all = self.connections(user);
        let before = all.len();
        all.retain(|c| c.id != id);
        if all.len() == before {
            return Ok(false);
        }
        write_json(&self.connections_path(user)?, &all)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("chalk-tools-store-{name}-{}-{}", std::process::id(), rand::random::<u32>()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn meta(id: &str) -> ToolMeta {
        ToolMeta { id: id.into(), name: id.into(), enabled: true, ..Default::default() }
    }

    #[test]
    fn tools_round_trip_and_are_isolated_per_user() {
        let d = dir("rt");
        let s = ToolStore::open(&d).unwrap();
        s.save("ann", &meta("alpha_tool")).unwrap();
        s.save("bob", &meta("beta_tool")).unwrap();
        assert_eq!(s.list("ann").len(), 1);
        assert!(s.get("ann", "beta_tool").is_none(), "another account's tool does not exist");
        assert!(s.get("bob", "beta_tool").is_some());
        let (m, r) = s.update("ann", "alpha_tool", |m| {
            m.run_count += 3;
            7
        }).unwrap().unwrap();
        assert_eq!((m.run_count, r), (3, 7));
        assert_eq!(s.get("ann", "alpha_tool").unwrap().run_count, 3);
        s.delete("ann", "alpha_tool").unwrap();
        assert!(s.get("ann", "alpha_tool").is_none());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn hostile_ids_never_leave_the_directory() {
        let d = dir("ids");
        let s = ToolStore::open(&d).unwrap();
        assert!(s.tool_dir("ann", "../etc").is_err());
        assert!(s.tool_dir("..", "alpha_tool").is_err());
        assert!(s.tool_dir("a/b", "alpha_tool").is_err());
        assert!(s.save_connection("ann", Connection { id: "../x".into(), ..Default::default() }).is_err());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn versions_are_kept_and_the_history_is_bounded() {
        let d = dir("ver");
        let s = ToolStore::open(&d).unwrap();
        s.save("ann", &meta("alpha_tool")).unwrap();
        for n in 1..=3 {
            let v = VersionMeta { n, note: format!("v{n}"), ..Default::default() };
            s.write_version("ann", "alpha_tool", &format!("// {n}"), b"\0asm", &v).unwrap();
        }
        assert_eq!(s.versions("ann", "alpha_tool").iter().map(|v| v.n).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(s.read_source("ann", "alpha_tool", 2).unwrap(), "// 2");
        for i in 0..(TRIM_AT + 30) {
            s.append_run("ann", "alpha_tool", &RunRecord { id: format!("r{i}"), at: i as i64, ..Default::default() }).unwrap();
        }
        let runs = s.runs("ann", "alpha_tool", 1000, None);
        assert!(runs.len() <= TRIM_AT && runs.len() >= KEEP_RUNS, "{}", runs.len());
        assert_eq!(runs[0].id, format!("r{}", TRIM_AT + 29), "newest first");
        assert!(s.runs("ann", "alpha_tool", 5, Some(runs[0].at)).iter().all(|r| r.at < runs[0].at));
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn connections_are_saved_replaced_and_deleted() {
        let d = dir("conn");
        let s = ToolStore::open(&d).unwrap();
        let c = Connection { id: "vortice".into(), label: "Vortice".into(), secret: "s3cret".into(), ..Default::default() };
        s.save_connection("ann", c.clone()).unwrap();
        s.save_connection("ann", Connection { label: "Vortice 2".into(), ..c }).unwrap();
        assert_eq!(s.connections("ann").len(), 1);
        assert_eq!(s.connection("ann", "vortice").unwrap().label, "Vortice 2");
        assert!(s.connection("bob", "vortice").is_none());
        assert!(s.delete_connection("ann", "vortice").unwrap());
        assert!(!s.delete_connection("ann", "vortice").unwrap());
        let _ = fs::remove_dir_all(d);
    }
}
