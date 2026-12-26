//! The timer driver stays offline. A paid pair requires a separate, explicit entry.
#[path = "deepseek/calls.rs"]
mod calls;
mod common;
mod deepseek;
#[path = "deepseek/expanded.rs"]
mod expanded;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use calls::Calls;
use common::HarnessBuilder;
use deepseek::git::{Repo, CHECK as GIT};
use deepseek::limits::{Allowance, Plan, STANDARD_STREAMS, TIERS};
use deepseek::provider::{Fixture, Outcome, Provider, Reply};
use deepseek::{checked_sum, sample, A1, A2};
use hocket_core::{
    CommandExecutor, CommandResult, HocketError, LlmClient, NoopBackend, ResourceLedger, Result,
    TaskState, TaskStore, TokioCommandExecutor, WorktreeKind,
};
use nix::sys::resource::{getrlimit, getrusage, Resource, UsageWho};
use serde_json::{json, Value};
use tokio::sync::Notify;

const PROVIDER: &str = "deepseek";
const RSS_LIMIT_KIB: i64 = 256 * 1024;
const WAIT_MS: u64 = 20;

struct Runtime {
    hold: bool,
    http: Option<Calls>,
    stopped: OnceLock<&'static str>,
    origin: Instant,
    ledger: OnceLock<ResourceLedger>,
    store: OnceLock<TaskStore>,
    repo: PathBuf,
    first_two: OnceLock<[String; 2]>,
    ready: Notify,
    observed_streams: AtomicUsize,
    active: Mutex<HashSet<String>>,
    inputs: Mutex<HashMap<String, [u8; 5]>>,
    outputs: Mutex<HashMap<String, PathBuf>>,
    intervals: Mutex<Vec<(u64, u64)>>,
    git_start: OnceLock<u64>,
    checkpoints: Mutex<Vec<Value>>,
}

impl Runtime {
    fn us(&self) -> u64 {
        self.origin.elapsed().as_micros() as u64
    }

    fn ledger(&self) -> &ResourceLedger {
        self.ledger.get().unwrap()
    }

    fn stop(&self, reason: &'static str) {
        self.stopped.get_or_init(|| reason);
        if let Some(http) = &self.http {
            http.client.stop();
        }
        self.ready.notify_one();
    }

    fn lease(&self, id: &str, held: bool) {
        if let Some(calls) = &self.http {
            calls.lease(id, self.us(), held);
        }
    }

    // Called on the single runtime thread. No scheduler worker advances during a sample.
    fn checkpoint(&self, label: &str) {
        let at = self.us();
        let counts = self.store.get().unwrap().counts();
        let ledger = self.ledger().snapshot();
        let active = self.active.lock().unwrap().len();
        self.checkpoints.lock().unwrap().push(json!({
            "at_us": at, "event": label, "submitted": counts.total, "admitted": counts.queued,
            "cpu": ledger.cpu_slots_used, "io": ledger.io_slots_used,
            "suspended": counts.suspended, "streams": ledger.llm_streams_used,
            "stream_queue": ledger.llm_queue_waiters, "waiting": self.http.as_ref().map_or(active, Calls::waiting),
            "http_inflight": if self.http.is_some() {active} else {0},
            "completed": counts.completed, "failed": counts.failed, "cancelled": counts.cancelled,
        }));
    }

    fn enter(&self, id: &str) {
        let mut active = self.active.lock().unwrap();
        active.insert(id.into());
        if self
            .first_two
            .get()
            .unwrap()
            .iter()
            .all(|id| active.contains(id))
        {
            self.ready.notify_one();
        }
    }

    async fn model(&self, id: &str) -> Result<String> {
        self.observed_streams
            .fetch_max(self.ledger().llm().used(PROVIDER), Ordering::Relaxed);
        let input = self.inputs.lock().unwrap().remove(id).unwrap();
        if let Some(http) = &self.http {
            if self.stopped.get().is_some() || rss_kib() >= RSS_LIMIT_KIB {
                self.stop("stop or memory limit");
                return Err(HocketError::Llm("run stopped".into()));
            }
            return http.request(self, id, input).await;
        }
        let start = self.us();
        self.enter(id);
        tokio::time::sleep(Duration::from_millis(WAIT_MS)).await;
        let end = self.us();
        self.active.lock().unwrap().remove(id);
        self.intervals.lock().unwrap().push((start, end));
        checked_sum(r#"{"sum":14}"#, &input)
    }
}

#[async_trait]
impl LlmClient for Runtime {
    async fn complete(&self, _: &str, prompt: &str) -> Result<String> {
        // Use the task ID only for local lookup. Never send the prompt.
        let id = prompt
            .split_whitespace()
            .nth(2)
            .unwrap()
            .trim_end_matches(':');
        self.model(id).await
    }
}

#[async_trait]
impl CommandExecutor for Runtime {
    async fn run(
        &self,
        id: &str,
        cwd: &Path,
        command: &str,
        out: &Path,
        timeout: Duration,
    ) -> Result<CommandResult> {
        if command == GIT {
            std::os::unix::fs::symlink(&self.repo, cwd.join("fixture"))?;
            self.checkpoint("git_start");
            self.git_start.set(self.us()).unwrap();
        } else if command == A2 {
            let source = self.outputs.lock().unwrap().remove(id).unwrap();
            tokio::fs::copy(source, cwd.join("sum.txt")).await?;
        }
        let result = TokioCommandExecutor::new(Arc::new(NoopBackend))
            .run(id, cwd, command, out, timeout)
            .await?;
        if result.exit_code != Some(0) || result.timed_out {
            return Ok(result);
        }
        if command == A1 {
            self.inputs
                .lock()
                .unwrap()
                .insert(id.into(), sample(&result.stdout)?);
            if self.hold {
                // Match llm_step's stream, minimum delay and file write, inside
                // the executor so the scheduler never drops the compute pair.
                self.lease(id, false);
                let stream = self.ledger().acquire_llm(PROVIDER).await?;
                self.lease(id, true);
                tokio::time::sleep(Duration::from_millis(1)).await;
                let answer = self.model(id).await;
                drop(stream);
                self.lease(id, false);
                let answer = answer?;
                tokio::fs::write(out.join("llm.txt"), answer).await?;
            }
        } else if command == A2 && result.stdout.trim() != "28" {
            return Err(HocketError::Command("wrong doubled sum".into()));
        }
        Ok(result)
    }
}

// Count half-open intervals. Sum the time at the maximum across disjoint spans.
fn peak(intervals: &[(u64, u64)]) -> (i32, u64) {
    let mut events: Vec<_> = intervals
        .iter()
        .filter(|(a, b)| b > a)
        .flat_map(|&(a, b)| [(a, 1), (b, -1)])
        .collect();
    events.sort_unstable();
    let (mut active, mut max, mut duration, mut prev) = (0, 0, 0, 0);
    for (time, delta) in events {
        if active == max {
            duration += time - prev;
        }
        active += delta;
        if active > max {
            max = active;
            duration = 0;
        }
        prev = time;
    }
    (max, duration)
}

#[test]
fn disjoint_peaks_and_touching_intervals() {
    assert_eq!(peak(&[(0, 5), (2, 3), (3, 4), (7, 9), (8, 10)]), (2, 3));
}

#[tokio::test]
#[ignore = "offline load experiment, one arm per process"]
async fn offline_scale() {
    let n: usize = std::env::var("HOCKET_N").unwrap().parse().unwrap();
    assert!([32, 128, 256, 512, 1024, 4096].contains(&n));
    let arm = std::env::var("HOCKET_ARM").unwrap();
    assert!(matches!(arm.as_str(), "hold" | "release"));
    let repo = Repo::new().unwrap();
    repo.check().await.unwrap();
    let row = run_arm(n, arm == "hold", STANDARD_STREAMS, None, None, &repo).await;
    println!("SCALE {row}");
    assert!(row["pass"] == true);
}

fn rss_kib() -> i64 {
    let rss = getrusage(UsageWho::RUSAGE_SELF).unwrap().max_rss();
    if cfg!(target_os = "macos") {
        rss / 1024
    } else {
        rss
    }
}

// Each live call uses a fresh socket. Keep spare descriptors for the runtime,
// command pipes and temporary files. Do not raise process limits on the host.
fn check_capacity(streams: usize, free_fds: u64, rss: i64) -> Outcome<()> {
    if free_fds < streams as u64 + 64 || !(0..RSS_LIMIT_KIB).contains(&rss) {
        return Err("insufficient host capacity");
    }
    Ok(())
}

fn preflight_capacity(streams: usize) -> Outcome<()> {
    let (soft, _) = getrlimit(Resource::RLIMIT_NOFILE).map_err(|_| "unknown descriptor limit")?;
    let path = if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    };
    let used = std::fs::read_dir(path)
        .and_then(|mut files| files.try_fold(0u64, |n, entry| entry.map(|_| n + 1)))
        .map_err(|_| "unknown descriptor usage")?;
    check_capacity(streams, soft.saturating_sub(used), rss_kib())
}

async fn run_arm(
    n: usize,
    hold: bool,
    streams: usize,
    client: Option<Provider>,
    fixture: Option<&Fixture>,
    repo: &Repo,
) -> Value {
    let rt = Arc::new(Runtime {
        hold,
        http: client.map(Calls::new),
        stopped: OnceLock::new(),
        origin: Instant::now(),
        ledger: OnceLock::new(),
        store: OnceLock::new(),
        repo: repo.path.clone(),
        first_two: OnceLock::new(),
        ready: Notify::new(),
        observed_streams: AtomicUsize::new(0),
        active: Mutex::default(),
        inputs: Mutex::default(),
        outputs: Mutex::default(),
        intervals: Mutex::default(),
        git_start: OnceLock::new(),
        checkpoints: Mutex::default(),
    });
    let mut h = HarnessBuilder::new()
        .without_repo()
        .cpu_slots(2)
        .io_slots(2)
        .llm_streams(HashMap::from([(PROVIDER.into(), streams)]))
        .worktree_kind(WorktreeKind::Plain)
        .executor(rt.clone())
        .llm(rt.clone())
        .build();
    h.repo = repo.path.clone();
    let scheduler = &h.scheduler;
    rt.ledger.get_or_init(|| scheduler.ledger().clone());
    rt.store.get_or_init(|| scheduler.store().clone());

    // Do not yield until all N first stages are in the FIFO. Subscribe after
    // the burst to avoid filling the broadcast buffer with admission events.
    let mut spec = h.spec(&[A1], u64::from(!rt.hold));
    spec.llm_provider = PROVIDER.into();
    let mut starts = Vec::new();
    let mut ids = Vec::new();
    for _ in 0..n {
        starts.push(rt.us());
        ids.push(h.submit_spec(spec.clone()));
    }
    rt.first_two.set([ids[0].clone(), ids[1].clone()]).unwrap();
    if let Some(calls) = &rt.http {
        calls.prepare(&ids);
    }
    let mut events = scheduler.store().subscribe();
    rt.checkpoint("burst");
    let mut git = None;
    let mut git_submit = None;
    let mut git_done = None;
    let mut git_ok = false;
    let mut next = 0;
    let mut second = HashMap::new();
    let mut latencies = Vec::new();
    let mut completed = vec![None; n];
    let mut lagged = 0;
    let mut terminals = 0;
    let mut observe = |task: &hocket_core::Task| {
        terminals += usize::from(task.state.is_terminal());
        if let Some(calls) = &rt.http {
            calls.observe(task, rt.us());
        }
    };
    let deadline = tokio::time::sleep(Duration::from_secs(1800));
    tokio::pin!(deadline);
    while latencies.len() < n || git_done.is_none() {
        if rt.stopped.get().is_some() {
            break;
        }
        let t = tokio::select! {
            biased;
            _ = &mut deadline => { rt.stop("arm deadline"); break; }
            _ = rt.ready.notified(), if git.is_none() => {
                if rt.stopped.get().is_some() || !ids[..2].iter().all(|id| rt.active.lock().unwrap().contains(id)) {
                    rt.stop("first calls no longer overlap");
                    break;
                }
                rt.checkpoint("before_git");
                git_submit = Some(rt.us());
                git = Some(h.submit(&[GIT], 0));
                if let Some(fixture) = fixture {
                    if fixture.cancel_at_git {
                        scheduler.cancel(&ids[0]).await.unwrap();
                    } else {
                        fixture.open();
                    }
                }
                continue;
            }
            event = events.recv() => match event {
                Ok(t) => t,
                Err(e) => {
                    if let tokio::sync::broadcast::error::RecvError::Lagged(n) = e {
                        lagged += n;
                    }
                    rt.stop("event stream interrupted");
                    break;
                }
            },
            _ = tokio::time::sleep(Duration::from_secs(35)) => { rt.stop("no scheduler progress"); break; }
        };
        observe(&t);
        if !t.state.is_terminal() {
            continue;
        }
        if git.as_ref() == Some(&t.id) {
            git_done = Some(rt.us());
            git_ok = t.state == TaskState::Completed;
            rt.checkpoint("git_done");
        }
        if t.state != TaskState::Completed {
            rt.stop("task failed or cancelled");
            break;
        }
        if git.is_none() {
            if ids[..2].contains(&t.id) {
                rt.stop("first calls did not overlap");
                break;
            }
            continue;
        }
        if let Some(i) = second.remove(&t.id) {
            let end = rt.us();
            completed[i] = Some(end);
            latencies.push(end - starts[i]);
            if latencies.len().is_multiple_of(n / 4) {
                rt.checkpoint("quartile");
            }
        } else {
            // Only the completed prefix can continue. Each A2 follows the Git submission.
            while next < n {
                let a = scheduler.task(&ids[next]).unwrap();
                if a.state != TaskState::Completed {
                    break;
                }
                let id = h.submit(&[A2], 0);
                rt.outputs
                    .lock()
                    .unwrap()
                    .insert(id.clone(), a.output_dir.unwrap().join("llm.txt"));
                second.insert(id, next);
                next += 1;
            }
        }
    }
    let elapsed = rt.us() - starts[0];
    // Read the existing backlog before a large synchronous cancellation burst.
    // Keep observing until shutdown completes and drain its final publications.
    let shutdown = async {
        // In-memory shutdown can cancel the whole FIFO without yielding. On a
        // stopped arm, leave room in TaskStore's 1,024-event ring for extra
        // lease and worker transitions. The provider is already stopped.
        const MAX_BURST: usize = 1024 - 64;
        let excess = scheduler.store().counts().active.saturating_sub(MAX_BURST);
        if rt.stopped.get().is_some() && excess > 0 {
            for task in scheduler
                .store()
                .list()
                .into_iter()
                .rev()
                .filter(|t| !t.state.is_terminal())
                .take(excess)
            {
                // A concurrent completion can win the race with cancellation.
                let _ = scheduler.cancel(&task.id).await;
            }
        }
        scheduler.shutdown().await;
    };
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            biased;
            event = events.recv() => match event {
                Ok(task) => observe(&task),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => lagged += n,
                Err(_) => { shutdown.await; break; }
            },
            _ = &mut shutdown => break,
        }
    }
    loop {
        match events.try_recv() {
            Ok(task) => observe(&task),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(n)) => lagged += n,
            Err(_) => break,
        }
    }
    rt.checkpoint("drained");
    let timeline_complete = lagged == 0 && terminals == scheduler.store().len();
    let ledger = rt.ledger().snapshot();
    let leases = ledger.cpu_slots_used
        + ledger.io_slots_used
        + ledger.llm_streams_used
        + ledger.llm_queue_waiters;
    let residual = h
        .worktrees_root
        .read_dir()
        .unwrap()
        .filter(|e| e.as_ref().unwrap().file_name() != ".hocket-owners")
        .count();
    let (peak, peak_us) = peak(&rt.intervals.lock().unwrap());
    latencies.sort_unstable();
    let percentile = |p: usize| {
        (!latencies.is_empty()).then(|| latencies[(latencies.len() * p).div_ceil(100) - 1])
    };
    let report = rt.http.as_ref().map(Calls::report);
    let all_eof = report.as_ref().is_none_or(|v| {
        v["complete"] == true
            && v["eof_windows"] == n
            && v["usage_count"] == n
            && v["eof_peak"]
                .as_u64()
                .is_some_and(|peak| (2..=streams as u64).contains(&peak))
    });
    let rss = rss_kib();
    if streams > STANDARD_STREAMS && rss >= RSS_LIMIT_KIB {
        rt.stop("stop or memory limit");
    }
    let pass = latencies.len() == n
        && git_ok
        && leases == 0
        && residual == 0
        && all_eof
        && timeline_complete
        && rt.stopped.get().is_none()
        && rt.active.lock().unwrap().is_empty()
        && rt.intervals.lock().unwrap().len() == n
        && (2..=streams as i32).contains(&peak);
    let root = h.dir.path().to_owned();
    h.dir.close().unwrap();
    assert!(!root.exists());
    let mut row = json!({
        "arm":if hold {"hold"} else {"release"}, "n":n, "pass":pass, "stopped":rt.stopped.get(),
        "wait_ms":rt.http.is_none().then_some(WAIT_MS), "stream_cap":streams,
        "peak_waits":peak, "at_peak_us":peak_us,
        "git_submit_us":git_submit, "first_submit_us":starts[0],
        "observed_streams":rt.observed_streams.load(Ordering::Relaxed),
        "git_start_us":rt.git_start.get().zip(git_submit).map(|(s,g)|s-g),
        "git_done_us":git_done.zip(git_submit).map(|(s,g)|s-g), "git_ok":git_ok,
        "ok":latencies.len(), "errors":n - latencies.len(), "elapsed_us":elapsed,
        "workflows_per_second":latencies.len() as f64 * 1_000_000.0 / elapsed.max(1) as f64,
        "p50_us":percentile(50), "p95_us":percentile(95), "rss_kib":rss,
        "leases_left":leases, "worktrees_left":residual, "samples":rt.checkpoints,
        "lagged":lagged, "terminal_events":terminals, "timeline_complete":timeline_complete, "http":report,
    });
    if rt.http.is_some() {
        // Index workflows by local submission. Never substitute an HTTP end for A2.
        // A stop can leave an A2 unsubmitted or complete during shutdown.
        let mut outcomes = vec!["unfinished"; n];
        for (i, id) in ids.iter().enumerate() {
            if completed[i].is_some() {
                outcomes[i] = "ok";
            } else {
                outcomes[i] = match scheduler.task(id).unwrap().state {
                    TaskState::Cancelled => "a_cancelled",
                    TaskState::Failed => "a_failed",
                    _ => "unfinished",
                };
            }
        }
        for (id, i) in second {
            outcomes[i] = match scheduler.task(&id).unwrap().state {
                TaskState::Cancelled => "a2_cancelled",
                TaskState::Failed => "a2_failed",
                TaskState::Completed => "a2_completed_during_drain",
                _ => "unfinished",
            };
        }
        row["workflows"] = Value::Array((0..n).map(|i| json!({
            "index": i, "submitted_us": starts[i], "completed_us": completed[i], "result": outcomes[i]
        })).collect());
        row["latency_samples"] = json!(latencies.len());
    }
    row
}

#[cfg(feature = "deepseek-live")]
#[tokio::test]
#[ignore = "one explicitly authorized paid pair, never run in CI"]
async fn live_pair() {
    let client = Provider::approved(true).expect("pair preflight");
    run_pair(client, None, [Repo::new().unwrap(), Repo::new().unwrap()])
        .await
        .expect("pair stopped, inspect the redacted report");
}

async fn run_pair(
    client: Provider,
    fixture: Option<&Fixture>,
    repos: [Repo; 2],
) -> Outcome<Vec<Value>> {
    // Prove both repositories usable before the first request or arm clock.
    for repo in &repos {
        repo.check().await?;
    }
    let (n, streams, first, label) = match (client.plan(), fixture.and_then(|f| f.pair)) {
        (Some(p), _) => (p.n, p.streams, p.hold_first, "PAIR"),
        (None, Some(p)) => (p.n, p.streams, p.hold_first, "LOOPBACK"),
        (None, None) => (8, 4, true, "LOOPBACK"),
    };
    let mut rows = Vec::new();
    for (hold, repo) in [first, !first].into_iter().zip(repos) {
        if streams > STANDARD_STREAMS {
            preflight_capacity(streams)?;
        }
        if let Some(server) = fixture {
            server.reset_gate();
        }
        let row = run_arm(n, hold, streams, Some(client.clone()), fixture, &repo).await;
        println!("{label} {row}");
        if row["pass"] != true {
            return Err("arm failed");
        }
        rows.push(row);
    }
    Ok(rows)
}

#[tokio::test]
async fn loopback_pair() {
    let server = Fixture::start(Reply::Gated, || {}).await;
    let result = run_pair(
        server.client.clone(),
        Some(&server),
        [Repo::new().unwrap(), Repo::new().unwrap()],
    )
    .await;
    server.close().await;
    let rows = result.unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        let hold = row["arm"] == "hold";
        assert!(row["pass"] == true);
        assert_eq!(row["http"]["source"], "loopback");
        assert_eq!(row["http"]["input"], 80);
        assert_eq!(row["http"]["output"], 40);
        assert_eq!(row["http"]["flushed"], 8);
        assert_eq!(row["http"]["complete"], true);
        assert_eq!(row["http"]["unknown_usage"], 0);
        assert_eq!(row["http"]["unsent"], 0);
        assert_eq!(row["http"]["eof_windows"], 8);
        assert_eq!(row["timeline_complete"], true);
        assert_eq!(row["terminal_events"], 17);
        assert_eq!(row["http"]["eof"], 8);
        assert_eq!(row["samples"][1]["submitted"], 8);
        assert!(row["samples"][1]["http_inflight"].as_u64().unwrap() >= 2);
        let mut windows = Vec::new();
        for call in row["http"]["calls"].as_array().unwrap() {
            let time = |key: &str| call[key].as_u64().unwrap();
            assert!(time("entered_us") <= time("first_write_us"));
            assert!(time("first_write_us") <= time("flushed_us"));
            assert!(time("flushed_us") <= time("headers_us"));
            assert!(time("headers_us") <= time("eof_us"));
            assert!(time("eof_us") <= time("end_us"));
            assert!(time("stream_wait_us") <= time("stream_acquired_us"));
            assert!(time("stream_acquired_us") <= time("stream_released_us"));
            windows.push((time("flushed_us"), time("eof_us")));
        }
        let (peak, duration) = peak(&windows);
        assert_eq!(row["http"]["http_peak"], peak);
        assert_eq!(row["http"]["http_peak_us"], duration);
        assert!((2..=if hold { 2 } else { 4 }).contains(&peak));
    }
}

#[tokio::test]
async fn rate_limit_stops_without_a_continuation() {
    for hold in [true, false] {
        let server = Fixture::start(Reply::GatedRateLimited, || {}).await;
        let row = run_arm(
            1024,
            hold,
            4,
            Some(server.client.clone()),
            Some(&server),
            &Repo::new().unwrap(),
        )
        .await;
        server.close().await;
        assert_eq!(row["pass"], false);
        assert_eq!(row["ok"], 0);
        assert!(row["p50_us"].is_null() && row["p95_us"].is_null());
        assert_eq!(row["leases_left"], 0);
        assert!(row["http"]["http_429"].as_u64().unwrap() > 0);
        assert!(row["http"]["flushed"].as_u64().unwrap() <= 4);
        let last = row["samples"].as_array().unwrap().last().unwrap();
        println!(
            "429 hold={hold} lagged={} flushed={} unknown={} terminal_events={} drained={last}",
            row["lagged"],
            row["http"]["flushed"],
            row["http"]["unknown_usage"],
            row["terminal_events"]
        );
        assert_eq!(row["lagged"], 0);
        assert_eq!(row["timeline_complete"], true);
        assert_eq!(row["terminal_events"], last["submitted"]);
        assert_eq!(row["http"]["complete"], false);
        assert_eq!(row["http"]["cost_unknown"], true);
        assert!(row["http"]["input"].is_null());
        assert!(row["http"]["total_estimate_ncny"].is_null());
        assert_eq!(row["http"]["eof"], 0);
        assert_eq!(row["http"]["unknown_usage"], row["http"]["missing_eof"]);
        assert_eq!(
            row["http"]["unknown_usage"].as_u64().unwrap()
                + row["http"]["unsent"].as_u64().unwrap(),
            1024
        );
        for call in row["http"]["calls"].as_array().unwrap() {
            if call["entered_us"].is_number() {
                assert!(call["end_us"].is_number() && call["stream_released_us"].is_number());
            }
        }
        assert_eq!(last["submitted"], 1025);
    }
}

#[test]
fn explicit_tier_and_spend_limits() {
    assert!(Plan::read(true, |_| None).is_err());
    assert!(Plan::read(false, |_| None).is_err());
    for n in TIERS {
        let mut vars = HashMap::from([
            ("HOCKET_DEEPSEEK_OPT_IN", "pair".into()),
            ("HOCKET_N", n.to_string()),
            ("HOCKET_FIRST", "hold".into()),
            ("HOCKET_STREAMS", "4".into()),
            ("HOCKET_FREE_STREAMS", "5".into()),
            ("HOCKET_REQUESTS", (2 * n).to_string()),
            ("HOCKET_MISS_NCNY", "1000".into()),
            ("HOCKET_HIT_NCNY", "50".into()),
            ("HOCKET_OUTPUT_NCNY", "2000".into()),
            ("HOCKET_BUDGET_MICRO_CNY", (2 * n * 576).to_string()),
        ]);
        let read = |vars: &HashMap<&str, String>| Plan::read(true, |k| vars.get(k).cloned());
        let plan = read(&vars).unwrap();
        assert_eq!(plan.reserved, plan.budget);
        assert_eq!(plan.requests, 2 * n);
        assert!(plan.hold_first);
        assert_eq!(
            plan.estimate(&deepseek::provider::Usage {
                prompt_tokens: 10,
                prompt_cache_hit_tokens: 4,
                prompt_cache_miss_tokens: 6,
                completion_tokens: 5,
            }),
            16_200
        );
        let cap = Allowance::new(plan.requests);
        for _ in 0..plan.requests {
            cap.reserve().unwrap();
        }
        assert!(cap.reserve().is_err());
        let stopped = Allowance::new(plan.requests);
        stopped.stop();
        assert!(stopped.reserve().is_err());
        for (key, value) in [
            ("CI", "1"),
            ("HOCKET_DEEPSEEK_OPT_IN", "single"),
            ("HOCKET_N", "4096"),
            ("HOCKET_STREAMS", "1"),
            ("HOCKET_STREAMS", "17"),
            ("HOCKET_REQUESTS", "3"),
            ("HOCKET_FREE_STREAMS", "4"),
            ("HOCKET_BUDGET_MICRO_CNY", "1"),
            ("HOCKET_HIT_NCNY", "0"),
        ] {
            let mut bad = vars.clone();
            bad.insert(key, value.into());
            assert!(read(&bad).is_err());
        }
        vars.insert("HOCKET_FIRST", "release".into());
        assert!(!read(&vars).unwrap().hold_first);
        vars.remove("HOCKET_DEEPSEEK_OPT_IN");
        assert!(read(&vars).is_err());
        vars.insert("HOCKET_DEEPSEEK_OPT_IN", "single".into());
        let single = |vars: &HashMap<&str, String>| Plan::read(false, |k| vars.get(k).cloned());
        assert!(single(&vars).is_err());
        vars.insert("HOCKET_REQUESTS", "1".into());
        assert_eq!(single(&vars).unwrap().streams, 1);
        vars.insert("CI", "".into());
        assert!(single(&vars).is_err());
    }
}

#[test]
fn git_overrides_cannot_escape_the_fixture() {
    // Set hostile values only in a fresh copy of this test executable.
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();
    let home = root.join("home");
    let tmp = root.join("tmp");
    let outside = root.join("outside");
    for dir in [&home, &tmp, &outside] {
        std::fs::create_dir(dir).unwrap();
    }
    let config = home.join(".gitconfig");
    let index = root.join("index");
    std::fs::write(&config, "invalid configuration").unwrap();
    std::fs::write(&index, "synthetic index").unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "loopback_pair", "--nocapture"])
        .env_clear()
        .env("HOME", &home)
        .env("TMPDIR", &tmp)
        .env("PATH", &outside)
        .env("GIT_INDEX_FILE", &index)
        .env("GIT_DIR", &outside)
        .env("GIT_WORK_TREE", &outside)
        .env("GIT_CONFIG_GLOBAL", &config)
        .env("GIT_CONFIG_SYSTEM", &config)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "commit.gpgsign")
        .env("GIT_CONFIG_VALUE_0", "true")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "isolated test failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = String::from_utf8(result.stdout).unwrap();
    let arms: Vec<_> = output
        .lines()
        .filter_map(|l| l.split_once("LOOPBACK "))
        .map(|(_, json)| {
            let row: Value = serde_json::from_str(json).unwrap();
            assert_eq!(row["pass"], true);
            assert_eq!(row["git_ok"], true);
            assert_eq!(row["ok"], 8);
            row["arm"].clone()
        })
        .collect();
    assert_eq!(arms, ["hold", "release"]);
    assert_eq!(std::fs::read_to_string(index).unwrap(), "synthetic index");
    assert_eq!(
        std::fs::read_to_string(config).unwrap(),
        "invalid configuration"
    );
    assert_eq!(outside.read_dir().unwrap().count(), 0);
    assert_eq!(tmp.read_dir().unwrap().count(), 0);
    sandbox.close().unwrap();
}

#[tokio::test]
async fn bad_second_repo_stops_before_either_arm() {
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let server = Fixture::start(Reply::Immediate, move || {
        observed.fetch_add(1, Ordering::Relaxed);
    })
    .await;
    let repos = [Repo::new().unwrap(), Repo::new().unwrap()];
    let roots = repos
        .each_ref()
        .map(|r| r.path.parent().unwrap().to_owned());
    std::fs::write(repos[1].path.join("README.md"), "changed").unwrap();
    let result = run_pair(server.client.clone(), None, repos).await;
    server.close().await;
    assert_eq!(result.unwrap_err(), "Git preflight failed");
    assert_eq!(requests.load(Ordering::Relaxed), 0);
    assert!(roots.iter().all(|p| !p.exists()));
}

#[tokio::test]
async fn incomplete_transport_stops_and_drains() {
    for reply in [Reply::MissingFlush, Reply::Timeout] {
        for hold in [true, false] {
            let server = Fixture::start(reply, || {}).await;
            let row = run_arm(
                8,
                hold,
                2,
                Some(server.client.clone()),
                None,
                &Repo::new().unwrap(),
            )
            .await;
            // A clone shares the stop decision even before connection setup.
            let denied = server
                .client
                .call(deepseek::INPUT, |_| panic!("unexpected send"))
                .await;
            server.close().await;
            assert_eq!(denied.unwrap_err(), "stopped");
            let http = &row["http"];
            assert_eq!(row["pass"], false);
            assert_eq!(row["ok"], 0);
            assert_eq!(row["leases_left"], 0);
            assert_eq!(row["timeline_complete"], true);
            assert_eq!(http["complete"], false);
            assert_eq!(http["eof_windows"], 0);
            assert!(http["unsent"].as_u64().unwrap() >= 6);
            assert!(http["total_estimate_ncny"].is_null());
            if reply == Reply::MissingFlush {
                assert_eq!(row["stopped"], "missing request flush before response");
                assert_eq!(http["flushed"], 0);
                assert_eq!(http["response_without_flush"], http["eof"]);
                assert_eq!(http["usage_count"], http["eof"]);
                assert!(http["input"].as_u64().unwrap() >= 10);
                assert!(row["git_submit_us"].is_null());
            } else {
                assert_eq!(row["stopped"], "provider timeout");
                assert_eq!(http["cost_unknown"], true);
                assert_eq!(http["eof"], 0);
                assert_eq!(http["unknown_usage"], http["missing_eof"]);
                assert!(http["output"].is_null());
            }
        }
    }
}
