mod common;

use common::{
    get_task_http, http_client, spawn_server, submit_http, wait_for_state_http, HarnessBuilder,
};
use hocket_core::TaskState;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn command_output_persisted() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let harness = HarnessBuilder::new().build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    let spec = harness.spec(&["echo hello-hocket", "echo oops >&2"], 0);
    let id = submit_http(&client, &base, &spec).await;
    let task = wait_for_state_http(&client, &base, &id, TaskState::Completed).await;

    let output_dir = task.output_dir.expect("the API must return the output dir");
    assert!(output_dir.ends_with(&id));
    assert!(output_dir.is_dir());

    let stdout = std::fs::read_to_string(output_dir.join("stdout.log")).expect("stdout.log");
    let stderr = std::fs::read_to_string(output_dir.join("stderr.log")).expect("stderr.log");
    assert!(stdout.contains("hello-hocket"), "stdout.log: {stdout}");
    assert!(stdout.contains("=== command:"), "stdout.log: {stdout}");
    assert!(stderr.contains("oops"), "stderr.log: {stderr}");

    // The task record keeps pointing at the same directory.
    let fetched = get_task_http(&client, &base, &id).await;
    assert_eq!(fetched.output_dir.as_deref(), Some(output_dir.as_path()));
    assert!(fetched.worktree_path.is_some());

    server.abort();
    harness.shutdown().await;
}
