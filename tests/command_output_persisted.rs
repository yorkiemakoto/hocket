mod common;

use std::sync::Arc;

use common::{
    get_task_http, http_client, spawn_server, submit_http, wait_for_state_http, CountingExecutor,
    HarnessBuilder,
};
use hocket_core::{NoopBackend, TaskState, TokioCommandExecutor};
use hocketd::ProblemDetails;

#[cfg(unix)]
#[tokio::test]
async fn git_task_needs_no_directory_listing_permission_on_roots() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }
    let harness = HarnessBuilder::new()
        .worktree_kind(hocket_core::WorktreeKind::Gix)
        .build();
    let roots = [&harness.worktrees_root, &harness.outputs_root];
    fs::create_dir(&harness.outputs_root).unwrap();
    for root in roots {
        fs::set_permissions(root, fs::Permissions::from_mode(0o300)).unwrap();
    }

    let scheduler = harness.scheduler.clone();
    let spec = harness.spec(&["cat README.md"], 0);
    let result = async {
        let id = tokio::task::spawn_blocking(move || scheduler.submit(spec))
            .await
            .unwrap()?;
        harness
            .scheduler
            .wait_for_state(&id, TaskState::Completed, common::WAIT)
            .await
    }
    .await;
    for root in roots {
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let task = result.unwrap();
    assert!(!task.worktree_path.unwrap().exists());
    let stdout = fs::read_to_string(task.output_dir.unwrap().join("stdout.log")).unwrap();
    assert!(stdout.lines().any(|line| line == "hocket"), "{stdout}");
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_tasks_keep_separate_git_config_between_commands() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    // Hold both tasks in Running while seeding their temporary homes.
    let executor = CountingExecutor::gated(
        Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
        Arc::new(tokio::sync::Semaphore::new(0)),
    );
    let harness = HarnessBuilder::new().executor(executor.clone()).build();
    let commands = [
        "git config --get hocket.color",
        "git status --porcelain && git config --get hocket.color",
    ];
    let tasks = ["blue", "green"].map(|color| (harness.submit(&commands, 0), color));
    for (id, color) in &tasks {
        let task = harness.wait(id, TaskState::Running).await;
        let home = task.output_dir.unwrap().join("home");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(
            home.join(".gitconfig"),
            format!("[hocket]\ncolor = {color}\n"),
        )
        .unwrap();
    }
    executor.release(tasks.len() * commands.len());
    for (id, color) in tasks {
        let task = harness.wait(&id, TaskState::Completed).await;
        let log = std::fs::read_to_string(task.output_dir.unwrap().join("stdout.log")).unwrap();
        let lines: Vec<_> = log
            .lines()
            .filter(|line| !line.starts_with("=== "))
            .collect();
        assert_eq!(
            lines,
            [color, color],
            "expected only this task's color and a clean checkout"
        );
    }
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn command_output_persisted() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let harness = HarnessBuilder::new().build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    let spec = harness.spec(
        &[
            r#"echo hello-hocket > "$HOME/message""#,
            r#"cat "$HOME/message""#,
            "echo oops >&2",
        ],
        0,
    );
    let id = submit_http(&client, &base, &spec).await;
    let task = wait_for_state_http(&client, &base, &id, TaskState::Completed).await;
    assert_eq!(task.id, id);
    assert_eq!(task.spec.commands, spec.commands);
    assert!(!harness.worktrees_root.join(&id).exists());
    let message = harness.outputs_root.join(&id).join("home/message");
    assert_eq!(std::fs::read_to_string(message).unwrap(), "hello-hocket\n");

    let stdout_response = client
        .get(format!("{base}/v1/tasks/{id}/logs/stdout"))
        .send()
        .await
        .expect("get stdout log");
    assert_eq!(stdout_response.status(), reqwest::StatusCode::OK);
    let stdout = stdout_response.text().await.expect("stdout body");
    assert!(
        stdout.lines().any(|line| line == "hello-hocket"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("=== command:"), "stdout: {stdout}");

    let stderr = client
        .get(format!("{base}/v1/tasks/{id}/logs/stderr"))
        .send()
        .await
        .expect("get stderr log")
        .text()
        .await
        .expect("stderr body");
    assert!(stderr.contains("oops"), "stderr: {stderr}");

    // A task that skipped the LLM step has no llm log.
    let llm = client
        .get(format!("{base}/v1/tasks/{id}/logs/llm"))
        .send()
        .await
        .expect("get llm log");
    assert_eq!(llm.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(
        llm.headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
    let problem: ProblemDetails = llm.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("log_not_found"));

    // The task record keeps pointing at the same task.
    let fetched = get_task_http(&client, &base, &id).await;
    assert_eq!(fetched.status.state, TaskState::Completed);

    server.abort();
    harness.shutdown().await;
}
