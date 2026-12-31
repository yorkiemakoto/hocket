//! Admission and ownership tests against a real daemon and its SQLite journal.
use super::*;

// Advance only recorded expirations while the database is closed. In
// particular, never make a kept or interrupted task eligible for cleanup.
pub(super) fn expire(root: &Path) {
    sql(
        root,
        "UPDATE tasks SET snapshot=json_set(snapshot, '$.retention.until', 0)
        WHERE json_type(snapshot, '$.retention.until')='integer'",
    );
}

#[tokio::test]
async fn concurrent_submissions_share_capacity_and_replays_bypass_it() {
    let dir = tempfile::tempdir().unwrap();
    let flags = ["--max-in-flight", "1", "--max-tasks", "2"];
    let d = Daemon::with_flags(dir.path(), None, &flags).await;
    let body = spec(&[], 60_000);
    let keys = (0..12).map(|i| format!("parallel-{i}")).collect::<Vec<_>>();
    let replies = join_all(keys.iter().map(|key| d.post(&body, key, "user"))).await;
    assert_eq!(
        replies.iter().filter(|(status, _)| *status == 202).count(),
        1
    );
    let winner = replies.iter().position(|(code, _)| *code == 202).unwrap();
    let id = replies[winner].1["id"].as_str().unwrap();
    d.wait(id, "suspended_llm").await;
    for (i, (code, error)) in replies.iter().enumerate() {
        if i != winner {
            assert_eq!(*code, 429);
            assert_eq!(error["code"], "task_limit");
        }
    }
    assert_eq!(d.mcp(body.clone(), &keys[winner]).await["id"], id);
    assert_eq!(d.post(&spec(&[], 0), &keys[winner], "user").await.0, 409);
    let key = &keys[(winner + 1) % keys.len()];
    let problem = d.mcp_submit(body, key, true).await;
    assert_eq!(problem["status"], 429);
    d.client
        .post(format!("{}/v1/tasks/{id}/cancel", d.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let next = d.submit(&spec(&[], 0), key).await;
    d.wait(&next, "completed").await;
    let (code, problem) = d.post(&spec(&[], 0), "third", "user").await;
    assert_eq!(code, 429);
    assert!(problem["detail"].as_str().unwrap().contains("max-tasks"));
    d.stop().await;

    let d = Daemon::with_flags(dir.path(), None, &flags).await;
    assert_eq!(d.submit(&spec(&[], 0), key).await, next);
    assert_eq!(d.post(&spec(&[], 0), "", "user").await.0, 429);
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn command_headers_and_streams_share_the_task_log_budget() {
    let root = tempfile::tempdir().unwrap();
    let d = Daemon::with_flags(root.path(), None, &["--max-log-bytes", "512"]).await;
    let body = spec(&["echo first", "printf '%0500d' 0"], 0);
    let id = d.submit(&body, "log-limit").await;
    let result = d.wait(&id, "failed").await;
    assert!(result["status"]["error"]
        .as_str()
        .unwrap()
        .contains("log budget"));
    let logs = root.path().join(".hocket/outputs").join(&id);
    let stdout = fs::read_to_string(logs.join("stdout.log")).unwrap();
    let stderr = fs::read_to_string(logs.join("stderr.log")).unwrap();
    assert!(stdout.ends_with("first\n"));
    assert!(!stderr.contains("printf"));
    assert!(stdout.len() + stderr.len() <= 512);
    d.stop().await;
}

#[tokio::test]
async fn disk_pressure_does_not_consume_keys_or_break_replay() {
    let dir = tempfile::tempdir().unwrap();
    let d = Daemon::start(dir.path()).await;
    let body = spec(&[], 0);
    let id = d.submit(&body, "old").await;
    d.wait(&id, "completed").await;
    d.stop().await;

    let flags = ["--min-free-bytes", "18446744073709551615"];
    let d = Daemon::with_flags(dir.path(), None, &flags).await;
    assert_eq!(d.submit(&body, "old").await, id);
    let (code, problem) = d.post(&body, "new", "user").await;
    assert_eq!(code, 503);
    assert_eq!(problem["code"], "disk_pressure");
    d.stop().await;
    let d = Daemon::with_flags(dir.path(), None, &["--min-free-bytes", "1"]).await;
    let next = d.submit(&spec(&[], 10), "new").await;
    d.wait(&next, "completed").await;
    d.stop().await;
}

#[tokio::test]
async fn live_sweep_reopens_capacity_without_expiring_suspended_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let d = Daemon::with_flags(
        dir.path(),
        None,
        &["--task-retention-secs", "1", "--max-tasks", "2"],
    )
    .await;
    let busy = d.submit(&spec(&[], 60_000), "busy").await;
    d.wait(&busy, "suspended_llm").await;
    let first = d.submit(&spec(&[], 0), "reusable").await;
    d.wait(&first, "completed").await;
    timeout(WAIT, async {
        loop {
            let list = d.get("").await.json::<Value>().await.unwrap();
            if list["items"].as_array().unwrap().len() == 1 {
                break;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    let outputs = dir.path().join(".hocket/outputs");
    assert!(outputs.join(&busy).exists());
    assert!(!outputs.join(&first).exists());
    let next = d.submit(&spec(&[], 5), "reusable").await;
    assert_ne!(next, first);
    d.wait(&next, "completed").await;
    d.stop().await;
}

#[tokio::test]
async fn restart_reaps_only_verified_failed_checkouts_and_registrations() {
    let dir = workspaces::fixture();
    let root = dir.path();
    let flags = [
        "--worktree-backend",
        "git-cli",
        "--task-retention-secs",
        "600",
        "--max-log-bytes",
        "1",
    ];
    let d = Daemon::with_flags(root, None, &flags).await;
    let mut body = spec(&[], 1);
    body["repo"] = json!("source");
    let mut ids = Vec::new();
    for key in ["normal", "missing", "replaced", "locked", "kept"] {
        body["keep_worktree"] = json!(key == "kept");
        let id = d.submit(&body, key).await;
        let failed = d.wait(&id, "failed").await;
        assert!(
            failed["status"]["error"]
                .as_str()
                .unwrap()
                .contains("log budget"),
            "{failed}"
        );
        ids.push(id);
    }
    d.stop().await;
    let [normal, missing, replaced, locked, kept] = ids.as_slice() else {
        unreachable!()
    };
    let trees = root.join(".hocket/worktrees");
    let out = root.join(".hocket/outputs");
    let admin = root.join("source/.git/worktrees");
    for id in &ids {
        assert!(admin.join(id).exists());
        assert!(!out.join(id).join("llm.txt").exists());
    }
    fs::remove_dir_all(trees.join(missing)).unwrap();
    fs::remove_dir_all(trees.join(locked)).unwrap();
    fs::write(admin.join(locked).join("locked"), "preserve").unwrap();
    fs::rename(out.join(replaced), root.join("original")).unwrap();
    fs::create_dir(out.join(replaced)).unwrap();
    fs::write(out.join(replaced).join("mine"), "mine").unwrap();
    expire(root);
    let d = Daemon::with_flags(root, None, &flags).await;
    for id in [normal, missing] {
        assert!(!trees.join(id).exists());
        assert!(!admin.join(id).exists());
        assert!(!out.join(id).exists());
    }
    assert!(trees.join(kept).exists() && out.join(kept).exists() && admin.join(kept).exists());
    assert!(admin.join(locked).exists());
    assert!(out.join(replaced).join("mine").exists());
    assert_eq!(
        d.get("").await.json::<Value>().await.unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    d.stop().await;

    fs::remove_file(admin.join(locked).join("locked")).unwrap();
    fs::rename(out.join(replaced), root.join("foreign")).unwrap();
    fs::rename(root.join("original"), out.join(replaced)).unwrap();
    let d = Daemon::with_flags(root, None, &flags).await;
    assert!(!out.join(replaced).exists());
    assert!(root.join("foreign/mine").exists());
    assert!(!admin.join(locked).exists());
    assert_eq!(d.submit(&body, "kept").await, *kept);
    d.stop().await;
}

#[tokio::test]
async fn unknown_outcomes_survive_restarts_with_expiry_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let flags = ["--task-retention-secs", "1"];
    let body = spec(&[], 60_000);
    let d = Daemon::with_flags(root, None, &flags).await;
    let id = d.submit(&body, "unknown").await;
    d.wait(&id, "suspended_llm").await;
    d.crash().await;
    let d = Daemon::with_flags(root, None, &flags).await;
    interrupted(&d, &id, "suspended_llm").await;
    d.stop().await;
    expire(root);
    let d = Daemon::with_flags(root, None, &flags).await;
    assert_eq!(d.submit(&body, "unknown").await, id);
    assert!(root.join(".hocket/worktrees").join(&id).exists());
    assert!(root.join(".hocket/outputs").join(&id).exists());
    d.stop().await;
}
