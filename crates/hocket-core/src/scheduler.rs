use std::collections::{HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use tokio::sync::{watch, Notify};
use tokio::task::JoinSet;
use tokio::time::Instant;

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
    /// Optional time budget from submission, including the admission queue.
    /// Expiry requests cancellation. Worktree operations still run to completion.
    pub task_timeout: Option<Duration>,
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
            task_timeout: None,
        }
    }

    /// Create missing roots and reject layouts where removing a checkout
    /// would also remove the task's outputs.
    ///
    /// This performs synchronous filesystem I/O. Async callers should run
    /// it on a blocking thread before starting the scheduler.
    pub fn prepare_roots(&self) -> Result<()> {
        // Each task gets one immediate child of each root with the same ID.
        let worktrees = prepare_root(&self.worktrees_root, "--worktrees-root")?;
        let outputs = prepare_root(&self.outputs_root, "--outputs-root")?;
        if worktrees == outputs {
            return Err(HocketError::Worktree(
                "--worktrees-root and --outputs-root resolve to the same directory. \
                 Choose separate directories so worktree cleanup preserves task outputs."
                    .into(),
            ));
        }
        Ok(())
    }
}

fn prepare_root(root: &Path, flag: &str) -> Result<impl Eq> {
    let failed = |err| HocketError::Worktree(format!("cannot prepare {flag} directory: {err}"));
    let metadata = match root.metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(root).map_err(failed)?;
            root.metadata()
        }
        result => result,
    }
    .map_err(failed)?;
    if !metadata.is_dir() {
        return Err(HocketError::Worktree(format!("{flag} must be a directory")));
    }

    #[cfg(unix)]
    {
        // metadata follows symlinks without requiring permission to list the root.
        use std::os::unix::fs::MetadataExt;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        same_file::Handle::from_path(root).map_err(failed)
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
    lifecycle: Mutex<Lifecycle>,
    wake_admission: Notify,
    stopped: watch::Sender<bool>,
}

// Submission, dispatch, cancellation and closing the queue share one lock.
// An accepted task is always either queued, registered here, or terminal.
#[derive(Default)]
struct Lifecycle {
    started: bool,
    closed: bool,
    pending: VecDeque<QueuedTask>,
    running: HashMap<TaskId, watch::Sender<bool>>,
}

struct QueuedTask {
    id: TaskId,
    deadline: Option<Instant>,
}

impl QueuedTask {
    fn expired(&self) -> bool {
        self.deadline.is_some_and(|at| Instant::now() >= at)
    }
}

async fn wait_for_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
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

/// A checked spec bound to its scheduler. Dropping it has no side effects.
/// Callers can arbitrate concurrent retries before publishing the task.
pub struct PreparedSubmission {
    scheduler: TaskScheduler,
    spec: TaskSpec,
}

impl PreparedSubmission {
    /// Publish and queue the task unless shutdown started during validation.
    pub fn enqueue(self) -> Result<TaskId> {
        self.scheduler.enqueue(self.spec)
    }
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
        Self {
            inner: Arc::new(SchedulerInner {
                singleflight: Singleflight::new(metrics.clone()),
                config,
                ledger,
                store: TaskStore::new(),
                metrics,
                backends,
                lifecycle: Mutex::default(),
                wake_admission: Notify::new(),
                stopped: watch::Sender::new(false),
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
        let mut lifecycle = lock(&self.inner.lifecycle);
        if lifecycle.started || lifecycle.closed {
            return;
        }
        lifecycle.started = true;
        tokio::spawn(self.clone().admission_loop());
    }

    /// Queue a task and return its id. Never blocks on capacity.
    ///
    /// Validates the roots and source synchronously. Async servers should run
    /// validation on a blocking thread.
    pub fn submit(&self, spec: TaskSpec) -> Result<TaskId> {
        self.prepare_submission(spec)?.enqueue()
    }

    /// Check the spec, roots and source without holding the queue lock during I/O.
    pub fn prepare_submission(&self, spec: TaskSpec) -> Result<PreparedSubmission> {
        if lock(&self.inner.lifecycle).closed {
            return Err(HocketError::ShuttingDown);
        }
        self.check_admission(&spec)?;
        self.inner.config.prepare_roots()?;
        self.inner
            .backends
            .worktree
            .validate_source(&spec.repo, &spec.base_ref)?;
        Ok(PreparedSubmission {
            scheduler: self.clone(),
            spec,
        })
    }

    fn enqueue(&self, spec: TaskSpec) -> Result<TaskId> {
        let mut lifecycle = lock(&self.inner.lifecycle);
        if lifecycle.closed {
            return Err(HocketError::ShuttingDown);
        }
        let deadline = self
            .inner
            .config
            .task_timeout
            .and_then(|budget| Instant::now().checked_add(budget));
        let id = uuid::Uuid::new_v4().to_string();
        self.inner.store.insert(Task::new(id.clone(), spec));
        lifecycle.pending.push_back(QueuedTask {
            id: id.clone(),
            deadline,
        });
        drop(lifecycle);
        self.inner.wake_admission.notify_one();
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
    /// The worker owns cleanup. Dropping an HTTP request after signalling it
    /// cannot interrupt cleanup or leave a task without a terminal state.
    pub async fn cancel(&self, id: &str) -> Result<Task> {
        let cancel = {
            let mut lifecycle = lock(&self.inner.lifecycle);
            if let Some(cancel) = lifecycle.running.get(id) {
                cancel.send_replace(true);
                Some(cancel.clone())
            } else {
                self.mark_cancelled(id, false)?;
                lifecycle.pending.retain(|queued| queued.id != id);
                self.inner.wake_admission.notify_one();
                None
            }
        };
        if let Some(cancel) = cancel {
            // The worker holds the only receiver until terminal publication.
            cancel.closed().await;
        }
        self.inner
            .store
            .get(id)
            .ok_or_else(|| HocketError::UnknownTask(id.to_string()))
    }

    /// Close admission and signal all workers before draining HTTP connections.
    /// In particular, open event streams need a terminal event in order to end.
    pub fn begin_shutdown(&self) {
        let mut lifecycle = lock(&self.inner.lifecycle);
        if lifecycle.closed {
            return;
        }
        lifecycle.closed = true;
        for cancel in lifecycle.running.values() {
            cancel.send_replace(true);
        }
        for queued in lifecycle.pending.drain(..) {
            let _ = self.mark_cancelled(&queued.id, false);
        }
        if lifecycle.started {
            self.inner.wake_admission.notify_one();
        } else {
            self.inner.stopped.send_replace(true);
        }
    }

    /// Stop admission and wait for all workers, including worktree cleanup.
    /// Concurrent callers wait for the same completion.
    pub async fn shutdown(&self) {
        self.begin_shutdown();
        let mut stopped = self.inner.stopped.subscribe();
        let _ = stopped.wait_for(|done| *done).await;
    }

    async fn admission_loop(self) {
        let mut workers = JoinSet::new();
        loop {
            let (waiting, deadline) = {
                let mut lifecycle = lock(&self.inner.lifecycle);
                if lifecycle.closed {
                    break;
                }
                if let Some(front) = lifecycle.pending.front() {
                    // All tasks have the same budget, so deadlines are FIFO too.
                    if front.expired() {
                        let _ = self.mark_cancelled(&front.id, true);
                        lifecycle.pending.pop_front();
                        continue;
                    }
                    if let Some((cpu, io)) = self.inner.ledger.try_acquire_compute() {
                        let queued = lifecycle.pending.pop_front().expect("queue has a front");
                        let (cancel, rx) = watch::channel(false);
                        lifecycle.running.insert(queued.id.clone(), cancel);
                        workers.spawn(self.clone().run_task(queued, cpu, io, rx));
                        continue;
                    }
                    (true, front.deadline)
                } else {
                    (false, None)
                }
            };

            tokio::select! {
                _ = self.inner.wake_admission.notified() => {}
                _ = self.inner.ledger.wait_for_capacity(), if waiting => {}
                _ = wait_for_deadline(deadline) => {}
                result = workers.join_next(), if !workers.is_empty() => {
                    if let Some(Err(err)) = result {
                        tracing::error!(error = %err, "task worker failed");
                    }
                }
            }
        }
        while let Some(result) = workers.join_next().await {
            if let Err(err) = result {
                tracing::error!(error = %err, "task worker failed");
            }
        }
        self.inner.stopped.send_replace(true);
    }

    fn check_admission(&self, spec: &TaskSpec) -> Result<()> {
        spec.validate()?;
        if spec.llm_wait_ms > 0 && !self.inner.ledger.llm().is_configured(&spec.llm_provider) {
            return Err(HocketError::UnknownProvider(spec.llm_provider.clone()));
        }
        Ok(())
    }

    async fn run_task(
        self,
        queued: QueuedTask,
        cpu: Lease,
        io: Lease,
        mut cancel: watch::Receiver<bool>,
    ) {
        let id = &queued.id;
        let mut leases = TaskLeases {
            cpu: Some(cpu),
            io: Some(io),
            llm: None,
        };
        let spec = self.inner.store.get(id).expect("submitted task").spec;
        // Keep the leases and cancellation receiver outside the backend
        // future so a panicking plugin still goes through terminal publication.
        let execution = self.execute(&queued, &spec, &mut leases, &mut cancel);
        let failure = match AssertUnwindSafe(execution).catch_unwind().await {
            Ok(Ok(())) => None,
            Ok(Err(err)) => Some(err.to_string()),
            Err(_) => Some("task backend panicked".to_owned()),
        };

        // Ordinary failures retain the worktree for inspection. Decide under
        // the same lock as cancel so an accepted cancellation always cleans up.
        if let Some(error) = failure {
            let mut lifecycle = lock(&self.inner.lifecycle);
            if !*cancel.borrow() && !queued.expired() {
                leases.release_all();
                self.fail_task(id, &error);
                lifecycle.running.remove(id);
                return;
            }
        }

        // A cancelled LLM call must not hold a stream during filesystem I/O.
        if leases.llm.take().is_some() {
            self.record_leases(id, &leases);
        }
        let cleanup = self.finish(id, &spec).await;
        leases.release_all();

        let mut lifecycle = lock(&self.inner.lifecycle);
        let cancelled = *cancel.borrow();
        let expired = !cancelled && queued.expired();
        if cancelled || expired {
            if let Err(err) = cleanup {
                tracing::warn!(task = %id, error = %err, "cancelled task cleanup failed");
            }
            let _ = self.mark_cancelled(id, expired);
        } else {
            match cleanup.and_then(|()| self.commit_state(id, TaskState::Completed, &leases)) {
                Ok(()) => {
                    self.inner.metrics.inc_tasks_completed();
                    tracing::info!(task = %id, "task completed");
                }
                Err(err) => self.fail_task(id, &err.to_string()),
            }
        }
        lifecycle.running.remove(id);
    }

    async fn execute(
        &self,
        queued: &QueuedTask,
        spec: &TaskSpec,
        leases: &mut TaskLeases,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<()> {
        let id = &queued.id;
        if *cancel.borrow() || queued.expired() {
            return Ok(());
        }
        self.commit_state(id, TaskState::Provisioning, leases)?;
        // A spawn_blocking call cannot be aborted. Always wait for the path
        // and register it before allowing cancellation to skip the pipeline.
        let worktree = self.create_worktree(spec, id).await?;
        self.inner.store.update(id, |task| {
            task.worktree_path = Some(worktree.clone());
        })?;
        tokio::select! {
            biased;
            _ = cancel.changed() => Ok(()),
            _ = wait_for_deadline(queued.deadline) => Ok(()),
            result = self.run_steps(id, spec, &worktree, leases) => result,
        }
    }

    async fn run_steps(
        &self,
        id: &str,
        spec: &TaskSpec,
        worktree: &Path,
        leases: &mut TaskLeases,
    ) -> Result<()> {
        let output_dir = self.inner.config.outputs_root.join(id);
        tokio::fs::create_dir_all(&output_dir).await?;
        self.inner.store.update_with(id, |task| {
            task.output_dir = Some(output_dir.clone());
            task.state = task.state.transition(TaskState::Running)?;
            Ok(())
        })?;
        for command in &spec.commands {
            self.run_command(id, command, worktree, &output_dir).await?;
        }
        if spec.llm_wait_ms > 0 {
            self.llm_step(id, spec, &output_dir, leases).await?;
        }
        Ok(())
    }

    /// Remove the worktree unless the task asked to keep it.
    async fn finish(&self, id: &str, spec: &TaskSpec) -> Result<()> {
        if !spec.keep_worktree {
            if let Some(path) = self.inner.store.get(id).and_then(|task| task.worktree_path) {
                self.remove_worktree(&path).await?;
            }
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
        // Only tasks sharing a workspace can join each other. Skip the
        // status scan when the task owns its worktree.
        let state_hash = if owns_worktree(worktree, id) {
            None
        } else {
            singleflight::worktree_state_hash(worktree).await
        };
        let key = singleflight::command_key(command, worktree, state_hash.as_deref());

        let timeout = self.inner.config.command_timeout;
        let (shared, was_leader) = self
            .inner
            .singleflight
            .do_or_join(key, || async {
                self.inner.metrics.inc_commands_executed();
                self.inner
                    .backends
                    .executor
                    .run(id, worktree, command, output_dir, timeout)
                    .await
            })
            .await;
        let result = shared.map_err(HocketError::Shared)?;

        if !was_leader {
            // The leader persisted its own copy; persist the shared result here.
            append_command_output(output_dir, &result).await?;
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
        tokio::task::spawn_blocking(move || backend.create_from_root(&repo, &base_ref, &task_id))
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

    fn mark_cancelled(&self, id: &str, expired: bool) -> Result<()> {
        self.inner.store.update_with(id, |task| {
            if task.state.is_terminal() {
                return Err(HocketError::NotCancellable {
                    task: id.to_string(),
                    state: task.state,
                });
            }
            task.state = task.state.transition(TaskState::Cancelled)?;
            task.leases = LeaseSummary::default();
            if expired {
                task.error = Some("task deadline exceeded".into());
            }
            Ok(())
        })?;
        self.inner.metrics.inc_tasks_cancelled();
        tracing::info!(task = id, expired, "task cancelled");
        Ok(())
    }

    fn fail_task(&self, id: &str, error: &str) {
        let result = self.inner.store.update_with(id, |task| {
            task.state = task.state.transition(TaskState::Failed)?;
            task.error = Some(error.to_string());
            task.leases = LeaseSummary::default();
            Ok(())
        });
        if result.is_ok() {
            self.inner.metrics.inc_tasks_failed();
            tracing::warn!(task = id, error, "task failed");
        }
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
            task_timeout: None,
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

    #[test]
    fn distinct_roots_can_be_siblings_or_nested() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("tasks");
        let nested = root.join("outputs");
        for (trees, outputs) in [
            (&root, &dir.path().join("tasks-out")),
            (&root, &nested),
            (&nested, &root),
        ] {
            SchedulerConfig::new(trees, outputs)
                .prepare_roots()
                .unwrap();
        }
    }

    #[test]
    fn scheduler_rejects_shared_roots_before_admission() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("worktrees");
        let config = SchedulerConfig::new(&root, root.join("../worktrees"));
        let backends = Backends {
            worktree: Arc::new(PlainWorktreeBackend::new(&root).unwrap()),
            executor: Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
            llm: Arc::new(MockLlmClient::new()),
            policy: Arc::new(AllowAllPolicy),
        };
        let scheduler = TaskScheduler::new(config, backends);
        let error = scheduler
            .submit(spec(&["echo unreachable"], 0))
            .unwrap_err();
        assert!(error.to_string().contains("same directory"));
        assert!(scheduler.tasks().is_empty());
        assert_eq!(scheduler.metrics_snapshot().queued_tasks, 0);
    }

    #[cfg(unix)]
    #[test]
    fn root_metadata_errors_identify_the_flag_and_cause() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("loop");
        std::os::unix::fs::symlink("loop", &root).unwrap();
        let cause = root.metadata().unwrap_err().to_string();
        for (config, flag) in [
            (SchedulerConfig::new(&root, dir.path()), "--worktrees-root"),
            (SchedulerConfig::new(dir.path(), &root), "--outputs-root"),
        ] {
            let error = config.prepare_roots().unwrap_err().to_string();
            assert!(error.contains(flag) && error.contains(&cause), "{error}");
        }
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
        assert_eq!(scheduler.ledger().cpu_used(), 0);
        assert_eq!(scheduler.ledger().io_used(), 0);
        assert_eq!(scheduler.task(&id).unwrap().state, TaskState::Cancelled);
    }

    #[tokio::test]
    async fn scheduler_defaults_and_accessors_are_consistent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = SchedulerConfig::new(dir.path().join("worktrees"), dir.path().join("outputs"));
        assert_eq!(config.cpu_slots, 4);
        assert_eq!(config.io_slots, 2);
        assert_eq!(config.command_timeout, Duration::from_secs(120));
        assert_eq!(config.llm_timeout, Duration::from_secs(300));
        assert_eq!(config.task_timeout, None);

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
            task_timeout: None,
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

    #[tokio::test]
    async fn backend_panic_cannot_strand_a_suspended_task() {
        struct PanickingLlm;

        #[async_trait::async_trait]
        impl LlmClient for PanickingLlm {
            async fn complete(&self, _: &str, _: &str) -> Result<String> {
                panic!("backend panic");
            }
        }

        let (scheduler, _dir) = harness_with(1, 1, Arc::new(PanickingLlm), Duration::from_secs(30));
        let id = scheduler.submit(spec(&[], 1)).unwrap();
        let task = scheduler
            .wait_for_state(&id, TaskState::Failed, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(task.leases, LeaseSummary::default());
        scheduler.shutdown().await;
        let metrics = scheduler.metrics_snapshot();
        assert_eq!(metrics.active_tasks, 0);
        assert_eq!(metrics.llm_streams_used, 0);
        assert_eq!(metrics.tasks_failed, 1);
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
            _scope: &str,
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
            _scope: &str,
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
