mod common;

use std::collections::HashMap;
use std::time::Duration;

use common::{http_client, spawn_server, submit_http, wait_until, HarnessBuilder, WAIT};
use hocket_core::{LeaseSummary, TaskState, WorktreeKind};

fn plain() -> HarnessBuilder {
    HarnessBuilder::new()
        .without_repo()
        .worktree_kind(WorktreeKind::Plain)
        .cpu_slots(1)
        .io_slots(1)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_drains_the_queue_and_cancels_all_lease_holders() {
    let h = plain()
        .llm_streams(HashMap::from([("mock".into(), 1)]))
        .build();
    let completed = h.submit(&[], 0);
    h.wait(&completed, TaskState::Completed).await;
    let kept = h.submit_spec(h.spec_keep(&[], 60_000));
    h.wait(&kept, TaskState::SuspendedLlm).await;
    let waiting = h.submit(&[], 60_000);
    wait_until(
        || h.scheduler.metrics_snapshot().llm_queue_waiters == 1,
        WAIT,
        "a queued LLM request",
    )
    .await;
    let running = h.submit(&["sleep 60"], 0);
    h.wait(&running, TaskState::Running).await;
    let queued = h.submit(&[], 0);
    let tail = h.submit(&[], 0);

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(h.shutdown(), h.shutdown());
    })
    .await
    .expect("shutdown must interrupt the command and LLM wait");
    for id in [&kept, &waiting, &running, &queued, &tail] {
        let task = h.scheduler.task(id).unwrap();
        assert_eq!(task.state, TaskState::Cancelled, "{task:?}");
        assert_eq!(task.leases, LeaseSummary::default());
        assert_eq!(h.worktrees_root.join(id).exists(), id == &kept);
    }
    assert!(h.scheduler.task(&queued).unwrap().worktree_path.is_none());
    assert!(h.outputs_root.join(&running).is_dir());
    assert_eq!(
        h.scheduler.task(&completed).unwrap().state,
        TaskState::Completed
    );
    let metrics = h.scheduler.metrics_snapshot();
    assert_eq!(metrics.active_tasks, 0);
    assert_eq!(metrics.queued_tasks, 0);
    assert_eq!(metrics.suspended_tasks, 0);
    assert_eq!(metrics.cpu_slots_used, 0);
    assert_eq!(metrics.io_slots_used, 0);
    assert_eq!(metrics.llm_streams_used, 0);
    assert_eq!(metrics.llm_queue_waiters, 0);
    assert_eq!(metrics.tasks_completed, 1);
    assert_eq!(metrics.tasks_cancelled, 5);
    assert_eq!(metrics.tasks_failed, 0);
}

#[tokio::test]
async fn concurrent_validation_rechecks_idempotency_and_shutdown_before_enqueueing() {
    use hocket_core::{PlainWorktreeBackend, WorktreeBackend};
    use hocketd::CreateTaskResponse;
    use std::path::{Path, PathBuf};
    use std::sync::{mpsc, Arc};

    struct DelayedValidation {
        entered: tokio::sync::mpsc::UnboundedSender<mpsc::Sender<()>>,
        creates: mpsc::Sender<String>,
        inner: PlainWorktreeBackend,
    }

    impl WorktreeBackend for DelayedValidation {
        fn validate_source(&self, _: &Path, _: &str) -> hocket_core::Result<()> {
            let (release, wait) = mpsc::channel();
            self.entered.send(release).unwrap();
            wait.recv_timeout(WAIT).unwrap();
            Ok(())
        }

        fn create(&self, repo: &Path, rev: &str, id: &str) -> hocket_core::Result<PathBuf> {
            self.creates.send(id.to_owned()).unwrap();
            self.inner.create(repo, rev, id)
        }

        fn remove(&self, path: &Path) -> hocket_core::Result<()> {
            self.inner.remove(path)
        }
    }

    let root = tempfile::tempdir().unwrap();
    let (entered, mut pending) = tokio::sync::mpsc::unbounded_channel();
    let (creates, created) = mpsc::channel();
    let h = plain()
        .worktree(Arc::new(DelayedValidation {
            entered,
            creates,
            inner: PlainWorktreeBackend::new(root.path()).unwrap(),
        }))
        .build();
    let (base, server) = spawn_server(h.scheduler.clone()).await;
    let client = http_client();
    let submit = |key: Option<&str>| {
        let mut request = client
            .post(format!("{base}/v1/tasks"))
            .json(&h.spec(&[], 0));
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key);
        }
        tokio::spawn(request.send())
    };
    let mut overlap = async || {
        tokio::time::timeout(WAIT, async {
            (pending.recv().await.unwrap(), pending.recv().await.unwrap())
        })
        .await
        .expect("both requests should enter validation concurrently")
    };
    // Both requests must be inside validation before either can publish a task.
    let first = submit(Some("same"));
    let second = submit(Some("same"));
    let (a, b) = overlap().await;
    assert!(h.scheduler.tasks().is_empty());
    a.send(()).unwrap();
    b.send(()).unwrap();
    let first: CreateTaskResponse = first.await.unwrap().unwrap().json().await.unwrap();
    let second: CreateTaskResponse = second.await.unwrap().unwrap().json().await.unwrap();
    assert_eq!(first.id, second.id);
    h.wait(&first.id, TaskState::Completed).await;

    let keyed = submit(Some("new"));
    let unkeyed = submit(None);
    let (a, b) = overlap().await;
    h.shutdown().await;
    a.send(()).unwrap();
    b.send(()).unwrap();
    for request in [keyed, unkeyed] {
        let response = request.await.unwrap().unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    }
    assert_eq!(h.scheduler.tasks().len(), 1);
    assert!(!root.path().join(&first.id).exists());
    assert_eq!(created.try_iter().collect::<Vec<_>>(), [first.id]);
    server.abort();
}

#[tokio::test]
async fn closed_scheduler_rejects_new_tasks() {
    let h = plain().build();
    let (base, server) = spawn_server(h.scheduler.clone()).await;
    let checked = h.scheduler.prepare_submission(h.spec(&[], 0)).unwrap();
    assert!(h.scheduler.tasks().is_empty());
    h.shutdown().await;
    assert!(matches!(
        checked.enqueue(),
        Err(hocket_core::HocketError::ShuttingDown)
    ));
    h.scheduler.spawn_admission();
    let spec = h.spec(&[], 0);
    assert!(h.scheduler.submit(spec.clone()).is_err());
    let response = http_client()
        .post(format!("{base}/v1/tasks"))
        .json(&spec)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    assert!(h.scheduler.tasks().is_empty());
    server.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_running_command_stops_descendants_and_cleans_up_before_responding() {
    let h = plain().build();
    let (base, server) = spawn_server(h.scheduler.clone()).await;
    let client = http_client();
    let marker = h.dir.path().join("escaped");
    let cmd = format!(
        "(sleep 1; touch '{}') & echo ready > ready; wait",
        marker.display()
    );
    let id = submit_http(&client, &base, &h.spec(&[&cmd], 0)).await;
    let path = h.worktrees_root.join(&id);
    wait_until(|| path.join("ready").exists(), WAIT, "running shell").await;
    let response = client
        .post(format!("{base}/v1/tasks/{id}/cancel"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let task: hocketd::TaskResource = response.json().await.unwrap();
    assert_eq!(task.status.state, TaskState::Cancelled);
    assert!(!path.exists());
    assert_eq!(h.scheduler.ledger().cpu_used(), 0);
    assert_eq!(h.scheduler.ledger().io_used(), 0);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!marker.exists(), "descendant survived cancellation");
    server.abort();
    h.shutdown().await;
}

#[tokio::test]
async fn deadline_includes_queue_time_and_suspended_time() {
    let h = plain().task_timeout(Duration::from_millis(300)).build();
    let blocked = h.scheduler.ledger().try_acquire_compute().unwrap();
    let queued = h.submit(&[], 0);
    let expired = h.wait(&queued, TaskState::Cancelled).await;
    assert!(expired.worktree_path.is_none());
    assert_eq!(expired.error.as_deref(), Some("task deadline exceeded"));
    drop(blocked);

    let id = h.submit(&[], 60_000);
    h.wait(&id, TaskState::SuspendedLlm).await;
    let expired = h.wait(&id, TaskState::Cancelled).await;
    assert_eq!(expired.error.as_deref(), Some("task deadline exceeded"));
    assert_eq!(expired.leases, LeaseSummary::default());
    assert!(!h.worktrees_root.join(&id).exists());
    assert_eq!(h.scheduler.metrics_snapshot().llm_streams_used, 0);
    assert_eq!(h.scheduler.metrics_snapshot().tasks_cancelled, 2);
    h.shutdown().await;
}

#[tokio::test]
async fn dropped_cancel_during_provisioning_still_waits_for_cleanup() {
    use std::path::{Path, PathBuf};
    use std::sync::{mpsc, Arc, Mutex};

    struct DelayedCreate {
        root: PathBuf,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl hocket_core::WorktreeBackend for DelayedCreate {
        fn create(&self, _: &Path, _: &str, id: &str) -> hocket_core::Result<PathBuf> {
            let path = self.root.join(id);
            std::fs::create_dir(&path)?;
            self.release.lock().unwrap().recv_timeout(WAIT).unwrap();
            Ok(path)
        }

        fn remove(&self, path: &Path) -> hocket_core::Result<()> {
            Ok(std::fs::remove_dir(path)?)
        }
    }

    let root = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    let h = plain()
        .worktree(Arc::new(DelayedCreate {
            root: root.path().to_owned(),
            release: Mutex::new(rx),
        }))
        .build();
    let id = h.submit(&["echo must-not-run"], 0);
    let path = root.path().join(&id);
    wait_until(|| path.is_dir(), WAIT, "blocked worktree creation").await;

    // Poll once to request cancellation, then simulate a disconnected client.
    tokio::select! {
        biased;
        _ = h.scheduler.cancel(&id) => panic!("returned while create was still blocked"),
        _ = std::future::ready(()) => {}
    }
    tx.send(()).unwrap();
    let task = h.wait(&id, TaskState::Cancelled).await;
    assert_eq!(task.worktree_path.as_deref(), Some(path.as_path()));
    assert!(!path.exists());
    assert_eq!(task.leases, LeaseSummary::default());
    h.shutdown().await;
    let metrics = h.scheduler.metrics_snapshot();
    assert_eq!(metrics.commands_executed, 0);
    assert_eq!(metrics.tasks_cancelled, 1);
}

#[tokio::test]
async fn shutdown_ends_open_event_streams_and_joins_a_concurrent_cancel() {
    let h = plain().build();
    let (base, server) = spawn_server(h.scheduler.clone()).await;
    let id = h.submit(&[], 60_000);
    h.wait(&id, TaskState::SuspendedLlm).await;
    let events = http_client()
        .get(format!("{base}/v1/tasks/{id}/events"))
        .send()
        .await
        .unwrap();
    let (cancelled, ()) = tokio::join!(biased; h.scheduler.cancel(&id), h.shutdown());
    assert_eq!(cancelled.unwrap().state, TaskState::Cancelled);
    assert_eq!(h.scheduler.metrics_snapshot().tasks_cancelled, 1);
    let body = tokio::time::timeout(Duration::from_secs(5), events.text())
        .await
        .expect("SSE must close")
        .unwrap();
    assert!(body.contains("\"state\":\"cancelled\""));
    server.abort();
}

// A current-thread runtime makes the crash point deterministic. Between
// block_on calls the admission loop cannot dispatch another task.
#[cfg(unix)]
#[test]
fn invalid_roots_leave_durable_admissions_keys_and_history_intact() {
    use common::CountingExecutor;
    use hocket_core::{
        AllowAllPolicy, Backends, HocketError, MockLlmClient, NoopBackend, PlainWorktreeBackend,
        SchedulerConfig, TaskScheduler, TaskSpec, TokioCommandExecutor,
    };
    use std::{fs, os::unix::fs::symlink, path::Path, sync::Arc};

    let dir = tempfile::tempdir().unwrap();
    let trees = dir.path().join("trees");
    let outputs = dir.path().join("outputs");
    let db = dir.path().join("tasks.db");
    let executor =
        CountingExecutor::new(Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))));
    let backends = Backends {
        worktree: Arc::new(PlainWorktreeBackend::new(&trees).unwrap()),
        executor: executor.clone(),
        llm: Arc::new(MockLlmClient::new()),
        policy: Arc::new(AllowAllPolicy),
    };
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let start = |out: &Path, path: &Path| {
        TaskScheduler::start_durable(
            SchedulerConfig::new(&trees, out),
            backends.clone(),
            path.into(),
        )
    };
    let mut spec = TaskSpec::new(dir.path(), "HEAD");
    spec.commands.push("echo once".into());

    let (previous, queued) = {
        let rt = runtime();
        let scheduler = rt.block_on(start(&outputs, &db)).unwrap();
        let id = scheduler.submit_with_key(spec.clone(), "done").unwrap();
        let previous = rt
            .block_on(scheduler.wait_for_state(&id, TaskState::Completed, WAIT))
            .unwrap();
        let queued = scheduler.submit_with_key(spec.clone(), "queued").unwrap();
        assert_eq!(scheduler.task(&queued).unwrap().state, TaskState::Admitted);
        (previous, queued)
    };
    assert_eq!(executor.runs(), 1);
    let database_files = || {
        ["tasks.db", "tasks.db-wal", "tasks.db-shm"].map(|name| {
            let path = dir.path().join(name);
            path.try_exists().unwrap().then(|| fs::read(path).unwrap())
        })
    };
    let before = database_files();
    let rt = runtime();
    let alias = dir.path().join("alias");
    symlink(&trees, &alias).unwrap();
    let fresh = dir.path().join("unused.db");
    for out in [&trees, &alias] {
        for path in [&db, &fresh] {
            assert!(matches!(
                rt.block_on(start(out, path)),
                Err(HocketError::Worktree(_))
            ));
        }
        assert!(database_files() == before);
        assert!(!fresh.exists());
        assert!(!trees.join(&queued).exists());
        assert_eq!(executor.runs(), 1);
    }

    let scheduler = rt.block_on(start(&outputs, &db)).unwrap();
    let different = TaskSpec::new(dir.path(), "HEAD");
    for (key, id) in [("queued", &queued), ("done", &previous.id)] {
        assert_eq!(scheduler.submit_with_key(spec.clone(), key).unwrap(), *id);
        assert!(matches!(
            scheduler.submit_with_key(different.clone(), key),
            Err(HocketError::IdempotencyConflict)
        ));
    }
    rt.block_on(scheduler.wait_for_state(&queued, TaskState::Completed, WAIT))
        .unwrap();
    assert_eq!(
        serde_json::to_value(scheduler.task(&previous.id).unwrap()).unwrap(),
        serde_json::to_value(previous).unwrap()
    );
    assert_eq!(executor.runs(), 2);

    // A rejected fresh submission must not consume its key either.
    let saved = dir.path().join("saved");
    fs::rename(&outputs, &saved).unwrap();
    symlink(&trees, &outputs).unwrap();
    assert!(matches!(
        scheduler.submit_with_key(spec, "new"),
        Err(HocketError::Worktree(_))
    ));
    assert_eq!(scheduler.tasks().len(), 2);
    fs::remove_file(&outputs).unwrap();
    fs::rename(saved, &outputs).unwrap();
    let new = scheduler.submit_with_key(different, "new").unwrap();
    rt.block_on(scheduler.wait_for_state(&new, TaskState::Completed, WAIT))
        .unwrap();
    rt.block_on(scheduler.shutdown());
    assert_eq!(executor.runs(), 2);
}
