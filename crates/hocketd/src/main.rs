use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use hocket_core::{
    build_worktree_backend, AllowAllPolicy, Backends, IsolationBackend, LlmClient, MockLlmClient,
    SchedulerConfig, TaskScheduler, TokioCommandExecutor, WorktreeKind,
};
use hocketd::{router, AppState};

#[derive(Debug, Parser)]
#[command(name = "hocketd", about = "Hocket local execution daemon", version)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8787")]
    addr: SocketAddr,
    /// Directory that holds one worktree per task.
    #[arg(long, default_value = ".hocket/worktrees")]
    worktrees_root: PathBuf,
    /// Directory that holds one output directory per task.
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
    /// Worktree backend: auto, gix, git-cli or plain.
    #[arg(long, default_value = "auto")]
    worktree_backend: String,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args = Args::parse();
    let kind = WorktreeKind::parse(&args.worktree_backend).ok_or_else(|| {
        format!(
            "unknown worktree backend {}: expected auto, gix, git-cli or plain",
            args.worktree_backend
        )
    })?;
    let llm_streams = parse_providers(&args.llm_providers)?;

    let config = SchedulerConfig {
        cpu_slots: args.cpu_slots,
        io_slots: args.io_slots,
        llm_streams,
        worktrees_root: args.worktrees_root,
        outputs_root: args.outputs_root,
        command_timeout: Duration::from_millis(args.command_timeout_ms),
    };
    let backends = Backends {
        worktree: build_worktree_backend(kind, &config.worktrees_root)?,
        executor: Arc::new(TokioCommandExecutor::new(default_isolation())),
        llm: Arc::new(MockLlmClient::new()) as Arc<dyn LlmClient>,
        policy: Arc::new(AllowAllPolicy),
    };
    let scheduler = TaskScheduler::start(config, backends);
    let state = AppState {
        scheduler: scheduler.clone(),
    };

    let listener = tokio::net::TcpListener::bind(args.addr).await?;
    tracing::info!(addr = %listener.local_addr()?, "hocketd listening");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    scheduler.shutdown().await;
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
        let max: usize = max
            .parse()
            .map_err(|_| format!("invalid stream count in {value}"))?;
        map.insert(name.to_string(), max);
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

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutdown signal received");
}
