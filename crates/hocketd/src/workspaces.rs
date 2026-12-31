//! Optional workspace endpoints. No Git or SQLite calls on runtime threads.
use super::*;
use hocket_core::workspace::{MergedWorkspace, Workspace, WorkspaceMerge, WorkspaceTask};
use std::path::PathBuf;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Create {
    repo: PathBuf,
    base_ref: String,
}

async fn blocking<T: Send + 'static>(
    state: AppState,
    f: impl FnOnce(TaskScheduler) -> hocket_core::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    Ok(tokio::task::spawn_blocking(move || f(state.scheduler))
        .await
        .map_err(|e| HocketError::Worktree(format!("workspace operation failed: {e}")))??)
}

fn object<T: serde::de::DeserializeOwned>(
    payload: Result<Json<Box<RawValue>>, JsonRejection>,
) -> Result<T, ApiError> {
    let raw = payload?;
    if !raw.get().trim_start().starts_with('{') {
        return Err(ApiError::bad_request(
            "invalid_spec",
            "expected a JSON object",
        ));
    }
    Ok(Json::<T>::from_bytes(raw.get().as_bytes())?.0)
}

pub(super) async fn create(
    State(state): State<AppState>,
    payload: Result<Json<Box<RawValue>>, JsonRejection>,
) -> Result<(StatusCode, Json<Workspace>), ApiError> {
    let spec: Create = object(payload)?;
    let ws = blocking(state, move |scheduler| {
        scheduler.create_workspace(&spec.repo, &spec.base_ref)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(ws)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fork {
    revision: String,
}

pub(super) async fn fork(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<Box<RawValue>>, JsonRejection>,
) -> Result<(StatusCode, Json<Workspace>), ApiError> {
    let Path(id) = path?;
    let spec: Fork = object(payload)?;
    let ws = blocking(state, move |scheduler| {
        scheduler.fork_workspace(&id, &spec.revision)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(ws)))
}

pub(super) async fn merge(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<Box<RawValue>>, JsonRejection>,
) -> Result<(StatusCode, Json<MergedWorkspace>), ApiError> {
    let Path(id) = path?;
    let spec: WorkspaceMerge = object(payload)?;
    let merged = blocking(state, move |scheduler| {
        scheduler.merge_workspace(&id, &spec)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(merged)))
}

pub(super) async fn submit(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    headers: HeaderMap,
    payload: Result<Json<Box<RawValue>>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Path(id) = path?;
    let request: WorkspaceTask = object(payload)?;
    let key = validate_key(retry_header(&headers)?.as_deref())?.map(str::to_owned);
    let (id, task_state) = blocking(state, move |scheduler| {
        let id = scheduler.submit_workspace(&id, request, key.as_deref())?;
        let task = scheduler
            .task(&id)
            .ok_or_else(|| hocket_core::HocketError::UnknownTask(id.clone()))?;
        Ok((id, task.state))
    })
    .await?;
    accepted(id, task_state)
}

pub(super) async fn get(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<Workspace>, ApiError> {
    let Path(id) = path?;
    blocking(state, move |scheduler| scheduler.workspace(&id))
        .await
        .map(Json)
}

pub(super) async fn diff(
    State(state): State<AppState>,
    path: Result<Path<(String, String)>, PathRejection>,
) -> Result<String, ApiError> {
    let Path((id, rev)) = path?;
    blocking(state, move |scheduler| scheduler.workspace_diff(&id, &rev)).await
}

pub(super) async fn delete(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let Path(id) = path?;
    blocking(state, move |scheduler| scheduler.delete_workspace(&id)).await?;
    Ok(StatusCode::NO_CONTENT)
}
