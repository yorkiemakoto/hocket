use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use hocket_core::TaskSpec;
use reqwest::StatusCode;
use serde_json::Value;

#[derive(Debug, Parser)]
#[command(name = "hocket", about = "Hocket command line client", version)]
struct Cli {
    /// Base URL of the daemon.
    #[arg(long, global = true, default_value = "http://127.0.0.1:8787")]
    server: String,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Submit a task.
    Submit(SubmitArgs),
    /// Show one task.
    Status {
        /// Task id.
        id: String,
    },
    /// List tasks.
    List {
        /// Filter by state.
        #[arg(long)]
        state: Option<String>,
        /// Page size (1-200).
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Cursor from a previous list response.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Cancel a queued or running task.
    Cancel {
        /// Task id.
        id: String,
    },
    /// Show daemon metrics.
    Metrics,
    /// Resume a task waiting in SuspendedTool (reserved).
    Resume {
        /// Task id.
        id: String,
    },
}

#[derive(Debug, Args)]
struct SubmitArgs {
    /// Repository the worktree is created from.
    #[arg(long)]
    repo: PathBuf,
    /// Revision to check out.
    #[arg(long, default_value = "HEAD")]
    base: String,
    /// Command to run, repeatable and executed in order.
    #[arg(long = "command")]
    commands: Vec<String>,
    /// Provider whose LLM stream quota the task uses.
    #[arg(long, default_value = "mock")]
    llm_provider: String,
    /// Simulated model latency; 0 skips the LLM step.
    #[arg(long, default_value_t = 0)]
    llm_wait_ms: u64,
    /// Keep the worktree after a successful run.
    #[arg(long)]
    keep_worktree: bool,
    /// Idempotency-Key header value for safe retries.
    #[arg(long)]
    idempotency_key: Option<String>,
    /// Wait until the task reaches a terminal state and print it.
    #[arg(long)]
    wait: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("hocket: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let base = cli.server.trim_end_matches('/').to_string();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;

    match cli.command {
        Commands::Submit(args) => {
            let repo = std::fs::canonicalize(&args.repo)
                .map_err(|err| format!("cannot resolve --repo {}: {err}", args.repo.display()))?;
            let spec = TaskSpec {
                repo,
                base_ref: args.base,
                commands: args.commands,
                llm_provider: args.llm_provider,
                llm_wait_ms: args.llm_wait_ms,
                keep_worktree: args.keep_worktree,
            };
            let mut request = client.post(format!("{base}/v1/tasks")).json(&spec);
            if let Some(key) = args.idempotency_key {
                request = request.header("Idempotency-Key", key);
            }
            let (_, body) = send(request).await?;
            if args.wait {
                let id = body
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or("daemon response did not contain a task id")?
                    .to_string();
                let deadline = Instant::now() + Duration::from_secs(300);
                loop {
                    if Instant::now() >= deadline {
                        return Err("timed out waiting for task".into());
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let response = client.get(format!("{base}/v1/tasks/{id}")).send().await?;
                    let status = response.status();
                    let text = response.text().await?;
                    let task = parse_body(&text);
                    if !status.is_success() {
                        return Err(daemon_error(status, &task));
                    }
                    let state = task
                        .pointer("/status/state")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if matches!(state, "completed" | "failed" | "cancelled") {
                        print_json(&task);
                        if state == "completed" {
                            return Ok(());
                        }
                        return Err(format!("task ended in {state}").into());
                    }
                }
            }
        }
        Commands::Status { id } => {
            let request = client.get(format!("{base}/v1/tasks/{id}"));
            send(request).await?;
        }
        Commands::List {
            state,
            limit,
            cursor,
        } => {
            let mut url = format!("{base}/v1/tasks?limit={limit}");
            if let Some(state) = state {
                url.push_str(&format!("&state={state}"));
            }
            if let Some(cursor) = cursor {
                url.push_str(&format!("&cursor={cursor}"));
            }
            let request = client.get(url);
            send(request).await?;
        }
        Commands::Cancel { id } => {
            let request = client.post(format!("{base}/v1/tasks/{id}/cancel"));
            send(request).await?;
        }
        Commands::Metrics => {
            let request = client.get(format!("{base}/metrics"));
            send(request).await?;
        }
        Commands::Resume { id } => {
            let request = client.post(format!("{base}/v1/tasks/{id}/resume"));
            send(request).await?;
        }
    }
    Ok(())
}

async fn send(
    request: reqwest::RequestBuilder,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let response = request.send().await?;
    let status = response.status();
    let text = response.text().await?;
    let body = parse_body(&text);
    print_json(&body);
    if !status.is_success() {
        return Err(daemon_error(status, &body));
    }
    Ok((status, body))
}

fn parse_body(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

fn daemon_error(status: StatusCode, body: &Value) -> Box<dyn std::error::Error> {
    let detail = body
        .get("detail")
        .and_then(Value::as_str)
        .or_else(|| body.get("error").and_then(Value::as_str))
        .or_else(|| body.as_str());
    match detail {
        Some(detail) => format!("daemon returned {status}: {detail}").into(),
        None => format!("daemon returned {status}").into(),
    }
}

fn print_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(err) => eprintln!("hocket: failed to render response: {err}"),
    }
}
