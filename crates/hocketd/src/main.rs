mod auth;

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use hocket_core::access::{read_token, RepoRoots};
use hocket_core::exec::CommandLimits;
use hocket_core::{
    build_worktree_backend, Backends, IsolationBackend, LlmClient, MockLlmClient, SchedulerConfig,
    TaskLimits, TaskScheduler, TokioCommandExecutor, WorktreeKind,
};
use hocketd::{router, AppState};

#[derive(Debug, Parser)]
#[command(name = "hocketd", about = "Hocket local execution daemon", version)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8787")]
    addr: SocketAddr,
    /// Require a bearer token from this file on every HTTP and MCP request.
    #[arg(long, value_name = "PATH")]
    token_file: Option<PathBuf>,
    /// Restrict source repositories to these directories (repeatable).
    #[arg(long = "allow-repo-root", value_name = "DIR")]
    repo_roots: Vec<PathBuf>,
    /// Maximum open file descriptors per command process.
    #[arg(long, value_name = "COUNT")]
    rlimit_nofile: Option<u64>,
    /// Maximum size of each regular file a command writes.
    #[arg(long, value_name = "BYTES")]
    rlimit_fsize: Option<u64>,
    /// Process count ceiling for the command's real user ID.
    #[arg(long, value_name = "COUNT")]
    rlimit_nproc: Option<u64>,
    /// Address space per command process (Linux only).
    #[arg(long = "rlimit-as", value_name = "BYTES")]
    rlimit_as: Option<u64>,
    /// Persist tasks and retry keys in this single-owner SQLite file.
    #[arg(long, value_name = "PATH")]
    database: Option<PathBuf>,
    /// Enable persistent Git workspaces in a dedicated private directory.
    #[arg(long, value_name = "PATH", requires = "database")]
    workspaces_root: Option<PathBuf>,
    /// Maximum number of retained workspaces.
    #[arg(long, default_value_t = 128)]
    max_workspaces: usize,
    /// Limit on distinct blob bytes per workspace and logical bytes per revision.
    #[arg(long, default_value_t = 1_073_741_824)]
    workspace_max_bytes: u64,
    /// Lifetime of a workspace, measured from creation.
    #[arg(long, default_value_t = 86_400)]
    workspace_ttl_secs: u64,
    /// Directory that holds one worktree per task.
    #[arg(long, default_value = ".hocket/worktrees")]
    worktrees_root: PathBuf,
    /// Directory for task outputs. Must differ from --worktrees-root.
    #[arg(long, default_value = ".hocket/outputs")]
    outputs_root: PathBuf,
    /// CPU slots shared by all tasks.
    #[arg(long, default_value_t = 4)]
    cpu_slots: usize,
    /// I/O slots shared by all tasks.
    #[arg(long, default_value_t = 2)]
    io_slots: usize,
    /// Per provider LLM stream quota, repeatable: --llm-provider mock=2
    #[arg(long = "llm-provider", value_name = "NAME=MAX")]
    llm_providers: Vec<String>,
    /// Per command timeout in milliseconds.
    #[arg(long, default_value_t = 120_000)]
    command_timeout_ms: u64,
    /// Timeout for one LLM call in milliseconds.
    #[arg(long, default_value_t = 300_000)]
    llm_timeout_ms: u64,
    /// Cancel each task after this many milliseconds from submission.
    #[arg(long)]
    task_timeout_ms: Option<u64>,
    /// Maximum number of unfinished tasks, including queued and suspended work.
    #[arg(long, default_value_t = 4096)]
    max_in_flight: usize,
    /// Maximum task records including completed and explicitly kept tasks.
    #[arg(long)]
    max_tasks: Option<usize>,
    /// Expire eligible terminal tasks, logs and retry keys after this many seconds.
    #[arg(long)]
    task_retention_secs: Option<u64>,
    /// Reject new tasks below this many available bytes on any storage volume.
    #[arg(long)]
    min_free_bytes: Option<u64>,
    /// Combined stdout, stderr and LLM log budget for each task, in bytes.
    #[arg(long)]
    max_log_bytes: Option<std::num::NonZeroU64>,
    /// Worktree backend: auto, gix, git-cli or plain.
    #[arg(long, default_value = "auto")]
    worktree_backend: String,
    /// Mount the stateless MCP JSON-RPC endpoint at /mcp.
    #[arg(long)]
    enable_mcp: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args = Args::parse();
    validate_args(&args)?;
    let kind = WorktreeKind::parse(&args.worktree_backend).ok_or_else(|| {
        format!(
            "unknown worktree backend {}: expected auto, gix, git-cli or plain",
            args.worktree_backend
        )
    })?;
    let llm_streams = parse_providers(&args.llm_providers)?;
    let token = args
        .token_file
        .as_deref()
        .map(read_token)
        .transpose()
        .map_err(|e| format!("--token-file: {e}"))?;
    let policy = RepoRoots::new(&args.repo_roots)?;
    let executor = TokioCommandExecutor::new(default_isolation()).with_limits(CommandLimits {
        nofile: args.rlimit_nofile,
        nproc: args.rlimit_nproc,
        fsize: args.rlimit_fsize,
        address_space: args.rlimit_as,
    })?;

    let config = SchedulerConfig {
        cpu_slots: args.cpu_slots,
        io_slots: args.io_slots,
        llm_streams,
        worktrees_root: args.worktrees_root,
        outputs_root: args.outputs_root,
        command_timeout: Duration::from_millis(args.command_timeout_ms),
        llm_timeout: Duration::from_millis(args.llm_timeout_ms),
        task_timeout: args.task_timeout_ms.map(Duration::from_millis),
    };
    let (config, worktree) = tokio::task::spawn_blocking(move || -> hocket_core::Result<_> {
        config.prepare_roots()?;
        let worktree = build_worktree_backend(kind, &config.worktrees_root)?;
        Ok((config, worktree))
    })
    .await??;
    let backends = Backends {
        worktree,
        executor: Arc::new(executor.with_max_log_bytes(args.max_log_bytes.map(|n| n.get()))),
        llm: Arc::new(MockLlmClient::new()) as Arc<dyn LlmClient>,
        policy: Arc::new(policy),
    };
    // Axum polls the shutdown future in a separate task, possibly after
    // serving requests. Install the handlers before binding or recovering work.
    let signal = shutdown_signal()?;
    if !args.addr.ip().is_loopback() {
        // Keep this warning visible even when tracing filters out WARN.
        eprintln!(
            "warning: non-loopback address {} exposes command execution over plaintext HTTP (bearer authentication {}). Prefer loopback and a protected tunnel.",
            args.addr, if token.is_some() { "enabled" } else { "disabled" }
        );
    }
    let listener = tokio::net::TcpListener::bind(args.addr).await?;
    let addr = listener.local_addr()?;
    let spaces = args
        .workspaces_root
        .map(|root| hocket_core::workspace::WorkspaceConfig {
            root,
            max_workspaces: args.max_workspaces,
            max_bytes: args.workspace_max_bytes,
            ttl: Duration::from_secs(args.workspace_ttl_secs),
        });
    let limits = TaskLimits {
        max_in_flight: Some(args.max_in_flight),
        max_tasks: args.max_tasks,
        retention: args.task_retention_secs.map(Duration::from_secs),
        min_free_bytes: args.min_free_bytes,
    };
    let scheduler =
        TaskScheduler::start_limited(config, backends, args.database, spaces, limits).await?;
    let state = AppState::new(scheduler.clone()).with_mcp(args.enable_mcp);
    tracing::info!(
        %addr,
        mcp = args.enable_mcp,
        "hocketd listening"
    );
    let shutdown = scheduler.clone();
    let served = axum::serve(listener, auth::protect(router(state), token))
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = signal => tracing::info!("shutdown signal received"),
                _ = shutdown.storage_failure() => {}
            }
            // SSE connections drain only after their tasks reach a terminal state.
            shutdown.begin_shutdown();
        })
        .await;
    let drain = std::time::Instant::now();
    scheduler.shutdown().await;
    tracing::debug!(target: "hocket::timing", drain_us = ?drain.elapsed().as_micros(), "scheduler drained");
    scheduler.check_storage()?;
    served?;
    Ok(())
}

fn validate_args(args: &Args) -> Result<(), String> {
    if args.cpu_slots == 0 {
        return Err("--cpu-slots must be at least 1".to_string());
    }
    if args.io_slots == 0 {
        return Err("--io-slots must be at least 1".to_string());
    }
    if args.command_timeout_ms == 0 {
        return Err("--command-timeout-ms must be at least 1".to_string());
    }
    if args.task_timeout_ms == Some(0) {
        return Err("--task-timeout-ms must be at least 1".to_string());
    }
    if args.llm_timeout_ms == 0 {
        return Err("--llm-timeout-ms must be at least 1".to_string());
    }
    Ok(())
}

fn parse_providers(values: &[String]) -> Result<HashMap<String, usize>, String> {
    if values.is_empty() {
        return Ok(HashMap::from([("mock".to_string(), 2usize)]));
    }
    let mut map = HashMap::new();
    for value in values {
        let (name, max) = value
            .split_once('=')
            .ok_or_else(|| format!("expected NAME=MAX, got {value}"))?;
        let name = name.trim();
        if name.is_empty() {
            return Err(format!("provider name must not be empty in {value}"));
        }
        let max: usize = max
            .trim()
            .parse()
            .map_err(|_| format!("invalid stream count in {value}"))?;
        if max == 0 {
            return Err(format!("stream count must be at least 1 in {value}"));
        }
        if map.insert(name.to_string(), max).is_some() {
            return Err(format!("duplicate provider in {value}"));
        }
    }
    Ok(map)
}

#[cfg(feature = "cgroup")]
fn default_isolation() -> Arc<dyn IsolationBackend> {
    Arc::new(hocket_core::CgroupBackend::new(
        hocket_core::CgroupBackend::default_root(),
    ))
}

#[cfg(not(feature = "cgroup"))]
fn default_isolation() -> Arc<dyn IsolationBackend> {
    Arc::new(hocket_core::NoopBackend)
}

#[cfg(unix)]
fn shutdown_signal() -> Result<impl Future<Output = ()>, String> {
    use tokio::signal::unix::{signal, SignalKind};

    let mut terminate = signal(SignalKind::terminate())
        .map_err(|err| format!("failed to install SIGTERM handler: {err}"))?;
    let mut interrupt = signal(SignalKind::interrupt())
        .map_err(|err| format!("failed to install SIGINT handler: {err}"))?;
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    })
}

#[cfg(windows)]
fn shutdown_signal() -> Result<impl Future<Output = ()>, String> {
    let mut interrupt = tokio::signal::windows::ctrl_c()
        .map_err(|err| format!("failed to install Ctrl-C handler: {err}"))?;
    Ok(async move {
        interrupt.recv().await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_are_validated() {
        assert_eq!(parse_providers(&[]).unwrap().get("mock"), Some(&2));
        let parsed = parse_providers(&["mock=2".to_string()]).unwrap();
        assert_eq!(parsed.get("mock"), Some(&2));
        assert!(parse_providers(&["malformed".to_string()])
            .expect_err("missing equals")
            .contains("NAME=MAX"));
        assert!(parse_providers(&["mock=bad".to_string()])
            .expect_err("bad count")
            .contains("invalid stream count"));
        assert!(parse_providers(&["mock=0".to_string()]).is_err());
        assert!(parse_providers(&["=2".to_string()]).is_err());
        assert!(parse_providers(&["mock=2".to_string(), "mock=3".to_string()]).is_err());
    }

    fn args() -> Args {
        Args {
            addr: "127.0.0.1:8787".parse().expect("address"),
            token_file: None,
            repo_roots: Vec::new(),
            rlimit_nofile: None,
            rlimit_nproc: None,
            rlimit_fsize: None,
            rlimit_as: None,
            database: None,
            workspaces_root: None,
            max_workspaces: 128,
            workspace_max_bytes: 1024,
            workspace_ttl_secs: 3600,
            worktrees_root: PathBuf::from("worktrees"),
            outputs_root: PathBuf::from("outputs"),
            cpu_slots: 1,
            io_slots: 1,
            llm_providers: Vec::new(),
            command_timeout_ms: 1,
            llm_timeout_ms: 1,
            task_timeout_ms: None,
            max_in_flight: 4096,
            max_tasks: None,
            task_retention_secs: None,
            min_free_bytes: None,
            max_log_bytes: None,
            worktree_backend: "plain".into(),
            enable_mcp: false,
        }
    }

    #[test]
    fn argument_validation_rejects_zero_limits() {
        let mut value = args();
        value.cpu_slots = 0;
        assert!(validate_args(&value).is_err());
        value = args();
        value.io_slots = 0;
        assert!(validate_args(&value).is_err());
        value = args();
        value.command_timeout_ms = 0;
        assert!(validate_args(&value).is_err());
        value = args();
        value.llm_timeout_ms = 0;
        assert!(validate_args(&value).is_err());
        value = args();
        value.task_timeout_ms = Some(0);
        assert!(validate_args(&value).is_err());
        assert!(validate_args(&args()).is_ok());
        assert!(WorktreeKind::parse(&args().worktree_backend).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn shutdown_registration_failure_is_a_startup_error() {
        // A handle whose runtime has shut down has no live signal driver.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let handle = runtime.handle().clone();
        drop(runtime);
        let _guard = handle.enter();
        let error = shutdown_signal().err().expect("registration must fail");
        assert!(error.contains("SIGTERM"), "{error}");
    }
}
