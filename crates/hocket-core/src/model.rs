use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{HocketError, Result};

/// Task identifier. A UUID v4 string generated at submission time.
pub type TaskId = String;

/// The user supplied description of one agent task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSpec {
    /// Repository the worktree is created from.
    pub repo: PathBuf,
    /// Revision the worktree is checked out at (branch, tag, sha, `HEAD`, ...).
    pub base_ref: String,
    /// Commands executed in order inside the worktree.
    pub commands: Vec<String>,
    /// Provider whose LLM stream quota the task uses.
    pub llm_provider: String,
    /// Simulated model latency. `0` skips the LLM step entirely.
    pub llm_wait_ms: u64,
    /// Keep the worktree after successful completion.
    pub keep_worktree: bool,
}

impl TaskSpec {
    /// Build a spec with no commands and no LLM step.
    pub fn new(repo: impl Into<PathBuf>, base_ref: impl Into<String>) -> Self {
        Self {
            repo: repo.into(),
            base_ref: base_ref.into(),
            commands: Vec::new(),
            llm_provider: String::new(),
            llm_wait_ms: 0,
            keep_worktree: false,
        }
    }

    /// Reject specs that can never run.
    pub fn validate(&self) -> Result<()> {
        if self.repo.as_os_str().is_empty() {
            return Err(HocketError::InvalidSpec("repo must not be empty".into()));
        }
        let base_ref = self.base_ref.trim();
        if base_ref.is_empty() {
            return Err(HocketError::InvalidSpec(
                "base_ref must not be empty".into(),
            ));
        }
        if base_ref.starts_with('-') {
            return Err(HocketError::InvalidSpec(
                "base_ref must not start with '-'".into(),
            ));
        }
        if self.llm_wait_ms > 0 && self.llm_provider.trim().is_empty() {
            return Err(HocketError::UnknownProvider("<empty>".into()));
        }
        Ok(())
    }
}

/// Lifecycle state of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Accepted and waiting for admission to hand out CPU and I/O slots.
    Admitted,
    /// Creating the worktree and the output directory.
    Provisioning,
    /// Executing commands.
    Running,
    /// Waiting on an LLM response: CPU and I/O leases released.
    SuspendedLlm,
    /// Waiting on a tool or human approval: reserved for a later phase.
    SuspendedTool,
    /// Finished successfully.
    Completed,
    /// Finished with an error.
    Failed,
    /// Cancelled by the caller before completion.
    Cancelled,
}

/// Which leases a task currently holds, mirrored into the task record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseSummary {
    /// Holds a CPU slot.
    pub cpu: bool,
    /// Holds an I/O slot.
    pub io: bool,
    /// Providers whose LLM stream leases are held.
    pub llm_streams: Vec<String>,
}

/// A task as tracked by the scheduler.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    /// Task id.
    pub id: TaskId,
    /// Submitted spec.
    pub spec: TaskSpec,
    /// Current state.
    pub state: TaskState,
    /// Worktree path, once provisioning succeeded.
    pub worktree_path: Option<PathBuf>,
    /// Output directory holding `stdout.log`, `stderr.log` and `llm.txt`.
    pub output_dir: Option<PathBuf>,
    /// Leases currently held by the task future.
    pub leases: LeaseSummary,
    /// Creation time, milliseconds since the UNIX epoch.
    pub created_at: u64,
    /// Last state or lease change, milliseconds since the UNIX epoch.
    pub updated_at: u64,
    /// Failure reason, set when the task failed.
    pub error: Option<String>,
}

impl Task {
    /// Create a task in `Admitted` state.
    pub fn new(id: TaskId, spec: TaskSpec) -> Self {
        let now = now_ms();
        Self {
            id,
            spec,
            state: TaskState::Admitted,
            worktree_path: None,
            output_dir: None,
            leases: LeaseSummary::default(),
            created_at: now,
            updated_at: now,
            error: None,
        }
    }
}

/// Milliseconds since the UNIX epoch, saturating at zero before 1970.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
