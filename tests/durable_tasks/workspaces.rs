use super::*;

const FLAGS: &[&str] = &["--workspaces-root", "spaces", "--io-slots", "1"];

pub(super) fn git(root: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .current_dir(root.join("source"))
        .env_clear()
        .env("HOME", root)
        .env("PATH", std::env::var_os("PATH").unwrap())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().into()
}

pub(super) fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("source");
    fs::create_dir(&src).unwrap();
    git(root.path(), &["init", "-q"]);
    fs::write(src.join("limit"), "broken\n").unwrap();
    fs::write(src.join("old"), "stale\n").unwrap();
    fs::write(src.join(".gitignore"), "cache\n").unwrap();
    git(root.path(), &["add", "."]);
    git(root.path(), &["commit", "-qm", "base"]);
    root
}

fn base_dir(root: &Path, path: &str) -> std::path::PathBuf {
    let private = root.join("spaces").join(&path[1..]);
    let file = private.join("store.git/objects/info/alternates");
    let objects = fs::read_to_string(file).unwrap();
    Path::new(objects.trim_end())
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

impl Daemon {
    async fn request(&self, suffix: &str, data: Option<&Value>, key: &str, code: u16) -> Value {
        let url = format!("{}/v1/workspaces{suffix}", self.base);
        let mut req = match data {
            Some(body) => self.client.post(url).json(body),
            None => self.client.get(url),
        };
        if !key.is_empty() {
            req = req.header("Idempotency-Key", key);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        let text = res.text().await.unwrap();
        assert_eq!(status, code, "{text}");
        if suffix.ends_with("/diff") && status == 200 {
            json!(text)
        } else {
            serde_json::from_str(&text).unwrap()
        }
    }

    pub(super) async fn create(&self) -> (String, String) {
        let ws = self
            .request(
                "",
                Some(&json!({"repo":"source","base_ref":"HEAD"})),
                "",
                201,
            )
            .await;
        (
            format!("/{}", ws["id"].as_str().unwrap()),
            ws["head"].as_str().unwrap().into(),
        )
    }

    async fn fork(&self, path: &str, revision: &str) -> (String, String) {
        let ws = self
            .request(
                &format!("{path}/fork"),
                Some(&json!({"revision":revision})),
                "",
                201,
            )
            .await;
        (
            format!("/{}", ws["id"].as_str().unwrap()),
            ws["head"].as_str().unwrap().into(),
        )
    }

    pub(super) async fn job(&self, path: &str, body: &Value, key: &str) -> String {
        self.request(&format!("{path}/tasks"), Some(body), key, 202)
            .await["id"]
            .as_str()
            .unwrap()
            .into()
    }

    async fn delete(&self, path: &str, code: u16) {
        let res = self
            .client
            .delete(format!("{}/v1/workspaces{path}", self.base))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), code);
    }
}

#[tokio::test]
async fn rejected_save_consumes_neither_key_nor_writer_and_expiry_preserves_revision() {
    let dir = fixture();
    let root = dir.path();
    let flags = [
        "--workspaces-root",
        "spaces",
        "--max-in-flight",
        "1",
        "--task-retention-secs",
        "600",
    ];
    let d = Daemon::with_flags(root, None, &flags).await;
    let (path, revision) = d.create().await;
    let request = json!({"revision":revision,"commands":[],"save":true});
    let busy = d.submit(&spec(&[], 60_000), "busy").await;
    d.wait(&busy, "suspended_llm").await;
    let refused = d
        .request(&format!("{path}/tasks"), Some(&request), "save", 429)
        .await;
    assert_eq!(refused["code"], "task_limit");
    d.stop().await;

    let d = Daemon::with_flags(root, None, &flags).await;
    let id = d.job(&path, &request, "save").await;
    let saved = d.wait(&id, "completed").await["workspace"]["saved"]["revision"].clone();
    assert_ne!(saved, revision);
    d.stop().await;
    limits::expire(root);
    let d = Daemon::with_flags(root, None, &flags).await;
    assert_eq!(
        d.get("").await.json::<Value>().await.unwrap()["items"],
        json!([])
    );
    assert_eq!(d.request(&path, None, "", 200).await["head"], saved);
    d.stop().await;
}

#[tokio::test]
async fn opt_in_migration_and_root_identity() {
    let dir = fixture();
    let root = dir.path();
    let d = Daemon::start(root).await;
    d.request(
        "",
        Some(&json!({"repo":"source","base_ref":"HEAD"})),
        "",
        501,
    )
    .await;
    let old = d.submit(&spec(&[], 0), "old").await;
    d.wait(&old, "completed").await;
    d.stop().await;
    let d = Daemon::with_flags(root, None, FLAGS).await;
    assert_eq!(old, d.submit(&spec(&[], 0), "old").await);
    let (path, r0) = d.create().await;
    let request = json!({"revision":r0,"commands":[],"save":true});
    let task = d.job(&path, &request, "write").await;
    let saved = d.wait(&task, "completed").await;
    assert_eq!(saved["workspace"]["revision"], r0);
    let head = saved["workspace"]["saved"]["revision"].clone();
    assert_ne!(head, r0);
    d.stop().await;
    assert_failed(spawn(root, None), "--workspaces-root").await;
    assert_failed(
        spawn_args(root, None, &["--workspaces-root", "wrong"]),
        "original workspace root",
    )
    .await;
    let d = Daemon::with_flags(root, None, FLAGS).await;
    assert_eq!(d.request(&path, None, "", 200).await["head"], head);
    assert_eq!(d.job(&path, &request, "write").await, task);
    d.request(&format!("{path}/tasks"), Some(&request), "new", 409)
        .await;
    d.request(
        &format!("{path}/tasks"),
        Some(&json!({"revision":r0,"commands":[]})),
        "write",
        409,
    )
    .await;
    assert_eq!(d.post(&spec(&[], 0), "write", "local").await.0, 409);
    d.delete(&path, 204).await;
    d.request(&path, None, "", 404).await;
    assert_eq!(d.job(&path, &request, "write").await, task);
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn both_diff_paths_apply_to_the_saved_tree() {
    // Exercise two separated hunks, nested paths, CRLF and a final line
    // without a newline (which needs Git's own patch formatting).
    for format in ["sha1", "sha256"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let src = root.join("source");
        fs::create_dir_all(src.join("dir")).unwrap();
        git(root, &["init", "-q", &format!("--object-format={format}")]);
        let lines: String = (0..40).map(|i| format!("line {i}\n")).collect();
        fs::write(src.join("lines"), &lines).unwrap();
        fs::write(src.join("dir/text"), "before\r\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "base"]);

        let d = Daemon::with_flags(root, None, FLAGS).await;
        let (path, mut head) = d.create().await;
        let edit = format!(
            "test $(git rev-parse --show-object-format) = {format} && \
             git diff --cached --quiet && \
             sed '1s/line/start/;40s/line/end/' lines > tmp && mv tmp lines && \
             printf 'café\\r\\n' > dir/text"
        );
        for (command, missing_newline) in [
            (edit.as_str(), false),
            ("git diff --cached --quiet && printf tail > dir/text", true),
        ] {
            let save = json!({"revision": head, "save": true, "commands": [command]});
            let task = d.job(&path, &save, "").await;
            let result = d.wait(&task, "completed").await;
            let saved = &result["workspace"]["saved"];
            head = saved["revision"].as_str().unwrap().to_owned();
            let response = d
                .request(&format!("{path}/revisions/{head}/diff"), None, "", 200)
                .await;
            let patch = response.as_str().unwrap();
            assert_eq!(
                patch.contains("\\ No newline at end of file"),
                missing_newline
            );
            fs::write(root.join("review.diff"), patch).unwrap();
            git(root, &["apply", "--index", "../review.diff"]);
            assert_eq!(git(root, &["write-tree"]), saved["tree"]);
            git(root, &["reset", "--hard", "-q", "HEAD"]);
        }
        d.stop().await;
    }
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn wide_diff_falls_back_without_returning_a_partial_patch() {
    let dir = fixture();
    let root = dir.path();
    for i in 0..129 {
        fs::write(root.join(format!("source/item{i}")), "before\n").unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "wide"]);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (path, head) = d.create().await;
    let save = json!({
        "revision": head, "save": true,
        "commands": ["for name in item*; do echo after > \"$name\"; done"]
    });
    let task = d.job(&path, &save, "").await;
    let result = d.wait(&task, "completed").await;
    let head = result["workspace"]["saved"]["revision"].as_str().unwrap();
    let patch = d
        .request(&format!("{path}/revisions/{head}/diff"), None, "", 200)
        .await;
    assert_eq!(patch.as_str().unwrap().matches("+after\n").count(), 129);
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn check_reviewed_tree_after_cleanup_crash_and_source_removal() {
    let dir = fixture();
    let root = dir.path();
    let base = git(root, &["rev-parse", "HEAD"]);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (path, r0) = d.create().await;
    let edit = json!({
        "revision": r0,
        "commands": [
            "echo fixed > limit && rm old && echo 'grep -qx fixed limit' > check",
            "chmod +x check && touch cache extra && git add -A"
        ],
        "save": true,
        "include_new": ["check"]
    });
    let task = d.job(&path, &edit, "edit").await;
    let completed = d.wait(&task, "completed").await;
    let saved = &completed["workspace"]["saved"];
    let r1 = saved["revision"].as_str().unwrap();
    assert_eq!(saved["omitted_files"], 2);
    d.crash().await;
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    fs::write(root.join("source/limit"), "changed after submission").unwrap();
    git(root, &["commit", "-am", "move"]);
    fs::remove_dir_all(root.join("source")).unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    assert!(!root.join(".hocket/worktrees").join(task).exists());
    let diff = d
        .request(&format!("{path}/revisions/{r1}/diff"), None, "", 200)
        .await;
    let text = diff.as_str().unwrap();
    for part in [
        "new file mode 100755",
        "deleted file mode",
        "-broken",
        "+fixed",
    ] {
        assert!(text.contains(part), "{text}");
    }
    assert!(!text.contains("extra"));
    let test = json!({"revision": r1, "commands": [
        "test -x check && sh check && test ! -e old && test ! -e extra && test ! -e cache && git diff --cached --quiet",
        "echo discarded > limit"
    ]});
    let test = d.job(&path, &test, "").await;
    d.wait(&test, "completed").await;
    let r2 = d
        .job(
            &path,
            &json!({"revision":r1,"commands":["sh check; echo pass >> check"],"save":true}),
            "",
        )
        .await;
    let saved = d.wait(&r2, "completed").await;
    let next = saved["workspace"]["saved"]["revision"].as_str().unwrap();
    let retained = d
        .job(
            &path,
            &json!({"revision":next,"commands":["grep -q pass check && grep -qx fixed limit"]}),
            "",
        )
        .await;
    d.wait(&retained, "completed").await;
    let read_old = json!({
        "revision": r0,
        "commands": ["grep -q broken limit && test -e old && test ! -e check"]
    });
    let old = d.job(&path, &read_old, "").await;
    d.wait(&old, "completed").await;
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn writer_reservation_and_readers_share_one_pair() {
    let dir = fixture();
    let d = Daemon::with_flags(dir.path(), None, FLAGS).await;
    let (path, r0) = d.create().await;
    let tasks = format!("{path}/tasks");
    let write = json!({"revision":r0,"commands":["echo fixed >limit; sleep 8"],"save":true});
    let (a, b) = tokio::join!(
        d.client
            .post(format!("{}/v1/workspaces{tasks}", d.base))
            .json(&write)
            .header("Idempotency-Key", "a")
            .send(),
        d.client
            .post(format!("{}/v1/workspaces{tasks}", d.base))
            .json(&write)
            .header("Idempotency-Key", "b")
            .send()
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let (winner, other, key) = if a.status() == 202 {
        (a, b, "a")
    } else {
        (b, a, "b")
    };
    assert_eq!(winner.status(), 202);
    assert_eq!(other.status(), 409);
    let body: Value = winner.json().await.unwrap();
    let id = body["id"].as_str().unwrap();
    d.wait(id, "running").await;
    assert_eq!(d.job(&path, &write, key).await, id);
    let (independent, _) = d.fork(&path, &r0).await;
    assert_eq!(
        d.request(&independent, None, "", 200).await["retained_bytes"],
        19
    );
    d.delete(&independent, 204).await;
    let reader = d
        .job(
            &path,
            &json!({"revision":r0,"commands":["grep -qx broken limit"]}),
            "read",
        )
        .await;
    d.delete(&path, 409).await;
    assert_eq!(
        d.request(&format!("{path}/revisions/{r0}/diff"), None, "", 200)
            .await,
        ""
    );
    let cancel = d
        .client
        .post(format!("{}/v1/tasks/{id}/cancel", d.base))
        .send()
        .await
        .unwrap();
    assert!(cancel.status().is_success());
    d.wait(id, "cancelled").await;
    d.wait(&reader, "completed").await;
    let another = d.submit(&spec(&["true"], 0), "unrelated").await;
    d.wait(&another, "completed").await;
    let next = d
        .job(
            &path,
            &json!({"revision":r0,"commands":["grep -qx broken limit"],"save":true}),
            "next",
        )
        .await;
    d.wait(&next, "completed").await;
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn saves_reject_unsafe_or_undeclared_inputs_and_release_writer() {
    let dir = fixture();
    let d = Daemon::with_flags(dir.path(), None, FLAGS).await;
    let (path, r0) = d.create().await;
    for name in [
        "../escape",
        "/etc/file",
        ".git/config",
        "a//b",
        "a/./b",
        "a/.GIT/HEAD",
    ] {
        d.request(
            &format!("{path}/tasks"),
            Some(&json!({"revision":r0,"commands":[],"save":true,"include_new":[name]})),
            "",
            400,
        )
        .await;
    }
    for (cmd, include) in [
        ("echo bad >limit; false", json!([])),
        ("ln -s ../outside link", json!(["link"])),
        ("ln limit hardlink", json!([])),
        ("touch cache", json!(["cache"])),
        ("true", json!(["missing"])),
        ("sleep 4 </dev/null >/dev/null 2>&1 &", json!([])),
    ] {
        let task = d
            .job(
                &path,
                &json!({"revision":r0,"save":true,"commands":[cmd],"include_new":include}),
                "",
            )
            .await;
        let failed = d.wait(&task, "failed").await;
        assert!(failed["workspace"]["saved"].is_null());
        assert_eq!(d.request(&path, None, "", 200).await["head"], r0);
    }
    let last = d
        .job(&path, &json!({"revision":r0,"commands":[],"save":true}), "")
        .await;
    d.wait(&last, "completed").await;
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn fork_retains_only_the_selected_tree_and_outlives_its_parent() {
    let tmp = fixture();
    let root = tmp.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (a, a0) = d.create().await;
    let base = base_dir(root, &a);
    let first = d.job(&a, &json!({
        "revision":a0, "save":true, "include_new":["sub/tool"],
        "commands":["printf fix >limit && mkdir sub && cp limit sub/tool && chmod +x sub/tool && rm old"]
    }), "").await;
    let t = d.wait(&first, "completed").await;
    let selected = t["workspace"]["saved"]["revision"].as_str().unwrap();
    let next = d
        .job(
            &a,
            &json!({
                "revision":selected, "save":true, "commands":["printf unrelated >limit"]
            }),
            "",
        )
        .await;
    let t = d.wait(&next, "completed").await;
    let other_tree = t["workspace"]["saved"]["tree"].as_str().unwrap();
    let parent = d.request(&a, None, "", 200).await;
    assert_eq!(parent["retained_bytes"], 31);
    fs::remove_dir_all(root.join("source")).unwrap();

    let (b, b0) = d.fork(&a, selected).await;
    assert_ne!(a, b);
    assert_ne!(b0, selected);
    assert_eq!(base_dir(root, &b), base);
    let child = d.request(&b, None, "", 200).await;
    assert_eq!(child["base"], parent["base"]);
    assert_eq!(child["retained_bytes"], 22); // Two paths, one new 3-byte blob.
    let diff = d
        .request(&format!("{a}/revisions/{selected}/diff"), None, "", 200)
        .await;
    assert_eq!(
        d.request(&format!("{b}/revisions/{b0}/diff"), None, "", 200)
            .await,
        diff
    );
    d.request(&format!("{b}/revisions/{selected}/diff"), None, "", 404)
        .await;
    d.request(&format!("{a}/fork"), Some(&json!({"revision":b0})), "", 404)
        .await;

    let check = format!("test ! -e old && test -x sub/tool && grep -qx fix limit && cmp limit sub/tool && git diff --cached --quiet && ! git cat-file -e {other_tree}");
    let edit = d
        .job(
            &b,
            &json!({
                "revision":b0,"save":true,"commands":[check,"printf child >limit"]
            }),
            "",
        )
        .await;
    let t = d.wait(&edit, "completed").await;
    let b1 = &t["workspace"]["saved"]["revision"];
    assert_eq!(d.request(&b, None, "", 200).await["retained_bytes"], 27);
    assert_eq!(d.request(&a, None, "", 200).await, parent);
    let (c, _) = d.fork(&b, &b0).await;
    d.delete(&c, 204).await;
    d.delete(&a, 204).await;
    d.crash().await;

    let d = Daemon::with_flags(root, None, FLAGS).await;
    d.request(&a, None, "", 404).await;
    let revert = d
        .job(
            &b,
            &json!({
                "revision":b1,"save":true,
                "commands":["grep -qx child limit && test -x sub/tool && cp sub/tool limit"]
            }),
            "",
        )
        .await;
    d.wait(&revert, "completed").await;
    assert_eq!(d.request(&b, None, "", 200).await["retained_bytes"], 27);
    assert_eq!(
        d.request(&format!("{b}/revisions/{b0}/diff"), None, "", 200)
            .await,
        diff
    );
    d.delete(&b, 204).await;
    assert!(!base.exists());
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn merge_uses_the_selected_fork_point_and_survives_parent_deletion() {
    let tmp = fixture();
    let root = tmp.path();
    fs::write(root.join("source/.gitattributes"), "limit merge=union\n").unwrap();
    git(root, &["add", ".gitattributes"]);
    git(root, &["commit", "-qm", "attributes"]);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (a, a0) = d.create().await;
    async fn save(d: &Daemon, path: &str, revision: &str, text: &str) -> String {
        let task = json!({
            "revision": revision, "save": true,
            "commands": [format!("printf '{text}\\n' > limit")]
        });
        let job = d.job(path, &task, "").await;
        d.wait(&job, "completed").await["workspace"]["saved"]["revision"]
            .as_str()
            .unwrap()
            .into()
    }
    let common = save(&d, &a, &a0, "first\\ngap\\nlast").await;
    let (b, b0) = d.fork(&a, &common).await;
    let selected = save(&d, &a, &common, "agent\\ngap\\nlast").await;
    let local = save(&d, &b, &b0, "first\\ngap\\nuser").await;
    let a_head = save(&d, &a, &selected, "later").await;
    let b_head = save(&d, &b, &local, "later too").await;
    let url = format!("{a}/merge");
    let mut spec = json!({"revision":selected, "onto_id":&b[1..], "onto_revision":local});
    // Both sides replaced the imported file. A tracked union driver must
    // never suppress the conflict or leave an extra store behind.
    let stores = || {
        fs::read_dir(root.join("spaces"))
            .unwrap()
            .flatten()
            .filter(|e| e.path().join("store.git").is_dir())
            .count()
    };
    let before = stores();
    let conflict = d.request(&url, Some(&spec), "", 409).await;
    assert!(conflict["detail"].as_str().unwrap().contains("limit"));
    assert_eq!(stores(), before);
    spec["base_revision"] = json!(b0);
    d.request(&url, Some(&spec), "", 404).await;
    spec["base_revision"] = json!(common);
    let result = d.request(&url, Some(&spec), "", 201).await;
    assert_eq!(d.request(&a, None, "", 200).await["head"], a_head);
    assert_eq!(d.request(&b, None, "", 200).await["head"], b_head);
    let merged = &result["workspace"];
    let c = format!("/{}", merged["id"].as_str().unwrap());
    let rev = merged["head"].as_str().unwrap();
    d.delete(&a, 204).await;
    d.delete(&b, 204).await;
    d.crash().await;
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let patch = d
        .request(&format!("{c}/revisions/{rev}/diff"), None, "", 200)
        .await;
    let patch = patch.as_str().unwrap();
    assert!(
        patch.contains("-first\n+agent") && !patch.contains("+user"),
        "{patch}"
    );
    let tree = result["tree"].as_str().unwrap();
    let task = json!({"revision":rev, "commands":[
        "git diff --cached --quiet",
        "printf 'agent\\ngap\\nuser\\n' | cmp - limit",
        format!("git add -u && test $(git write-tree) = {tree}")
    ]});
    let check = d.job(&c, &task, "").await;
    d.wait(&check, "completed").await;
    d.delete(&c, 204).await;
    assert_eq!(stores(), 0);
    d.stop().await;
}

#[tokio::test]
async fn merge_checks_request_and_workspace_count_before_publication() {
    let tmp = fixture();
    let d = Daemon::with_flags(
        tmp.path(),
        None,
        &["--workspaces-root", "spaces", "--max-workspaces", "2"],
    )
    .await;
    let (a, rev) = d.create().await;
    let path = format!("{a}/merge");
    let mut spec = json!({"revision":rev, "onto_id":&a[1..], "onto_revision":rev});
    let mut invalid = spec.clone();
    invalid["save"] = json!(true);
    d.request(&path, Some(&invalid), "", 400).await;
    spec["onto_revision"] = json!("HEAD");
    d.request(&path, Some(&spec), "", 404).await;
    spec["onto_revision"] = json!(rev);
    let result = d.request(&path, Some(&spec), "", 201).await;
    assert_ne!(result["workspace"]["head"], rev);
    d.request(&path, Some(&spec), "", 507).await;
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn merge_over_budget_retires_the_unpublished_base_and_result() {
    let tmp = fixture();
    let root = tmp.path();
    let d = Daemon::with_flags(
        root,
        None,
        &["--workspaces-root", "spaces", "--workspace-max-bytes", "25"],
    )
    .await;
    // Each input fits with one extra five-byte file. Together they need 29.
    let (a, a0) = d.create().await;
    let (b, b0) = d.fork(&a, &a0).await;
    let mut revisions = vec![];
    for (path, rev, file) in [(&a, a0, "agent"), (&b, b0, "local")] {
        let task = json!({
            "revision":rev, "save":true, "include_new":[file],
            "commands":[format!("printf {file} > {file}")]
        });
        let job = d.job(path, &task, "").await;
        revisions.push(d.wait(&job, "completed").await["workspace"]["saved"]["revision"].clone());
    }
    let spec = json!({"revision":revisions[0], "onto_id":&b[1..], "onto_revision":revisions[1]});
    d.request(&format!("{a}/merge"), Some(&spec), "", 507).await;
    for (path, rev) in [&a, &b].into_iter().zip(revisions) {
        assert_eq!(d.request(path, None, "", 200).await["head"], rev);
        d.delete(path, 204).await;
    }
    assert!(!fs::read_dir(root.join("spaces"))
        .unwrap()
        .flatten()
        .any(|e| e.path().join("store.git").is_dir()));
    d.stop().await;
}

#[tokio::test]
async fn fork_validates_input_and_rolls_back_catalog_failure() {
    let tmp = fixture();
    let root = tmp.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (a, a0) = d.create().await;
    let path = format!("{a}/fork");
    for bad in [json!({}), json!({"revision":a0,"commands":[]}), json!([])] {
        d.request(&path, Some(&bad), "", 400).await;
    }
    d.request(&path, Some(&json!({"revision":"HEAD"})), "", 404)
        .await;
    d.stop().await;
    let db = Connection::open(root.join("tasks.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER stop_fork BEFORE INSERT ON revisions
        BEGIN SELECT RAISE(ABORT, 'failed initial pin'); END;",
    )
    .unwrap();
    drop(db);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    d.request(&path, Some(&json!({"revision":a0})), "", 503)
        .await;
    d.crash().await;
    let db = Connection::open(root.join("tasks.db")).unwrap();
    db.execute_batch("DROP TRIGGER stop_fork").unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM workspaces", [], |r| r
            .get::<_, usize>(0))
            .unwrap(),
        1
    );
    drop(db);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    assert_eq!(
        fs::read_dir(root.join("spaces"))
            .unwrap()
            .flatten()
            .filter(|e| e.path().join("store.git").is_dir())
            .count(),
        2
    );
    let (b, _) = d.fork(&a, &a0).await;
    d.delete(&b, 204).await;
    assert_eq!(d.request(&a, None, "", 200).await["head"], a0);
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn fork_checks_quota_and_rejects_missing_delta() {
    let tmp = fixture();
    let root = tmp.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (a, a0) = d.create().await;
    let id = d
        .job(
            &a,
            &json!({"revision":a0,"commands":["printf unique >limit"],"save":true}),
            "",
        )
        .await;
    let t = d.wait(&id, "completed").await;
    let rev = &t["workspace"]["saved"]["revision"];
    d.stop().await;
    let d = Daemon::with_flags(
        root,
        None,
        &["--workspaces-root", "spaces", "--workspace-max-bytes", "24"],
    )
    .await;
    let path = format!("{a}/fork");
    d.request(&path, Some(&json!({"revision":rev})), "", 507)
        .await;
    // The earlier revision fits even though the parent's whole history does not.
    let (b, _) = d.fork(&a, &a0).await;
    assert_eq!(d.request(&b, None, "", 200).await["retained_bytes"], 19);
    d.stop().await;
    fs::write(root.join("source/other"), "unique").unwrap();
    let oid = git(root, &["hash-object", "other"]);
    fs::remove_file(
        root.join("spaces")
            .join(&a[1..])
            .join("store.git/objects")
            .join(&oid[..2])
            .join(&oid[2..]),
    )
    .unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    d.request(&path, Some(&json!({"revision":rev})), "", 500)
        .await;
    assert_eq!(d.request(&a, None, "", 200).await["head"], *rev);
    d.stop().await;
}

#[tokio::test]
async fn retention_count_and_byte_budgets() {
    let dir = fixture();
    let d = Daemon::with_flags(
        dir.path(),
        None,
        &[
            "--workspaces-root",
            "owned",
            "--max-workspaces",
            "1",
            "--workspace-max-bytes",
            "20",
        ],
    )
    .await;
    let (path, r0) = d.create().await;
    d.request(
        &format!("{path}/fork"),
        Some(&json!({"revision":r0})),
        "",
        507,
    )
    .await;
    d.request(
        "",
        Some(&json!({"repo":"source","base_ref":"HEAD"})),
        "",
        507,
    )
    .await;
    let id = d
        .job(&path, &json!({"revision":r0,"commands":[],"save":true}), "")
        .await;
    let saved = d.wait(&id, "completed").await;
    let info = d.request(&path, None, "", 200).await;
    assert_eq!(info["head"], saved["workspace"]["saved"]["revision"]);
    assert_eq!(info["retained_bytes"], 19);
    assert_eq!(saved["workspace"]["saved"]["bytes"], 19);
    d.delete(&path, 204).await;
    d.create().await;
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn expiry_cannot_remove_a_checkout_in_use() {
    let dir = fixture();
    let root = dir.path();
    let d = Daemon::with_flags(
        root,
        None,
        &[
            "--workspaces-root",
            "spaces",
            "--workspace-ttl-secs",
            "2",
            "--max-workspaces",
            "1",
        ],
    )
    .await;
    let (path, r0) = d.create().await;
    let id = d
        .job(
            &path,
            &json!({"revision":r0,"commands":["sleep 8; cat limit"]}),
            "",
        )
        .await;
    d.wait(&id, "running").await;
    sleep(Duration::from_millis(2150)).await;
    d.request(&path, None, "", 404).await;
    d.request(
        &format!("{path}/fork"),
        Some(&json!({"revision":r0})),
        "",
        404,
    )
    .await;
    d.request(
        "",
        Some(&json!({"repo":"source","base_ref":"HEAD"})),
        "",
        507,
    )
    .await;
    assert!(root.join("spaces").join(&path[1..]).exists());
    d.client
        .post(format!("{}/v1/tasks/{id}/cancel", d.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    d.create().await;
    assert!(!root.join("spaces").join(&path[1..]).exists());
    d.stop().await;
}

#[tokio::test]
async fn retry_reclaims_a_failed_save_without_a_restart() {
    let dir = fixture();
    let root = dir.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (path, r0) = d.create().await;
    let refs = root
        .join("spaces")
        .join(&path[1..])
        .join("store.git/refs/hocket");
    d.stop().await;
    // Make the provisional name predictable without reading the exclusively
    // locked database during the two failures and retry.
    let rev = "12345678-1234-4abc-8000-000000000002";
    let db = root.join("tasks.db");
    Connection::open(&db)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER fixed_revision AFTER INSERT ON workspace_saves BEGIN
           UPDATE workspace_saves SET revision='{rev}' WHERE workspace=NEW.workspace;
         END;"
        ))
        .unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let bad = json!({"revision":r0,"save":true,"commands":[],"include_new":["missing"]});
    for _ in 0..2 {
        let id = d.job(&path, &bad, "").await;
        d.wait(&id, "failed").await;
        // Model failure after the ref write. The next save must remove
        // this name before it can create a private pin with create_new.
        assert!(!refs.join(rev).exists());
        fs::copy(refs.join(&r0), refs.join(rev)).unwrap();
        assert_eq!(d.request(&path, None, "", 200).await["head"], r0);
    }
    let req = json!({"revision":r0,"save":true,"commands":[]});
    let id = d.job(&path, &req, "").await;
    let result = d.wait(&id, "completed").await;
    assert_eq!(result["workspace"]["saved"]["revision"], rev);
    d.stop().await;
    assert_eq!(
        Connection::open(db)
            .unwrap()
            .query_one("SELECT count(*) FROM workspace_saves", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(refs.join(r0).is_file());
}

#[tokio::test]
async fn upgrade_preserves_published_refs_and_discards_legacy_orphans() {
    let dir = fixture();
    let root = dir.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (a, saved) = d.create().await;
    let (b, original) = d.create().await;
    d.stop().await;
    let first = root.join("spaces").join(&a[1..]);
    let second = root.join("spaces").join(&b[1..]);
    let private = "12345678-1234-4abc-8000-000000000001";
    let refs = second.join("store.git/refs/hocket");
    fs::copy(refs.join(&original), refs.join(private)).unwrap();
    fs::write(first.join("pending"), &saved).unwrap();
    fs::write(second.join("pending"), private).unwrap();
    let db = root.join("tasks.db");
    Connection::open(&db)
        .unwrap()
        .execute_batch("DROP TABLE workspace_saves; PRAGMA user_version=3;")
        .unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    assert!(!first.join("pending").exists() && !second.join("pending").exists());
    assert!(first.join("store.git/refs/hocket").join(saved).is_file());
    assert!(!refs.join(private).exists());
    assert!(refs.join(&original).is_file());
    let req = json!({"revision":original,"save":true,"commands":[]});
    let id = d.job(&b, &req, "").await;
    d.wait(&id, "completed").await;
    d.stop().await;
    assert_eq!(
        Connection::open(db)
            .unwrap()
            .query_one("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4
    );
}

#[tokio::test]
async fn interrupted_publication_does_not_commit_a_partial_head() {
    let dir = fixture();
    let root = dir.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (path, r0) = d.create().await;
    d.stop().await;
    let db = root.join("tasks.db");
    // Inject a write failure *after* the head update but before the task write.
    Connection::open(&db).unwrap().execute_batch(
        "CREATE TRIGGER no_space BEFORE UPDATE ON tasks WHEN json_extract(new.snapshot,'$.state')='completed'
         BEGIN SELECT RAISE(ABORT,'disk full during publication'); END;"
    ).unwrap();
    let mut d = Daemon::with_flags(root, None, FLAGS).await;
    let req = json!({"revision":r0,"save":true,"commands":[]});
    let id = d.job(&path, &req, "once").await;
    let exit = timeout(WAIT, d.child.wait()).await.unwrap().unwrap();
    assert!(!exit.success());
    let conn = Connection::open(&db).unwrap();
    assert_eq!(
        conn.query_row("SELECT count(*) FROM revisions", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    let save: String = conn
        .query_one(
            "SELECT revision FROM workspace_saves WHERE workspace=? AND abandoned=0",
            [&path[1..]],
            |r| r.get(0),
        )
        .unwrap();
    let space = root.join("spaces").join(&path[1..]);
    let pin = space.join("store.git/refs/hocket").join(save);
    assert!(pin.is_file());
    assert_eq!(space.join("pending").exists(), !cfg!(target_os = "linux"));
    conn.execute_batch("DROP TRIGGER no_space").unwrap();
    drop(conn);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    assert!(!pin.exists());
    assert_eq!(d.request(&path, None, "", 200).await["head"], r0);
    assert_eq!(id, d.job(&path, &req, "once").await);
    let failed = d.wait(&id, "failed").await;
    assert!(failed["status"]["error"]
        .as_str()
        .unwrap()
        .contains("unknown"));
    let next = d.job(&path, &req, "new").await;
    d.wait(&next, "completed").await;
    d.stop().await;
    assert_eq!(
        Connection::open(db)
            .unwrap()
            .query_one("SELECT count(*) FROM workspace_saves", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn last_file_deletion_and_missing_objects_never_fall_back_to_source() {
    let dir = fixture();
    let root = dir.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (path, r0) = d.create().await;
    let id = d
        .job(
            &path,
            &json!({
                "revision":r0, "save":true, "commands":["rm limit old .gitignore"]
            }),
            "",
        )
        .await;
    let empty = d.wait(&id, "completed").await;
    let next = &empty["workspace"]["saved"]["revision"];
    let diff = d
        .request(
            &format!("{path}/revisions/{}/diff", next.as_str().unwrap()),
            None,
            "",
            200,
        )
        .await;
    assert_eq!(
        diff.as_str().unwrap().matches("deleted file mode").count(),
        3
    );
    let (fork, head) = d.fork(&path, next.as_str().unwrap()).await;
    assert_eq!(
        d.request(&format!("{fork}/revisions/{head}/diff"), None, "", 200)
            .await,
        diff
    );
    let read = d
        .job(
            &path,
            &json!({
                "revision":next, "commands":["test ! -e limit && git diff --cached --quiet"]
            }),
            "",
        )
        .await;
    d.wait(&read, "completed").await;
    d.stop().await;

    let blob = git(root, &["rev-parse", "HEAD:limit"]);
    let objects = base_dir(root, &path).join("store.git/objects");
    fs::remove_file(objects.join(&blob[..2]).join(&blob[2..])).unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let id = d
        .job(&path, &json!({"revision":r0, "commands":["true"]}), "")
        .await;
    d.wait(&id, "failed").await;
    assert_eq!(&d.request(&path, None, "", 200).await["head"], next);
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn cancelling_a_queued_writer_releases_the_reservation_and_diff_is_bounded() {
    let dir = fixture();
    let d = Daemon::with_flags(dir.path(), None, FLAGS).await;
    let (path, r0) = d.create().await;
    let busy = d.submit(&spec(&["sleep 10"], 0), "block").await;
    d.wait(&busy, "running").await;
    let write = json!({
        "revision": r0,
        "save": true,
        "commands": ["head -c 1100000 /dev/zero | tr '\\000' a >limit"]
    });
    let first = d.job(&path, &write, "pending").await;
    d.wait(&first, "admitted").await;
    d.request(&format!("{path}/tasks"), Some(&write), "next", 409)
        .await;
    for id in [&first, &busy] {
        d.client
            .post(format!("{}/v1/tasks/{id}/cancel", d.base))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        d.wait(id, "cancelled").await;
    }
    let next = d.job(&path, &write, "next").await;
    let result = d.wait(&next, "completed").await;
    let saved = &result["workspace"]["saved"];
    let head = saved["revision"].as_str().unwrap();
    d.request(&format!("{path}/revisions/{head}/diff"), None, "", 507)
        .await;
    assert_eq!(d.request(&path, None, "", 200).await["head"], head);
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn incremental_snapshots_keep_replacements_modes_and_directory_transitions() {
    let tmp = fixture();
    let root = tmp.path();
    let src = root.join("source");
    fs::create_dir_all(src.join("d/sub")).unwrap();
    fs::write(src.join("d/sub/a"), "one\n").unwrap();
    fs::write(src.join("script"), "echo ok\n").unwrap();
    fs::write(src.join("replace"), "abc\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "paths"]);

    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (path, r0) = d.create().await;
    let edit = r#"set -e
        touch -r limit ref
        echo repair >limit
        touch -r ref limit
        echo xyz >tmp
        touch -r replace tmp
        mv tmp replace
        chmod +x script
        rm old
        mkdir old
        echo created >old/child
        rm -r d
        echo leaf >d
        git add -A
    "#;
    let task = d
        .job(
            &path,
            &json!({"revision":r0,"commands":[edit],"save":true,
        "include_new":["old/child","d"]}),
            "",
        )
        .await;
    let result = d.wait(&task, "completed").await;
    let saved = &result["workspace"]["saved"];
    let head = &saved["revision"];
    assert_eq!(saved["omitted_files"], 1);
    let check = r#"git diff --cached --quiet && test ! -e ref && test -x script &&
        test "$(cat limit)" = repair && test "$(cat replace)" = xyz &&
        test "$(cat old/child)" = created && test "$(cat d)" = leaf"#;
    let task = d
        .job(
            &path,
            &json!({"revision":head,"commands":[check],"save":true}),
            "",
        )
        .await;
    let again = d.wait(&task, "completed").await;
    assert_eq!(again["workspace"]["saved"]["tree"], saved["tree"]);
    assert_eq!(again["workspace"]["saved"]["bytes"], saved["bytes"]);
    let (fork, fork_head) = d.fork(&path, head.as_str().unwrap()).await;
    let probe = d
        .job(&fork, &json!({"revision":fork_head,"commands":[check]}), "")
        .await;
    d.wait(&probe, "completed").await;

    let check = r#"test "$(cat old)" = stale && test "$(cat d/sub/a)" = one &&
        test ! -x script && test "$(cat limit)" = broken && test "$(cat replace)" = abc"#;
    let task = d
        .job(&path, &json!({"revision":r0,"commands":[check]}), "")
        .await;
    d.wait(&task, "completed").await;
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn stale_and_partial_templates_are_disposable_and_missing_objects_are_errors() {
    let tmp = fixture();
    let root = tmp.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (path, r0) = d.create().await;
    d.stop().await;
    let dir = base_dir(root, &path);
    for name in ["checkout-base", "checkout-base.tmp"] {
        fs::create_dir_all(dir.join(name)).unwrap();
        fs::write(dir.join(name).join("limit"), "poison\n").unwrap();
    }
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let body = json!({"revision":r0,"commands":["test \"$(cat limit)\" = broken"]});
    let read = d.job(&path, &body, "").await;
    d.wait(&read, "completed").await;
    assert!(!dir.join("checkout-base.tmp").exists());

    // Removing a blob while the seed is warm must still fail.
    let id = git(root, &["rev-parse", "HEAD:limit"]);
    fs::remove_file(dir.join("store.git/objects").join(&id[..2]).join(&id[2..])).unwrap();
    let read = d.job(&path, &body, "").await;
    d.wait(&read, "failed").await;
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn published_blobs_count_once_even_at_quota_across_restarts() {
    let tmp = fixture();
    let root = tmp.path();
    let flags = &["--workspaces-root", "spaces", "--workspace-max-bytes", "23"];
    let d = Daemon::with_flags(root, None, flags).await;
    let (path, initial) = d.create().await;
    // Two changed paths, one new blob. The checkout is 14 bytes, history is 19 + 4.
    let write = "printf test >limit && cp limit old";
    let save = |rev: &Value, cmd: &str| json!({"revision":rev,"commands":[cmd],"save":true});
    let id = d.job(&path, &save(&json!(initial), write), "").await;
    let t = d.wait(&id, "completed").await;
    let saved = &t["workspace"]["saved"];
    assert_eq!(saved["bytes"], 14);
    let head = &saved["revision"];
    for body in [
        save(head, "printf x >limit"),
        // Existing content cannot be multiplied beyond the single-checkout cap.
        json!({"revision":head, "commands":["cp limit a && cp limit b && cp limit c"],
              "include_new":["a","b","c"],"save":true}),
    ] {
        let id = d.job(&path, &body, "").await;
        d.wait(&id, "failed").await;
        let info = d.request(&path, None, "", 200).await;
        assert_eq!(&info["head"], head);
        assert_eq!(info["retained_bytes"], 23);
    }
    d.stop().await;
    let d = Daemon::with_flags(root, None, flags).await;
    let mut rev = head.clone();
    for cmd in ["git restore limit old", "chmod +x old", write] {
        let id = d.job(&path, &save(&rev, cmd), "").await;
        let t = d.wait(&id, "completed").await;
        rev = t["workspace"]["saved"]["revision"].clone();
        let info = d.request(&path, None, "", 200).await;
        assert_eq!(info["head"], rev);
        assert_eq!(info["retained_bytes"], 23);
    }
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn siblings_share_only_the_pinned_base_until_the_last_delete() {
    let tmp = fixture();
    let root = tmp.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let ((a, a0), (b, b0)) = tokio::join!(d.create(), d.create());
    let base = base_dir(root, &a);
    assert_eq!(base, base_dir(root, &b));
    assert_ne!(a0, b0);
    let blob = git(root, &["rev-parse", "HEAD:limit"]);
    let loose = format!("store.git/objects/{}/{}", &blob[..2], &blob[2..]);
    assert!(base.join(&loose).is_file());
    for path in [&a, &b] {
        assert!(!root.join("spaces").join(&path[1..]).join(&loose).exists());
    }

    let id = d
        .job(
            &a,
            &json!({"revision":a0,"save":true,"commands":["printf mine >limit"]}),
            "",
        )
        .await;
    let t = d.wait(&id, "completed").await;
    let other_tree = t["workspace"]["saved"]["tree"].as_str().unwrap();
    let check = format!(
        "test \"$(cat limit)\" = broken && ! git cat-file -e {other_tree} && printf yours >limit"
    );
    let id = d
        .job(
            &b,
            &json!({"revision":b0,"save":true,"commands":[check]}),
            "",
        )
        .await;
    let saved = d.wait(&id, "completed").await;
    let b1 = &saved["workspace"]["saved"]["revision"];
    assert_eq!(d.request(&a, None, "", 200).await["retained_bytes"], 23);
    assert_eq!(d.request(&b, None, "", 200).await["retained_bytes"], 24);
    git(
        root,
        &["commit", "--allow-empty", "-qm", "same tree, new commit"],
    );
    let (c, _) = d.create().await;
    assert_ne!(base, base_dir(root, &c));
    d.delete(&c, 204).await;
    d.delete(&a, 204).await;
    assert!(base.is_dir());
    d.stop().await;

    fs::remove_dir_all(root.join("source")).unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    for (rev, contents) in [(json!(b0), "broken"), (b1.clone(), "yours")] {
        let check = format!(
            "test \"$(cat limit)\" = {contents} && test \"$(git show HEAD:limit)\" = broken"
        );
        let id = d
            .job(&b, &json!({"revision":rev,"commands":[check]}), "")
            .await;
        d.wait(&id, "completed").await;
    }
    d.delete(&b, 204).await;
    assert!(!base.exists());
    d.stop().await;
}

#[tokio::test]
async fn upgrade_counts_published_v2_blobs_and_keeps_legacy_pins() {
    let tmp = fixture();
    let root = tmp.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (path, r0) = d.create().await;
    let id = d
        .job(&path, &json!({"revision":r0,"commands":[],"save":true}), "")
        .await;
    let t = d.wait(&id, "completed").await;
    let head = &t["workspace"]["saved"]["revision"];
    d.stop().await;

    // Recreate a v2 standalone store with a second pin of the same tree.
    let base = base_dir(root, &path);
    let private = root.join("spaces").join(&path[1..]).join("store.git");
    fs::remove_dir_all(private.join("objects")).unwrap();
    fs::rename(base.join("store.git/objects"), private.join("objects")).unwrap();
    fs::write(root.join("source/unpublished"), "failed save").unwrap();
    git(
        root,
        &[
            "--git-dir",
            private.to_str().unwrap(),
            "hash-object",
            "-w",
            "unpublished",
        ],
    );
    Connection::open(root.join("tasks.db"))
        .unwrap()
        .execute_batch(
            "DROP TABLE workspace_saves;
         DROP INDEX workspace_base_users;
         ALTER TABLE workspaces DROP COLUMN base_id;
         DROP TABLE workspace_bases;
         DROP TABLE workspace_blobs;
         UPDATE workspaces SET bytes=38;
         PRAGMA user_version=2;",
        )
        .unwrap();
    let oid = git(root, &["rev-parse", "HEAD:limit"]);
    fs::remove_dir_all(root.join("source")).unwrap();
    // A failed history walk must roll back the schema change as well.
    let blob = private.join("objects").join(&oid[..2]).join(&oid[2..]);
    let away = root.join("held");
    fs::rename(&blob, &away).unwrap();
    assert_failed(
        spawn_args(root, None, FLAGS),
        "workspace Git operation failed",
    )
    .await;
    let db = Connection::open(root.join("tasks.db")).unwrap();
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 2);
    drop(db);
    fs::rename(away, blob).unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let ws = d.request(&path, None, "", 200).await;
    assert_eq!(&ws["head"], head);
    assert_eq!(ws["retained_bytes"], 19);
    let id = d
        .job(
            &path,
            &json!({"revision":head,"commands":[],"save":true}),
            "",
        )
        .await;
    d.wait(&id, "completed").await;
    assert_eq!(d.request(&path, None, "", 200).await["retained_bytes"], 19);
    assert!(!base.exists());
    let (fork, fork_head) = d.fork(&path, head.as_str().unwrap()).await;
    d.delete(&path, 204).await;
    assert_eq!(
        d.request(&format!("{fork}/revisions/{fork_head}/diff"), None, "", 200)
            .await,
        ""
    );
    d.stop().await;
}

#[tokio::test]
async fn reject_a_private_store_redirected_to_another_workspaces_objects() {
    let temp = fixture();
    let root = temp.path();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (a, a0) = d.create().await;
    let (b, b0) = d.create().await;
    let private = |path: &str| {
        root.join("spaces")
            .join(&path[1..])
            .join("store.git/objects")
    };
    let alt = private(&a).join("info/alternates");
    // B would resolve the requested commit through the same base.
    fs::write(alt, format!("{}\n", private(&b).display())).unwrap();
    let id = d.job(&a, &json!({"revision":a0,"commands":[]}), "").await;
    let failure = d.wait(&id, "failed").await;
    assert!(failure["status"]["error"]
        .as_str()
        .unwrap()
        .contains("unexpected workspace alternate"));
    d.request(&format!("{a}/fork"), Some(&json!({"revision":a0})), "", 500)
        .await;
    d.delete(&a, 204).await;
    let id = d.job(&b, &json!({"revision":b0,"commands":[]}), "").await;
    d.wait(&id, "completed").await;
    d.stop().await;
}

#[cfg(all(target_os = "linux", not(feature = "cgroup")))]
#[tokio::test]
async fn packed_linux_base_keeps_private_edits_and_rejects_missing_data() {
    let tmp = fixture();
    let root = tmp.path();
    let src = root.join("source");
    for i in 0..1024 {
        fs::write(src.join(format!("file-{i}")), format!("test-{i}\n")).unwrap();
    }
    fs::create_dir(src.join("sub")).unwrap();
    fs::copy(src.join("file-0"), src.join("sub/duplicate")).unwrap();
    fs::write(src.join("empty"), "").unwrap();
    let common = "shared input\n".repeat(1024);
    for suffix in ["one", "two"] {
        fs::write(src.join(suffix), format!("{common}{suffix}\n")).unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "large base"]);
    git(root, &["repack", "-adf"]);
    fs::write(src.join("loose"), "also imported\n").unwrap();
    git(root, &["add", "loose"]);
    git(root, &["commit", "-qm", "mixed packed and loose objects"]);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    // A valid zlib stream of the right size under the wrong object name
    // must not publish a base. Retry the same commit after restoring it.
    let loose_path = |id: String| src.join(".git/objects").join(&id[..2]).join(&id[2..]);
    let original = loose_path(git(root, &["rev-parse", "HEAD:loose"]));
    fs::write(src.join("other"), "fake imported\n").unwrap();
    let wrong = loose_path(git(root, &["hash-object", "-w", "other"]));
    let saved = root.join("original");
    fs::rename(&original, &saved).unwrap();
    fs::rename(wrong, &original).unwrap();
    let failure = d
        .request(
            "",
            Some(&json!({"repo":"source","base_ref":"HEAD"})),
            "",
            500,
        )
        .await;
    assert!(
        failure["detail"]
            .as_str()
            .unwrap()
            .contains("damaged source object"),
        "{failure}"
    );
    fs::rename(saved, original).unwrap();
    let (a, rev) = d.create().await;
    let (b, old) = d.create().await;
    let base = base_dir(root, &a);
    assert_eq!(base, base_dir(root, &b));
    let objects = base.join("store.git/objects");
    for object in ["HEAD:file-0", "HEAD^{tree}", "HEAD:sub"] {
        let oid = git(root, &["rev-parse", object]);
        assert!(!objects.join(&oid[..2]).join(&oid[2..]).exists());
    }
    let packs: Vec<_> = fs::read_dir(objects.join("pack"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(packs.len(), 2 * 17);
    assert!(packs
        .iter()
        .all(|p| p.metadata().unwrap().permissions().readonly()));
    let indexes: Vec<_> = packs
        .iter()
        .filter(|p| p.extension().unwrap() == "idx")
        .collect();
    assert_eq!(indexes.len(), 17);
    for index in &indexes {
        let listing = git(root, &["verify-pack", "-v", index.to_str().unwrap()]);
        // Each blob must stand on its own. Delta entries have two extra columns.
        assert!(listing
            .lines()
            .filter(|line| line.contains(" blob "))
            .all(|line| line.split_whitespace().count() == 5));
    }
    let index = indexes[0];
    // One edited file changes at most two blob shards and the tree shard.
    fs::write(src.join("file-1"), "different\n").unwrap();
    git(root, &["commit", "-qam", "change one path"]);
    let (second, second_rev) = d.create().await;
    let other = base_dir(root, &second).join("store.git/objects/pack");
    let shared = packs
        .iter()
        .filter(|p| {
            use std::os::unix::fs::MetadataExt;
            other
                .join(p.file_name().unwrap())
                .metadata()
                .is_ok_and(|m| m.ino() == p.metadata().unwrap().ino())
        })
        .count();
    assert!((2 * 14..2 * 17).contains(&shared), "{shared}");
    let body = json!({
        "revision":second_rev,
        "commands":["grep -qx different file-1 && grep -qx test-0 file-0"]
    });
    let check = d.job(&second, &body, "").await;
    d.wait(&check, "completed").await;
    d.delete(&second, 204).await;
    let count = d.request(&a, None, "", 200).await["retained_bytes"]
        .as_u64()
        .unwrap();
    let edit = json!({
        "revision": rev,
        "commands": ["echo changed >file-0 && rm file-1023"],
        "save": true,
    });
    let task = d.job(&a, &edit, "").await;
    let head = d.wait(&task, "completed").await["workspace"]["saved"]["revision"].clone();
    assert_eq!(
        d.request(&a, None, "", 200).await["retained_bytes"],
        count + 8
    );
    d.stop().await;
    fs::remove_dir_all(src).unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let verify = concat!(
        "grep -qx changed file-0 && grep -qx test-0 sub/duplicate && ",
        "test ! -s empty && test ! -e file-1023 && ",
        "grep -qx 'also imported' loose && grep -qx one one && grep -qx two two && ",
        "git diff --cached --quiet && git add -u && ",
        "git diff --cached --name-only | grep -qx file-1023 && echo damaged >.git/index",
    );
    let task = d
        .job(&a, &json!({"revision":head,"commands":[verify]}), "")
        .await;
    d.wait(&task, "completed").await;
    // A previous task staged changes and overwrote its own index. The
    // next checkout must still have a private index at the original base.
    let body = json!({"revision":old,"commands":[
        "git diff --cached --quiet && git ls-files --error-unmatch file-1023 && grep -qx test-0 file-0 && grep -qx test-1023 file-1023"
    ]});
    let task = d.job(&b, &body, "").await;
    d.wait(&task, "completed").await;
    // Neither import nor restore should need an uncompressed seed here.
    assert!(!base.join("checkout-base").exists());
    // An absent pack must fail even after a successful restore.
    fs::remove_file(index.with_extension("pack")).unwrap();
    let task = d.job(&b, &body, "").await;
    d.wait(&task, "failed").await;
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn immutable_objects_survive_cross_commit_sharing_deletion_and_restart() {
    use std::os::unix::fs::MetadataExt;
    let dir = fixture();
    let root = dir.path();
    let src = root.join("source");
    let a = git(root, &["rev-parse", "HEAD"]);
    let blob = git(root, &["rev-parse", "HEAD:limit"]);
    let object = |base: &Path| {
        base.join("store.git/objects")
            .join(&blob[..2])
            .join(&blob[2..])
    };
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (p, _) = d.create().await;
    let one = base_dir(root, &p);
    git(root, &["mv", "limit", "renamed"]);
    fs::write(src.join("old"), "new\n").unwrap();
    git(root, &["commit", "-qam", "rename and change sibling"]);
    let b = git(root, &["rev-parse", "HEAD"]);
    assert_ne!(a, b);
    let (q, head) = d.create().await;
    let two = base_dir(root, &q);
    assert_ne!(one, two);
    let info = object(&one).metadata().unwrap();
    assert!(info.permissions().readonly());
    assert_eq!(info.ino(), object(&two).metadata().unwrap().ino());
    let user = src.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    assert_ne!(info.ino(), user.metadata().unwrap().ino());
    assert_eq!(d.request(&q, None, "", 200).await["retained_bytes"], 17);
    d.delete(&p, 204).await;
    assert!(!one.exists());
    assert_eq!(object(&two).metadata().unwrap().nlink(), 1);
    d.stop().await;
    fs::remove_dir_all(src).unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let command = format!(
        "test $(git rev-parse HEAD) = {b} && test ! -e limit && \
         grep -qx broken renamed && grep -qx new old && echo edit >renamed"
    );
    let job = d
        .job(
            &q,
            &json!({"revision":head,"commands":[command],"save":true}),
            "",
        )
        .await;
    d.wait(&job, "completed").await;
    let job = d
        .job(
            &q,
            &json!({"revision":head,"commands":["grep -qx broken renamed"]}),
            "",
        )
        .await;
    d.wait(&job, "completed").await;
    d.delete(&q, 204).await;
    assert!(!two.exists());
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
async fn wait_for_build_cleanup(root: &Path) {
    let trees = root.join(".hocket/worktrees");
    timeout(WAIT, async {
        // Each fixture runs one build at a time. Wait through the rename to
        // .retiring and the sweep. The next admission also takes the DB lock.
        while trees.read_dir().unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("build-")
        }) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    sleep(Duration::from_millis(25)).await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn only_successful_builds_seed_private_forks_and_no_ordinary_command() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture();
    let root = dir.path();
    fs::write(root.join("source/Cargo.toml"), "project\n").unwrap();
    git(root, &["add", "Cargo.toml"]);
    git(root, &["commit", "-qm", "build fixture"]);
    // A deterministic compiler double checks the state it receives before
    // writing. No toolchain, network, host cache or inherited environment.
    let tool = root.join("cargo");
    fs::write(
        &tool,
        r#"#!/bin/sh
set -eu
p=target/debug/incremental/crate/state
test ! -e target/debug/program
if test -e "$p"; then
  grep -qx original "$p"
  echo private >"$p"
  echo warm
else
  mkdir -p target/debug/incremental/crate
  echo original >"$p"
  echo cold
fi
touch target/debug/program
test ! -f "$0.fail"
"#,
    )
    .unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let cmd = format!("{} build", tool.display());
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (p, rev) = d.create().await;
    let (q, child) = d.fork(&p, &rev).await;
    let base = base_dir(root, &p);
    let cache = base.join("build-cache");
    let build = json!({"revision":rev,"commands":[cmd]});
    fs::write(tool.with_extension("fail"), "fail").unwrap();
    let failed = d.job(&p, &build, "").await;
    d.wait(&failed, "failed").await;
    wait_for_build_cleanup(root).await;
    assert!(!cache.exists());
    fs::remove_file(tool.with_extension("fail")).unwrap();
    let first = d.job(&p, &build, "").await;
    d.wait(&first, "completed").await;
    wait_for_build_cleanup(root).await;
    assert_eq!(cache.read_dir().unwrap().count(), 1);
    d.delete(&p, 204).await;
    for _ in 0..2 {
        let next = d
            .job(&q, &json!({"revision":child,"commands":[cmd]}), "")
            .await;
        d.wait(&next, "completed").await;
        wait_for_build_cleanup(root).await;
        let log = d
            .get(&format!("/{next}/logs/stdout"))
            .await
            .text()
            .await
            .unwrap();
        assert!(log.contains("warm"), "{log}");
    }
    let body = json!({
        "revision":child,
        "commands":["test ! -e target && echo newer >limit"],
        "save":true
    });
    let edit = d.job(&q, &body, "").await;
    let changed = d.wait(&edit, "completed").await["workspace"]["saved"]["revision"].clone();
    let next = d
        .job(&q, &json!({"revision":changed,"commands":[cmd]}), "")
        .await;
    d.wait(&next, "completed").await;
    let log = d
        .get(&format!("/{next}/logs/stdout"))
        .await
        .text()
        .await
        .unwrap();
    assert!(log.contains("cold"), "{log}");
    wait_for_build_cleanup(root).await;
    assert_eq!(cache.read_dir().unwrap().count(), 1);
    d.stop().await;
    let d = Daemon::with_flags(root, None, FLAGS).await;
    assert!(!cache.exists());
    d.delete(&q, 204).await;
    assert!(!base.exists());
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
fn native_cargo_build() -> Option<String> {
    // Use the ordinary command if installed on hocketd's clean PATH. CI's
    // rustup installation instead needs the toolchain bin directory in PATH.
    let command = if Path::new("/usr/bin/cargo").exists() && Path::new("/usr/bin/rustc").exists() {
        "cargo build".to_owned()
    } else {
        let o = std::process::Command::new("rustc")
            .args(["--print", "sysroot"])
            .output()
            .unwrap();
        let root = String::from_utf8(o.stdout).unwrap();
        let bin = Path::new(root.trim()).join("bin");
        if !bin.join("cargo").exists()
            || !bin
                .to_string_lossy()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/.-_+".contains(c))
        {
            return None;
        }
        format!("env PATH={}:/usr/bin:/bin cargo build", bin.display())
    };
    Some(command)
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn native_cargo_rechecks_an_edited_library_after_a_warm_build() {
    let Some(command) = native_cargo_build() else {
        return;
    };
    let dir = fixture();
    let root = dir.path();
    let src = root.join("source");
    fs::write(
        src.join("Cargo.toml"),
        "[workspace]\nresolver='2'\nmembers=['app','leaf']\n",
    )
    .unwrap();
    for (name, deps, content) in [
        ("leaf", "", "pub const N:usize=1;"),
        (
            "app",
            "[dependencies]\nleaf={path='../leaf'}",
            "const _: [();1] = [();leaf::N];",
        ),
    ] {
        fs::create_dir_all(src.join(name).join("src")).unwrap();
        fs::write(
            src.join(name).join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n{deps}\n"),
        )
        .unwrap();
        fs::write(src.join(name).join("src/lib.rs"), content).unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "two offline workspace libraries"]);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (ws, mut rev) = d.create().await;
    for (edit, expected) in [
        ("", "completed"),
        ("echo '// new dependent' >> app/src/lib.rs", "completed"),
        // An old leaf fingerprint would incorrectly allow the final build.
        ("echo 'pub const N:usize=2;' > leaf/src/lib.rs", "failed"),
    ] {
        if !edit.is_empty() {
            let job = d
                .job(
                    &ws,
                    &json!({"revision":rev,"commands":[edit],"save":true}),
                    "",
                )
                .await;
            rev = d.wait(&job, "completed").await["workspace"]["saved"]["revision"]
                .as_str()
                .unwrap()
                .to_owned();
            wait_for_build_cleanup(root).await;
        }
        let job = d
            .job(&ws, &json!({"revision":rev,"commands":[command]}), "")
            .await;
        d.wait(&job, expected).await;
        wait_for_build_cleanup(root).await;
        if expected == "failed" {
            let log = d
                .get(&format!("/{job}/logs/stderr"))
                .await
                .text()
                .await
                .unwrap();
            assert!(log.contains("E0308"), "{log}");
        }
    }
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn native_cargo_rebuilds_the_binary_in_the_new_checkout_with_warm_incremental_files() {
    let Some(command) = native_cargo_build() else {
        return;
    };
    let dir = fixture();
    let root = dir.path();
    let src = root.join("source");
    fs::write(
        src.join("Cargo.toml"),
        "[package]\nname=\"plain_cache_hello\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    fs::create_dir(src.join("src")).unwrap();
    fs::write(
        src.join("src/main.rs"),
        r#"
fn main() {}
#[test]
fn built_for_this_checkout() {
    assert_eq!(std::path::Path::new(env!("CARGO_MANIFEST_DIR")), std::env::current_dir().unwrap());
}
"#,
    )
    .unwrap();
    fs::write(
        src.join("build.rs"),
        r#"
fn main(){
    let warm=std::fs::read_dir("target/debug/incremental").into_iter().flatten()
        .flatten().any(|e|e.file_name().to_string_lossy().starts_with("plain_cache_hello-"));
    assert!(!std::path::Path::new("target/debug/plain_cache_hello").exists());
    println!("cargo:warning=private build warm={warm}");
}
"#,
    )
    .unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "offline Rust project"]);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (p, rev) = d.create().await;
    let (q, child) = d.fork(&p, &rev).await;
    for command in [
        command.as_str(),
        &command.replace("cargo build", "cargo test"),
    ] {
        for (path, revision, warm) in [(&p, &rev, false), (&q, &child, true)] {
            let job = d
                .job(path, &json!({"revision":revision,"commands":[command]}), "")
                .await;
            d.wait(&job, "completed").await;
            wait_for_build_cleanup(root).await;
            let log = d
                .get(&format!("/{job}/logs/stderr"))
                .await
                .text()
                .await
                .unwrap();
            assert!(log.contains(&format!("private build warm={warm}")), "{log}");
        }
    }

    // A revision, an independently imported commit and a return to the
    // original must run their own tests, with one immutable compiler seed.
    let (fork, at) = d.fork(&p, &rev).await;
    let body = json!({
        "revision":at,
        "commands":["printf '\\n#[test] fn in_saved_revision() { assert_eq!(2+3,5); }\\n' >> src/main.rs"],
        "save":true
    });
    let edit = d.job(&fork, &body, "").await;
    let saved = d.wait(&edit, "completed").await["workspace"]["saved"]["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(
        src.join("src/main.rs"),
        "fn main() {}\n#[test] fn in_next_commit() {}\n",
    )
    .unwrap();
    git(root, &["commit", "-qam", "Rust source only"]);
    let (other, commit) = d.create().await;
    let run = command.replace("cargo build", "cargo test");
    for (ws, revision, expected) in [
        (&fork, &saved, "in_saved_revision"),
        (&other, &commit, "in_next_commit"),
        (&p, &rev, "built_for_this_checkout"),
    ] {
        let job = d
            .job(ws, &json!({"revision":revision, "commands":[run]}), "")
            .await;
        d.wait(&job, "completed").await;
        wait_for_build_cleanup(root).await;
        let stderr = d
            .get(&format!("/{job}/logs/stderr"))
            .await
            .text()
            .await
            .unwrap();
        let stdout = d
            .get(&format!("/{job}/logs/stdout"))
            .await
            .text()
            .await
            .unwrap();
        assert!(stderr.contains("private build warm=true"), "{stderr}");
        assert!(
            stdout.contains(&format!("test {expected} ... ok")),
            "{stdout}"
        );
        assert_eq!(
            stdout.contains("in_saved_revision"),
            expected == "in_saved_revision"
        );
        assert_eq!(
            stdout.contains("in_next_commit"),
            expected == "in_next_commit"
        );
    }
    assert!(!base_dir(root, &other).join("build-cache").exists());

    // A project can turn rustc incremental compilation off. The same command
    // succeeds, and the daemon retains no binaries or other target files.
    let body = json!({
        "revision":child,
        "commands":["printf '\\n[profile.dev]\\nincremental = false\\n' >> Cargo.toml"],
        "save":true
    });
    let edit = d.job(&q, &body, "").await;
    let changed = d.wait(&edit, "completed").await["workspace"]["saved"]["revision"].clone();
    let cache = base_dir(root, &p).join("build-cache");
    let files = cache.read_dir().unwrap().count();
    assert!(files > 0);
    let body = json!({"revision":changed,"commands":[command]});
    let job = d.job(&q, &body, "").await;
    d.wait(&job, "completed").await;
    wait_for_build_cleanup(root).await;
    assert_eq!(cache.read_dir().unwrap().count(), files);
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn expiring_a_build_record_never_reaps_the_next_occupant() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture();
    let root = dir.path();
    fs::write(root.join("source/Cargo.toml"), "project").unwrap();
    git(root, &["add", "Cargo.toml"]);
    git(root, &["commit", "-qm", "test build expiry"]);
    let tool = root.join("cargo");
    fs::write(
        &tool,
        r#"#!/bin/sh
set -eu
p=target/debug/incremental/lib
if test -f "$p/cwd"; then
    test "$(cat "$p/cwd")" = "$PWD"
    test ! -e disposable
    touch running
    n=0
    while test ! -e finish; do
        n=$((n+1))
        test "$n" -lt 250
        sleep 0.05
    done
    test -f running
else
    mkdir -p "$p"
    pwd > "$p/cwd"
    touch disposable
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let flags = ["--workspaces-root", "spaces", "--task-retention-secs", "1"];
    let d = Daemon::with_flags(root, None, &flags).await;
    let (p, rev) = d.create().await;
    let body = json!({"revision":rev,"commands":[format!("{} build", tool.display())]});
    let first = d.job(&p, &body, "").await;
    d.wait(&first, "completed").await;
    wait_for_build_cleanup(root).await;
    let out = root.join(".hocket/outputs").join(&first);
    assert!(out.exists());
    let repo = root
        .join(".hocket/worktrees")
        .join(format!("build-{first}/repo"));
    let next = d.job(&p, &body, "").await;
    timeout(WAIT, async {
        while !repo.join("running").exists() || out.exists() {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(repo.join("Cargo.toml").is_file());
    fs::write(repo.join("finish"), "").unwrap();
    d.wait(&next, "completed").await;
    wait_for_build_cleanup(root).await;
    d.stop().await;
}
#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn hot_checkouts_do_not_carry_task_files_or_damaged_preparations() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture();
    let root = dir.path();
    fs::write(root.join("source/Cargo.toml"), "project\n").unwrap();
    git(root, &["add", "Cargo.toml"]);
    git(root, &["commit", "-qm", "hot fixture"]);
    let tool = root.join("cargo");
    fs::write(
        &tool,
        r#"#!/bin/sh
set -eu
test ! -e untracked
test ! -e .git/left-over
test ! -e target/debug/program
p=target/debug/incremental/lib
if test -f "$p/state"; then
    grep -qx original "$p/state"
    echo warm
else
    mkdir -p "$p"
    i=0
    while test "$i" -lt 16; do
        dd if=/dev/zero of="$p/$i" bs=65536 count=1 2>/dev/null
        i=$((i+1))
    done
    echo cold
fi
echo original > "$p/state"
echo dirty > limit
touch untracked .git/left-over target/debug/program
test ! -f "$0.fail"
"#,
    )
    .unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let cmd = format!("{} build", tool.display());
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (p, rev) = d.create().await;
    let (q, child) = d.fork(&p, &rev).await;
    let cache = base_dir(root, &p).join("build-cache");
    let build = json!({"revision":rev,"commands":[cmd]});
    let first = d.job(&p, &build, "").await;
    d.wait(&first, "completed").await;
    wait_for_build_cleanup(root).await;
    let prepared = |name: &str| {
        cache
            .read_dir()
            .unwrap()
            .map(|e| e.unwrap().path().join("payload").join(name))
            .find(|p| p.is_file())
    };
    let source = prepared("limit");
    // Do not copy the whole compiler tree on a build without an edit.
    assert!(prepared("debug/incremental/lib/state").is_none());
    // Coarse timestamp filesystems can decline speculative preparation.
    if cfg!(target_os = "macos") {
        assert!(source.is_some());
    }
    let edit = "test ! -e .git/left-over && test ! -e untracked && test ! -e target && grep -qx broken limit && echo private > limit";
    let sibling = d
        .job(
            &q,
            &json!({"revision":child,"commands":[edit],"save":true}),
            "",
        )
        .await;
    d.wait(&sibling, "completed").await;
    if let Some(path) = source {
        // Saving a sibling cannot have taken the parent's private copy.
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken\n");
        fs::write(path, "spoilt\n").unwrap();
    }
    let saved = d
        .job(
            &p,
            &json!({"revision":rev,"commands":[edit],"save":true}),
            "",
        )
        .await;
    d.wait(&saved, "completed").await;
    // Staging may finish after the edit result. Its cleanup joins the
    // preparation before retiring the task and publishing a candidate.
    timeout(WAIT, async {
        while root.join(".hocket/worktrees").join(&saved).exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    wait_for_build_cleanup(root).await;
    assert!(prepared("limit").is_none());
    let target = prepared("debug/incremental/lib/state");
    if cfg!(target_os = "macos") {
        assert!(target.is_some());
    }
    if let Some(path) = target {
        fs::write(path, "tampered\n").unwrap();
    }
    let restored = d.job(&p, &build, "").await;
    d.wait(&restored, "completed").await;
    wait_for_build_cleanup(root).await;
    let log = d
        .get(&format!("/{restored}/logs/stdout"))
        .await
        .text()
        .await
        .unwrap();
    assert!(log.contains("warm"), "{log}");
    // Both task failure and the idle sweep must drop speculative files.
    fs::write(tool.with_extension("fail"), "fail").unwrap();
    let fail = d
        .job(&q, &json!({"revision":child,"commands":[cmd]}), "")
        .await;
    d.wait(&fail, "failed").await;
    wait_for_build_cleanup(root).await;
    assert_eq!(cache.read_dir().unwrap().count(), 0);
    fs::remove_file(tool.with_extension("fail")).unwrap();
    let restart = d
        .job(&q, &json!({"revision":child,"commands":[cmd]}), "")
        .await;
    d.wait(&restart, "completed").await;
    wait_for_build_cleanup(root).await;
    d.stop().await;
    let d = Daemon::with_flags(root, None, FLAGS).await;
    assert!(!cache.exists());
    d.stop().await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn tracked_links_survive_save_fork_and_reopen_without_entering_templates() {
    use std::os::unix::fs::symlink;

    let dir = fixture();
    let root = dir.path();
    let src = root.join("source");
    fs::create_dir_all(src.join("doc/icons")).unwrap();
    symlink("../../limit", src.join("doc/icons/note")).unwrap();
    symlink("doc/icons", src.join("alias")).unwrap();
    // A regular blob with identical bytes must remain a regular file.
    fs::write(src.join("literal"), "../../limit").unwrap();
    fs::create_dir(src.join("many")).unwrap();
    for n in 0..1024 {
        fs::write(src.join(format!("many/f{n}")), format!("payload {n}")).unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "links"]);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let (a, rev) = d.create().await;
    let initial = d.request(&a, None, "", 200).await;
    let edit = d.job(&a, &json!({"revision":rev,"save":true,"commands":[
        "test -L alias && test -L doc/icons/note && test ! -L literal && git diff --quiet && echo fixed > alias/note"
    ]}), "").await;
    let task = d.wait(&edit, "completed").await;
    let saved = &task["workspace"]["saved"];
    assert_eq!(saved["omitted_files"], 0);
    assert_eq!(
        saved["bytes"].as_u64().unwrap(),
        // The link and literal share one retained blob. "fixed" is a byte shorter.
        initial["retained_bytes"].as_u64().unwrap() + b"../../limit".len() as u64 - 1
    );
    assert_eq!(fs::read(src.join("limit")).unwrap(), b"broken\n");
    let (b, selected) = d.fork(&a, saved["revision"].as_str().unwrap()).await;
    d.stop().await;
    fs::remove_dir_all(src).unwrap();
    let d = Daemon::with_flags(root, None, FLAGS).await;
    let check = d.job(&b, &json!({"revision": selected, "commands":[
        "test -L alias && test -L doc/icons/note && grep -qx fixed alias/note && test ! -L literal && git diff --quiet -- alias doc/icons/note"
    ]}), "").await;
    d.wait(&check, "completed").await;
    for cmd in [
        "rm limit",
        "rm alias",
        "rm alias && ln -s old alias",
        "rm alias && touch alias",
        "ln -s limit new",
    ] {
        let bad = d
            .job(
                &b,
                &json!({"revision":selected,"save":true,"commands":[cmd]}),
                "",
            )
            .await;
        d.wait(&bad, "failed").await;
        assert_eq!(d.request(&b, None, "", 200).await["head"], selected);
    }
    d.stop().await;
}

#[tokio::test]
async fn invalid_link_prevents_import() {
    let tmp = fixture();
    let root = tmp.path();
    let src = root.join("source");
    std::os::unix::fs::symlink("../outside", src.join("escape")).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "escape"]);
    let d = Daemon::with_flags(root, None, FLAGS).await;
    d.request(
        "",
        Some(&json!({"repo":"source","base_ref":"HEAD"})),
        "",
        400,
    )
    .await;
    d.stop().await;
}
