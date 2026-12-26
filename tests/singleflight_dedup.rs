mod common;

use std::sync::Arc;

use common::{wait_until, CountingExecutor, HarnessBuilder, SharedWorktree, WAIT};
use hocket_core::{GitCliBackend, NoopBackend, TaskState, TokioCommandExecutor, WorktreeBackend};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn singleflight_dedup() {
    // Two tasks share one workspace, so argv and cwd are identical and the
    // singleflight key matches. The executor gate keeps the leader in flight
    // until the second task has joined it.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let inner = Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend)));
    let executor = CountingExecutor::gated(inner, gate);

    let harness = HarnessBuilder::new()
        .without_repo()
        .shared_worktree()
        .cpu_slots(4)
        .io_slots(4)
        .executor(executor.clone())
        .build();

    let first = harness.submit(&["echo shared-work"], 0);
    let second = harness.submit(&["echo shared-work"], 0);

    wait_until(
        || harness.scheduler.metrics().singleflight_hits() >= 1,
        WAIT,
        "the second task to join the first",
    )
    .await;
    assert_eq!(executor.runs(), 1, "only the leader may execute");

    executor.release(1);
    let first_task = harness.wait(&first, TaskState::Completed).await;
    let second_task = harness.wait(&second, TaskState::Completed).await;

    assert_eq!(executor.runs(), 1, "the duplicate must not execute again");
    let snapshot = harness.scheduler.metrics_snapshot();
    assert_eq!(snapshot.singleflight_hits, 1);
    assert_eq!(snapshot.singleflight_misses, 1);
    assert_eq!(snapshot.commands_executed, 1);

    // Both tasks still get their own persisted output.
    for task in [&first_task, &second_task] {
        let output_dir = task.output_dir.as_ref().expect("output dir");
        let stdout = std::fs::read_to_string(output_dir.join("stdout.log")).expect("stdout.log");
        assert!(stdout.contains("shared-work"), "stdout.log: {stdout}");
    }

    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_git_workspace_only_joins_commands_with_matching_state() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = common::init_repo(dir.path());
    let linked = GitCliBackend::new(dir.path().join("worktrees"))
        .expect("backend")
        .create(&repo, "HEAD", "shared")
        .expect("linked worktree");
    let executor = CountingExecutor::gated(
        Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
        Arc::new(tokio::sync::Semaphore::new(0)),
    );
    let harness = HarnessBuilder::new()
        .without_repo()
        .worktree(SharedWorktree::new(linked.join("nested")))
        .executor(executor.clone())
        .build();

    let first = harness.submit(&["true"], 0);
    wait_until(|| executor.runs() == 1, WAIT, "first leader").await;

    // The first leader is still running. A change outside the shared cwd
    // must split off a new leader, which the next identical call can join.
    std::fs::write(linked.join("README.md"), "changed").expect("edit tracked file");
    let second = harness.submit(&["true"], 0);
    let third = harness.submit(&["true"], 0);
    let metrics = harness.scheduler.metrics();
    wait_until(
        || executor.runs() as u64 + metrics.singleflight_hits() == 3,
        WAIT,
        "all commands to run or join",
    )
    .await;
    assert_eq!(executor.runs(), 2);
    assert_eq!(metrics.singleflight_hits(), 1);
    executor.release(2);
    for id in [&first, &second, &third] {
        harness.wait(id, TaskState::Completed).await;
    }
    harness.shutdown().await;
}
