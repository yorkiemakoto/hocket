mod demo;
mod trial;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use hocket_core::{TaskSpec, TaskState};
use reqwest::StatusCode;
use serde_json::Value;

#[derive(Debug, Parser)]
#[command(name = "hocket", about = "Hocket command line client", version)]
struct Cli {
    /// Base URL of the daemon.
    #[arg(long, global = true, default_value = "http://127.0.0.1:8787")]
    server: String,
    /// Send the bearer token from this file to the selected daemon.
    #[arg(long, global = true, value_name = "PATH")]
    token_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Compare idle workspace storage with Git worktrees locally. No daemon or model needed.
    Demo(demo::Options),
    /// Submit a task.
    Submit(SubmitArgs),
    /// Review and apply a verified MCP merge in this checkout, without staging.
    ApplyTrial {
        /// Merged trial ID.
        id: String,
        /// Exact merged revision ID.
        revision: String,
        /// Completed non-saving check on this merged revision.
        #[arg(long)]
        verified_by: String,
    },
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
    if let Commands::Demo(options) = cli.command {
        return demo::run(options).await;
    }
    let client = http_client(&cli)?;
    run_with(cli, client).await
}

fn http_client(cli: &Cli) -> Result<reqwest::Client, Box<dyn std::error::Error>> {
    use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};

    let mut builder = reqwest::Client::builder().timeout(Duration::from_secs(30));
    if cli.token_file.is_some() || matches!(cli.command, Commands::ApplyTrial { .. }) {
        builder = builder
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none());
    }
    if let Some(file) = &cli.token_file {
        let url = reqwest::Url::parse(&cli.server)?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err("do not combine --token-file with URL credentials".into());
        }
        let token =
            hocket_core::access::read_token(file).map_err(|e| format!("--token-file: {e}"))?;
        let mut value = HeaderValue::from_str(&format!("Bearer {token}"))?;
        value.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, value);
        builder = builder.default_headers(headers);
    }
    Ok(builder.build()?)
}

async fn run_with(cli: Cli, client: reqwest::Client) -> Result<(), Box<dyn std::error::Error>> {
    run_with_timing(
        cli,
        client,
        Duration::from_secs(300),
        Duration::from_millis(100),
    )
    .await
}

async fn run_with_timing(
    cli: Cli,
    client: reqwest::Client,
    wait_timeout: Duration,
    poll_interval: Duration,
) -> Result<(), Box<dyn std::error::Error>> {
    let base = cli.server.trim_end_matches('/').to_string();

    match cli.command {
        Commands::Demo(_) => unreachable!("demo runs before HTTP client setup"),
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
            let body = send(request).await?;
            if args.wait {
                let id = body
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or("daemon response did not contain a task id")?
                    .to_string();
                let deadline = Instant::now() + wait_timeout;
                loop {
                    if Instant::now() >= deadline {
                        return Err("timed out waiting for task".into());
                    }
                    tokio::time::sleep(poll_interval).await;
                    let request = client.get(format!("{base}/v1/tasks/{id}"));
                    let task = response_body(request, false).await?;
                    let state = task
                        .pointer("/status/state")
                        .and_then(Value::as_str)
                        .and_then(TaskState::parse)
                        .ok_or("daemon response did not contain a valid task state")?;
                    if state.is_terminal() {
                        print_json(&task);
                        if state == TaskState::Completed {
                            return Ok(());
                        }
                        return Err(format!("task ended in {}", state.as_str()).into());
                    }
                }
            }
        }
        Commands::ApplyTrial {
            id,
            revision,
            verified_by,
        } => {
            trial::apply(&client, &base, &id, &revision, &verified_by).await?;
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
            let mut url = reqwest::Url::parse(&format!("{base}/v1/tasks"))?;
            url.query_pairs_mut()
                .append_pair("limit", &limit.to_string());
            if let Some(state) = state {
                url.query_pairs_mut().append_pair("state", &state);
            }
            if let Some(cursor) = cursor {
                url.query_pairs_mut().append_pair("cursor", &cursor);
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

async fn send(request: reqwest::RequestBuilder) -> Result<Value, Box<dyn std::error::Error>> {
    response_body(request, true).await
}

// Polling and interactive review consume the same problem details without
// printing intermediate task resources or the raw review payload.
async fn response_body(
    request: reqwest::RequestBuilder,
    print_body: bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    let response = request.send().await?;
    let status = response.status();
    let text = response.text().await?;
    let body = parse_body(&text);
    if print_body {
        print_json(&body);
    }
    if !status.is_success() {
        return Err(daemon_error(status, &body));
    }
    Ok(body)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::io;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    struct TestServer {
        base: String,
        task: tokio::task::JoinHandle<Vec<String>>,
    }

    async fn server(responses: &[(u16, &str)]) -> TestServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let address = listener.local_addr().expect("local address");
        let responses = responses
            .iter()
            .map(|(status, body)| (*status, (*body).to_string()))
            .collect::<Vec<_>>();
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, body) in responses {
                let (mut socket, _) = listener.accept().await.expect("accept");
                let mut request = Vec::new();
                let mut buffer = [0_u8; 1024];
                loop {
                    let read = socket.read(&mut buffer).await.expect("read request");
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                requests.push(String::from_utf8_lossy(&request).into_owned());
                let reason = if status < 400 { "OK" } else { "Error" };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket
                    .write_all(response.as_bytes())
                    .await
                    .expect("write response");
            }
            requests
        });
        TestServer {
            base: format!("http://{address}"),
            task,
        }
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .expect("client")
    }

    fn cli(server: &str, command: Commands) -> Cli {
        Cli {
            server: server.to_string(),
            token_file: None,
            command,
        }
    }

    fn temp_repo() -> PathBuf {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("hocket-cli-test-{id}"));
        std::fs::create_dir_all(&path).expect("temp repo");
        path
    }

    #[test]
    fn clap_parses_every_command_shape() {
        let cases = [
            vec!["hocket", "demo"],
            vec!["hocket", "demo", "--repo", ".", "--copies", "8"],
            vec![
                "hocket",
                "submit",
                "--repo",
                "/repo",
                "--command",
                "echo hi",
            ],
            vec!["hocket", "status", "task-1"],
            vec![
                "hocket", "list", "--state", "running", "--limit", "2", "--cursor", "1",
            ],
            vec!["hocket", "cancel", "task-1"],
            vec!["hocket", "metrics"],
            vec!["hocket", "resume", "task-1"],
        ];
        for args in cases {
            Cli::try_parse_from(args).expect("valid command line");
        }
    }

    #[test]
    fn body_and_daemon_error_helpers_cover_json_and_text() {
        assert_eq!(parse_body(r#"{"ok":true}"#)["ok"], true);
        assert_eq!(parse_body("plain text"), Value::String("plain text".into()));
        assert!(daemon_error(
            StatusCode::BAD_REQUEST,
            &serde_json::json!({"detail": "bad"})
        )
        .to_string()
        .contains("bad"));
        assert!(daemon_error(
            StatusCode::BAD_REQUEST,
            &serde_json::json!({"error": "bad"})
        )
        .to_string()
        .contains("bad"));
        assert!(
            daemon_error(StatusCode::BAD_REQUEST, &Value::String("bad".into()))
                .to_string()
                .contains("bad")
        );
        assert!(
            daemon_error(StatusCode::BAD_REQUEST, &serde_json::json!({}))
                .to_string()
                .contains("400 Bad Request")
        );
        print_json(&serde_json::json!({"ok": true}));
    }

    #[tokio::test]
    async fn token_file_covers_submit_and_wait_without_putting_the_token_in_the_url() {
        let repo = temp_repo();
        let path = repo.join("auth");
        std::fs::write(&path, "test-only\n").unwrap();
        let server = server(&[
            (202, r#"{"id":"one"}"#),
            (200, r#"{"status":{"state":"completed"}}"#),
        ])
        .await;
        let cli = Cli::try_parse_from([
            "hocket",
            "--server",
            &server.base,
            "submit",
            "--wait",
            "--repo",
            repo.to_str().unwrap(),
            "--command",
            "true",
            "--token-file",
            path.to_str().unwrap(),
        ])
        .unwrap();
        let client = http_client(&cli).unwrap();
        run_with(cli, client).await.unwrap();
        let requests = server.task.await.unwrap();
        assert_eq!(requests.len(), 2);
        for req in requests {
            assert!(req
                .to_ascii_lowercase()
                .contains("\r\nauthorization: bearer test-only\r\n"));
            assert!(!req.lines().next().unwrap().contains("test-only"));
        }
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[tokio::test]
    async fn all_commands_send_the_expected_request() {
        let cases = vec![
            (Commands::Status { id: "a".into() }, "/v1/tasks/a"),
            (
                Commands::List {
                    state: Some("running".into()),
                    limit: 2,
                    cursor: Some("3".into()),
                },
                "/v1/tasks?limit=2&state=running&cursor=3",
            ),
            (
                Commands::List {
                    state: None,
                    limit: 3,
                    cursor: Some("a+b&c=d".into()),
                },
                "/v1/tasks?limit=3&cursor=a%2Bb%26c%3Dd",
            ),
            (Commands::Cancel { id: "a".into() }, "/v1/tasks/a/cancel"),
            (Commands::Metrics, "/metrics"),
            (Commands::Resume { id: "a".into() }, "/v1/tasks/a/resume"),
        ];
        for (command, path) in cases {
            let test_server = server(&[(200, "{}")]).await;
            let expected = format!("{path} HTTP/1.1");
            run_with(cli(&test_server.base, command), client())
                .await
                .expect("command succeeds");
            let requests = test_server.task.await.expect("server task");
            assert!(requests[0].contains(&expected), "request: {}", requests[0]);
        }
    }

    #[tokio::test]
    async fn submit_supports_idempotency_and_waits_for_success_or_failure() {
        let repo = temp_repo();
        let test_server = server(&[
            (202, r#"{"id":"task-1","state":"admitted"}"#),
            (200, r#"{"status":{"state":"completed"}}"#),
        ])
        .await;
        run_with_timing(
            cli(
                &test_server.base,
                Commands::Submit(SubmitArgs {
                    repo: repo.clone(),
                    base: "main".into(),
                    commands: vec!["echo hi".into()],
                    llm_provider: "mock".into(),
                    llm_wait_ms: 0,
                    keep_worktree: true,
                    idempotency_key: Some("key-1".into()),
                    wait: true,
                }),
            ),
            client(),
            Duration::from_secs(2),
            Duration::ZERO,
        )
        .await
        .expect("submit completes");
        let requests = test_server.task.await.expect("server task");
        assert!(requests[0].contains("POST /v1/tasks HTTP/1.1"));
        assert!(requests[0]
            .to_ascii_lowercase()
            .contains("idempotency-key: key-1"));
        assert!(requests[1].starts_with("GET /v1/tasks/task-1 HTTP/1.1"));
        let _ = std::fs::remove_dir_all(repo);

        let repo = temp_repo();
        let failed_server = server(&[
            (202, r#"{"id":"task-2","state":"admitted"}"#),
            (200, r#"{"status":{"state":"failed"}}"#),
        ])
        .await;
        let error = run_with(
            cli(
                &failed_server.base,
                Commands::Submit(SubmitArgs {
                    repo: repo.clone(),
                    base: "HEAD".into(),
                    commands: Vec::new(),
                    llm_provider: "mock".into(),
                    llm_wait_ms: 0,
                    keep_worktree: false,
                    idempotency_key: None,
                    wait: true,
                }),
            ),
            client(),
        )
        .await
        .expect_err("failed task must be reported");
        assert!(error.to_string().contains("task ended in failed"));
        failed_server.task.await.expect("server task");
        let _ = std::fs::remove_dir_all(repo);
    }

    #[tokio::test]
    async fn submit_reports_bad_responses_and_wait_timeout() {
        let missing_id_repo = temp_repo();
        let missing_id_server = server(&[(202, "{}")]).await;
        let error = run_with(
            cli(
                &missing_id_server.base,
                Commands::Submit(SubmitArgs {
                    repo: missing_id_repo.clone(),
                    base: "HEAD".into(),
                    commands: Vec::new(),
                    llm_provider: "mock".into(),
                    llm_wait_ms: 0,
                    keep_worktree: false,
                    idempotency_key: None,
                    wait: true,
                }),
            ),
            client(),
        )
        .await
        .expect_err("missing id");
        assert!(error.to_string().contains("task id"));
        missing_id_server.task.await.expect("server task");
        let _ = std::fs::remove_dir_all(missing_id_repo);

        let bad_repo = temp_repo();
        let bad_server = server(&[(400, r#"{"detail":"rejected"}"#)]).await;
        let error = run_with(
            cli(
                &bad_server.base,
                Commands::Submit(SubmitArgs {
                    repo: bad_repo.clone(),
                    base: "HEAD".into(),
                    commands: Vec::new(),
                    llm_provider: "mock".into(),
                    llm_wait_ms: 0,
                    keep_worktree: false,
                    idempotency_key: None,
                    wait: false,
                }),
            ),
            client(),
        )
        .await
        .expect_err("daemon failure");
        assert!(error.to_string().contains("rejected"));
        bad_server.task.await.expect("server task");
        let _ = std::fs::remove_dir_all(bad_repo);

        let timeout_repo = temp_repo();
        let timeout_server = server(&[(202, r#"{"id":"task-3"}"#)]).await;
        let error = run_with_timing(
            cli(
                &timeout_server.base,
                Commands::Submit(SubmitArgs {
                    repo: timeout_repo.clone(),
                    base: "HEAD".into(),
                    commands: Vec::new(),
                    llm_provider: "mock".into(),
                    llm_wait_ms: 0,
                    keep_worktree: false,
                    idempotency_key: None,
                    wait: true,
                }),
            ),
            client(),
            Duration::ZERO,
            Duration::ZERO,
        )
        .await
        .expect_err("wait timeout");
        assert!(error.to_string().contains("timed out"));
        timeout_server.task.await.expect("server task");
        let _ = std::fs::remove_dir_all(timeout_repo);
    }

    #[tokio::test]
    async fn invalid_task_states_end_polling_on_the_first_response() {
        let repo = temp_repo();
        for body in ["{}", r#"{"status":{"state":"unknown"}}"#, "not JSON"] {
            let server = server(&[(202, r#"{"id":"task-1"}"#), (200, body)]).await;
            let cli = Cli::try_parse_from([
                "hocket",
                "--server",
                &server.base,
                "submit",
                "--repo",
                repo.to_str().unwrap(),
                "--wait",
            ])
            .unwrap();
            let error = run_with_timing(cli, client(), Duration::from_secs(2), Duration::ZERO)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("valid task state"), "{error}");
            assert_eq!(server.task.await.unwrap().len(), 2);
        }
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[tokio::test]
    async fn trial_review_preserves_json_and_plain_text_http_errors() {
        for (status, body, detail) in [
            (401, r#"{"detail":"token required"}"#, "token required"),
            (503, "daemon unavailable", "daemon unavailable"),
        ] {
            let server = server(&[(status, body)]).await;
            let endpoint = reqwest::Url::parse(&format!("{}/mcp", server.base)).unwrap();
            let error = trial::review(&client(), &endpoint, "trial", "rev", "task")
                .await
                .expect_err("review must report the daemon error")
                .to_string();
            assert!(
                error.contains(&status.to_string()) && error.contains(detail),
                "{error}"
            );
            server.task.await.unwrap();
        }
    }

    #[tokio::test]
    async fn submit_wait_reports_polling_errors_from_the_daemon() {
        let repo = temp_repo();
        let test_server = server(&[
            (202, r#"{"id":"task-poll-error"}"#),
            (404, r#"{"detail":"task vanished"}"#),
        ])
        .await;
        let error = run_with_timing(
            cli(
                &test_server.base,
                Commands::Submit(SubmitArgs {
                    repo: repo.clone(),
                    base: "HEAD".into(),
                    commands: Vec::new(),
                    llm_provider: "mock".into(),
                    llm_wait_ms: 0,
                    keep_worktree: false,
                    idempotency_key: None,
                    wait: true,
                }),
            ),
            client(),
            Duration::from_secs(2),
            Duration::ZERO,
        )
        .await
        .expect_err("polling error must be reported");
        assert!(error.to_string().contains("task vanished"));
        test_server.task.await.expect("server task");
        let _ = std::fs::remove_dir_all(repo);
    }

    #[test]
    fn invalid_repo_is_rejected_before_network_io() {
        let result = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(run_with(
                cli(
                    "http://127.0.0.1:1",
                    Commands::Submit(SubmitArgs {
                        repo: PathBuf::from("/path/that/does/not/exist"),
                        base: "HEAD".into(),
                        commands: Vec::new(),
                        llm_provider: "mock".into(),
                        llm_wait_ms: 0,
                        keep_worktree: false,
                        idempotency_key: None,
                        wait: false,
                    }),
                ),
                client(),
            ));
        assert!(result
            .expect_err("missing repo")
            .to_string()
            .contains("cannot resolve"));
    }

    #[test]
    fn os_string_import_is_used_by_the_parser_contract() {
        let values: Vec<OsString> = vec!["hocket".into(), "metrics".into()];
        let parsed = Cli::try_parse_from(values).expect("parse os strings");
        assert!(matches!(parsed.command, Commands::Metrics));
        let _ = io::Result::<()>::Ok(());
    }
}
