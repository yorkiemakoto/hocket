//! Hocket core: domain model, ledger, scheduler and pluggable backends.
//!
//! The crate is organised around one invariant: a task that waits on an LLM
//! moves to `SuspendedLlm`, drops its CPU and I/O leases, and keeps its
//! worktree plus its LLM stream lease. Every OS side effect is behind a trait
//! so tests can inject in-memory, noop or gated doubles.

pub mod access;
mod database;
mod durability;
pub mod error;
pub mod exec;
#[cfg(feature = "http-llm")]
pub mod http_llm;
pub mod isolation;
pub mod ledger;
pub mod llm;
pub mod metrics;
pub mod model;
pub mod scheduler;
pub mod singleflight;
pub mod state;
pub mod workspace;
pub mod worktree;

pub use error::{HocketError, Result};
pub use exec::{
    append_command_output, AllowAllPolicy, CommandExecutor, CommandPolicy, CommandResult,
    TokioCommandExecutor,
};
pub use isolation::{IsolationBackend, NoopBackend};
pub use ledger::{
    FifoSemaphore, Lease, LeaseKind, LedgerConfig, LedgerSnapshot, ResourceLedger, Slot,
};
pub use llm::{LlmClient, LlmProviderSnapshot, LlmQuotaManager, MockLlmClient};
pub use metrics::{Metrics, MetricsSnapshot};
pub use model::{LeaseSummary, Task, TaskId, TaskRetention, TaskSpec, TaskState};
pub use scheduler::{Backends, SchedulerConfig, TaskLimits, TaskScheduler};
pub use singleflight::{command_key, worktree_state_hash, SharedResult, Singleflight};
pub use state::{TaskCounts, TaskStore};
pub use worktree::{
    build_worktree_backend, FallbackWorktreeBackend, GitCliBackend, GixBackend,
    PlainWorktreeBackend, WorktreeBackend, WorktreeKind,
};

#[cfg(feature = "http-llm")]
pub use http_llm::{HttpLlmClient, HttpLlmConfig};
#[cfg(feature = "cgroup")]
pub use isolation::CgroupBackend;

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Lock a mutex, recovering from poisoning instead of panicking.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
