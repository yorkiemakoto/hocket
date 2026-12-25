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
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream::{self, Stream};
use hocket_core::{HocketError, MetricsSnapshot, Task, TaskScheduler, TaskSpec, TaskState};
use serde::Deserialize;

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

    /// Validate and submit a task, honouring an optional idempotency key.
    pub(crate) fn submit_task(
        &self,
        spec: TaskSpec,
        idempotency_key: Option<&str>,
    ) -> Result<(String, TaskState), ApiError> {
        let key = match idempotency_key {
            Some(raw) => {
                let key = raw.trim();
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
                Some(key.to_string())
            }
            None => None,
        };
        let fingerprint = serde_json::to_string(&spec).map_err(|err| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Internal error",
                err.to_string(),
            )
        })?;
        let mut guard = self
            .idempotency
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(key) = key.as_deref() {
            if let Some(entry) = guard.get(key) {
                if entry.fingerprint != fingerprint {
                    return Err(ApiError::conflict(
                        "idempotency_conflict",
                        "Idempotency-Key was reused with a different request body",
                    )
                    .with_instance("/v1/tasks"));
                }
                let state = self
                    .scheduler
                    .task(&entry.task_id)
                    .map(|task| task.state)
                    .unwrap_or(TaskState::Admitted);
                return Ok((entry.task_id.clone(), state));
            }
        }
        let id = self.scheduler.submit(spec).map_err(ApiError::from)?;
        let state = self
            .scheduler
            .task(&id)
            .map(|task| task.state)
            .unwrap_or(TaskState::Admitted);
        if let Some(key) = key {
            guard.insert(
                key,
                IdempotencyEntry {
                    fingerprint,
                    task_id: id.clone(),
                },
            );
        }
        Ok((id, state))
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

async fn create_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    payload: Result<Json<TaskSpec>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(spec) = payload.map_err(ApiError::from)?;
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
    let (id, task_state) = state.submit_task(spec, idempotency_key.as_deref())?;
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
    Path(id): Path<String>,
) -> Result<Json<TaskResource>, ApiError> {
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
    Path(id): Path<String>,
) -> Result<Json<TaskResource>, ApiError> {
    let task = state.scheduler.cancel(&id).await.map_err(ApiError::from)?;
    Ok(Json(TaskResource::from(task)))
}

async fn resume_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ResumeResponse>, ApiError> {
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
    Path(id): Path<String>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let initial = state
        .scheduler
        .task(&id)
        .ok_or_else(|| ApiError::from(HocketError::UnknownTask(id.clone())))?;
    let rx = state.scheduler.store().subscribe();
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
    Path((id, stream)): Path<(String, String)>,
) -> Result<Response, ApiError> {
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
}
