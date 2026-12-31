use super::*;
use std::os::unix::fs::symlink;

#[tokio::test]
async fn authentication_precedes_routing_and_body_parsing() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("token"), "test-only+key==\r\n").unwrap();
    let mut child = spawn_args(root.path(), None, &["--token-file", "token"]);
    let base = format!("http://{}", listening_addr(&mut child).await);
    let client = Client::builder().no_proxy().timeout(WAIT).build().unwrap();
    let bearer = "Bearer test-only+key==";
    for path in [
        "/v1/healthz",
        "/metrics",
        "/openapi.json",
        "/v1/tasks",
        "/mcp",
        "/v1/workspaces",
        "/v1/tasks/t/events",
        "/v1/tasks/t/logs/stdout",
        "/unknown",
    ] {
        let url = format!("{base}{path}");
        let response = client.get(&url).send().await.unwrap();
        assert_eq!(response.status(), 401, "{path}");
        assert_eq!(
            response.headers()["www-authenticate"],
            "Bearer realm=\"hocket\""
        );
        assert_eq!(
            response.headers()["content-type"],
            "application/problem+json"
        );
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["code"], "unauthorized");
    }
    for auth in [
        vec!["Basic test-only+key=="],
        vec!["Bearer wrong"],
        vec![bearer, bearer],
    ] {
        let mut req = client.post(format!("{base}/v1/tasks")).body("not json");
        for header in auth {
            req = req.header("Authorization", header);
        }
        let res = req.send().await.unwrap();
        assert_eq!(res.status(), 401);
        assert!(!res.text().await.unwrap().contains("test-only"));
    }
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("authorization", "bEaReR test-only+key==".parse().unwrap());
    let client = Client::builder()
        .default_headers(headers)
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap();
    let d = Daemon {
        child,
        base,
        client,
    };
    let task = spec(&[], 0);
    let id = d.submit(&task, "first").await;
    assert_eq!(d.mcp(task, "first").await["id"], id);
    d.wait(&id, "completed").await;
    d.get(&format!("/{id}/events")).await;
    d.stop().await;
}

async fn call(d: &Daemon, name: &str, args: Value) -> Value {
    let reply: Value = d
        .client
        .post(format!("{}/mcp", d.base))
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":name, "arguments":args}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"));
    serde_json::from_str(text).unwrap_or_else(|_| panic!("{reply}"))
}

#[tokio::test]
async fn roots_cover_tasks_workspaces_and_trial_recapture() {
    let dir = workspaces::fixture();
    let root = dir.path();
    fs::create_dir(root.join("source-other")).unwrap();
    fs::create_dir(root.join("spaces-extra")).unwrap();
    symlink("../source-other", root.join("source/alias")).unwrap();
    let d = Daemon::with_flags(
        root,
        None,
        &[
            "--workspaces-root",
            "spaces",
            "--allow-repo-root",
            "source",
            "--allow-repo-root",
            "spaces-extra",
        ],
    )
    .await;
    let mut request = spec(&[], 0);
    for path in ["source-other", "source/../source-other", "source/alias"] {
        request["repo"] = json!(path);
        let (status, problem) = d.post(&request, "key", "local").await;
        assert_eq!(status, 403, "{problem}");
        assert_eq!(problem["code"], "repository_denied");
    }
    assert_eq!(
        call(&d, "hocket_submit_task", request.clone()).await["code"],
        "repository_denied"
    );
    request["repo"] = json!("spaces-extra");
    let id = d.submit(&request, "key").await;
    d.wait(&id, "completed").await;

    for (path, status) in [("source-other", 403), ("source", 201)] {
        let response = d
            .client
            .post(format!("{}/v1/workspaces", d.base))
            .json(&json!({"repo":path,"base_ref":"HEAD"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{path}");
    }
    let start = |repo: &str| json!({"repo":root.join(repo),"names":["one"]});
    assert_eq!(
        call(&d, "hocket_start_trials", start("source-other")).await["code"],
        "repository_denied"
    );
    let trials = call(&d, "hocket_start_trials", start("source")).await;
    let trial = &trials[0];
    assert!(trial["id"].is_string(), "{trials}");
    d.stop().await;

    let d = Daemon::with_flags(
        root,
        None,
        &[
            "--workspaces-root",
            "spaces",
            "--allow-repo-root",
            "source-other",
        ],
    )
    .await;
    let result = call(
        &d,
        "hocket_merge_trial",
        json!({
            "id":trial["id"],"revision":trial["revision"],"name":"review"
        }),
    )
    .await;
    assert_eq!(result["code"], "repository_denied", "{result}");
    d.stop().await;
}

#[tokio::test]
async fn invalid_controls_fail_before_opening_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let fifo = root.join("pipe");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRUSR).unwrap();
    assert_failed(
        spawn_args(root, None, &["--token-file", "pipe"]),
        "regular token file",
    )
    .await;
    for contents in [
        "",
        "two lines\nmore",
        " ",
        "=",
        "abc=def",
        &"a".repeat(4097),
    ] {
        fs::write(root.join("token"), contents).unwrap();
        assert_failed(
            spawn_args(root, None, &["--token-file", "token"]),
            "--token-file",
        )
        .await;
    }
    assert_failed(
        spawn_args(root, None, &["--allow-repo-root", "token"]),
        "--allow-repo-root",
    )
    .await;
    for name in ["--rlimit-nofile", "--rlimit-nproc", "--rlimit-fsize"] {
        assert_failed(spawn_args(root, None, &[name, "0"]), "positive finite").await;
    }
    #[cfg(not(target_os = "linux"))]
    assert_failed(
        spawn_args(root, None, &["--rlimit-as", "123"]),
        "requires Linux",
    )
    .await;
    assert!(!root.join("tasks.db").exists());
}

// Like the other real command tests, run without a privileged cgroup mount.
#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn limits_cover_direct_exec_shell_and_workspace_children() {
    let dir = workspaces::fixture();
    let flags = [
        "--workspaces-root",
        "spaces",
        "--rlimit-nofile",
        "64",
        "--rlimit-fsize",
        "1048576",
        "--rlimit-nproc",
        "4096",
        #[cfg(target_os = "linux")]
        "--rlimit-as",
        #[cfg(target_os = "linux")]
        "1073741824",
    ];
    let d = Daemon::with_flags(dir.path(), None, &flags).await;
    let commands = [
        "/usr/bin/getconf OPEN_MAX",
        "echo shell=$(ulimit -Sn)/$(ulimit -Hn)\necho second",
        #[cfg(target_os = "linux")]
        "cat /proc/self/limits",
    ];
    let regular = d.submit(&spec(&commands, 0), "").await;
    let (path, revision) = d.create().await;
    let workspace = d
        .job(
            &path,
            &json!({"revision":revision,"commands":commands,"save":false}),
            "",
        )
        .await;
    for id in [regular, workspace] {
        d.wait(&id, "completed").await;
        let stdout = d
            .get(&format!("/{id}/logs/stdout"))
            .await
            .text()
            .await
            .unwrap();
        assert!(stdout.contains("\n64\n"), "{stdout}");
        assert!(stdout.contains("\nshell=64/64\nsecond\n"), "{stdout}");
        assert!(stdout.contains(r"\necho second | exit:"), "{stdout}");
        #[cfg(target_os = "linux")]
        for (label, ceiling) in [
            ("Max file size", 1048576),
            ("Max processes", 4096),
            ("Max address space", 1073741824),
        ] {
            let row = stdout.lines().find_map(|s| s.strip_prefix(label)).unwrap();
            for value in row.split_whitespace().take(2) {
                assert!(value.parse::<u64>().unwrap() <= ceiling, "{row}");
            }
        }
    }
    d.stop().await;
}

#[tokio::test]
async fn queued_source_is_resolved_again_before_launch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("allowed")).unwrap();
    fs::create_dir(root.join("other")).unwrap();
    symlink("allowed", root.join("current")).unwrap();
    use hocket_core::{
        access::RepoRoots, Backends, MockLlmClient, NoopBackend, PlainWorktreeBackend,
        SchedulerConfig, TaskScheduler, TaskSpec, TaskState, TokioCommandExecutor,
    };
    use std::sync::Arc;

    // Hold the only compute pair until the source link changes, without
    // timers, a shell or an OS isolation backend.
    let mut config = SchedulerConfig::new(root.join("trees"), root.join("out"));
    config.cpu_slots = 1;
    let backends = Backends {
        worktree: Arc::new(PlainWorktreeBackend::new(&config.worktrees_root).unwrap()),
        executor: Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
        llm: Arc::new(MockLlmClient::new()),
        policy: Arc::new(RepoRoots::new(&[root.join("allowed")]).unwrap()),
    };
    let scheduler = TaskScheduler::start(config, backends);
    let slot = scheduler.ledger().try_acquire_compute().unwrap();
    let id = scheduler
        .submit(TaskSpec::new(root.join("current"), "HEAD"))
        .unwrap();
    fs::remove_file(root.join("current")).unwrap();
    symlink("other", root.join("current")).unwrap();
    drop(slot);
    let failed = scheduler
        .wait_for_state(&id, TaskState::Failed, WAIT)
        .await
        .unwrap();
    assert!(failed
        .error
        .as_deref()
        .unwrap()
        .contains("outside the allowed roots"));
    scheduler.shutdown().await;
}

#[test]
fn linked_checkout_and_its_git_directories_must_be_in_scope() {
    use hocket_core::{access::RepoRoots, CommandPolicy, HocketError};

    let dir = workspaces::fixture();
    let source = dir.path().join("source");
    let linked = dir.path().join("linked");
    workspaces::git(
        dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            "--",
            "../linked",
            "HEAD",
        ],
    );
    for roots in [
        vec![linked.clone()],
        vec![linked.clone(), source.join(".git/worktrees")],
    ] {
        let policy = RepoRoots::new(&roots).unwrap();
        assert!(matches!(
            policy.resolve_repo(&linked),
            Err(HocketError::RepositoryDenied)
        ));
    }
    let policy = RepoRoots::new(&[source, linked.clone()]).unwrap();
    assert_eq!(
        policy.resolve_repo(&linked).unwrap().as_ref(),
        linked.canonicalize().unwrap()
    );
}
