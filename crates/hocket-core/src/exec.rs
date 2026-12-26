use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::error::{HocketError, Result};
use crate::isolation::IsolationBackend;

/// Outcome of one command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    /// The command string that was executed.
    pub command: String,
    /// Exit code, or None when the process was killed by a signal.
    pub exit_code: Option<i32>,
    /// Whether the command exceeded its timeout and was killed.
    pub timed_out: bool,
    /// Wall clock duration in milliseconds.
    pub duration_ms: u64,
    /// Captured standard output, capped by the executor.
    pub stdout: String,
    /// Captured standard error, capped by the executor.
    pub stderr: String,
    /// Whether stdout or stderr was truncated at the cap.
    pub output_truncated: bool,
}

/// Runs one command inside a worktree and persists its output.
#[async_trait]
pub trait CommandExecutor: Send + Sync {
    /// Execute the command with the worktree as working directory, appending
    /// stdout and stderr to output_dir/stdout.log and output_dir/stderr.log.
    async fn run(
        &self,
        worktree: &Path,
        command: &str,
        output_dir: &Path,
        timeout: Duration,
    ) -> Result<CommandResult>;
}

/// Seam for shell parsing and command allow-listing. The MVP default allows
/// everything; a brush-parser based policy can be plugged in later.
pub trait CommandPolicy: Send + Sync {
    /// Reject a command before it is executed.
    fn check(&self, command: &str) -> Result<()>;
}

/// Default policy: allow every command.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllPolicy;

impl CommandPolicy for AllowAllPolicy {
    fn check(&self, _command: &str) -> Result<()> {
        Ok(())
    }
}

/// Default executor: own process group, killed on timeout or cancellation.
pub struct TokioCommandExecutor {
    isolation: Arc<dyn IsolationBackend>,
    max_output_bytes: usize,
}

impl TokioCommandExecutor {
    /// Captured stdout and stderr are capped at this many bytes each.
    pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024;

    /// Build an executor that reports process membership to the given backend.
    pub fn new(isolation: Arc<dyn IsolationBackend>) -> Self {
        Self {
            isolation,
            max_output_bytes: Self::DEFAULT_MAX_OUTPUT_BYTES,
        }
    }

    /// Override the per stream capture cap.
    pub fn with_max_output_bytes(mut self, bytes: usize) -> Self {
        self.max_output_bytes = bytes;
        self
    }
}

#[async_trait]
impl CommandExecutor for TokioCommandExecutor {
    async fn run(
        &self,
        worktree: &Path,
        command: &str,
        output_dir: &Path,
        timeout: Duration,
    ) -> Result<CommandResult> {
        let scope = scope_id(output_dir);
        self.isolation.prepare(&scope)?;
        tokio::fs::create_dir_all(output_dir).await?;

        let started = Instant::now();
        let argv = plain_argv(command);
        let mut child = match spawn(&argv, command, worktree) {
            Ok(child) => child,
            // The shell resolves what this process cannot see and reports a
            // missing program as exit 127, so it decides whenever the direct
            // execve fails.
            Err(_) if argv.is_some() => spawn(&None, command, worktree)
                .map_err(|err| HocketError::Command(format!("failed to spawn sh: {err}")))?,
            Err(err) => return Err(HocketError::Command(format!("failed to spawn sh: {err}"))),
        };
        let pid = child.id();
        if let Some(pid) = pid {
            if let Err(err) = self.isolation.attach(&scope, pid) {
                kill_process_group(pid);
                let _ = child.kill().await;
                return Err(err);
            }
        }

        let mut group = ProcessGroup {
            pid,
            scope: &scope,
            isolation: self.isolation.as_ref(),
        };
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HocketError::Command("child stdout was not piped".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| HocketError::Command("child stderr was not piped".into()))?;
        let cap = self.max_output_bytes;
        // Poll the pipes here so cancelling the command also drops both
        // readers. Descendants can keep the pipes open after the shell exits.
        let mut timed_out = false;
        let (status, (out_buf, out_truncated), (err_buf, err_truncated)) = {
            let capture = async {
                tokio::try_join!(
                    child.wait(),
                    read_capped(stdout, cap),
                    read_capped(stderr, cap)
                )
            };
            tokio::pin!(capture);
            match tokio::time::timeout(timeout, &mut capture).await {
                Ok(result) => result,
                Err(_) => {
                    timed_out = true;
                    group.kill();
                    capture.await
                }
            }
        }
        .map_err(|err| HocketError::Command(format!("failed to capture command: {err}")))?;
        group.pid = None;

        let result = CommandResult {
            command: command.to_string(),
            exit_code: if timed_out { None } else { status.code() },
            timed_out,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            stdout: String::from_utf8_lossy(&out_buf).into_owned(),
            stderr: String::from_utf8_lossy(&err_buf).into_owned(),
            output_truncated: out_truncated || err_truncated,
        };
        append_command_output(output_dir, &result)?;
        Ok(result)
    }
}

// Tokio's kill_on_drop covers the direct child only. Keep the group armed
// until both the child and its output streams have finished.
struct ProcessGroup<'a> {
    pid: Option<u32>,
    scope: &'a str,
    isolation: &'a dyn IsolationBackend,
}

impl ProcessGroup<'_> {
    fn kill(&mut self) {
        if let Some(pid) = self.pid.take() {
            kill_process_group(pid);
            let _ = self.isolation.kill(self.scope);
        }
    }
}

impl Drop for ProcessGroup<'_> {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Shell builtins and reserved words. A command that starts with one of
/// these keeps running through `sh -c`: `sh -c pwd` prints the logical path
/// while `/bin/pwd` prints the physical one, and most of the others have no
/// binary at all. `true` and `false` are deliberately absent: they do
/// nothing but exit, so the binary is indistinguishable from the builtin.
const SHELL_RESERVED: &[&str] = &[
    ".", ":", "[", "alias", "bg", "break", "case", "cd", "command", "continue", "do", "done",
    "echo", "elif", "else", "esac", "eval", "exec", "exit", "export", "fg", "fi", "for",
    "function", "getopts", "hash", "if", "in", "jobs", "kill", "local", "printf", "pwd", "read",
    "readonly", "return", "select", "set", "shift", "source", "test", "then", "time", "times",
    "trap", "type", "ulimit", "umask", "unalias", "unset", "until", "wait", "while",
];

/// Split a command that needs no shell into its argv.
///
/// Splitting on spaces and tabs is exactly what the shell does when the
/// command holds no quotes, expansions, redirections, operators or
/// newlines, so the argv is identical and one `sh` start is saved.
fn plain_argv(command: &str) -> Option<Vec<String>> {
    // A newline separates commands for the shell; only spaces and tabs
    // split fields.
    if command
        .chars()
        .any(|c| c.is_whitespace() && c != ' ' && c != '\t')
    {
        return None;
    }
    let argv: Vec<String> = command
        .split_ascii_whitespace()
        .map(str::to_string)
        .collect();
    let program = argv.first()?;
    // A leading `NAME=value` is an assignment to the shell, not a program.
    if program.contains('=') || SHELL_RESERVED.contains(&program.as_str()) {
        return None;
    }
    if !argv.iter().all(|token| token.chars().all(is_plain_word)) {
        return None;
    }
    Some(argv)
}

/// Characters the shell passes through untouched: no quoting, no
/// expansion, no globbing, no redirection, no operator.
fn is_plain_word(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '_' | '-' | '.' | '/' | ',' | ':' | '@' | '%' | '+' | '=')
}

/// Spawn the command, preferring a direct execve when `argv` is `Some`.
fn spawn(
    argv: &Option<Vec<String>>,
    command: &str,
    worktree: &Path,
) -> std::io::Result<tokio::process::Child> {
    let mut cmd = match argv {
        Some(argv) => {
            let mut cmd = tokio::process::Command::new(&argv[0]);
            cmd.args(&argv[1..]);
            cmd
        }
        None => {
            let mut cmd = tokio::process::Command::new("sh");
            cmd.arg("-c").arg(command);
            cmd
        }
    };
    cmd.current_dir(worktree)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Own process group, so a timeout can kill the whole tree.
    cmd.process_group(0);
    cmd.spawn()
}

/// Append one command section to output_dir/stdout.log and stderr.log.
///
/// The executor calls this for the process it started; singleflight joiners
/// call it to persist the shared result into their own output directory.
pub fn append_command_output(output_dir: &Path, result: &CommandResult) -> Result<()> {
    std::fs::create_dir_all(output_dir)?;
    let header = format!(
        "=== command: {} | exit: {} | timed_out: {} | duration_ms: {} ===\n",
        result.command,
        result
            .exit_code
            .map_or_else(|| "signal".to_string(), |code| code.to_string()),
        result.timed_out,
        result.duration_ms
    );
    append_section(&output_dir.join("stdout.log"), &header, &result.stdout)?;
    append_section(&output_dir.join("stderr.log"), &header, &result.stderr)?;
    Ok(())
}

/// Isolation scope id for an output directory: its final component, which the
/// scheduler sets to the task id.
pub fn scope_id(output_dir: &Path) -> String {
    output_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".to_string())
}

fn append_section(path: &Path, header: &str, body: &str) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(header.as_bytes())?;
    file.write_all(body.as_bytes())?;
    if !body.is_empty() && !body.ends_with('\n') {
        file.write_all(b"\n")?;
    }
    Ok(())
}

async fn read_capped<R: AsyncRead + Unpin>(
    mut reader: R,
    cap: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        if buf.len() < cap {
            let room = cap - buf.len();
            let take = room.min(read);
            buf.extend_from_slice(&chunk[..take]);
            if take < read {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((buf, truncated))
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    use nix::sys::signal::{killpg, Signal};
    use nix::unistd::Pid;
    if let Ok(pid) = i32::try_from(pid) {
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isolation::NoopBackend;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn executor() -> TokioCommandExecutor {
        TokioCommandExecutor::new(Arc::new(NoopBackend))
    }

    #[test]
    fn plain_commands_skip_the_shell() {
        assert_eq!(plain_argv("true"), Some(vec!["true".to_string()]));
        assert_eq!(
            plain_argv("cargo test --lib"),
            Some(vec![
                "cargo".to_string(),
                "test".to_string(),
                "--lib".to_string()
            ])
        );
        assert_eq!(
            plain_argv("  /usr/bin/git   status --porcelain "),
            Some(vec![
                "/usr/bin/git".to_string(),
                "status".to_string(),
                "--porcelain".to_string()
            ])
        );
    }

    #[test]
    fn shell_syntax_and_builtins_stay_on_the_shell() {
        for command in [
            "",
            "   ",
            "echo hi",
            "echo a > out",
            "a && b",
            "a | b",
            "a; b",
            "echo $HOME",
            "echo 'x'",
            "echo \"x\"",
            "ls *.rs",
            "ls ~",
            "FOO=bar cmd",
            "cd /tmp",
            "exit 3",
            "pwd",
            "printf x",
            "test -f x",
            "[ -f x ]",
            "if true",
            "time ls",
            "echo `date`",
            "echo $(date)",
            "echo a\\ b",
            "cmd # comment",
            "echo a\necho b",
        ] {
            assert_eq!(
                plain_argv(command),
                None,
                "{command:?} must stay on the shell"
            );
        }
    }

    #[tokio::test]
    async fn missing_program_falls_back_to_the_shell() {
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");

        let result = executor()
            .run(
                &worktree,
                "hocket-no-such-program",
                &dir.path().join("out"),
                Duration::from_secs(10),
            )
            .await
            .expect("the shell reports the failure");
        assert_eq!(result.exit_code, Some(127));
        assert!(
            result.stderr.contains("not found"),
            "stderr: {}",
            result.stderr
        );
    }

    #[tokio::test]
    async fn quoted_arguments_keep_their_spacing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");

        let result = executor()
            .run(
                &worktree,
                "echo \"a  b\"",
                &dir.path().join("out"),
                Duration::from_secs(10),
            )
            .await
            .expect("command runs");
        assert_eq!(result.stdout, "a  b\n", "quotes stay the shell's job");
    }

    #[tokio::test]
    async fn fast_path_matches_shell_field_splitting() {
        if !Path::new("/bin/echo").exists() {
            eprintln!("SKIPPED: no /bin/echo on this host");
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");

        let result = executor()
            .run(
                &worktree,
                "/bin/echo a  b",
                &dir.path().join("out"),
                Duration::from_secs(10),
            )
            .await
            .expect("command runs");
        assert_eq!(result.stdout, "a b\n");
    }

    #[tokio::test]
    async fn runs_command_and_persists_output() {
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("wt");
        let output = dir.path().join("out").join("task-1");
        std::fs::create_dir_all(&worktree).expect("worktree dir");

        let result = executor()
            .run(
                &worktree,
                "echo hello-hocket; echo oops >&2; pwd",
                &output,
                Duration::from_secs(10),
            )
            .await
            .expect("command runs");

        assert_eq!(result.exit_code, Some(0));
        assert!(!result.timed_out);
        assert!(result.stdout.contains("hello-hocket"));
        assert!(result.stderr.contains("oops"));
        assert!(result.stdout.contains("wt"));

        let stdout_log = std::fs::read_to_string(output.join("stdout.log")).expect("stdout.log");
        let stderr_log = std::fs::read_to_string(output.join("stderr.log")).expect("stderr.log");
        assert!(stdout_log.contains("hello-hocket"));
        assert!(stdout_log.contains("=== command:"));
        assert!(stderr_log.contains("oops"));
    }

    #[tokio::test]
    async fn non_zero_exit_is_reported() {
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let result = executor()
            .run(
                &worktree,
                "exit 3",
                &dir.path().join("out"),
                Duration::from_secs(10),
            )
            .await
            .expect("command runs");
        assert_eq!(result.exit_code, Some(3));
    }

    #[tokio::test]
    async fn timeout_kills_the_process_group() {
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let marker = dir.path().join("marker");

        let result = executor()
            .run(
                &worktree,
                &format!("sleep 5 & sleep 5; touch {}", marker.display()),
                &dir.path().join("out"),
                Duration::from_millis(200),
            )
            .await
            .expect("command runs");

        assert!(result.timed_out);
        assert_eq!(result.exit_code, None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!marker.exists(), "the command must not have finished");
    }

    #[tokio::test]
    async fn output_is_capped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let executor = TokioCommandExecutor::new(Arc::new(NoopBackend)).with_max_output_bytes(16);
        let result = executor
            .run(
                &worktree,
                "printf '0123456789abcdefghijklmnopqrstuvwxyz'",
                &dir.path().join("out"),
                Duration::from_secs(10),
            )
            .await
            .expect("command runs");
        assert_eq!(result.stdout.len(), 16);
        assert!(result.output_truncated);
    }

    #[tokio::test]
    async fn read_capped_marks_later_chunks_after_the_cap() {
        let bytes = vec![b'x'; 16 * 1024];
        let mut reader: &[u8] = &bytes;
        let (captured, truncated) = read_capped(&mut reader, 16).await.expect("read");
        assert_eq!(captured.len(), 16);
        assert!(truncated);
    }

    #[test]
    fn append_output_formats_signal_and_newline_boundaries() {
        let dir = tempfile::tempdir().expect("tempdir");
        append_command_output(
            dir.path(),
            &CommandResult {
                command: "sleep".into(),
                exit_code: None,
                timed_out: true,
                duration_ms: 4,
                stdout: "without newline".into(),
                stderr: String::new(),
                output_truncated: false,
            },
        )
        .expect("append output");
        let stdout = std::fs::read_to_string(dir.path().join("stdout.log")).expect("stdout");
        assert!(stdout.contains("exit: signal"));
        assert!(stdout.ends_with("without newline\n"));
        let stderr = std::fs::read_to_string(dir.path().join("stderr.log")).expect("stderr");
        assert!(stderr.contains("timed_out: true"));
    }

    #[test]
    fn scope_id_uses_final_component() {
        assert_eq!(scope_id(Path::new("/tmp/outputs/task-9")), "task-9");
        assert_eq!(scope_id(Path::new("/")), "unknown");
    }

    #[test]
    fn policy_allows_everything_by_default() {
        assert!(AllowAllPolicy.check("rm -rf /").is_ok());
    }

    struct TestIsolation {
        fail_prepare: AtomicBool,
        fail_attach: AtomicBool,
        kills: AtomicUsize,
    }

    impl TestIsolation {
        fn new() -> Self {
            Self {
                fail_prepare: AtomicBool::new(false),
                fail_attach: AtomicBool::new(false),
                kills: AtomicUsize::new(0),
            }
        }
    }

    impl IsolationBackend for TestIsolation {
        fn prepare(&self, _scope: &str) -> Result<()> {
            if self.fail_prepare.load(Ordering::SeqCst) {
                Err(HocketError::Unsupported("prepare failed".into()))
            } else {
                Ok(())
            }
        }

        fn attach(&self, _scope: &str, _pid: u32) -> Result<()> {
            if self.fail_attach.load(Ordering::SeqCst) {
                Err(HocketError::Unsupported("attach failed".into()))
            } else {
                Ok(())
            }
        }

        fn kill(&self, _scope: &str) -> Result<()> {
            self.kills.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn isolation_failures_are_returned_and_timeout_notifies_the_backend() {
        let dir = tempfile::tempdir().expect("tempdir");
        let isolation = Arc::new(TestIsolation::new());
        let executor = TokioCommandExecutor::new(isolation.clone());
        isolation.fail_prepare.store(true, Ordering::SeqCst);
        let error = executor
            .run(
                dir.path(),
                "true",
                &dir.path().join("prepare-output"),
                Duration::from_secs(1),
            )
            .await
            .expect_err("prepare failure");
        assert!(matches!(error, HocketError::Unsupported(_)));

        isolation.fail_prepare.store(false, Ordering::SeqCst);
        isolation.fail_attach.store(true, Ordering::SeqCst);
        let error = executor
            .run(
                dir.path(),
                "sleep 5",
                &dir.path().join("attach-output"),
                Duration::from_secs(1),
            )
            .await
            .expect_err("attach failure");
        assert!(matches!(error, HocketError::Unsupported(_)));

        isolation.fail_attach.store(false, Ordering::SeqCst);
        let result = executor
            .run(
                dir.path(),
                "sleep 5",
                &dir.path().join("timeout-output"),
                Duration::from_millis(20),
            )
            .await
            .expect("timeout is an execution result");
        assert!(result.timed_out);
        assert_eq!(isolation.kills.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_missing_working_directory_reports_shell_spawn_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let error = executor()
            .run(
                &dir.path().join("does-not-exist"),
                "hocket-no-such-program",
                &dir.path().join("output"),
                Duration::from_secs(1),
            )
            .await
            .expect_err("both direct and shell spawns should fail");
        assert!(error.to_string().contains("failed to spawn sh"));
    }

    #[cfg(unix)]
    #[test]
    fn invalid_process_group_ids_are_ignored() {
        // A conversion failure exercises the defensive branch without sending
        // a signal to the current process group.
        kill_process_group(u32::MAX);
    }
}
