mod common;

use common::{
    http_client, spawn_server, spawn_server_with_state, wait_until, GatedLlm, HarnessBuilder, WAIT,
};
use hocket_core::TaskState;
use hocketd::{AppState, ProblemDetails, TaskListResponse, TaskResource};
use serde_json::{json, Value};

async fn rpc(client: &reqwest::Client, base: &str, body: Value) -> (reqwest::StatusCode, Value) {
    let response = client
        .post(format!("{base}/mcp"))
        .json(&body)
        .send()
        .await
        .expect("post /mcp");
    let status = response.status();
    let body: Value = response.json().await.expect("mcp json");
    (status, body)
}

fn tool_result(response: &Value) -> (bool, String) {
    let result = &response["result"];
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"]
        .as_str()
        .expect("tool content text")
        .to_string();
    (is_error, text)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_tools_endpoint_when_enabled() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }
    let llm = GatedLlm::new();
    let harness = HarnessBuilder::new().llm(llm.clone()).build();
    let state = AppState::new(harness.scheduler.clone()).with_mcp(true);
    let (base, server) = spawn_server_with_state(state).await;
    let client = http_client();

    // initialize
    let (status, init) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"}
            }
        }),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert_eq!(init["result"]["serverInfo"]["name"], "hocket");

    // notifications return 202 with no body
    let notification = client
        .post(format!("{base}/mcp"))
        .json(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .send()
        .await
        .expect("notification");
    assert_eq!(notification.status(), reqwest::StatusCode::ACCEPTED);
    assert!(notification.text().await.expect("empty").is_empty());

    // tools/list
    let (status, list) = rpc(
        &client,
        &base,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(!names.contains(&"hocket_start_trials"));
    for expected in [
        "hocket_submit_task",
        "hocket_get_task",
        "hocket_list_tasks",
        "hocket_cancel_task",
        "hocket_get_task_logs",
        "hocket_get_metrics",
    ] {
        assert!(
            names.contains(&expected),
            "missing tool {expected}: {names:?}"
        );
    }

    // A rejected source uses the same problem document as HTTP, inside MCP.
    let (_, rejected) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0", "id": 30, "method": "tools/call",
            "params": {
                "name": "hocket_submit_task",
                "arguments": {"repo": harness.repo, "base_ref": "no-such-revision"}
            }
        }),
    )
    .await;
    let (is_error, text) = tool_result(&rejected);
    assert!(is_error, "{text}");
    let problem: ProblemDetails = serde_json::from_str(&text).unwrap();
    assert_eq!(problem.status, 400);
    assert_eq!(problem.code.as_deref(), Some("invalid_spec"));
    assert!(harness.scheduler.tasks().is_empty());

    // tools/call submit
    let (_, submitted) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "hocket_submit_task",
                "arguments": {
                    "repo": harness.repo.display().to_string(),
                    "commands": ["echo mcp"],
                    "llm_wait_ms": 1
                }
            }
        }),
    )
    .await;
    let (is_error, text) = tool_result(&submitted);
    assert!(!is_error, "submit tool error: {text}");
    let task: TaskResource = serde_json::from_str(&text).expect("task resource");
    let id = task.id.clone();
    harness.wait(&id, TaskState::SuspendedLlm).await;
    wait_until(
        || llm.entered_count() == 1,
        WAIT,
        "MCP task to enter the LLM client",
    )
    .await;

    // stdout log is available even while the LLM call is blocked
    let (_, logs) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "hocket_get_task_logs",
                "arguments": {"id": id, "stream": "stdout"}
            }
        }),
    )
    .await;
    let (is_error, logs_text) = tool_result(&logs);
    assert!(!is_error, "logs tool error: {logs_text}");
    assert!(logs_text.contains("mcp"), "logs: {logs_text}");

    // get + list + metrics tools
    let (_, fetched) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {"name": "hocket_get_task", "arguments": {"id": id}}
        }),
    )
    .await;
    let (is_error, text) = tool_result(&fetched);
    assert!(!is_error, "get tool error: {text}");
    let fetched_task: TaskResource = serde_json::from_str(&text).expect("task resource");
    assert_eq!(fetched_task.status.state, TaskState::SuspendedLlm);

    let (_, listed) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {"name": "hocket_list_tasks", "arguments": {"limit": 10}}
        }),
    )
    .await;
    let (is_error, text) = tool_result(&listed);
    assert!(!is_error, "list tool error: {text}");
    let page: TaskListResponse = serde_json::from_str(&text).expect("task list");
    assert_eq!(page.items.len(), 1);

    let (_, metrics) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {"name": "hocket_get_metrics", "arguments": {}}
        }),
    )
    .await;
    let (is_error, _) = tool_result(&metrics);
    assert!(!is_error);

    // cancel tool
    let (_, cancelled) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {"name": "hocket_cancel_task", "arguments": {"id": id}}
        }),
    )
    .await;
    let (is_error, text) = tool_result(&cancelled);
    assert!(!is_error, "cancel tool error: {text}");
    let cancelled_task: TaskResource = serde_json::from_str(&text).expect("task resource");
    assert_eq!(cancelled_task.status.state, TaskState::Cancelled);
    assert_eq!(harness.scheduler.metrics_snapshot().tasks_cancelled, 1);

    // Tool execution errors are returned as isError content, not JSON-RPC errors.
    let (_, missing) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {"name": "hocket_get_task", "arguments": {"id": "missing"}}
        }),
    )
    .await;
    let (is_error, text) = tool_result(&missing);
    assert!(is_error);
    let problem: ProblemDetails = serde_json::from_str(&text).expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("unknown_task"));

    // Unknown method is a JSON-RPC protocol error.
    let (_, unknown) = rpc(
        &client,
        &base,
        json!({"jsonrpc": "2.0", "id": 10, "method": "no/such/method"}),
    )
    .await;
    assert_eq!(unknown["error"]["code"], -32601);

    // Unknown tool is an invalid-params error.
    let (_, unknown_tool) = rpc(
        &client,
        &base,
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {"name": "nope", "arguments": {}}
        }),
    )
    .await;
    assert_eq!(unknown_tool["error"]["code"], -32602);

    server.abort();
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_endpoint_is_disabled_by_default() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }
    let harness = HarnessBuilder::new().build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    let response = client
        .post(format!("{base}/mcp"))
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
        .send()
        .await
        .expect("post /mcp");
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    let problem: ProblemDetails = response.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("route_not_found"));

    server.abort();
    harness.shutdown().await;
}
