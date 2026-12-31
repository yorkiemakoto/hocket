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

    // Resumption can be shorter than a polling interval. Observe both
    // checkpoints and verify the ledger while removal is still gated.
    let mut events = harness.scheduler.store().subscribe();
    llm.release(1);
    let transitions = tokio::time::timeout(WAIT, async {
        let mut snapshots = Vec::new();
        while snapshots.len() < 2 {
            let task = events.recv().await.unwrap();
            if task.id == id && task.state == TaskState::Running {
                snapshots.push(task.leases);
            }
        }
        (snapshots, harness.scheduler.ledger().snapshot())
    })
    .await;
    gate.open();
    let (leases, ledger) = transitions.unwrap();
    assert!(leases[0].cpu && leases[0].io);
    assert!(leases[0].llm_streams.is_empty());
    assert_eq!(leases[1], hocket_core::LeaseSummary::default());
    assert_eq!(ledger.cpu_slots_used, 0);
    assert_eq!(ledger.io_slots_used, 0);
    assert_eq!(ledger.llm_streams_used, 0);

    let completed = harness.wait(&id, TaskState::Completed).await;
    assert!(completed.error.is_none());
    assert_eq!(harness.scheduler.ledger().cpu_used(), 0);
    harness.shutdown().await;
}
