//! Hocket benchmark suite.
//!
//! The scenarios mirror the objects Monty documents on its get-started page: the
//! cost of a brand new sandbox, an agent run of ten commands against a session
//! that already exists, suspend and resume, and strict resource limits. The
//! dimensions are Hocket's own, because a task kernel is not a Python sandbox:
//!
//! * latency distribution (p50 / p95 / max), not just a mean,
//! * throughput in tasks and commands per second,
//! * suspend density and an A/B against holding the slot while waiting,
//! * invariants under load (never exceed the configured slots, no leaked leases),
//! * FIFO admission order,
//! * footprint per suspended task,
//! * singleflight de-duplication, including the isolation trade-off,
//! * a comparison with the other ways of running agent code: what this host
//!   measures, and what other projects publish for themselves.
//!
//! Usage: `cargo run -p hocket-bench --release [-- --quick] [--only <scenario>]`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use hocket_core::{
    build_worktree_backend, command_key, worktree_state_hash, AllowAllPolicy, Backends,
    CommandExecutor, CommandResult, IsolationBackend, LedgerConfig, LlmClient, Metrics,
    MockLlmClient, NoopBackend, ResourceLedger, Result, SchedulerConfig, TaskId, TaskScheduler,
    TaskSpec, TaskState, TokioCommandExecutor, WorktreeBackend, WorktreeKind,
};

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let quick = args.iter().any(|arg| arg == "--quick");
    let only = args
        .iter()
        .position(|arg| arg == "--only")
        .and_then(|index| args.get(index + 1))
        .cloned();

    let started = Instant::now();
    println!("# Hocket benchmark");
    println!();
    println!(
        "- host: {} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!(
        "- logical cores: {}",
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0)
    );
    println!(
        "- git: {}",
        git_version().unwrap_or_else(|| "unavailable".into())
    );
    println!("- mode: {}", if quick { "quick" } else { "full" });
    println!();

    let scenarios: [(&str, &str); 7] = [
        ("start", "start latency"),
        ("run", "agent run"),
        ("suspend", "suspend and resume"),
        ("limits", "resource limits"),
        ("dedup", "singleflight"),
        ("footprint", "footprint"),
        ("compare", "comparison"),
    ];
    for (key, _) in scenarios {
        if only.as_deref().is_some_and(|wanted| wanted != key) {
            continue;
        }
        match key {
            "start" => print!("{}", scenario_start(quick).await),
            "run" => print!("{}", scenario_run(quick).await),
            "suspend" => print!("{}", scenario_suspend(quick).await),
            "limits" => print!("{}", scenario_limits(quick).await),
            "dedup" => print!("{}", scenario_dedup(quick).await),
            "compare" => print!("{}", scenario_compare(quick).await),
            _ => print!("{}", scenario_footprint(quick).await),
        }
        println!();
    }

    println!(
        "_total wall clock: {:.1}s_",
        started.elapsed().as_secs_f64()
    );
}

// ---------------------------------------------------------------- scenarios

/// Monty: "new sandbox" (a fresh sandbox plus one trivial command).
async fn scenario_start(quick: bool) -> String {
    let n = if quick { 8 } else { 24 };
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = init_repo(dir.path());
    let mut rows = Vec::new();

    for (label, kind) in [
        ("plain directory", WorktreeKind::Plain),
        ("gix", WorktreeKind::Gix),
        ("git CLI", WorktreeKind::GitCli),
    ] {
        if kind != WorktreeKind::Plain && !git_available() {
            continue;
        }

        // Provisioning cost, measured directly on the backend.
        let backend = build_worktree_backend(kind, &dir.path().join(format!("direct-{label}")))
            .expect("backend");
        let mut create = Vec::new();
        let mut remove = Vec::new();
        for i in 0..n {
            let t = Instant::now();
            let path = backend
                .create(&repo, "HEAD", &format!("task-{i}"))
                .expect("create");
            create.push(t.elapsed());
            let t = Instant::now();
            backend.remove(&path).expect("remove");
            remove.push(t.elapsed());
        }

        // End to end, one task at a time so no queueing is included.
        let rig = build_rig(
            RigConfig::new(&format!("e2e-{label}"), dir.path(), &repo).backend(kind),
            Arc::new(MockLlmClient::new()),
        );
        let mut end_to_end = Vec::new();
        for _ in 0..n {
            let t = Instant::now();
            let id = rig
                .scheduler
                .submit(spec(&rig.repo, &["true"], 0))
                .expect("submit");
            end_to_end.extend(
                wait_terminal(&rig.scheduler, vec![(id, t)], Duration::from_secs(60)).await,
            );
        }
        rig.scheduler.shutdown().await;

        let create = Stats::new(create);
        let remove = Stats::new(remove);
        let end_to_end = Stats::new(end_to_end);
        rows.push(vec![
            label.to_string(),
            format!("{:.2}", ms(create.p50())),
            format!("{:.2}", ms(create.p95())),
            format!("{:.2}", ms(remove.p50())),
            format!("{:.2}", ms(end_to_end.p50())),
            format!("{:.2}", ms(end_to_end.p95())),
            format!("{:.2}", ms(end_to_end.max())),
        ]);
    }

    let mut out = String::new();
    out.push_str(
        "## 1. Start latency (Monty: new sandbox)

",
    );
    out.push_str(&format!(
        "One task with a single trivial command, submitted one at a time, {n} times per backend. \
         Latencies include a 0.2 ms polling granularity.

"
    ));
    out.push_str(&table(
        &[
            "worktree backend",
            "create p50 (ms)",
            "create p95 (ms)",
            "remove p50 (ms)",
            "task p50 (ms)",
            "task p95 (ms)",
            "task max (ms)",
        ],
        &rows,
    ));
    out
}

/// Monty: "agent run" (ten commands against a session that already exists).
async fn scenario_run(quick: bool) -> String {
    let iterations = if quick { 20 } else { 60 };
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = init_repo(dir.path());
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).expect("plain dir");
    let output = dir.path().join("out");

    // The executor on its own: spawn, run, collect output, reap the group.
    let executor = TokioCommandExecutor::new(Arc::new(NoopBackend));
    let mut samples = Vec::new();
    for _ in 0..iterations {
        let t = Instant::now();
        let result = executor
            .run(&plain, "true", &output, Duration::from_secs(30))
            .await
            .expect("run");
        assert_eq!(result.exit_code, Some(0));
        samples.push(t.elapsed());
    }
    let per_command = Stats::new(samples);

    // The singleflight key, which the scheduler computes before every command
    // of a workspace the task does not own: two git spawns on a git worktree,
    // one failed spawn anywhere else.
    let mut samples = Vec::new();
    for _ in 0..iterations {
        let t = Instant::now();
        let state = worktree_state_hash(&repo).await;
        let _ = command_key("true", &repo, state.as_deref());
        samples.push(t.elapsed());
    }
    let key_repo = Stats::new(samples);

    let mut samples = Vec::new();
    for _ in 0..iterations {
        let t = Instant::now();
        let state = worktree_state_hash(&plain).await;
        let _ = command_key("true", &plain, state.as_deref());
        samples.push(t.elapsed());
    }
    let key_fallback = Stats::new(samples);

    // Ten commands in one task against ten fresh tasks, on a single slot, so
    // the difference is provisioning and teardown rather than concurrency.
    let session_plain = ten_commands(
        dir.path(),
        &repo,
        "session-plain",
        WorktreeKind::Plain,
        false,
    )
    .await;
    let fresh_plain =
        ten_commands(dir.path(), &repo, "fresh-plain", WorktreeKind::Plain, true).await;
    let mut session_gix = None;
    let mut fresh_gix = None;
    if git_available() {
        session_gix =
            Some(ten_commands(dir.path(), &repo, "session-gix", WorktreeKind::Gix, false).await);
        fresh_gix =
            Some(ten_commands(dir.path(), &repo, "fresh-gix", WorktreeKind::Gix, true).await);
    }

    let cell = |value: Option<Duration>| match value {
        Some(total) => format!("{:.0} ms ({:.1} ms each)", ms(total), ms(total) / 10.0),
        None => "skipped".to_string(),
    };
    let ratio =
        |numerator: Option<Duration>, denominator: Option<Duration>| match (numerator, denominator)
        {
            (Some(numerator), Some(denominator)) => {
                format!("{:.2}x", ms(numerator) / ms(denominator))
            }
            _ => "skipped".to_string(),
        };

    let mut out = String::new();
    out.push_str("## 2. Agent run (Monty: ten REPL commands)\n\n");
    out.push_str(&format!(
        "Where the time of one command goes ({iterations} runs each). A workspace shared by \
         two tasks pays for a singleflight key before every command, and for a trivial command \
         that key costs more than the command it guards; a task that owns its worktree skips \
         it.\n\n"
    ));
    out.push_str(&table(
        &["measurement", "p50", "p95"],
        &[
            vec![
                "executor: one trivial command".to_string(),
                format!("{:.2} ms", ms(per_command.p50())),
                format!("{:.2} ms", ms(per_command.p95())),
            ],
            vec![
                "singleflight key on a git worktree".to_string(),
                format!("{:.2} ms", ms(key_repo.p50())),
                format!("{:.2} ms", ms(key_repo.p95())),
            ],
            vec![
                "singleflight key with no git (one failed spawn)".to_string(),
                format!("{:.2} ms", ms(key_fallback.p50())),
                format!("{:.2} ms", ms(key_fallback.p95())),
            ],
            vec![
                "key cost divided by command cost".to_string(),
                format!("{:.2}x", ms(key_repo.p50()) / ms(per_command.p50())),
                String::new(),
            ],
        ],
    ));
    out.push_str(
        "\nTen commands on one slot: a task that keeps its workspace against ten tasks that \
         each provision one and tear it down.\n\n",
    );
    out.push_str(&table(
        &["layout", "plain worktree", "gix worktree"],
        &[
            vec![
                "ten commands in one task".to_string(),
                cell(Some(session_plain)),
                cell(session_gix),
            ],
            vec![
                "ten commands as ten fresh tasks".to_string(),
                cell(Some(fresh_plain)),
                cell(fresh_gix),
            ],
            vec![
                "session reuse advantage".to_string(),
                ratio(Some(fresh_plain), Some(session_plain)),
                ratio(fresh_gix, session_gix),
            ],
        ],
    ));
    out
}

/// Ten trivial commands, either in one task or as ten fresh tasks, on one slot.
async fn ten_commands(
    root: &Path,
    repo: &Path,
    name: &str,
    kind: WorktreeKind,
    fresh: bool,
) -> Duration {
    let rig = build_rig(
        RigConfig::new(name, root, repo).backend(kind).cpu(1).io(1),
        Arc::new(MockLlmClient::new()),
    );
    let started = Instant::now();
    let submitted: Vec<(TaskId, Instant)> = if fresh {
        (0..10)
            .map(|_| {
                (
                    rig.scheduler
                        .submit(spec(repo, &["true"], 0))
                        .expect("submit"),
                    Instant::now(),
                )
            })
            .collect()
    } else {
        vec![(
            rig.scheduler
                .submit(spec(repo, &["true"; 10], 0))
                .expect("submit"),
            Instant::now(),
        )]
    };
    wait_terminal(&rig.scheduler, submitted, Duration::from_secs(120)).await;
    let wall = started.elapsed();
    rig.scheduler.shutdown().await;
    wall
}

/// Monty: suspend and resume from bytes.
async fn scenario_suspend(quick: bool) -> String {
    // Cost of the transitions themselves, on the ledger primitives.
    let ledger = ResourceLedger::new(
        LedgerConfig {
            cpu_slots_total: 1,
            io_slots_total: 1,
            llm_streams: HashMap::from([("mock".to_string(), 1usize)]),
        },
        Metrics::new(),
    );
    let iterations = if quick { 200 } else { 2000 };
    let mut samples = Vec::new();
    for _ in 0..iterations {
        let t = Instant::now();
        let (cpu, io) = ledger.acquire_compute().await;
        drop((cpu, io)); // suspend: hand the compute slots back
        let stream = ledger.acquire_llm("mock").await.expect("stream");
        drop(stream); // the model answered
        let reacquired = ledger.acquire_compute().await; // resume
        drop(reacquired);
        samples.push(t.elapsed());
    }
    let transition = Stats::new(samples);

    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo-unused");
    let wait_ms = 200u64;
    let slots = 2usize;
    let sizes: [usize; 2] = if quick { [8, 16] } else { [8, 32] };

    let mut rows = Vec::new();
    for n in sizes {
        // The LLM stream quota is set to n so that it is never the bottleneck:
        // CPU slots are the scarce resource in this comparison.
        let suspend_batch = WaitBatch {
            root: dir.path(),
            repo: &repo,
            name: format!("suspend-{n}"),
            tasks: n,
            slots,
            llm_streams: n,
            wait_ms,
            suspend: true,
        };
        let (suspend_wall, suspend_peak) = suspend_batch.run().await;
        let hold_batch = WaitBatch {
            root: dir.path(),
            repo: &repo,
            name: format!("hold-{n}"),
            tasks: n,
            slots,
            llm_streams: n,
            wait_ms,
            suspend: false,
        };
        let (hold_wall, hold_peak) = hold_batch.run().await;
        rows.push(vec![
            n.to_string(),
            format!("{:.0}", ms(suspend_wall)),
            format!("{:.0}", ms(hold_wall)),
            format!("{:.2}x", ms(hold_wall) / ms(suspend_wall)),
            format!("{} / {}", suspend_peak.suspended, n),
            format!("{} / {}", suspend_peak.cpu, slots),
            format!("{} / {}", hold_peak.cpu, slots),
        ]);
    }

    let mut out = String::new();
    out.push_str(
        "## 3. Suspend and resume (Monty: snapshots)

",
    );
    out.push_str(&format!(
        "A suspend plus resume cycle on the ledger primitives ({iterations} iterations): \
         drop CPU and I/O, take and release one LLM stream, re-acquire CPU and I/O.\n\n"
    ));
    out.push_str(&table(
        &["transition", "p50", "p95", "max"],
        &[vec![
            "suspend + resume cycle".to_string(),
            format!("{:.1} us", us(transition.p50())),
            format!("{:.1} us", us(transition.p95())),
            format!("{:.1} us", us(transition.max())),
        ]],
    ));
    out.push_str(&format!(
        "\nA/B on the same workload: {slots} CPU slots and n LLM streams, every task waits \
         {wait_ms} ms. The suspend column lets a task release its CPU and I/O slots while it \
         waits on the model; the hold column pins the slot for the whole wait, which is what \
         a kernel that reserves quota for a task's entire lifetime does.\n\n"
    ));
    out.push_str(&table(
        &[
            "tasks",
            "suspend wall (ms)",
            "hold wall (ms)",
            "speedup",
            "peak suspended",
            "peak cpu, suspend",
            "peak cpu, hold",
        ],
        &rows,
    ));
    out
}

/// Monty: strict resource limits.
async fn scenario_limits(quick: bool) -> String {
    let n = if quick { 32 } else { 96 };
    let (cpu, io) = (4usize, 2usize);
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo-unused");

    let rig = build_rig(
        RigConfig::new("limits", dir.path(), &repo)
            .backend(WorktreeKind::Plain)
            .cpu(cpu)
            .io(io),
        Arc::new(MockLlmClient::new()),
    );
    let sampler = Sampler::spawn(&rig.scheduler, Duration::from_millis(1));
    let started = Instant::now();
    let submitted: Vec<(TaskId, Instant)> = (0..n)
        .map(|_| {
            (
                rig.scheduler
                    .submit(spec(&repo, &["true"], 0))
                    .expect("submit"),
                Instant::now(),
            )
        })
        .collect();
    let latencies = wait_terminal(&rig.scheduler, submitted, Duration::from_secs(180)).await;
    let wall = started.elapsed();
    let peak = sampler.stop();
    let snapshot = rig.scheduler.ledger().snapshot();
    let counts = rig.scheduler.store().counts();
    rig.scheduler.shutdown().await;

    assert!(peak.cpu <= cpu, "cpu slots exceeded: {}", peak.cpu);
    assert!(peak.io <= io, "io slots exceeded: {}", peak.io);
    assert_eq!(snapshot.cpu_slots_used, 0, "leaked cpu lease");
    assert_eq!(snapshot.io_slots_used, 0, "leaked io lease");
    assert_eq!(counts.completed, n);

    // FIFO admission, checked where it is deterministic: a single slot.
    let fifo_rig = build_rig(
        RigConfig::new("fifo", dir.path(), &repo)
            .backend(WorktreeKind::Plain)
            .cpu(1)
            .io(1),
        Arc::new(MockLlmClient::new()),
    );
    let ids: Vec<TaskId> = (0..16)
        .map(|_| {
            fifo_rig
                .scheduler
                .submit(spec(&repo, &["true"], 0))
                .expect("submit")
        })
        .collect();
    let order = completion_order(&fifo_rig.scheduler, &ids, Duration::from_secs(120)).await;
    fifo_rig.scheduler.shutdown().await;
    let fifo_ok = order == ids;

    let latencies = Stats::new(latencies);
    let mut out = String::new();
    out.push_str(
        "## 4. Resource limits (Monty: strict limits)

",
    );
    out.push_str(&format!(
        "{n} tasks submitted at once against {cpu} CPU and {io} I/O slots, sampled every \
         millisecond. Every limit held and no lease leaked.\n\n"
    ));
    out.push_str(&table(
        &["measurement", "value"],
        &[
            vec![
                "throughput".to_string(),
                format!("{:.1} tasks/s", n as f64 / wall.as_secs_f64()),
            ],
            vec![
                "task latency p50 / p95 / max".to_string(),
                format!(
                    "{:.2} / {:.2} / {:.2} ms",
                    ms(latencies.p50()),
                    ms(latencies.p95()),
                    ms(latencies.max())
                ),
            ],
            vec![
                "peak cpu used".to_string(),
                format!("{} / {}", peak.cpu, cpu),
            ],
            vec!["peak io used".to_string(), format!("{} / {}", peak.io, io)],
            vec![
                "peak llm streams used".to_string(),
                format!("{} / {}", peak.llm, snapshot.llm_streams_total),
            ],
            vec![
                "leases after completion".to_string(),
                format!(
                    "cpu {} io {}",
                    snapshot.cpu_slots_used, snapshot.io_slots_used
                ),
            ],
            vec![
                "admission order on one slot".to_string(),
                if fifo_ok {
                    "FIFO".to_string()
                } else {
                    "OUT OF ORDER".to_string()
                },
            ],
        ],
    ));
    out
}

/// Hocket specific: singleflight de-duplication and its isolation trade-off.
async fn scenario_dedup(quick: bool) -> String {
    let k = if quick { 4 } else { 8 };
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo-unused");

    // Same workspace, same command: one execution, k - 1 joins.
    let shared = dir.path().join("shared");
    std::fs::create_dir_all(&shared).expect("shared");
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let executor = GatedExecutor::new(
        Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
        gate,
    );
    let rig = build_rig(
        RigConfig::new("dedup-shared", dir.path(), &repo)
            .worktree(Arc::new(SharedWorktree::new(shared)))
            .executor(executor.clone())
            .cpu(k)
            .io(k),
        Arc::new(MockLlmClient::new()),
    );
    let submitted: Vec<(TaskId, Instant)> = (0..k)
        .map(|_| {
            (
                rig.scheduler
                    .submit(spec(&repo, &["echo shared"], 0))
                    .expect("submit"),
                Instant::now(),
            )
        })
        .collect();
    let deadline = Instant::now() + Duration::from_secs(60);
    while rig.scheduler.metrics().singleflight_hits() < (k - 1) as u64 {
        assert!(Instant::now() < deadline, "duplicates never joined");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let runs_while_joined = executor.runs();
    executor.release(1);
    wait_terminal(&rig.scheduler, submitted, Duration::from_secs(60)).await;
    let shared_runs = executor.runs();
    let shared_hits = rig.scheduler.metrics().singleflight_hits();
    rig.scheduler.shutdown().await;

    // Separate worktrees, same command: isolation wins, nothing is shared.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let executor = GatedExecutor::new(
        Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
        gate,
    );
    let rig = build_rig(
        RigConfig::new("dedup-isolated", dir.path(), &repo)
            .backend(WorktreeKind::Plain)
            .executor(executor.clone())
            .cpu(k)
            .io(k),
        Arc::new(MockLlmClient::new()),
    );
    let submitted: Vec<(TaskId, Instant)> = (0..k)
        .map(|_| {
            (
                rig.scheduler
                    .submit(spec(&repo, &["echo shared"], 0))
                    .expect("submit"),
                Instant::now(),
            )
        })
        .collect();
    let deadline = Instant::now() + Duration::from_secs(60);
    while executor.runs() < k {
        assert!(Instant::now() < deadline, "tasks never started");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    executor.release(k);
    wait_terminal(&rig.scheduler, submitted, Duration::from_secs(60)).await;
    let isolated_runs = executor.runs();
    let isolated_hits = rig.scheduler.metrics().singleflight_hits();
    rig.scheduler.shutdown().await;

    let mut out = String::new();
    out.push_str(
        "## 5. Singleflight de-duplication

",
    );
    out.push_str(&format!(
        "{k} tasks running the same command. Sharing a workspace collapses them into one \
         execution; separate worktrees keep them isolated, so nothing is shared.\n\n"
    ));
    out.push_str(&table(
        &[
            "layout",
            "executions",
            "joins",
            "hit ratio",
            "executions while joined",
        ],
        &[
            vec![
                "shared workspace".to_string(),
                shared_runs.to_string(),
                shared_hits.to_string(),
                format!("{:.0}%", 100.0 * shared_hits as f64 / k as f64),
                runs_while_joined.to_string(),
            ],
            vec![
                "separate worktrees".to_string(),
                isolated_runs.to_string(),
                isolated_hits.to_string(),
                format!("{:.0}%", 100.0 * isolated_hits as f64 / k as f64),
                isolated_runs.to_string(),
            ],
        ],
    ));
    out
}

/// Monty: thousands of workers at minimal cost.
async fn scenario_footprint(quick: bool) -> String {
    let m = if quick { 64 } else { 256 };
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = init_repo(dir.path());
    let llm = HoldLlm::new();
    let rig = build_rig(
        RigConfig::new("footprint", dir.path(), &repo)
            .backend(WorktreeKind::Plain)
            .cpu(2)
            .io(2)
            .llm_streams(m),
        llm.clone(),
    );

    let before = rss_bytes();
    for _ in 0..m {
        rig.scheduler.submit(spec(&repo, &[], 1)).expect("submit");
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    while rig.scheduler.store().counts().suspended < m {
        assert!(Instant::now() < deadline, "tasks never suspended");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = rss_bytes();
    let snapshot = rig.scheduler.ledger().snapshot();
    let counts = rig.scheduler.store().counts();
    rig.scheduler.shutdown().await;

    // Disk cost of one real worktree of the sample repository.
    let mut worktree_bytes = None;
    if git_available() {
        let backend =
            build_worktree_backend(WorktreeKind::Gix, &dir.path().join("size")).expect("backend");
        let path = backend.create(&repo, "HEAD", "size").expect("create");
        worktree_bytes = Some(dir_size(&path));
        backend.remove(&path).expect("remove");
    }

    let mut rows = vec![
        vec!["tasks suspended at once".to_string(), m.to_string()],
        vec![
            "cpu / io slots held while suspended".to_string(),
            format!("{} / {}", snapshot.cpu_slots_used, snapshot.io_slots_used),
        ],
        vec![
            "llm streams held".to_string(),
            format!(
                "{} / {}",
                snapshot.llm_streams_used, snapshot.llm_streams_total
            ),
        ],
        vec![
            "tasks per cpu slot".to_string(),
            format!("{:.0}", m as f64 / snapshot.cpu_slots_total.max(1) as f64),
        ],
    ];
    if let (Some(before), Some(after)) = (before, after) {
        let delta = after.saturating_sub(before);
        rows.push(vec![
            "resident memory, before / after".to_string(),
            format!(
                "{:.1} MiB / {:.1} MiB",
                before as f64 / 1048576.0,
                after as f64 / 1048576.0
            ),
        ]);
        rows.push(vec![
            "resident memory per suspended task".to_string(),
            format!("{:.1} KiB", delta as f64 / 1024.0 / m as f64),
        ]);
    } else {
        rows.push(vec![
            "resident memory".to_string(),
            "unavailable on this host".to_string(),
        ]);
    }
    if let Some(bytes) = worktree_bytes {
        rows.push(vec![
            "one gix worktree of the sample repo".to_string(),
            format!("{:.1} KiB on disk", bytes as f64 / 1024.0),
        ]);
    }
    assert_eq!(counts.suspended, m);
    assert_eq!(
        snapshot.cpu_slots_used, 0,
        "suspended tasks must not hold cpu"
    );

    let mut out = String::new();
    out.push_str(
        "## 6. Footprint (Monty: thousands of workers)

",
    );
    out.push_str(&format!(
        "{m} tasks all waiting on a model, on 2 CPU and 2 I/O slots. The whole point of the \
         kernel is that this costs slots only while a task is actually working.\n\n"
    ));
    out.push_str(&table(&["measurement", "value"], &rows));
    out
}

// ------------------------------------------------------------------ harness

struct Rig {
    scheduler: TaskScheduler,
    repo: PathBuf,
}

struct RigConfig<'a> {
    name: &'a str,
    root: &'a Path,
    repo: &'a Path,
    backend: WorktreeKind,
    worktree: Option<Arc<dyn WorktreeBackend>>,
    executor: Option<Arc<dyn CommandExecutor>>,
    cpu: usize,
    io: usize,
    llm_streams: usize,
}

impl<'a> RigConfig<'a> {
    fn new(name: &'a str, root: &'a Path, repo: &'a Path) -> Self {
        Self {
            name,
            root,
            repo,
            backend: WorktreeKind::Plain,
            worktree: None,
            executor: None,
            cpu: 4,
            io: 4,
            llm_streams: 2,
        }
    }

    fn backend(mut self, kind: WorktreeKind) -> Self {
        self.backend = kind;
        self
    }

    fn worktree(mut self, backend: Arc<dyn WorktreeBackend>) -> Self {
        self.worktree = Some(backend);
        self
    }

    fn executor(mut self, executor: Arc<dyn CommandExecutor>) -> Self {
        self.executor = Some(executor);
        self
    }

    fn cpu(mut self, slots: usize) -> Self {
        self.cpu = slots;
        self
    }

    fn io(mut self, slots: usize) -> Self {
        self.io = slots;
        self
    }

    fn llm_streams(mut self, streams: usize) -> Self {
        self.llm_streams = streams;
        self
    }
}

fn build_rig(config: RigConfig<'_>, llm: Arc<dyn LlmClient>) -> Rig {
    let worktrees_root = config.root.join(format!("{}-worktrees", config.name));
    let outputs_root = config.root.join(format!("{}-outputs", config.name));
    let worktree = match config.worktree {
        Some(backend) => backend,
        None => build_worktree_backend(config.backend, &worktrees_root).expect("backend"),
    };
    let executor: Arc<dyn CommandExecutor> = config.executor.unwrap_or_else(|| {
        Arc::new(TokioCommandExecutor::new(
            Arc::new(NoopBackend) as Arc<dyn IsolationBackend>
        ))
    });
    let scheduler = TaskScheduler::start(
        SchedulerConfig {
            cpu_slots: config.cpu,
            io_slots: config.io,
            llm_streams: HashMap::from([("mock".to_string(), config.llm_streams)]),
            worktrees_root,
            outputs_root,
            task_timeout: None,
            command_timeout: Duration::from_secs(30),
            llm_timeout: Duration::from_secs(30),
        },
        Backends {
            worktree,
            executor,
            llm,
            policy: Arc::new(AllowAllPolicy),
        },
    );
    Rig {
        scheduler,
        repo: config.repo.to_path_buf(),
    }
}

fn spec(repo: &Path, commands: &[&str], llm_wait_ms: u64) -> TaskSpec {
    TaskSpec {
        repo: repo.to_path_buf(),
        base_ref: "HEAD".to_string(),
        commands: commands
            .iter()
            .map(|command| (*command).to_string())
            .collect(),
        llm_provider: "mock".to_string(),
        llm_wait_ms,
        keep_worktree: false,
    }
}

/// Poll until every submitted task is terminal and return submit-to-terminal
/// latency per task. Fails loudly on a failed task or a timeout.
async fn wait_terminal(
    scheduler: &TaskScheduler,
    submitted: Vec<(TaskId, Instant)>,
    timeout: Duration,
) -> Vec<Duration> {
    let deadline = Instant::now() + timeout;
    let mut pending = submitted;
    let mut done = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let mut still = Vec::with_capacity(pending.len());
        for (id, t0) in pending {
            match scheduler.task(&id) {
                Some(task) if task.state.is_terminal() => {
                    assert_eq!(
                        task.state,
                        TaskState::Completed,
                        "task {id} failed: {:?}",
                        task.error
                    );
                    done.push(t0.elapsed());
                }
                _ => still.push((id, t0)),
            }
        }
        pending = still;
        if pending.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out with {} tasks pending",
            pending.len()
        );
        tokio::time::sleep(Duration::from_micros(200)).await;
    }
    done
}

/// Completion order of a set of tasks.
async fn completion_order(
    scheduler: &TaskScheduler,
    ids: &[TaskId],
    timeout: Duration,
) -> Vec<TaskId> {
    let deadline = Instant::now() + timeout;
    let mut pending: Vec<TaskId> = ids.to_vec();
    let mut order = Vec::with_capacity(ids.len());
    while !pending.is_empty() {
        let mut still = Vec::with_capacity(pending.len());
        for id in pending {
            let terminal = scheduler
                .task(&id)
                .map(|task| task.state.is_terminal())
                .unwrap_or(false);
            if terminal {
                order.push(id);
            } else {
                still.push(id);
            }
        }
        pending = still;
        if pending.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "timed out collecting order");
        tokio::time::sleep(Duration::from_micros(200)).await;
    }
    order
}

/// One batch of tasks that all wait the same amount of time, either suspended
/// on a model or pinned to a slot by a sleeping command.
struct WaitBatch<'a> {
    root: &'a Path,
    repo: &'a Path,
    name: String,
    tasks: usize,
    slots: usize,
    llm_streams: usize,
    wait_ms: u64,
    suspend: bool,
}

impl WaitBatch<'_> {
    /// Wall clock for the whole batch, plus the peaks sampled while it ran.
    async fn run(self) -> (Duration, Peak) {
        let rig = build_rig(
            RigConfig::new(&self.name, self.root, self.repo)
                .backend(WorktreeKind::Plain)
                .cpu(self.slots)
                .io(self.slots)
                .llm_streams(self.llm_streams),
            Arc::new(MockLlmClient::new()),
        );
        let sampler = Sampler::spawn(&rig.scheduler, Duration::from_millis(1));
        let started = Instant::now();
        let mut submitted = Vec::with_capacity(self.tasks);
        for _ in 0..self.tasks {
            let task = if self.suspend {
                spec(self.repo, &[], self.wait_ms)
            } else {
                let wait = self.wait_ms;
                let sleep = format!("sleep {}.{:03}", wait / 1000, wait % 1000);
                spec(self.repo, &[sleep.as_str()], 0)
            };
            submitted.push((rig.scheduler.submit(task).expect("submit"), Instant::now()));
        }
        wait_terminal(&rig.scheduler, submitted, Duration::from_secs(180)).await;
        let wall = started.elapsed();
        let peak = sampler.stop();
        rig.scheduler.shutdown().await;
        (wall, peak)
    }
}

struct Peak {
    cpu: usize,
    io: usize,
    llm: usize,
    suspended: usize,
}

struct Sampler {
    stop: Arc<AtomicBool>,
    cpu: Arc<AtomicUsize>,
    io: Arc<AtomicUsize>,
    llm: Arc<AtomicUsize>,
    suspended: Arc<AtomicUsize>,
    handle: tokio::task::JoinHandle<()>,
}

impl Sampler {
    fn spawn(scheduler: &TaskScheduler, interval: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let cpu = Arc::new(AtomicUsize::new(0));
        let io = Arc::new(AtomicUsize::new(0));
        let llm = Arc::new(AtomicUsize::new(0));
        let suspended = Arc::new(AtomicUsize::new(0));

        let handle = {
            let scheduler = scheduler.clone();
            let stop = stop.clone();
            let cpu = cpu.clone();
            let io = io.clone();
            let llm = llm.clone();
            let suspended = suspended.clone();
            tokio::spawn(async move {
                while !stop.load(Ordering::Relaxed) {
                    let snapshot = scheduler.ledger().snapshot();
                    cpu.fetch_max(snapshot.cpu_slots_used, Ordering::Relaxed);
                    io.fetch_max(snapshot.io_slots_used, Ordering::Relaxed);
                    llm.fetch_max(snapshot.llm_streams_used, Ordering::Relaxed);
                    suspended.fetch_max(scheduler.store().counts().suspended, Ordering::Relaxed);
                    tokio::time::sleep(interval).await;
                }
            })
        };

        Self {
            stop,
            cpu,
            io,
            llm,
            suspended,
            handle,
        }
    }

    fn stop(self) -> Peak {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.abort();
        Peak {
            cpu: self.cpu.load(Ordering::Relaxed),
            io: self.io.load(Ordering::Relaxed),
            llm: self.llm.load(Ordering::Relaxed),
            suspended: self.suspended.load(Ordering::Relaxed),
        }
    }
}

/// Counts real executions and blocks each one until a permit is released, so a
/// de-duplication measurement is deterministic.
struct GatedExecutor {
    inner: Arc<dyn CommandExecutor>,
    runs: Arc<AtomicUsize>,
    gate: Arc<tokio::sync::Semaphore>,
}

impl GatedExecutor {
    fn new(inner: Arc<dyn CommandExecutor>, gate: Arc<tokio::sync::Semaphore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            runs: Arc::new(AtomicUsize::new(0)),
            gate,
        })
    }

    fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }

    fn release(&self, count: usize) {
        self.gate.add_permits(count);
    }
}

#[async_trait]
impl CommandExecutor for GatedExecutor {
    async fn run(
        &self,
        worktree: &Path,
        command: &str,
        output_dir: &Path,
        timeout: Duration,
    ) -> Result<CommandResult> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let permit = self.gate.acquire().await.expect("gate");
        permit.forget();
        self.inner.run(worktree, command, output_dir, timeout).await
    }
}

/// A client whose call never returns, so tasks stay suspended.
struct HoldLlm {
    gate: Arc<tokio::sync::Semaphore>,
}

impl HoldLlm {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            gate: Arc::new(tokio::sync::Semaphore::new(0)),
        })
    }
}

#[async_trait]
impl LlmClient for HoldLlm {
    async fn complete(&self, _provider: &str, _prompt: &str) -> Result<String> {
        let permit = self.gate.acquire().await.expect("gate");
        permit.forget();
        Ok("held".to_string())
    }
}

/// Hands every task the same workspace path and never removes it.
struct SharedWorktree {
    path: PathBuf,
}

impl SharedWorktree {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl WorktreeBackend for SharedWorktree {
    fn create(&self, _repo: &Path, _base_ref: &str, _task_id: &str) -> Result<PathBuf> {
        Ok(self.path.clone())
    }

    fn remove(&self, _path: &Path) -> Result<()> {
        Ok(())
    }
}

// ------------------------------------------------------------------- output

#[derive(Debug, Clone)]
struct Stats {
    samples: Vec<Duration>,
}

impl Stats {
    fn new(mut samples: Vec<Duration>) -> Self {
        samples.sort_unstable();
        Self { samples }
    }

    fn percentile(&self, p: f64) -> Duration {
        if self.samples.is_empty() {
            return Duration::ZERO;
        }
        let last = self.samples.len() - 1;
        let index = (last as f64 * p).round() as usize;
        self.samples[index.min(last)]
    }

    fn p50(&self) -> Duration {
        self.percentile(0.5)
    }

    fn p95(&self) -> Duration {
        self.percentile(0.95)
    }

    fn max(&self) -> Duration {
        self.samples.last().copied().unwrap_or_default()
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn us(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000_000.0
}

fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    out.push_str(&format!("| {} |\n", headers.join(" | ")));
    out.push_str(&format!(
        "| {} |\n",
        headers
            .iter()
            .map(|_| "---".to_string())
            .collect::<Vec<_>>()
            .join(" | ")
    ));
    for row in rows {
        out.push_str(&format!("| {} |\n", row.join(" | ")));
    }
    out
}

// ------------------------------------------------------------------- system

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn git_version() -> Option<String> {
    let output = Command::new("git").arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A repository with a single small commit.
fn init_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).expect("repo dir");
    git(&repo, &["init", "--quiet", "--initial-branch=main"]);
    git(&repo, &["config", "user.email", "bench@hocket.invalid"]);
    git(&repo, &["config", "user.name", "Hocket Bench"]);
    std::fs::write(repo.join("README.md"), "hocket\n").expect("write README");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "init"]);
    std::fs::canonicalize(repo).expect("canonical repo")
}

/// Resident set size of this process, if the host can report it.
fn rss_bytes() -> Option<u64> {
    let pid = std::process::id().to_string();
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let kib: u64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()?;
    Some(kib * 1024)
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                stack.push(entry.path());
            } else {
                total += metadata.len();
            }
        }
    }
    total
}

// --------------------------------------------------------------- comparison

/// One row of a published latency table.
struct PublishedRow {
    tech: &'static str,
    new_sandbox: &'static str,
    agent_run: &'static str,
    combined: &'static str,
    how: &'static str,
}

/// The latency table from Monty's own comparison page.
const MONTY_LATENCY: [PublishedRow; 7] = [
    PublishedRow {
        tech: "OSS Monty, pool already open",
        new_sandbox: "0.8 ms",
        agent_run: "0.4 ms",
        combined: "1.2 ms",
        how: "median of 20 checkouts after 1 s idle, 2026-09-24",
    },
    PublishedRow {
        tech: "OSS Monty, new pool",
        new_sandbox: "5 ms",
        agent_run: "0.4 ms",
        combined: "5 ms",
        how: "median of 7 pool creations",
    },
    PublishedRow {
        tech: "Agent Sandboxes (Logfire), pre-warmed pool",
        new_sandbox: "24 ms",
        agent_run: "125 ms",
        combined: "150 ms",
        how: "medians of 15 sessions from GCP us-east4-a, 2026-11-25",
    },
    PublishedRow {
        tech: "WASI / wasmtime, precompiled CPython",
        new_sandbox: "16 ms",
        agent_run: "180 ms",
        combined: "200 ms",
        how: "python.wasm precompiled to .cwasm, in-process",
    },
    PublishedRow {
        tech: "Docker, running container, docker exec",
        new_sandbox: "195 ms",
        agent_run: "700 ms",
        combined: "900 ms",
        how: "Docker Desktop 29.6.2, python:3.14-alpine",
    },
    PublishedRow {
        tech: "Sandboxing service, existing Daytona sandbox",
        new_sandbox: "1500 ms",
        agent_run: "400 ms",
        combined: "1900 ms",
        how: "daytona 0.207.0, EU region, called from London",
    },
    PublishedRow {
        tech: "Pyodide, running Deno sandbox",
        new_sandbox: "2700 ms",
        agent_run: "35 ms",
        combined: "2700 ms",
        how: "mcp-run-python 0.0.22, Deno 2.5.5, Pyodide 0.28.2",
    },
];

/// Hosted sandbox cold starts, measured by a competing vendor.
const HOSTED_COLD_START: [(&str, &str); 4] = [
    ("E2B", "264 ms"),
    ("Daytona v0", "819 ms"),
    ("Modal", "929 ms"),
    ("Lizard, the measuring vendor", "228 ms"),
];

/// What each option isolates, exposes, can pause and costs while waiting.
const TRADE_OFFS: [(&str, &str, &str, &str, &str); 7] = [
    (
        "OSS Monty",
        "interpreter sandbox in a worker subprocess",
        "no filesystem, network or environment unless passed in",
        "interpreter dump, kilobytes",
        "about 2 MB per worker, hundreds per host",
    ),
    (
        "Agent Sandboxes (Logfire)",
        "the same interpreter sandbox, hosted",
        "hosted volumes, no host access",
        "interpreter dump, kilobytes",
        "20 MiB memory cap per session",
    ),
    (
        "Docker",
        "kernel namespaces and cgroups, escapes exist",
        "bind mounts, volumes, network policies",
        "CRIU, experimental",
        "one container per sandbox",
    ),
    (
        "WASI / wasmtime",
        "WebAssembly sandbox plus WASI capabilities",
        "preopened directories only",
        "none",
        "one module instance per command",
    ),
    (
        "Pyodide",
        "browser WASM, not built for server isolation",
        "virtual filesystem",
        "none",
        "one JavaScript runtime process",
    ),
    (
        "Sandboxing service (Daytona, E2B, Modal)",
        "container or microVM run by the provider",
        "upload and download over the API",
        "microVM memory image, hundreds of MB and ms",
        "provider fleet, billed per execution or compute",
    ),
    (
        "YOLO Python",
        "none",
        "full host filesystem, network and environment",
        "none",
        "one process",
    ),
];

struct ContainerRuntime {
    bin: String,
    version: String,
    image: String,
}

struct ContainerMeasurements {
    runtime: ContainerRuntime,
    run: Option<Stats>,
    ten_exec: Option<Stats>,
}

const CONTAINER_IMAGES: [&str; 5] = [
    "docker.io/library/alpine:latest",
    "alpine:latest",
    "busybox:latest",
    "docker.io/library/nginx:alpine",
    "docker.io/library/ubuntu:22.04",
];

/// Hocket against the other ways of running agent code.
async fn scenario_compare(quick: bool) -> String {
    let n = if quick { 8 } else { 16 };
    let container_n = if quick { 5 } else { 10 };
    let rounds = if quick { 2 } else { 3 };
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = init_repo(dir.path());

    let plain_new =
        hocket_new_task(dir.path(), &repo, "cmp-new-plain", WorktreeKind::Plain, n).await;
    let gix_new = if git_available() {
        Some(hocket_new_task(dir.path(), &repo, "cmp-new-gix", WorktreeKind::Gix, n).await)
    } else {
        None
    };
    let plain_ten = hocket_ten_commands(
        dir.path(),
        &repo,
        "cmp-ten-plain",
        WorktreeKind::Plain,
        rounds,
    )
    .await;
    let gix_ten = if git_available() {
        Some(hocket_ten_commands(dir.path(), &repo, "cmp-ten-gix", WorktreeKind::Gix, rounds).await)
    } else {
        None
    };
    let cycle = suspend_cycle(if quick { 200 } else { 2000 }).await;
    let waiting = if quick { 64 } else { 256 };
    let density = hocket_density(dir.path(), &repo, waiting).await;
    assert_eq!(density.suspended, waiting, "every task must be parked");
    let python = python_subprocess_latency(n).await;
    let container = container_measurements(container_n, rounds).await;
    let tools = bench_tools();
    let mut measured: Vec<Measured> = Vec::new();
    let mut unavailable: Vec<String> = Vec::new();
    let monty_idle = if quick { 2 } else { 3 };
    let monty_pool = if quick { 3 } else { 5 };
    let wasi_n = if quick { 5 } else { 10 };
    let pyodide_n = if quick { 3 } else { 6 };
    match monty_measurements(&tools, n, monty_idle, monty_pool, rounds).await {
        Ok(rows) => measured.extend(rows),
        Err(reason) => unavailable.push(format!("OSS Monty ({reason})")),
    }
    match wasi_measurements(&tools, wasi_n, rounds).await {
        Ok(row) => measured.push(row),
        Err(reason) => unavailable.push(format!("WASI / wasmtime ({reason})")),
    }
    match pyodide_measurements(&tools, pyodide_n, rounds).await {
        Ok(row) => measured.push(row),
        Err(reason) => unavailable.push(format!("Pyodide ({reason})")),
    }

    let waiting_cell = match density.rss_per_task_kib {
        Some(rss) if rss >= 0.5 => format!("{rss:.1} KiB RSS, 1 worktree dir"),
        Some(_) => "1 worktree dir, RSS in noise".to_string(),
        None => "1 worktree dir".to_string(),
    };
    let cycle_cell = format!("{:.1} us", us(cycle.p50()));

    // (new-workspace p50 in ms, cells): the table is ordered by that latency,
    // so every cell carries its own value instead of pointing at a neighbour.
    let mut rows: Vec<(f64, Vec<String>)> = vec![(
        ms(plain_new.p50()),
        vec![
            "Hocket, plain workspace".to_string(),
            format!("{:.1} ms", ms(plain_new.p50())),
            format!("{:.0} ms", ms(plain_ten.p50())),
            cycle_cell.clone(),
            waiting_cell.clone(),
        ],
    )];
    if let Some(gix_new) = gix_new {
        rows.push((
            ms(gix_new.p50()),
            vec![
                "Hocket, gix worktree".to_string(),
                format!("{:.1} ms", ms(gix_new.p50())),
                gix_ten.map_or_else(
                    || "skipped".to_string(),
                    |ten| format!("{:.0} ms", ms(ten.p50())),
                ),
                cycle_cell.clone(),
                waiting_cell.clone(),
            ],
        ));
    }
    if let Some(python) = &python {
        rows.push((
            ms(python.p50()),
            vec![
                "python3 subprocess, no isolation".to_string(),
                format!("{:.1} ms", ms(python.p50())),
                format!("{:.0} ms (10 x p50)", ms(python.p50()) * 10.0),
                "n/a".to_string(),
                "1 process".to_string(),
            ],
        ));
    }
    if let Some(container) = &container {
        let image = container
            .runtime
            .image
            .strip_prefix("docker.io/library/")
            .unwrap_or(container.runtime.image.as_str());
        rows.push((
            container
                .run
                .as_ref()
                .map_or(f64::INFINITY, |run| ms(run.p50())),
            vec![
                format!(
                    "{} {} ({image})",
                    container.runtime.bin, container.runtime.version
                ),
                container.run.as_ref().map_or_else(
                    || "not measured".to_string(),
                    |run| format!("{:.0} ms", ms(run.p50())),
                ),
                container.ten_exec.as_ref().map_or_else(
                    || "not measured".to_string(),
                    |ten| format!("{:.0} ms", ms(ten.p50())),
                ),
                "not measured".to_string(),
                "1 container per sandbox".to_string(),
            ],
        ));
    }

    let mut how_lines: Vec<(String, String)> = Vec::new();
    for row in &measured {
        let mut cells = vec![row.label.clone()];
        cells.extend(row.cells.iter().cloned());
        rows.push((row.sort_ms, cells));
        match how_lines.iter_mut().find(|(_, how)| *how == row.how) {
            Some((labels, _)) => {
                let short = row
                    .label
                    .split_once(", ")
                    .map_or(row.label.as_str(), |(_, rest)| rest);
                labels.push_str("; ");
                labels.push_str(short);
            }
            None => how_lines.push((row.label.clone(), row.how.clone())),
        }
    }
    rows.sort_by(|left, right| left.0.total_cmp(&right.0));
    let rows: Vec<Vec<String>> = rows.into_iter().map(|(_, cells)| cells).collect();

    let mut out = String::new();
    out.push_str("## 7. Comparison with other ways of running agent code\n\n");
    out.push_str(
        "Hocket is a task kernel, not a code sandbox: it runs commands with the privileges of \
         the daemon user on the host filesystem. These rows compare start latency, agent-run \
         latency, suspend cost and density, not containment. The first table is measured on this \
         host; the next two are published by others, on other hardware, with their own \
         definitions.\n\n",
    );
    out.push_str("### Measured on this host\n\n");
    out.push_str(&table(
        &[
            "option",
            "new workspace",
            "ten commands",
            "suspend + resume",
            "per waiting worker",
        ],
        &rows,
    ));
    out.push_str(&format!(
        "\nHocket new workspace is one task with a single trivial command, submitted one at a \
         time ({n} times). Ten commands is one task that keeps its workspace, median of {rounds} \
         runs. Suspend plus resume is one cycle on the ledger primitives. Per waiting worker is \
         {waiting} tasks parked on a model: each keeps one worktree directory on disk plus a \
         small in-process record, and the resident figure is a process delta, so a warm process \
         that reuses freed memory reads close to zero.\n\n"
    ));

    out.push_str(
        "Rows are ordered by new-workspace latency, cheapest first. The competitor rows follow Monty's definitions, so they can be read against the \
         published table below: new workspace is one fresh sandbox plus one trivial command, and \
         ten commands is ten commands against a sandbox that already exists. Hocket's own ten \
         commands includes creating its workspace, so it is not the same shape. Their resident \
         figures are whole-process RSS, shared pages included, which is not comparable with \
         Hocket's process delta.\n\n",
    );
    if !how_lines.is_empty() {
        out.push_str("How the competitor rows were measured:\n\n");
        for (label, how) in &how_lines {
            out.push_str(&format!("- **{label}**: {how}\n"));
        }
        out.push('\n');
    }
    if !unavailable.is_empty() {
        out.push_str(&format!(
            "Not measured on this host: {}. Run scripts/bench-tools.sh to install them.\n\n",
            unavailable.join(", ")
        ));
    }
    out.push_str("### Published by Pydantic Monty\n\n");
    out.push_str(
        "Monty's own comparison page, measured 2026-09-03 on an Apple M3 Max unless a row says \
         otherwise. New sandbox is the time from the request to the result of 1 + 1; agent run is \
         ten commands against a sandbox that already exists. Options without a persistent \
         interpreter replay commands 1 to n, so they pay an interpreter start per command.\n\n",
    );
    let published: Vec<Vec<String>> = MONTY_LATENCY
        .iter()
        .map(|row| {
            vec![
                row.tech.to_string(),
                row.new_sandbox.to_string(),
                row.agent_run.to_string(),
                row.combined.to_string(),
                row.how.to_string(),
            ]
        })
        .collect();
    out.push_str(&table(
        &[
            "option",
            "new sandbox",
            "agent run",
            "combined",
            "how it was measured",
        ],
        &published,
    ));

    out.push_str(
        "\nOSS Monty, WASI / wasmtime and Pyodide are measured on this host as well. The numbers \
         differ because the versions, the harness and the hardware differ.\n",
    );
    out.push_str("\n### Published hosted sandbox cold starts\n\n");
    out.push_str(
        "Median time from the create call to the first command result, 1,200 starts per \
         provider, measured and published by Lizard, a competing sandbox vendor, with the raw \
         CSV. Daytona advertises sub-90 ms creation; Monty's own measurement from London did not \
         reproduce it.\n\n",
    );
    let hosted: Vec<Vec<String>> = HOSTED_COLD_START
        .iter()
        .map(|(name, value)| vec![(*name).to_string(), (*value).to_string()])
        .collect();
    out.push_str(&table(
        &["provider", "median create to first command"],
        &hosted,
    ));

    out.push_str("\n### What each option isolates and what it costs\n\n");
    let mut trade: Vec<Vec<String>> = TRADE_OFFS
        .iter()
        .map(|(tech, isolation, surface, pause, cost)| {
            vec![
                (*tech).to_string(),
                (*isolation).to_string(),
                (*surface).to_string(),
                (*pause).to_string(),
                (*cost).to_string(),
            ]
        })
        .collect();
    trade.push(vec![
        "Hocket".to_string(),
        "none by default, cgroup skeleton only".to_string(),
        "full host filesystem and network".to_string(),
        "none: leases are dropped, the worktree stays on disk".to_string(),
        "one worktree directory and a few KiB of process state".to_string(),
    ]);
    out.push_str(&table(
        &[
            "option",
            "isolation boundary",
            "filesystem and network",
            "pause and resume",
            "cost of a waiting worker",
        ],
        &trade,
    ));

    out.push_str("\n### Sources\n\n");
    out.push_str(
        "- Pydantic Monty, Comparison to Alternatives: \
         https://github.com/pydantic/monty/blob/main/docs/alternatives.md \
         (the vendor's own numbers and methodology)\n\
         - Lizard, Sandbox Cold Start Benchmark: \
         https://lizard.build/blog/e2b-vs-daytona-vs-modal \
         (measured by a competing vendor, raw CSV published)\n\
         - Agentic AI Wiki, E2B vs Daytona vs Modal vs Northflank: \
         https://menuagentic.com/blogs/e2b-vs-daytona-vs-modal-vs-northflank-sandboxes \
         (burst creation of 0.67 s to 5.06 s, and what the meter does while nothing executes)\n\
         - All accessed 2026-12-25.\n",
    );
    out
}

/// End-to-end latency of one task with a single trivial command.
async fn hocket_new_task(
    root: &Path,
    repo: &Path,
    name: &str,
    kind: WorktreeKind,
    n: usize,
) -> Stats {
    let rig = build_rig(
        RigConfig::new(name, root, repo).backend(kind).cpu(1).io(1),
        Arc::new(MockLlmClient::new()),
    );
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let t = Instant::now();
        let id = rig
            .scheduler
            .submit(spec(repo, &["true"], 0))
            .expect("submit");
        samples.extend(wait_terminal(&rig.scheduler, vec![(id, t)], Duration::from_secs(60)).await);
    }
    rig.scheduler.shutdown().await;
    Stats::new(samples)
}

/// Wall clock of ten trivial commands in one task, one run per sample.
async fn hocket_ten_commands(
    root: &Path,
    repo: &Path,
    name: &str,
    kind: WorktreeKind,
    rounds: usize,
) -> Stats {
    let rig = build_rig(
        RigConfig::new(name, root, repo).backend(kind).cpu(1).io(1),
        Arc::new(MockLlmClient::new()),
    );
    let mut samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let t = Instant::now();
        let id = rig
            .scheduler
            .submit(spec(repo, &["true"; 10], 0))
            .expect("submit");
        wait_terminal(&rig.scheduler, vec![(id, t)], Duration::from_secs(120)).await;
        samples.push(t.elapsed());
    }
    rig.scheduler.shutdown().await;
    Stats::new(samples)
}

/// One suspend plus resume cycle on the ledger primitives.
async fn suspend_cycle(iterations: usize) -> Stats {
    let ledger = ResourceLedger::new(
        LedgerConfig {
            cpu_slots_total: 1,
            io_slots_total: 1,
            llm_streams: HashMap::from([("mock".to_string(), 1usize)]),
        },
        Metrics::new(),
    );
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t = Instant::now();
        let (cpu, io) = ledger.acquire_compute().await;
        drop((cpu, io));
        let stream = ledger.acquire_llm("mock").await.expect("stream");
        drop(stream);
        let reacquired = ledger.acquire_compute().await;
        drop(reacquired);
        samples.push(t.elapsed());
    }
    Stats::new(samples)
}

/// What one task parked on a model costs.
struct Density {
    suspended: usize,
    rss_per_task_kib: Option<f64>,
}

/// Tasks parked on a model, and the resident memory each one costs.
async fn hocket_density(root: &Path, repo: &Path, tasks: usize) -> Density {
    let rig = build_rig(
        RigConfig::new("cmp-density", root, repo)
            .backend(WorktreeKind::Plain)
            .cpu(2)
            .io(2)
            .llm_streams(tasks),
        HoldLlm::new(),
    );
    let before = rss_bytes();
    for _ in 0..tasks {
        rig.scheduler.submit(spec(repo, &[], 1)).expect("submit");
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    while rig.scheduler.store().counts().suspended < tasks {
        assert!(Instant::now() < deadline, "tasks never suspended");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = rss_bytes();
    let suspended = rig.scheduler.store().counts().suspended;
    rig.scheduler.shutdown().await;

    let rss_per_task_kib = match (before, after) {
        (Some(before), Some(after)) => {
            Some(after.saturating_sub(before) as f64 / 1024.0 / tasks as f64)
        }
        _ => None,
    };
    Density {
        suspended,
        rss_per_task_kib,
    }
}
/// One competitor toolchain, measured on this host.
struct Measured {
    label: String,
    cells: Vec<String>,
    how: String,
    sort_ms: f64,
}

/// Where the optional toolchains and their drivers live.
struct BenchTools {
    tools: PathBuf,
    scripts: PathBuf,
}

fn bench_tools() -> BenchTools {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tools = match std::env::var("HOCKET_BENCH_TOOLS") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => {
            let local = PathBuf::from("target/bench-tools");
            if local.join("venv/bin/python").exists() {
                local
            } else {
                let from_manifest = manifest.join("../../target/bench-tools");
                if from_manifest.join("venv/bin/python").exists() {
                    from_manifest
                } else {
                    local
                }
            }
        }
    };
    let scripts = match std::env::var("HOCKET_BENCH_SCRIPTS") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => {
            let from_manifest = manifest.join("../../scripts/bench");
            if from_manifest.join("monty_latency.py").exists() {
                from_manifest
            } else {
                PathBuf::from("scripts/bench")
            }
        }
    };
    BenchTools { tools, scripts }
}

/// The key=value lines a driver prints.
fn driver_fields(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
        .collect()
}

/// Comma separated milliseconds, in the suite's own statistics.
fn field_samples(fields: &HashMap<String, String>, key: &str) -> Option<Stats> {
    let raw = fields.get(key)?;
    let samples: Vec<Duration> = raw
        .split(',')
        .filter_map(|part| part.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| Duration::from_secs_f64(value / 1000.0))
        .collect();
    if samples.is_empty() {
        None
    } else {
        Some(Stats::new(samples))
    }
}

/// A median in the units the table uses; small numbers keep their decimals.
fn ms_cell(stats: Option<&Stats>) -> String {
    match stats {
        Some(stats) => {
            let value = ms(stats.p50());
            if value < 1.0 {
                format!("{value:.2} ms")
            } else if value < 100.0 {
                format!("{value:.1} ms")
            } else {
                format!("{value:.0} ms")
            }
        }
        None => "not measured".to_string(),
    }
}

/// Run one driver; the error carries why the row cannot be shown.
async fn run_driver(
    program: &str,
    args: &[String],
    timeout: Duration,
) -> std::result::Result<HashMap<String, String>, String> {
    let output = tokio::time::timeout(
        timeout,
        tokio::process::Command::new(program).args(args).output(),
    )
    .await
    .map_err(|_| "the driver timed out".to_string())?
    .map_err(|error| format!("{program} could not be started: {error}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let fields = driver_fields(&text);
    if fields.get("status").map(String::as_str) != Some("ok") {
        return Err(fields
            .get("reason")
            .cloned()
            .unwrap_or_else(|| "the driver reported no measurement".to_string()));
    }
    Ok(fields)
}

/// OSS Monty: a pool that is idle, a pool that is busy, and a pool that is new.
async fn monty_measurements(
    tools: &BenchTools,
    samples: usize,
    idle: usize,
    pool: usize,
    rounds: usize,
) -> std::result::Result<Vec<Measured>, String> {
    let program = tools
        .tools
        .join("venv/bin/python")
        .to_string_lossy()
        .to_string();
    let args = vec![
        tools
            .scripts
            .join("monty_latency.py")
            .to_string_lossy()
            .to_string(),
        "--samples".to_string(),
        samples.to_string(),
        "--idle-samples".to_string(),
        idle.to_string(),
        "--pool-samples".to_string(),
        pool.to_string(),
        "--rounds".to_string(),
        rounds.to_string(),
    ];
    let fields = run_driver(&program, &args, Duration::from_secs(300)).await?;
    let version = fields
        .get("version")
        .cloned()
        .unwrap_or_else(|| "unknown version".to_string());
    let agent_run = field_samples(&fields, "agent_run_samples_ms");
    let suspend = field_samples(&fields, "suspend_samples_ms");
    let waiting = fields
        .get("waiting_detail")
        .cloned()
        .unwrap_or_else(|| "not measured".to_string());
    let how = format!(
        "pool.checkout() plus feed_run('1 + 1'), and the idle row sleeps one second before \
         each checkout while the new pool row creates Monty() first; ten commands is ten \
         feed_run calls on one session; suspend plus resume is session.dump() plus \
         load_session() on a fresh session ({})",
        fields.get("suspend_detail").cloned().unwrap_or_default()
    );

    let mut rows = Vec::new();
    for (label, key) in [
        (
            format!("OSS Monty {version}, pool idle 1 s"),
            "idle_sandbox_samples_ms",
        ),
        (
            format!("OSS Monty {version}, pool open, back to back"),
            "new_sandbox_samples_ms",
        ),
        (
            format!("OSS Monty {version}, new pool"),
            "new_pool_samples_ms",
        ),
    ] {
        let Some(new_sandbox) = field_samples(&fields, key) else {
            continue;
        };
        rows.push(Measured {
            sort_ms: ms(new_sandbox.p50()),
            label,
            cells: vec![
                ms_cell(Some(&new_sandbox)),
                ms_cell(agent_run.as_ref()),
                ms_cell(suspend.as_ref()),
                waiting.clone(),
            ],
            how: how.clone(),
        });
    }
    if rows.is_empty() {
        return Err("the driver reported no samples".to_string());
    }
    Ok(rows)
}

/// CPython on WASI, one instance per command.
async fn wasi_measurements(
    tools: &BenchTools,
    samples: usize,
    rounds: usize,
) -> std::result::Result<Measured, String> {
    let program = tools
        .tools
        .join("venv/bin/python")
        .to_string_lossy()
        .to_string();
    let args = vec![
        tools
            .scripts
            .join("wasi_latency.py")
            .to_string_lossy()
            .to_string(),
        "--wasm".to_string(),
        tools
            .tools
            .join("cpython-wasi/python.wasm")
            .to_string_lossy()
            .to_string(),
        "--samples".to_string(),
        samples.to_string(),
        "--rounds".to_string(),
        rounds.to_string(),
    ];
    let fields = run_driver(&program, &args, Duration::from_secs(600)).await?;
    let new_sandbox = field_samples(&fields, "new_sandbox_samples_ms")
        .ok_or_else(|| "the driver reported no samples".to_string())?;
    let agent_run = field_samples(&fields, "agent_run_samples_ms");
    Ok(Measured {
        sort_ms: ms(new_sandbox.p50()),
        label: format!(
            "WASI, {}",
            fields.get("version").cloned().unwrap_or_default()
        ),
        cells: vec![
            ms_cell(Some(&new_sandbox)),
            ms_cell(agent_run.as_ref()),
            "n/a".to_string(),
            fields
                .get("waiting_detail")
                .cloned()
                .unwrap_or_else(|| "not measured".to_string()),
        ],
        how: format!(
            "python.wasm precompiled to .cwasm, then one instance per command: {}",
            fields.get("phases_detail").cloned().unwrap_or_default()
        ),
    })
}

/// Pyodide on Node: a child process per new sandbox, evaluations in one process.
async fn pyodide_measurements(
    tools: &BenchTools,
    samples: usize,
    rounds: usize,
) -> std::result::Result<Measured, String> {
    let program = std::env::var("HOCKET_BENCH_NODE").unwrap_or_else(|_| "node".to_string());
    let args = vec![
        tools
            .scripts
            .join("pyodide_latency.mjs")
            .to_string_lossy()
            .to_string(),
        "--pyodide".to_string(),
        tools
            .tools
            .join("pyodide/node_modules/pyodide")
            .to_string_lossy()
            .to_string(),
        "--samples".to_string(),
        samples.to_string(),
        "--rounds".to_string(),
        rounds.to_string(),
    ];
    let fields = run_driver(&program, &args, Duration::from_secs(600)).await?;
    let new_sandbox = field_samples(&fields, "new_sandbox_samples_ms")
        .ok_or_else(|| "the driver reported no samples".to_string())?;
    let agent_run = field_samples(&fields, "agent_run_samples_ms");
    Ok(Measured {
        sort_ms: ms(new_sandbox.p50()),
        label: fields
            .get("version")
            .cloned()
            .unwrap_or_else(|| "Pyodide".to_string()),
        cells: vec![
            ms_cell(Some(&new_sandbox)),
            ms_cell(agent_run.as_ref()),
            "n/a".to_string(),
            fields
                .get("waiting_detail")
                .cloned()
                .unwrap_or_else(|| "not measured".to_string()),
        ],
        how: format!(
            "one child process per new sandbox, timed from spawn to exit, which loads Pyodide \
             and evaluates 1 + 1; ten commands is ten evaluations with {}",
            fields.get("globals_detail").cloned().unwrap_or_default()
        ),
    })
}

/// A no-isolation baseline: one interpreter start per command.
async fn python_subprocess_latency(n: usize) -> Option<Stats> {
    let mut samples = Vec::with_capacity(n + 1);
    for _ in 0..=n {
        let t = Instant::now();
        let output = tokio::time::timeout(
            Duration::from_secs(60),
            tokio::process::Command::new("python3")
                .args(["-c", "print(1 + 1)"])
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !output.status.success() {
            return None;
        }
        samples.push(t.elapsed());
    }
    // The first run pays for whatever the host has not cached yet.
    samples.remove(0);
    Some(Stats::new(samples))
}

/// A container runtime with a usable local image, when this host has one.
async fn detect_container_runtime() -> Option<ContainerRuntime> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(image) = std::env::var("HOCKET_BENCH_IMAGE") {
        candidates.push(image);
    }
    candidates.extend(CONTAINER_IMAGES.iter().map(|image| (*image).to_string()));

    for bin in ["podman", "docker"] {
        let Ok(version) = tokio::process::Command::new(bin)
            .args(["version", "--format", "{{.Server.Version}}"])
            .output()
            .await
        else {
            continue;
        };
        if !version.status.success() {
            continue;
        }
        let version = String::from_utf8_lossy(&version.stdout).trim().to_string();
        if version.is_empty() {
            continue;
        }
        for image in &candidates {
            let Ok(exists) = tokio::process::Command::new(bin)
                .args(["image", "inspect", image])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .await
            else {
                continue;
            };
            if exists.status.success() {
                return Some(ContainerRuntime {
                    bin: bin.to_string(),
                    version,
                    image: image.clone(),
                });
            }
        }
    }
    None
}

/// Create, start and run a trivial command in a throwaway container.
async fn container_run_latency(runtime: &ContainerRuntime, n: usize) -> Option<Stats> {
    let mut samples = Vec::with_capacity(n + 1);
    for _ in 0..=n {
        let t = Instant::now();
        let output = tokio::time::timeout(
            Duration::from_secs(120),
            tokio::process::Command::new(&runtime.bin)
                .args(["run", "--rm", &runtime.image, "/bin/true"])
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !output.status.success() {
            return None;
        }
        samples.push(t.elapsed());
    }
    samples.remove(0);
    Some(Stats::new(samples))
}

/// Ten commands against one running container, one round per sample.
async fn container_exec_totals(
    runtime: &ContainerRuntime,
    name: &str,
    rounds: usize,
) -> Option<Stats> {
    let mut totals = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let mut total = Duration::ZERO;
        for _ in 0..10 {
            let t = Instant::now();
            let output = tokio::time::timeout(
                Duration::from_secs(60),
                tokio::process::Command::new(&runtime.bin)
                    .args(["exec", name, "/bin/true"])
                    .output(),
            )
            .await
            .ok()?
            .ok()?;
            if !output.status.success() {
                return None;
            }
            total += t.elapsed();
        }
        totals.push(total);
    }
    Some(Stats::new(totals))
}

/// Start one container, time ten commands against it, then remove it.
async fn container_exec_latency(runtime: &ContainerRuntime, rounds: usize) -> Option<Stats> {
    let name = format!("hocket-bench-{}", std::process::id());
    let started = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::process::Command::new(&runtime.bin)
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &name,
                &runtime.image,
                "sleep",
                "300",
            ])
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !started.status.success() {
        return None;
    }
    let totals = container_exec_totals(runtime, &name, rounds).await;
    let _ = tokio::process::Command::new(&runtime.bin)
        .args(["rm", "-f", &name])
        .output()
        .await;
    totals
}

async fn container_measurements(n: usize, rounds: usize) -> Option<ContainerMeasurements> {
    let runtime = detect_container_runtime().await?;
    let run = container_run_latency(&runtime, n).await;
    let ten_exec = container_exec_latency(&runtime, rounds).await;
    Some(ContainerMeasurements {
        runtime,
        run,
        ten_exec,
    })
}
