//! HTTP surface of the Hocket daemon.
//!
//! Four endpoints, no auth, no database: POST /tasks, GET /tasks/{id},
//! GET /metrics and POST /tasks/{id}/resume.

use std::net::SocketAddr;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hocket_core::{HocketError, MetricsSnapshot, Task, TaskScheduler, TaskSpec};
use serde::{Deserialize, Serialize};

/// Shared daemon state.
#[derive(Clone)]
pub struct AppState {
    /// The scheduler every handler talks to.
    pub scheduler: TaskScheduler,
}

/// Body of a successful POST /tasks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTaskResponse {
    /// Id of the queued task.
    pub id: String,
}

/// Body of a successful POST /tasks/{id}/resume.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeResponse {
    /// Task id.
    pub id: String,
    /// State the task is in after the request was accepted.
    pub state: String,
}

/// Body of every error response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    /// Human readable error message.
    pub error: String,
}

/// Build the router.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/tasks", post(create_task))
        .route("/tasks/{id}", get(get_task))
        .route("/tasks/{id}/resume", post(resume_task))
        .route("/metrics", get(metrics))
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
    Json(spec): Json<TaskSpec>,
) -> Result<(StatusCode, Json<CreateTaskResponse>), ApiError> {
    let id = state.scheduler.submit(spec).map_err(ApiError::from)?;
    Ok((StatusCode::CREATED, Json(CreateTaskResponse { id })))
}

async fn get_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Task>, ApiError> {
    state
        .scheduler
        .task(&id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("unknown task: {id}")))
}

async fn resume_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<ResumeResponse>), ApiError> {
    state.scheduler.resume(&id).map_err(ApiError::from)?;
    let task = state
        .scheduler
        .task(&id)
        .ok_or_else(|| ApiError::not_found(format!("unknown task: {id}")))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(ResumeResponse {
            id,
            state: task.state.as_str().to_string(),
        }),
    ))
}

async fn metrics(State(state): State<AppState>) -> Json<MetricsSnapshot> {
    Json(state.scheduler.metrics_snapshot())
}

/// Error type that turns a Hocket error into a status code plus a JSON body.
#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn not_found(message: String) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message,
        }
    }
}

impl From<HocketError> for ApiError {
    fn from(err: HocketError) -> Self {
        let status = match &err {
            HocketError::UnknownTask(_) => StatusCode::NOT_FOUND,
            HocketError::Conflict { .. } => StatusCode::CONFLICT,
            HocketError::UnknownProvider(_)
            | HocketError::Policy(_)
            | HocketError::InvalidTransition { .. } => StatusCode::BAD_REQUEST,
            HocketError::Worktree(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self {
            status,
            message: err.to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocket_core::TaskState;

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

        let internal = ApiError::from(HocketError::Command("boom".into()));
        assert_eq!(internal.status, StatusCode::INTERNAL_SERVER_ERROR);
    }
}
