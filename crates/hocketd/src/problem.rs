//! RFC 9457 problem details for API errors.

use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use hocket_core::HocketError;
use serde::{Deserialize, Serialize};

const PROBLEM_BASE: &str = "https://hocket.dev/problems";

/// An RFC 9457 problem detail document.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProblemDetails {
    /// Stable URI identifying the problem type.
    #[serde(rename = "type")]
    pub type_uri: String,
    /// Short human readable summary.
    pub title: String,
    /// HTTP status code.
    pub status: u16,
    /// Human readable explanation for this occurrence.
    pub detail: String,
    /// Request path or resource URI.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Stable machine readable code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// Error type that turns any daemon error into a problem details response.
#[derive(Debug)]
pub struct ApiError {
    /// HTTP status.
    pub status: StatusCode,
    /// Problem document.
    pub problem: Box<ProblemDetails>,
}

impl ApiError {
    /// Build a problem error.
    pub fn new(status: StatusCode, code: &str, title: &str, detail: impl Into<String>) -> Self {
        Self {
            status,
            problem: Box::new(ProblemDetails {
                type_uri: format!("{PROBLEM_BASE}/{code}"),
                title: title.to_string(),
                status: status.as_u16(),
                detail: detail.into(),
                instance: None,
                code: Some(code.to_string()),
            }),
        }
    }

    /// Attach the request path as `instance`.
    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.problem.instance = Some(instance.into());
        self
    }

    /// 400 Bad Request with a validation-style code.
    pub fn bad_request(code: &str, detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, "Bad Request", detail)
    }

    /// 409 Conflict.
    pub fn conflict(code: &str, detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, "Conflict", detail)
    }

    /// 404 Not Found.
    pub fn not_found(code: &str, detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, "Not Found", detail)
    }

    /// 501 Not Implemented.
    pub fn not_implemented(code: &str, detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_IMPLEMENTED, code, "Not Implemented", detail)
    }
}

impl From<HocketError> for ApiError {
    fn from(err: HocketError) -> Self {
        let detail = err.to_string();
        match &err {
            HocketError::IdempotencyConflict => Self::conflict("idempotency_conflict", detail)
                .with_instance("/v1/tasks"),
            HocketError::TaskLimit(_) => Self::new(
                StatusCode::TOO_MANY_REQUESTS, "task_limit", "Too Many Requests", detail,
            ),
            HocketError::DiskPressure => Self::new(
                StatusCode::SERVICE_UNAVAILABLE, "disk_pressure", "Service Unavailable", detail,
            ),
            HocketError::Storage(_) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "storage_unavailable",
                "Service Unavailable",
                "Task storage is unavailable. Check the task or retry with the same key after recovery.",
            ),
            HocketError::ShuttingDown => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "shutting_down",
                "Service Unavailable",
                detail,
            ),
            HocketError::MissingWorkspace => Self::not_found("unknown_workspace", detail),
            HocketError::WorkspaceConflict(_) => Self::conflict("workspace_conflict", detail),
            HocketError::WorkspaceLimit(_) => Self::new(
                StatusCode::INSUFFICIENT_STORAGE, "workspace_limit", "Workspace limit exceeded", detail,
            ),
            HocketError::UnknownTask(_) => Self::not_found("unknown_task", detail),
            HocketError::NotCancellable { .. } => Self::conflict("not_cancellable", detail),
            HocketError::Conflict { .. } => Self::conflict("conflict", detail),
            HocketError::UnknownProvider(_) => Self::bad_request("unknown_provider", detail),
            HocketError::RepositoryDenied => Self::new(
                StatusCode::FORBIDDEN, "repository_denied", "Forbidden", detail,
            ),
            HocketError::InvalidSpec(_) => Self::bad_request("invalid_spec", detail),
            HocketError::Policy(_) => Self::bad_request("policy_rejected", detail),
            HocketError::Unsupported(_) => Self::not_implemented("not_implemented", detail),
            HocketError::UncertainCheckout(_) | HocketError::Worktree(_) | HocketError::WorktreeOwnership(_) => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "worktree_error",
                "Worktree error",
                detail,
            ),
            HocketError::InvalidTransition { .. } => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid_transition",
                "Invalid state transition",
                detail,
            ),
            HocketError::Io(_)
            | HocketError::Command(_)
            | HocketError::Timeout(_)
            | HocketError::LlmTimeout(_)
            | HocketError::Llm(_)
            | HocketError::Shared(_) => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Internal error",
                detail,
            ),
        }
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        // A well-formed body that cannot deserialize into TaskSpec is a
        // validation failure, just like one rejected by TaskSpec::validate.
        if matches!(rejection, JsonRejection::JsonDataError(_)) {
            return Self::bad_request("invalid_spec", rejection.body_text());
        }
        let status = rejection.status();
        let code = match status {
            StatusCode::UNSUPPORTED_MEDIA_TYPE => "unsupported_media_type",
            StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
            _ => "invalid_json",
        };
        Self::new(status, code, "Invalid request body", rejection.body_text())
    }
}

impl From<PathRejection> for ApiError {
    fn from(rejection: PathRejection) -> Self {
        Self::new(
            rejection.status(),
            "invalid_path",
            "Invalid request path",
            rejection.body_text(),
        )
    }
}

impl From<QueryRejection> for ApiError {
    fn from(rejection: QueryRejection) -> Self {
        let status = rejection.status();
        Self::new(
            status,
            "invalid_query",
            "Invalid query string",
            rejection.body_text(),
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(self.problem);
        let mut response = (self.status, body).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::post;
    use axum::{extract::rejection::JsonRejection, extract::Json, Router};
    use hocket_core::TaskState;
    use serde_json::Value;
    use tower::ServiceExt;

    #[derive(Deserialize)]
    struct NumericQuery {
        limit: usize,
    }

    async fn json_endpoint(
        payload: Result<Json<Value>, JsonRejection>,
    ) -> Result<Json<Value>, ApiError> {
        payload.map_err(ApiError::from)
    }

    async fn query_endpoint(
        query: Result<axum::extract::Query<NumericQuery>, QueryRejection>,
    ) -> Result<Json<Value>, ApiError> {
        query
            .map(|axum::extract::Query(value)| Json(serde_json::json!(value.limit)))
            .map_err(ApiError::from)
    }

    #[test]
    fn constructors_and_instance_preserve_problem_contract() {
        let problem = ApiError::bad_request("bad", "detail").with_instance("/v1/test");
        assert_eq!(problem.status, StatusCode::BAD_REQUEST);
        assert_eq!(problem.problem.type_uri, "https://hocket.dev/problems/bad");
        assert_eq!(problem.problem.instance.as_deref(), Some("/v1/test"));
        assert_eq!(problem.problem.code.as_deref(), Some("bad"));
        assert_eq!(ApiError::conflict("c", "d").problem.title, "Conflict");
        assert_eq!(ApiError::not_found("n", "d").problem.title, "Not Found");
        assert_eq!(
            ApiError::not_implemented("u", "d").problem.title,
            "Not Implemented"
        );
    }

    #[test]
    fn every_core_error_family_has_a_stable_http_mapping() {
        let errors = [
            (HocketError::UnknownTask("x".into()), StatusCode::NOT_FOUND),
            (
                HocketError::NotCancellable {
                    task: "x".into(),
                    state: TaskState::Completed,
                },
                StatusCode::CONFLICT,
            ),
            (
                HocketError::Conflict {
                    task: "x".into(),
                    state: TaskState::Running,
                    expected: TaskState::Completed,
                },
                StatusCode::CONFLICT,
            ),
            (
                HocketError::UnknownProvider("x".into()),
                StatusCode::BAD_REQUEST,
            ),
            (
                HocketError::InvalidSpec("x".into()),
                StatusCode::BAD_REQUEST,
            ),
            (HocketError::Policy("x".into()), StatusCode::BAD_REQUEST),
            (
                HocketError::Unsupported("x".into()),
                StatusCode::NOT_IMPLEMENTED,
            ),
            (
                HocketError::Worktree("x".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                HocketError::WorktreeOwnership("x".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                HocketError::InvalidTransition {
                    from: TaskState::Completed,
                    to: TaskState::Running,
                },
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                HocketError::Io(std::io::Error::other("x")),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                HocketError::Command("x".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (HocketError::Timeout(1), StatusCode::INTERNAL_SERVER_ERROR),
            (
                HocketError::LlmTimeout(1),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                HocketError::Llm("x".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                HocketError::Shared(std::sync::Arc::new(HocketError::Command("x".into()))),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];
        for (error, status) in errors {
            let mapped = ApiError::from(error);
            assert_eq!(mapped.status, status);
            assert_eq!(mapped.problem.status, status.as_u16());
            assert!(mapped.problem.code.is_some());
        }
    }

    #[tokio::test]
    async fn json_and_query_rejections_become_problem_json() {
        let json_app = Router::new().route("/", post(json_endpoint));
        let response = json_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/")
                    .header("content-type", "application/json")
                    .body(Body::from("{broken"))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );

        let response = json_app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/")
                    .body(Body::from("{}"))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

        let query_app = Router::new().route("/", axum::routing::get(query_endpoint));
        let response = query_app
            .oneshot(
                Request::builder()
                    .uri("/?limit=bad")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
    }
}
