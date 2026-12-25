mod common;

use common::{
    get_task_http, http_client, spawn_server, submit_http, wait_for_state_http, HarnessBuilder,
};
use hocket_core::{MetricsSnapshot, TaskState};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn submit_query_and_error_paths() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let harness = HarnessBuilder::new().build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    // POST /tasks returns {id}.
    let spec = harness.spec(&["echo api"], 0);
    let id = submit_http(&client, &base, &spec).await;
    assert!(!id.is_empty());

    // GET /tasks/{id} returns the task and its state.
    let task = wait_for_state_http(&client, &base, &id, TaskState::Completed).await;
    assert_eq!(task.id, id);
    assert_eq!(task.spec.commands, vec!["echo api".to_string()]);
    assert!(task.error.is_none());

    // Unknown task: 404.
    let missing = client
        .get(format!("{base}/tasks/does-not-exist"))
        .send()
        .await
        .expect("get");
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);

    // resume is reserved for SuspendedTool: anything else is 409.
    let resume = client
        .post(format!("{base}/tasks/{id}/resume"))
        .send()
        .await
        .expect("post resume");
    assert_eq!(resume.status(), reqwest::StatusCode::CONFLICT);
    let body: hocketd::ErrorBody = resume.json().await.expect("json");
    assert!(body.error.contains("suspended_tool"), "{body:?}");

    // resume of an unknown task is 404.
    let resume_missing = client
        .post(format!("{base}/tasks/nope/resume"))
        .send()
        .await
        .expect("post resume");
    assert_eq!(resume_missing.status(), reqwest::StatusCode::NOT_FOUND);

    // An invalid spec is rejected before a task exists.
    let mut invalid = harness.spec(&[], 0);
    invalid.base_ref = "  ".to_string();
    let rejected = client
        .post(format!("{base}/tasks"))
        .json(&invalid)
        .send()
        .await
        .expect("post");
    assert_eq!(rejected.status(), reqwest::StatusCode::BAD_REQUEST);

    // GET /metrics reports the finished task.
    let metrics: MetricsSnapshot = client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("get /metrics")
        .json()
        .await
        .expect("json");
    assert_eq!(metrics.tasks_completed, 1);
    assert_eq!(metrics.cpu_slots_total, 4);
    assert_eq!(metrics.io_slots_total, 4);
    assert_eq!(metrics.singleflight_hits, 0);
    assert_eq!(
        get_task_http(&client, &base, &id).await.state,
        TaskState::Completed
    );

    server.abort();
    harness.shutdown().await;
}
