//! The **event outbox**: events are written to disk *before* they are sent, removed only after
//! Chalk Cloud has acknowledged them, and replayed after a crash, a restart or an outage.
//!
//! # Format (`outbox/` in the development directory)
//!
//! ```text
//! pending-<gen>.jsonl   append-only, one EventEnvelope per line, fsync'd on every append
//! state.json            { generation, consumed, seqs }   written atomically after every acknowledgement
//! rejected.jsonl        events the server refused individually (kept for diagnosis, never resent)
//! ```
//!
//! * `consumed` is the byte offset in the current segment of the first event the server has **not**
//!   acknowledged yet; everything before it is done.
//! * `seqs` holds the last per-task sequence number issued for every task, so a restarted agent
//!   keeps numbering where it stopped (the server de-duplicates by `(task, seq)`, so reusing a
//!   number would silently drop an event).
//! * When the acknowledged prefix grows large the remaining events are copied into
//!   `pending-<gen+1>.jsonl`, `state.json` is switched to it atomically, and the old segment is
//!   deleted. A crash at any point leaves `state.json` pointing at a complete segment.
//!
//! Delivery is **at least once**: a crash between the server's acknowledgement and `state.json`
//! resends a batch, which the server recognises and ignores. Order is preserved: events are only
//! ever sent from the head of the queue and removed from the head.

use super::backoff::{Backoff, BackoffConfig};
use super::client::CloudClient;
use super::error::TransportError;
use crate::devdir::{DevDir, DevDirError, create_dir_private, write_json_atomic};
use crate::util::now_unix;
use chalk_protocol::{AgentEvent, EventEnvelope, MAX_EVENT_BATCH, MAX_LOG_CHARS};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Largest request body, roughly, that one batch is allowed to grow to.
const MAX_BATCH_BYTES: usize = 1_000_000;
/// The acknowledged prefix is dropped (the segment compacted) once it is at least this big.
const COMPACT_AFTER_BYTES: u64 = 4 * 1024 * 1024;
/// ...or when the queue is empty and the segment is at least this big.
const COMPACT_EMPTY_BYTES: u64 = 64 * 1024;
/// Sequence counters of finished tasks are forgotten after this long.
const SEQ_KEEP_SECS: i64 = 14 * 24 * 3600;

/// Where events go. The outbox is the real sink; tests use an in-memory one.
pub trait EventSink: Send + Sync {
    /// Assign the next sequence number, make the event durable and queue it for delivery.
    /// Never fails: a disk problem is reported on stderr and the event stays queued in memory.
    fn emit(&self, event: AgentEvent) -> EventEnvelope;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SeqState {
    seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    done_at: Option<i64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StateFile {
    generation: u64,
    consumed: u64,
    seqs: BTreeMap<String, SeqState>,
}

struct Inner {
    generation: u64,
    file: Option<File>,
    file_len: u64,
    consumed: u64,
    queue: VecDeque<(EventEnvelope, u64)>,
    seqs: BTreeMap<String, SeqState>,
    reported_io_error: bool,
}

/// The persisted event queue. Share it as `Arc<Outbox>`.
pub struct Outbox {
    dir: PathBuf,
    inner: Mutex<Inner>,
    notify: Notify,
}

impl std::fmt::Debug for Outbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outbox").field("dir", &self.dir).field("pending", &self.pending_len()).finish()
    }
}

fn segment_path(dir: &Path, generation: u64) -> PathBuf {
    dir.join(format!("pending-{generation}.jsonl"))
}

fn open_append(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn truncate_chars(text: &mut String, max: usize) {
    if text.chars().count() > max {
        let cut: String = text.chars().take(max.saturating_sub(1)).collect();
        *text = cut + "…";
    }
}

/// Enforce the protocol's limit on free text (`MAX_LOG_CHARS`) for log and activity events.
pub fn limit_event(event: &mut AgentEvent) {
    match event {
        AgentEvent::Log { text, .. } => truncate_chars(text, MAX_LOG_CHARS),
        AgentEvent::Activity { label, detail, .. } => {
            truncate_chars(label, MAX_LOG_CHARS);
            if let Some(d) = detail {
                truncate_chars(d, MAX_LOG_CHARS);
            }
        }
        AgentEvent::Notice { text } => truncate_chars(text, MAX_LOG_CHARS),
        _ => {}
    }
}

impl Outbox {
    /// Open (creating if needed) the outbox of a development directory and load what a previous
    /// run left in it.
    pub fn open(dev: &DevDir) -> Result<Outbox, DevDirError> {
        Self::open_in(&dev.outbox_dir())
    }

    /// [`open`](Self::open) on an explicit directory.
    pub fn open_in(dir: &Path) -> Result<Outbox, DevDirError> {
        create_dir_private(dir)?;
        let io = |e: std::io::Error| DevDirError::Io { path: dir.to_path_buf(), source: e };
        let state_path = dir.join("state.json");
        let mut state_ok = true;
        let state: StateFile = match crate::devdir::read_json(&state_path) {
            Ok(Some(s)) => s,
            Ok(None) => StateFile::default(),
            Err(_) => {
                state_ok = false;
                StateFile::default()
            }
        };
        let mut generation = state.generation;
        let mut consumed = state.consumed;
        if !state_ok {
            // An unreadable state file: replay the newest segment from its start; the server
            // ignores what it already has.
            generation = existing_generations(dir).into_iter().max().unwrap_or(0);
            consumed = 0;
        }
        let path = segment_path(dir, generation);
        let file = open_append(&path).map_err(io)?;
        let mut bytes = Vec::new();
        File::open(&path).map_err(io)?.read_to_end(&mut bytes).map_err(io)?;
        if consumed > bytes.len() as u64 {
            consumed = 0;
        }

        let mut queue: VecDeque<(EventEnvelope, u64)> = VecDeque::new();
        let mut seqs = state.seqs;
        let mut offset = consumed as usize;
        let mut valid_end = offset;
        while offset < bytes.len() {
            let Some(rel) = bytes[offset..].iter().position(|b| *b == b'\n') else {
                break; // a torn final line: the process died mid-append
            };
            let line = &bytes[offset..offset + rel];
            let next = offset + rel + 1;
            match serde_json::from_slice::<EventEnvelope>(line) {
                Ok(env) => {
                    if let Some(task) = env.event.task_id() {
                        let s = seqs.entry(task.to_string()).or_insert(SeqState { seq: 0, done_at: None });
                        s.seq = s.seq.max(env.seq);
                    }
                    queue.push_back((env, (next - offset) as u64));
                }
                Err(_) => {
                    // A complete but unreadable line is skipped (and counted as consumed).
                    if queue.is_empty() {
                        consumed = next as u64;
                    }
                }
            }
            offset = next;
            valid_end = next;
        }
        if valid_end < bytes.len() {
            // Drop the torn tail so the next append starts on a line boundary.
            file.set_len(valid_end as u64).map_err(io)?;
        }
        let cutoff = now_unix() - SEQ_KEEP_SECS;
        seqs.retain(|_, s| s.done_at.is_none_or(|d| d > cutoff));
        for other in existing_generations(dir) {
            if other != generation {
                let _ = std::fs::remove_file(segment_path(dir, other));
            }
        }
        let file_len = valid_end as u64;
        let outbox = Outbox {
            dir: dir.to_path_buf(),
            inner: Mutex::new(Inner {
                generation,
                file: Some(file),
                file_len,
                consumed,
                queue,
                seqs,
                reported_io_error: false,
            }),
            notify: Notify::new(),
        };
        if !outbox.lock().queue.is_empty() {
            outbox.notify.notify_one();
        }
        Ok(outbox)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Events waiting for the server's acknowledgement.
    pub fn pending_len(&self) -> usize {
        self.lock().queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending_len() == 0
    }

    /// Every pending event, oldest first (for tests and `status`).
    pub fn pending(&self) -> Vec<EventEnvelope> {
        self.lock().queue.iter().map(|(e, _)| e.clone()).collect()
    }

    /// The last sequence number issued for `task_id` (0 when none).
    pub fn last_seq(&self, task_id: &str) -> u64 {
        self.lock().seqs.get(task_id).map(|s| s.seq).unwrap_or(0)
    }

    /// The oldest pending events, at most `max` (and never more than [`MAX_EVENT_BATCH`] or about
    /// a megabyte). At least one when anything is pending.
    pub fn peek_batch(&self, max: usize) -> Vec<EventEnvelope> {
        let inner = self.lock();
        let mut out = Vec::new();
        let mut bytes = 0usize;
        for (env, len) in inner.queue.iter() {
            if out.len() >= max.min(MAX_EVENT_BATCH) || (!out.is_empty() && bytes + *len as usize > MAX_BATCH_BYTES) {
                break;
            }
            bytes += *len as usize;
            out.push(env.clone());
        }
        out
    }

    /// Wait until something is queued (or was queued since the last wait).
    pub async fn notified(&self) {
        self.notify.notified().await;
    }

    /// Wake the sender, for example after a reconnect.
    pub fn wake(&self) {
        self.notify.notify_one();
    }

    fn append(inner: &mut Inner, dir: &Path, line: &[u8]) -> std::io::Result<()> {
        if inner.file.is_none() {
            inner.file = Some(open_append(&segment_path(dir, inner.generation))?);
        }
        let file = inner.file.as_mut().expect("opened above");
        let result = file.write_all(line).and_then(|_| file.sync_data());
        if result.is_err() {
            inner.file = None; // reopen on the next append
            // Cut whatever was half-written so the segment stays on line boundaries.
            if let Ok(f) = OpenOptions::new().write(true).open(segment_path(dir, inner.generation)) {
                let _ = f.set_len(inner.file_len);
            }
        }
        result
    }

    /// Queue an event: number it, write it to disk, wake the sender.
    pub fn push(&self, mut event: AgentEvent) -> EventEnvelope {
        limit_event(&mut event);
        let env = {
            let mut inner = self.lock();
            let seq = match event.task_id() {
                Some(task) => {
                    let finished = matches!(event, AgentEvent::Finished { .. });
                    let s = inner.seqs.entry(task.to_string()).or_insert(SeqState { seq: 0, done_at: None });
                    s.seq += 1;
                    if finished {
                        s.done_at = Some(now_unix());
                    }
                    s.seq
                }
                None => 0,
            };
            let env = EventEnvelope { seq, at: now_unix(), event };
            let mut line = serde_json::to_vec(&env).unwrap_or_default();
            line.push(b'\n');
            match Self::append(&mut inner, &self.dir, &line) {
                Ok(()) => inner.file_len += line.len() as u64,
                Err(e) => {
                    if !inner.reported_io_error {
                        inner.reported_io_error = true;
                        eprintln!("chalk-agent: could not write the event outbox ({e}); events are kept in memory only until it works again");
                    }
                    // The in-memory queue still carries it; the byte count must match what is on disk.
                    inner.queue.push_back((env.clone(), 0));
                    drop(inner);
                    self.notify.notify_one();
                    return env;
                }
            }
            inner.queue.push_back((env.clone(), line.len() as u64));
            env
        };
        self.notify.notify_one();
        env
    }

    fn persist_state(&self, inner: &Inner) {
        let state = StateFile { generation: inner.generation, consumed: inner.consumed, seqs: inner.seqs.clone() };
        if let Err(e) = write_json_atomic(&self.dir.join("state.json"), &state) {
            eprintln!("chalk-agent: could not save the outbox state ({e}); events may be sent twice after a restart");
        }
    }

    /// The server acknowledged the `n` oldest events: forget them.
    pub fn ack(&self, n: usize) {
        let mut inner = self.lock();
        let n = n.min(inner.queue.len());
        if n == 0 {
            return;
        }
        for _ in 0..n {
            if let Some((_, len)) = inner.queue.pop_front() {
                inner.consumed += len;
            }
        }
        self.persist_state(&inner);
        let big_prefix = inner.consumed >= COMPACT_AFTER_BYTES && inner.consumed * 2 >= inner.file_len;
        let empty_and_big = inner.queue.is_empty() && inner.file_len >= COMPACT_EMPTY_BYTES;
        if big_prefix || empty_and_big {
            self.compact(&mut inner);
        }
    }

    /// Move the oldest event to `rejected.jsonl` (the server refused it on its own) so it cannot
    /// block the ones behind it.
    pub fn quarantine_head(&self, reason: &str) {
        let head = self.lock().queue.front().map(|(e, _)| e.clone());
        if let Some(env) = head {
            let line = serde_json::json!({ "reason": reason, "at": now_unix(), "event": env });
            if let Ok(mut f) = open_append(&self.dir.join("rejected.jsonl")) {
                let _ = writeln!(f, "{line}");
            }
            self.ack(1);
        }
    }

    fn compact(&self, inner: &mut Inner) {
        let new_gen = inner.generation + 1;
        let new_path = segment_path(&self.dir, new_gen);
        let result = (|| -> std::io::Result<(File, u64)> {
            let mut opts = OpenOptions::new();
            opts.create(true).write(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts.open(&new_path)?;
            let mut len = 0u64;
            for (env, _) in inner.queue.iter() {
                let mut line = serde_json::to_vec(env).unwrap_or_default();
                line.push(b'\n');
                f.write_all(&line)?;
                len += line.len() as u64;
            }
            f.sync_all()?;
            drop(f);
            let mut append = open_append(&new_path)?;
            append.seek(SeekFrom::End(0))?;
            Ok((append, len))
        })();
        match result {
            Ok((file, len)) => {
                let old = segment_path(&self.dir, inner.generation);
                // Recompute each entry's byte length so `consumed` arithmetic stays exact.
                for (env, line_len) in inner.queue.iter_mut() {
                    let mut line = serde_json::to_vec(env).unwrap_or_default();
                    line.push(b'\n');
                    *line_len = line.len() as u64;
                }
                inner.generation = new_gen;
                inner.file = Some(file);
                inner.file_len = len;
                inner.consumed = 0;
                self.persist_state(inner);
                let _ = std::fs::remove_file(old);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&new_path);
                eprintln!("chalk-agent: could not compact the event outbox ({e}); it will be retried later");
            }
        }
    }
}

fn existing_generations(dir: &Path) -> Vec<u64> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.strip_prefix("pending-")?.strip_suffix(".jsonl")?.parse::<u64>().ok()
        })
        .collect()
}

impl EventSink for Outbox {
    fn emit(&self, event: AgentEvent) -> EventEnvelope {
        self.push(event)
    }
}

// ───────────────────────────── delivery ─────────────────────────────

/// Tunables for [`flush_loop`].
#[derive(Debug, Clone)]
pub struct FlushConfig {
    /// After the first event arrives, wait this long so a burst goes out as one batch.
    pub coalesce: Duration,
    pub backoff: BackoffConfig,
}

impl Default for FlushConfig {
    fn default() -> Self {
        Self { coalesce: Duration::from_millis(80), backoff: BackoffConfig::standard() }
    }
}

/// What one delivery attempt achieved.
enum Attempt {
    Sent,
    /// Temporary trouble: wait and try again.
    Retry(TransportError),
    /// Stop delivering and tell the caller (revoked, Pro problem, unusable server).
    Stop(TransportError),
}

async fn attempt(outbox: &Outbox, client: &CloudClient) -> Attempt {
    let batch = outbox.peek_batch(MAX_EVENT_BATCH);
    if batch.is_empty() {
        return Attempt::Sent;
    }
    match client.send_events(&batch).await {
        Ok(_) => {
            outbox.ack(batch.len());
            Attempt::Sent
        }
        Err(e) if e.is_retryable() => Attempt::Retry(e),
        Err(TransportError::Rejected { .. }) => {
            // Something in the batch is unacceptable to the server. Find it without holding the
            // rest of the queue hostage: send the events one at a time.
            for env in &batch {
                match client.send_events(std::slice::from_ref(env)).await {
                    Ok(_) => outbox.ack(1),
                    Err(TransportError::Rejected { status, message, .. }) => {
                        outbox.quarantine_head(&format!("HTTP {status}: {message}"));
                    }
                    Err(e) if e.is_retryable() => return Attempt::Retry(e),
                    Err(e) => return Attempt::Stop(e),
                }
            }
            Attempt::Sent
        }
        Err(e) => Attempt::Stop(e),
    }
}

/// Deliver the outbox until something makes delivery impossible, then return that error.
///
/// Waits for events, sends them in order in batches of at most [`MAX_EVENT_BATCH`], removes a batch
/// only after the server acknowledged it, and backs off (with jitter, reset on success) while the
/// network or the server is failing. `on_retry` is told about each temporary failure.
pub async fn flush_loop(
    outbox: &Outbox,
    client: &CloudClient,
    config: &FlushConfig,
    on_retry: &(dyn Fn(&TransportError) + Send + Sync),
) -> TransportError {
    let mut backoff = Backoff::new(config.backoff.clone());
    loop {
        if outbox.is_empty() {
            outbox.notified().await;
            tokio::time::sleep(config.coalesce).await;
        }
        while !outbox.is_empty() {
            match attempt(outbox, client).await {
                Attempt::Sent => backoff.reset(),
                Attempt::Retry(e) => {
                    on_retry(&e);
                    tokio::time::sleep(backoff.next_delay()).await;
                }
                Attempt::Stop(e) => return e,
            }
        }
    }
}

/// Try to deliver everything that is pending within `budget` (used when the agent shuts down).
/// Returns how many events are still queued.
pub async fn flush_now(outbox: &Outbox, client: &CloudClient, budget: Duration) -> usize {
    let deadline = Instant::now() + budget;
    let mut backoff = Backoff::new(BackoffConfig { base: Duration::from_millis(100), cap: Duration::from_secs(1) });
    while !outbox.is_empty() && Instant::now() < deadline {
        match tokio::time::timeout(deadline.saturating_duration_since(Instant::now()), attempt(outbox, client)).await {
            Ok(Attempt::Sent) => {}
            Ok(Attempt::Retry(_)) => {
                let wait = backoff.next_delay().min(deadline.saturating_duration_since(Instant::now()));
                tokio::time::sleep(wait).await;
            }
            Ok(Attempt::Stop(_)) | Err(_) => break,
        }
    }
    outbox.pending_len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chalk_protocol::{LogStream, TaskState};

    fn log(task: &str, text: &str) -> AgentEvent {
        AgentEvent::Log { task_id: task.into(), stream: LogStream::Engine, text: text.into() }
    }

    fn open(dir: &Path) -> Outbox {
        Outbox::open_in(&dir.join("outbox")).unwrap()
    }

    #[test]
    fn sequences_are_per_task_and_events_are_durable_before_delivery() {
        let tmp = tempfile::tempdir().unwrap();
        let ob = open(tmp.path());
        assert_eq!(ob.push(log("a", "1")).seq, 1);
        assert_eq!(ob.push(log("b", "1")).seq, 1);
        assert_eq!(ob.push(log("a", "2")).seq, 2);
        assert_eq!(ob.push(AgentEvent::Notice { text: "hi".into() }).seq, 0);
        drop(ob);

        // A fresh process sees exactly the same queue and carries on numbering.
        let ob = open(tmp.path());
        let pending = ob.pending();
        assert_eq!(pending.iter().map(|e| (e.event.task_id().map(str::to_string), e.seq)).collect::<Vec<_>>(), vec![
            (Some("a".into()), 1),
            (Some("b".into()), 1),
            (Some("a".into()), 2),
            (None, 0)
        ]);
        assert_eq!(ob.push(log("a", "3")).seq, 3);
    }

    #[test]
    fn acknowledged_events_stay_gone_and_numbering_survives_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let ob = open(tmp.path());
        for i in 0..5 {
            ob.push(log("t", &format!("line {i}")));
        }
        ob.ack(3);
        assert_eq!(ob.pending_len(), 2);
        drop(ob);
        let ob = open(tmp.path());
        assert_eq!(ob.pending().iter().map(|e| e.seq).collect::<Vec<_>>(), vec![4, 5]);
        ob.ack(2);
        assert!(ob.is_empty());
        drop(ob);
        // Everything was delivered, yet the next event of the task continues at 6, not 1.
        let ob = open(tmp.path());
        assert!(ob.is_empty());
        assert_eq!(ob.push(log("t", "more")).seq, 6);
    }

    #[test]
    fn a_torn_last_line_from_a_crash_is_dropped_and_appends_stay_clean() {
        let tmp = tempfile::tempdir().unwrap();
        let ob = open(tmp.path());
        ob.push(log("t", "whole"));
        drop(ob);
        let seg = tmp.path().join("outbox").join("pending-0.jsonl");
        let mut f = OpenOptions::new().append(true).open(&seg).unwrap();
        f.write_all(br#"{"seq":2,"at":1,"event":{"type":"log","taskId":"t","str"#).unwrap();
        drop(f);
        let ob = open(tmp.path());
        assert_eq!(ob.pending_len(), 1);
        ob.push(log("t", "after the crash"));
        drop(ob);
        let ob = open(tmp.path());
        assert_eq!(ob.pending().iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2]);
    }

    #[test]
    fn long_text_is_truncated_to_the_protocol_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let ob = open(tmp.path());
        let env = ob.push(log("t", &"x".repeat(MAX_LOG_CHARS * 3)));
        match env.event {
            AgentEvent::Log { text, .. } => {
                assert_eq!(text.chars().count(), MAX_LOG_CHARS);
                assert!(text.ends_with('…'));
            }
            _ => unreachable!(),
        }
        // Short text is left alone.
        let env = ob.push(log("t", "short"));
        assert!(matches!(env.event, AgentEvent::Log { ref text, .. } if text == "short"));
    }

    #[test]
    fn batches_are_bounded_and_ordered() {
        let tmp = tempfile::tempdir().unwrap();
        let ob = open(tmp.path());
        for i in 0..(MAX_EVENT_BATCH + 50) {
            ob.push(AgentEvent::Progress { task_id: "t".into(), commands_run: i as u32, elapsed_secs: 0, limit_secs: None });
        }
        let batch = ob.peek_batch(usize::MAX);
        assert_eq!(batch.len(), MAX_EVENT_BATCH);
        assert!(batch.windows(2).all(|w| w[0].seq + 1 == w[1].seq));
        ob.ack(batch.len());
        assert_eq!(ob.peek_batch(usize::MAX).len(), 50);
    }

    #[test]
    fn compaction_keeps_unacknowledged_events_and_the_numbering() {
        let tmp = tempfile::tempdir().unwrap();
        let ob = open(tmp.path());
        let big = "y".repeat(MAX_LOG_CHARS);
        for _ in 0..40 {
            ob.push(log("t", &big)); // > 64 KB in total
        }
        ob.ack(40); // empty and big: compacts to a new generation
        ob.push(log("t", "tail"));
        let files: Vec<String> = std::fs::read_dir(tmp.path().join("outbox"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("pending-"))
            .collect();
        assert_eq!(files, vec!["pending-1.jsonl".to_string()], "the old segment is gone");
        drop(ob);
        let ob = open(tmp.path());
        assert_eq!(ob.pending().iter().map(|e| e.seq).collect::<Vec<_>>(), vec![41]);
    }

    #[test]
    fn finished_tasks_keep_their_counter_until_it_ages_out() {
        let tmp = tempfile::tempdir().unwrap();
        let ob = open(tmp.path());
        ob.push(AgentEvent::TaskState { task_id: "t".into(), state: TaskState::Running, message: None });
        assert_eq!(ob.last_seq("t"), 1);
        assert_eq!(ob.last_seq("unknown"), 0);
    }
}
