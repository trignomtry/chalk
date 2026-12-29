//! Pairing, device tokens, presence and the per-device command queue.
//!
//! A signed-in Chalk Pro person mints a one-time code (10 minutes, stored hashed). The agent
//! trades it for a device token: 32 random bytes of which the server keeps only the SHA-256, so a
//! copy of the data directory cannot impersonate an agent. The queue is persisted with a
//! per-device monotonic sequence; commands are delivered at least once and dropped once the
//! agent's next poll acknowledges them (`after`).

use chalk_protocol::{Command, CommandEnvelope, ONLINE_GRACE_SECS};

use super::{
    Deps,
    store::{
        CodeRec, Core, DeviceRec, Notice, QueuedCommand, RecentCommand, Reason, mint_token, same_hash, sha256_hex,
        split_token,
    },
};
use crate::learner::new_id;

pub const CODE_TTL_SECS: i64 = 600;
pub const MAX_DEVICES: usize = 10;
const MAX_PENDING_CODES: usize = 5;
const MAX_QUEUE: usize = 300;
const MAX_RECENT: usize = 200;
const MAX_NOTICES: usize = 20;
/// Letters and digits without the ones that are easy to confuse (0/O, 1/I).
const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 10;
/// Control commands that are not acted on within this time are dropped.
pub const CONTROL_TTL_SECS: i64 = 600;
/// After an agent takes a `StartTask`, how long it has to report that the task began.
pub const START_GRACE_SECS: i64 = 180;

/// `ABCDE-FGHJK` → `ABCDEFGHJK` (letters and digits only, upper case).
pub fn normalize_code(raw: &str) -> String {
    raw.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect()
}

fn display_code(code: &str) -> String {
    format!("{}-{}", &code[..CODE_LEN / 2], &code[CODE_LEN / 2..])
}

/// Is the device in contact right now?
pub fn is_online(dev: &DeviceRec, now: i64) -> bool {
    dev.revoked_at.is_none() && now - dev.last_seen_at <= ONLINE_GRACE_SECS as i64
}

pub fn clip(text: &str, max: usize) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control() || *c == '\n').collect();
    let clean = clean.trim();
    if clean.chars().count() <= max {
        clean.to_string()
    } else {
        format!("{}…", clean.chars().take(max.saturating_sub(1)).collect::<String>())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AuthFail {
    /// Not a token, or not one this server issued.
    Invalid,
    /// A genuine token of a computer that was disconnected.
    Revoked,
}

#[derive(Debug, PartialEq, Eq)]
pub enum QueueError {
    Full,
    NoDevice,
}

impl Core {
    // ---- pairing ----

    /// Mints a pairing code for `user`. `Err` carries the plain-words reason it was refused.
    pub fn mint_code(&mut self, user: &str, now: i64) -> Result<(String, i64), String> {
        self.codes.retain(|c| c.expires_at > now);
        let have = self.devices.values().filter(|d| d.username == user && d.revoked_at.is_none()).count();
        if have >= MAX_DEVICES {
            return Err(format!(
                "You already have {MAX_DEVICES} connected computers. Disconnect one before adding another."
            ));
        }
        let mut raw = [0u8; CODE_LEN];
        rand::fill(&mut raw);
        // 256 is a multiple of 32, so this is unbiased.
        let code: String = raw.iter().map(|b| CODE_ALPHABET[(*b as usize) % CODE_ALPHABET.len()] as char).collect();
        let mine: Vec<usize> = self.codes.iter().enumerate().filter(|(_, c)| c.username == user).map(|(i, _)| i).collect();
        if mine.len() >= MAX_PENDING_CODES {
            self.codes.remove(mine[0]);
        }
        let expires_at = now + CODE_TTL_SECS;
        self.codes.push(CodeRec { hash: sha256_hex(&code), username: user.to_string(), expires_at });
        self.mark_hub();
        Ok((display_code(&code), expires_at))
    }

    /// Consumes a code. `None` for a wrong, expired or already used one; the reasons are not told
    /// apart.
    pub fn take_code(&mut self, raw: &str, now: i64) -> Option<String> {
        let before = self.codes.len();
        self.codes.retain(|c| c.expires_at > now);
        let code = normalize_code(raw);
        let mut found = None;
        if code.len() == CODE_LEN {
            let hash = sha256_hex(&code);
            for (i, c) in self.codes.iter().enumerate() {
                if same_hash(&c.hash, &hash) {
                    found = Some(i);
                }
            }
        }
        let user = found.map(|i| self.codes.remove(i).username);
        if user.is_some() || self.codes.len() != before {
            self.mark_hub();
        }
        user
    }

    /// Registers a device for `user` and returns it with its one-time-visible token.
    pub fn create_device(&mut self, user: &str, name: &str, platform: &str, version: &str, now: i64) -> (DeviceRec, String) {
        let id = new_id("dev");
        let (token, hash) = mint_token("cdt", &id);
        let dev = DeviceRec {
            id: id.clone(),
            username: user.to_string(),
            name: name.to_string(),
            platform: platform.to_string(),
            agent_version: version.to_string(),
            token_hash: hash,
            created_at: now,
            last_seen_at: now,
            revoked_at: None,
            capabilities: Default::default(),
            authorized_roots: Vec::new(),
            last_seq: 0,
            acked: 0,
            delivered_seq: 0,
            queue: Vec::new(),
            recent: Vec::new(),
            notices: Vec::new(),
        };
        self.devices.insert(id, dev.clone());
        self.mark_hub();
        (dev, token)
    }

    pub fn active_device_count(&self, user: &str) -> usize {
        self.devices.values().filter(|d| d.username == user && d.revoked_at.is_none()).count()
    }

    // ---- authentication and presence ----

    /// The device a token belongs to. Every comparison is constant-time.
    pub fn authenticate(&self, token: &str) -> Result<String, AuthFail> {
        let (id, hash) = split_token("cdt", token).ok_or(AuthFail::Invalid)?;
        let dev = self.devices.get(&id).ok_or(AuthFail::Invalid)?;
        if !same_hash(&dev.token_hash, &hash) {
            return Err(AuthFail::Invalid);
        }
        if dev.revoked_at.is_some() {
            return Err(AuthFail::Revoked);
        }
        Ok(id)
    }

    /// Records contact. Persisted lazily (with the next change), not on every poll.
    pub fn touch(&mut self, device_id: &str, now: i64) {
        if let Some(d) = self.devices.get_mut(device_id) {
            d.last_seen_at = now;
        }
    }

    pub fn add_notice(&mut self, device_id: &str, text: &str, now: i64) {
        if let Some(d) = self.devices.get_mut(device_id) {
            d.notices.push(Notice { at: now, text: clip(text, 500) });
            if d.notices.len() > MAX_NOTICES {
                d.notices.remove(0);
            }
            self.dirty_hub();
        }
    }

    fn dirty_hub(&mut self) {
        self.mark_hub();
    }

    // ---- revocation ----

    /// Cuts a device off at once: its token stops working, its queue is dropped, its project
    /// mirror is forgotten and the tasks it was running are marked interrupted.
    pub fn revoke_device(&mut self, deps: &Deps, device_id: &str, now: i64) -> bool {
        let Some(dev) = self.devices.get_mut(device_id) else { return false };
        if dev.revoked_at.is_some() {
            return true;
        }
        dev.revoked_at = Some(now);
        dev.queue.clear();
        dev.recent.clear();
        self.mark_hub();
        self.forget_mirror(device_id);
        let live: Vec<String> = self
            .tasks
            .values()
            .filter(|t| t.rec.device_id == device_id && t.rec.is_live())
            .map(|t| t.rec.id.clone())
            .collect();
        for id in live {
            self.interrupt(
                deps,
                &id,
                now,
                Reason::DeviceRevoked,
                "This computer was disconnected from Chalk, so the task stopped. Changes it already made are still on your computer.",
            );
        }
        self.wake.insert(device_id.to_string());
        true
    }

    // ---- the command queue ----

    /// Queues a command for a device and wakes its long-poll.
    pub fn queue_command(
        &mut self,
        device_id: &str,
        command: Command,
        now: i64,
        ttl_secs: i64,
        task_id: Option<&str>,
    ) -> Result<CommandEnvelope, QueueError> {
        let dev = self.devices.get_mut(device_id).filter(|d| d.revoked_at.is_none()).ok_or(QueueError::NoDevice)?;
        dev.queue.retain(|q| q.expires_at > now);
        if dev.queue.len() >= MAX_QUEUE {
            return Err(QueueError::Full);
        }
        dev.last_seq += 1;
        let env = CommandEnvelope { seq: dev.last_seq, id: new_id("cmd"), issued_at: now, command };
        dev.queue.push(QueuedCommand { env: env.clone(), expires_at: now + ttl_secs, task_id: task_id.map(str::to_string) });
        self.mark_hub();
        self.wake.insert(device_id.to_string());
        Ok(env)
    }

    /// Whether the device still has an undelivered `StartTask` for this task.
    pub fn start_pending(&self, device_id: &str, task_id: &str) -> bool {
        self.devices.get(device_id).is_some_and(|d| {
            d.queue.iter().any(|q| q.task_id.as_deref() == Some(task_id) && matches!(q.env.command, Command::StartTask(_)))
        })
    }

    /// Removes a task's queued `StartTask` (and any other command of the task).
    pub fn drop_task_commands(&mut self, device_id: &str, task_id: &str) {
        if let Some(d) = self.devices.get_mut(device_id) {
            let before = d.queue.len();
            d.queue.retain(|q| q.task_id.as_deref() != Some(task_id));
            if d.queue.len() != before {
                self.mark_hub();
            }
        }
    }

    /// Acknowledges up to `after`, drops expired commands (rejecting the tasks whose start
    /// expired) and returns what is left, oldest first.
    pub fn take_commands(&mut self, deps: &Deps, device_id: &str, after: u64, now: i64) -> Vec<CommandEnvelope> {
        self.sweep_queue(deps, device_id, now);
        let Some(dev) = self.devices.get_mut(device_id) else { return Vec::new() };
        // An agent that claims to be ahead of what it was sent (data was reset, or a bug) is
        // brought back: it cannot have seen commands that were never delivered.
        let after = after.min(dev.delivered_seq);
        let before = dev.queue.len();
        dev.queue.retain(|q| q.env.seq > after);
        let mut changed = dev.queue.len() != before;
        if after > dev.acked {
            dev.acked = after;
            changed = true;
        }
        let mut out = Vec::new();
        let mut delivered = Vec::new();
        for q in &dev.queue {
            out.push(q.env.clone());
            if q.env.seq > dev.delivered_seq {
                dev.delivered_seq = q.env.seq;
                changed = true;
            }
            if let (Command::StartTask(_) | Command::ContinueTask(_), Some(t)) = (&q.env.command, &q.task_id) {
                delivered.push(t.clone());
            }
            if !dev.recent.iter().any(|r| r.id == q.env.id) {
                let (kind, approval_id) = match &q.env.command {
                    Command::ResolveApproval { approval_id, .. } => ("resolve_approval", Some(approval_id.clone())),
                    Command::StartTask(_) => ("start_task", None),
                    Command::ContinueTask(_) => ("continue_task", None),
                    Command::SteerTask { .. } => ("steer_task", None),
                    Command::CancelTask { .. } => ("cancel_task", None),
                    _ => ("control", None),
                };
                dev.recent.push(RecentCommand {
                    id: q.env.id.clone(),
                    task_id: q.task_id.clone(),
                    approval_id,
                    kind: kind.into(),
                    at: now,
                });
                changed = true;
            }
        }
        if dev.recent.len() > MAX_RECENT {
            let extra = dev.recent.len() - MAX_RECENT;
            dev.recent.drain(..extra);
        }
        if changed {
            self.mark_hub();
        }
        for id in delivered {
            if let Some(slot) = self.tasks.get_mut(&id) {
                if slot.rec.delivered_at.is_none() {
                    slot.rec.delivered_at = Some(now);
                    // Picked up: the agent now has a few minutes to report that it began.
                    slot.rec.start_expires_at = slot.rec.start_expires_at.max(now + START_GRACE_SECS);
                    self.mark_task(&id);
                }
            }
        }
        out
    }

    /// Drops commands past their expiry. A `StartTask` that was never picked up closes its task.
    pub fn sweep_queue(&mut self, deps: &Deps, device_id: &str, now: i64) {
        let Some(dev) = self.devices.get_mut(device_id) else { return };
        let expired: Vec<QueuedCommand> = dev.queue.iter().filter(|q| q.expires_at <= now).cloned().collect();
        if expired.is_empty() {
            return;
        }
        dev.queue.retain(|q| q.expires_at > now);
        self.mark_hub();
        for q in expired {
            if let (Command::StartTask(_) | Command::ContinueTask(_), Some(t)) = (&q.env.command, &q.task_id) {
                self.reject_unstarted(deps, t, now);
            }
        }
    }
}
