use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::llm::LlmProviderSnapshot;

/// Monotonic counters shared by the scheduler, the ledger and singleflight.
#[derive(Clone, Default)]
pub struct Metrics {
    inner: Arc<Counters>,
}

#[derive(Default)]
struct Counters {
    singleflight_hits: AtomicU64,
    singleflight_misses: AtomicU64,
    commands_executed: AtomicU64,
    llm_queue_waits: AtomicU64,
    tasks_completed: AtomicU64,
    tasks_failed: AtomicU64,
    tasks_cancelled: AtomicU64,
}

impl Metrics {
    /// Create a zeroed counter set.
    pub fn new() -> Self {
        Self::default()
    }

    /// A duplicate call joined an in-flight singleflight leader.
    pub fn inc_singleflight_hit(&self) {
        self.inner.singleflight_hits.fetch_add(1, Ordering::Relaxed);
    }

    /// A call became a singleflight leader.
    pub fn inc_singleflight_miss(&self) {
        self.inner
            .singleflight_misses
            .fetch_add(1, Ordering::Relaxed);
    }

    /// A command was actually executed (singleflight leaders only).
    pub fn inc_commands_executed(&self) {
        self.inner.commands_executed.fetch_add(1, Ordering::Relaxed);
    }

    /// An LLM stream acquire had to queue behind other waiters.
    pub fn inc_llm_queue_wait(&self) {
        self.inner.llm_queue_waits.fetch_add(1, Ordering::Relaxed);
    }

    /// A task reached `Completed`.
    pub fn inc_tasks_completed(&self) {
        self.inner.tasks_completed.fetch_add(1, Ordering::Relaxed);
    }

    /// A task reached `Failed`.
    pub fn inc_tasks_failed(&self) {
        self.inner.tasks_failed.fetch_add(1, Ordering::Relaxed);
    }

    /// A task was cancelled.
    pub fn inc_tasks_cancelled(&self) {
        self.inner.tasks_cancelled.fetch_add(1, Ordering::Relaxed);
    }

    /// Number of duplicate calls that joined a leader.
    pub fn singleflight_hits(&self) -> u64 {
        self.inner.singleflight_hits.load(Ordering::Relaxed)
    }

    /// Number of leader executions.
    pub fn singleflight_misses(&self) -> u64 {
        self.inner.singleflight_misses.load(Ordering::Relaxed)
    }

    /// Number of executed commands.
    pub fn commands_executed(&self) -> u64 {
        self.inner.commands_executed.load(Ordering::Relaxed)
    }

    /// Number of LLM acquires that had to wait.
    pub fn llm_queue_waits(&self) -> u64 {
        self.inner.llm_queue_waits.load(Ordering::Relaxed)
    }

    /// Number of completed tasks.
    pub fn tasks_completed(&self) -> u64 {
        self.inner.tasks_completed.load(Ordering::Relaxed)
    }

    /// Number of failed tasks.
    pub fn tasks_failed(&self) -> u64 {
        self.inner.tasks_failed.load(Ordering::Relaxed)
    }

    /// Number of cancelled tasks.
    pub fn tasks_cancelled(&self) -> u64 {
        self.inner.tasks_cancelled.load(Ordering::Relaxed)
    }
}

/// Everything `GET /metrics` reports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricsSnapshot {
    /// Tasks that are neither completed nor failed.
    pub active_tasks: usize,
    /// Tasks in `SuspendedLlm` or `SuspendedTool`.
    pub suspended_tasks: usize,
    /// Tasks still waiting for admission.
    pub queued_tasks: usize,
    /// CPU slots in use.
    pub cpu_slots_used: usize,
    /// CPU slots configured.
    pub cpu_slots_total: usize,
    /// I/O slots in use.
    pub io_slots_used: usize,
    /// I/O slots configured.
    pub io_slots_total: usize,
    /// LLM streams in use across all providers.
    pub llm_streams_used: usize,
    /// LLM streams configured across all providers.
    pub llm_streams_total: usize,
    /// Tasks queued for an LLM stream.
    pub llm_queue_waiters: usize,
    /// Per provider quota detail.
    pub llm_providers: BTreeMap<String, LlmProviderSnapshot>,
    /// Duplicate calls that joined an in-flight leader.
    pub singleflight_hits: u64,
    /// Leader executions.
    pub singleflight_misses: u64,
    /// Commands actually executed.
    pub commands_executed: u64,
    /// LLM acquires that had to queue.
    pub llm_queue_waits: u64,
    /// Completed tasks.
    pub tasks_completed: u64,
    /// Failed tasks.
    pub tasks_failed: u64,
    /// Cancelled tasks.
    pub tasks_cancelled: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_increment_and_are_shared() {
        let metrics = Metrics::new();
        let clone = metrics.clone();
        metrics.inc_singleflight_hit();
        clone.inc_singleflight_hit();
        clone.inc_singleflight_miss();
        clone.inc_commands_executed();
        clone.inc_llm_queue_wait();
        clone.inc_tasks_completed();
        clone.inc_tasks_failed();
        clone.inc_tasks_cancelled();
        assert_eq!(metrics.singleflight_hits(), 2);
        assert_eq!(metrics.singleflight_misses(), 1);
        assert_eq!(metrics.commands_executed(), 1);
        assert_eq!(metrics.llm_queue_waits(), 1);
        assert_eq!(metrics.tasks_completed(), 1);
        assert_eq!(metrics.tasks_failed(), 1);
        assert_eq!(metrics.tasks_cancelled(), 1);
    }
}
