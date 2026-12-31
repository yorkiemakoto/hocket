use std::sync::Arc;

use crate::model::TaskState;

/// Errors produced by the Hocket core.
#[derive(Debug, thiserror::Error)]
pub enum HocketError {
    /// A state transition that the task state machine does not allow.
    #[error("invalid state transition: {from} -> {to}")]
    InvalidTransition { from: TaskState, to: TaskState },
    /// The scheduler no longer accepts new tasks.
    #[error("scheduler is shutting down")]
    ShuttingDown,
    /// The scheduler cannot admit another task until capacity is available.
    #[error("task limit reached ({0})")]
    TaskLimit(&'static str),
    /// A configured storage root has insufficient or unknown free space.
    #[error("insufficient free space or storage root unavailable")]
    DiskPressure,
    /// A submission key already refers to a different spec.
    #[error("Idempotency-Key was reused with a different request body")]
    IdempotencyConflict,
    /// The task database could not be opened, recovered or written.
    #[error("task storage unavailable: {0}")]
    Storage(String),
    /// The requested task id is not known to the scheduler.
    #[error("unknown task: {0}")]
    UnknownTask(String),
    /// The task is in a state that does not allow the requested operation.
    #[error("task {task} is {state}, expected {expected}")]
    Conflict {
        task: String,
        state: TaskState,
        expected: TaskState,
    },
    /// The task cannot be cancelled in its current state.
    #[error("task {task} cannot be cancelled in state {state}")]
    NotCancellable {
        /// Task id.
        task: String,
        /// Current state.
        state: TaskState,
    },
    /// Filesystem or process I/O failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// Worktree creation or removal failed.
    #[error("worktree error: {0}")]
    Worktree(String),
    /// Cleanup cannot prove ownership. Another backend must not try the path again.
    #[error("worktree error: {0}")]
    WorktreeOwnership(String),
    /// The requested checkout or Git directory is outside the configured roots.
    #[error("repository is outside the allowed roots")]
    RepositoryDenied,
    /// The submitted task spec is invalid.
    #[error("invalid task spec: {0}")]
    InvalidSpec(String),
    #[error("unknown or expired workspace or revision")]
    MissingWorkspace,
    #[error("workspace conflict: {0}")]
    WorkspaceConflict(String),
    #[error("workspace limit exceeded: {0}")]
    WorkspaceLimit(String),
    #[error("workspace checkout requires inspection: {0}")]
    UncertainCheckout(String),
    /// A command could not be started, or exited with a failure.
    #[error("command error: {0}")]
    Command(String),
    /// A command exceeded its timeout and was killed.
    #[error("command timed out after {0} ms")]
    Timeout(u64),
    /// An LLM call outlived `SchedulerConfig::llm_timeout` and was cancelled.
    #[error("llm call timed out after {0} ms")]
    LlmTimeout(u64),
    /// The LLM client failed.
    #[error("llm error: {0}")]
    Llm(String),
    /// No LLM stream quota is configured for the provider.
    #[error("no llm stream quota configured for provider {0}")]
    UnknownProvider(String),
    /// `CommandPolicy` rejected the command.
    #[error("command rejected by policy: {0}")]
    Policy(String),
    /// The backend does not support the requested operation on this host.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// An error shared between singleflight participants.
    #[error("shared error: {0}")]
    Shared(Arc<HocketError>),
}

/// Convenience alias used across the crate.
pub type Result<T> = std::result::Result<T, HocketError>;
