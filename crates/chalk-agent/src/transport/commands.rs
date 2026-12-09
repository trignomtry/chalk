//! Which commands the agent has already handled, and how far it has acknowledged.
//!
//! Chalk Cloud delivers commands **at least once**: a command is re-sent until a poll carries an
//! `after` value at or above its sequence number. Two things make that safe:
//!
//! * the `after` cursor only advances once a command has been *dispatched* and recorded here, and
//! * handled command ids are remembered **on disk** (`commands.json`), so a command that comes
//!   again after a restart, a lost response or a server retry is recognised and ignored.

use crate::devdir::{DevDir, DevDirError, read_json, write_json_atomic};
use chalk_protocol::CommandEnvelope;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;

/// How many handled ids are remembered (far more than the server's redelivery window).
const REMEMBER: usize = 4096;

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    cursor: u64,
    /// Oldest first.
    handled: VecDeque<String>,
}

/// The persisted command cursor and the set of handled command ids.
#[derive(Debug)]
pub struct CommandLog {
    path: PathBuf,
    state: Mutex<State>,
}

impl CommandLog {
    pub fn open(dev: &DevDir) -> Result<CommandLog, DevDirError> {
        let path = dev.root().join("commands.json");
        let state: State = read_json(&path).unwrap_or_default().unwrap_or_default();
        Ok(CommandLog { path, state: Mutex::new(state) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The `after` value for the next poll: the highest sequence number handled.
    pub fn cursor(&self) -> u64 {
        self.lock().cursor
    }

    pub fn is_handled(&self, id: &str) -> bool {
        self.lock().handled.iter().any(|h| h == id)
    }

    /// Never ask the server to acknowledge more than it has queued (after a server-side reset the
    /// numbering may start over).
    pub fn clamp_cursor(&self, latest_command_seq: u64) {
        let mut s = self.lock();
        if s.cursor > latest_command_seq {
            s.cursor = latest_command_seq;
            let _ = write_json_atomic(&self.path, &*s);
        }
    }

    /// Remember that `command` was handled and move the cursor past it. Persisted before returning.
    pub fn record(&self, command: &CommandEnvelope) {
        let mut s = self.lock();
        if !s.handled.iter().any(|h| h == &command.id) {
            s.handled.push_back(command.id.clone());
            while s.handled.len() > REMEMBER {
                s.handled.pop_front();
            }
        }
        s.cursor = s.cursor.max(command.seq);
        if let Err(e) = write_json_atomic(&self.path, &*s) {
            eprintln!("chalk-agent: could not save the command log ({e}); a command may be handled twice after a restart");
        }
    }

    /// Ids handled so far (for tests).
    pub fn handled_ids(&self) -> HashSet<String> {
        self.lock().handled.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chalk_protocol::Command;

    fn env(seq: u64, id: &str) -> CommandEnvelope {
        CommandEnvelope { seq, id: id.into(), issued_at: 0, command: Command::DiscoverProjects }
    }

    #[test]
    fn handled_ids_and_the_cursor_survive_a_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let dev = DevDir::open(tmp.path().join("home")).unwrap();
        let log = CommandLog::open(&dev).unwrap();
        assert_eq!(log.cursor(), 0);
        log.record(&env(3, "cmd_a"));
        log.record(&env(2, "cmd_b")); // out of order: the cursor never goes back
        assert_eq!(log.cursor(), 3);
        drop(log);
        let log = CommandLog::open(&dev).unwrap();
        assert_eq!(log.cursor(), 3);
        assert!(log.is_handled("cmd_a") && log.is_handled("cmd_b") && !log.is_handled("cmd_c"));
        log.clamp_cursor(1);
        assert_eq!(CommandLog::open(&dev).unwrap().cursor(), 1);
    }
}
