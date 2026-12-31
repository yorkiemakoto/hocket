//! Admission is serialized with replay. Filesystem cleanup precedes deletion
//! of the durable row, so a crash can only leave more work for the next sweep.
use std::collections::HashSet;
use std::io::ErrorKind;

use super::*;
use crate::PlainWorktreeBackend;

/// Optional policies shared by all task submission paths.
#[derive(Debug, Clone, Default)]
pub struct TaskLimits {
    /// Total queued and executing tasks, including suspended tasks.
    pub max_in_flight: Option<usize>,
    /// All task records including retained results and quarantined tasks.
    pub max_tasks: Option<usize>,
    /// Retain terminal records, retry keys and artifacts for at least this long.
    /// None disables collection, including for previously recorded expirations.
    pub retention: Option<Duration>,
    /// Minimum available bytes on each configured storage volume at admission.
    pub min_free_bytes: Option<u64>,
}

impl TaskLimits {
    pub(super) fn disk_roots(
        &self,
        config: &SchedulerConfig,
        database: Option<&Path>,
        workspaces: Option<&WorkspaceConfig>,
    ) -> Result<Vec<PathBuf>> {
        if self.max_in_flight == Some(0)
            || self.max_tasks == Some(0)
            || self.retention.is_some_and(|ttl| ttl.as_millis() == 0)
            || self.min_free_bytes == Some(0)
        {
            return Err(HocketError::InvalidSpec(
                "task limits must be positive".into(),
            ));
        }
        if self.min_free_bytes.is_none() {
            return Ok(Vec::new());
        }
        let mut roots = vec![config.worktrees_root.clone(), config.outputs_root.clone()];
        if let Some(path) = database.and_then(Path::parent) {
            roots.push(if path.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                path.to_owned()
            });
        }
        if let Some(ws) = workspaces {
            roots.push(ws.root.clone());
        }
        Ok(roots)
    }
}

impl TaskScheduler {
    pub(super) fn check_capacity(&self) -> Result<()> {
        let limits = &self.inner.limits;
        let counts = self.inner.store.counts();
        if limits
            .max_in_flight
            .is_some_and(|limit| counts.active >= limit)
        {
            return Err(HocketError::TaskLimit("max-in-flight"));
        }
        if limits.max_tasks.is_some_and(|limit| counts.total >= limit) {
            return Err(HocketError::TaskLimit("max-tasks"));
        }
        if let Some(min) = limits.min_free_bytes {
            for path in &self.inner.disk_roots {
                let fs = nix::sys::statvfs::statvfs(path).map_err(|_| HocketError::DiskPressure)?;
                if u128::from(fs.blocks_available()) * u128::from(fs.fragment_size())
                    < u128::from(min)
                {
                    return Err(HocketError::DiskPressure);
                }
            }
        }
        Ok(())
    }

    pub(super) async fn create_outputs(&self, id: &str) -> Result<PathBuf> {
        let root = &self.inner.config.outputs_root;
        let path = if self.inner.limits.retention.is_some() {
            // Reuse the existing paired ownership markers and directory identity
            // checks. An id-shaped pathname alone never authorizes deletion.
            let root = root.clone();
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || {
                PlainWorktreeBackend::new(root)?.create(Path::new("."), "", &id)
            })
            .await
            .map_err(storage)??
        } else {
            let path = root.join(id);
            tokio::fs::create_dir_all(&path).await?;
            path
        };
        self.inner
            .store
            .update(id, |task| task.output_dir = Some(path.clone()))?;
        Ok(path)
    }

    pub(super) fn quarantine(&self, id: &str) {
        let _ = self
            .inner
            .store
            .update(id, |task| task.retention = Some(TaskRetention::Quarantined));
    }

    // Only one sweep runs at a time. Never hold the admission or retry lock
    // across directory walks, Git operations or worktree locks.
    pub(super) fn reap(&self) -> Result<()> {
        let expired = self.inner.store.expired(now_ms());
        for batch in expired.chunks(64) {
            let mut retired = HashSet::new();
            for id in batch {
                self.check_storage()?;
                // Workspace results are published before checkout teardown.
                if lock(&self.inner.lifecycle).running.contains_key(id) {
                    continue;
                }
                let Some(task) = self.task(id) else { continue };
                match self.retire_artifacts(&task) {
                    Ok(()) => {
                        retired.insert(id.as_str());
                    }
                    Err(error) => tracing::warn!(task = %id, %error, "task cleanup deferred"),
                }
            }
            if retired.is_empty() {
                continue;
            }
            let mut keys = lock(&self.inner.retries);
            self.check_storage()?;
            if let Some(db) = &self.inner.database {
                db.forget(&retired, self.inner.workspaces.is_some())?;
            }
            keys.retain(|_, id| !retired.contains(id.as_str()));
            for id in retired {
                self.inner.store.forget(id);
            }
        }
        Ok(())
    }

    fn retire_artifacts(&self, task: &Task) -> Result<()> {
        let config = &self.inner.config;
        if let Some(path) = &task.worktree_path {
            let expected = config.worktrees_root.canonicalize()?.join(&task.id);
            if task.workspace.is_some() {
                let (store, db) = self.workspace_store()?;
                if *path == expected.join("repo") {
                    store.cleanup(path)?;
                } else if path.parent().is_some_and(|slot| {
                    slot.parent() == expected.parent()
                        && crate::workspace::is_build_slot(slot)
                        && *path == slot.join("repo")
                }) {
                    // Completed tasks release this name only after removing
                    // their cleanup row. A later build may already own it.
                    if task.state != TaskState::Completed || db.cleanup_pending(&task.id)? {
                        store.cleanup(path)?;
                    }
                } else {
                    return Err(HocketError::WorktreeOwnership(
                        "workspace root changed".into(),
                    ));
                }
            } else {
                if *path != expected {
                    return Err(HocketError::WorktreeOwnership("task root changed".into()));
                }
                match path.symlink_metadata() {
                    Ok(_) => self.inner.backends.worktree.remove(path)?,
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        crate::worktree::retire_missing(&task.spec.repo, path)?;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if let Some(path) = &task.output_dir {
            let root = config.outputs_root.canonicalize()?;
            if *path != root.join(&task.id) {
                return Err(HocketError::WorktreeOwnership("output root changed".into()));
            }
            PlainWorktreeBackend::new(root)?.retire(path)?;
        }
        Ok(())
    }
}
