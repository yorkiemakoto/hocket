use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Child;

use crate::error::{HocketError, Result};
use crate::isolation::IsolationBackend;

mod limits;
pub use limits::CommandLimits;

/// Outcome of one command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    /// The command string that was executed.
    pub command: String,
    /// Exit code, or None on a signal or a timeout.
    pub exit_code: Option<i32>,
    /// Whether the command or its output streams exceeded the deadline.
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
    /// Combined persisted output budget, also applied to LLM output and
    /// singleflight followers. Executors must enforce this on their own writes.
    fn max_log_bytes(&self) -> Option<u64> {
        None
    }

    /// Execute in the worktree using the task id as the isolation scope.
    /// Append stdout and stderr to stdout.log and stderr.log in output_dir.
    async fn run(
        &self,
        scope: &str,
        worktree: &Path,
        command: &str,
        output_dir: &Path,
        timeout: Duration,
    ) -> Result<CommandResult>;

    /// A checkpoint can only follow a foreground group with no known
    /// surviving writers. Custom executors must explicitly opt into this.
    #[allow(unused_variables)]
    async fn run_workspace(
        &self,
        scope: &str,
        worktree: &Path,
        command: &str,
        output_dir: &Path,
        timeout: Duration,
    ) -> Result<CommandResult> {
        Err(HocketError::Unsupported(
            "executor does not support workspace tasks".into(),
        ))
    }
}

/// Policy for repository access and command execution.
pub trait CommandPolicy: Send + Sync {
    /// Select the source path immediately before accessing a repository.
    /// The original spec remains unchanged for retry comparisons.
    fn resolve_repo<'a>(&self, repo: &'a Path) -> Result<std::borrow::Cow<'a, Path>> {
        Ok(std::borrow::Cow::Borrowed(repo))
    }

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
    limits: limits::PreparedLimits,
    isolation: Arc<dyn IsolationBackend>,
    max_output_bytes: usize,
    max_log_bytes: Option<u64>,
}

impl TokioCommandExecutor {
    /// Captured stdout and stderr are capped at this many bytes each.
    pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024;

    /// Build an executor that reports process membership to the given backend.
    pub fn new(isolation: Arc<dyn IsolationBackend>) -> Self {
        Self {
            limits: limits::PreparedLimits::default(),
            isolation,
            max_output_bytes: Self::DEFAULT_MAX_OUTPUT_BYTES,
            max_log_bytes: None,
        }
    }

    /// Lower the soft and hard limits for all task commands, including the
    /// shell fallback and workspace tasks. An invalid setting fails startup.
    pub fn with_limits(mut self, limits: CommandLimits) -> io::Result<Self> {
        self.limits = limits::PreparedLimits::new(limits)?;
        Ok(self)
    }

    /// Bound the on-disk sum of both command logs and the LLM response.
    pub fn with_max_log_bytes(mut self, bytes: Option<u64>) -> Self {
        self.max_log_bytes = bytes;
        self
    }

    /// Override the per stream capture cap.
    pub fn with_max_output_bytes(mut self, bytes: usize) -> Self {
        self.max_output_bytes = bytes;
        self
    }
}

#[async_trait]
impl CommandExecutor for TokioCommandExecutor {
    fn max_log_bytes(&self) -> Option<u64> {
        self.max_log_bytes
    }

    async fn run(
        &self,
        scope: &str,
        worktree: &Path,
        command: &str,
        output_dir: &Path,
        timeout: Duration,
    ) -> Result<CommandResult> {
        self.execute(scope, worktree, command, output_dir, timeout, false)
            .await
    }

    async fn run_workspace(
        &self,
        scope: &str,
        worktree: &Path,
        command: &str,
        output_dir: &Path,
        timeout: Duration,
    ) -> Result<CommandResult> {
        self.execute(scope, worktree, command, output_dir, timeout, true)
            .await
    }
}

impl TokioCommandExecutor {
    async fn execute(
        &self,
        scope: &str,
        worktree: &Path,
        command: &str,
        output_dir: &Path,
        timeout: Duration,
        foreground: bool,
    ) -> Result<CommandResult> {
        self.isolation.prepare(scope)?;
        // Commands change cwd, and the daemon accepts relative output roots.
        // Keep user configuration outside the checkout and local to this task.
        let home = std::path::absolute(output_dir)?.join("home");
        tokio::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&home)
            .await?;

        let started = Instant::now();
        let argv = plain_argv(command);
        let mut child = match spawn(&argv, command, worktree, &home, &self.limits) {
            Ok(child) => child,
            // The shell resolves what this process cannot see and reports a
            // missing program as exit 127, so it decides whenever the direct
            // execve fails.
            Err(_) if argv.is_some() => spawn(&None, command, worktree, &home, &self.limits)
                .map_err(|err| HocketError::Command(format!("failed to spawn sh: {err}")))?,
            Err(err) => return Err(HocketError::Command(format!("failed to spawn sh: {err}"))),
        };
        if let Some(pid) = child.id() {
            if let Err(err) = self.isolation.attach(scope, pid) {
                kill_process_group(pid);
                let _ = child.kill().await;
                return Err(err);
            }
        }

        let group = ProcessGroup::new(child, scope, self.isolation.as_ref());
        let process_group = group.pid;
        let (status, stdout, stderr) = group
            .capture(
                timeout.saturating_sub(started.elapsed()),
                self.max_output_bytes,
            )
            .await?;

        if foreground && status.is_some() {
            use nix::sys::signal::killpg;
            use nix::unistd::Pid;
            let pid = process_group
                .ok_or_else(|| HocketError::UncertainCheckout("missing process group".into()))?;
            if killpg(Pid::from_raw(pid as i32), None) != Err(nix::errno::Errno::ESRCH) {
                kill_process_group(pid);
                return Err(HocketError::UncertainCheckout(
                    "command group still present after exit".into(),
                ));
            }
        }
        let result = CommandResult {
            command: command.to_string(),
            exit_code: status.and_then(|status| status.code()),
            timed_out: status.is_none(),
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            stdout: String::from_utf8_lossy(&stdout.bytes).into_owned(),
            stderr: String::from_utf8_lossy(&stderr.bytes).into_owned(),
            output_truncated: stdout.truncated || stderr.truncated,
        };
        append_limited(output_dir, &result, self.max_log_bytes).await?;
        Ok(result)
    }
}

// Keep the original group id even after wait() reaps the leader. Descendants
// may still hold the pipes, and cancellation must still reach them.
struct ProcessGroup<'a> {
    pid: Option<u32>,
    child: Option<Child>,
    scope: &'a str,
    isolation: &'a dyn IsolationBackend,
}

impl<'a> ProcessGroup<'a> {
    fn new(child: Child, scope: &'a str, isolation: &'a dyn IsolationBackend) -> Self {
        Self {
            pid: child.id(),
            child: Some(child),
            scope,
            isolation,
        }
    }

    async fn capture(
        mut self,
        timeout: Duration,
        cap: usize,
    ) -> Result<(Option<ExitStatus>, CapturedOutput, CapturedOutput)> {
        let child = self.child.as_mut().expect("child is only taken on drop");
        // Keep partial output outside the future. At the deadline both readers
        // are dropped, even if a writer has left the process group.
        let mut out = CapturedOutput::default();
        let mut err = CapturedOutput::default();
        let capture = async {
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("child stdout was not piped"))?;
            let stderr = child
                .stderr
                .take()
                .ok_or_else(|| io::Error::other("child stderr was not piped"))?;
            let wait = async {
                let status = child.wait().await?;
                tracing::debug!(target: "hocket::timing", task = self.scope,
                    exit_ns = ?std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos(),
                    "command reaped");
                Ok::<_, io::Error>(status)
            };
            tokio::try_join!(
                wait,
                out.read_capped(stdout, cap),
                err.read_capped(stderr, cap)
            )
        };
        let status = match tokio::time::timeout(timeout, capture).await {
            Ok(Ok((status, (), ()))) => {
                self.pid = None;
                Some(status)
            }
            Ok(Err(error)) => {
                let _ = self.kill_and_reap().await;
                return Err(HocketError::Command(format!(
                    "failed to capture command: {error}"
                )));
            }
            Err(_) => {
                self.kill_and_reap().await?;
                None
            }
        };
        Ok((status, out, err))
    }

    fn kill(&mut self) {
        if let Some(pid) = self.pid.take() {
            kill_process_group(pid);
            let _ = self.isolation.kill(self.scope);
        }
    }

    async fn kill_and_reap(&mut self) -> io::Result<()> {
        self.kill();
        if let Some(child) = &mut self.child {
            child.kill().await?;
        }
        Ok(())
    }
}

impl Drop for ProcessGroup<'_> {
    fn drop(&mut self) {
        self.kill();
        // A cancelled future cannot await the direct child. Signal it now and
        // hand off only the wait, never the pipe readers.
        if let Some(mut child) = self.child.take().filter(|child| child.id().is_some()) {
            let _ = child.start_kill();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let _ = child.wait().await;
                });
            }
        }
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
pub(crate) fn plain_argv(command: &str) -> Option<Vec<String>> {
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
    home: &Path,
    limits: &limits::PreparedLimits,
) -> std::io::Result<tokio::process::Child> {
    let mut cmd = match argv {
        Some(argv) => {
            let mut cmd = tokio::process::Command::new(&argv[0]);
            cmd.args(&argv[1..]);
            cmd
        }
        None => {
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.arg("-c").arg(command);
            cmd
        }
    };
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("LANG", "C")
        .current_dir(worktree)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Own process group, so a timeout can kill the whole tree.
    cmd.process_group(0);
    limits.install(&mut cmd);
    cmd.spawn()
}

/// Append one command section to output_dir/stdout.log and stderr.log.
///
/// The executor calls this for the process it started; singleflight joiners
/// call it to persist the shared result into their own output directory.
pub async fn append_command_output(output_dir: &Path, result: &CommandResult) -> Result<()> {
    append_limited(output_dir, result, None).await
}

// Each task has a private output directory and a single sequential writer.
// Check the exact formatted size before writing either stream.
pub(crate) async fn check_log_budget(dir: &Path, limit: Option<u64>, extra: usize) -> Result<()> {
    let Some(limit) = limit else { return Ok(()) };
    let mut bytes = extra as u64;
    for name in ["stdout.log", "stderr.log", "llm.txt"] {
        match tokio::fs::metadata(dir.join(name)).await {
            Ok(meta) => bytes = bytes.saturating_add(meta.len()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    if bytes > limit {
        return Err(HocketError::Command(format!(
            "task log budget exceeded ({limit} bytes)"
        )));
    }
    Ok(())
}

pub(crate) async fn append_limited(
    output_dir: &Path,
    result: &CommandResult,
    limit: Option<u64>,
) -> Result<()> {
    tokio::fs::create_dir_all(output_dir).await?;
    let header = format!(
        "=== command: {} | exit: {} | timed_out: {} | duration_ms: {} ===\n",
        result.command.replace('\r', "\\r").replace('\n', "\\n"),
        result
            .exit_code
            .map_or_else(|| "signal".to_string(), |code| code.to_string()),
        result.timed_out,
        result.duration_ms
    );
    let section_size = |body: &str| {
        header.len() + body.len() + usize::from(!body.is_empty() && !body.ends_with('\n'))
    };
    check_log_budget(
        output_dir,
        limit,
        section_size(&result.stdout) + section_size(&result.stderr),
    )
    .await?;
    append_section(&output_dir.join("stdout.log"), &header, &result.stdout).await?;
    append_section(&output_dir.join("stderr.log"), &header, &result.stderr).await?;
    Ok(())
}

async fn append_section(path: &Path, header: &str, body: &str) -> Result<()> {
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await?;
    file.write_all(header.as_bytes()).await?;
    file.write_all(body.as_bytes()).await?;
    if !body.is_empty() && !body.ends_with('\n') {
        file.write_all(b"\n").await?;
    }
    file.flush().await?;
    Ok(())
}

#[derive(Default)]
struct CapturedOutput {
    bytes: Vec<u8>,
    truncated: bool,
}

impl CapturedOutput {
    async fn read_capped(
        &mut self,
        mut reader: impl AsyncRead + Unpin,
        cap: usize,
    ) -> io::Result<()> {
        let mut chunk = [0u8; 8192];
        loop {
            let read = reader.read(&mut chunk).await?;
            if read == 0 {
                return Ok(());
            }
            let take = (cap - self.bytes.len()).min(read);
            self.bytes.extend_from_slice(&chunk[..take]);
            self.truncated |= take < read;
        }
    }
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
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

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

    // Re-run just this test in a disposable process. Only synthetic values
    // can reach the commands and their logs, even on a regression.
    #[cfg(unix)]
    fn in_isolated_process(test: &str) -> bool {
        if std::env::var("HOCKET_EXEC_TEST_MARKER").as_deref() == Ok(test) {
            return true;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("exec::tests::{test}")])
            .current_dir(&root)
            .env_clear()
            .env("HOCKET_EXEC_TEST_MARKER", test)
            .env("HOME", &root)
            .env("XDG_CONFIG_HOME", &root)
            .env("LANG", "POSIX")
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains(test), "{stdout}");
        false
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn task_environment_is_built_from_scratch() {
        const TEST: &str = "task_environment_is_built_from_scratch";
        if !in_isolated_process(TEST) {
            return;
        }

        let parent = std::env::current_dir().unwrap();
        std::os::unix::fs::symlink("/bin/sh", "parent-only-tool").unwrap();
        let home = parent.join("out/home");
        std::fs::create_dir("worktree").unwrap();
        let executor = executor();
        let run = |command| {
            executor.run(
                "task-1",
                Path::new("worktree"),
                command,
                Path::new("out"),
                Duration::from_secs(10),
            )
        };

        let direct = run("env").await.unwrap();
        assert_eq!(direct.exit_code, Some(0));
        let mut vars: Vec<_> = direct.stdout.lines().collect();
        vars.sort_unstable();
        assert_eq!(
            vars,
            [
                format!("HOME={}", home.display()),
                "LANG=C".into(),
                "PATH=/usr/bin:/bin".into()
            ]
        );

        let shell = run(r#"COLOR=blue sh -c '
            test -d "$HOME" &&
            test -z "${HOCKET_EXEC_TEST_MARKER+x}${XDG_CONFIG_HOME+x}" &&
            printf "%s\n" "$HOME" "$PATH" "$LANG" "$COLOR"
        '"#)
        .await
        .unwrap();
        assert_eq!(shell.exit_code, Some(0));
        assert_eq!(
            shell.stdout,
            format!("{}\n/usr/bin:/bin\nC\nblue\n", home.display())
        );

        // Neither the direct lookup nor its shell fallback may find a
        // program installed only on the parent's PATH.
        assert_eq!(run("parent-only-tool").await.unwrap().exit_code, Some(127));
        assert_eq!(std::env::var("HOCKET_EXEC_TEST_MARKER").unwrap(), TEST);
        assert_eq!(std::env::var_os("HOME").unwrap(), parent);
    }

    #[tokio::test]
    async fn missing_program_falls_back_to_the_shell() {
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");

        let result = executor()
            .run(
                "task-1",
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
                "task-1",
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
                "task-1",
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
                "task-1",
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
                "task-1",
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
    async fn timeout_kills_background_writers_after_the_shell_exits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let output = dir.path().join("out");
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            executor().run(
                "task-1",
                dir.path(),
                "printf before; printf warning >&2; (sleep 1; touch escaped; sleep 4) &",
                &output,
                Duration::from_millis(200),
            ),
        )
        .await
        .expect("must not wait for the background writer")
        .expect("command runs");

        assert!(result.timed_out);
        assert_eq!(result.exit_code, None);
        assert_eq!(result.stdout, "before");
        assert_eq!(result.stderr, "warning");
        for (log, body) in [("stdout.log", "before\n"), ("stderr.log", "warning\n")] {
            let text = std::fs::read_to_string(output.join(log)).expect("log");
            assert!(text.contains("timed_out: true"));
            assert!(text.ends_with(body));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!dir.path().join("escaped").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn deadline_drops_a_pipe_held_outside_the_process_group() {
        use std::io::Write;
        use std::os::fd::OwnedFd;

        // Other tests can fork while the pipe is open and briefly hold a
        // copy of the reader until exec, racing the BrokenPipe assertion.
        if !in_isolated_process("deadline_drops_a_pipe_held_outside_the_process_group") {
            return;
        }

        // Keep the writer here to model a descendant in a different session.
        // Killing the command group cannot cause EOF on this pipe.
        let (reader, mut writer) = io::pipe().expect("pipe");
        writer.write_all(b"abcdef").expect("write");
        let dir = tempfile::tempdir().unwrap();
        let mut child = spawn(
            &None,
            "printf err >&2",
            dir.path(),
            dir.path(),
            &Default::default(),
        )
        .expect("spawn");
        let stdout = std::process::ChildStdout::from(OwnedFd::from(reader));
        child.stdout = Some(tokio::process::ChildStdout::from_std(stdout).expect("stdout"));
        let group = ProcessGroup::new(child, "task-1", &NoopBackend);
        let (status, out, err) = tokio::time::timeout(
            Duration::from_secs(2),
            group.capture(Duration::from_millis(200), 3),
        )
        .await
        .expect("the open writer must not extend the deadline")
        .expect("capture");
        assert!(status.is_none());
        assert_eq!(out.bytes, b"abc");
        assert!(out.truncated);
        assert_eq!(err.bytes, b"err");
        assert!(!err.truncated);
        assert_eq!(
            writer.write(b"x").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[tokio::test]
    async fn output_is_capped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let executor = TokioCommandExecutor::new(Arc::new(NoopBackend)).with_max_output_bytes(16);
        let result = executor
            .run(
                "task-1",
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
        let mut output = CapturedOutput::default();
        output
            .read_capped(bytes.as_slice(), 16)
            .await
            .expect("read");
        assert_eq!(output.bytes.len(), 16);
        assert!(output.truncated);
    }

    #[tokio::test]
    async fn append_output_formats_signal_and_newline_boundaries() {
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
        .await
        .expect("append output");
        let stdout = std::fs::read_to_string(dir.path().join("stdout.log")).expect("stdout");
        assert!(stdout.contains("exit: signal"));
        assert!(stdout.ends_with("without newline\n"));
        let stderr = std::fs::read_to_string(dir.path().join("stderr.log")).expect("stderr");
        assert!(stderr.contains("timed_out: true"));
    }

    #[tokio::test]
    async fn budget_counts_formatted_sections_and_preserves_both_previous_logs() {
        let dir = tempfile::tempdir().unwrap();
        let result = CommandResult {
            command: "example".into(),
            exit_code: Some(0),
            timed_out: false,
            duration_ms: 1,
            stdout: "one".into(),
            stderr: "two\n".into(),
            output_truncated: false,
        };
        let logs =
            || ["stdout.log", "stderr.log"].map(|f| std::fs::read(dir.path().join(f)).unwrap());
        append_limited(dir.path(), &result, None).await.unwrap();
        let first = logs();
        let size = first.iter().map(|log| log.len() as u64).sum::<u64>();
        assert!(append_limited(dir.path(), &result, Some(2 * size - 1))
            .await
            .is_err());
        assert_eq!(first, logs());
        append_limited(dir.path(), &result, Some(2 * size))
            .await
            .unwrap();
        assert_eq!(first.map(|log| log.repeat(2)), logs());
        assert!(check_log_budget(dir.path(), Some(2 * size), 1)
            .await
            .is_err());
    }

    #[test]
    fn policy_allows_everything_by_default() {
        assert!(AllowAllPolicy.check("rm -rf /").is_ok());
    }

    struct TestIsolation {
        fail_prepare: AtomicBool,
        fail_attach: AtomicBool,
        pid: AtomicU32,
        kills: AtomicUsize,
    }

    impl TestIsolation {
        fn new() -> Self {
            Self {
                fail_prepare: AtomicBool::new(false),
                fail_attach: AtomicBool::new(false),
                pid: AtomicU32::new(0),
                kills: AtomicUsize::new(0),
            }
        }
    }

    impl IsolationBackend for TestIsolation {
        fn prepare(&self, scope: &str) -> Result<()> {
            assert_eq!(scope, "task-1");
            if self.fail_prepare.load(Ordering::SeqCst) {
                Err(HocketError::Unsupported("prepare failed".into()))
            } else {
                Ok(())
            }
        }

        fn attach(&self, scope: &str, pid: u32) -> Result<()> {
            assert_eq!(scope, "task-1");
            self.pid.store(pid, Ordering::SeqCst);
            if self.fail_attach.load(Ordering::SeqCst) {
                Err(HocketError::Unsupported("attach failed".into()))
            } else {
                Ok(())
            }
        }

        fn kill(&self, scope: &str) -> Result<()> {
            assert_eq!(scope, "task-1");
            self.kills.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[cfg(unix)]
    fn reaped(isolation: &TestIsolation) -> bool {
        use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
        let pid = isolation.pid.load(Ordering::SeqCst);
        assert_ne!(pid, 0);
        kill(Pid::from_raw(pid as i32), None) == Err(Errno::ESRCH)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn capture_error_reaps_the_child_before_returning() {
        let isolation = TestIsolation::new();
        let dir = tempfile::tempdir().unwrap();
        let mut child = spawn(
            &None,
            "exec sleep 10",
            dir.path(),
            dir.path(),
            &Default::default(),
        )
        .expect("spawn");
        isolation.attach("task-1", child.id().unwrap()).unwrap();
        child.stderr.take();
        let group = ProcessGroup::new(child, "task-1", &isolation);
        let result = group.capture(Duration::from_secs(1), 16).await;
        assert!(matches!(result, Err(HocketError::Command(_))));
        assert_eq!(isolation.kills.load(Ordering::SeqCst), 1);
        assert!(reaped(&isolation));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn aborting_a_command_reaps_the_shell() {
        let dir = tempfile::tempdir().expect("tempdir");
        let isolation = Arc::new(TestIsolation::new());
        let executor = TokioCommandExecutor::new(isolation.clone());
        let path = dir.path().to_owned();
        let task = tokio::spawn(async move {
            executor
                .run(
                    "task-1",
                    &path,
                    "sleep 10 & echo ready > ready; wait",
                    &path.join("logs"),
                    Duration::from_secs(30),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !dir.path().join("ready").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            assert_eq!(isolation.kills.load(Ordering::SeqCst), 1);
            while !reaped(&isolation) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("shell must be reaped after abort");
    }

    #[tokio::test]
    async fn isolation_failures_are_returned_and_timeout_notifies_the_backend() {
        let dir = tempfile::tempdir().expect("tempdir");
        let isolation = Arc::new(TestIsolation::new());
        let executor = TokioCommandExecutor::new(isolation.clone());
        isolation.fail_prepare.store(true, Ordering::SeqCst);
        let error = executor
            .run(
                "task-1",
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
                "task-1",
                dir.path(),
                "sleep 5",
                &dir.path().join("attach-output"),
                Duration::from_secs(1),
            )
            .await
            .expect_err("attach failure");
        assert!(matches!(error, HocketError::Unsupported(_)));
        #[cfg(unix)]
        assert!(reaped(&isolation));

        isolation.fail_attach.store(false, Ordering::SeqCst);
        let result = executor
            .run(
                "task-1",
                dir.path(),
                "sleep 5",
                &dir.path().join("timeout-output"),
                Duration::from_millis(20),
            )
            .await
            .expect("timeout is an execution result");
        assert!(result.timed_out);
        assert_eq!(isolation.kills.load(Ordering::SeqCst), 1);
        #[cfg(unix)]
        assert!(reaped(&isolation));
    }

    #[tokio::test]
    async fn a_missing_working_directory_reports_shell_spawn_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let error = executor()
            .run(
                "task-1",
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
