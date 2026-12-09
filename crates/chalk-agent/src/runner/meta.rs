//! `tasks/<id>/meta.json`: what the agent knows about a task, kept up to date at every state change
//! so a restarted agent can tell which tasks were running when it stopped.

use crate::devdir::{DevDir, DevDirError, read_json, write_json_atomic};
use crate::util::now_unix;
use chalk_protocol::{TaskKind, TaskState};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskMeta {
    pub task_id: String,
    pub project_id: String,
    pub kind: TaskKind,
    /// The person's instruction, shortened (kept locally only).
    pub instruction: String,
    pub state: TaskState,
    pub engine: Option<String>,
    pub session_id: Option<String>,
    pub branch: Option<String>,
    pub head_before: Option<String>,
    pub started_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
    pub summary: Option<String>,
    pub error: Option<String>,
    /// The agent process that owns the task.
    pub pid: u32,
}

impl TaskMeta {
    pub fn new(task_id: &str, project_id: &str, kind: TaskKind, instruction: &str) -> TaskMeta {
        let now = now_unix();
        TaskMeta {
            task_id: task_id.to_string(),
            project_id: project_id.to_string(),
            kind,
            instruction: instruction.chars().take(2000).collect(),
            state: TaskState::Preflight,
            engine: None,
            session_id: None,
            branch: None,
            head_before: None,
            started_at: now,
            updated_at: now,
            finished_at: None,
            summary: None,
            error: None,
            pid: std::process::id(),
        }
    }

    /// Write `meta.json` (atomically) into the task's directory.
    pub fn save(&mut self, dev: &DevDir) -> Result<(), DevDirError> {
        self.updated_at = now_unix();
        if self.state.is_final() && self.finished_at.is_none() {
            self.finished_at = Some(self.updated_at);
        }
        write_json_atomic(&dev.task_dir(&self.task_id)?.join("meta.json"), self)
    }

    pub fn load(dev: &DevDir, task_id: &str) -> Result<Option<TaskMeta>, DevDirError> {
        read_json(&dev.task_dir(task_id)?.join("meta.json"))
    }
}

/// Every task whose `meta.json` says it has not reached a final state.
pub fn unfinished(dev: &DevDir) -> Vec<TaskMeta> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dev.tasks_dir()) else { return out };
    for e in rd.flatten() {
        let path = e.path().join("meta.json");
        if let Ok(Some(meta)) = read_json::<TaskMeta>(&path)
            && !meta.state.is_final()
        {
            out.push(meta);
        }
    }
    out.sort_by(|a, b| a.started_at.cmp(&b.started_at).then(a.task_id.cmp(&b.task_id)));
    out
}

/// Has a task with this id ever been seen on this computer (a `meta.json` exists)?
pub fn exists(dev: &DevDir, task_id: &str) -> bool {
    crate::devdir::is_valid_id(task_id) && dev.tasks_dir().join(task_id).join("meta.json").is_file()
}
