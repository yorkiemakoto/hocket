mod common;

use std::sync::Arc;

use common::{wait_until, CountingExecutor, HarnessBuilder, WAIT};
use hocket_core::{NoopBackend, TaskState, TokioCommandExecutor};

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
