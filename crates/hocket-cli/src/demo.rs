//! Run the real workspace scheduler without a server or changes to the caller's checkout.
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use hocket_core::workspace::{WorkspaceConfig, WorkspaceTask};
use hocket_core::{
    AllowAllPolicy, Backends, GixBackend, MockLlmClient, NoopBackend, SchedulerConfig,
    TaskScheduler, TaskState, TokioCommandExecutor,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MARKER: &str = ".hocket-demo-trial";

#[derive(Debug, clap::Args)]
pub struct Options {
    /// Use a trusted local Git root's committed HEAD instead of a generated fixture.
    #[arg(long, value_name = "DIR")]
    repo: Option<PathBuf>,
    /// Number of copies per side. Allow disk room for this many full checkouts.
    #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u32).range(1..=32))]
    copies: u32,
}

pub async fn run(options: Options) -> Result<()> {
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let temp = tempfile::Builder::new()
        .prefix("hocket-demo-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("source");
    let copies = options.copies;
    let head = prepare(&source, options.repo.as_deref())?;
    println!("Base commit {}  |  Copies per side: {copies}", &head[..12]);

    let store = root.join("hocket");
    let checkouts = store.join("checkouts");
    let scheduler = TaskScheduler::start_with_workspaces(
        SchedulerConfig::new(&checkouts, store.join("outputs")),
        Backends {
            worktree: Arc::new(GixBackend::new(&checkouts)?),
            executor: Arc::new(TokioCommandExecutor::new(Arc::new(NoopBackend))),
            llm: Arc::new(MockLlmClient::new()),
            policy: Arc::new(AllowAllPolicy),
        },
        store.join("tasks.db"),
        Some(WorkspaceConfig {
            root: store.join("spaces"),
            max_workspaces: copies as usize,
            max_bytes: 1 << 30,
            ttl: Duration::from_secs(3600),
        }),
    )
    .await?;
    let result = tokio::select! {
        biased;
        _ = interrupt.recv() => Err("demo interrupted".into()),
        result = trials(&scheduler, &source, &head, copies) => result,
    };
    scheduler.shutdown().await;
    result?;
    scheduler.check_storage()?;
    drop(scheduler);
    // Ownership metadata survives cleanup and counts toward the measured total.
    for entry in fs::read_dir(checkouts)? {
        if entry?.file_name() != ".hocket-owners" {
            return Err("private checkouts remain after shutdown".into());
        }
    }
    let hocket = kib(&store)?;
    let git = git_worktrees(&source, &root.join("git"), &head, copies, &mut interrupt).await?;
    temp.close()?;

    println!("\nIdle storage after verification");
    println!("  Git worktrees       {git:>10} KiB");
    println!("  Hocket workspaces   {hocket:>10} KiB");
    println!("{}", difference(git, hocket));
    println!(
        "Measured with du -sk, excluding the input repository. Shared blocks may count twice."
    );
    println!("Hocket recreates files on demand. All demo files removed.");
    Ok(())
}

fn difference(git: u64, hocket: u64) -> String {
    if git == hocket {
        return "Both used the same space.".into();
    }
    let change = git.abs_diff(hocket);
    let direction = if hocket < git { "less" } else { "more" };
    let percent = 100.0 * change as f64 / git as f64;
    format!("Hocket used {change} KiB {direction} ({percent:.1}%).")
}

fn command(name: &str, cwd: &Path) -> Command {
    let mut cmd = Command::new(name);
    cmd.current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null());
    cmd
}

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = command("git", cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-c", "core.hooksPath=/dev/null", "-c", "gc.auto=0"])
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git {}: {e}", args[0]))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn prepare(source: &Path, repo: Option<&Path>) -> Result<String> {
    fs::create_dir(source)?;
    if let Some(repo) = repo {
        // Even Git's worktree registrations belong to a throwaway local clone.
        // Never run worktree add/remove, prune, or checkout in the user's repo.
        println!("Using committed HEAD only. Uncommitted files are excluded.");
        let path = repo
            .canonicalize()
            .map_err(|e| format!("cannot open --repo {}: {e}", repo.display()))?;
        if !path.is_dir() {
            return Err("--repo must be a local Git repository directory".into());
        }
        let path = path.to_str().ok_or("--repo must be a UTF-8 path")?;
        git(
            source,
            &[
                "clone",
                "--local",
                "--shared",
                "--no-checkout",
                "--no-tags",
                "--",
                path,
                ".",
            ],
        )?;
    } else {
        println!(
            "Using a generated Git fixture (64 text files). Try --repo . for your own repository."
        );
        git(source, &["init", "--quiet"])?;
        for file in 0..64 {
            let mut data = String::new();
            for line in 0..512 {
                data.push_str(&format!("record {file:02}/{line:03}\n"));
            }
            fs::write(source.join(format!("records-{file}.txt")), data)?;
        }
        git(source, &["add", "."])?;
        git(
            source,
            &[
                "-c",
                "user.name=Hocket",
                "-c",
                "user.email=demo@example.invalid",
                "commit",
                "--quiet",
                "-m",
                "Demo fixture",
            ],
        )?;
    }
    let head = git(source, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    if !git(source, &["ls-tree", "--name-only", &head, "--", MARKER])?.is_empty() {
        return Err(format!("choose a repository without {MARKER}").into());
    }
    Ok(head)
}

async fn git_worktrees(
    source: &Path,
    dir: &Path,
    head: &str,
    copies: u32,
    interrupt: &mut tokio::signal::unix::Signal,
) -> Result<u64> {
    println!("Git     Checking the same edits in detached worktrees...");
    fs::create_dir(dir)?;
    for i in 1..=copies {
        let tree = dir.join(i.to_string());
        tokio::select! {
            biased;
            _ = interrupt.recv() => return Err("demo interrupted".into()),
            _ = tokio::task::yield_now() => {}
        }
        git(
            source,
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                tree.to_str().ok_or("temporary directory must be UTF-8")?,
                head,
            ],
        )?;
        let marker = tree.join(MARKER);
        writeln!(fs::File::create_new(&marker)?, "trial-{i}")?;
        if fs::read_to_string(marker)? != format!("trial-{i}\n") {
            return Err("unexpected worktree contents".into());
        }
    }
    Ok(kib(dir)? + kib(&source.join(".git/worktrees"))?)
}

fn kib(dir: &Path) -> Result<u64> {
    let out = command("du", dir).args(["-sk", "."]).output()?;
    if !out.status.success() {
        return Err(format!("du -sk failed for {}", dir.display()).into());
    }
    let size = std::str::from_utf8(&out.stdout)?
        .split_whitespace()
        .next()
        .ok_or("no du output")?
        .parse()?;
    if size == 0 {
        return Err("du reported zero allocated space".into());
    }
    Ok(size)
}

async fn trials(s: &TaskScheduler, source: &Path, head: &str, copies: u32) -> Result<()> {
    println!("Hocket  Importing one base and saving independent revisions...");
    let base = s.create_workspace(source, head)?;
    let mut saved = Vec::new();
    for i in 1..=copies {
        let w = if i == 1 {
            base.clone()
        } else {
            s.fork_workspace(&base.id, &base.head)?
        };
        let task = WorkspaceTask {
            revision: w.head,
            commands: vec![format!("set -C; echo trial-{i} > {MARKER}")],
            save: true,
            include_new: vec![MARKER.into()],
        };
        let edit = run_task(s, &w.id, task).await?;
        let revision = edit
            .workspace
            .and_then(|w| w.saved)
            .ok_or("missing saved revision")?
            .revision;
        saved.push((w.id, revision, i));
    }

    println!("Hocket  Reopening and checking each saved edit...");
    for (id, revision, i) in saved {
        let check = WorkspaceTask {
            revision,
            commands: vec![format!(
                "read -r line < {MARKER} && test \"$line\" = trial-{i}"
            )],
            save: false,
            include_new: vec![],
        };
        run_task(s, &id, check).await?;
    }
    Ok(())
}

async fn run_task(
    s: &TaskScheduler,
    workspace: &str,
    task: WorkspaceTask,
) -> Result<hocket_core::Task> {
    let id = s.submit_workspace(workspace, task, None)?;
    s.wait_for_state(&id, TaskState::Completed, Duration::from_secs(120))
        .await
        .map_err(|error| {
            s.task(&id)
                .and_then(|t| t.error)
                .unwrap_or_else(|| error.to_string())
                .into()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_growth_and_savings_against_git() {
        assert_eq!(difference(400, 300), "Hocket used 100 KiB less (25.0%).");
        assert_eq!(difference(200, 300), "Hocket used 100 KiB more (50.0%).");
        assert_eq!(difference(100, 100), "Both used the same space.");
    }
}
