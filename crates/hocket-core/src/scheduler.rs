use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use tokio::sync::{watch, Notify};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::database::{storage, Database, Record};
use crate::error::{HocketError, Result};
use crate::exec::{
    append_limited, check_log_budget, CommandExecutor, CommandPolicy, CommandResult,
};
use crate::ledger::{Lease, LedgerConfig, ResourceLedger};
use crate::llm::LlmClient;
use crate::lock;
use crate::metrics::{Metrics, MetricsSnapshot};
use crate::model::{now_ms, LeaseSummary, Task, TaskId, TaskRetention, TaskSpec, TaskState};
use crate::singleflight::{self, Singleflight};
use crate::state::TaskStore;
use crate::workspace::{
    Binding, CheckoutState, MergedWorkspace, Staged, Store, Workspace, WorkspaceConfig,
    WorkspaceMerge, WorkspaceTask,
};
use crate::worktree::WorktreeBackend;

mod retention;
pub use retention::TaskLimits;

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
    /// Policy for host repository access and command execution.
    pub policy: Arc<dyn CommandPolicy>,
}

struct SchedulerInner {
    config: SchedulerConfig,
    limits: TaskLimits,
    disk_roots: Vec<PathBuf>,
    cleanup: tokio::sync::Semaphore,
    ledger: ResourceLedger,
    store: TaskStore,
    metrics: Metrics,
    singleflight: Singleflight<CommandResult>,
    backends: Backends,
    database: Option<Arc<Database>>,
    workspaces: Option<Arc<Store>>,
    // Synchronous admission only. Never taken by async workers or across Git I/O.
    retries: Mutex<HashMap<String, TaskId>>,
    storage_failed: watch::Sender<bool>,
    lifecycle: Mutex<Lifecycle>,
    wake_admission: Notify,
    stopped: watch::Sender<bool>,
}

// Only queue decisions, never database I/O, run under this lock. Shutdown
// must drain the in-progress admission before it can leave the loop.
#[derive(Default)]
struct Lifecycle {
    started: bool,
    closed: bool,
    committing: bool,
    pending: PendingTasks,
    cancelling: VecDeque<(TaskId, watch::Receiver<bool>)>,
    running: HashMap<TaskId, watch::Sender<bool>>,
}

// A recovered FIFO can contain tasks from several different timeout policies.
// Index finite deadlines separately, breaking ties by admission order. All
// removals go through take() so no timer or FIFO tombstones accumulate.
#[derive(Default)]
struct PendingTasks {
    next: u64,
    fifo: BTreeMap<u64, QueuedTask>,
    positions: HashMap<TaskId, u64>,
    deadlines: BTreeSet<(Instant, u64)>,
}

impl PendingTasks {
    fn is_empty(&self) -> bool {
        self.fifo.is_empty()
    }

    fn push_back(&mut self, task: QueuedTask) {
        let sequence = self.next;
        self.next += 1;
        self.positions.insert(task.id.clone(), sequence);
        if let Some(at) = task.deadline {
            self.deadlines.insert((at, sequence));
        }
        self.fifo.insert(sequence, task);
    }

    fn take(&mut self, sequence: u64) -> QueuedTask {
        let task = self.fifo.remove(&sequence).expect("indexed pending task");
        self.positions.remove(&task.id);
        if let Some(at) = task.deadline {
            self.deadlines.remove(&(at, sequence));
        }
        task
    }

    fn remove(&mut self, id: &str) -> Option<QueuedTask> {
        let sequence = *self.positions.get(id)?;
        Some(self.take(sequence))
    }

    fn pop_front(&mut self) -> Option<QueuedTask> {
        let (&sequence, _) = self.fifo.first_key_value()?;
        Some(self.take(sequence))
    }

    fn pop_expired(&mut self, now: Instant) -> Option<QueuedTask> {
        let &(at, sequence) = self.deadlines.first()?;
        (at <= now).then(|| self.take(sequence))
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.deadlines.first().map(|&(at, _)| at)
    }
}

struct QueuedTask {
    id: TaskId,
    enqueued: Instant,
    deadline: Option<Instant>,
}

impl QueuedTask {
    fn new(id: TaskId, deadline: Option<Instant>) -> Self {
        Self {
            id,
            deadline,
            enqueued: Instant::now(),
        }
    }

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
    /// Durable schedulers perform a blocking database commit here.
    pub fn enqueue(self) -> Result<TaskId> {
        self.scheduler.enqueue(self.spec, None, None)
    }
}

impl TaskScheduler {
    /// Build a scheduler without starting the admission loop.
    pub fn new(config: SchedulerConfig, backends: Backends) -> Self {
        Self::build(
            config,
            backends,
            None,
            None,
            TaskLimits::default(),
            Vec::new(),
        )
    }

    fn build(
        config: SchedulerConfig,
        backends: Backends,
        database: Option<Database>,
        workspaces: Option<Store>,
        limits: TaskLimits,
        disk_roots: Vec<PathBuf>,
    ) -> Self {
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
                limits,
                disk_roots,
                cleanup: tokio::sync::Semaphore::new(2),
                ledger,
                store: TaskStore::new(),
                metrics,
                backends,
                database: database.map(Arc::new),
                workspaces: workspaces.map(Arc::new),
                retries: Mutex::default(),
                storage_failed: watch::Sender::new(false),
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

    /// Recover a single-owner task database before starting any workers.
    pub async fn start_durable(
        config: SchedulerConfig,
        backends: Backends,
        path: PathBuf,
    ) -> Result<Self> {
        Self::start_with_workspaces(config, backends, path, None).await
    }

    /// Workspaces require the same single-owner journal as durable tasks.
    pub async fn start_with_workspaces(
        config: SchedulerConfig,
        backends: Backends,
        path: PathBuf,
        workspaces: Option<WorkspaceConfig>,
    ) -> Result<Self> {
        Self::start_limited(
            config,
            backends,
            Some(path),
            workspaces,
            TaskLimits::default(),
        )
        .await
    }

    /// Start a scheduler with admission and retention policies. Recovery honors
    /// existing admissions even when the new limits are lower.
    pub async fn start_limited(
        config: SchedulerConfig,
        backends: Backends,
        path: Option<PathBuf>,
        workspaces: Option<WorkspaceConfig>,
        limits: TaskLimits,
    ) -> Result<Self> {
        let scheduler = tokio::task::spawn_blocking(move || {
            // Opening the database can reconcile interrupted tasks. Reject
            // invalid roots first, including for callers outside hocketd.
            config.prepare_roots()?;
            let disk_roots = limits.disk_roots(&config, path.as_deref(), workspaces.as_ref())?;
            let Some(path) = path else {
                if workspaces.is_some() {
                    return Err(HocketError::InvalidSpec(
                        "workspaces require a database".into(),
                    ));
                }
                return Ok(Self::build(
                    config, backends, None, None, limits, disk_roots,
                ));
            };
            let store = workspaces
                .map(|opts| Store::open(opts, &config, &path, limits.min_free_bytes))
                .transpose()?;
            let (db, records) = Database::open_with(&path, store.as_ref(), limits.retention)?;
            let scheduler = Self::build(config, backends, Some(db), store, limits, disk_roots);
            for Record {
                task,
                key,
                deadline_ms,
            } in records
            {
                if let Some(key) = key {
                    lock(&scheduler.inner.retries).insert(key, task.id.clone());
                }
                if task.state == TaskState::Admitted {
                    let deadline = deadline_ms.and_then(|at| {
                        Instant::now()
                            .checked_add(Duration::from_millis(at.saturating_sub(now_ms())))
                    });
                    lock(&scheduler.inner.lifecycle)
                        .pending
                        .push_back(QueuedTask::new(task.id.clone(), deadline));
                }
                scheduler.inner.store.insert(task);
            }
            if scheduler.inner.limits.retention.is_some() {
                scheduler.reap()?;
            }
            Ok::<_, HocketError>(scheduler)
        })
        .await
        .map_err(storage)??;
        scheduler.spawn_admission();
        if scheduler.inner.workspaces.is_some() {
            let weak = Arc::downgrade(&scheduler.inner);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    let Some(inner) = weak.upgrade() else { break };
                    if lock(&inner.lifecycle).closed {
                        break;
                    }
                    let result = tokio::task::spawn_blocking(move || {
                        inner
                            .workspaces
                            .as_ref()
                            .unwrap()
                            .expire(inner.database.as_ref().unwrap())
                    })
                    .await
                    .map_err(storage)
                    .and_then(|r| r);
                    if let Err(error) = result {
                        tracing::error!(%error, "workspace expiry failed");
                    }
                }
            });
        }
        Ok(scheduler)
    }

    /// A storage failure is fatal. Servers must stop accepting connections.
    pub async fn storage_failure(&self) {
        let mut failed = self.inner.storage_failed.subscribe();
        let _ = failed.wait_for(|failed| *failed).await;
    }

    /// Check the result of the last write, including shutdown cancellation.
    pub fn check_storage(&self) -> Result<()> {
        if *self.inner.storage_failed.borrow() {
            return Err(storage("restart required after a failed write"));
        }
        Ok(())
    }

    fn stop_on_error(&self, err: &HocketError) {
        tracing::error!(error = %err, "task storage failure, stopping scheduler");
        self.inner.storage_failed.send_replace(true);
        self.begin_shutdown();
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
    /// Root and source validation and durable admission are synchronous.
    /// Async servers should call this method on a blocking thread.
    pub fn submit(&self, spec: TaskSpec) -> Result<TaskId> {
        self.prepare_submission(spec)?.enqueue()
    }

    /// Check the spec, roots and source without holding the queue lock during I/O.
    pub fn prepare_submission(&self, spec: TaskSpec) -> Result<PreparedSubmission> {
        self.validate_submission(&spec)?;
        Ok(PreparedSubmission {
            scheduler: self.clone(),
            spec,
        })
    }

    fn validate_submission(&self, spec: &TaskSpec) -> Result<()> {
        if lock(&self.inner.lifecycle).closed {
            return Err(HocketError::ShuttingDown);
        }
        self.check_admission(spec)?;
        self.inner.config.prepare_roots()?;
        let repo = self.resolve_repo(&spec.repo)?;
        self.inner
            .backends
            .worktree
            .validate_source(&repo, &spec.base_ref)
    }

    pub(crate) fn resolve_repo<'a>(&self, repo: &'a Path) -> Result<std::borrow::Cow<'a, Path>> {
        self.inner.backends.policy.resolve_repo(repo)
    }

    /// Submit in the local trusted domain. Like submit(), call on a blocking
    /// thread. A disconnected client cannot abort publication after commit.
    pub fn submit_with_key(&self, spec: TaskSpec, key: &str) -> Result<TaskId> {
        self.check_storage()?;
        if let Some(id) = lock(&self.inner.retries).get(key) {
            return self.replay(id, &spec, &None);
        }
        // Another validator might have committed even if our check failed.
        if let Err(err) = self.validate_submission(&spec) {
            if let Some(id) = lock(&self.inner.retries).get(key) {
                return self.replay(id, &spec, &None);
            }
            return Err(err);
        }
        self.enqueue(spec, Some(key), None)
    }

    fn replay(&self, id: &str, spec: &TaskSpec, binding: &Option<Binding>) -> Result<TaskId> {
        let mut previous = self.task(id).expect("published retry target");
        if let Some(ws) = &mut previous.workspace {
            ws.saved = None;
        }
        if &previous.workspace != binding {
            return Err(HocketError::IdempotencyConflict);
        }
        let previous = previous.spec;
        // Path equality normalizes components. v1 compares the exact repo
        // spelling along with all other fields of the decoded spec.
        if previous != *spec || previous.repo.as_os_str() != spec.repo.as_os_str() {
            return Err(HocketError::IdempotencyConflict);
        }
        Ok(id.to_owned())
    }

    fn enqueue(
        &self,
        spec: TaskSpec,
        key: Option<&str>,
        binding: Option<Binding>,
    ) -> Result<TaskId> {
        let mut retries = lock(&self.inner.retries);
        self.check_storage()?;
        if let Some(id) = key.and_then(|key| retries.get(key)) {
            return self.replay(id, &spec, &binding);
        }
        // The retry lock serializes all publishers. Reject before reserving
        // an id, key, workspace writer or durable row.
        self.check_capacity()?;
        let mut lifecycle = lock(&self.inner.lifecycle);
        if lifecycle.closed {
            return Err(HocketError::ShuttingDown);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let mut task = Task::new(id.clone(), spec);
        task.workspace = binding;
        let budget = self.inner.config.task_timeout;
        let deadline = budget.and_then(|duration| Instant::now().checked_add(duration));
        if let Some(db) = &self.inner.database {
            // Only a restart needs the wall clock. Normal execution retains
            // its monotonic budget, including time spent committing the row.
            let deadline_ms = budget.map(|duration| {
                (u128::from(task.created_at) + duration.as_millis()).min(i64::MAX as u128) as u64
            });
            // Reserve the decision under the queue lock, release it for fsync.
            // Shutdown drains this submission even if it races the commit.
            lifecycle.committing = true;
            drop(lifecycle);
            let written = db.admit(&task, key, deadline_ms);
            lifecycle = lock(&self.inner.lifecycle);
            lifecycle.committing = false;
            if let Err(err) = written {
                drop(lifecycle);
                if matches!(err, HocketError::Storage(_)) {
                    self.stop_on_error(&err);
                }
                self.inner.wake_admission.notify_one();
                return Err(err);
            }
        }
        self.inner.store.insert(task);
        if let Some(key) = key {
            retries.insert(key.to_owned(), id.clone());
        }
        lifecycle
            .pending
            .push_back(QueuedTask::new(id.clone(), deadline));
        drop(lifecycle);
        self.inner.wake_admission.notify_one();
        tracing::info!(task = %id, "task submitted");
        Ok(id)
    }

    pub fn workspaces_enabled(&self) -> bool {
        self.inner.workspaces.is_some()
    }

    // Synchronous workspace operations are invoked on blocking threads.
    pub(crate) fn workspace_store(&self) -> Result<(&Store, &Database)> {
        self.check_storage()?;
        match (&self.inner.workspaces, &self.inner.database) {
            (Some(store), Some(db)) => Ok((store, db)),
            _ => Err(HocketError::Unsupported(
                "enable --database and --workspaces-root".into(),
            )),
        }
    }

    pub fn create_workspace(&self, repo: &Path, base_ref: &str) -> Result<Workspace> {
        let (store, db) = self.workspace_store()?;
        store.create(db, &self.resolve_repo(repo)?, base_ref)
    }

    /// Create a new workspace rooted at one retained revision, without a task.
    pub fn fork_workspace(&self, id: &str, revision: &str) -> Result<Workspace> {
        let (store, db) = self.workspace_store()?;
        store.fork(db, id, revision)
    }

    /// Merge two retained snapshots into an independent, reviewable workspace.
    pub fn merge_workspace(&self, id: &str, spec: &WorkspaceMerge) -> Result<MergedWorkspace> {
        let (store, db) = self.workspace_store()?;
        store.merge(db, id, spec)
    }

    pub fn workspace(&self, id: &str) -> Result<Workspace> {
        self.workspace_store()?.1.workspace(id)
    }

    pub fn workspace_diff(&self, id: &str, revision: &str) -> Result<String> {
        let (store, db) = self.workspace_store()?;
        store.diff(db, id, revision)
    }

    pub fn delete_workspace(&self, id: &str) -> Result<()> {
        let (store, db) = self.workspace_store()?;
        store.remove(db, id)
    }

    pub fn submit_workspace(
        &self,
        id: &str,
        request: WorkspaceTask,
        key: Option<&str>,
    ) -> Result<TaskId> {
        self.workspace_store()?;
        let (spec, binding) = request.into_task(id)?;
        self.enqueue(spec, key, Some(binding))
    }

    /// Snapshot of one task.
    pub fn task(&self, id: &str) -> Option<Task> {
        self.inner.store.get(id)
    }

    /// Snapshot of every task.
    pub fn tasks(&self) -> Vec<Task> {
        self.inner.store.list()
    }

    /// The live registry for snapshots and events. Only scheduler operations
    /// write durable state. Do not mutate the registry behind the scheduler.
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
                cancel.clone()
            } else {
                let task = self
                    .task(id)
                    .ok_or_else(|| HocketError::UnknownTask(id.to_string()))?;
                let Some(queued) = lifecycle.pending.remove(id) else {
                    // The worker has already chosen its terminal state.
                    return Err(HocketError::NotCancellable {
                        task: id.to_owned(),
                        state: task.state,
                    });
                };
                if !lifecycle.started {
                    return self.cancel_unstarted(task);
                }
                // The loop owns the write even if this caller disconnects.
                let (cancel, rx) = watch::channel(true);
                lifecycle.running.insert(id.to_string(), cancel.clone());
                lifecycle.cancelling.push_back((queued.id, rx));
                self.inner.wake_admission.notify_one();
                cancel
            }
        };
        cancel.closed().await;
        self.check_storage()?;
        let task = self
            .task(id)
            .ok_or_else(|| HocketError::UnknownTask(id.to_string()))?;
        if task.state != TaskState::Cancelled {
            // A late request can arrive while a terminal write is in progress.
            return Err(HocketError::NotCancellable {
                task: id.into(),
                state: task.state,
            });
        }
        Ok(task)
    }

    // Only new() (the in-memory constructor) supports manual loop startup.
    fn cancel_unstarted(&self, mut task: Task) -> Result<Task> {
        task.state = task.state.transition(TaskState::Cancelled)?;
        task.updated_at = now_ms();
        self.inner.store.insert(task.clone());
        self.inner.metrics.inc_tasks_cancelled();
        Ok(task)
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
        if lifecycle.started {
            self.inner.wake_admission.notify_one();
        } else {
            while let Some(queued) = lifecycle.pending.pop_front() {
                let _ = self.cancel_unstarted(self.task(&queued.id).expect("pending task"));
            }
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
        let period = self
            .inner
            .limits
            .retention
            .map(|ttl| ttl.clamp(Duration::from_secs(1), Duration::from_secs(30)));
        let mut next_reap = period.map(|d| Instant::now() + d);
        let reaping = Arc::new(tokio::sync::Semaphore::new(1));
        loop {
            let mut cancellation = None;
            let (waiting, deadline) = {
                let mut lifecycle = lock(&self.inner.lifecycle);
                // Drain due work before dispatch or waiting for capacity. The
                // enqueue notification also interrupts a later (or absent) timer.
                let due = if lifecycle.closed {
                    None
                } else {
                    lifecycle.pending.pop_expired(Instant::now())
                };
                if let Some(queued) = due {
                    cancellation = Some((queued.id, true, None));
                    (false, None)
                } else if let Some((id, receiver)) = lifecycle.cancelling.pop_front() {
                    cancellation = Some((id, false, Some(receiver)));
                    (false, None)
                } else if lifecycle.closed {
                    if let Some(queued) = lifecycle.pending.pop_front() {
                        cancellation = Some((queued.id, false, None));
                    } else if !lifecycle.committing {
                        break;
                    }
                    (false, None)
                } else if !lifecycle.pending.is_empty() {
                    if let Some((cpu, io)) = self.inner.ledger.try_acquire_compute() {
                        let queued = lifecycle.pending.pop_front().expect("queue has a front");
                        let (cancel, rx) = watch::channel(false);
                        lifecycle.running.insert(queued.id.clone(), cancel);
                        workers.spawn(self.clone().run_task(queued, cpu, io, rx));
                        continue;
                    }
                    (true, lifecycle.pending.next_deadline())
                } else {
                    (false, None)
                }
            };

            // Drain in place. A mass shutdown must not spawn a blocking
            // writer per pending task, all competing for one connection.
            if let Some((id, expired, receiver)) = cancellation {
                self.cancel_task(&id, expired).await;
                lock(&self.inner.lifecycle).running.remove(&id);
                // Only acknowledge a caller's cancellation after publication.
                drop(receiver);
                continue;
            }

            tokio::select! {
                _ = self.inner.wake_admission.notified() => {}
                _ = self.inner.ledger.wait_for_capacity(), if waiting => {}
                _ = wait_for_deadline(deadline) => {}
                _ = wait_for_deadline(next_reap) => {
                    next_reap = period.map(|d| Instant::now() + d);
                    if let Ok(permit) = reaping.clone().try_acquire_owned() {
                        let scheduler = self.clone();
                        workers.spawn_blocking(move || {
                            let _permit = permit;
                            if let Err(err) = scheduler.reap() {
                                scheduler.stop_on_error(&err);
                            }
                        });
                    }
                }
                result = workers.join_next(), if !workers.is_empty() => {
                    if let Some(Err(err)) = result {
                        tracing::error!(error = %err, "task worker failed");
                    }
                }
            }
        }
        // Admission is closed. Release an idle decoded base (up to 128 MiB)
        // alongside the last removals and join it before signalling stopped.
        #[cfg(target_os = "linux")]
        if let Some(cache) = self
            .inner
            .workspaces
            .as_ref()
            .and_then(|s| s.take_idle_cache())
        {
            workers.spawn_blocking(move || drop(cache));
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
        tracing::debug!(target: "hocket::timing", task = %id, queue_us = ?queued.enqueued.elapsed().as_micros(), "worker started");
        let mut leases = TaskLeases {
            cpu: Some(cpu),
            io: Some(io),
            llm: None,
        };
        let task = self.inner.store.get(id).expect("submitted task");
        let spec = task.spec;
        // Keep the leases and cancellation receiver outside the backend
        // future so a panicking plugin still goes through terminal publication.
        let mut checkout_state = CheckoutState::default();
        let execution = self.execute(
            &queued,
            &spec,
            task.workspace.as_ref(),
            &mut checkout_state,
            &mut leases,
            &mut cancel,
        );
        let failure = match AssertUnwindSafe(execution).catch_unwind().await {
            Ok(Ok(())) => None,
            Ok(Err(err)) => Some(err),
            Err(_) => Some(HocketError::UncertainCheckout(
                "task backend panicked".into(),
            )),
        };
        let uncertain = matches!(failure, Some(HocketError::UncertainCheckout(_)));
        if let Some(input) = task.workspace {
            self.finish_workspace(&queued, input, checkout_state, &mut cancel, failure, leases)
                .await;
            lock(&self.inner.lifecycle).running.remove(id);
            return;
        }

        if uncertain {
            self.quarantine(id);
        }
        // Keep the cancellation receiver alive through the terminal write.
        // A request racing the final decision waits for its committed result.
        if let Some(error) = failure {
            if !*cancel.borrow() && !queued.expired() {
                leases.release_all();
                self.terminal(id, TaskState::Failed, Some(error.to_string()))
                    .await;
                lock(&self.inner.lifecycle).running.remove(id);
                return;
            }
        }

        // Keep the worker and cancellation receiver live, but bound teardown
        // separately from compute, including when waiting for a cleanup slot.
        leases.release_all();
        self.record_leases(id, &leases);
        let cleanup = if !uncertain && self.check_storage().is_ok() {
            self.finish(id, &spec).await
        } else {
            Ok(())
        };
        let cancelled = *cancel.borrow();
        let expired = !cancelled && queued.expired();
        if cancelled || expired {
            if let Err(err) = cleanup {
                tracing::warn!(task = %id, error = %err, "cancelled task cleanup failed");
            }
            self.cancel_task(id, expired).await;
        } else if let Err(err) = cleanup {
            self.terminal(id, TaskState::Failed, Some(err.to_string()))
                .await;
        } else {
            self.terminal(id, TaskState::Completed, None).await;
        }
        lock(&self.inner.lifecycle).running.remove(id);
    }

    async fn finish_workspace(
        &self,
        queued: &QueuedTask,
        input: Binding,
        state: CheckoutState,
        cancel: &mut watch::Receiver<bool>,
        mut failure: Option<HocketError>,
        mut leases: TaskLeases,
    ) {
        let id = &queued.id;
        let CheckoutState {
            baseline,
            build,
            warming,
        } = state;
        let cold = (build.is_some() && !input.save).then(|| input.clone());
        let checkout = self.task(id).and_then(|t| t.worktree_path);
        let mut saved = None;
        let store = self.inner.workspaces.clone().unwrap();
        let mut cleanup = None;
        if failure.is_none() && !*cancel.borrow() && !queued.expired() {
            let reserve = cfg!(target_os = "linux") && checkout.is_some();
            let save = input.save;
            let staging_cancel = cancel.clone();
            let start = Instant::now();
            let handoff = async {
                let permit = if reserve {
                    tokio::select! {
                        biased;
                        _ = cancel.changed() => None,
                        _ = wait_for_deadline(queued.deadline) => None,
                        permit = store.maintenance.clone().acquire_owned() => Some(permit.expect("cleanup gate")),
                    }
                } else if save {
                    store.maintenance.clone().try_acquire_owned().ok()
                } else {
                    None
                };
                if save && permit.is_some() {
                    leases.release_all();
                    self.record_leases(id, &leases);
                }
                (permit, start.elapsed())
            };
            let stage = async {
                if !save || *staging_cancel.borrow() || queued.expired() {
                    return None;
                }
                let scheduler = self.clone();
                let path = checkout.clone();
                let task = id.clone();
                let began = Instant::now();
                let result = tokio::task::spawn_blocking(move || {
                    let (store, db) = scheduler.workspace_store()?;
                    let path = path.ok_or_else(|| storage("missing workspace checkout"))?;
                    let baseline = baseline.ok_or_else(|| storage("missing workspace baseline"))?;
                    store.stage(db, &task, &input, &path, baseline)
                })
                .await
                .map_err(|e| HocketError::UncertainCheckout(e.to_string()))
                .and_then(|v| v);
                Some((result, began.elapsed()))
            };

            // Poll the FIFO gate first. Under OverlayFS removal pressure the
            // save can run on the command's leases until a permit takes over.
            // Join even on cancellation: staging may still be writing a pin.
            let ((permit, wait), staged) = if reserve && save && store.overlay_task_root() {
                tokio::join!(biased; handoff, stage)
            } else {
                (handoff.await, stage.await)
            };
            if reserve {
                cleanup = permit;
            }
            if let Some((result, elapsed)) = staged {
                tracing::debug!(target: "hocket::timing", task = %id,
                    save_us = ?elapsed.as_micros(), maintenance_wait_us = ?wait.as_micros(),
                    "workspace staged");
                match result {
                    Ok(version) => {
                        let t = &version.timing;
                        tracing::debug!(target: "hocket::timing", task = %id,
                            marker_us = ?t.marker.as_micros(), scan_us = ?t.scan.as_micros(),
                            preparation_us = ?t.preparation.as_micros(),
                            quota_us = ?t.quota.as_micros(), tree_us = ?t.tree.as_micros(),
                            sync_us = ?t.sync.as_micros(), writeback_files = t.writeback_files,
                            scan_files = t.scan_files, helper_files = t.helper_files,
                            "workspace snapshot stages");
                        saved = Some(version);
                    }
                    Err(err) => failure = Some(err),
                }
            }
        }
        leases.release_all();
        let quarantine = matches!(failure, Some(HocketError::UncertainCheckout(_)));
        if quarantine {
            self.quarantine(id);
        }
        if queued.expired() || *cancel.borrow() {
            self.cancel_task(id, queued.expired()).await;
        } else if let Some(error) = failure {
            self.terminal(id, TaskState::Failed, Some(error.to_string()))
                .await;
        } else {
            self.publish_terminal(id, TaskState::Completed, None, saved)
                .await;
        }
        // Cleanup runs after publication without compute leases. A committed
        // success has a durable cleanup record until removal is acknowledged.
        // The optional preparation owns a maintenance permit. Drain even
        // on failures and cancellation, before retiring or releasing a slot.
        if let Some(preparation) = warming {
            if let Err(error) = preparation.await {
                tracing::debug!(%error, "workspace preparation stopped");
            }
        }
        if let Some(path) = checkout.filter(|_| !quarantine && self.check_storage().is_ok()) {
            let permit = match cleanup {
                Some(permit) => permit,
                None => store
                    .maintenance
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("cleanup gate"),
            };
            let db = self.inner.database.clone().unwrap();
            let completed = self
                .task(id)
                .is_some_and(|t| t.state == TaskState::Completed);
            let build = build.filter(|_| completed);
            let id = id.clone();
            let result = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let start = std::time::Instant::now();
                if let Some(key) = build {
                    store.remember_build(&path, key);
                    if let Some(owner) = cold {
                        if let Err(error) = store.warm_workspace(&db, &path, &owner) {
                            tracing::debug!(%error, "skipped private workspace preparation");
                        }
                    }
                }
                store.cleanup(&path)?;
                let removed = start.elapsed();
                db.cleaned(&id)?;
                store.release_build(&path, completed);
                tracing::debug!(target: "hocket::timing", task = %id,
                    cleanup_us = ?removed.as_micros(),
                    ack_us = ?start.elapsed().saturating_sub(removed).as_micros(),
                    "workspace retired");
                Ok(())
            })
            .await
            .map_err(storage)
            .and_then(|v| v);
            if let Err(error) = result {
                tracing::warn!(%error, "workspace cleanup deferred");
            }
        }
    }

    async fn execute(
        &self,
        queued: &QueuedTask,
        spec: &TaskSpec,
        workspace: Option<&Binding>,
        checkout_state: &mut CheckoutState,
        leases: &mut TaskLeases,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<()> {
        let id = &queued.id;
        if *cancel.borrow() || queued.expired() {
            return Ok(());
        }
        self.check_admission(spec)?;
        self.checkpoint(id, TaskState::Provisioning, leases.summary(), None, None)
            .await?;
        if *cancel.borrow() || queued.expired() {
            return Ok(());
        }
        // A spawn_blocking call cannot be aborted. Always wait for the path
        // and register it before allowing cancellation to skip the pipeline.
        let worktree = if let Some(ws) = workspace {
            let scheduler = self.clone();
            let input = ws.clone();
            let commands = spec.commands.clone();
            let id = id.clone();
            let (path, initial) = tokio::task::spawn_blocking(move || {
                let (store, db) = scheduler.workspace_store()?;
                store.restore(db, &id, &input, &commands)
            })
            .await
            .map_err(storage)??;
            *checkout_state = initial;
            path
        } else {
            self.create_worktree(spec, id).await?
        };
        self.inner.store.update(id, |task| {
            task.worktree_path = Some(worktree.clone());
        })?;
        if *cancel.borrow() || queued.expired() {
            return Ok(());
        }
        let output_dir = self.create_outputs(id).await?;
        // Checkpoints must never be dropped by select! An abandoned blocking
        // write could otherwise finish after the terminal snapshot.
        self.checkpoint(id, TaskState::Running, leases.summary(), None, None)
            .await?;
        // On a hit the immutable inputs already exist. Overlap the next
        // private copy with compilation, never reading the running checkout.
        if let Some(ws) = workspace.filter(|w| {
            !w.save
                && checkout_state.build.is_none()
                && worktree
                    .parent()
                    .is_some_and(crate::workspace::is_build_slot)
        }) {
            let store = self.inner.workspaces.clone().unwrap();
            if let Ok(permit) = store.maintenance.clone().try_acquire_owned() {
                let db = self.inner.database.clone().unwrap();
                let path = worktree.clone();
                let input = ws.clone();
                checkout_state.warming = Some(tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    if let Err(error) = store.warm_workspace(&db, &path, &input) {
                        tracing::debug!(%error, "skipped private workspace preparation");
                    }
                }));
            }
        }
        for command in &spec.commands {
            tokio::select! {
                biased;
                _ = cancel.changed() => return Ok(()),
                _ = wait_for_deadline(queued.deadline) => return Ok(()),
                result = self.run_command(id, command, &worktree, &output_dir, workspace.is_some()) => result?,
            }
        }
        if spec.llm_wait_ms > 0 {
            leases.release_compute();
            self.checkpoint(id, TaskState::SuspendedLlm, leases.summary(), None, None)
                .await?;
            tokio::select! {
                biased;
                _ = cancel.changed() => return Ok(()),
                _ = wait_for_deadline(queued.deadline) => return Ok(()),
                result = self.llm_step(id, spec, &output_dir, leases) => result?,
            }
            self.checkpoint(id, TaskState::Running, leases.summary(), None, None)
                .await?;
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
        workspace: bool,
    ) -> Result<()> {
        self.inner.backends.policy.check(command)?;
        if workspace {
            // The checkout is private. Require a foreground command group
            // and never coalesce writes across checkouts.
            self.inner.metrics.inc_commands_executed();
            let result = self
                .inner
                .backends
                .executor
                .run_workspace(
                    id,
                    worktree,
                    command,
                    output_dir,
                    self.inner.config.command_timeout,
                )
                .await?;
            return check_result(command, &result, self.inner.config.command_timeout);
        }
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
            append_limited(
                output_dir,
                &result,
                self.inner.backends.executor.max_log_bytes(),
            )
            .await?;
        }
        check_result(command, &result, timeout)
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
        check_log_budget(
            output_dir,
            self.inner.backends.executor.max_log_bytes(),
            text.len(),
        )
        .await?;
        tokio::fs::write(output_dir.join("llm.txt"), &text).await?;

        let (cpu, io) = self.inner.ledger.acquire_compute().await;
        leases.cpu = Some(cpu);
        leases.io = Some(io);
        Ok(())
    }

    async fn create_worktree(&self, spec: &TaskSpec, id: &str) -> Result<PathBuf> {
        let backend = self.inner.backends.worktree.clone();
        let repo = spec.repo.clone();
        let base_ref = spec.base_ref.clone();
        let task_id = id.to_string();
        let policy = self.inner.backends.policy.clone();
        tokio::task::spawn_blocking(move || {
            // Re-resolve after queueing, including tasks restored from SQLite.
            let repo = policy.resolve_repo(&repo)?;
            backend.create_from_root(&repo, &base_ref, &task_id)
        })
        .await
        .map_err(|err| HocketError::Worktree(format!("worktree task failed: {err}")))?
    }

    async fn remove_worktree(&self, path: &Path) -> Result<()> {
        let backend = self.inner.backends.worktree.clone();
        let path = path.to_path_buf();
        let _permit = self.inner.cleanup.acquire().await.expect("cleanup gate");
        tokio::task::spawn_blocking(move || backend.remove(&path))
            .await
            .map_err(|err| HocketError::Worktree(format!("worktree task failed: {err}")))?
    }

    async fn cancel_task(&self, id: &str, expired: bool) {
        let error = expired.then(|| "task deadline exceeded".to_owned());
        self.terminal(id, TaskState::Cancelled, error).await;
    }

    async fn terminal(&self, id: &str, state: TaskState, error: Option<String>) {
        self.publish_terminal(id, state, error, None).await;
    }

    async fn publish_terminal(
        &self,
        id: &str,
        state: TaskState,
        error: Option<String>,
        saved: Option<Staged>,
    ) {
        if let Some(reason) = &error {
            tracing::warn!(task = id, %state, reason, "task did not complete");
        }
        if let Err(err) = self
            .checkpoint(id, state, LeaseSummary::default(), error, saved)
            .await
        {
            tracing::error!(task = id, error = %err, "terminal checkpoint failed");
            return;
        }
        match state {
            TaskState::Completed => self.inner.metrics.inc_tasks_completed(),
            TaskState::Failed => self.inner.metrics.inc_tasks_failed(),
            TaskState::Cancelled => self.inner.metrics.inc_tasks_cancelled(),
            _ => unreachable!("expected terminal state"),
        }
        tracing::info!(task = id, %state, "task finished");
    }

    // The task worker is the sole writer from dispatch through final cleanup.
    // Publish state and leases together only after SQLite acknowledges them.
    async fn checkpoint(
        &self,
        id: &str,
        state: TaskState,
        leases: LeaseSummary,
        error: Option<String>,
        saved: Option<Staged>,
    ) -> Result<()> {
        let mut task = self
            .task(id)
            .ok_or_else(|| HocketError::UnknownTask(id.into()))?;
        task.state = task.state.transition(state)?;
        task.leases = leases;
        let mut added = Default::default();
        if let Some(binding) = task.workspace.as_mut() {
            binding.saved = saved.map(|staged| {
                added = staged.added;
                staged.checkpoint
            });
        }
        task.error = error;
        task.updated_at = now_ms();
        if state.is_terminal() {
            task.schedule_expiry(self.inner.limits.retention);
        }
        if let Some(db) = &self.inner.database {
            self.check_storage()?;
            let db = db.clone();
            task = tokio::task::spawn_blocking(move || db.save(&task, &added).map(|()| task))
                .await
                .map_err(storage)
                .and_then(|result| result)
                .inspect_err(|err| self.stop_on_error(err))?;
        }
        self.inner.store.insert(task);
        Ok(())
    }

    fn record_leases(&self, id: &str, leases: &TaskLeases) {
        let summary = leases.summary();
        let _ = self.inner.store.update(id, |task| task.leases = summary);
    }
}

fn check_result(command: &str, result: &CommandResult, timeout: Duration) -> Result<()> {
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
    fn deadlines_are_independent_of_fifo_and_removed_with_the_task() {
        let mut pending = PendingTasks::default();
        let now = Instant::now();
        let later = now + Duration::from_secs(5);
        for (id, at) in [
            ("first", Some(later)),
            ("unlimited", None),
            ("a", Some(now)),
            ("cancel", Some(now)),
            ("b", Some(now)),
            ("last", Some(later)),
        ] {
            pending.push_back(QueuedTask::new(id.into(), at));
        }
        assert_eq!(pending.next_deadline(), Some(now));
        assert_eq!(pending.remove("cancel").unwrap().id, "cancel");
        assert_eq!(pending.pop_expired(now).unwrap().id, "a");
        assert_eq!(pending.pop_expired(now).unwrap().id, "b");
        assert!(pending.pop_expired(now).is_none());
        assert_eq!(pending.next_deadline(), Some(later));
        assert_eq!(pending.pop_front().unwrap().id, "first");
        assert_eq!(pending.pop_expired(later).unwrap().id, "last");
        assert_eq!(pending.next_deadline(), None);
        assert_eq!(pending.pop_front().unwrap().id, "unlimited");
        assert!(pending.is_empty());
        assert!(pending.positions.is_empty());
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

    #[tokio::test]
    async fn stalled_cleanup_releases_compute_and_shutdown_still_drains() {
        struct SlowRemove {
            backend: PlainWorktreeBackend,
            started: tokio::sync::Notify,
            gate: Mutex<std::sync::mpsc::Receiver<()>>,
        }
        impl WorktreeBackend for SlowRemove {
            fn create(&self, repo: &Path, base: &str, id: &str) -> Result<PathBuf> {
                self.backend.create(repo, base, id)
            }

            fn remove(&self, path: &Path) -> Result<()> {
                self.started.notify_one();
                lock(&self.gate)
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                self.backend.remove(path)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut config = SchedulerConfig::new(dir.path().join("trees"), dir.path().join("out"));
        config.cpu_slots = 1;
        config.io_slots = 1;
        let (release, gate) = std::sync::mpsc::channel();
        let backend = Arc::new(SlowRemove {
            backend: PlainWorktreeBackend::new(&config.worktrees_root).unwrap(),
            started: tokio::sync::Notify::new(),
            gate: Mutex::new(gate),
        });
        let scheduler = TaskScheduler::start(
            config,
            Backends {
                worktree: backend.clone(),
                executor: Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
                llm: Arc::new(MockLlmClient::new()),
                policy: Arc::new(AllowAllPolicy),
            },
        );
        let first = scheduler.submit(spec(&[], 0)).unwrap();
        let wait = Duration::from_secs(5);
        tokio::time::timeout(wait, backend.started.notified())
            .await
            .unwrap();
        assert_eq!(
            scheduler.task(&first).unwrap().leases,
            LeaseSummary::default()
        );
        let mut second = spec(&[], 0);
        second.keep_worktree = true;
        let second = scheduler.submit(second).unwrap();
        scheduler
            .wait_for_state(&second, TaskState::Completed, wait)
            .await
            .unwrap();
        assert!(!scheduler.task(&first).unwrap().state.is_terminal());
        scheduler.begin_shutdown();
        release.send(()).unwrap();
        tokio::time::timeout(wait, scheduler.shutdown())
            .await
            .unwrap();
        assert_eq!(scheduler.task(&first).unwrap().state, TaskState::Cancelled);
        assert!(!scheduler
            .task(&first)
            .unwrap()
            .worktree_path
            .unwrap()
            .exists());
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
