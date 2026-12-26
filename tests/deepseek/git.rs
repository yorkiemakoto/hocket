//! Private one-file repository for the validation tests only.
use std::{fs, io, path::PathBuf, process::Command, sync::Arc, time::Duration};

use hocket_core::{CommandExecutor, NoopBackend, TokioCommandExecutor};
use tempfile::TempDir;

use super::provider::Outcome;

// Hocket clears the environment and supplies a private HOME, PATH and LANG.
// Disable Git's machine-wide configuration as well, including in the timed check.
pub const CHECK: &str = "/usr/bin/env GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null git -C fixture diff --quiet HEAD -- README.md";

pub struct Repo {
    root: TempDir,
    pub path: PathBuf,
}

impl Repo {
    pub fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let path = root.path().join("repo");
        fs::create_dir(&home)?;
        fs::create_dir(&path)?;
        let git = |args: &[&str]| -> io::Result<()> {
            let output = Command::new("git")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &home)
                .env("LANG", "C")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&path)
                .args(args)
                .output()?;
            if !output.status.success() {
                return Err(io::Error::other("fixture setup failed"));
            }
            Ok(())
        };
        git(&["init", "--quiet", "--initial-branch=main", "--template="])?;
        git(&["config", "--local", "user.email", "hocket@example.com"])?;
        git(&["config", "--local", "user.name", "Hocket Test"])?;
        fs::write(path.join("README.md"), "hocket\n")?;
        git(&["add", "README.md"])?;
        git(&["commit", "--quiet", "-m", "init"])?;
        Ok(Self {
            root,
            path: path.canonicalize()?,
        })
    }

    pub async fn check(&self) -> Outcome<()> {
        let cwd = self.root.path().join("check");
        fs::create_dir(&cwd).map_err(|_| "Git preflight directory")?;
        std::os::unix::fs::symlink(&self.path, cwd.join("fixture"))
            .map_err(|_| "Git preflight link")?;
        let result = TokioCommandExecutor::new(Arc::new(NoopBackend))
            .run(
                "preflight",
                &cwd,
                CHECK,
                &self.root.path().join("out"),
                Duration::from_secs(30),
            )
            .await
            .map_err(|_| "Git preflight executor")?;
        if result.timed_out || result.exit_code != Some(0) {
            return Err("Git preflight failed");
        }
        Ok(())
    }
}
