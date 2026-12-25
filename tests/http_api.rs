mod common;

use common::{get_task_http, http_client, spawn_server, wait_for_state_http, HarnessBuilder};
use hocket_core::{MetricsSnapshot, TaskState};
use hocketd::{CreateTaskResponse, ProblemDetails, TaskListResponse};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn submit_query_and_error_paths() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let harness = HarnessBuilder::new().build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    // POST /v1/tasks returns 202 + Location + {id, state}.
    let spec = harness.spec(&["echo api"], 0);
    let created = client
        .post(format!("{base}/v1/tasks"))
        .json(&spec)
        .send()
        .await
        .expect("post /v1/tasks");
    assert_eq!(created.status(), reqwest::StatusCode::ACCEPTED);
    let location = created
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("Location header")
        .to_string();
    let created_body: CreateTaskResponse = created.json().await.expect("json");
    let id = created_body.id.clone();
    assert_eq!(location, format!("/v1/tasks/{id}"));

    // GET /v1/tasks/{id} returns the task resource.
    let task = wait_for_state_http(&client, &base, &id, TaskState::Completed).await;
    assert_eq!(task.id, id);
    assert_eq!(task.spec.commands, vec!["echo api".to_string()]);
    assert!(task.status.error.is_none());

    // Unknown task: 404 with RFC 9457 problem details.
    let missing = client
        .get(format!("{base}/v1/tasks/does-not-exist"))
        .send()
        .await
        .expect("get");
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(
        missing
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
    let problem: ProblemDetails = missing.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("unknown_task"));
    assert_eq!(problem.status, 404);
    assert!(problem.type_uri.ends_with("/unknown_task"));

    // resume is reserved for SuspendedTool: anything else is 409.
    let resume = client
        .post(format!("{base}/v1/tasks/{id}/resume"))
        .send()
        .await
        .expect("post resume");
    assert_eq!(resume.status(), reqwest::StatusCode::CONFLICT);
    let body: ProblemDetails = resume.json().await.expect("json");
    assert!(body.detail.contains("suspended_tool"), "{body:?}");

    // resume of an unknown task is 404.
    let resume_missing = client
        .post(format!("{base}/v1/tasks/nope/resume"))
        .send()
        .await
        .expect("post resume");
    assert_eq!(resume_missing.status(), reqwest::StatusCode::NOT_FOUND);

    // An invalid spec is rejected synchronously with 400 problem details.
    let mut invalid = harness.spec(&[], 0);
    invalid.base_ref = "  ".to_string();
    let rejected = client
        .post(format!("{base}/v1/tasks"))
        .json(&invalid)
        .send()
        .await
        .expect("post");
    assert_eq!(rejected.status(), reqwest::StatusCode::BAD_REQUEST);
    let problem: ProblemDetails = rejected.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("invalid_spec"));

    // Malformed JSON is also a problem document, not an axum plain-text body.
    let malformed = client
        .post(format!("{base}/v1/tasks"))
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .expect("post malformed");
    assert!(matches!(
        malformed.status(),
        reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::UNPROCESSABLE_ENTITY
    ));
    assert_eq!(
        malformed
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
    let _: ProblemDetails = malformed.json().await.expect("problem json");

    // Unknown route and method are JSON problems too.
    let unknown_route = client
        .get(format!("{base}/v1/nope"))
        .send()
        .await
        .expect("get");
    assert_eq!(unknown_route.status(), reqwest::StatusCode::NOT_FOUND);
    let problem: ProblemDetails = unknown_route.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("route_not_found"));

    // Idempotency: same key + same body returns the same task; different body conflicts.
    let idem_spec = harness.spec(&["echo idempotent"], 0);
    let first = client
        .post(format!("{base}/v1/tasks"))
        .header("Idempotency-Key", "test-key-1")
        .json(&idem_spec)
        .send()
        .await
        .expect("idempotent post");
    assert_eq!(first.status(), reqwest::StatusCode::ACCEPTED);
    let first_body: CreateTaskResponse = first.json().await.expect("json");
    let replay = client
        .post(format!("{base}/v1/tasks"))
        .header("Idempotency-Key", "test-key-1")
        .json(&idem_spec)
        .send()
        .await
        .expect("idempotent replay");
    assert_eq!(replay.status(), reqwest::StatusCode::ACCEPTED);
    let replay_body: CreateTaskResponse = replay.json().await.expect("json");
    assert_eq!(replay_body.id, first_body.id);

    let mut different = idem_spec.clone();
    different.commands = vec!["echo other".to_string()];
    let conflict = client
        .post(format!("{base}/v1/tasks"))
        .header("Idempotency-Key", "test-key-1")
        .json(&different)
        .send()
        .await
        .expect("idempotent conflict");
    assert_eq!(conflict.status(), reqwest::StatusCode::CONFLICT);
    let problem: ProblemDetails = conflict.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("idempotency_conflict"));

    let empty_key = client
        .post(format!("{base}/v1/tasks"))
        .header("Idempotency-Key", "")
        .json(&idem_spec)
        .send()
        .await
        .expect("empty key");
    assert_eq!(empty_key.status(), reqwest::StatusCode::BAD_REQUEST);

    // Wait for the idempotent task to finish so shutdown is clean.
    wait_for_state_http(&client, &base, &first_body.id, TaskState::Completed).await;

    // List endpoint supports state filter and cursor pagination.
    let list: TaskListResponse = client
        .get(format!("{base}/v1/tasks?state=completed&limit=1"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.next_cursor.as_deref(), Some("1"));
    let second_page: TaskListResponse = client
        .get(format!("{base}/v1/tasks?state=completed&limit=1&cursor=1"))
        .send()
        .await
        .expect("list page 2")
        .json()
        .await
        .expect("list page 2 json");
    assert_eq!(second_page.items.len(), 1);
    assert_eq!(second_page.next_cursor, None);

    let bad_query = client
        .get(format!("{base}/v1/tasks?state=bogus"))
        .send()
        .await
        .expect("bad query");
    assert_eq!(bad_query.status(), reqwest::StatusCode::BAD_REQUEST);
    let problem: ProblemDetails = bad_query.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("invalid_query"));

    // Health and OpenAPI document.
    let health: hocketd::HealthResponse = client
        .get(format!("{base}/v1/healthz"))
        .send()
        .await
        .expect("health")
        .json()
        .await
        .expect("health json");
    assert_eq!(health.status, "ok");
    let openapi: serde_json::Value = client
        .get(format!("{base}/openapi.json"))
        .send()
        .await
        .expect("openapi")
        .json()
        .await
        .expect("openapi json");
    assert_eq!(openapi["openapi"], "3.1.0");
    assert!(openapi["paths"]["/v1/tasks"].is_object());

    // GET /metrics reports the finished tasks.
    let metrics: MetricsSnapshot = client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("get /metrics")
        .json()
        .await
        .expect("json");
    assert_eq!(metrics.tasks_completed, 2);
    assert_eq!(metrics.tasks_cancelled, 0);
    assert_eq!(metrics.cpu_slots_total, 4);
    assert_eq!(metrics.io_slots_total, 4);
    assert_eq!(metrics.singleflight_hits, 0);
    assert_eq!(
        get_task_http(&client, &base, &id).await.status.state,
        TaskState::Completed
    );

    server.abort();
    harness.shutdown().await;
}
