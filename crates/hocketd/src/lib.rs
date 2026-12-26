//! HTTP surface of the Hocket daemon.
//!
//! Versioned v1 API with RFC 9457 problem details, idempotent submissions,
//! paginated listing, cancellation, log access and an SSE state stream. The
//! OpenAPI document is served at `/openapi.json`; an optional stateless MCP
//! endpoint is mounted at `/mcp` when the daemon enables MCP.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::{self, Stream};
use hocket_core::scheduler::PreparedSubmission;
use hocket_core::{HocketError, MetricsSnapshot, Task, TaskScheduler, TaskSpec, TaskState};
use serde::Deserialize;
use serde_json::value::RawValue;

pub mod dto;
pub mod mcp;
pub mod problem;

pub use dto::{
    CreateTaskResponse, HealthResponse, ResumeResponse, TaskListResponse, TaskResource, TaskStatus,
};
pub use problem::{ApiError, ProblemDetails};

const OPENAPI_JSON: &str = include_str!("../../../openapi.json");

#[derive(Debug, Clone)]
struct IdempotencyEntry {
    fingerprint: String,
    task_id: String,
}

/// Shared daemon state.
#[derive(Clone)]
pub struct AppState {
    /// The scheduler every handler talks to.
    pub scheduler: TaskScheduler,
    /// Whether the MCP endpoint is mounted at `/mcp`.
    pub mcp_enabled: bool,
    idempotency: Arc<Mutex<HashMap<String, IdempotencyEntry>>>,
}

impl AppState {
    /// Build state with MCP disabled and an empty idempotency table.
    pub fn new(scheduler: TaskScheduler) -> Self {
        Self {
            scheduler,
            mcp_enabled: false,
            idempotency: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Enable or disable the MCP endpoint.
    pub fn with_mcp(mut self, enabled: bool) -> Self {
        self.mcp_enabled = enabled;
        self
    }

    async fn prepare_submission(&self, spec: TaskSpec) -> Result<PreparedSubmission, ApiError> {
        let scheduler = self.scheduler.clone();
        tokio::task::spawn_blocking(move || scheduler.prepare_submission(spec))
            .await
            .map_err(|err| HocketError::Worktree(format!("source validation failed: {err}")))?
            .map_err(ApiError::from)
    }

    /// Validate and submit a task, honouring an optional idempotency key.
    pub(crate) async fn submit_task(
        &self,
        spec: TaskSpec,
        idempotency_key: Option<&str>,
    ) -> Result<(String, TaskState), ApiError> {
        let Some(key) = idempotency_key.map(str::trim) else {
            let id = self.prepare_submission(spec).await?.enqueue()?;
            return Ok(self.submission_status(id));
        };
        if key.is_empty() {
            return Err(ApiError::bad_request(
                "invalid_idempotency_key",
                "Idempotency-Key must not be empty",
            ));
        }
        if key.len() > 255 {
            return Err(ApiError::bad_request(
                "invalid_idempotency_key",
                "Idempotency-Key must be at most 255 bytes",
            ));
        }

        let fingerprint = serde_json::to_string(&spec).map_err(|err| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Internal error",
                err.to_string(),
            )
        })?;
        let replay = |entry: &IdempotencyEntry| {
            if entry.fingerprint != fingerprint {
                return Err(ApiError::conflict(
                    "idempotency_conflict",
                    "Idempotency-Key was reused with a different request body",
                )
                .with_instance("/v1/tasks"));
            }
            Ok(self.submission_status(entry.task_id.clone()))
        };
        let entries = || self.idempotency.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = entries().get(key) {
            return replay(entry);
        }
        // Never hold the idempotency lock across Git I/O. A concurrent
        // submission may have committed this key while we were validating.
        let prepared = self.prepare_submission(spec).await;
        let mut guard = entries();
        if let Some(entry) = guard.get(key) {
            return replay(entry);
        }
        let id = prepared?.enqueue()?;
        guard.insert(
            key.to_string(),
            IdempotencyEntry {
                fingerprint,
                task_id: id.clone(),
            },
        );
        Ok(self.submission_status(id))
    }

    fn submission_status(&self, id: String) -> (String, TaskState) {
        let state = self
            .scheduler
            .task(&id)
            .map(|task| task.state)
            .unwrap_or(TaskState::Admitted);
        (id, state)
    }

    /// Build one page of the task list.
    pub(crate) fn list_tasks_page(
        &self,
        filter: Option<TaskState>,
        limit: usize,
        offset: usize,
    ) -> TaskListResponse {
        let mut tasks = self.scheduler.tasks();
        if let Some(filter) = filter {
            tasks.retain(|task| task.state == filter);
        }
        let total = tasks.len();
        let items: Vec<TaskResource> = tasks
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(TaskResource::from)
            .collect();
        let next = offset.saturating_add(items.len());
        let next_cursor = if next < total {
            Some(next.to_string())
        } else {
            None
        };
        TaskListResponse { items, next_cursor }
    }

    /// Read one task output stream by its public name.
    pub(crate) async fn read_task_log(&self, id: &str, stream: &str) -> Result<Vec<u8>, ApiError> {
        let task = self
            .scheduler
            .task(id)
            .ok_or_else(|| ApiError::from(HocketError::UnknownTask(id.to_string())))?;
        let filename = match stream {
            "stdout" => "stdout.log",
            "stderr" => "stderr.log",
            "llm" => "llm.txt",
            other => {
                return Err(ApiError::bad_request(
                    "invalid_log_stream",
                    format!("unknown log stream: {other}"),
                ))
            }
        };
        let Some(output_dir) = task.output_dir else {
            return Err(ApiError::not_found(
                "log_not_found",
                "task has no output directory yet",
            ));
        };
        match tokio::fs::read(output_dir.join(filename)).await {
            Ok(bytes) => Ok(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(ApiError::not_found(
                "log_not_found",
                format!("{stream} log is not available for this task"),
            )),
            Err(err) => Err(ApiError::from(HocketError::Io(err))),
        }
    }
}

/// Build the router.
pub fn router(state: AppState) -> Router {
    let mcp_enabled = state.mcp_enabled;
    let mut routes = Router::new()
        .route("/v1/tasks", post(create_task).get(list_tasks))
        .route("/v1/tasks/{id}", get(get_task))
        .route("/v1/tasks/{id}/cancel", post(cancel_task))
        .route("/v1/tasks/{id}/resume", post(resume_task))
        .route("/v1/tasks/{id}/events", get(task_events))
        .route("/v1/tasks/{id}/logs/{stream}", get(task_log))
        .route("/v1/healthz", get(healthz))
        .route("/metrics", get(metrics))
        .route("/openapi.json", get(openapi_json));
    if mcp_enabled {
        routes = routes.route("/mcp", post(mcp::mcp_handler));
    }
    routes
        .method_not_allowed_fallback(method_not_allowed)
        .fallback(not_found)
        .with_state(state)
}

/// Serve on an already bound listener.
pub async fn serve_listener(
    listener: tokio::net::TcpListener,
    state: AppState,
) -> std::io::Result<()> {
    axum::serve(listener, router(state)).await
}

/// Bind and serve until the process is stopped.
pub async fn serve(addr: SocketAddr, state: AppState) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    serve_listener(listener, state).await
}

// Serde's default struct representation also accepts positional arrays.
// The v1 wire format requires an object. Deserialize directly from the map
// so duplicate fields and field-specific errors are preserved.
struct TaskBody(TaskSpec);

impl<'de> Deserialize<'de> for TaskBody {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;

        impl<'de> serde::de::Visitor<'de> for Object {
            type Value = TaskBody;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a task specification object")
            }

            fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<TaskBody, M::Error> {
                TaskSpec::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    .map(TaskBody)
            }
        }
        deserializer.deserialize_map(Object)
    }
}

async fn create_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    payload: Result<Json<Box<RawValue>>, JsonRejection>,
) -> Result<Response, ApiError> {
    // Check the whole document before a field/type error can stop decoding.
    // RawValue preserves duplicate keys for the subsequent TaskSpec check.
    let Json(TaskBody(spec)) = Json::from_bytes(payload?.get().as_bytes())?;
    let idempotency_key = match headers.get("idempotency-key") {
        Some(value) => Some(
            value
                .to_str()
                .map_err(|_| {
                    ApiError::bad_request(
                        "invalid_idempotency_key",
                        "Idempotency-Key must be ASCII",
                    )
                })?
                .to_string(),
        ),
        None => None,
    };
    let (id, task_state) = state.submit_task(spec, idempotency_key.as_deref()).await?;
    let location = format!("/v1/tasks/{id}");
    let mut response = (
        StatusCode::ACCEPTED,
        Json(CreateTaskResponse {
            id,
            state: task_state,
        }),
    )
        .into_response();
    let location_value = HeaderValue::from_str(&location).map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Internal error",
            err.to_string(),
        )
    })?;
    response
        .headers_mut()
        .insert(header::LOCATION, location_value);
    Ok(response)
}

async fn get_task(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<TaskResource>, ApiError> {
    let Path(id) = path?;
    state
        .scheduler
        .task(&id)
        .map(TaskResource::from)
        .map(Json)
        .ok_or_else(|| ApiError::from(HocketError::UnknownTask(id)))
}

#[derive(Debug, Deserialize)]
struct ListTasksQuery {
    state: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
}

async fn list_tasks(
    State(state): State<AppState>,
    query: Result<Query<ListTasksQuery>, QueryRejection>,
) -> Result<Json<TaskListResponse>, ApiError> {
    let Query(query) = query.map_err(ApiError::from)?;
    let limit = query.limit.unwrap_or(50);
    if limit == 0 || limit > 200 {
        return Err(ApiError::bad_request(
            "invalid_query",
            "limit must be between 1 and 200",
        ));
    }
    let filter = match query.state.as_deref() {
        Some(raw) => Some(TaskState::parse(raw).ok_or_else(|| {
            ApiError::bad_request("invalid_query", format!("unknown state: {raw}"))
        })?),
        None => None,
    };
    let offset = match query.cursor.as_deref() {
        Some(raw) => raw.parse::<usize>().map_err(|_| {
            ApiError::bad_request("invalid_query", "cursor must be a non-negative integer")
        })?,
        None => 0,
    };
    Ok(Json(state.list_tasks_page(filter, limit, offset)))
}

async fn cancel_task(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<TaskResource>, ApiError> {
    let Path(id) = path?;
    let task = state.scheduler.cancel(&id).await.map_err(ApiError::from)?;
    Ok(Json(TaskResource::from(task)))
}

async fn resume_task(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<ResumeResponse>, ApiError> {
    let Path(id) = path?;
    let task = state
        .scheduler
        .task(&id)
        .ok_or_else(|| ApiError::from(HocketError::UnknownTask(id.clone())))?;
    state.scheduler.resume(&id).map_err(ApiError::from)?;
    if task.state == TaskState::SuspendedTool {
        return Err(ApiError::not_implemented(
            "resume_not_implemented",
            "resuming SuspendedTool tasks is not implemented yet",
        )
        .with_instance(format!("/v1/tasks/{id}/resume")));
    }
    Ok(Json(ResumeResponse {
        id,
        state: task.state.as_str().to_string(),
    }))
}

struct EventState {
    app: AppState,
    id: String,
    rx: tokio::sync::broadcast::Receiver<Task>,
    pending: Option<Task>,
    done: bool,
}

async fn task_events(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let Path(id) = path?;
    // Subscribe first so a terminal transition cannot fall between the
    // initial snapshot and the very first event.
    let rx = state.scheduler.store().subscribe();
    let initial = state
        .scheduler
        .task(&id)
        .ok_or_else(|| ApiError::from(HocketError::UnknownTask(id.clone())))?;
    let initial_state = EventState {
        app: state,
        id,
        rx,
        pending: Some(initial),
        done: false,
    };
    let stream = stream::unfold(initial_state, |mut event_state| async move {
        if event_state.done {
            return None;
        }
        let task = if let Some(task) = event_state.pending.take() {
            task
        } else {
            loop {
                match event_state.rx.recv().await {
                    Ok(task) if task.id == event_state.id => break task,
                    Ok(_) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(task) = event_state.app.scheduler.task(&event_state.id) {
                            break task;
                        }
                        return None;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        return None;
                    }
                }
            }
        };
        let terminal = task.state.is_terminal();
        let resource = TaskResource::from(task);
        let data = serde_json::to_string(&resource).unwrap_or_else(|_| "{}".to_string());
        let event = Event::default().event("task").data(data);
        if terminal {
            event_state.done = true;
        }
        Some((Ok::<Event, Infallible>(event), event_state))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

async fn task_log(
    State(state): State<AppState>,
    path: Result<Path<(String, String)>, PathRejection>,
) -> Result<Response, ApiError> {
    let Path((id, stream)) = path?;
    let bytes = state.read_task_log(&id, &stream).await?;
    let mut response = Response::new(Body::from(bytes));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    Ok(response)
}

async fn healthz() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
    })
}

async fn metrics(State(state): State<AppState>) -> Json<MetricsSnapshot> {
    Json(state.scheduler.metrics_snapshot())
}

async fn openapi_json() -> Response {
    let mut response = Response::new(Body::from(OPENAPI_JSON));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

async fn not_found(uri: Uri) -> ApiError {
    ApiError::not_found("route_not_found", format!("no route for {}", uri.path()))
        .with_instance(uri.path().to_string())
}

async fn method_not_allowed(uri: Uri) -> ApiError {
    ApiError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "Method Not Allowed",
        format!("method not allowed for {}", uri.path()),
    )
    .with_instance(uri.path().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use hocket_core::{
        AllowAllPolicy, Backends, MockLlmClient, NoopBackend, PlainWorktreeBackend,
        SchedulerConfig, TokioCommandExecutor,
    };
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tower::ServiceExt;

    fn scheduler(root: &std::path::Path) -> TaskScheduler {
        let config = SchedulerConfig {
            cpu_slots: 0,
            io_slots: 0,
            llm_streams: std::collections::HashMap::from([("mock".into(), 1)]),
            worktrees_root: root.join("worktrees"),
            outputs_root: root.join("outputs"),
            task_timeout: None,
            command_timeout: Duration::from_secs(1),
            llm_timeout: Duration::from_secs(1),
        };
        let backends = Backends {
            worktree: Arc::new(PlainWorktreeBackend::new(&config.worktrees_root).expect("backend")),
            executor: Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
            llm: Arc::new(MockLlmClient::new()),
            policy: Arc::new(AllowAllPolicy),
        };
        TaskScheduler::start(config, backends)
    }

    fn spec() -> TaskSpec {
        TaskSpec {
            repo: PathBuf::from("/unused"),
            base_ref: "HEAD".into(),
            commands: Vec::new(),
            llm_provider: "mock".into(),
            llm_wait_ms: 0,
            keep_worktree: false,
        }
    }

    #[test]
    fn error_status_mapping() {
        let conflict = ApiError::from(HocketError::Conflict {
            task: "t".into(),
            state: TaskState::Completed,
            expected: TaskState::SuspendedTool,
        });
        assert_eq!(conflict.status, StatusCode::CONFLICT);

        let missing = ApiError::from(HocketError::UnknownTask("t".into()));
        assert_eq!(missing.status, StatusCode::NOT_FOUND);

        let provider = ApiError::from(HocketError::UnknownProvider("p".into()));
        assert_eq!(provider.status, StatusCode::BAD_REQUEST);

        let invalid = ApiError::from(HocketError::InvalidSpec("bad".into()));
        assert_eq!(invalid.status, StatusCode::BAD_REQUEST);

        let worktree = ApiError::from(HocketError::Worktree("disk".into()));
        assert_eq!(worktree.status, StatusCode::INTERNAL_SERVER_ERROR);

        let unsupported = ApiError::from(HocketError::Unsupported("no".into()));
        assert_eq!(unsupported.status, StatusCode::NOT_IMPLEMENTED);

        let internal = ApiError::from(HocketError::Command("boom".into()));
        assert_eq!(internal.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn openapi_document_is_valid_json() {
        let document: serde_json::Value =
            serde_json::from_str(OPENAPI_JSON).expect("openapi.json must be valid JSON");
        assert_eq!(document["openapi"], "3.1.0");
        let paths = document["paths"].as_object().expect("paths object");
        for path in [
            "/v1/tasks",
            "/v1/tasks/{id}",
            "/v1/tasks/{id}/cancel",
            "/v1/tasks/{id}/events",
            "/v1/tasks/{id}/logs/{stream}",
            "/v1/healthz",
            "/metrics",
            "/openapi.json",
        ] {
            assert!(paths.contains_key(path), "openapi.json is missing {path}");
        }
    }

    #[tokio::test]
    async fn state_helpers_cover_idempotency_pagination_and_log_errors() {
        let directory = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(scheduler(directory.path()));
        let task = state.scheduler.submit(spec()).expect("submit");

        assert!(state.submit_task(spec(), Some(" ")).await.is_err());
        assert!(state
            .submit_task(spec(), Some(&"x".repeat(256)))
            .await
            .is_err());
        let (first, _) = state
            .submit_task(spec(), Some("same"))
            .await
            .expect("idempotent");
        let (replay, _) = state
            .submit_task(spec(), Some("same"))
            .await
            .expect("replay");
        assert_eq!(first, replay);
        let mut different = spec();
        different.commands.push("different".into());
        let conflict = state
            .submit_task(different, Some("same"))
            .await
            .expect_err("conflict");
        assert_eq!(conflict.status, StatusCode::CONFLICT);

        let page = state.list_tasks_page(None, 1, 0);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.next_cursor.as_deref(), Some("1"));
        assert!(state
            .list_tasks_page(Some(TaskState::Completed), 50, 0)
            .items
            .is_empty());
        assert!(state.list_tasks_page(None, 50, usize::MAX).items.is_empty());

        assert_eq!(
            state
                .read_task_log("missing", "stdout")
                .await
                .unwrap_err()
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            state
                .read_task_log(&task, "other")
                .await
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            state
                .read_task_log(&task, "stdout")
                .await
                .unwrap_err()
                .status,
            StatusCode::NOT_FOUND
        );
        state.scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn router_covers_success_routes_and_fallback_responses() {
        let directory = tempfile::tempdir().expect("tempdir");
        let app = router(AppState::new(scheduler(directory.path())));
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/openapi.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/does-not-exist")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("route_not_found"));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }

    #[tokio::test]
    async fn task_routes_cover_submission_queries_cancellation_logs_and_rejections() {
        let directory = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(scheduler(directory.path()));
        let app = router(state.clone());
        let body = serde_json::to_vec(&spec()).expect("spec json");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/tasks")
                    .header("content-type", "application/json")
                    .header("idempotency-key", "http-key")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let response_body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let created: CreateTaskResponse = serde_json::from_slice(&response_body).unwrap();
        assert_eq!(created.state, TaskState::Admitted);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/tasks/{}", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/tasks?limit=1&cursor=0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let list: TaskListResponse =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(list.items.len(), 1);
        assert!(list.next_cursor.is_none());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/tasks/{}/cancel", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/tasks/{}/resume", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);

        let output = directory.path().join("manual-output");
        std::fs::create_dir_all(&output).unwrap();
        std::fs::write(output.join("stdout.log"), "hello log\n").unwrap();
        state
            .scheduler
            .store()
            .update(&created.id, |task| task.output_dir = Some(output.clone()))
            .unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/tasks/{}/logs/stdout", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        assert_eq!(
            to_bytes(response.into_body(), usize::MAX).await.unwrap(),
            "hello log\n"
        );

        std::fs::write(output.join("stderr.log"), "stderr log\n").unwrap();
        std::fs::write(output.join("llm.txt"), "llm log\n").unwrap();
        for (stream, expected) in [("stderr", "stderr log\n"), ("llm", "llm log\n")] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/v1/tasks/{}/logs/{stream}", created.id))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                to_bytes(response.into_body(), usize::MAX).await.unwrap(),
                expected
            );
        }

        let output_file = directory.path().join("output-file");
        std::fs::write(&output_file, "this is a file").unwrap();
        state
            .scheduler
            .store()
            .update(&created.id, |task| task.output_dir = Some(output_file))
            .unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/tasks/{}/logs/stderr", created.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/tasks")
                    .header("content-type", "application/json")
                    .body(Body::from("{bad"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/tasks?limit=0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let invalid_key = HeaderValue::from_bytes(b"\xff").unwrap();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/tasks")
                    .header("content-type", "application/json")
                    .header("idempotency-key", invalid_key)
                    .body(Body::from(serde_json::to_vec(&spec()).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        state.scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn mcp_mount_and_suspended_tool_resume_are_exposed() {
        let directory = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(scheduler(directory.path())).with_mcp(true);
        let app = router(state.clone());
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let task = Task::new("suspended-tool".into(), spec());
        state.scheduler.store().insert(task);
        state
            .scheduler
            .store()
            .transition("suspended-tool", TaskState::Provisioning)
            .unwrap();
        state
            .scheduler
            .store()
            .transition("suspended-tool", TaskState::Running)
            .unwrap();
        state
            .scheduler
            .store()
            .transition("suspended-tool", TaskState::SuspendedTool)
            .unwrap();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/tasks/suspended-tool/resume")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        state.scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn task_events_skip_other_tasks_and_resynchronize_after_lag() {
        let directory = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(scheduler(directory.path()));
        let target = Task::new("event-target".into(), spec());
        state.scheduler.store().insert(target);
        state
            .scheduler
            .store()
            .transition("event-target", TaskState::Provisioning)
            .unwrap();
        state
            .scheduler
            .store()
            .transition("event-target", TaskState::Running)
            .unwrap();

        let response = task_events(State(state.clone()), Ok(Path("event-target".to_string())))
            .await
            .expect("event stream")
            .into_response();
        state
            .scheduler
            .store()
            .insert(Task::new("other-event".into(), spec()));
        state
            .scheduler
            .store()
            .transition("event-target", TaskState::Completed)
            .unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("completed"));

        let target = Task::new("lagged-event".into(), spec());
        state.scheduler.store().insert(target);
        state
            .scheduler
            .store()
            .transition("lagged-event", TaskState::Provisioning)
            .unwrap();
        state
            .scheduler
            .store()
            .transition("lagged-event", TaskState::Running)
            .unwrap();
        let response = task_events(State(state.clone()), Ok(Path("lagged-event".to_string())))
            .await
            .expect("lagged event stream")
            .into_response();
        for _ in 0..1100 {
            state
                .scheduler
                .store()
                .update("lagged-event", |_| {})
                .unwrap();
        }
        state
            .scheduler
            .store()
            .transition("lagged-event", TaskState::Completed)
            .unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("completed"));
        state.scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn serve_listener_accepts_http_requests() {
        let directory = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(scheduler(directory.path()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(serve_listener(listener, state.clone()));
        let mut stream = tokio::net::TcpStream::connect(address)
            .await
            .expect("connect");
        stream
            .write_all(b"GET /v1/healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("request");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.expect("response");
        assert!(String::from_utf8_lossy(&response).contains("200 OK"));
        server.abort();
        let _ = server.await;
        state.scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn serve_reports_a_bind_error() {
        let directory = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(scheduler(directory.path()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let error = serve(address, state.clone())
            .await
            .expect_err("address is already occupied");
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        drop(listener);
        state.scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn terminal_task_events_emit_one_event_and_finish() {
        let directory = tempfile::tempdir().expect("tempdir");
        let state = AppState::new(scheduler(directory.path()));
        let task = Task::new("terminal-event".into(), spec());
        state.scheduler.store().insert(task);
        state
            .scheduler
            .store()
            .transition("terminal-event", TaskState::Provisioning)
            .unwrap();
        state
            .scheduler
            .store()
            .transition("terminal-event", TaskState::Running)
            .unwrap();
        state
            .scheduler
            .store()
            .transition("terminal-event", TaskState::Completed)
            .unwrap();

        let response = router(state.clone())
            .oneshot(
                Request::builder()
                    .uri("/v1/tasks/terminal-event/events")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("event: task"));
        assert!(text.contains("completed"));
        state.scheduler.shutdown().await;
    }
}
