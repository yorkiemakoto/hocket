//! Offline only. Run one arm per process via scripts/deepseek_scale.py.
mod common;
mod deepseek;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::HarnessBuilder;
use deepseek::{checked_sum, sample, A1, A2};
use hocket_core::{
    CommandExecutor, CommandResult, HocketError, LlmClient, NoopBackend, ResourceLedger, Result,
    TaskState, TaskStore, TokioCommandExecutor, WorktreeKind,
};
use nix::sys::resource::{getrusage, UsageWho};
use serde_json::{json, Value};
use tokio::sync::Notify;

const GIT: &str = "git -C fixture diff --quiet HEAD -- README.md";
const PROVIDER: &str = "simulated";
const STREAMS: usize = 16;
const WAIT_MS: u64 = 20;

struct Runtime {
    hold: bool,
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

    // Called on the single runtime thread. No scheduler worker advances during a sample.
    fn checkpoint(&self, label: &str) {
        let at = self.us();
        let counts = self.store.get().unwrap().counts();
        let ledger = self.ledger().snapshot();
        self.checkpoints.lock().unwrap().push(json!({
            "at_us": at, "event": label, "submitted": counts.total, "admitted": counts.queued,
            "cpu": ledger.cpu_slots_used, "io": ledger.io_slots_used,
            "suspended": counts.suspended, "streams": ledger.llm_streams_used,
            "stream_queue": ledger.llm_queue_waiters, "waiting": self.active.lock().unwrap().len(),
            "completed": counts.completed, "failed": counts.failed, "cancelled": counts.cancelled,
        }));
    }

    async fn simulate(&self, id: &str) -> Result<String> {
        self.observed_streams
            .fetch_max(self.ledger().llm().used(PROVIDER), Ordering::Relaxed);
        let input = self.inputs.lock().unwrap().remove(id).unwrap();
        let start = self.us();
        {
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
        // Only the offline adapter uses the local task ID to find its A1 output.
        let id = prompt
            .split_whitespace()
            .nth(2)
            .unwrap()
            .trim_end_matches(':');
        self.simulate(id).await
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
                let stream = self.ledger().acquire_llm(PROVIDER).await?;
                tokio::time::sleep(Duration::from_millis(1)).await;
                let answer = self.simulate(id).await?;
                drop(stream);
                tokio::fs::write(out.join("llm.txt"), answer).await?;
            }
        } else if command == A2 && result.stdout.trim() != "28" {
            return Err(HocketError::Command("wrong doubled sum".into()));
        }
        Ok(result)
    }
}

// Count half-open simulated waits. Sum the time at the maximum across disjoint spans.
fn peak(intervals: &[(u64, u64)]) -> (i32, u64) {
    let mut events: Vec<_> = intervals
        .iter()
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
    let rt = Arc::new(Runtime {
        hold: arm == "hold",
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
        .llm_streams(HashMap::from([(PROVIDER.into(), STREAMS)]))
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
    let mut events = scheduler.store().subscribe();
    rt.checkpoint("burst");
    tokio::time::timeout(Duration::from_secs(5), rt.ready.notified())
        .await
        .expect("first pair");
    rt.checkpoint("before_git");
    assert!(ids[..2]
        .iter()
        .all(|id| rt.active.lock().unwrap().contains(id)));
    let git_submit = rt.us();
    let git = h.submit(&[GIT], 0);
    let mut git_done = None;
    let mut git_ok = false;
    let mut next = 0;
    let mut second = HashMap::new();
    let mut finished = 0;
    let mut latencies = Vec::new();
    while finished < n || git_done.is_none() {
        let t = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        if !t.state.is_terminal() {
            continue;
        }
        if t.id == git {
            git_done = Some(rt.us());
            git_ok = t.state == TaskState::Completed;
            rt.checkpoint("git_done");
        } else if let Some(i) = second.remove(&t.id) {
            if t.state == TaskState::Completed {
                latencies.push(rt.us() - starts[i]);
            }
            finished += 1;
            if finished % (n / 4) == 0 {
                rt.checkpoint("quartile");
            }
        } else {
            // Queue continuations in original submission order, after Git.
            while next < n {
                let a = scheduler.task(&ids[next]).unwrap();
                if !a.state.is_terminal() {
                    break;
                }
                if a.state == TaskState::Completed {
                    let id = h.submit(&[A2], 0);
                    rt.outputs
                        .lock()
                        .unwrap()
                        .insert(id.clone(), a.output_dir.unwrap().join("llm.txt"));
                    second.insert(id, next);
                } else {
                    finished += 1;
                }
                next += 1;
            }
        }
    }
    let elapsed = rt.us() - starts[0];
    h.shutdown().await;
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
    let rss = getrusage(UsageWho::RUSAGE_SELF).unwrap().max_rss();
    let rss_kib = if cfg!(target_os = "macos") {
        rss / 1024
    } else {
        rss
    };
    latencies.sort_unstable();
    let percentile = |p: usize| latencies[(latencies.len() * p).div_ceil(100) - 1];
    h.dir.close().unwrap();
    println!(
        "SCALE {}",
        json!({
            "arm":arm, "n":n, "wait_ms":WAIT_MS, "stream_cap":STREAMS, "peak_waits":peak,
            "at_peak_us":peak_us, "git_submit_us":git_submit, "first_submit_us":starts[0],
            "observed_streams":rt.observed_streams.load(Ordering::Relaxed),
            "git_start_us":rt.git_start.get().unwrap() - git_submit,
            "git_done_us":git_done.unwrap() - git_submit, "git_ok":git_ok,
            "ok":latencies.len(), "errors":n - latencies.len(), "elapsed_us":elapsed,
            "p50_us":percentile(50), "p95_us":percentile(95), "rss_kib":rss_kib,
            "leases_left":leases, "worktrees_left":residual, "samples":rt.checkpoints,
        })
    );
    assert_eq!((latencies.len(), git_ok, leases, residual), (n, true, 0, 0));
    assert_eq!(rt.intervals.lock().unwrap().len(), n);
    assert!((2..=STREAMS as i32).contains(&peak));
}
