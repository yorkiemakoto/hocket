//! Optional daemon-wide bearer check, outside all HTTP and MCP handlers.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use hocketd::ApiError;
use subtle::ConstantTimeEq;

pub fn protect(routes: Router, token: Option<String>) -> Router {
    match token {
        None => routes,
        Some(value) => routes.layer(middleware::from_fn_with_state(
            Arc::<str>::from(value),
            authenticate,
        )),
    }
}

fn authorized(headers: &HeaderMap, token: &str) -> bool {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some((scheme, value)) = values
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split_once(' '))
    else {
        return false;
    };
    values.next().is_none()
        && scheme.eq_ignore_ascii_case("Bearer")
        && bool::from(
            value
                .trim_start_matches(' ')
                .as_bytes()
                .ct_eq(token.as_bytes()),
        )
}

async fn authenticate(State(token): State<Arc<str>>, mut request: Request, next: Next) -> Response {
    if !authorized(request.headers(), &token) {
        let mut response = ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Unauthorized",
            "A valid bearer token is required.",
        )
        .into_response();
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"hocket\""),
        );
        return response;
    }
    request.headers_mut().remove(header::AUTHORIZATION);
    next.run(request).await
}
