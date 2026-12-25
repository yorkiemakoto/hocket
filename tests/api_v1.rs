mod common;

use std::time::Duration;

use common::{
    get_task_http, http_client, spawn_server, submit_http, wait_for_state_http, wait_until,
    GatedLlm, HarnessBuilder, WAIT,
};
use hocket_core::TaskState;
use hocketd::{ProblemDetails, TaskListResponse, TaskResource};
use serde_json::Value;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn list_paginates_and_filters() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }
    let harness = HarnessBuilder::new().build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    let first = submit_http(&client, &base, &harness.spec(&["echo one"], 0)).await;
    let second = submit_http(&client, &base, &harness.spec(&["echo two"], 0)).await;
    wait_for_state_http(&client, &base, &first, TaskState::Completed).await;
    wait_for_state_http(&client, &base, &second, TaskState::Completed).await;

    let page_one: TaskListResponse = client
        .get(format!("{base}/v1/tasks?limit=1"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("json");
    assert_eq!(page_one.items.len(), 1);
    assert_eq!(page_one.next_cursor.as_deref(), Some("1"));
    let page_two: TaskListResponse = client
        .get(format!("{base}/v1/tasks?limit=1&cursor=1"))
        .send()
        .await
        .expect("list page 2")
        .json()
        .await
        .expect("json");
    assert_eq!(page_two.items.len(), 1);
    assert_eq!(page_two.next_cursor, None);

    let filtered: TaskListResponse = client
        .get(format!("{base}/v1/tasks?state=completed"))
        .send()
        .await
        .expect("filtered")
        .json()
        .await
        .expect("json");
    assert_eq!(filtered.items.len(), 2);

    server.abort();
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_suspended_task_and_stream_events() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }
    let llm = GatedLlm::new();
    let harness = HarnessBuilder::new().llm(llm.clone()).build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    // Task A: watch SSE from suspended_llm to completed.
    let first = submit_http(&client, &base, &harness.spec(&["echo events"], 1)).await;
    wait_for_state_http(&client, &base, &first, TaskState::SuspendedLlm).await;
    wait_until(
        || llm.entered_count() == 1,
        WAIT,
        "first task to enter the LLM client",
    )
    .await;

    let events_client = client.clone();
    let events_url = format!("{base}/v1/tasks/{first}/events");
    let events_task = tokio::spawn(async move {
        let response = events_client
            .get(events_url)
            .send()
            .await
            .expect("events response");
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(content_type.contains("text/event-stream"), "{content_type}");
        response.text().await.expect("events body")
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    llm.release(1);
    let sse = tokio::time::timeout(Duration::from_secs(10), events_task)
        .await
        .expect("sse timeout")
        .expect("sse task");
    assert!(sse.contains("event: task"), "sse: {sse}");
    assert!(sse.contains("\"state\":\"suspended_llm\""), "sse: {sse}");
    assert!(sse.contains("\"state\":\"completed\""), "sse: {sse}");
    wait_for_state_http(&client, &base, &first, TaskState::Completed).await;

    // Task B: cancel while suspended on the LLM call.
    let second = submit_http(&client, &base, &harness.spec(&["echo cancel"], 1)).await;
    wait_for_state_http(&client, &base, &second, TaskState::SuspendedLlm).await;
    wait_until(
        || llm.entered_count() == 2,
        WAIT,
        "second task to enter the LLM client",
    )
    .await;
    assert_eq!(harness.scheduler.ledger().llm().used("mock"), 1);

    let cancel = client
        .post(format!("{base}/v1/tasks/{second}/cancel"))
        .send()
        .await
        .expect("cancel");
    assert_eq!(cancel.status(), reqwest::StatusCode::OK);
    let cancelled: TaskResource = cancel.json().await.expect("cancelled json");
    assert_eq!(cancelled.status.state, TaskState::Cancelled);
    assert!(!cancelled.status.leases.cpu);
    assert!(!cancelled.status.leases.io);
    assert!(cancelled.status.leases.llm_streams.is_empty());
    assert_eq!(harness.scheduler.ledger().llm().used("mock"), 0);
    assert_eq!(harness.scheduler.ledger().cpu_used(), 0);
    assert_eq!(harness.scheduler.ledger().io_used(), 0);
    assert_eq!(harness.scheduler.metrics_snapshot().tasks_cancelled, 1);

    // Cancelling a terminal task is a conflict problem.
    let again = client
        .post(format!("{base}/v1/tasks/{second}/cancel"))
        .send()
        .await
        .expect("cancel again");
    assert_eq!(again.status(), reqwest::StatusCode::CONFLICT);
    let problem: ProblemDetails = again.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("not_cancellable"));

    // The cancelled task is visible through GET and the logs endpoint still works.
    let fetched = get_task_http(&client, &base, &second).await;
    assert_eq!(fetched.status.state, TaskState::Cancelled);
    let stdout = client
        .get(format!("{base}/v1/tasks/{second}/logs/stdout"))
        .send()
        .await
        .expect("stdout")
        .text()
        .await
        .expect("stdout body");
    assert!(stdout.contains("cancel"), "stdout: {stdout}");

    // MCP-like JSON view is not involved here; check openapi path too.
    let openapi: Value = client
        .get(format!("{base}/openapi.json"))
        .send()
        .await
        .expect("openapi")
        .json()
        .await
        .expect("openapi json");
    assert!(openapi["paths"]["/v1/tasks/{id}/cancel"].is_object());

    server.abort();
    harness.shutdown().await;
}
