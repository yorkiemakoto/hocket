#![allow(dead_code)]

//! Shared harness for the Hocket integration tests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use hocket_core::{
    build_worktree_backend, AllowAllPolicy, Backends, CommandExecutor, CommandResult, HocketError,
    IsolationBackend, LlmClient, MockLlmClient, NoopBackend, Result, SchedulerConfig, Task, TaskId,
    TaskScheduler, TaskSpec, TaskState, TokioCommandExecutor, WorktreeBackend, WorktreeKind,
};
use hocketd::{AppState, TaskResource};

/// How long tests wait for a state or a condition.
pub const WAIT: Duration = Duration::from_secs(30);

/// Whether a git binary is available on this host.
pub fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

pub fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        // The opt-in provider runs in the harness process only.
        .env_remove("DEEPSEEK_API_KEY")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("git stdout")
}

/// Create a repository with one commit and return its canonical path.
pub fn init_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).expect("repo dir");
    git(&repo, &["init", "--quiet", "--initial-branch=main"]);
    git(&repo, &["config", "user.email", "hocket@example.com"]);
    git(&repo, &["config", "user.name", "Hocket Test"]);
    std::fs::write(
        repo.join("README.md"),
        "hocket
",
    )
    .expect("write README");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "init"]);
    std::fs::canonicalize(repo).expect("canonical repo")
}

/// Poll until the predicate holds, or panic with context.
pub async fn wait_until<F: FnMut() -> bool>(mut predicate: F, timeout: Duration, what: &str) {
    let deadline = Instant::now() + timeout;
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A scheduler wired to test doubles, plus the temporary directory it works in.
pub struct Harness {
    /// The scheduler under test.
    pub scheduler: TaskScheduler,
    /// Temporary directory holding the repo, worktrees and outputs.
    pub dir: tempfile::TempDir,
    /// Repository tasks are created from.
    pub repo: PathBuf,
    /// Directory that holds one worktree per task.
    pub worktrees_root: PathBuf,
    /// Directory that holds one output directory per task.
    pub outputs_root: PathBuf,
}

impl Harness {
    /// A spec with the harness repository and the mock provider.
    pub fn spec(&self, commands: &[&str], llm_wait_ms: u64) -> TaskSpec {
        TaskSpec {
            repo: self.repo.clone(),
            base_ref: "HEAD".to_string(),
            commands: commands.iter().map(|c| c.to_string()).collect(),
            llm_provider: "mock".to_string(),
            llm_wait_ms,
            keep_worktree: false,
        }
    }

    /// A spec that keeps its worktree after a successful run.
    pub fn spec_keep(&self, commands: &[&str], llm_wait_ms: u64) -> TaskSpec {
        TaskSpec {
            keep_worktree: true,
            ..self.spec(commands, llm_wait_ms)
        }
    }

    /// Submit a task built from the given commands.
    pub fn submit(&self, commands: &[&str], llm_wait_ms: u64) -> TaskId {
        self.submit_spec(self.spec(commands, llm_wait_ms))
    }

    /// Submit an explicit spec.
    pub fn submit_spec(&self, spec: TaskSpec) -> TaskId {
        self.scheduler.submit(spec).expect("submit")
    }

    /// Wait for a task to reach a state.
    pub async fn wait(&self, id: &str, state: TaskState) -> Task {
        self.scheduler
            .wait_for_state(id, state, WAIT)
            .await
            .unwrap_or_else(|err| {
                let cause = self.scheduler.task(id).and_then(|task| task.error);
                panic!("waiting for {id} to reach {state}: {err} (task error {cause:?})")
            })
    }

    /// Stop the scheduler.
    pub async fn shutdown(&self) {
        self.scheduler.shutdown().await;
    }
}

/// Builder for a Harness.
#[derive(Default)]
pub struct HarnessBuilder {
    cpu_slots: usize,
    io_slots: usize,
    llm_streams: HashMap<String, usize>,
    llm: Option<Arc<dyn LlmClient>>,
    worktree: Option<Arc<dyn WorktreeBackend>>,
    worktree_kind: Option<WorktreeKind>,
    executor: Option<Arc<dyn CommandExecutor>>,
    gate_remove: Option<Arc<BlockingGate>>,
    shared_worktree: bool,
    with_repo: bool,
    llm_timeout: Duration,
    task_timeout: Option<Duration>,
}

impl HarnessBuilder {
    /// Defaults: 4 CPU slots, 4 I/O slots, 2 mock streams, a git repository
    /// and a 30s LLM call timeout.
    pub fn new() -> Self {
        Self {
            cpu_slots: 4,
            io_slots: 4,
            llm_streams: HashMap::from([("mock".to_string(), 2usize)]),
            with_repo: true,
            llm_timeout: Duration::from_secs(30),
            ..Self::default()
        }
    }

    /// CPU slots shared by all tasks.
    pub fn cpu_slots(mut self, slots: usize) -> Self {
        self.cpu_slots = slots;
        self
    }

    /// I/O slots shared by all tasks.
    pub fn io_slots(mut self, slots: usize) -> Self {
        self.io_slots = slots;
        self
    }

    /// Per provider LLM stream quota.
    pub fn llm_streams(mut self, streams: HashMap<String, usize>) -> Self {
        self.llm_streams = streams;
        self
    }

    /// Inject an LLM client.
    pub fn llm(mut self, client: Arc<dyn LlmClient>) -> Self {
        self.llm = Some(client);
        self
    }

    /// Inject a worktree backend.
    pub fn worktree(mut self, backend: Arc<dyn WorktreeBackend>) -> Self {
        self.worktree = Some(backend);
        self
    }

    /// Pick the built-in worktree backend.
    pub fn worktree_kind(mut self, kind: WorktreeKind) -> Self {
        self.worktree_kind = Some(kind);
        self
    }

    /// Inject a command executor.
    pub fn executor(mut self, executor: Arc<dyn CommandExecutor>) -> Self {
        self.executor = Some(executor);
        self
    }

    /// Block worktree removal until the gate is opened.
    pub fn gate_remove(mut self, gate: Arc<BlockingGate>) -> Self {
        self.gate_remove = Some(gate);
        self
    }

    /// Give every task the same workspace path.
    pub fn shared_worktree(mut self) -> Self {
        self.shared_worktree = true;
        self
    }

    /// Do not create a git repository.
    pub fn without_repo(mut self) -> Self {
        self.with_repo = false;
        self
    }

    /// Timeout for one LLM call.
    pub fn llm_timeout(mut self, timeout: Duration) -> Self {
        self.llm_timeout = timeout;
        self
    }

    /// Time budget including queueing.
    pub fn task_timeout(mut self, timeout: Duration) -> Self {
        self.task_timeout = Some(timeout);
        self
    }

    /// Build the harness and start the scheduler.
    pub fn build(self) -> Harness {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = if self.with_repo {
            init_repo(dir.path())
        } else {
            dir.path().join("repo-unused")
        };
        let worktrees_root = dir.path().join("worktrees");
        let outputs_root = dir.path().join("outputs");

        let backend: Arc<dyn WorktreeBackend> = if self.shared_worktree {
            SharedWorktree::new(dir.path().join("shared"))
        } else if let Some(backend) = self.worktree {
            backend
        } else {
            build_worktree_backend(
                self.worktree_kind.unwrap_or(WorktreeKind::Auto),
                &worktrees_root,
            )
            .expect("worktree backend")
        };
        let backend: Arc<dyn WorktreeBackend> = match self.gate_remove {
            Some(gate) => GatedRemoveWorktree::new(backend, gate),
            None => backend,
        };

        let executor: Arc<dyn CommandExecutor> = self.executor.unwrap_or_else(|| {
            Arc::new(TokioCommandExecutor::new(
                Arc::new(NoopBackend) as Arc<dyn IsolationBackend>
            ))
        });
        let llm: Arc<dyn LlmClient> = self.llm.unwrap_or_else(|| Arc::new(MockLlmClient::new()));

        let config = SchedulerConfig {
            cpu_slots: self.cpu_slots,
            io_slots: self.io_slots,
            llm_streams: self.llm_streams,
            worktrees_root: worktrees_root.clone(),
            outputs_root: outputs_root.clone(),
            command_timeout: Duration::from_secs(30),
            llm_timeout: self.llm_timeout,
            task_timeout: self.task_timeout,
        };
        let scheduler = TaskScheduler::start(
            config,
            Backends {
                worktree: backend,
                executor,
                llm,
                policy: Arc::new(AllowAllPolicy),
            },
        );

        Harness {
            scheduler,
            dir,
            repo,
            worktrees_root,
            outputs_root,
        }
    }
}

/// An LLM client that records every call and blocks until a permit is released.
pub struct GatedLlm {
    entered: Mutex<Vec<String>>,
    permits: Arc<tokio::sync::Semaphore>,
}

impl GatedLlm {
    /// A client with a closed gate.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: Mutex::new(Vec::new()),
            permits: Arc::new(tokio::sync::Semaphore::new(0)),
        })
    }

    /// Prompts of every call that reached the client, in order.
    pub fn entered(&self) -> Vec<String> {
        self.entered.lock().expect("lock").clone()
    }

    /// Number of calls that reached the client.
    pub fn entered_count(&self) -> usize {
        self.entered.lock().expect("lock").len()
    }

    /// Let the given number of blocked calls return.
    pub fn release(&self, count: usize) {
        self.permits.add_permits(count);
    }
}

#[async_trait]
impl LlmClient for GatedLlm {
    async fn complete(&self, provider: &str, prompt: &str) -> Result<String> {
        self.entered
            .lock()
            .expect("lock")
            .push(format!("{provider}|{prompt}"));
        let permit = self.permits.acquire().await.expect("gate closed");
        permit.forget();
        Ok(format!("gated completion from {provider}"))
    }
}

/// An LLM client whose call never returns, so only a timeout can end it.
#[derive(Default)]
pub struct HangingLlm {
    entered: Mutex<Vec<String>>,
}

impl HangingLlm {
    /// A client that hangs on every call.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Number of calls that reached the client.
    pub fn entered_count(&self) -> usize {
        self.entered.lock().expect("lock").len()
    }
}

#[async_trait]
impl LlmClient for HangingLlm {
    async fn complete(&self, provider: &str, prompt: &str) -> Result<String> {
        self.entered
            .lock()
            .expect("lock")
            .push(format!("{provider}|{prompt}"));
        std::future::pending::<()>().await;
        Ok(String::new())
    }
}

/// An LLM client that fails every call.
pub struct FailingLlm {
    message: String,
    entered: Mutex<usize>,
}

impl FailingLlm {
    /// A client that fails with the given message.
    pub fn new(message: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            message: message.into(),
            entered: Mutex::new(0),
        })
    }

    /// Number of calls that reached the client.
    pub fn entered_count(&self) -> usize {
        *self.entered.lock().expect("lock")
    }
}

#[async_trait]
impl LlmClient for FailingLlm {
    async fn complete(&self, provider: &str, _prompt: &str) -> Result<String> {
        *self.entered.lock().expect("lock") += 1;
        Err(HocketError::Llm(format!("{} ({provider})", self.message)))
    }
}

/// Wraps an executor, counts real executions and can block them.
pub struct CountingExecutor {
    inner: Arc<dyn CommandExecutor>,
    runs: Arc<AtomicUsize>,
    gate: Option<Arc<tokio::sync::Semaphore>>,
}

impl CountingExecutor {
    /// Count executions without blocking.
    pub fn new(inner: Arc<dyn CommandExecutor>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            runs: Arc::new(AtomicUsize::new(0)),
            gate: None,
        })
    }

    /// Count executions and block each one until a permit is released.
    pub fn gated(inner: Arc<dyn CommandExecutor>, gate: Arc<tokio::sync::Semaphore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            runs: Arc::new(AtomicUsize::new(0)),
            gate: Some(gate),
        })
    }

    /// Number of executions that reached the executor.
    pub fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }

    /// Let the given number of blocked executions continue.
    pub fn release(&self, count: usize) {
        if let Some(gate) = &self.gate {
            gate.add_permits(count);
        }
    }
}

#[async_trait]
impl CommandExecutor for CountingExecutor {
    async fn run(
        &self,
        scope: &str,
        worktree: &Path,
        command: &str,
        output_dir: &Path,
        timeout: Duration,
    ) -> Result<CommandResult> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.gate {
            let permit = gate.acquire().await.expect("gate closed");
            permit.forget();
        }
        self.inner
            .run(scope, worktree, command, output_dir, timeout)
            .await
    }
}

/// A worktree backend that hands every task the same directory and never
/// removes it, so two tasks can share a cwd.
pub struct SharedWorktree {
    path: PathBuf,
}

impl SharedWorktree {
    /// Create the shared directory.
    pub fn new(path: impl Into<PathBuf>) -> Arc<Self> {
        let path = path.into();
        std::fs::create_dir_all(&path).expect("shared worktree");
        Arc::new(Self { path })
    }
}

impl WorktreeBackend for SharedWorktree {
    fn create(&self, _repo: &Path, _base_ref: &str, _task_id: &str) -> Result<PathBuf> {
        Ok(self.path.clone())
    }

    fn remove(&self, _path: &Path) -> Result<()> {
        Ok(())
    }
}

/// A blocking gate for code that runs on a blocking thread.
#[derive(Default)]
pub struct BlockingGate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl BlockingGate {
    /// A closed gate.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Block until the gate is opened.
    pub fn wait(&self) {
        let mut open = self.open.lock().expect("lock");
        while !*open {
            open = self.changed.wait(open).expect("condvar");
        }
    }

    /// Open the gate and wake every waiter.
    pub fn open(&self) {
        let mut open = self.open.lock().expect("lock");
        *open = true;
        self.changed.notify_all();
    }
}

/// Wraps a worktree backend and blocks removal until the gate opens.
pub struct GatedRemoveWorktree {
    inner: Arc<dyn WorktreeBackend>,
    gate: Arc<BlockingGate>,
}

impl GatedRemoveWorktree {
    /// Wrap the backend.
    pub fn new(inner: Arc<dyn WorktreeBackend>, gate: Arc<BlockingGate>) -> Arc<Self> {
        Arc::new(Self { inner, gate })
    }
}

impl WorktreeBackend for GatedRemoveWorktree {
    fn validate_source(&self, repo: &Path, base_ref: &str) -> Result<()> {
        self.inner.validate_source(repo, base_ref)
    }

    fn create_from_root(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        self.inner.create_from_root(repo, base_ref, task_id)
    }

    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        self.inner.create(repo, base_ref, task_id)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        self.gate.wait();
        self.inner.remove(path)
    }
}

/// Start the daemon on an ephemeral port and return its base URL.
pub async fn spawn_server(scheduler: TaskScheduler) -> (String, tokio::task::JoinHandle<()>) {
    spawn_server_with_state(AppState::new(scheduler)).await
}

/// Start the daemon with explicit state (for example MCP enabled).
pub async fn spawn_server_with_state(state: AppState) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        hocketd::serve_listener(listener, state)
            .await
            .expect("serve");
    });
    (format!("http://{addr}"), handle)
}

/// An HTTP client for the daemon.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::new()
}

/// POST /v1/tasks and return the new task id.
pub async fn submit_http(client: &reqwest::Client, base: &str, spec: &TaskSpec) -> TaskId {
    let response = client
        .post(format!("{base}/v1/tasks"))
        .json(spec)
        .send()
        .await
        .expect("post /v1/tasks");
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let body: hocketd::CreateTaskResponse = response.json().await.expect("json");
    body.id
}

/// GET /v1/tasks/{id}.
pub async fn get_task_http(client: &reqwest::Client, base: &str, id: &str) -> TaskResource {
    client
        .get(format!("{base}/v1/tasks/{id}"))
        .send()
        .await
        .expect("get task")
        .json()
        .await
        .expect("json")
}

/// Poll GET /v1/tasks/{id} until the task reaches a state.
pub async fn wait_for_state_http(
    client: &reqwest::Client,
    base: &str,
    id: &str,
    state: TaskState,
) -> TaskResource {
    let deadline = Instant::now() + WAIT;
    loop {
        let task = get_task_http(client, base, id).await;
        if task.status.state == state {
            return task;
        }
        assert!(
            !task.status.state.is_terminal(),
            "task {id} ended in {} while waiting for {state}: {:?}",
            task.status.state,
            task.status.error
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {id} to reach {state}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
