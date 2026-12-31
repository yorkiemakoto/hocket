//! Durable, opt-in Git snapshots. The SQLite catalog owns visibility. A checkout
//! is disposable and never points back to the user's working directory.
mod build;
pub(crate) mod catalog;
mod cow;
mod objects;
#[cfg(target_os = "linux")]
mod retire;
pub mod trials;
use objects::Baseline;

#[derive(Default)]
pub(crate) struct CheckoutState {
    pub baseline: Option<Baseline>,
    pub build: Option<build::Key>,
    pub hint: Option<build::hot::Hint>,
    pub warming: Option<tokio::task::JoinHandle<Option<build::hot::Candidate>>>,
}

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::database::{storage, Database};
use crate::model::now_ms;
use crate::{
    HocketError as Error, PlainWorktreeBackend, Result, SchedulerConfig, TaskSpec, WorktreeBackend,
};

#[derive(Debug, Clone)]
pub struct WorkspaceConfig {
    pub root: PathBuf,
    pub max_workspaces: usize,
    /// Maximum distinct blob bytes in one history and logical bytes in one checkout.
    pub max_bytes: u64,
    pub ttl: Duration,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub base: String,
    pub head: String,
    pub expires_at_ms: u64,
    /// Distinct uncompressed blob bytes across this workspace’s retained history.
    pub retained_bytes: u64,
}

/// Apply the source change to an explicit destination revision. By default
/// the change starts at the source's pinned import, as for workspace diffs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceMerge {
    pub revision: String,
    pub onto_id: String,
    pub onto_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergedWorkspace {
    pub workspace: Workspace,
    /// The exact result, so clients can check a patch before applying it.
    pub tree: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceTask {
    pub revision: String,
    pub commands: Vec<String>,
    #[serde(default)]
    pub save: bool,
    #[serde(default)]
    pub include_new: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub id: String,
    pub revision: String,
    pub save: bool,
    pub include_new: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<Checkpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub revision: String,
    pub tree: String,
    /// Full logical checkout size, independent of incremental quota charges.
    pub bytes: u64,
    pub omitted_files: usize,
}

// Immutable after import. Every workspace owns its own refs and writable
// object directory. Only the pinned base and its disposable seed are shared.
struct SharedBase {
    id: String,
    commit: String,
    tree: String,
    bytes: u64,
    logical: u64,
}

pub(crate) type Charges = BTreeMap<gix::ObjectId, u64>;

// Keep bookkeeping out of the public task record and its serialized form.
pub(crate) struct Staged {
    pub checkpoint: Checkpoint,
    pub added: Charges,
    pub timing: SaveTiming,
}

pub(crate) struct SaveTiming {
    pub marker: Duration,
    pub scan: Duration,
    pub preparation: Duration,
    pub quota: Duration,
    pub tree: Duration,
    pub sync: Duration,
    pub writeback_files: usize,
    pub scan_files: usize,
    pub helper_files: usize,
}

impl WorkspaceTask {
    pub(crate) fn into_task(self, id: &str) -> Result<(TaskSpec, Binding)> {
        check_id(id)?;
        check_id(&self.revision)?;
        if !self.save && !self.include_new.is_empty() {
            return Err(invalid("include_new requires save=true"));
        }
        if self.include_new.len() > 128 {
            return Err(invalid("at most 128 additional files per save"));
        }
        for path in &self.include_new {
            objects::check_path(path)?;
        }
        // Never expose the private backing store as a task source.
        let mut spec = TaskSpec::new(format!("workspace:{id}"), &self.revision);
        spec.commands = self.commands;
        Ok((
            spec,
            Binding {
                id: id.into(),
                revision: self.revision,
                save: self.save,
                include_new: self.include_new,
                saved: None,
            },
        ))
    }
}

fn invalid(message: &str) -> Error {
    Error::InvalidSpec(message.into())
}

fn check_id(id: &str) -> Result<()> {
    if Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id) {
        Ok(())
    } else {
        Err(Error::MissingWorkspace)
    }
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

const MAINTENANCE_SLOTS: usize = 2;

// Directory clones create a full set of private inodes in one call.
// Under a burst the two maintenance workers can fall behind unlinking
// them. Bound extra removals by configured parallelism and host capacity.
#[cfg(any(target_os = "macos", test))]
fn extra_removals(cpu: usize, io: usize, host: usize) -> usize {
    cpu.min(io)
        .min(host / 2)
        .min(4)
        .saturating_sub(MAINTENANCE_SLOTS)
}

#[test]
fn retirement_respects_small_hosts_and_task_limits() {
    assert_eq!(extra_removals(16, 16, 4), 0);
    assert_eq!(extra_removals(16, 2, 12), 0);
    assert_eq!(extra_removals(1, 16, 12), 0);
    assert_eq!(extra_removals(3, 4, 8), 1);
    assert_eq!(extra_removals(64, 64, 64), 2);
}

// A helper can still be removing its last subtree after a foreground
// checkout starts. Keep it visible until it actually returns.
#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
struct OverlayPressure {
    foreground: std::sync::atomic::AtomicUsize,
    cleanup_helpers: std::sync::atomic::AtomicUsize,
}

#[cfg(any(target_os = "linux", test))]
struct OverlayActivity<'a>(&'a std::sync::atomic::AtomicUsize);

#[cfg(any(target_os = "linux", test))]
impl<'a> OverlayActivity<'a> {
    fn new(count: &'a std::sync::atomic::AtomicUsize) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self(count)
    }
}

#[cfg(any(target_os = "linux", test))]
impl Drop for OverlayActivity<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

pub(crate) struct Store {
    config: WorkspaceConfig,
    token: String,
    _lock: File,
    verifying: std::sync::Mutex<()>,
    roots: PlainWorktreeBackend,
    tasks: PlainWorktreeBackend,
    checkout_fs: gix::fs::Capabilities,
    clone_checkouts: bool,
    seeds: objects::cas::Seeds,
    builds: build::Cache,
    #[cfg(target_os = "linux")]
    cache: objects::cache::Cache,
    #[cfg(target_os = "linux")]
    overlay_pressure: Option<OverlayPressure>,
    // Short catalog operations use SQLite. Only diff/creation/removal need
    // this extra fence across filesystem operations. Admitted tasks have SQL pins.
    lifecycle: RwLock<()>,
    pub(crate) maintenance: Arc<tokio::sync::Semaphore>,
    #[cfg(target_os = "macos")]
    removals: Option<Arc<tokio::sync::Semaphore>>,
}

struct MergeTarget<'a> {
    dir: &'a Path,
    commit: &'a str,
    tree: &'a str,
}

impl Store {
    pub(crate) fn open(
        mut config: WorkspaceConfig,
        scheduler: &SchedulerConfig,
        database: &Path,
        min_free_bytes: Option<u64>,
    ) -> Result<Self> {
        if config.max_workspaces == 0 || config.max_bytes == 0 || config.ttl.is_zero() {
            return Err(invalid("workspace limits must be positive"));
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&config.root)?;
        let root = config.root.canonicalize()?;
        let db = std::path::absolute(database)?;
        let db_dir = db
            .parent()
            .ok_or_else(|| invalid("invalid database path"))?
            .canonicalize()?;
        if overlaps(&root, &scheduler.worktrees_root.canonicalize()?)
            || overlaps(&root, &scheduler.outputs_root.canonicalize()?)
            || db_dir.starts_with(&root)
            || database.canonicalize().is_ok_and(|p| p.starts_with(&root))
            || root.as_os_str().as_encoded_bytes().contains(&b'\n')
            || root.to_str().is_none()
            || fs::metadata(&root)?.permissions().mode() & 0o077 != 0
        {
            return Err(invalid("workspace root must be private (0700) and separate from outputs, worktrees and the database"));
        }
        let marker = root.join(".hocket-workspaces");
        if !marker.try_exists()? {
            if fs::read_dir(&root)?.next().is_some() {
                return Err(invalid("a new workspace root must be empty"));
            }
            let mut f = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&marker)?;
            f.write_all(Uuid::new_v4().to_string().as_bytes())?;
            f.sync_all()?;
            File::open(&root)?.sync_all()?;
        }
        if !marker.symlink_metadata()?.is_file() {
            return Err(invalid("invalid workspace root marker"));
        }
        let guard = File::open(&marker)?;
        guard.try_lock().map_err(storage)?;
        let token = fs::read_to_string(marker)?;
        check_id(&token)?;
        config.root = root.clone();
        let clone_checkouts = cow::supported(&root, &scheduler.worktrees_root)?;
        #[cfg(target_os = "macos")]
        let extra = extra_removals(
            scheduler.cpu_slots,
            scheduler.io_slots,
            std::thread::available_parallelism().map_or(1, usize::from),
        );
        Ok(Self {
            config,
            token,
            _lock: guard,
            verifying: std::sync::Mutex::new(()),
            #[cfg(target_os = "linux")]
            cache: Default::default(),
            #[cfg(target_os = "linux")]
            overlay_pressure: {
                use nix::sys::statfs::{statfs, OVERLAYFS_SUPER_MAGIC};
                statfs(&scheduler.worktrees_root)
                    .is_ok_and(|fs| fs.filesystem_type() == OVERLAYFS_SUPER_MAGIC)
                    .then(Default::default)
            },
            seeds: Default::default(),
            builds: build::Cache::new(min_free_bytes),
            clone_checkouts,
            #[cfg(target_os = "macos")]
            removals: (clone_checkouts && extra > 0)
                .then(|| Arc::new(tokio::sync::Semaphore::new(extra))),
            roots: PlainWorktreeBackend::new(root)?,
            tasks: PlainWorktreeBackend::new(&scheduler.worktrees_root)?,
            checkout_fs: gix::fs::Capabilities::probe_dir(&scheduler.worktrees_root),
            lifecycle: RwLock::new(()),
            maintenance: Arc::new(tokio::sync::Semaphore::new(MAINTENANCE_SLOTS)),
        })
    }

    fn dir(&self, id: &str) -> Result<PathBuf> {
        check_id(id)?;
        let dir = self.config.root.join(id);
        let _guard = crate::lock(&self.verifying);
        self.roots.verify(&dir)?;
        Ok(dir)
    }

    pub(crate) fn create(&self, db: &Database, repo: &Path, base_ref: &str) -> Result<Workspace> {
        TaskSpec::new(repo, base_ref).validate()?;
        let repo = repo
            .canonicalize()
            .map_err(|_| invalid("cannot open repository"))?;
        if overlaps(&repo, &self.config.root) {
            return Err(invalid("workspace root and repository must be disjoint"));
        }
        self.expire(db)?;
        let _guard = self.lifecycle.write().map_err(storage)?;
        db.check_count(self.config.max_workspaces)?;
        let (source, commit) = objects::resolve(&repo, base_ref, &self.config.root)?;
        self.create_locked(db, &source, commit, None, None)
    }

    pub(crate) fn fork(&self, db: &Database, id: &str, revision: &str) -> Result<Workspace> {
        self.expire(db)?;
        // Hold the same lifecycle guard as creation and retirement until the
        // new base reference is committed. A writer may publish a newer head,
        // but cannot mutate the selected tree.
        let _guard = self.lifecycle.write().map_err(storage)?;
        let (parent, tree) = db.revision(id, revision, false)?;
        db.check_count(self.config.max_workspaces)?;
        let (dir, _) = self.paths(db, &parent)?;
        let source = objects::open_store(&dir.join("store.git"))?;
        self.create_locked(db, &source, objects::oid(&parent.base)?, Some(&tree), None)
    }

    pub(crate) fn merge(
        &self,
        db: &Database,
        id: &str,
        spec: &WorkspaceMerge,
    ) -> Result<MergedWorkspace> {
        self.expire(db)?;
        // The selected revisions are immutable. Keep both stores and their
        // shared bases alive until the new workspace owns all its objects.
        let _guard = self.lifecycle.write().map_err(storage)?;
        let (source, theirs) = db.revision(id, &spec.revision, false)?;
        let (onto, ours) = db.revision(&spec.onto_id, &spec.onto_revision, false)?;
        let base = match &spec.base_revision {
            Some(rev) => db.revision(id, rev, false)?.1,
            None => source.base.clone(),
        };
        let (dst, _) = self.paths(db, &onto)?;
        self.merge_locked(
            db,
            &source,
            &base,
            &theirs,
            MergeTarget {
                dir: &dst,
                commit: &onto.base,
                tree: &ours,
            },
            None,
        )
    }

    fn merge_locked(
        &self,
        db: &Database,
        source: &Workspace,
        base: &str,
        theirs: &str,
        onto: MergeTarget<'_>,
        trial: Option<&trials::Origin>,
    ) -> Result<MergedWorkspace> {
        db.check_count(self.config.max_workspaces)?;
        let (src, _) = self.paths(db, source)?;
        let key = Uuid::new_v4().to_string();
        let scratch = self.roots.create(&src, &source.base, &key)?;
        let result = (|| {
            let (repo, commit, tree) = objects::merge(
                &scratch,
                &src,
                base,
                theirs,
                onto.dir,
                onto.commit,
                onto.tree,
            )?;
            if trial.is_some() && tree == onto.tree {
                return Err(Error::WorkspaceConflict("candidate already applied".into()));
            }
            let workspace = self.create_locked(db, &repo, commit, Some(&tree), trial)?;
            Ok(MergedWorkspace { workspace, tree })
        })();
        // Never turn a published result into a retry. Startup reconciliation
        // reclaims unpublished UUID directories after interrupted cleanup.
        if let Err(error) = self.roots.retire(&scratch) {
            tracing::warn!(%key, %error, "workspace merge scratch cleanup deferred");
        }
        result
    }

    fn create_locked(
        &self,
        db: &Database,
        source: &gix::Repository,
        commit: gix::ObjectId,
        selected: Option<&str>,
        trial: Option<&trials::Origin>,
    ) -> Result<Workspace> {
        let id = Uuid::new_v4().to_string();
        let repo = source.git_dir();
        let base_ref = commit.to_string();
        let dir = self.roots.create(repo, &base_ref, &id)?;
        let mut provisional = None;
        let result = (|| {
            let base = match db.shared_base(&base_ref)? {
                Some(found) => found,
                None => {
                    let key = Uuid::new_v4().to_string();
                    let path = self.roots.create(repo, &base_ref, &key)?;
                    provisional = Some(path.clone());
                    // This also upgrades a fork from a standalone v2 store
                    // using its own pinned commit, without the original repo.
                    let base = objects::import(
                        source,
                        commit,
                        &path,
                        key,
                        self.config.max_bytes,
                        self.clone_checkouts.then_some(&self.seeds),
                    )?;
                    let owners: Vec<_> = db
                        .cas_owners(base_ref.len())?
                        .iter()
                        .filter_map(|id| self.dir(id).ok())
                        .collect();
                    objects::cas::share(&path, &owners)?;
                    self.roots.sync_owned_tree(&path)?;
                    base
                }
            };
            if base.logical > self.config.max_bytes {
                return Err(Error::WorkspaceLimit("workspace base byte limit".into()));
            }
            let head = Uuid::new_v4().to_string();
            let (tree, added) = objects::attach(
                &dir,
                &self.dir(&base.id)?,
                &base,
                &head,
                selected.map(|tree| (source, tree)),
                self.config.max_bytes,
            )?;
            self.roots.sync_owned_tree(&dir)?;
            let ws = Workspace {
                id,
                base: base.commit.clone(),
                head,
                retained_bytes: base.bytes + added.values().sum::<u64>(),
                expires_at_ms: (u128::from(now_ms()) + self.config.ttl.as_millis())
                    .min(i64::MAX as u128) as u64,
            };
            db.create_workspace(&ws, &base, &tree, &added, trial)?;
            if selected.is_none() {
                self.builds
                    .register(self.config.root.join(&base.id), source.common_dir());
            }
            Ok(ws)
        })();
        // A failed commit may have reached disk. Reconcile both roots at startup.
        if result
            .as_ref()
            .is_err_and(|e| !matches!(e, Error::Storage(_)))
        {
            self.roots.retire(&dir)?;
            if let Some(path) = provisional {
                self.seeds.retire(&path);
                self.roots.retire(&path)?;
            }
        }
        result
    }

    // A workspace admitted before schema v3 has a self-contained Git store.
    fn paths(&self, db: &Database, ws: &Workspace) -> Result<(PathBuf, Option<PathBuf>)> {
        let dir = self.dir(&ws.id)?;
        let base = db.base_id(&ws.id)?.map(|id| self.dir(&id)).transpose()?;
        if let Some(path) = &base {
            objects::check_alternate(path, None)?;
        }
        objects::check_alternate(&dir, base.as_deref())?;
        Ok((dir, base))
    }

    pub(crate) fn diff(&self, db: &Database, id: &str, revision: &str) -> Result<String> {
        let _guard = self.lifecycle.read().map_err(storage)?;
        let (ws, tree) = db.revision(id, revision, false)?;
        let (dir, _) = self.paths(db, &ws)?;
        objects::diff(&dir, &ws.base, &tree)
    }

    pub(crate) fn remove(&self, db: &Database, id: &str) -> Result<()> {
        let _guard = self.lifecycle.write().map_err(storage)?;
        self.retire(db, id, false)
    }

    fn retire(&self, db: &Database, id: &str, expiry: bool) -> Result<()> {
        let (removed, unused) = db.retire(id, expiry)?;
        if removed {
            self.builds.forget_workspace(id);
            self.roots.retire(&self.config.root.join(id))?;
        }
        if let Some(base) = unused {
            check_id(&base)?;
            let path = self.config.root.join(base);
            #[cfg(target_os = "linux")]
            self.cache.retire(&path);
            self.builds.retire(&path);
            self.seeds.retire(&path);
            self.roots.retire(&path)?;
        }
        Ok(())
    }

    pub(crate) fn expire(&self, db: &Database) -> Result<()> {
        let _guard = self.lifecycle.write().map_err(storage)?;
        for id in db.expired()? {
            self.retire(db, &id, true)?;
        }
        Ok(())
    }

    pub(crate) fn restore(
        &self,
        db: &Database,
        task: &str,
        input: &Binding,
        commands: &[String],
    ) -> Result<(PathBuf, CheckoutState)> {
        let start = std::time::Instant::now();
        let (ws, tree) = db.revision(&input.id, &input.revision, true)?;
        let (dir, base) = self.paths(db, &ws)?;
        let plan = objects::plan(&dir, &tree)?;
        let key = base
            .as_deref()
            .filter(|_| input.include_new.is_empty() && plan.links.is_empty())
            .and_then(|base| self.builds.key(base, &tree, commands, &plan.files));
        let hint = if input.save && key.is_none() && input.include_new.is_empty() {
            self.builds.predict(&input.id, &tree)
        } else {
            None
        };
        let slot = key.as_ref().and_then(|key| self.builds.claim(key));
        let reused = slot.as_ref().and_then(|path| {
            let name = path.file_name()?.to_str()?;
            match self.tasks.create(&dir, &ws.base, name) {
                Ok(checkout) => Some(checkout),
                Err(_) => {
                    self.builds.release(path, false);
                    None
                }
            }
        });
        let warm = reused.is_some();
        let checkout = match reused {
            Some(path) => path,
            None if key.is_some() => self
                .tasks
                .create(&dir, &ws.base, &format!("build-{task}"))?,
            None => self.tasks.create(&dir, &ws.base, task)?,
        };
        let repo = checkout.join("repo");
        // A donor on a different commit can be retired independently.
        // Protect its identity through publication. Build cold on contention.
        let donor = warm.then(|| self.lifecycle.try_read().ok()).flatten();
        // The staging directory is a sibling of repo. Neither operation
        // sees partial files from the other, even if checkout fails.
        let (result, prepared) = std::thread::scope(|scope| {
            let helper = key.as_ref().filter(|_| donor.is_some()).and_then(|key| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, || self.builds.prepare(&checkout, key))
                    .ok()
            });
            let result =
                objects::checkout(&dir, &ws, plan, &repo, self, base.as_deref(), input.save);
            if let Ok(ready) = &result {
                tracing::debug!(target:"hocket::timing", task = %task,
                    checkout_us = ?start.elapsed().as_micros(), entries_us = ?ready.entries.as_micros(),
                    materialize_us = ?ready.materialize.as_micros(), setup_us = ?ready.setup.as_micros(),
                    "workspace checkout stages");
            }
            let prepared = helper.and_then(|handle| handle.join().ok().flatten());
            (result, prepared)
        });
        match result {
            Ok(ready) => {
                let build = key
                    .filter(|key| key.accepts(&repo))
                    .filter(|key| !prepared.is_some_and(|files| files.publish(&repo, key)));
                Ok((
                    repo,
                    CheckoutState {
                        baseline: ready.baseline,
                        build,
                        hint,
                        warming: None,
                    },
                ))
            }
            Err(e) => {
                drop(prepared);
                self.builds.release(&checkout, false);
                self.tasks.retire(&checkout)?;
                Err(e)
            }
        }
    }

    pub(crate) fn release_build(&self, path: &Path, completed: bool) {
        if let Some(root) = path.parent().filter(|root| is_build_slot(root)) {
            self.builds.release(root, completed);
        }
    }

    // Cleanup can run after the last workspace was deleted. Never recreate
    // a retired base. A slow/contended or invalid cache cannot fail the task.
    pub(crate) fn remember_build(&self, path: &Path, key: build::Key) {
        let Ok(_guard) = self.lifecycle.try_read() else {
            return;
        };
        let verified = {
            let _guard = crate::lock(&self.verifying);
            self.roots.verify(&key.base).is_ok()
        };
        if !verified
            || !path
                .parent()
                .is_some_and(|root| self.tasks.verify(root).is_ok())
        {
            return;
        }
        if let Err(error) = self.builds.remember(path, key, self.config.max_bytes) {
            tracing::debug!(%error,"skipped workspace build cache");
        }
    }

    pub(crate) fn stage(
        &self,
        db: &Database,
        task: &str,
        input: &Binding,
        path: &Path,
        baseline: Baseline,
    ) -> Result<Staged> {
        #[cfg(target_os = "linux")]
        let _save = self
            .overlay_pressure
            .as_ref()
            .filter(|_| baseline.large())
            .map(|pressure| OverlayActivity::new(&pressure.foreground));
        self.tasks
            .verify(path.parent().ok_or_else(|| invalid("invalid checkout"))?)?;
        let (ws, tree) = db.revision(&input.id, &input.revision, true)?;
        let (dir, base) = self.paths(db, &ws)?;
        let (revision, abandoned) = db.reserved_save(task, input)?;
        self.reconcile_save(db, &ws.id, &dir, abandoned.then_some(revision.as_str()))?;
        let context = objects::SaveContext::new(db, &ws, self, base.as_deref())?;
        objects::snapshot(
            &dir,
            &tree,
            path,
            &input.include_new,
            context,
            baseline,
            revision,
        )
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn take_idle_cache(&self) -> Option<impl Send + 'static> {
        self.cache.take_idle()
    }

    pub(crate) fn overlay_task_root(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.overlay_pressure.is_some();
        #[cfg(not(target_os = "linux"))]
        false
    }

    pub(crate) async fn cleanup_permit(
        &self,
        _disposal_only: bool,
    ) -> tokio::sync::OwnedSemaphorePermit {
        let normal = self.maintenance.clone().acquire_owned();
        #[cfg(target_os = "macos")]
        if let Some(extra) = self.removals.as_ref().filter(|_| _disposal_only) {
            // Keep saves, build-cache publication and warming on the original
            // gate. A waiting removal can take the first available permit.
            return tokio::select! {
                biased;
                result = normal => result.expect("cleanup gate"),
                result = extra.clone().acquire_owned() => result.expect("removal gate"),
            };
        }
        normal.await.expect("cleanup gate")
    }

    pub(crate) fn cleanup(&self, checkout: &Path) -> Result<()> {
        let root = checkout
            .parent()
            .ok_or_else(|| invalid("invalid checkout"))?;
        #[cfg(target_os = "linux")]
        if let Some(pressure) = &self.overlay_pressure {
            return self
                .tasks
                .retire_with(root, |dir| retire::prune(dir, pressure));
        }
        self.tasks.retire(root)
    }
}

pub(crate) fn is_build_slot(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|s| s.strip_prefix("build-"))
        .is_some_and(|id| check_id(id).is_ok())
}
