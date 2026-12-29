mod common;

use std::collections::HashMap;

use common::{wait_until, BlockingGate, GatedLlm, HarnessBuilder, WAIT};
use hocket_core::TaskState;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn suspend_releases_cpu_slot() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let llm = GatedLlm::new();
    let gate = BlockingGate::new();
    let harness = HarnessBuilder::new()
        .cpu_slots(2)
        .io_slots(2)
        .llm_streams(HashMap::from([("mock".to_string(), 2usize)]))
        .llm(llm.clone())
        .gate_remove(gate.clone())
        .build();

    let id = harness.submit(&["echo before-suspend"], 1);
    wait_until(
        || llm.entered_count() == 1,
        WAIT,
        "the task to enter the LLM client",
    )
    .await;

    // SuspendedLlm is also visible while waiting for the stream. Take the
    // lease snapshot only after the client actually holds it.
    let suspended = harness.scheduler.task(&id).expect("task");
    assert_eq!(suspended.state, TaskState::SuspendedLlm);
    assert!(!suspended.leases.cpu, "cpu lease must be dropped");
    assert!(!suspended.leases.io, "io lease must be dropped");
    assert_eq!(suspended.leases.llm_streams, vec!["mock".to_string()]);
    assert_eq!(harness.scheduler.ledger().cpu_used(), 0);
    assert_eq!(harness.scheduler.ledger().io_used(), 0);
    assert_eq!(harness.scheduler.ledger().llm().used("mock"), 1);
    assert_eq!(llm.entered_count(), 1, "the client is holding the stream");

    // Let the LLM call return. The task re-acquires compute; the gated worktree
    // removal keeps it in Running long enough to observe the leases.
    llm.release(1);
    wait_until(
        || harness.scheduler.ledger().cpu_used() > 0,
        WAIT,
        "cpu slot to be reacquired",
    )
    .await;

    let resumed = harness.wait(&id, TaskState::Running).await;
    assert!(resumed.leases.cpu && resumed.leases.io);
    assert!(resumed.leases.llm_streams.is_empty());
    assert_eq!(harness.scheduler.ledger().llm().used("mock"), 0);

    gate.open();
    let completed = harness.wait(&id, TaskState::Completed).await;
    assert!(completed.error.is_none());
    assert_eq!(harness.scheduler.ledger().cpu_used(), 0);
    harness.shutdown().await;
}
