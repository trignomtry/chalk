//! The project registry shared between the daemon, its tasks and the local command line.
//!
//! [`Registry`] is owned by one process and writes `registry.json` after every change. The agent
//! runs in the background while the person uses `chalk-agent project add` or `grants set` in a
//! terminal, which edits the same file. [`SharedRegistry`] therefore notices when the file was
//! changed by someone else (its modification time is not the one this process left) and reloads it
//! before handing out the registry, so a local change is never overwritten by the next save of the
//! running agent.
//!
//! Noticing is not enough on its own: the agent and the command line both read, change and rewrite
//! the whole file, so a write that lands between the other's read and write would be lost. Both
//! therefore hold a [`RegistryFileLock`] (an advisory `flock` on `registry.lock`) for the whole
//! read-change-write, which makes the two processes take turns.

use crate::devdir::DevDir;
use crate::registry::Registry;
use std::fs::{File, OpenOptions};
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// How long a process waits for the other one to finish its turn before going on without the lock
/// (a stuck holder must never freeze the agent or the command line).
pub const REGISTRY_LOCK_WAIT: Duration = Duration::from_secs(5);

/// An exclusive advisory lock on the registry, shared by every process using the same directory.
/// Released when dropped (or when the process exits).
#[derive(Debug)]
pub struct RegistryFileLock {
    _file: File,
}

fn lock_file_path(dev: &DevDir) -> PathBuf {
    dev.root().join("registry.lock")
}

impl RegistryFileLock {
    /// Take the lock if nobody holds it. `Ok(None)` means somebody does.
    pub fn try_acquire(dev: &DevDir) -> std::io::Result<Option<RegistryFileLock>> {
        let mut opts = OpenOptions::new();
        opts.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(lock_file_path(dev))?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // SAFETY: plain flock(2) on a descriptor this function owns.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                return if err.kind() == std::io::ErrorKind::WouldBlock { Ok(None) } else { Err(err) };
            }
        }
        Ok(Some(RegistryFileLock { _file: file }))
    }

    /// Wait (without blocking the async runtime) up to `wait` for the lock. `None` when it could not
    /// be had in time or the lock file is unusable: the caller goes on without it.
    pub async fn acquire(dev: &DevDir, wait: Duration) -> Option<RegistryFileLock> {
        let started = Instant::now();
        loop {
            match Self::try_acquire(dev) {
                Ok(Some(lock)) => return Some(lock),
                Ok(None) if started.elapsed() < wait => tokio::time::sleep(Duration::from_millis(10)).await,
                _ => return None,
            }
        }
    }

    /// The same for code that is not async (the command line).
    pub fn acquire_blocking(dev: &DevDir, wait: Duration) -> Option<RegistryFileLock> {
        let started = Instant::now();
        loop {
            match Self::try_acquire(dev) {
                Ok(Some(lock)) => return Some(lock),
                Ok(None) if started.elapsed() < wait => std::thread::sleep(Duration::from_millis(10)),
                _ => return None,
            }
        }
    }
}

/// A [`Registry`] behind an async mutex that follows changes made by other processes.
pub struct SharedRegistry {
    inner: tokio::sync::Mutex<Registry>,
    dev: DevDir,
    /// Modification time of `registry.json` as this process last left it.
    stamp: Mutex<Option<SystemTime>>,
    reloaded: AtomicBool,
}

fn mtime(dev: &DevDir) -> Option<SystemTime> {
    std::fs::metadata(dev.registry_path()).and_then(|m| m.modified()).ok()
}

impl SharedRegistry {
    pub fn new(dev: &DevDir, registry: Registry) -> SharedRegistry {
        SharedRegistry {
            inner: tokio::sync::Mutex::new(registry),
            dev: dev.clone(),
            stamp: Mutex::new(mtime(dev)),
            reloaded: AtomicBool::new(false),
        }
    }

    /// Open the registry of `dev` and share it.
    pub fn open(dev: &DevDir) -> Result<SharedRegistry, crate::registry::RegistryError> {
        Ok(Self::new(dev, Registry::open(dev)?))
    }

    /// Lock the registry. If another process changed `registry.json` since this one last touched
    /// it, the registry is reloaded from disk first (discovery results are lost by a reload).
    pub async fn lock(&self) -> RegistryGuard<'_> {
        let mut guard = self.inner.lock().await;
        // Take turns with the command line: from here to the end of the guard nobody else writes.
        let file_lock = RegistryFileLock::acquire(&self.dev, REGISTRY_LOCK_WAIT).await;
        let on_disk = mtime(&self.dev);
        let known = *self.stamp.lock().unwrap_or_else(|e| e.into_inner());
        if on_disk != known
            && on_disk.is_some()
            && let Ok(fresh) = Registry::open(&self.dev)
        {
            *guard = fresh;
            self.reloaded.store(true, Ordering::SeqCst);
            *self.stamp.lock().unwrap_or_else(|e| e.into_inner()) = on_disk;
            return RegistryGuard { guard, owner: self, acquired: on_disk, _file_lock: file_lock };
        }
        RegistryGuard { guard, owner: self, acquired: known, _file_lock: file_lock }
    }

    /// Whether a reload happened since the last call (the cloud's mirror needs refreshing).
    pub fn take_reloaded(&self) -> bool {
        self.reloaded.swap(false, Ordering::SeqCst)
    }

    /// Reload if the file changed on disk, even when nobody asked for the registry.
    pub async fn sync(&self) -> bool {
        drop(self.lock().await);
        self.take_reloaded()
    }
}

/// Access to the registry. When released it remembers the file's modification time, but only if the
/// file holds what this process holds: a write by another process while the lock was held (the
/// `chalk-agent` CLI changing a grant, say) must still be noticed by the next `lock`.
pub struct RegistryGuard<'a> {
    /// Released after the guard's own `drop` has recorded the file's state, and before the
    /// in-process mutex (fields drop in declaration order), so the next in-process user never waits
    /// for a lock that is about to go.
    _file_lock: Option<RegistryFileLock>,
    guard: tokio::sync::MutexGuard<'a, Registry>,
    owner: &'a SharedRegistry,
    /// The modification time this guard started from.
    acquired: Option<SystemTime>,
}

impl Deref for RegistryGuard<'_> {
    type Target = Registry;
    fn deref(&self) -> &Registry {
        &self.guard
    }
}

impl DerefMut for RegistryGuard<'_> {
    fn deref_mut(&mut self) -> &mut Registry {
        &mut self.guard
    }
}

/// The projects of a registry in a comparable form.
fn contents(registry: &Registry) -> serde_json::Value {
    serde_json::to_value(registry.list()).unwrap_or(serde_json::Value::Null)
}

impl Drop for RegistryGuard<'_> {
    fn drop(&mut self) {
        let now = mtime(&self.owner.dev);
        let stamp = if now == self.acquired {
            now
        } else {
            // The file changed while this guard was held: by this process (a save), by another one,
            // or both. Only when the file now holds exactly what is in memory is it safe to treat
            // it as already seen; otherwise the next `lock` reloads it.
            match Registry::open(&self.owner.dev) {
                Ok(on_disk) if contents(&on_disk) == contents(&self.guard) => now,
                _ => self.acquired,
            }
        };
        *self.owner.stamp.lock().unwrap_or_else(|e| e.into_inner()) = stamp;
    }
}
