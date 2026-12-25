use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{watch, Notify};
use tokio::task::JoinHandle;

use crate::error::{HocketError, Result};
use crate::exec::{append_command_output, CommandExecutor, CommandPolicy, CommandResult};
use crate::ledger::{Lease, LedgerConfig, ResourceLedger};
use crate::llm::LlmClient;
use crate::lock;
use crate::metrics::{Metrics, MetricsSnapshot};
use crate::model::{LeaseSummary, Task, TaskId, TaskSpec, TaskState};
use crate::singleflight::{self, Singleflight};
use crate::state::TaskStore;
use crate::worktree::WorktreeBackend;

/// Scheduler sizing and paths.
#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    /// CPU slots shared by all tasks.
    pub cpu_slots: usize,
    /// I/O slots shared by all tasks.
    pub io_slots: usize,
    /// Maximum concurrent LLM streams per provider.
    pub llm_streams: HashMap<String, usize>,
    /// Directory that holds one worktree per task.
    pub worktrees_root: PathBuf,
    /// Directory that holds one output directory per task.
    pub outputs_root: PathBuf,
    /// Per command timeout.
    pub command_timeout: Duration,
    /// Timeout for one LLM `complete` call.
    ///
    /// The simulated model latency (`llm_wait_ms`) is owned by the scheduler
    /// and is not part of this window. A call that outlives the timeout is
    /// cancelled, the task fails with [`HocketError::LlmTimeout`] and its
    /// stream lease is released, so a hung client cannot hold a stream
    /// forever. Must be greater than zero.
    pub llm_timeout: Duration,
}

impl SchedulerConfig {
    /// Defaults: 4 CPU slots, 2 I/O slots, 2 mock streams, 120s command
    /// timeout and a 300s LLM call timeout.
    pub fn new(worktrees_root: impl Into<PathBuf>, outputs_root: impl Into<PathBuf>) -> Self {
        Self {
            cpu_slots: 4,
            io_slots: 2,
            llm_streams: HashMap::from([("mock".to_string(), 2usize)]),
            worktrees_root: worktrees_root.into(),
            outputs_root: outputs_root.into(),
            command_timeout: Duration::from_secs(120),
            llm_timeout: Duration::from_secs(300),
        }
    }
}

/// Every OS side effect the scheduler needs, injected.
#[derive(Clone)]
pub struct Backends {
    /// Worktree lifecycle.
    pub worktree: Arc<dyn WorktreeBackend>,
    /// Command execution.
    pub executor: Arc<dyn CommandExecutor>,
    /// Model client.
    pub llm: Arc<dyn LlmClient>,
    /// Command policy, applied before execution.
    pub policy: Arc<dyn CommandPolicy>,
}

struct SchedulerInner {
    config: SchedulerConfig,
    ledger: ResourceLedger,
    store: TaskStore,
    metrics: Metrics,
    singleflight: Singleflight<CommandResult>,
    backends: Backends,
    pending: Mutex<VecDeque<TaskId>>,
    submit_notify: Notify,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    handles: Mutex<HashMap<TaskId, JoinHandle<()>>>,
    admission: Mutex<Option<JoinHandle<()>>>,
}

/// Owns admission, the task state machine and every lease transition.
///
/// A submitted task is stored as Admitted and queued. The admission loop hands
/// out a CPU and an I/O slot in FIFO order and spawns the task future. When the
/// task waits on an LLM it moves to SuspendedLlm, drops both compute leases and
/// takes an LLM stream lease instead; the freed slots are immediately usable by
/// another task.
#[derive(Clone)]
pub struct TaskScheduler {
    inner: Arc<SchedulerInner>,
}

impl TaskScheduler {
    /// Build a scheduler without starting the admission loop.
    pub fn new(config: SchedulerConfig, backends: Backends) -> Self {
        let metrics = Metrics::new();
        let ledger = ResourceLedger::new(
            LedgerConfig {
                cpu_slots_total: config.cpu_slots,
                io_slots_total: config.io_slots,
                llm_streams: config.llm_streams.clone(),
            },
            metrics.clone(),
        );
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        Self {
            inner: Arc::new(SchedulerInner {
                singleflight: Singleflight::new(metrics.clone()),
                config,
                ledger,
                store: TaskStore::new(),
                metrics,
                backends,
                pending: Mutex::new(VecDeque::new()),
                submit_notify: Notify::new(),
                shutdown_tx,
                shutdown_rx,
                handles: Mutex::new(HashMap::new()),
                admission: Mutex::new(None),
            }),
        }
    }

    /// Build a scheduler and start its admission loop.
    ///
    /// Must be called from inside a Tokio runtime.
    pub fn start(config: SchedulerConfig, backends: Backends) -> Self {
        let scheduler = Self::new(config, backends);
        scheduler.spawn_admission();
        scheduler
    }

    /// Start the admission loop if it is not running yet.
    pub fn spawn_admission(&self) {
        let mut admission = lock(&self.inner.admission);
        if admission
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return;
        }
        let handle = tokio::spawn(self.clone().admission_loop());
        *admission = Some(handle);
    }

    /// Queue a task and return its id. Never blocks on capacity.
    ///
    /// The spec is validated synchronously: an unknown provider, an empty
    /// repo path or a blank/option-like base_ref is rejected here instead of
    /// failing later during admission.
    pub fn submit(&self, spec: TaskSpec) -> Result<TaskId> {
        self.check_admission(&spec)?;
        let id = uuid::Uuid::new_v4().to_string();
        self.inner.store.insert(Task::new(id.clone(), spec));
        lock(&self.inner.pending).push_back(id.clone());
        self.inner.submit_notify.notify_one();
        tracing::info!(task = %id, "task submitted");
        Ok(id)
    }

    /// Snapshot of one task.
    pub fn task(&self, id: &str) -> Option<Task> {
        self.inner.store.get(id)
    }

    /// Snapshot of every task.
    pub fn tasks(&self) -> Vec<Task> {
        self.inner.store.list()
    }

    /// The task store.
    pub fn store(&self) -> &TaskStore {
        &self.inner.store
    }

    /// The resource ledger.
    pub fn ledger(&self) -> &ResourceLedger {
        &self.inner.ledger
    }

    /// The metric counters.
    pub fn metrics(&self) -> &Metrics {
        &self.inner.metrics
    }

    /// The scheduler configuration.
    pub fn config(&self) -> &SchedulerConfig {
        &self.inner.config
    }

    /// Everything GET /metrics reports.
    pub fn metrics_snapshot(&self) -> MetricsSnapshot {
        let counts = self.inner.store.counts();
        let ledger = self.inner.ledger.snapshot();
        MetricsSnapshot {
            active_tasks: counts.active,
            suspended_tasks: counts.suspended,
            queued_tasks: counts.queued,
            cpu_slots_used: ledger.cpu_slots_used,
            cpu_slots_total: ledger.cpu_slots_total,
            io_slots_used: ledger.io_slots_used,
            io_slots_total: ledger.io_slots_total,
            llm_streams_used: ledger.llm_streams_used,
            llm_streams_total: ledger.llm_streams_total,
            llm_queue_waiters: ledger.llm_queue_waiters,
            llm_providers: ledger.llm_providers,
            singleflight_hits: self.inner.metrics.singleflight_hits(),
            singleflight_misses: self.inner.metrics.singleflight_misses(),
            commands_executed: self.inner.metrics.commands_executed(),
            llm_queue_waits: self.inner.metrics.llm_queue_waits(),
            tasks_completed: self.inner.metrics.tasks_completed(),
            tasks_failed: self.inner.metrics.tasks_failed(),
            tasks_cancelled: self.inner.metrics.tasks_cancelled(),
        }
    }

    /// Poll until the task reaches the given state.
    pub async fn wait_for_state(
        &self,
        id: &str,
        state: TaskState,
        timeout: Duration,
    ) -> Result<Task> {
        self.inner.store.wait_for_state(id, state, timeout).await
    }

    /// Release a task that waits in SuspendedTool.
    ///
    /// Reserved for a later phase: no MVP pipeline step enters SuspendedTool, so
    /// this only validates the state and rejects everything else.
    pub fn resume(&self, id: &str) -> Result<()> {
        let task = self
            .inner
            .store
            .get(id)
            .ok_or_else(|| HocketError::UnknownTask(id.to_string()))?;
        if task.state != TaskState::SuspendedTool {
            return Err(HocketError::Conflict {
                task: id.to_string(),
                state: task.state,
                expected: TaskState::SuspendedTool,
            });
        }
        tracing::info!(task = id, "resume requested for a suspended tool task");
        Ok(())
    }

    /// Cancel an admitted or in-flight task.
    ///
    /// Pending tasks are removed from the admission queue. In-flight tasks are
    /// aborted and awaited so their leases are released before this returns.
    /// The worktree is removed unless the spec asked to keep it; the output
    /// directory is retained for post-mortem.
    pub async fn cancel(&self, id: &str) -> Result<Task> {
        let task = self
            .inner
            .store
            .get(id)
            .ok_or_else(|| HocketError::UnknownTask(id.to_string()))?;
        if task.state.is_terminal() {
            return Err(HocketError::NotCancellable {
                task: id.to_string(),
                state: task.state,
            });
        }
        {
            let mut pending = lock(&self.inner.pending);
            pending.retain(|queued| queued != id);
        }
        // Abort first: dropping the task future releases every lease it holds,
        // so the terminal snapshot below never claims a lease that is still
        // taken.
        let handle = lock(&self.inner.handles).remove(id);
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await;
        }
        self.inner
            .store
            .update_with(id, |task| {
                task.state = task.state.transition(TaskState::Cancelled)?;
                task.leases = LeaseSummary::default();
                Ok(())
            })
            .map_err(|_| {
                let state = self
                    .inner
                    .store
                    .get(id)
                    .map(|current| current.state)
                    .unwrap_or(task.state);
                HocketError::NotCancellable {
                    task: id.to_string(),
                    state,
                }
            })?;
        if let Err(err) = self.finish(id, &task.spec).await {
            tracing::warn!(task = id, error = %err, "cancelled task cleanup failed");
        }
        self.inner.metrics.inc_tasks_cancelled();
        tracing::info!(task = id, "task cancelled");
        self.inner
            .store
            .get(id)
            .ok_or_else(|| HocketError::UnknownTask(id.to_string()))
    }

    /// Stop admission and abort every in-flight task, releasing all leases.
    pub async fn shutdown(&self) {
        let _ = self.inner.shutdown_tx.send(true);
        self.inner.submit_notify.notify_waiters();
        if let Some(handle) = lock(&self.inner.admission).take() {
            handle.abort();
        }
        let handles: Vec<(TaskId, JoinHandle<()>)> = {
            let mut guard = lock(&self.inner.handles);
            guard.drain().collect()
        };
        for (id, handle) in handles {
            handle.abort();
            let _ = handle.await;
            // The future is gone and so are its leases: mirror that instead of
            // leaving a snapshot that claims slots nobody holds.
            let _ = self.inner.store.update(&id, |task| {
                task.leases = LeaseSummary::default();
            });
        }
    }

    fn is_shutdown(&self) -> bool {
        *self.inner.shutdown_rx.borrow()
    }

    async fn admission_loop(self) {
        loop {
            if self.is_shutdown() {
                return;
            }
            let next = { lock(&self.inner.pending).pop_front() };
            let Some(id) = next else {
                let mut shutdown = self.inner.shutdown_rx.clone();
                tokio::select! {
                    _ = self.inner.submit_notify.notified() => continue,
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() {
                            return;
                        }
                        continue;
                    }
                }
            };

            let Some(task) = self.inner.store.get(&id) else {
                continue;
            };
            if task.state != TaskState::Admitted {
                // Cancelled while it was queued or between pop and admission.
                continue;
            }
            if let Err(err) = self.check_admission(&task.spec) {
                self.fail_task(&id, &err.to_string());
                continue;
            }

            let leases: Option<(Lease, Lease)> = loop {
                let still_admitted = self
                    .inner
                    .store
                    .get(&id)
                    .is_some_and(|current| current.state == TaskState::Admitted);
                if !still_admitted {
                    break None;
                }
                if let Some(pair) = self.inner.ledger.try_acquire_compute() {
                    break Some(pair);
                }
                if self.is_shutdown() {
                    return;
                }
                let mut shutdown = self.inner.shutdown_rx.clone();
                tokio::select! {
                    _ = self.inner.ledger.wait_for_capacity() => {}
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() {
                            return;
                        }
                    }
                }
            };
            let Some((cpu, io)) = leases else {
                continue;
            };

            let handle = tokio::spawn(self.clone().run_task(id.clone(), cpu, io));
            let mut handles = lock(&self.inner.handles);
            handles.retain(|_, handle| !handle.is_finished());
            handles.insert(id, handle);
        }
    }

    fn check_admission(&self, spec: &TaskSpec) -> Result<()> {
        spec.validate()?;
        if spec.llm_wait_ms > 0 && !self.inner.ledger.llm().is_configured(&spec.llm_provider) {
            return Err(HocketError::UnknownProvider(spec.llm_provider.clone()));
        }
        Ok(())
    }

    async fn run_task(self, id: TaskId, cpu: Lease, io: Lease) {
        let mut leases = TaskLeases {
            cpu: Some(cpu),
            io: Some(io),
            llm: None,
        };
        let outcome = match self.execute(&id, &mut leases).await {
            Ok(spec) => self.finish(&id, &spec).await,
            Err(err) => Err(err),
        };
        // Every lease is gone before the terminal snapshot is published, so the
        // state and the lease summary can never disagree.
        leases.release_all();

        let cancelled = self
            .inner
            .store
            .get(&id)
            .is_some_and(|task| task.state == TaskState::Cancelled);
        if cancelled {
            self.record_leases(&id, &leases);
        } else {
            match outcome {
                Ok(()) => match self.commit_state(&id, TaskState::Completed, &leases) {
                    Ok(()) => {
                        self.inner.metrics.inc_tasks_completed();
                        tracing::info!(task = %id, "task completed");
                    }
                    Err(err) => self.fail_task_with_leases(&id, &err.to_string(), &leases),
                },
                Err(err) => self.fail_task_with_leases(&id, &err.to_string(), &leases),
            }
        }
        lock(&self.inner.handles).remove(&id);
    }

    /// Provision, run every command and take the optional LLM step.
    async fn execute(&self, id: &str, leases: &mut TaskLeases) -> Result<TaskSpec> {
        let spec = self
            .inner
            .store
            .get(id)
            .ok_or_else(|| HocketError::UnknownTask(id.to_string()))?
            .spec;

        // Publish the first state change together with the granted compute
        // leases, so no reader sees Provisioning without its slots.
        self.commit_state(id, TaskState::Provisioning, leases)?;
        let worktree = self.create_worktree(&spec, id).await?;
        let output_dir = self.inner.config.outputs_root.join(id);
        tokio::fs::create_dir_all(&output_dir).await?;
        self.inner.store.update(id, |task| {
            task.worktree_path = Some(worktree.clone());
            task.output_dir = Some(output_dir.clone());
        })?;
        self.inner.store.transition(id, TaskState::Running)?;

        for command in &spec.commands {
            self.run_command(id, command, &worktree, &output_dir)
                .await?;
        }

        if spec.llm_wait_ms > 0 {
            self.llm_step(id, &spec, &output_dir, leases).await?;
        }
        Ok(spec)
    }

    /// Remove the worktree unless the task asked to keep it.
    ///
    /// Runs while the task still holds its compute leases, so a slow removal is
    /// visible as a Running task that occupies its slots.
    async fn finish(&self, id: &str, spec: &TaskSpec) -> Result<()> {
        if spec.keep_worktree {
            return Ok(());
        }
        let Some(task) = self.inner.store.get(id) else {
            return Ok(());
        };
        if let Some(path) = task.worktree_path {
            self.remove_worktree(&path).await?;
        }
        Ok(())
    }

    async fn run_command(
        &self,
        id: &str,
        command: &str,
        worktree: &Path,
        output_dir: &Path,
    ) -> Result<()> {
        self.inner.backends.policy.check(command)?;
        // The state hash only separates two in-flight calls that could join
        // each other, and a join needs the same workspace path. A worktree
        // named after this task's id cannot be handed to a second task, so
        // nothing can join it and the git spawns behind the hash would be
        // pure latency. A shared workspace keeps paying for the hash.
        let state_hash = if owns_worktree(worktree, id) {
            None
        } else {
            singleflight::worktree_state_hash(worktree).await
        };
        let key = singleflight::command_key(command, worktree, state_hash.as_deref());

        let executor = self.inner.backends.executor.clone();
        let metrics = self.inner.metrics.clone();
        let worktree_owned = worktree.to_path_buf();
        let output_owned = output_dir.to_path_buf();
        let command_owned = command.to_string();
        let timeout = self.inner.config.command_timeout;

        let (shared, was_leader) = self
            .inner
            .singleflight
            .do_or_join(key, move || async move {
                metrics.inc_commands_executed();
                executor
                    .run(&worktree_owned, &command_owned, &output_owned, timeout)
                    .await
            })
            .await;
        let result = shared.map_err(HocketError::Shared)?;

        if !was_leader {
            // The leader persisted its own copy; persist the shared result here.
            append_command_output(output_dir, &result)?;
        }
        if result.timed_out {
            return Err(HocketError::Timeout(
                u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            ));
        }
        if result.exit_code != Some(0) {
            return Err(HocketError::Command(format!(
                "command {command} exited with {:?}",
                result.exit_code
            )));
        }
        Ok(())
    }

    /// The core invariant: suspend, drop compute leases, hold an LLM stream
    /// lease across the wait and the call, release it before any file I/O, then
    /// re-acquire compute and resume.
    ///
    /// Each state change is published together with the lease summary, so no
    /// snapshot shows a state that disagrees with the leases the task holds.
    async fn llm_step(
        &self,
        id: &str,
        spec: &TaskSpec,
        output_dir: &Path,
        leases: &mut TaskLeases,
    ) -> Result<()> {
        // Suspend and hand the compute slots back in one snapshot.
        leases.release_compute();
        self.commit_state(id, TaskState::SuspendedLlm, leases)?;

        let lease = self.inner.ledger.acquire_llm(&spec.llm_provider).await?;
        leases.llm = Some(lease);
        self.record_leases(id, leases);

        // The scheduler owns the simulated model latency: every client is
        // called after the wait, so the wait and the call cannot drift apart.
        tokio::time::sleep(Duration::from_millis(spec.llm_wait_ms)).await;

        let prompt = build_prompt(id, spec);
        let timeout = self.inner.config.llm_timeout;
        let complete = self
            .inner
            .backends
            .llm
            .complete(&spec.llm_provider, &prompt);
        let text = match tokio::time::timeout(timeout, complete).await {
            Ok(result) => result?,
            Err(_) => {
                // Dropping the call future cancels it; run_task then releases
                // the stream lease and fails the task.
                let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
                tracing::warn!(
                    task = id,
                    provider = %spec.llm_provider,
                    timeout_ms,
                    "llm call timed out"
                );
                return Err(HocketError::LlmTimeout(timeout_ms));
            }
        };

        // Free the stream before touching the filesystem: no lease at all is
        // held while llm.txt is written.
        leases.llm = None;
        self.record_leases(id, leases);
        tokio::fs::write(output_dir.join("llm.txt"), &text).await?;

        let (cpu, io) = self.inner.ledger.acquire_compute().await;
        leases.cpu = Some(cpu);
        leases.io = Some(io);
        self.commit_state(id, TaskState::Running, leases)?;
        Ok(())
    }

    async fn create_worktree(&self, spec: &TaskSpec, id: &str) -> Result<PathBuf> {
        let backend = self.inner.backends.worktree.clone();
        let repo = spec.repo.clone();
        let base_ref = spec.base_ref.clone();
        let task_id = id.to_string();
        tokio::task::spawn_blocking(move || backend.create(&repo, &base_ref, &task_id))
            .await
            .map_err(|err| HocketError::Worktree(format!("worktree task failed: {err}")))?
    }

    async fn remove_worktree(&self, path: &Path) -> Result<()> {
        let backend = self.inner.backends.worktree.clone();
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || backend.remove(&path))
            .await
            .map_err(|err| HocketError::Worktree(format!("worktree task failed: {err}")))?
    }

    fn fail_task(&self, id: &str, error: &str) {
        self.fail_with(id, error, LeaseSummary::default());
    }

    /// Fail a task and mirror the leases it just released in the same snapshot.
    fn fail_task_with_leases(&self, id: &str, error: &str, leases: &TaskLeases) {
        self.fail_with(id, error, leases.summary());
    }

    fn fail_with(&self, id: &str, error: &str, summary: LeaseSummary) {
        let _ = self.inner.store.update_with(id, |task| {
            task.error = Some(error.to_string());
            if !task.state.is_terminal() {
                task.state = TaskState::Failed;
            }
            task.leases = summary;
            Ok(())
        });
        self.inner.metrics.inc_tasks_failed();
        tracing::warn!(task = id, error, "task failed");
    }

    /// Publish a validated state transition and the lease summary in one
    /// snapshot, so a reader can never observe a state that disagrees with the
    /// leases the task holds.
    fn commit_state(&self, id: &str, next: TaskState, leases: &TaskLeases) -> Result<()> {
        let summary = leases.summary();
        self.inner.store.update_with(id, |task| {
            task.state = task.state.transition(next)?;
            task.leases = summary;
            Ok(())
        })
    }

    fn record_leases(&self, id: &str, leases: &TaskLeases) {
        let summary = leases.summary();
        let _ = self.inner.store.update(id, |task| task.leases = summary);
    }
}

struct TaskLeases {
    cpu: Option<Lease>,
    io: Option<Lease>,
    llm: Option<Lease>,
}

impl TaskLeases {
    /// The leases this task currently holds, as mirrored into the task record.
    fn summary(&self) -> LeaseSummary {
        LeaseSummary {
            cpu: self.cpu.is_some(),
            io: self.io.is_some(),
            llm_streams: self
                .llm
                .as_ref()
                .and_then(|lease| lease.provider().map(str::to_string))
                .into_iter()
                .collect(),
        }
    }

    fn release_compute(&mut self) {
        self.cpu = None;
        self.io = None;
    }

    fn release_all(&mut self) {
        self.cpu = None;
        self.io = None;
        self.llm = None;
    }
}

/// Deterministic prompt for the LLM step. TaskSpec has no prompt field, so the
/// scheduler synthesizes one from the task id and its commands.
fn build_prompt(id: &str, spec: &TaskSpec) -> String {
    let commands = if spec.commands.is_empty() {
        "(no commands)".to_string()
    } else {
        spec.commands.join(" && ")
    };
    format!("hocket task {id}: summarize the result of running: {commands}")
}

/// Whether the worktree path belongs to this task alone. Task ids are
/// UUIDs, so a directory named after the id is never handed to a second
/// task; any other path may be shared and needs the full singleflight key.
fn owns_worktree(worktree: &Path, id: &str) -> bool {
    worktree
        .file_name()
        .is_some_and(|name| name.to_str() == Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{AllowAllPolicy, TokioCommandExecutor};
    use crate::isolation::NoopBackend;
    use crate::llm::MockLlmClient;
    use crate::worktree::PlainWorktreeBackend;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn harness(cpu: usize, io: usize) -> (TaskScheduler, tempfile::TempDir) {
        harness_with(
            cpu,
            io,
            Arc::new(MockLlmClient::new()),
            Duration::from_secs(30),
        )
    }

    fn harness_with(
        cpu: usize,
        io: usize,
        llm: Arc<dyn LlmClient>,
        llm_timeout: Duration,
    ) -> (TaskScheduler, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = SchedulerConfig {
            cpu_slots: cpu,
            io_slots: io,
            llm_streams: HashMap::from([("mock".to_string(), 2usize)]),
            worktrees_root: dir.path().join("worktrees"),
            outputs_root: dir.path().join("outputs"),
            command_timeout: Duration::from_secs(30),
            llm_timeout,
        };
        let backends = Backends {
            worktree: Arc::new(PlainWorktreeBackend::new(&config.worktrees_root).expect("backend")),
            executor: Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
            llm,
            policy: Arc::new(AllowAllPolicy),
        };
        (TaskScheduler::start(config, backends), dir)
    }

    fn spec(commands: &[&str], llm_wait_ms: u64) -> TaskSpec {
        TaskSpec {
            repo: PathBuf::from("/unused"),
            base_ref: "HEAD".to_string(),
            commands: commands.iter().map(|c| c.to_string()).collect(),
            llm_provider: "mock".to_string(),
            llm_wait_ms,
            keep_worktree: false,
        }
    }

    #[test]
    fn owns_worktree_only_for_task_named_paths() {
        let id = "0f0c2b1a-0000-4000-8000-000000000000";
        assert!(owns_worktree(&Path::new("/wt").join(id), id));
        assert!(!owns_worktree(Path::new("/wt/shared"), id));
        assert!(!owns_worktree(Path::new("/"), id));
    }

    #[tokio::test]
    async fn separate_worktrees_never_join() {
        let (scheduler, _dir) = harness(2, 2);
        let first = scheduler.submit(spec(&["echo same"], 0)).expect("submit");
        let second = scheduler.submit(spec(&["echo same"], 0)).expect("submit");
        for id in [&first, &second] {
            scheduler
                .wait_for_state(id, TaskState::Completed, Duration::from_secs(20))
                .await
                .expect("completed");
        }
        let snapshot = scheduler.metrics_snapshot();
        assert_eq!(snapshot.commands_executed, 2, "both commands ran");
        assert_eq!(snapshot.singleflight_misses, 2);
        assert_eq!(snapshot.singleflight_hits, 0, "own worktrees cannot join");
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn task_without_llm_runs_to_completion() {
        let (scheduler, _dir) = harness(2, 2);
        let id = scheduler
            .submit(spec(&["echo one", "echo two"], 0))
            .expect("submit");
        let task = scheduler
            .wait_for_state(&id, TaskState::Completed, Duration::from_secs(20))
            .await
            .expect("completed");
        assert!(task.worktree_path.is_some());
        assert!(task.output_dir.is_some());
        let output_dir = task.output_dir.expect("output dir");
        let stdout = std::fs::read_to_string(output_dir.join("stdout.log")).expect("stdout.log");
        assert!(stdout.contains("one"));
        assert!(stdout.contains("two"));
        assert_eq!(scheduler.ledger().cpu_used(), 0, "leases released");
        assert_eq!(scheduler.metrics_snapshot().tasks_completed, 1);
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn failing_command_fails_the_task_and_frees_leases() {
        let (scheduler, _dir) = harness(2, 2);
        let id = scheduler.submit(spec(&["exit 7"], 0)).expect("submit");
        let task = scheduler
            .wait_for_state(&id, TaskState::Failed, Duration::from_secs(20))
            .await
            .expect("failed");
        assert!(task.error.as_deref().unwrap_or_default().contains("7"));
        assert_eq!(scheduler.ledger().cpu_used(), 0);
        assert_eq!(scheduler.ledger().io_used(), 0);
        assert_eq!(scheduler.metrics_snapshot().tasks_failed, 1);
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn unknown_provider_is_rejected_at_submit() {
        let (scheduler, _dir) = harness(2, 2);
        let mut bad = spec(&[], 50);
        bad.llm_provider = "nope".to_string();
        let err = scheduler.submit(bad).expect_err("unknown provider");
        assert!(matches!(err, HocketError::UnknownProvider(_)));
        assert!(err.to_string().contains("nope"));
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn llm_step_writes_response_and_suspends() {
        let (scheduler, _dir) = harness(2, 2);
        let id = scheduler.submit(spec(&["echo hi"], 20)).expect("submit");
        let task = scheduler
            .wait_for_state(&id, TaskState::Completed, Duration::from_secs(20))
            .await
            .expect("completed");
        let output_dir = task.output_dir.expect("output dir");
        let text = std::fs::read_to_string(output_dir.join("llm.txt")).expect("llm.txt");
        assert!(text.contains("provider=mock"));
        assert_eq!(scheduler.ledger().llm().used("mock"), 0);
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn hanging_llm_client_times_out_and_frees_the_stream() {
        let llm = Arc::new(HangingLlm::default());
        let (scheduler, _dir) = harness_with(2, 2, llm.clone(), Duration::from_millis(150));
        let id = scheduler.submit(spec(&[], 1)).expect("submit");
        let task = scheduler
            .wait_for_state(&id, TaskState::Failed, Duration::from_secs(20))
            .await
            .expect("failed");
        assert!(
            task.error
                .as_deref()
                .unwrap_or_default()
                .contains("llm call timed out"),
            "error: {:?}",
            task.error
        );
        assert_eq!(task.leases, LeaseSummary::default(), "no lease survives");
        assert_eq!(llm.entered.load(Ordering::SeqCst), 1, "the call was made");
        assert_eq!(scheduler.ledger().llm().used("mock"), 0, "stream freed");
        assert_eq!(scheduler.ledger().cpu_used(), 0);
        assert_eq!(scheduler.ledger().io_used(), 0);
        assert!(
            scheduler
                .ledger()
                .llm()
                .try_acquire("mock")
                .expect("known provider")
                .is_some(),
            "the freed stream is reusable"
        );
        assert_eq!(scheduler.metrics_snapshot().tasks_failed, 1);
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn llm_client_error_frees_every_lease() {
        let (scheduler, _dir) = harness_with(2, 2, Arc::new(FailingLlm), Duration::from_secs(30));
        let id = scheduler.submit(spec(&["echo hi"], 1)).expect("submit");
        let task = scheduler
            .wait_for_state(&id, TaskState::Failed, Duration::from_secs(20))
            .await
            .expect("failed");
        assert!(task
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("mock is down"));
        assert_eq!(task.leases, LeaseSummary::default());
        assert_eq!(scheduler.ledger().llm().used("mock"), 0);
        assert_eq!(scheduler.ledger().cpu_used(), 0);
        assert_eq!(scheduler.ledger().io_used(), 0);
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn admission_queues_when_slots_are_exhausted() {
        let (scheduler, _dir) = harness(1, 1);
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let executor = Arc::new(GatedExecutor {
            gate: gate.clone(),
            runs: Arc::new(AtomicUsize::new(0)),
        });
        let backends = Backends {
            worktree: Arc::new(
                PlainWorktreeBackend::new(scheduler.config().worktrees_root.clone())
                    .expect("backend"),
            ),
            executor,
            llm: Arc::new(MockLlmClient::new()),
            policy: Arc::new(AllowAllPolicy),
        };
        let scheduler = TaskScheduler::start(scheduler.config().clone(), backends);

        let first = scheduler.submit(spec(&["echo slow"], 0)).expect("submit");
        let second = scheduler.submit(spec(&["echo slow"], 0)).expect("submit");
        while scheduler.ledger().cpu_used() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(scheduler.ledger().cpu_used(), 1);
        assert_eq!(
            scheduler.task(&second).expect("task").state,
            TaskState::Admitted,
            "second task waits for admission"
        );
        assert_eq!(scheduler.metrics_snapshot().queued_tasks, 1);

        gate.add_permits(2);
        scheduler
            .wait_for_state(&first, TaskState::Completed, Duration::from_secs(20))
            .await
            .expect("first completes");
        scheduler
            .wait_for_state(&second, TaskState::Completed, Duration::from_secs(20))
            .await
            .expect("second completes");
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn cancel_admitted_task_marks_cancelled() {
        let (scheduler, _dir) = harness(0, 0);
        let id = scheduler.submit(spec(&[], 0)).expect("submit");
        let task = scheduler.cancel(&id).await.expect("cancel");
        assert_eq!(task.state, TaskState::Cancelled);
        assert!(!task.leases.cpu);
        assert!(!task.leases.io);
        assert!(task.leases.llm_streams.is_empty());
        assert_eq!(scheduler.metrics_snapshot().tasks_cancelled, 1);
        assert!(matches!(
            scheduler.cancel(&id).await,
            Err(HocketError::NotCancellable { .. })
        ));
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn cancel_suspended_task_releases_llm_lease() {
        let (scheduler, _dir) = harness(1, 1);
        let id = scheduler.submit(spec(&[], 10_000)).expect("submit");
        scheduler
            .wait_for_state(&id, TaskState::SuspendedLlm, Duration::from_secs(20))
            .await
            .expect("suspended");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while scheduler.ledger().llm().used("mock") == 0 {
            assert!(std::time::Instant::now() < deadline, "llm lease never held");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let task = scheduler.cancel(&id).await.expect("cancel");
        assert_eq!(task.state, TaskState::Cancelled);
        assert_eq!(scheduler.ledger().llm().used("mock"), 0);
        assert_eq!(scheduler.ledger().cpu_used(), 0);
        assert_eq!(scheduler.ledger().io_used(), 0);
        assert_eq!(scheduler.metrics_snapshot().tasks_cancelled, 1);
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn resume_rejects_everything_but_suspended_tool() {
        let (scheduler, _dir) = harness(1, 1);
        let id = scheduler.submit(spec(&[], 0)).expect("submit");
        scheduler
            .wait_for_state(&id, TaskState::Completed, Duration::from_secs(20))
            .await
            .expect("completed");
        assert!(matches!(
            scheduler.resume(&id),
            Err(HocketError::Conflict { .. })
        ));
        assert!(matches!(
            scheduler.resume("missing"),
            Err(HocketError::UnknownTask(_))
        ));

        let suspended = Task::new("suspended-tool".into(), spec(&[], 0));
        scheduler.store().insert(suspended);
        scheduler
            .store()
            .transition("suspended-tool", TaskState::Provisioning)
            .expect("provisioning");
        scheduler
            .store()
            .transition("suspended-tool", TaskState::Running)
            .expect("running");
        scheduler
            .store()
            .transition("suspended-tool", TaskState::SuspendedTool)
            .expect("suspended tool");
        scheduler
            .resume("suspended-tool")
            .expect("resume validation");
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_releases_leases() {
        let (scheduler, _dir) = harness(1, 1);
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let backends = Backends {
            worktree: Arc::new(
                PlainWorktreeBackend::new(scheduler.config().worktrees_root.clone())
                    .expect("backend"),
            ),
            executor: Arc::new(GatedExecutor {
                gate: gate.clone(),
                runs: Arc::new(AtomicUsize::new(0)),
            }),
            llm: Arc::new(MockLlmClient::new()),
            policy: Arc::new(AllowAllPolicy),
        };
        let scheduler = TaskScheduler::start(scheduler.config().clone(), backends);
        let id = scheduler
            .submit(spec(&["echo blocked"], 0))
            .expect("submit");
        while scheduler.ledger().cpu_used() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        scheduler.shutdown().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(scheduler.ledger().cpu_used(), 0);
        assert_eq!(scheduler.ledger().io_used(), 0);
        let _ = id;
    }

    #[tokio::test]
    async fn scheduler_defaults_and_accessors_are_consistent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = SchedulerConfig::new(dir.path().join("worktrees"), dir.path().join("outputs"));
        assert_eq!(config.cpu_slots, 4);
        assert_eq!(config.io_slots, 2);
        assert_eq!(config.command_timeout, Duration::from_secs(120));
        assert_eq!(config.llm_timeout, Duration::from_secs(300));

        let backends = Backends {
            worktree: Arc::new(PlainWorktreeBackend::new(&config.worktrees_root).expect("backend")),
            executor: Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
            llm: Arc::new(MockLlmClient::new()),
            policy: Arc::new(AllowAllPolicy),
        };
        let scheduler = TaskScheduler::new(config, backends);
        assert!(scheduler.tasks().is_empty());
        assert_eq!(scheduler.store().len(), 0);
        assert_eq!(scheduler.metrics().commands_executed(), 0);
        scheduler.spawn_admission();
        scheduler.spawn_admission();
        assert_eq!(scheduler.config().cpu_slots, 4);
        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn policy_and_worktree_errors_fail_tasks_cleanly() {
        let (scheduler, _dir) = harness(1, 1);
        let mut backends = Backends {
            worktree: Arc::new(
                PlainWorktreeBackend::new(scheduler.config().worktrees_root.clone())
                    .expect("backend"),
            ),
            executor: Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
            llm: Arc::new(MockLlmClient::new()),
            policy: Arc::new(RejectPolicy),
        };
        let policy_scheduler = TaskScheduler::start(scheduler.config().clone(), backends.clone());
        let id = policy_scheduler
            .submit(spec(&["forbidden"], 0))
            .expect("submit");
        let task = policy_scheduler
            .wait_for_state(&id, TaskState::Failed, Duration::from_secs(5))
            .await
            .expect("policy failure");
        assert!(task
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("rejected"));
        policy_scheduler.shutdown().await;

        backends.worktree = Arc::new(FailingWorktree);
        backends.policy = Arc::new(AllowAllPolicy);
        let worktree_scheduler = TaskScheduler::start(scheduler.config().clone(), backends);
        let id = worktree_scheduler.submit(spec(&[], 0)).expect("submit");
        let task = worktree_scheduler
            .wait_for_state(&id, TaskState::Failed, Duration::from_secs(5))
            .await
            .expect("worktree failure");
        assert!(task
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("worktree"));
        worktree_scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn keep_worktree_skips_cleanup_and_cancel_logs_cleanup_failures() {
        let (scheduler, _dir) = harness(1, 1);
        let mut keep = spec(&[], 0);
        keep.keep_worktree = true;
        let id = scheduler.submit(keep).expect("submit");
        let completed = scheduler
            .wait_for_state(&id, TaskState::Completed, Duration::from_secs(5))
            .await
            .expect("completed");
        assert!(completed.worktree_path.expect("worktree").exists());
        scheduler.shutdown().await;

        let dir = tempfile::tempdir().expect("tempdir");
        let config = SchedulerConfig {
            cpu_slots: 1,
            io_slots: 1,
            llm_streams: HashMap::from([("mock".to_string(), 1usize)]),
            worktrees_root: dir.path().join("worktrees"),
            outputs_root: dir.path().join("outputs"),
            command_timeout: Duration::from_secs(30),
            llm_timeout: Duration::from_secs(30),
        };
        let started = Arc::new(tokio::sync::Notify::new());
        let cancel_scheduler = TaskScheduler::start(
            config.clone(),
            Backends {
                worktree: Arc::new(CreateThenRemoveFails::new(&config.worktrees_root)),
                executor: Arc::new(BlockedExecutor {
                    started: started.clone(),
                }),
                llm: Arc::new(MockLlmClient::new()),
                policy: Arc::new(AllowAllPolicy),
            },
        );
        let id = cancel_scheduler
            .submit(spec(&["blocked"], 0))
            .expect("submit");
        cancel_scheduler
            .wait_for_state(&id, TaskState::Running, Duration::from_secs(5))
            .await
            .expect("running");
        started.notified().await;
        let cancelled = cancel_scheduler.cancel(&id).await.expect("cancel");
        assert_eq!(cancelled.state, TaskState::Cancelled);
        cancel_scheduler.shutdown().await;
    }

    /// A client whose call never returns, so only a timeout can end it.
    #[derive(Default)]
    struct HangingLlm {
        entered: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl LlmClient for HangingLlm {
        async fn complete(&self, _provider: &str, _prompt: &str) -> Result<String> {
            self.entered.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<()>().await;
            Ok(String::new())
        }
    }

    /// A client that fails every call.
    struct FailingLlm;

    #[async_trait::async_trait]
    impl LlmClient for FailingLlm {
        async fn complete(&self, provider: &str, _prompt: &str) -> Result<String> {
            Err(HocketError::Llm(format!("{provider} is down")))
        }
    }

    struct GatedExecutor {
        gate: Arc<tokio::sync::Semaphore>,
        runs: Arc<AtomicUsize>,
    }

    struct RejectPolicy;

    impl CommandPolicy for RejectPolicy {
        fn check(&self, _command: &str) -> Result<()> {
            Err(HocketError::Policy("rejected".into()))
        }
    }

    struct FailingWorktree;

    impl WorktreeBackend for FailingWorktree {
        fn create(&self, _repo: &Path, _base_ref: &str, _task_id: &str) -> Result<PathBuf> {
            Err(HocketError::Worktree("cannot create worktree".into()))
        }

        fn remove(&self, _path: &Path) -> Result<()> {
            Err(HocketError::Worktree("cannot remove worktree".into()))
        }
    }

    struct CreateThenRemoveFails {
        root: PathBuf,
    }

    impl CreateThenRemoveFails {
        fn new(root: &Path) -> Self {
            std::fs::create_dir_all(root).expect("worktree root");
            Self {
                root: root.to_path_buf(),
            }
        }
    }

    impl WorktreeBackend for CreateThenRemoveFails {
        fn create(&self, _repo: &Path, _base_ref: &str, task_id: &str) -> Result<PathBuf> {
            let path = self.root.join(task_id);
            std::fs::create_dir_all(&path)?;
            Ok(path)
        }

        fn remove(&self, _path: &Path) -> Result<()> {
            Err(HocketError::Worktree("cleanup failed".into()))
        }
    }

    struct BlockedExecutor {
        started: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl CommandExecutor for BlockedExecutor {
        async fn run(
            &self,
            _worktree: &Path,
            _command: &str,
            _output_dir: &Path,
            _timeout: Duration,
        ) -> Result<CommandResult> {
            self.started.notify_one();
            std::future::pending::<()>().await;
            unreachable!()
        }
    }

    #[async_trait::async_trait]
    impl CommandExecutor for GatedExecutor {
        async fn run(
            &self,
            _worktree: &Path,
            command: &str,
            _output_dir: &Path,
            _timeout: Duration,
        ) -> Result<CommandResult> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            self.gate.acquire().await.expect("gate").forget();
            Ok(CommandResult {
                command: command.to_string(),
                exit_code: Some(0),
                timed_out: false,
                duration_ms: 0,
                stdout: String::new(),
                stderr: String::new(),
                output_truncated: false,
            })
        }
    }
}
