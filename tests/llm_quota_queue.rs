mod common;

use std::collections::HashMap;

use common::{wait_until, GatedLlm, HarnessBuilder, WAIT};
use hocket_core::TaskState;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn llm_quota_queue() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let llm = GatedLlm::new();
    let harness = HarnessBuilder::new()
        .cpu_slots(4)
        .io_slots(4)
        .llm_streams(HashMap::from([("mock".to_string(), 2usize)]))
        .llm(llm.clone())
        .build();

    let ids: Vec<String> = (0..3).map(|_| harness.submit(&[], 1)).collect();
    for id in &ids {
        harness.wait(id, TaskState::SuspendedLlm).await;
    }

    // Two tasks hold a stream, the third one waits for a free stream.
    wait_until(
        || llm.entered_count() == 2,
        WAIT,
        "two tasks to enter the client",
    )
    .await;
    wait_until(
        || harness.scheduler.ledger().llm().waiters("mock") == 1,
        WAIT,
        "the third task to queue for a stream",
    )
    .await;
    assert_eq!(harness.scheduler.ledger().llm().used("mock"), 2);
    assert_eq!(
        harness.scheduler.ledger().cpu_used(),
        0,
        "all three suspended"
    );

    let entered = llm.entered();
    let queued = ids
        .iter()
        .find(|id| !entered.iter().any(|prompt| prompt.contains(id.as_str())))
        .expect("one task never reached the client")
        .clone();
    let queued_task = harness.scheduler.task(&queued).expect("task");
    assert_eq!(queued_task.state, TaskState::SuspendedLlm);
    assert!(
        queued_task.leases.llm_streams.is_empty(),
        "the queued task holds no stream yet"
    );

    // Releasing one stream lets the queued task in.
    llm.release(1);
    wait_until(
        || llm.entered_count() == 3,
        WAIT,
        "the queued task to enter the client",
    )
    .await;
    assert!(llm
        .entered()
        .iter()
        .any(|prompt| prompt.contains(queued.as_str())));
    assert_eq!(harness.scheduler.ledger().llm().waiters("mock"), 0);
    assert_eq!(harness.scheduler.ledger().llm().used("mock"), 2);

    llm.release(4);
    for id in &ids {
        harness.wait(id, TaskState::Completed).await;
    }
    assert_eq!(harness.scheduler.ledger().llm().used("mock"), 0);
    assert_eq!(harness.scheduler.metrics_snapshot().llm_queue_waits, 1);
    harness.shutdown().await;
}
