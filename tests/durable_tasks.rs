//! Real daemon processes, ephemeral loopback ports and one private database per test.
#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use futures_util::future::join_all;
use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;
use reqwest::Client;
use rusqlite::Connection;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};

#[path = "durable_tasks/access.rs"]
mod access;

const WAIT: Duration = Duration::from_secs(15);

#[path = "durable_tasks/limits.rs"]
mod limits;
#[path = "durable_tasks/workspaces.rs"]
mod workspaces;

struct Daemon {
    child: Child,
    base: String,
    client: Client,
}

fn spawn(root: &Path, task_timeout_ms: Option<u64>) -> Child {
    spawn_args(root, task_timeout_ms, &[])
}

fn spawn_args(root: &Path, task_timeout_ms: Option<u64>, extra: &[&str]) -> Child {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hocketd"));
    command.args(extra);
    if !extra.contains(&"--worktree-backend") {
        command.args(["--worktree-backend", "plain"]);
    }
    if let Some(ms) = task_timeout_ms {
        command.arg("--task-timeout-ms").arg(ms.to_string());
    }
    command
        .args([
            "--addr",
            "127.0.0.1:0",
            "--database",
            "tasks.db",
            "--cpu-slots",
            "1",
            "--enable-mcp",
        ])
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", root)
        .env("RUST_LOG", "hocketd=info")
        .env("NO_COLOR", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn listening_addr(child: &mut Child) -> String {
    let mut lines = BufReader::new(child.stdout.as_mut().unwrap()).lines();
    let Some(line) = timeout(WAIT, lines.next_line()).await.unwrap().unwrap() else {
        use tokio::io::AsyncReadExt;
        let mut error = String::new();
        child
            .stderr
            .as_mut()
            .unwrap()
            .read_to_string(&mut error)
            .await
            .unwrap();
        panic!("daemon failed to start: {error}");
    };
    let addr = line
        .split_once("listening addr=")
        .expect(&line)
        .1
        .split_whitespace()
        .next()
        .unwrap();
    assert!(addr.starts_with("127.0.0.1:"));
    addr.to_owned()
}

impl Daemon {
    async fn start(root: &Path) -> Self {
        Self::with_timeout(root, None).await
    }

    async fn with_timeout(root: &Path, task_timeout_ms: Option<u64>) -> Self {
        Self::with_flags(root, task_timeout_ms, &[]).await
    }

    async fn with_flags(root: &Path, task_timeout_ms: Option<u64>, extra: &[&str]) -> Self {
        let mut child = spawn_args(root, task_timeout_ms, extra);
        let addr = listening_addr(&mut child).await;
        let daemon = Self {
            child,
            base: format!("http://{addr}"),
            client: Client::builder().no_proxy().timeout(WAIT).build().unwrap(),
        };
        daemon.get("").await;
        daemon
    }

    async fn stop(mut self) {
        let pid = Pid::from_raw(self.child.id().unwrap() as i32);
        kill(pid, Signal::SIGTERM).unwrap();
        let status = timeout(WAIT, self.child.wait()).await.unwrap().unwrap();
        assert!(status.success(), "expected clean shutdown, got {status}");
    }

    async fn crash(mut self) {
        // SIGKILL and reap the daemon without running its shutdown handler.
        self.child.kill().await.unwrap();
    }

    async fn post(&self, spec: &Value, key: &str, caller: &str) -> (u16, Value) {
        let mut req = self
            .client
            .post(format!("{}/v1/tasks", self.base))
            .json(spec)
            .header("X-User", caller);
        if !key.is_empty() {
            req = req.header("Idempotency-Key", key);
        }
        let response = req.send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap())
    }

    async fn submit(&self, spec: &Value, key: &str) -> String {
        let (code, result) = self.post(spec, key, "local").await;
        assert_eq!(code, 202, "{result}");
        result["id"].as_str().unwrap().to_owned()
    }

    async fn get(&self, suffix: &str) -> reqwest::Response {
        self.client
            .get(format!("{}/v1/tasks{suffix}", self.base))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
    }

    async fn wait(&self, id: &str, state: &str) -> Value {
        timeout(WAIT, async {
            loop {
                let task: Value = self.get(&format!("/{id}")).await.json().await.unwrap();
                let actual = task["status"]["state"].as_str().unwrap();
                if actual == state {
                    return task;
                }
                assert!(
                    !matches!(actual, "completed" | "failed" | "cancelled"),
                    "{task}"
                );
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }

    async fn mcp(&self, spec: Value, key: &str) -> Value {
        self.mcp_submit(spec, key, false).await
    }

    async fn mcp_submit(&self, mut spec: Value, key: &str, error: bool) -> Value {
        spec["idempotency_key"] = json!(key);
        let reply: Value = self
            .client
            .post(format!("{}/mcp", self.base))
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"hocket_submit_task","arguments":spec}}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reply["result"]["isError"], error, "{reply}");
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }
}

fn spec(commands: &[&str], wait: u64) -> Value {
    json!({"repo": ".", "base_ref": "HEAD", "commands": commands,
        "llm_provider": "mock", "llm_wait_ms": wait, "keep_worktree":false})
}

async fn assert_failed(child: Child, expected: &str) {
    let output = timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.code().is_some_and(|code| code != 0),
        "{output:?}"
    );
    assert!(error.contains(expected), "{error}");
}

#[tokio::test]
async fn listening_daemon_handles_immediate_shutdown_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        let mut child = spawn(dir.path(), None);
        // The listening log is the first readiness notification. Send the
        // signal without waiting for an HTTP round trip or any other work.
        listening_addr(&mut child).await;
        kill(Pid::from_raw(child.id().unwrap() as i32), signal).unwrap();
        let output = timeout(WAIT, child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(output.status.success(), "{signal:?}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("shutdown signal received"));
    }
}

#[tokio::test]
async fn exclusive_owner_shared_mcp_domain_and_clean_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let d = Daemon::start(root).await;
    assert_failed(spawn(root, None), "database is locked").await;
    let body = spec(&[], 60_000);
    let task = d.mcp(body.clone(), "shared").await;
    let id = task["id"].as_str().unwrap();
    d.wait(id, "suspended_llm").await;
    assert_eq!(d.submit(&body, "shared").await, id);
    let unkeyed = d.submit(&spec(&[], 0), "").await;
    d.wait(&unkeyed, "completed").await;
    d.stop().await;

    let d = Daemon::start(root).await;
    let cancelled = d.wait(id, "cancelled").await;
    assert_eq!(d.submit(&body, "shared").await, id);
    assert_eq!(d.mcp(body.clone(), "shared").await, cancelled);
    let mut different = body;
    different["repo"] = json!("./");
    assert_eq!(d.post(&different, "shared", "other").await.0, 409);
    d.wait(&unkeyed, "completed").await;
    assert_eq!(d.post(&spec(&[], 1), "shared", "other").await.0, 409);
    d.stop().await;
}

// The experimental cgroup daemon requires a writable system cgroup tree.
// Exercise real shell commands only with the default unprivileged backend.
#[tokio::test]
async fn concurrent_retries_and_conflicts_execute_once_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let d = Daemon::start(root).await;
    let (a, b) = if cfg!(feature = "cgroup") {
        (spec(&[], 10), spec(&[], 20))
    } else {
        (
            spec(&["echo A >> ../../../effects; echo log"], 0),
            spec(&["echo B >> ../../../effects; echo log"], 0),
        )
    };
    let requests = (0..24).map(|i| {
        if i % 2 == 0 {
            d.post(&a, "race", "a")
        } else {
            d.post(&b, "race", "b")
        }
    });
    let replies = join_all(requests).await;
    let winner = replies.iter().position(|(code, _)| *code == 202).unwrap();
    let id = replies[winner].1["id"].as_str().unwrap();
    for (i, (code, result)) in replies.iter().enumerate() {
        if i % 2 == winner % 2 {
            assert_eq!(*code, 202);
            assert_eq!(result["id"], id);
        } else {
            assert_eq!(*code, 409);
            assert_eq!(result["code"], "idempotency_conflict");
        }
    }
    let original = d.wait(id, "completed").await;
    d.stop().await;
    let d = Daemon::start(root).await;
    assert_eq!(d.wait(id, "completed").await, original);
    let (same, other) = if winner % 2 == 0 { (&a, &b) } else { (&b, &a) };
    assert_eq!(d.submit(same, "race").await, id);
    assert_eq!(d.mcp(same.clone(), "race").await, original);
    assert_eq!(d.post(other, "race", "third").await.0, 409);
    let (stream, expected) = if cfg!(feature = "cgroup") {
        ("llm", "provider=mock")
    } else {
        ("stdout", "\nlog\n")
    };
    let log = d
        .get(&format!("/{id}/logs/{stream}"))
        .await
        .text()
        .await
        .unwrap();
    assert!(log.contains(expected));
    let events = d.get(&format!("/{id}/events")).await.text().await.unwrap();
    assert!(events.contains("\"state\":\"completed\""));
    let list: Value = d.get("").await.json().await.unwrap();
    assert_eq!(list["items"], json!([original]));
    d.stop().await;
    if !cfg!(feature = "cgroup") {
        assert_eq!(
            fs::read_to_string(root.join("effects"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }
}

async fn interrupted(d: &Daemon, id: &str, state: &str) {
    let failed = d.wait(id, "failed").await;
    let reason = failed["status"]["error"].as_str().unwrap();
    assert!(reason.contains("outcome unknown") && reason.contains(state));
    assert_eq!(
        failed["status"]["leases"],
        json!({"cpu":false,"io":false,"llm_streams":[]})
    );
}

#[tokio::test]
async fn crash_during_suspension_retains_history_without_replaying() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let d = Daemon::start(root).await;
    let body = if cfg!(feature = "cgroup") {
        spec(&[], 60_000)
    } else {
        spec(&["echo suspended >> ../../../effects"], 60_000)
    };
    let id = d.submit(&body, "s").await;
    d.wait(&id, "suspended_llm").await;
    d.crash().await;
    let d = Daemon::start(root).await;
    interrupted(&d, &id, "suspended_llm").await;
    assert_eq!(d.submit(&body, "s").await, id);
    assert!(root.join(".hocket/worktrees").join(&id).is_dir());
    d.stop().await;
    if !cfg!(feature = "cgroup") {
        assert_eq!(
            fs::read_to_string(root.join("effects")).unwrap(),
            "suspended\n"
        );
    }
}

// This case requires an actual shell process occupying a CPU slot.
#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn crash_recovers_only_unstarted_work_and_preserves_uncertainty() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let d = Daemon::start(root).await;
    // Hold the sole CPU slot after an observable effect. The bounded child
    // exits on release (or if the test tears down its private directory).
    let running = spec(
        &[r#"
        echo running >> ../../../effects
        i=0
        while [ -d ../../../.hocket ] && [ ! -f ../../../release ] && [ $i -lt 500 ]; do
            sleep 0.02
            i=$((i+1))
        done
        touch ../../../finished
    "#],
        0,
    );
    let r = d.submit(&running, "r").await;
    let effects = root.join("effects");
    timeout(WAIT, async {
        while !fs::read_to_string(&effects).is_ok_and(|text| text.contains("running")) {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let queued = spec(
        &[r#"echo queued > "$HOME/message"; cat "$HOME/message" | tee -a ../../../effects"#],
        0,
    );
    let q = d.submit(&queued, "q").await;
    d.wait(&q, "admitted").await;
    let cancelled = d.submit(&queued, "cancelled").await;
    d.client
        .post(format!("{}/v1/tasks/{cancelled}/cancel", d.base))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    d.crash().await;
    fs::write(root.join("release"), "").unwrap();
    timeout(WAIT, async {
        while !root.join("finished").exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // A bad restart must not reconcile the running row or dispatch the
    // admission. The killed process left the latest commits in the WAL.
    let outputs = root.join(".hocket/outputs");
    let saved = root.join("saved");
    fs::rename(&outputs, &saved).unwrap();
    std::os::unix::fs::symlink("worktrees", &outputs).unwrap();
    let files = || ["tasks.db", "tasks.db-wal"].map(|name| fs::read(root.join(name)).unwrap());
    let before = files();
    assert_failed(spawn(root, None), "same directory").await;
    assert!(files() == before);
    assert_eq!(fs::read_to_string(&effects).unwrap(), "running\n");
    fs::remove_file(&outputs).unwrap();
    fs::rename(saved, &outputs).unwrap();

    for _ in 0..2 {
        let d = Daemon::start(root).await;
        interrupted(&d, &r, "running").await;
        assert_eq!(d.submit(&running, "r").await, r);
        assert!(root.join(".hocket/worktrees").join(&r).is_dir());
        d.wait(&cancelled, "cancelled").await;
        d.wait(&q, "completed").await;
        assert_eq!(d.submit(&queued, "q").await, q);
        assert_eq!(d.post(&running, "q", "another").await.0, 409);
        let log = d
            .get(&format!("/{q}/logs/stdout"))
            .await
            .text()
            .await
            .unwrap();
        assert!(log.contains("\nqueued\n"));
        assert_eq!(
            fs::read_to_string(outputs.join(&q).join("home/message")).unwrap(),
            "queued\n"
        );
        d.crash().await;
    }
    assert_eq!(fs::read_to_string(effects).unwrap(), "running\nqueued\n");
}

// Commands signal readiness and hold the only CPU slot until released.
// The bounded wait lets an orphan exit even if the test fails mid-restart.
#[cfg(not(feature = "cgroup"))]
async fn mixed_deadlines(old_timeout: Option<u64>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let gate = |name: &str| {
        spec(
            &[&format!(
                r#"
            touch ../../../{name}.ready
            i=0
            while [ -d ../../../.hocket ] && [ ! -f ../../../{name}.release ] && [ $i -lt 750 ]; do
                sleep 0.02
                i=$((i+1))
            done
            echo {name} >> ../../../order
            touch ../../../{name}.done
        "#
            )],
            0,
        )
    };
    let marker = async |name: &str| {
        timeout(WAIT, async {
            while !root.join(name).exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    };
    let d = Daemon::with_timeout(root, old_timeout).await;
    let blocker = d.submit(&gate("blocker"), "blocker").await;
    marker("blocker.ready").await;
    let first = gate("first");
    let second = spec(&["echo second >> ../../../order"], 0);
    let third = spec(&["echo third >> ../../../order"], 0);
    let mut survivors = Vec::new();
    for (key, body) in [("first", first), ("second", second), ("third", third)] {
        let id = d.submit(&body, key).await;
        d.wait(&id, "admitted").await;
        survivors.push((key, body, id));
    }
    d.crash().await;
    fs::write(root.join("blocker.release"), "").unwrap();
    marker("blocker.done").await;

    let d = Daemon::with_timeout(root, Some(120)).await;
    marker("first.ready").await;
    interrupted(&d, &blocker, "running").await;
    let forbidden = spec(&["echo forbidden >> ../../../order"], 0);
    let short = [
        ("short-a", d.submit(&forbidden, "short-a").await),
        ("short-b", d.submit(&forbidden, "short-b").await),
    ];
    // The short tasks must expire without any capacity notification.
    timeout(Duration::from_secs(3), async {
        for (_, id) in &short {
            let task = d.wait(id, "cancelled").await;
            assert_eq!(task["status"]["error"], "task deadline exceeded");
            assert_eq!(
                task["status"]["leases"],
                json!({"cpu":false,"io":false,"llm_streams":[]})
            );
            assert!(!root.join(".hocket/outputs").join(id).exists());
        }
    })
    .await
    .expect("later deadlines at the FIFO head blocked expiry");
    d.wait(&survivors[0].2, "running").await;
    for (_, _, id) in &survivors[1..] {
        d.wait(id, "admitted").await;
    }
    fs::write(root.join("first.release"), "").unwrap();
    for (_, _, id) in &survivors {
        d.wait(id, "completed").await;
    }
    d.stop().await;

    let d = Daemon::start(root).await;
    for (key, body, id) in survivors {
        d.wait(&id, "completed").await;
        assert_eq!(d.submit(&body, key).await, id);
    }
    for (key, id) in short {
        let task = d.wait(&id, "cancelled").await;
        assert_eq!(task["status"]["error"], "task deadline exceeded");
        assert_eq!(d.submit(&forbidden, key).await, id);
        assert_eq!(d.post(&spec(&[], 0), key, "local").await.0, 409);
    }
    d.stop().await;
    assert_eq!(
        fs::read_to_string(root.join("order")).unwrap(),
        "blocker\nfirst\nsecond\nthird\n"
    );
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn short_deadlines_behind_recovered_long_deadlines() {
    mixed_deadlines(Some(30_000)).await;
}

#[cfg(not(feature = "cgroup"))]
#[tokio::test]
async fn short_deadlines_behind_recovered_unlimited_tasks() {
    mixed_deadlines(None).await;
}

fn sql(root: &Path, script: &str) {
    Connection::open(root.join("tasks.db"))
        .unwrap()
        .execute_batch(script)
        .unwrap();
}

#[tokio::test]
async fn failed_commit_never_publishes_a_task_or_consumes_its_key() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    Daemon::start(root).await.stop().await;
    // The INSERT succeeds. SQLite rejects COMMIT itself on a deferred FK.
    sql(
        root,
        "CREATE TABLE parent(id INTEGER PRIMARY KEY);
               CREATE TABLE child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
               CREATE TRIGGER inject AFTER INSERT ON tasks BEGIN INSERT INTO child VALUES(1); END;",
    );
    let d = Daemon::start(root).await;
    let body = spec(&["echo forbidden >> ../../../effects"], 0);
    let (code, problem) = d.post(&body, "key", "local").await;
    assert_eq!(code, 503, "{problem}");
    assert_eq!(problem["code"], "storage_unavailable");
    assert_failed(d.child, "Storage").await;
    assert!(!root.join("effects").exists());
    assert_eq!(
        fs::read_dir(root.join(".hocket/worktrees"))
            .unwrap()
            .count(),
        0
    );

    sql(root, "DROP TRIGGER inject");
    let d = Daemon::start(root).await;
    let list: Value = d.get("").await.json().await.unwrap();
    assert_eq!(list["items"], json!([]));
    let id = d.submit(&spec(&[], 0), "key").await;
    d.wait(&id, "completed").await;
    d.stop().await;
}

#[tokio::test]
async fn failed_checkpoints_never_start_unclaimed_work_or_report_success() {
    for state in ["provisioning", "completed"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        Daemon::start(root).await.stop().await;
        sql(
            root,
            &format!(
                "CREATE TRIGGER inject BEFORE UPDATE ON tasks
             WHEN json_extract(NEW.snapshot, '$.state') = '{state}'
             BEGIN SELECT RAISE(ABORT, 'checkpoint failure'); END;"
            ),
        );
        let d = Daemon::start(root).await;
        let body = if cfg!(feature = "cgroup") {
            spec(&[], 0)
        } else {
            spec(&["echo effect >> ../../../effects"], 0)
        };
        let id = d.submit(&body, "checkpoint").await;
        assert_failed(d.child, "Storage").await;
        if state == "provisioning" {
            assert!(!root.join("effects").exists());
            assert!(!root.join(".hocket/worktrees").join(&id).exists());
        }

        sql(root, "DROP TRIGGER inject");
        let d = Daemon::start(root).await;
        if state == "provisioning" {
            // Still Admitted on disk. Only now may the command execute.
            d.wait(&id, "completed").await;
        } else {
            let failed = d.wait(&id, "failed").await;
            assert!(failed["status"]["error"]
                .as_str()
                .unwrap()
                .contains("outcome unknown"));
        }
        assert_eq!(d.submit(&body, "checkpoint").await, id);
        d.stop().await;
        if !cfg!(feature = "cgroup") {
            assert_eq!(
                fs::read_to_string(root.join("effects")).unwrap(),
                "effect\n"
            );
        }
    }
}

async fn reject_cancellation_writes(root: &Path) {
    Daemon::start(root).await.stop().await;
    sql(
        root,
        "CREATE TRIGGER inject BEFORE UPDATE ON tasks
               WHEN json_extract(NEW.snapshot, '$.state') = 'cancelled'
               BEGIN SELECT RAISE(ABORT, 'cancellation failure'); END;",
    );
}

#[tokio::test]
async fn shutdown_reports_a_failed_cancellation_write() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    reject_cancellation_writes(root).await;
    let d = Daemon::start(root).await;
    let id = d.submit(&spec(&[], 60_000), "shutdown").await;
    d.wait(&id, "suspended_llm").await;
    kill(Pid::from_raw(d.child.id().unwrap() as i32), Signal::SIGTERM).unwrap();
    assert_failed(d.child, "Storage").await;

    sql(root, "DROP TRIGGER inject");
    let d = Daemon::start(root).await;
    interrupted(&d, &id, "suspended_llm").await;
    d.stop().await;
}

#[tokio::test]
async fn cancellation_must_commit_before_success() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    reject_cancellation_writes(root).await;
    let d = Daemon::start(root).await;
    let body = spec(&[], 60_000);
    let id = d.submit(&body, "cancel").await;
    d.wait(&id, "suspended_llm").await;
    let stream = d.get(&format!("/{id}/events")).await;
    let response = d
        .client
        .post(format!("{}/v1/tasks/{id}/cancel", d.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 503);
    assert!(!stream
        .text()
        .await
        .unwrap()
        .contains("\"state\":\"cancelled\""));
    assert_failed(d.child, "Storage").await;
    sql(root, "DROP TRIGGER inject");
    let d = Daemon::start(root).await;
    interrupted(&d, &id, "suspended_llm").await;
    assert_eq!(d.submit(&body, "cancel").await, id);
    d.stop().await;
}
