//! The timer driver stays offline. A paid pair requires a separate, explicit entry.
#[path = "deepseek/calls.rs"]
mod calls;
mod common;
mod deepseek;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use calls::Calls;
use common::HarnessBuilder;
use deepseek::limits::{Allowance, Plan, TIERS};
use deepseek::provider::{Fixture, Provider, Reply};
use deepseek::{checked_sum, sample, A1, A2};
use hocket_core::{
    CommandExecutor, CommandResult, HocketError, LlmClient, NoopBackend, ResourceLedger, Result,
    TaskState, TaskStore, TokioCommandExecutor, WorktreeKind,
};
use nix::sys::resource::{getrusage, UsageWho};
use serde_json::{json, Value};
use tokio::sync::Notify;

const GIT: &str = "git -C fixture diff --quiet HEAD -- README.md";
const PROVIDER: &str = "deepseek";
const STREAMS: usize = 16;
const WAIT_MS: u64 = 20;

struct Runtime {
    hold: bool,
    http: Option<Calls>,
    stopped: OnceLock<&'static str>,
    origin: Instant,
    ledger: OnceLock<ResourceLedger>,
    store: OnceLock<TaskStore>,
    repo: OnceLock<PathBuf>,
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
            if self.stopped.get().is_some() || rss_kib() >= 256 * 1024 {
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
            std::os::unix::fs::symlink(self.repo.get().unwrap(), cwd.join("fixture"))?;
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
    let row = run_arm(n, arm == "hold", STREAMS, None, None).await;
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

async fn run_arm(
    n: usize,
    hold: bool,
    streams: usize,
    client: Option<Provider>,
    fixture: Option<&Fixture>,
) -> Value {
    let rt = Arc::new(Runtime {
        hold,
        http: client.map(Calls::new),
        stopped: OnceLock::new(),
        origin: Instant::now(),
        ledger: OnceLock::new(),
        store: OnceLock::new(),
        repo: OnceLock::new(),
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
    let h = HarnessBuilder::new()
        .cpu_slots(2)
        .io_slots(2)
        .llm_streams(HashMap::from([(PROVIDER.into(), streams)]))
        .worktree_kind(WorktreeKind::Plain)
        .executor(rt.clone())
        .llm(rt.clone())
        .build();
    let scheduler = &h.scheduler;
    rt.ledger.get_or_init(|| scheduler.ledger().clone());
    rt.store.get_or_init(|| scheduler.store().clone());
    rt.repo.set(h.repo.clone()).unwrap();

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
    let mut lagged = 0;
    let observe = |task: &hocket_core::Task| {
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
                    fixture.open();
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
            latencies.push(rt.us() - starts[i]);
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
    h.shutdown().await;
    // Queued cancellations can overrun the broadcast buffer. Surface any gaps.
    loop {
        match events.try_recv() {
            Ok(task) => observe(&task),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(n)) => lagged += n,
            Err(_) => break,
        }
    }
    rt.checkpoint("drained");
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
        v["eof"] == n
            && v["usage_count"] == n
            && v["eof_peak"]
                .as_u64()
                .is_some_and(|peak| (2..=streams as u64).contains(&peak))
    });
    let pass = latencies.len() == n
        && git_ok
        && leases == 0
        && residual == 0
        && all_eof
        && lagged == 0
        && rt.stopped.get().is_none()
        && rt.active.lock().unwrap().is_empty()
        && rt.intervals.lock().unwrap().len() == n
        && (2..=streams as i32).contains(&peak);
    let rss = rss_kib();
    let root = h.dir.path().to_owned();
    h.dir.close().unwrap();
    assert!(!root.exists());
    json!({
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
        "lagged":lagged, "http":report,
    })
}

#[cfg(feature = "deepseek-live")]
#[tokio::test]
#[ignore = "one explicitly authorized paid pair, never run in CI"]
async fn live_pair() {
    let client = Provider::approved(true).expect("pair preflight");
    let plan = client.plan().unwrap();
    for hold in [plan.hold_first, !plan.hold_first] {
        let row = run_arm(plan.n, hold, plan.streams, Some(client.clone()), None).await;
        println!("PAIR {row}");
        assert!(
            row["pass"] == true,
            "pair stopped, inspect the redacted report"
        );
    }
}

#[tokio::test]
async fn loopback_pair() {
    for hold in [true, false] {
        let server = Fixture::start(Reply::Gated, || {}).await;
        let row = run_arm(8, hold, 4, Some(server.client.clone()), Some(&server)).await;
        server.close().await;
        println!("LOOPBACK {row}");
        assert!(row["pass"] == true);
        assert_eq!(row["http"]["source"], "loopback");
        assert_eq!(row["http"]["input"], 80);
        assert_eq!(row["http"]["output"], 40);
        assert_eq!(row["http"]["flushed"], 8);
        assert_eq!(row["http"]["eof"], 8);
        assert_eq!(row["samples"][1]["submitted"], 8);
        assert!(row["samples"][1]["http_inflight"].as_u64().unwrap() >= 2);
        let mut windows = Vec::new();
        for call in row["http"]["calls"].as_array().unwrap() {
            let time = |key: &str| call[key].as_u64().unwrap();
            assert!(time("entered_us") <= time("flushed_us"));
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
        let server = Fixture::start(Reply::RateLimited, || {}).await;
        let row = run_arm(8, hold, 2, Some(server.client.clone()), None).await;
        server.close().await;
        assert_eq!(row["pass"], false);
        assert_eq!(row["ok"], 0);
        assert!(row["p50_us"].is_null() && row["p95_us"].is_null());
        assert_eq!(row["leases_left"], 0);
        assert!(row["http"]["http_429"].as_u64().unwrap() > 0);
        assert!(row["http"]["flushed"].as_u64().unwrap() <= 2);
        assert_eq!(row["http"]["eof"], 0);
        assert_eq!(row["http"]["unknown_usage"], row["http"]["flushed"]);
        for call in row["http"]["calls"].as_array().unwrap() {
            if call["entered_us"].is_number() {
                assert!(call["end_us"].is_number() && call["stream_released_us"].is_number());
            }
        }
        assert!(
            row["samples"].as_array().unwrap().last().unwrap()["submitted"]
                .as_u64()
                .unwrap()
                <= 9
        );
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
        let cap = Allowance::new(plan);
        for _ in 0..plan.requests {
            cap.reserve().unwrap();
        }
        assert!(cap.reserve().is_err());
        let stopped = Allowance::new(plan);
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
