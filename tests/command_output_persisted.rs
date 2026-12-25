mod common;

use common::{
    get_task_http, http_client, spawn_server, submit_http, wait_for_state_http, HarnessBuilder,
};
use hocket_core::TaskState;
use hocketd::ProblemDetails;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn command_output_persisted() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let harness = HarnessBuilder::new().build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    let spec = harness.spec(&["echo hello-hocket", "echo oops >&2"], 0);
    let id = submit_http(&client, &base, &spec).await;
    let task = wait_for_state_http(&client, &base, &id, TaskState::Completed).await;
    assert_eq!(task.id, id);
    assert_eq!(task.spec.commands, spec.commands);

    let stdout_response = client
        .get(format!("{base}/v1/tasks/{id}/logs/stdout"))
        .send()
        .await
        .expect("get stdout log");
    assert_eq!(stdout_response.status(), reqwest::StatusCode::OK);
    let stdout = stdout_response.text().await.expect("stdout body");
    assert!(stdout.contains("hello-hocket"), "stdout: {stdout}");
    assert!(stdout.contains("=== command:"), "stdout: {stdout}");

    let stderr = client
        .get(format!("{base}/v1/tasks/{id}/logs/stderr"))
        .send()
        .await
        .expect("get stderr log")
        .text()
        .await
        .expect("stderr body");
    assert!(stderr.contains("oops"), "stderr: {stderr}");

    // A task that skipped the LLM step has no llm log.
    let llm = client
        .get(format!("{base}/v1/tasks/{id}/logs/llm"))
        .send()
        .await
        .expect("get llm log");
    assert_eq!(llm.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(
        llm.headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
    let problem: ProblemDetails = llm.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("log_not_found"));

    // The task record keeps pointing at the same task.
    let fetched = get_task_http(&client, &base, &id).await;
    assert_eq!(fetched.status.state, TaskState::Completed);

    server.abort();
    harness.shutdown().await;
}
