mod common;

use common::{get_task_http, http_client, spawn_server, wait_for_state_http, HarnessBuilder};
use hocket_core::{HocketError, MetricsSnapshot, TaskState, WorktreeKind};
use hocketd::{CreateTaskResponse, ProblemDetails, TaskListResponse};

async fn assert_bad_request(response: reqwest::Response, code: &str) -> ProblemDetails {
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    assert_eq!(
        response.headers()["content-type"],
        "application/problem+json"
    );
    let problem: ProblemDetails = response.json().await.expect("problem details");
    assert_eq!(problem.status, 400);
    assert_eq!(problem.code.as_deref(), Some(code));
    problem
}

#[tokio::test]
async fn invalid_sources_never_create_tasks_or_consume_idempotency_keys() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }
    let harness = HarnessBuilder::new().build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();
    let submit = |spec: &hocket_core::TaskSpec| {
        client
            .post(format!("{base}/v1/tasks"))
            .header("Idempotency-Key", "retry")
            .json(spec)
    };
    let valid = harness.spec(&[], 0);
    for path in [
        harness.dir.path().join("missing"),
        harness.dir.path().to_owned(),
        harness.repo.join("README.md"),
    ] {
        let mut spec = valid.clone();
        spec.repo = path;
        let problem = assert_bad_request(submit(&spec).send().await.unwrap(), "invalid_spec").await;
        assert!(problem.detail.contains("repo"), "{problem:?}");
    }
    for revision in ["no-such-revision", "^HEAD"] {
        let mut bad_ref = valid.clone();
        bad_ref.base_ref = revision.into();
        let problem =
            assert_bad_request(submit(&bad_ref).send().await.unwrap(), "invalid_spec").await;
        assert!(problem.detail.contains("base_ref"), "{problem:?}");
        assert!(matches!(
            harness.scheduler.submit(bad_ref),
            Err(HocketError::InvalidSpec(_))
        ));
    }
    assert!(harness.scheduler.tasks().is_empty());
    assert_eq!(harness.worktrees_root.read_dir().unwrap().count(), 0);

    // Concurrent retries create one task. A later replay needs no live repository.
    let (first, second) = tokio::join!(submit(&valid).send(), submit(&valid).send());
    let first: CreateTaskResponse = first.unwrap().json().await.unwrap();
    let second: CreateTaskResponse = second.unwrap().json().await.unwrap();
    assert_eq!(first.id, second.id);
    harness.wait(&first.id, TaskState::Completed).await;
    std::fs::rename(&harness.repo, harness.dir.path().join("moved")).unwrap();
    let replay: CreateTaskResponse = submit(&valid).send().await.unwrap().json().await.unwrap();
    assert_eq!(first.id, replay.id);
    assert_eq!(harness.scheduler.tasks().len(), 1);
    server.abort();
    harness.shutdown().await;
}

#[tokio::test]
async fn git_backends_distinguish_revision_and_repository_errors() {
    if !common::git_available() {
        return;
    }
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let harness = HarnessBuilder::new().worktree_kind(kind).build();
        let (base, server) = spawn_server(harness.scheduler.clone()).await;
        let client = http_client();
        let post =
            |spec: &hocket_core::TaskSpec| client.post(format!("{base}/v1/tasks")).json(spec);
        let mut spec = harness.spec(&[], 0);
        spec.base_ref = "HEAD@{999}".into();
        assert_bad_request(post(&spec).send().await.unwrap(), "invalid_spec").await;
        let mut spec = harness.spec(&[], 0);
        spec.repo = harness.repo.join(".git/objects");
        assert_bad_request(post(&spec).send().await.unwrap(), "invalid_spec").await;
        // Keep the repository and commit intact, but make Git itself fail to start up.
        std::fs::write(harness.repo.join(".git/config"), "[broken\n").unwrap();
        let response = post(&harness.spec(&[], 0)).send().await.unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::INTERNAL_SERVER_ERROR
        );
        let problem: ProblemDetails = response.json().await.unwrap();
        assert_eq!(problem.code.as_deref(), Some("worktree_error"));
        assert!(harness.scheduler.tasks().is_empty());
        server.abort();
        harness.shutdown().await;
    }
}

#[tokio::test]
async fn corrupt_repository_data_is_not_a_bad_revision() {
    if !common::git_available() {
        return;
    }
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let harness = HarnessBuilder::new().worktree_kind(kind).build();
        let (base, server) = spawn_server(harness.scheduler.clone()).await;
        let client = http_client();
        common::git(&harness.repo, &["commit", "--allow-empty", "-m", "second"]);
        let submit = |revision: &str| {
            let mut spec = harness.spec(&[], 0);
            spec.base_ref = revision.into();
            client
                .post(format!("{base}/v1/tasks"))
                .header("Idempotency-Key", "repair")
                .json(&spec)
                .send()
        };
        let git_dir = harness.repo.join(".git");
        let object = |rev: &str| {
            let id = common::git(&harness.repo, &["rev-parse", rev]);
            let (prefix, suffix) = id.trim().split_at(2);
            git_dir.join("objects").join(prefix).join(suffix)
        };
        let head = object("HEAD");
        let parent = object("HEAD^");
        common::git(&harness.repo, &["tag", "-a", "release", "-m", "release"]);
        common::git(&harness.repo, &["tag", "tip"]);
        let tip = [
            "HEAD",
            "HEAD^{commit}",
            "@",
            "main",
            "release",
            "release^{commit}",
            "tip",
            ":/second",
            "HEAD^{/second}",
        ]
        .as_slice();
        let first = ["HEAD^", "HEAD~1", "@~", "main~1^{commit}"].as_slice();
        common::git(&harness.repo, &["pack-refs", "--all", "--prune"]);
        for (file, bytes, revisions) in [
            (
                git_dir.join("packed-refs"),
                Some(b"invalid packed ref\n".as_slice()),
                tip,
            ),
            (head.clone(), Some(b"corrupt object"), tip),
            (head.clone(), Some(b""), tip),
            (head, None, tip),
            (parent.clone(), Some(b"corrupt object"), first),
            (parent, None, first),
        ] {
            // Replace the loose object rather than writing through a read-only file.
            let backup = git_dir.join("backup");
            std::fs::rename(&file, &backup).unwrap();
            if let Some(bytes) = bytes {
                std::fs::write(&file, bytes).unwrap();
            }
            for &revision in revisions {
                let response = submit(revision).await.unwrap();
                assert_eq!(
                    response.status(),
                    reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                    "{kind:?} {file:?} {revision}"
                );
                assert_eq!(
                    response.headers()["content-type"],
                    "application/problem+json"
                );
                let problem: ProblemDetails = response.json().await.unwrap();
                assert_eq!(problem.status, 500);
                assert_eq!(problem.code.as_deref(), Some("worktree_error"));
                assert!(harness.scheduler.tasks().is_empty());
            }
            std::fs::rename(&backup, &file).unwrap();
        }
        let repaired: CreateTaskResponse = submit("HEAD").await.unwrap().json().await.unwrap();
        harness.wait(&repaired.id, TaskState::Completed).await;
        server.abort();
        harness.shutdown().await;
    }
}

#[tokio::test]
async fn message_search_propagates_object_errors_without_panicking() {
    if !common::git_available() {
        return;
    }
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let h = HarnessBuilder::new().worktree_kind(kind).build();
        let (base, server) = spawn_server(h.scheduler.clone()).await;
        let client = http_client();
        common::git(&h.repo, &["commit", "--allow-empty", "-m", "alpha A{2}"]);
        common::git(&h.repo, &["commit", "--allow-empty", "-m", "beta AA"]);
        let id = common::git(&h.repo, &["rev-parse", "HEAD^"]);
        let (prefix, suffix) = id.trim().split_at(2);
        let shard = h.repo.join(".git/objects").join(prefix);
        let object = shard.join(suffix);
        let backup = h.dir.path().join("saved");
        let submit = |spec: &hocket_core::TaskSpec| {
            client
                .post(format!("{base}/v1/tasks"))
                .header("Idempotency-Key", "search")
                .json(spec)
                .send()
        };
        for (fault, expected) in [
            ("no match", 400),
            ("missing", 500),
            ("corrupt", 500),
            ("permission", 400),
        ] {
            let pattern = if fault == "no match" {
                "absent"
            } else {
                "alpha"
            };
            let original = shard.metadata().unwrap().permissions();
            match fault {
                "missing" | "corrupt" => {
                    std::fs::rename(&object, &backup).unwrap();
                    if fault == "corrupt" {
                        std::fs::write(&object, b"broken").unwrap();
                    }
                }
                "permission" => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&shard, std::fs::Permissions::from_mode(0o000))
                            .unwrap();
                        if std::fs::File::open(&object).is_ok() {
                            std::fs::set_permissions(&shard, original).unwrap();
                            continue;
                        }
                    }
                    #[cfg(not(unix))]
                    continue;
                }
                _ => {}
            }
            // Dropping the escapes would match AA at the tip and hide a
            // missing/corrupt parent instead of continuing the search.
            let escaped = if fault == "no match" {
                r"B\{2\}"
            } else {
                r"A\{2\}"
            };
            for revision in [
                format!("HEAD^{{/{pattern}}}"),
                format!(":/{pattern}"),
                format!("HEAD^{{/{escaped}}}"),
            ] {
                let mut spec = h.spec(&[], 0);
                spec.base_ref = revision.clone();
                let error = h.scheduler.submit(spec.clone()).unwrap_err();
                let code = match (&error, expected) {
                    (HocketError::InvalidSpec(_), 400) => "invalid_spec",
                    (HocketError::Worktree(_), 500) => "worktree_error",
                    _ => panic!("{kind:?} {fault} {revision}: {error:?}"),
                };
                let response = submit(&spec).await.unwrap();
                assert_eq!(
                    response.status().as_u16(),
                    expected,
                    "{kind:?} {fault} {revision}"
                );
                let problem: ProblemDetails = response.json().await.unwrap();
                assert_eq!(problem.code.as_deref(), Some(code));
                assert!(h.scheduler.tasks().is_empty());
            }
            if fault == "permission" {
                std::fs::set_permissions(&shard, original).unwrap();
            } else if backup.exists() {
                std::fs::rename(&backup, &object).unwrap();
            }
        }
        let mut spec = h.spec(&[], 0);
        spec.base_ref = "HEAD^{/alpha}".into();
        let task: CreateTaskResponse = submit(&spec).await.unwrap().json().await.unwrap();
        h.wait(&task.id, TaskState::Completed).await;
        server.abort();
        h.shutdown().await;
    }
}

async fn assert_rejected_searches(h: &common::Harness, kind: WorktreeKind, revisions: &[&str]) {
    assert!(!revisions.is_empty());
    let (base, server) = spawn_server(h.scheduler.clone()).await;
    let client = http_client();
    let submit = |spec: &hocket_core::TaskSpec| {
        client
            .post(format!("{base}/v1/tasks"))
            .header("Idempotency-Key", "retry-pattern")
            .json(spec)
            .send()
    };
    for &rev in revisions {
        let mut spec = h.spec(&[], 0);
        spec.base_ref = rev.into();
        assert!(
            matches!(
                h.scheduler.submit(spec.clone()),
                Err(HocketError::InvalidSpec(_))
            ),
            "{kind:?} {rev}"
        );
        assert_bad_request(submit(&spec).await.unwrap(), "invalid_spec").await;
        assert!(h.scheduler.tasks().is_empty());
        assert_eq!(h.worktrees_root.read_dir().unwrap().count(), 0);
    }
    let corrected = h.spec(&[], 0);
    let retry = submit(&corrected).await.unwrap();
    assert_eq!(retry.status(), reqwest::StatusCode::ACCEPTED);
    let retry: CreateTaskResponse = retry.json().await.unwrap();
    h.wait(&retry.id, TaskState::Completed).await;
    let replay: CreateTaskResponse = submit(&corrected).await.unwrap().json().await.unwrap();
    assert_eq!(retry.id, replay.id);
    assert_eq!(h.scheduler.tasks().len(), 1);
    server.abort();
}

#[tokio::test]
async fn invalid_message_pattern_is_rejected_before_idempotency() {
    if !common::git_available() {
        return;
    }
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let h = HarnessBuilder::new().worktree_kind(kind).build();
        common::git(&h.repo, &["commit", "--allow-empty", "-m", "fix test"]);
        assert_rejected_searches(&h, kind, &[":/(?i)fix", "HEAD^{/(?i)fix}", ":/["]).await;
        h.shutdown().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn message_search_respects_git_locale() {
    use std::process::Command;

    // Run each locale in a fresh process, including the scheduler's blocking
    // threads and Git itself. Never change the environment of parallel tests.
    const CHILD: &str = "HOCKET_TEST_GIT_LOCALE";
    if std::env::var_os(CHILD).is_none() {
        if !common::git_available() {
            return;
        }
        for locale in ["C", "C.UTF-8", "en_US.UTF-8"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "message_search_respects_git_locale"])
                .env(CHILD, "1")
                .env("LC_ALL", locale)
                .env("LANG", locale)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{locale}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    }

    for kind in [WorktreeKind::Auto, WorktreeKind::Gix, WorktreeKind::GitCli] {
        let h = HarnessBuilder::new().worktree_kind(kind).build();
        for (message, version) in [
            (r"fix A bug, count A{2} now, count 中{2} now, C:\A", "old"),
            (
                "fix 中 bug, count AA now, count 中中 now, C:A, fix [ token, miss AA",
                "new",
            ),
        ] {
            std::fs::write(h.repo.join("README.md"), version).unwrap();
            common::git(&h.repo, &["commit", "-qam", message]);
        }
        // Use Git as the oracle even if a requested locale is unavailable.
        let mut rejected = Vec::new();
        let mut matches = Vec::new();
        for rev in [
            ":/fix . bug",
            "HEAD^{/fix . bug}",
            ":/fix [[:alpha:]] bug",
            ":/fix ... bug",
            "HEAD^{/fix ... bug}",
            ":/fix .. bug",
            r"HEAD^{/count A\{2\} now}",
            r":/count A\{2\} now",
            r"HEAD^{/count 中\{2\} now}",
            r":/count 中\{2\} now",
            r"HEAD^{/count 中{2} now}",
            r"HEAD^{/C:\\A}",
            r":/C:\\A",
            r"HEAD^{/fix [^{}] bug}",
            r"HEAD^{/miss A\{2\}}",
            r":/miss A\{2\}",
            r"HEAD^{/fix \\[ token}",
            r":/fix \\[ token",
        ] {
            let git = Command::new("git")
                .current_dir(&h.repo)
                .args(["rev-parse", "--verify", "--quiet", "--end-of-options", rev])
                .output()
                .unwrap();
            if git.status.success() {
                matches.push((rev, String::from_utf8(git.stdout).unwrap()));
            } else {
                assert_eq!(git.status.code(), Some(1), "{rev}");
                rejected.push(rev);
            }
        }
        assert_rejected_searches(&h, kind, &rejected).await;
        for (rev, expected) in matches {
            let mut spec = h.spec_keep(&["cat README.md"], 0);
            spec.base_ref = rev.into();
            let id = h.submit_spec(spec);
            let task = h.wait(&id, TaskState::Completed).await;
            let actual = common::git(&task.worktree_path.unwrap(), &["rev-parse", "HEAD"]);
            assert_eq!(actual, expected, "{kind:?} {rev}");
            let version = common::git(
                &h.repo,
                &["show", &format!("{}:README.md", expected.trim())],
            );
            let stdout =
                std::fs::read_to_string(task.output_dir.unwrap().join("stdout.log")).unwrap();
            assert_eq!(
                stdout.lines().last(),
                Some(version.as_str()),
                "{kind:?} {rev}"
            );
        }
        h.shutdown().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn unreadable_git_metadata_is_rejected_before_admission() {
    use std::os::unix::fs::PermissionsExt;
    if !common::git_available() {
        return;
    }
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let harness = HarnessBuilder::new().worktree_kind(kind).build();
        let (base, server) = spawn_server(harness.scheduler.clone()).await;
        let client = http_client();
        let submit = || {
            client
                .post(format!("{base}/v1/tasks"))
                .header("Idempotency-Key", "readable")
                .json(&harness.spec(&[], 0))
                .send()
        };
        let id = common::git(&harness.repo, &["rev-parse", "HEAD"]);
        let shard = format!("objects/{}", &id[..2]);
        for (entry, mode) in [
            (shard.as_str(), 0),
            (shard.as_str(), 0o444),
            ("objects", 0),
            ("objects", 0o444),
            ("refs", 0),
            ("refs", 0o444),
            ("config", 0),
        ] {
            let path = harness.repo.join(".git").join(entry);
            let original = path.metadata().unwrap().permissions();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            // Some privileged runners retain access even after chmod.
            let probe = if mode == 0o444 {
                path.join("probe")
            } else {
                path.clone()
            };
            let denied = std::fs::File::open(probe)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
            if !denied {
                std::fs::set_permissions(&path, original).unwrap();
                continue;
            }
            let response = submit().await;
            std::fs::set_permissions(&path, original).unwrap();
            assert_bad_request(response.unwrap(), "invalid_spec").await;
            assert!(harness.scheduler.tasks().is_empty());
        }
        let restored: CreateTaskResponse = submit().await.unwrap().json().await.unwrap();
        harness.wait(&restored.id, TaskState::Completed).await;
        server.abort();
        harness.shutdown().await;
    }
}

#[tokio::test]
async fn json_syntax_is_checked_before_the_spec() {
    let h = HarnessBuilder::new()
        .without_repo()
        .worktree_kind(WorktreeKind::Plain)
        .build();
    let (base, server) = spawn_server(h.scheduler.clone()).await;
    let client = http_client();
    let post = || {
        client
            .post(format!("{base}/v1/tasks"))
            .header("Idempotency-Key", "syntax")
    };
    for (body, code) in [
        ("[", "invalid_json"),
        (r#"{"typo":"#, "invalid_json"),
        (r#"{"repo":false,,,"#, "invalid_json"),
        (r#"{"repo":"a","repo":"#, "invalid_json"),
        ("[] trailing", "invalid_json"),
        ("[]", "invalid_spec"),
        (r#"{"typo":false}"#, "invalid_spec"),
        (r#"{"repo":false}"#, "invalid_spec"),
    ] {
        let response = post()
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_bad_request(response, code).await;
    }
    // A fully populated spec with a duplicate key is syntactically valid.
    let spec = h.spec(&[], 0);
    let json = serde_json::to_string(&spec).unwrap();
    let duplicate = json.replacen('{', r#"{"base_ref":"HEAD","#, 1);
    let response = post()
        .header("content-type", "application/json")
        .body(duplicate)
        .send()
        .await
        .unwrap();
    let problem = assert_bad_request(response, "invalid_spec").await;
    assert!(problem.detail.contains("duplicate field"), "{problem:?}");
    let response = post()
        .header("content-type", "text/plain")
        .body("[")
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        reqwest::StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    let problem: ProblemDetails = response.json().await.unwrap();
    assert_eq!(problem.code.as_deref(), Some("unsupported_media_type"));
    assert!(h.scheduler.tasks().is_empty());
    let retry: CreateTaskResponse = post()
        .json(&spec)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    h.wait(&retry.id, TaskState::Completed).await;
    server.abort();
    h.shutdown().await;
}

#[tokio::test]
async fn missing_and_mistyped_fields_are_bad_requests() {
    let harness = HarnessBuilder::new()
        .without_repo()
        .worktree_kind(WorktreeKind::Plain)
        .build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();
    let mut spec = serde_json::to_value(harness.spec(&[], 0)).unwrap();
    let mut extra = spec.clone();
    extra["not_in_schema"] = true.into();
    for body in [
        extra,
        serde_json::json!(["/unused", "HEAD", [], "mock", 0, false]),
    ] {
        let response = client
            .post(format!("{base}/v1/tasks"))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_bad_request(response, "invalid_spec").await;
    }
    spec.as_object_mut().unwrap().remove("repo");
    for value in [None, Some(serde_json::json!(false))] {
        if let Some(value) = value {
            spec["repo"] = value;
        }
        let response = client
            .post(format!("{base}/v1/tasks"))
            .json(&spec)
            .send()
            .await
            .unwrap();
        let problem = assert_bad_request(response, "invalid_spec").await;
        assert!(problem.detail.contains("repo"), "{problem:?}");
    }
    assert!(harness.scheduler.tasks().is_empty());
    server.abort();
    harness.shutdown().await;
}

#[tokio::test]
async fn invalid_path_encoding_returns_problem_details_on_all_task_routes() {
    let harness = HarnessBuilder::new()
        .without_repo()
        .worktree_kind(WorktreeKind::Plain)
        .build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();
    for path in ["%FF", "%FF/events", "%FF/logs/stdout", "id/logs/%FF"] {
        let response = client
            .get(format!("{base}/v1/tasks/{path}"))
            .send()
            .await
            .unwrap();
        assert_bad_request(response, "invalid_path").await;
    }
    for action in ["cancel", "resume"] {
        let response = client
            .post(format!("{base}/v1/tasks/%FF/{action}"))
            .send()
            .await
            .unwrap();
        assert_bad_request(response, "invalid_path").await;
    }
    server.abort();
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn submit_query_and_error_paths() {
    if !common::git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let harness = HarnessBuilder::new().build();
    let (base, server) = spawn_server(harness.scheduler.clone()).await;
    let client = http_client();

    // POST /v1/tasks returns 202 + Location + {id, state}.
    let spec = harness.spec(&["echo api"], 0);
    let created = client
        .post(format!("{base}/v1/tasks"))
        .json(&spec)
        .send()
        .await
        .expect("post /v1/tasks");
    assert_eq!(created.status(), reqwest::StatusCode::ACCEPTED);
    let location = created
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("Location header")
        .to_string();
    let created_body: CreateTaskResponse = created.json().await.expect("json");
    let id = created_body.id.clone();
    assert_eq!(location, format!("/v1/tasks/{id}"));

    // GET /v1/tasks/{id} returns the task resource.
    let task = wait_for_state_http(&client, &base, &id, TaskState::Completed).await;
    assert_eq!(task.id, id);
    assert_eq!(task.spec.commands, vec!["echo api".to_string()]);
    assert!(task.status.error.is_none());

    // Unknown task: 404 with RFC 9457 problem details.
    let missing = client
        .get(format!("{base}/v1/tasks/does-not-exist"))
        .send()
        .await
        .expect("get");
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);
    assert_eq!(
        missing
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/problem+json")
    );
    let problem: ProblemDetails = missing.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("unknown_task"));
    assert_eq!(problem.status, 404);
    assert!(problem.type_uri.ends_with("/unknown_task"));

    // resume is reserved for SuspendedTool: anything else is 409.
    let resume = client
        .post(format!("{base}/v1/tasks/{id}/resume"))
        .send()
        .await
        .expect("post resume");
    assert_eq!(resume.status(), reqwest::StatusCode::CONFLICT);
    let body: ProblemDetails = resume.json().await.expect("json");
    assert!(body.detail.contains("suspended_tool"), "{body:?}");

    // resume of an unknown task is 404.
    let resume_missing = client
        .post(format!("{base}/v1/tasks/nope/resume"))
        .send()
        .await
        .expect("post resume");
    assert_eq!(resume_missing.status(), reqwest::StatusCode::NOT_FOUND);

    // An invalid spec is rejected synchronously with 400 problem details.
    let mut invalid = harness.spec(&[], 0);
    invalid.base_ref = "  ".to_string();
    let rejected = client
        .post(format!("{base}/v1/tasks"))
        .json(&invalid)
        .send()
        .await
        .expect("post");
    assert_eq!(rejected.status(), reqwest::StatusCode::BAD_REQUEST);
    let problem: ProblemDetails = rejected.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("invalid_spec"));

    // Malformed JSON is also a problem document, not an axum plain-text body.
    let malformed = client
        .post(format!("{base}/v1/tasks"))
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .expect("post malformed");
    assert_bad_request(malformed, "invalid_json").await;

    // Unknown route and method are JSON problems too.
    let unknown_route = client
        .get(format!("{base}/v1/nope"))
        .send()
        .await
        .expect("get");
    assert_eq!(unknown_route.status(), reqwest::StatusCode::NOT_FOUND);
    let problem: ProblemDetails = unknown_route.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("route_not_found"));

    // Idempotency: same key + same body returns the same task; different body conflicts.
    let idem_spec = harness.spec(&["echo idempotent"], 0);
    let first = client
        .post(format!("{base}/v1/tasks"))
        .header("Idempotency-Key", "test-key-1")
        .json(&idem_spec)
        .send()
        .await
        .expect("idempotent post");
    assert_eq!(first.status(), reqwest::StatusCode::ACCEPTED);
    let first_body: CreateTaskResponse = first.json().await.expect("json");
    let replay = client
        .post(format!("{base}/v1/tasks"))
        .header("Idempotency-Key", "test-key-1")
        .json(&idem_spec)
        .send()
        .await
        .expect("idempotent replay");
    assert_eq!(replay.status(), reqwest::StatusCode::ACCEPTED);
    let replay_body: CreateTaskResponse = replay.json().await.expect("json");
    assert_eq!(replay_body.id, first_body.id);

    let mut different = idem_spec.clone();
    different.commands = vec!["echo other".to_string()];
    let conflict = client
        .post(format!("{base}/v1/tasks"))
        .header("Idempotency-Key", "test-key-1")
        .json(&different)
        .send()
        .await
        .expect("idempotent conflict");
    assert_eq!(conflict.status(), reqwest::StatusCode::CONFLICT);
    let problem: ProblemDetails = conflict.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("idempotency_conflict"));

    let empty_key = client
        .post(format!("{base}/v1/tasks"))
        .header("Idempotency-Key", "")
        .json(&idem_spec)
        .send()
        .await
        .expect("empty key");
    assert_eq!(empty_key.status(), reqwest::StatusCode::BAD_REQUEST);

    // Wait for the idempotent task to finish so shutdown is clean.
    wait_for_state_http(&client, &base, &first_body.id, TaskState::Completed).await;

    // List endpoint supports state filter and cursor pagination.
    let list: TaskListResponse = client
        .get(format!("{base}/v1/tasks?state=completed&limit=1"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("list json");
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.next_cursor.as_deref(), Some("1"));
    let second_page: TaskListResponse = client
        .get(format!("{base}/v1/tasks?state=completed&limit=1&cursor=1"))
        .send()
        .await
        .expect("list page 2")
        .json()
        .await
        .expect("list page 2 json");
    assert_eq!(second_page.items.len(), 1);
    assert_eq!(second_page.next_cursor, None);

    let bad_query = client
        .get(format!("{base}/v1/tasks?state=bogus"))
        .send()
        .await
        .expect("bad query");
    assert_eq!(bad_query.status(), reqwest::StatusCode::BAD_REQUEST);
    let problem: ProblemDetails = bad_query.json().await.expect("problem json");
    assert_eq!(problem.code.as_deref(), Some("invalid_query"));

    // Health and OpenAPI document.
    let health: hocketd::HealthResponse = client
        .get(format!("{base}/v1/healthz"))
        .send()
        .await
        .expect("health")
        .json()
        .await
        .expect("health json");
    assert_eq!(health.status, "ok");
    let openapi: serde_json::Value = client
        .get(format!("{base}/openapi.json"))
        .send()
        .await
        .expect("openapi")
        .json()
        .await
        .expect("openapi json");
    assert_eq!(openapi["openapi"], "3.1.0");
    assert!(openapi["paths"]["/v1/tasks"].is_object());

    // GET /metrics reports the finished tasks.
    let metrics: MetricsSnapshot = client
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("get /metrics")
        .json()
        .await
        .expect("json");
    assert_eq!(metrics.tasks_completed, 2);
    assert_eq!(metrics.tasks_cancelled, 0);
    assert_eq!(metrics.cpu_slots_total, 4);
    assert_eq!(metrics.io_slots_total, 4);
    assert_eq!(metrics.singleflight_hits, 0);
    assert_eq!(
        get_task_http(&client, &base, &id).await.status.state,
        TaskState::Completed
    );

    server.abort();
    harness.shutdown().await;
}
