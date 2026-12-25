//! RFC 9457 problem details for API errors.

use axum::extract::rejection::{JsonRejection, QueryRejection};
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
            HocketError::UnknownTask(_) => Self::not_found("unknown_task", detail),
            HocketError::NotCancellable { .. } => Self::conflict("not_cancellable", detail),
            HocketError::Conflict { .. } => Self::conflict("conflict", detail),
            HocketError::UnknownProvider(_) => Self::bad_request("unknown_provider", detail),
            HocketError::InvalidSpec(_) => Self::bad_request("invalid_spec", detail),
            HocketError::Policy(_) => Self::bad_request("policy_rejected", detail),
            HocketError::Unsupported(_) => Self::not_implemented("not_implemented", detail),
            HocketError::Worktree(_) => Self::new(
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
        let status = rejection.status();
        let code = match status {
            StatusCode::UNSUPPORTED_MEDIA_TYPE => "unsupported_media_type",
            StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
            StatusCode::UNPROCESSABLE_ENTITY => "invalid_json",
            _ => "invalid_json",
        };
        Self::new(status, code, "Invalid request body", rejection.body_text())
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
