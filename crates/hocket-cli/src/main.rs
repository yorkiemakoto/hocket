use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use hocket_core::TaskSpec;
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
    /// Show daemon metrics.
    Metrics,
    /// Resume a task waiting in SuspendedTool.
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
    let client = reqwest::Client::new();

    match cli.command {
        Commands::Submit(args) => {
            let spec = TaskSpec {
                repo: args.repo,
                base_ref: args.base,
                commands: args.commands,
                llm_provider: args.llm_provider,
                llm_wait_ms: args.llm_wait_ms,
                keep_worktree: args.keep_worktree,
            };
            let response = client
                .post(format!("{base}/tasks"))
                .json(&spec)
                .send()
                .await?;
            let status = response.status();
            let body: Value = response.json().await?;
            print_json(&body);
            if !status.is_success() {
                return Err(format!("daemon returned {status}").into());
            }
        }
        Commands::Status { id } => {
            let response = client.get(format!("{base}/tasks/{id}")).send().await?;
            let status = response.status();
            let body: Value = response.json().await?;
            print_json(&body);
            if !status.is_success() {
                return Err(format!("daemon returned {status}").into());
            }
        }
        Commands::Metrics => {
            let response = client.get(format!("{base}/metrics")).send().await?;
            let status = response.status();
            let body: Value = response.json().await?;
            print_json(&body);
            if !status.is_success() {
                return Err(format!("daemon returned {status}").into());
            }
        }
        Commands::Resume { id } => {
            let response = client
                .post(format!("{base}/tasks/{id}/resume"))
                .send()
                .await?;
            let status = response.status();
            let body: Value = response.json().await?;
            print_json(&body);
            if !status.is_success() {
                return Err(format!("daemon returned {status}").into());
            }
        }
    }
    Ok(())
}

fn print_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(err) => eprintln!("hocket: failed to render response: {err}"),
    }
}
