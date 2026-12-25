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
//! * singleflight de-duplication, including the isolation trade-off.
//!
//! Usage: `cargo run -p hocket-bench --release [-- --quick] [--only <scenario>]`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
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

    let scenarios: [(&str, &str); 6] = [
        ("start", "start latency"),
        ("run", "agent run"),
        ("suspend", "suspend and resume"),
        ("limits", "resource limits"),
        ("dedup", "singleflight"),
        ("footprint", "footprint"),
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

    // The executor on its own: spawn sh, run, collect output, reap the group.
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

    // The singleflight key, which the scheduler computes once per command:
    // two git spawns on a real worktree, two failed spawns anywhere else.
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
        "Where the time of one command goes ({iterations} runs each). The scheduler computes a \
         singleflight key before every command, and for a trivial command that key costs more \
         than the command it guards.\n\n"
    ));
    out.push_str(&table(
        &["measurement", "p50", "p95"],
        &[
            vec![
                "executor: sh -c true".to_string(),
                format!("{:.2} ms", ms(per_command.p50())),
                format!("{:.2} ms", ms(per_command.p95())),
            ],
            vec![
                "singleflight key on a git worktree".to_string(),
                format!("{:.2} ms", ms(key_repo.p50())),
                format!("{:.2} ms", ms(key_repo.p95())),
            ],
            vec![
                "singleflight key with no git (fallback)".to_string(),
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
            command_timeout: Duration::from_secs(30),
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
