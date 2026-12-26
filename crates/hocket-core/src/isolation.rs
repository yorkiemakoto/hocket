use crate::error::Result;

/// Process isolation for one execution scope (a task).
///
/// The scope id is the task id, derived from the output directory name, because
/// CommandExecutor::run has a fixed signature.
pub trait IsolationBackend: Send + Sync {
    /// Create the isolation scope before any process is started.
    fn prepare(&self, scope: &str) -> Result<()>;
    /// Move a freshly spawned process into the scope.
    fn attach(&self, scope: &str, pid: u32) -> Result<()>;
    /// Kill every process still inside the scope.
    fn kill(&self, scope: &str) -> Result<()>;
}

/// The default backend: no isolation at all. CI and macOS run on this.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopBackend;

impl IsolationBackend for NoopBackend {
    fn prepare(&self, _scope: &str) -> Result<()> {
        Ok(())
    }

    fn attach(&self, _scope: &str, _pid: u32) -> Result<()> {
        Ok(())
    }

    fn kill(&self, _scope: &str) -> Result<()> {
        Ok(())
    }
}

/// Experimental cgroup v2 process tracking. Resource isolation is unimplemented.
///
/// Each command prepares its task directory and attaches the child after spawn.
/// This backend does not enable controllers, set CPU or memory limits, or remove
/// the directory at task end. It requires a writable cgroup v2 mount.
#[cfg(feature = "cgroup")]
#[derive(Debug, Clone)]
pub struct CgroupBackend {
    root: std::path::PathBuf,
}

#[cfg(feature = "cgroup")]
impl CgroupBackend {
    /// Default cgroup v2 mount point.
    pub fn default_root() -> std::path::PathBuf {
        std::path::PathBuf::from("/sys/fs/cgroup")
    }

    /// Use a custom cgroup v2 mount point.
    pub fn new(root: impl Into<std::path::PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn scope_dir(&self, scope: &str) -> std::path::PathBuf {
        self.root.join("hocket").join(scope)
    }

    fn ensure_v2(&self) -> Result<()> {
        if self.root.join("cgroup.controllers").exists() {
            Ok(())
        } else {
            Err(crate::error::HocketError::Unsupported(format!(
                "cgroup v2 is not mounted at {}",
                self.root.display()
            )))
        }
    }
}

#[cfg(feature = "cgroup")]
impl IsolationBackend for CgroupBackend {
    fn prepare(&self, scope: &str) -> Result<()> {
        self.ensure_v2()?;
        std::fs::create_dir_all(self.scope_dir(scope))?;
        Ok(())
    }

    fn attach(&self, scope: &str, pid: u32) -> Result<()> {
        std::fs::write(self.scope_dir(scope).join("cgroup.procs"), pid.to_string())?;
        Ok(())
    }

    fn kill(&self, scope: &str) -> Result<()> {
        let dir = self.scope_dir(scope);
        let kill_file = dir.join("cgroup.kill");
        if kill_file.exists() {
            std::fs::write(&kill_file, "1")?;
            return Ok(());
        }
        // Older kernels without cgroup.kill: signal every member explicitly.
        let members = std::fs::read_to_string(dir.join("cgroup.procs"))?;
        for line in members.lines() {
            if let Ok(pid) = line.trim().parse::<i32>() {
                let _ = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(pid),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_backend_accepts_everything() {
        let backend = NoopBackend;
        backend.prepare("task-1").expect("prepare");
        backend.attach("task-1", 42).expect("attach");
        backend.kill("task-1").expect("kill");
    }

    #[cfg(feature = "cgroup")]
    #[test]
    fn cgroup_backend_reports_missing_mount() {
        assert_eq!(
            CgroupBackend::default_root(),
            std::path::PathBuf::from("/sys/fs/cgroup")
        );
        let backend = CgroupBackend::new("/nonexistent-cgroup-root");
        let err = backend.prepare("task-1").expect_err("must fail");
        assert!(matches!(err, crate::error::HocketError::Unsupported(_)));
    }

    #[cfg(feature = "cgroup")]
    #[test]
    fn cgroup_backend_uses_the_v2_file_protocol() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("cgroup.controllers"), "cpu").expect("controllers");
        let backend = CgroupBackend::new(dir.path());
        backend.prepare("task-1").expect("prepare");
        backend.attach("task-1", 42).expect("attach");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hocket/task-1/cgroup.procs")).expect("procs"),
            "42"
        );
        std::fs::write(dir.path().join("hocket/task-1/cgroup.kill"), "").expect("kill file");
        backend.kill("task-1").expect("cgroup.kill");

        std::fs::remove_file(dir.path().join("hocket/task-1/cgroup.kill")).expect("remove kill");
        std::fs::write(
            dir.path().join("hocket/task-1/cgroup.procs"),
            "not-a-pid\n999999999\n",
        )
        .expect("members");
        backend.kill("task-1").expect("member fallback");
    }
}
