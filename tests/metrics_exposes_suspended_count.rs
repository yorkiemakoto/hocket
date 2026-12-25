mod common;

use common::{
    http_client, spawn_server, submit_http, wait_for_state_http, wait_until, GatedLlm,
    HarnessBuilder, WAIT,
};
use hocket_core::{MetricsSnapshot, TaskState};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn metrics_exposes_suspended_count() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let llm = GatedLlm::new();
    let harness = HarnessBuilder::new().llm(llm.clone()).build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    let spec = harness.spec(&["echo waiting"], 1);
    let id = submit_http(&client, &base, &spec).await;
    wait_for_state_http(&client, &base, &id, TaskState::SuspendedLlm).await;
    wait_until(
        || harness.scheduler.ledger().llm().used("mock") == 1,
        WAIT,
        "the task to hold an LLM stream",
    )
    .await;

    let metrics: MetricsSnapshot = client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("get /metrics")
        .json()
        .await
        .expect("json");
    assert!(metrics.suspended_tasks > 0, "{metrics:?}");
    assert_eq!(metrics.active_tasks, 1);
    assert_eq!(metrics.cpu_slots_used, 0);
    assert_eq!(metrics.io_slots_used, 0);
    assert_eq!(metrics.llm_streams_used, 1);
    assert_eq!(metrics.llm_streams_total, 2);
    assert_eq!(metrics.llm_providers["mock"].used, 1);

    llm.release(1);
    wait_for_state_http(&client, &base, &id, TaskState::Completed).await;

    let metrics: MetricsSnapshot = client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("get /metrics")
        .json()
        .await
        .expect("json");
    assert_eq!(metrics.suspended_tasks, 0);
    assert_eq!(metrics.active_tasks, 0);
    assert_eq!(metrics.tasks_completed, 1);
    assert_eq!(metrics.llm_streams_used, 0);

    server.abort();
    harness.shutdown().await;
}
