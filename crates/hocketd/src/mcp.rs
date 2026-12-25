//! Minimal Model Context Protocol (MCP) server over Streamable HTTP.
//!
//! The transport is a stateless JSON-RPC 2.0 endpoint (`POST /mcp`) that
//! returns JSON responses (no server-initiated SSE stream). It is mounted only
//! when the daemon is started with MCP enabled.

use axum::extract::rejection::JsonRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use hocket_core::{TaskSpec, TaskState};
use serde::Serialize;
use serde_json::{json, Value};

use crate::dto::TaskResource;
use crate::problem::ApiError;
use crate::AppState;

const PROTOCOL_VERSION: &str = "2025-03-26";

/// Handle one MCP JSON-RPC POST.
pub async fn mcp_handler(
    State(state): State<AppState>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let body = match body {
        Ok(Json(value)) => value,
        Err(rejection) => {
            let detail = rejection.body_text();
            let response = json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": {"code": -32700, "message": "Parse error", "data": detail},
            });
            return (StatusCode::BAD_REQUEST, Json(response)).into_response();
        }
    };

    if let Some(batch) = body.as_array() {
        if batch.is_empty() {
            return json_response(rpc_error(
                Value::Null,
                -32600,
                "Invalid Request",
                Some("empty batch"),
            ));
        }
        let mut responses = Vec::new();
        for item in batch {
            if let Some(response) = process_message(&state, item.clone()).await {
                responses.push(response);
            }
        }
        if responses.is_empty() {
            return StatusCode::ACCEPTED.into_response();
        }
        return json_response(Value::Array(responses));
    }

    match process_message(&state, body).await {
        Some(response) => json_response(response),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn json_response(value: Value) -> Response {
    (StatusCode::OK, Json(value)).into_response()
}

/// Process one JSON-RPC message. Returns `None` for notifications.
async fn process_message(state: &AppState, message: Value) -> Option<Value> {
    let Some(object) = message.as_object() else {
        return Some(rpc_error(
            Value::Null,
            -32600,
            "Invalid Request",
            Some("message must be an object"),
        ));
    };
    let id_present = object.contains_key("id");
    let id = object.get("id").cloned().unwrap_or(Value::Null);
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return if id_present {
            Some(rpc_error(
                id,
                -32600,
                "Invalid Request",
                Some("jsonrpc must be \"2.0\""),
            ))
        } else {
            None
        };
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return if id_present {
            Some(rpc_error(
                id,
                -32600,
                "Invalid Request",
                Some("method is required"),
            ))
        } else {
            None
        };
    };
    let params = object.get("params").cloned().unwrap_or(Value::Null);

    if !id_present {
        // Notifications: notifications/initialized, notifications/cancelled, etc.
        return None;
    }

    let result = match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION)
                .to_string();
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "hocket", "version": env!("CARGO_PKG_VERSION")},
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tool_definitions()})),
        "tools/call" => call_tool(state, &params, &id).await,
        other => Err(rpc_error(
            id.clone(),
            -32601,
            "Method not found",
            Some(format!("unknown method: {other}")),
        )),
    };

    match result {
        Ok(result) => Some(rpc_result(id, result)),
        Err(error) => Some(error),
    }
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: Value, code: i64, message: &str, data: Option<impl Into<Value>>) -> Value {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data {
        error["data"] = data.into();
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

fn tool_ok<T: Serialize>(value: &T) -> Value {
    let value = serde_json::to_value(value).unwrap_or_else(|err| json!({"error": err.to_string()}));
    json!({
        "content": [{"type": "text", "text": value.to_string()}],
        "isError": false,
    })
}

fn tool_text(text: impl Into<String>) -> Value {
    json!({
        "content": [{"type": "text", "text": text.into()}],
        "isError": false,
    })
}

fn tool_error(detail: impl Into<String>) -> Value {
    json!({
        "content": [{"type": "text", "text": detail.into()}],
        "isError": true,
    })
}

fn tool_problem(error: ApiError) -> Value {
    let problem = error.problem;
    let text = serde_json::to_string(&problem).unwrap_or_else(|_| problem.detail.clone());
    tool_error(text)
}

async fn call_tool(state: &AppState, params: &Value, id: &Value) -> Result<Value, Value> {
    let name = params.get("name").and_then(Value::as_str).ok_or_else(|| {
        rpc_error(
            Value::Null,
            -32602,
            "Invalid params",
            Some("tool name is required"),
        )
    })?;
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !arguments.is_object() {
        return Err(rpc_error(
            id.clone(),
            -32602,
            "Invalid params",
            Some("arguments must be an object"),
        ));
    }

    match name {
        "hocket_submit_task" => Ok(match submit_task(state, &arguments) {
            Ok(resource) => tool_ok(&resource),
            Err(err) => tool_problem(err),
        }),
        "hocket_get_task" => Ok(match get_task(state, &arguments) {
            Ok(resource) => tool_ok(&resource),
            Err(err) => tool_problem(err),
        }),
        "hocket_list_tasks" => Ok(match list_tasks(state, &arguments) {
            Ok(page) => tool_ok(&page),
            Err(err) => tool_problem(err),
        }),
        "hocket_cancel_task" => Ok(match cancel_task(state, &arguments).await {
            Ok(resource) => tool_ok(&resource),
            Err(err) => tool_problem(err),
        }),
        "hocket_get_task_logs" => Ok(match task_log(state, &arguments).await {
            Ok(text) => tool_text(text),
            Err(err) => tool_problem(err),
        }),
        "hocket_get_metrics" => Ok(tool_ok(&state.scheduler.metrics_snapshot())),
        other => Err(rpc_error(
            id.clone(),
            -32602,
            "Invalid params",
            Some(format!("unknown tool: {other}")),
        )),
    }
}

fn submit_task(state: &AppState, arguments: &Value) -> Result<TaskResource, ApiError> {
    let repo = arguments
        .get("repo")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("invalid_arguments", "repo is required"))?;
    let base_ref = arguments
        .get("base_ref")
        .and_then(Value::as_str)
        .unwrap_or("HEAD")
        .to_string();
    let commands = match arguments.get("commands") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str().map(str::to_string).ok_or_else(|| {
                    ApiError::bad_request("invalid_arguments", "commands must be strings")
                })
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => {
            return Err(ApiError::bad_request(
                "invalid_arguments",
                "commands must be an array",
            ))
        }
    };
    let llm_provider = arguments
        .get("llm_provider")
        .and_then(Value::as_str)
        .unwrap_or("mock")
        .to_string();
    let llm_wait_ms = match arguments.get("llm_wait_ms") {
        None | Some(Value::Null) => 0,
        Some(value) => value.as_u64().ok_or_else(|| {
            ApiError::bad_request("invalid_arguments", "llm_wait_ms must be an integer")
        })?,
    };
    let keep_worktree = match arguments.get("keep_worktree") {
        None | Some(Value::Null) => false,
        Some(value) => value.as_bool().ok_or_else(|| {
            ApiError::bad_request("invalid_arguments", "keep_worktree must be a boolean")
        })?,
    };
    let spec = TaskSpec {
        repo: repo.into(),
        base_ref,
        commands,
        llm_provider,
        llm_wait_ms,
        keep_worktree,
    };
    let key = arguments
        .get("idempotency_key")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (id, _) = state.submit_task(spec, key.as_deref())?;
    let task = state
        .scheduler
        .task(&id)
        .ok_or_else(|| ApiError::not_found("unknown_task", "task disappeared after submit"))?;
    Ok(TaskResource::from(task))
}

fn get_task(state: &AppState, arguments: &Value) -> Result<TaskResource, ApiError> {
    let id = arguments
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("invalid_arguments", "id is required"))?;
    state
        .scheduler
        .task(id)
        .map(TaskResource::from)
        .ok_or_else(|| ApiError::from(hocket_core::HocketError::UnknownTask(id.to_string())))
}

fn list_tasks(
    state: &AppState,
    arguments: &Value,
) -> Result<crate::dto::TaskListResponse, ApiError> {
    let filter = match arguments.get("state") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => Some(TaskState::parse(raw).ok_or_else(|| {
            ApiError::bad_request("invalid_query", format!("unknown state: {raw}"))
        })?),
        Some(_) => {
            return Err(ApiError::bad_request(
                "invalid_arguments",
                "state must be a string",
            ))
        }
    };
    let limit = match arguments.get("limit") {
        None | Some(Value::Null) => 50,
        Some(value) => value
            .as_u64()
            .ok_or_else(|| ApiError::bad_request("invalid_arguments", "limit must be an integer"))?
            as usize,
    };
    if limit == 0 || limit > 200 {
        return Err(ApiError::bad_request(
            "invalid_query",
            "limit must be between 1 and 200",
        ));
    }
    let offset = match arguments.get("cursor") {
        None | Some(Value::Null) => 0,
        Some(Value::String(raw)) => raw.parse::<usize>().map_err(|_| {
            ApiError::bad_request("invalid_query", "cursor must be a non-negative integer")
        })?,
        Some(_) => {
            return Err(ApiError::bad_request(
                "invalid_arguments",
                "cursor must be a string",
            ))
        }
    };
    Ok(state.list_tasks_page(filter, limit, offset))
}

async fn cancel_task(state: &AppState, arguments: &Value) -> Result<TaskResource, ApiError> {
    let id = arguments
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("invalid_arguments", "id is required"))?;
    let task = state.scheduler.cancel(id).await.map_err(ApiError::from)?;
    Ok(TaskResource::from(task))
}

async fn task_log(state: &AppState, arguments: &Value) -> Result<String, ApiError> {
    let id = arguments
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("invalid_arguments", "id is required"))?;
    let stream = arguments
        .get("stream")
        .and_then(Value::as_str)
        .unwrap_or("stdout");
    let bytes = state.read_task_log(id, stream).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "hocket_submit_task",
            "description": "Submit an agent task to the Hocket execution kernel. Returns the created task resource.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo": {"type": "string", "description": "Path to the git repository."},
                    "base_ref": {"type": "string", "default": "HEAD", "description": "Revision to check out."},
                    "commands": {"type": "array", "items": {"type": "string"}, "description": "Commands to run in order."},
                    "llm_provider": {"type": "string", "default": "mock", "description": "LLM provider quota to use."},
                    "llm_wait_ms": {"type": "integer", "minimum": 0, "default": 0, "description": "Simulated model latency; 0 skips the LLM step."},
                    "keep_worktree": {"type": "boolean", "default": false, "description": "Keep the worktree after completion."},
                    "idempotency_key": {"type": "string", "description": "Optional idempotency key shared with the HTTP API."}
                },
                "required": ["repo"],
                "additionalProperties": false
            }
        },
        {
            "name": "hocket_get_task",
            "description": "Fetch one Hocket task resource by id.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"],
                "additionalProperties": false
            }
        },
        {
            "name": "hocket_list_tasks",
            "description": "List Hocket tasks with optional state filter and pagination.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "state": {"type": "string", "enum": ["admitted", "provisioning", "running", "suspended_llm", "suspended_tool", "completed", "failed", "cancelled"]},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": 50},
                    "cursor": {"type": "string", "description": "Cursor from a previous list response."}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "hocket_cancel_task",
            "description": "Cancel a queued or running Hocket task.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string"}},
                "required": ["id"],
                "additionalProperties": false
            }
        },
        {
            "name": "hocket_get_task_logs",
            "description": "Read stdout, stderr or llm output for a task.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "stream": {"type": "string", "enum": ["stdout", "stderr", "llm"], "default": "stdout"}
                },
                "required": ["id"],
                "additionalProperties": false
            }
        },
        {
            "name": "hocket_get_metrics",
            "description": "Read the Hocket scheduler metrics snapshot.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }
    ])
}
