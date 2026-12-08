//! On-disk storage for Chalk Build, kept apart from the rest of a person's data.
//!
//! ```text
//! data/apps/<username>/proposals.json
//! data/apps/<username>/<app_id>/app.json          metadata, permissions, schedules
//! data/apps/<username>/<app_id>/storage.json      the application's private key-value store
//! data/apps/<username>/<app_id>/model.json        its latest view model
//! data/apps/<username>/<app_id>/logic/<n>/        source.rs, app.wasm (component), build.json
//! data/apps/<username>/<app_id>/ui/<n>.json       Canvas documents, one file per version
//! ```
//!
//! Every write is atomic (temp file + rename) and mode 0600 in a 0700 directory. Logic and
//! interface are versioned separately, so an interface change never recompiles anything.

use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use super::spec::{AppMeta, Proposal, valid_app_id};

pub struct AppStore {
    root: PathBuf,
}

fn safe_user(user: &str) -> io::Result<&str> {
    if !user.is_empty()
        && user.len() <= 64
        && user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(user)
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid user name"))
    }
}

fn bad_id() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid application id")
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, path)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    write_atomic(path, &serde_json::to_vec_pretty(value).map_err(io::Error::other)?)
}

/// Bytes a key-value map occupies (keys plus values).
pub fn kv_bytes(map: &BTreeMap<String, String>) -> u64 {
    map.iter().map(|(k, v)| (k.len() + v.len()) as u64).sum()
}

impl AppStore {
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&root, fs::Permissions::from_mode(0o700));
        }
        Ok(AppStore { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn user_dir(&self, user: &str) -> io::Result<PathBuf> {
        Ok(self.root.join(safe_user(user)?))
    }

    pub fn app_dir(&self, user: &str, id: &str) -> io::Result<PathBuf> {
        if !valid_app_id(id) {
            return Err(bad_id());
        }
        Ok(self.user_dir(user)?.join(id))
    }

    // ---- metadata ---------------------------------------------------------------------

    pub fn list(&self, user: &str) -> Vec<AppMeta> {
        let Ok(dir) = self.user_dir(user) else { return Vec::new() };
        let mut apps: Vec<AppMeta> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| read_json::<AppMeta>(&e.path().join("app.json")))
            .filter(|m| valid_app_id(&m.id))
            .collect();
        apps.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.name.cmp(&b.name)));
        apps
    }

    pub fn get(&self, user: &str, id: &str) -> Option<AppMeta> {
        read_json(&self.app_dir(user, id).ok()?.join("app.json"))
    }

    pub fn save(&self, user: &str, meta: &AppMeta) -> io::Result<()> {
        write_json(&self.app_dir(user, &meta.id)?.join("app.json"), meta)
    }

    pub fn delete(&self, user: &str, id: &str) -> io::Result<()> {
        let dir = self.app_dir(user, id)?;
        if dir.exists() { fs::remove_dir_all(dir) } else { Ok(()) }
    }

    /// Every user that has an application directory (for the scheduler).
    pub fn users(&self) -> Vec<String> {
        fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    }

    // ---- logic versions -----------------------------------------------------------------

    fn logic_dir(&self, user: &str, id: &str, n: u32) -> io::Result<PathBuf> {
        Ok(self.app_dir(user, id)?.join("logic").join(n.to_string()))
    }

    pub fn next_logic_version(&self, user: &str, id: &str) -> u32 {
        let Ok(dir) = self.app_dir(user, id).map(|d| d.join("logic")) else { return 1 };
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()))
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn write_logic(
        &self,
        user: &str,
        id: &str,
        n: u32,
        source: &str,
        component: &[u8],
        build_report: &Value,
    ) -> io::Result<()> {
        let dir = self.logic_dir(user, id, n)?;
        write_atomic(&dir.join("source.rs"), source.as_bytes())?;
        write_atomic(&dir.join("app.wasm"), component)?;
        write_json(&dir.join("build.json"), build_report)
    }

    pub fn read_component(&self, user: &str, id: &str, n: u32) -> io::Result<Vec<u8>> {
        fs::read(self.logic_dir(user, id, n)?.join("app.wasm"))
    }

    pub fn read_source(&self, user: &str, id: &str, n: u32) -> Option<String> {
        fs::read_to_string(self.logic_dir(user, id, n).ok()?.join("source.rs")).ok()
    }

    pub fn read_build_report(&self, user: &str, id: &str, n: u32) -> Option<Value> {
        read_json(&self.logic_dir(user, id, n).ok()?.join("build.json"))
    }

    // ---- interface versions ---------------------------------------------------------------

    fn ui_path(&self, user: &str, id: &str, n: u32) -> io::Result<PathBuf> {
        Ok(self.app_dir(user, id)?.join("ui").join(format!("{n}.json")))
    }

    pub fn next_ui_version(&self, user: &str, id: &str) -> u32 {
        let Ok(dir) = self.app_dir(user, id).map(|d| d.join("ui")) else { return 1 };
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".json"))
                    .and_then(|n| n.parse::<u32>().ok())
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn write_ui(&self, user: &str, id: &str, n: u32, doc: &Value) -> io::Result<()> {
        write_json(&self.ui_path(user, id, n)?, doc)
    }

    pub fn read_ui(&self, user: &str, id: &str, n: u32) -> Option<Value> {
        read_json(&self.ui_path(user, id, n).ok()?)
    }

    // ---- private storage and the cached view model -----------------------------------------

    pub fn load_kv(&self, user: &str, id: &str) -> BTreeMap<String, String> {
        self.app_dir(user, id)
            .ok()
            .and_then(|d| read_json::<BTreeMap<String, String>>(&d.join("storage.json")))
            .unwrap_or_default()
    }

    pub fn save_kv(&self, user: &str, id: &str, kv: &BTreeMap<String, String>) -> io::Result<()> {
        write_json(&self.app_dir(user, id)?.join("storage.json"), kv)
    }

    pub fn read_model(&self, user: &str, id: &str) -> Option<Value> {
        read_json(&self.app_dir(user, id).ok()?.join("model.json"))
    }

    pub fn write_model(&self, user: &str, id: &str, model: &Value) -> io::Result<()> {
        write_json(&self.app_dir(user, id)?.join("model.json"), model)
    }

    // ---- proposals --------------------------------------------------------------------------

    pub fn proposals(&self, user: &str) -> Vec<Proposal> {
        self.user_dir(user)
            .ok()
            .and_then(|d| read_json::<Vec<Proposal>>(&d.join("proposals.json")))
            .unwrap_or_default()
    }

    pub fn save_proposals(&self, user: &str, list: &[Proposal]) -> io::Result<()> {
        write_json(&self.user_dir(user)?.join("proposals.json"), &list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store() -> (AppStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("chalk-apps-{}", crate::learner::new_id("t")));
        (AppStore::open(&dir).unwrap(), dir)
    }

    #[test]
    fn ids_and_users_cannot_escape_the_directory() {
        let (s, dir) = store();
        assert!(s.app_dir("ada", "../../etc").is_err());
        assert!(s.app_dir("ada", "app_0123456789abcdef").is_ok());
        assert!(s.app_dir("../ada", "app_0123456789abcdef").is_err());
        assert!(s.app_dir("a/b", "app_0123456789abcdef").is_err());
        assert!(s.get("ada", "app_zzzzzzzzzzzzzzzz").is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn apps_versions_storage_and_proposals_round_trip() {
        let (s, dir) = store();
        let id = "app_0123456789abcdef";
        let meta = AppMeta {
            id: id.into(),
            name: "Tips".into(),
            updated_at: 5,
            ..Default::default()
        };
        s.save("ada", &meta).unwrap();
        assert_eq!(s.list("ada").len(), 1);
        assert!(s.list("grace").is_empty());
        assert_eq!(s.next_logic_version("ada", id), 1);
        s.write_logic("ada", id, 1, "fn x(){}", b"\0asm", &json!({ "ok": true })).unwrap();
        assert_eq!(s.next_logic_version("ada", id), 2);
        assert_eq!(s.read_source("ada", id, 1).unwrap(), "fn x(){}");
        assert_eq!(s.read_component("ada", id, 1).unwrap(), b"\0asm");
        assert_eq!(s.next_ui_version("ada", id), 1);
        s.write_ui("ada", id, 1, &json!({ "canvas": 1 })).unwrap();
        s.write_ui("ada", id, 2, &json!({ "canvas": 1, "v": 2 })).unwrap();
        assert_eq!(s.next_ui_version("ada", id), 3);
        assert_eq!(s.read_ui("ada", id, 2).unwrap()["v"], 2);
        let mut kv = BTreeMap::new();
        kv.insert("k".to_string(), "value".to_string());
        s.save_kv("ada", id, &kv).unwrap();
        assert_eq!(s.load_kv("ada", id), kv);
        assert_eq!(kv_bytes(&kv), 6);
        s.write_model("ada", id, &json!({ "n": 1 })).unwrap();
        assert_eq!(s.read_model("ada", id).unwrap()["n"], 1);
        s.save_proposals("ada", &[Proposal { id: "prop_0123456789abcdef".into(), ..Default::default() }]).unwrap();
        assert_eq!(s.proposals("ada").len(), 1);
        assert_eq!(s.users(), vec!["ada".to_string()]);
        s.delete("ada", id).unwrap();
        assert!(s.get("ada", id).is_none());
        let _ = fs::remove_dir_all(dir);
    }
}
