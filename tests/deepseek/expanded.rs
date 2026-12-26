//! Synthetic approvals and loopback only. No external requests or credentials.
use super::*;

fn settings(n: usize) -> HashMap<&'static str, String> {
    let reserve = n * 2 * 1280;
    HashMap::from([
        ("HOCKET_DEEPSEEK_OPT_IN", "high-stream-pair".into()),
        ("HOCKET_N", n.to_string()),
        ("HOCKET_FIRST", "release".into()),
        ("HOCKET_STREAMS", n.to_string()),
        ("HOCKET_APPROVED_STREAMS", n.to_string()),
        ("HOCKET_FREE_STREAMS", (n + 1).to_string()),
        ("HOCKET_REQUESTS", (2 * n).to_string()),
        ("HOCKET_MISS_NCNY", "2000".into()),
        ("HOCKET_HIT_NCNY", "40".into()),
        ("HOCKET_OUTPUT_NCNY", "8000".into()),
        ("HOCKET_PRIOR_MICRO_CNY", "123".into()),
        ("HOCKET_PROJECT_MICRO_CNY", (reserve + 123).to_string()),
        ("HOCKET_BUDGET_MICRO_CNY", reserve.to_string()),
    ])
}

fn plan(vars: &HashMap<&str, String>) -> Outcome<Plan> {
    Plan::read(true, |k| vars.get(k).cloned())
}

#[test]
fn opt_in_and_cumulative_limits() {
    for n in TIERS {
        let vars = settings(n);
        let p = plan(&vars).unwrap();
        assert_eq!((p.n, p.streams, p.requests), (n, n, 2 * n));
        assert_eq!(p.reserved, 2 * n as u64 * 1_280_000);
        assert!(Plan::read(false, |k| vars.get(k).cloned()).is_err());
        for name in vars.keys() {
            let mut bad = vars.clone();
            bad.remove(name);
            assert!(plan(&bad).is_err());
        }
        for (name, value) in [
            ("CI", "true".into()),
            ("HOCKET_DEEPSEEK_OPT_IN", "pair".into()),
            ("HOCKET_STREAMS", "16".into()),
            ("HOCKET_STREAMS", (n + 1).to_string()),
            ("HOCKET_APPROVED_STREAMS", (n - 1).to_string()),
            ("HOCKET_APPROVED_STREAMS", "1025".into()),
            ("HOCKET_FREE_STREAMS", n.to_string()),
            ("HOCKET_REQUESTS", n.to_string()),
            ("HOCKET_PRIOR_MICRO_CNY", "124".into()),
            ("HOCKET_PRIOR_MICRO_CNY", "unknown".into()),
            ("HOCKET_BUDGET_MICRO_CNY", (2 * n * 1280 - 1).to_string()),
        ] {
            let mut bad = vars.clone();
            bad.insert(name, value);
            assert!(plan(&bad).is_err());
        }
        let mut edge = vars;
        edge.insert("HOCKET_STREAMS", "17".into());
        assert_eq!(plan(&edge).unwrap().streams, 17);
        edge.insert("HOCKET_STREAMS", "16".into());
        edge.insert("HOCKET_DEEPSEEK_OPT_IN", "pair".into());
        assert_eq!(plan(&edge).unwrap().streams, 16);
    }
    let mut over = settings(32);
    over.insert("HOCKET_STREAMS", "33".into());
    over.insert("HOCKET_APPROVED_STREAMS", "64".into());
    over.insert("HOCKET_FREE_STREAMS", "64".into());
    assert!(plan(&over).is_err());
    assert!(check_capacity(1024, 1088, 1).is_ok());
    assert!(check_capacity(1024, 1087, 1).is_err());
    assert!(check_capacity(32, 128, RSS_LIMIT_KIB).is_err());
}

#[tokio::test]
async fn low_descriptor_limit_sends_nothing() {
    const CHILD: &str = "HOCKET_TEST_LOW_FDS";
    if std::env::var_os(CHILD).is_none() {
        // Do not lower the limit in the parent or interfere with parallel tests.
        let tmp = tempfile::tempdir().unwrap();
        let process = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "expanded::low_descriptor_limit_sends_nothing"])
            .env_clear()
            .env(CHILD, "1")
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", tmp.path())
            .output()
            .unwrap();
        assert!(process.status.success());
        assert!(String::from_utf8_lossy(&process.stdout).contains("1 passed"));
        assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
        return;
    }
    let (soft, hard) = getrlimit(Resource::RLIMIT_NOFILE).unwrap();
    nix::sys::resource::setrlimit(Resource::RLIMIT_NOFILE, soft.min(80), hard).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let server = Fixture::start(Reply::Gated, move || {
        seen.fetch_add(1, Ordering::Relaxed);
    })
    .await
    .with_pair(plan(&settings(32)).unwrap());
    let result = run_pair(
        server.client.clone(),
        Some(&server),
        [Repo::new().unwrap(), Repo::new().unwrap()],
    )
    .await;
    server.close().await;
    assert_eq!(result.unwrap_err(), "insufficient host capacity");
    assert_eq!(count.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn loopback_high_pair() {
    let p = plan(&settings(32)).unwrap();
    let server = Fixture::start(Reply::Gated, || {}).await.with_pair(p);
    let result = run_pair(
        server.client.clone(),
        Some(&server),
        [Repo::new().unwrap(), Repo::new().unwrap()],
    )
    .await;
    let exhausted = server
        .client
        .call(deepseek::INPUT, |_| panic!("extra request"))
        .await;
    server.close().await;
    let rows = result.unwrap();
    assert_eq!(exhausted.unwrap_err(), "request limit");
    assert_eq!(rows.len(), 2);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["arm"], ["release", "hold"][i]);
        assert_eq!(row["stream_cap"], 32);
        assert_eq!(row["http"]["source"], "loopback");
        assert_eq!(row["samples"][1]["submitted"], 32);
        assert_eq!(row["terminal_events"], 65);
        assert_eq!(row["latency_samples"], 32);
        for records in [&row["workflows"], &row["http"]["calls"]] {
            let mut indices: Vec<_> = records
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["index"].as_u64().unwrap())
                .collect();
            indices.sort_unstable();
            assert!(indices.into_iter().eq(0..32));
        }
        let mut times = Vec::new();
        for w in row["workflows"].as_array().unwrap() {
            let start = w["submitted_us"].as_u64().unwrap();
            let end = w["completed_us"].as_u64().unwrap();
            assert_eq!(w["result"], "ok");
            times.push(end - start);
        }
        for call in row["http"]["calls"].as_array().unwrap() {
            assert!(call["flushed_us"].as_u64().unwrap() < call["eof_us"].as_u64().unwrap());
        }
        times.sort_unstable();
        assert_eq!(times.len(), 32);
        assert_eq!(row["p50_us"], times[15]);
        assert_eq!(row["p95_us"], times[30]);
    }
    // The same configured cap gives Hold only two overlapping HTTP calls.
    assert_eq!(rows[1]["http"]["eof_peak"], 2);
}

#[tokio::test]
async fn force_overlap_only_on_loopback() {
    let count = Arc::new(AtomicUsize::new(0));
    let ready = Arc::new(Notify::new());
    let seen = count.clone();
    let notify = ready.clone();
    let server = Fixture::start(Reply::Gated, move || {
        if seen.fetch_add(1, Ordering::Relaxed) + 1 == 32 {
            notify.notify_one();
        }
    })
    .await;
    let repo = Repo::new().unwrap();
    // Only this fixture withholds replies until all 32 bodies are parsed.
    let (row, reached) = tokio::join!(
        run_arm(32, false, 32, Some(server.client.clone()), None, &repo),
        async {
            let reached = tokio::time::timeout(Duration::from_secs(10), ready.notified()).await;
            server.open();
            reached
        },
    );
    server.close().await;
    reached.unwrap();
    assert_eq!(row["pass"], true);
    assert_eq!(row["http"]["source"], "loopback");
    assert_eq!(row["http"]["eof_peak"], 32);
    assert!(row["http"]["eof_peak_us"].as_u64().unwrap() > 0);
    println!(
        "Gated loopback peak={} cumulative_us={} leases={} worktrees={}",
        row["http"]["eof_peak"],
        row["http"]["eof_peak_us"],
        row["leases_left"],
        row["worktrees_left"]
    );
}

#[tokio::test]
async fn stop_and_redact() {
    const CANARY: &str = "synthetic-private-answer";
    for (n, reply) in [
        (1024, Reply::GatedRateLimited),
        (32, Reply::Gated),
        (32, Reply::MissingUsage),
        (32, Reply::Invalid(CANARY)),
    ] {
        let mut server = Fixture::start(reply, || {}).await;
        server.cancel_at_git = reply == Reply::Gated;
        let row = run_arm(
            n,
            false,
            n,
            Some(server.client.clone()),
            Some(&server),
            &Repo::new().unwrap(),
        )
        .await;
        let denied = server
            .client
            .call(deepseek::INPUT, |_| panic!("unexpected send"))
            .await;
        server.close().await;
        assert_eq!(denied.unwrap_err(), "stopped");
        assert_eq!(row["pass"], false);
        assert_eq!(row["ok"], 0);
        assert_eq!(row["leases_left"], 0);
        assert!(row["workflows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["completed_us"].is_null() && w["result"] != "ok"));
        assert_eq!(row["timeline_complete"], true);
        assert_eq!(row["latency_samples"], 0);
        assert!(row["p50_us"].is_null() && row["p95_us"].is_null());
        assert_eq!(row["http"]["source"], "loopback");
        let report = row.to_string();
        for marker in [
            CANARY,
            "Authorization",
            "Bearer ",
            "DEEPSEEK_API_KEY",
            "HOCKET_",
            "budget_ncny",
            "messages",
            "README.md",
        ] {
            assert!(!report.contains(marker));
        }
        if reply == Reply::GatedRateLimited {
            assert!(row["http"]["http_429"].as_u64().unwrap() > 0);
            assert_eq!(row["terminal_events"], 1025);
        }
        if reply == Reply::Gated {
            assert!(row["workflows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["index"] == 0 && w["result"] == "a_cancelled"));
            assert!(row["http"]["calls"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["error"] == "interrupted"));
        }
        if !matches!(reply, Reply::Invalid(_)) {
            assert_eq!(row["http"]["cost_unknown"], true);
            assert_eq!(row["http"]["complete"], false);
            assert!(row["http"]["total_estimate_ncny"].is_null());
        }
        println!(
            "Loopback stop={} cap={n} flushed={} unknown={} terminals={} retained_before_removal={}",
            row["stopped"], row["http"]["flushed"], row["http"]["unknown_usage"],
            row["terminal_events"], row["worktrees_left"]
        );
    }
}
