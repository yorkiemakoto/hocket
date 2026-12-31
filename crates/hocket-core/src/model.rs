use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{HocketError, Result};

/// Task identifier. A UUID v4 string generated at submission time.
pub type TaskId = String;

/// The user supplied description of one agent task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
    /// Keep the worktree after successful completion or cancellation.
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
        if base_ref.contains('\0') {
            return Err(HocketError::InvalidSpec(
                "base_ref must not contain a NUL byte".into(),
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
    /// Cancelled by the caller, shutdown or the task deadline.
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

/// Artifact disposition recorded with a terminal checkpoint. Older snapshots
/// have no disposition and are never implicitly enrolled in cleanup.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskRetention {
    /// Some process may still be writing. Requires manual review.
    Quarantined,
    /// Earliest cleanup time in Unix milliseconds.
    Until(u64),
}

/// A task as tracked by the scheduler.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    /// Task id.
    pub id: TaskId,
    /// Workspace input and published output, absent on ordinary tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<crate::workspace::Binding>,
    /// Submitted spec.
    pub spec: TaskSpec,
    /// Current state.
    pub state: TaskState,
    /// Worktree path, once provisioning succeeded.
    pub worktree_path: Option<PathBuf>,
    /// Output directory holding `stdout.log`, `stderr.log` and `llm.txt`.
    pub output_dir: Option<PathBuf>,
    /// Automatic retention or quarantine, if requested by the scheduler.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retention: Option<TaskRetention>,
    /// Leases currently held by the task future.
    pub leases: LeaseSummary,
    /// Creation time, milliseconds since the UNIX epoch.
    pub created_at: u64,
    /// Last state or lease change, milliseconds since the UNIX epoch.
    pub updated_at: u64,
    /// Failure or cancellation reason, when available.
    pub error: Option<String>,
}

impl Task {
    // Called only at terminal publication, including an unstarted deadline
    // discovered during recovery. Never infer eligibility from age alone.
    pub(crate) fn schedule_expiry(&mut self, retention: Option<Duration>) {
        if let Some(ttl) = retention {
            if self.state.is_terminal() && !self.spec.keep_worktree && self.retention.is_none() {
                let ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
                self.retention = Some(TaskRetention::Until(self.updated_at.saturating_add(ms)));
            }
        }
    }

    /// Create a task in `Admitted` state.
    pub fn new(id: TaskId, spec: TaskSpec) -> Self {
        let now = now_ms();
        Self {
            id,
            workspace: None,
            spec,
            state: TaskState::Admitted,
            worktree_path: None,
            output_dir: None,
            retention: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_spec_has_safe_defaults_and_validates() {
        let spec = TaskSpec::new("/repo", " HEAD ");
        assert_eq!(spec.repo, PathBuf::from("/repo"));
        assert!(spec.commands.is_empty());
        assert!(spec.llm_provider.is_empty());
        assert_eq!(spec.llm_wait_ms, 0);
        assert!(!spec.keep_worktree);
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn validation_rejects_empty_repo() {
        let mut spec = TaskSpec::new("/repo", "HEAD");
        spec.repo = PathBuf::new();
        assert!(matches!(
            spec.validate(),
            Err(HocketError::InvalidSpec(message)) if message == "repo must not be empty"
        ));
    }

    #[test]
    fn validation_rejects_invalid_base_refs() {
        for base_ref in ["  ", "--bad", "HEAD\0"] {
            let spec = TaskSpec::new("/repo", base_ref);
            assert!(matches!(spec.validate(), Err(HocketError::InvalidSpec(_))));
        }
    }

    #[test]
    fn validation_requires_provider_for_a_waiting_llm_step() {
        let mut spec = TaskSpec::new("/repo", "HEAD");
        spec.llm_wait_ms = 1;
        assert!(matches!(
            spec.validate(),
            Err(HocketError::UnknownProvider(provider)) if provider == "<empty>"
        ));
        spec.llm_provider = " mock ".into();
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn task_new_initializes_the_admitted_record() {
        let before = now_ms();
        let task = Task::new("task-1".into(), TaskSpec::new("/repo", "HEAD"));
        let after = now_ms();
        assert_eq!(task.id, "task-1");
        assert_eq!(task.state, TaskState::Admitted);
        assert!(task.worktree_path.is_none());
        assert!(task.output_dir.is_none());
        assert_eq!(task.leases, LeaseSummary::default());
        assert!(task.error.is_none());
        assert!((before..=after).contains(&task.created_at));
        assert_eq!(task.created_at, task.updated_at);
    }
}
