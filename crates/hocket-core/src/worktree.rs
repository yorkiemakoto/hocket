use std::fs;
use std::io::ErrorKind;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::error::{HocketError, Result};

mod ownership;
mod revision;
use ownership::{registration, reserve, Reservation, STATE_DIR};

/// Creates and removes the isolated worktree of a task.
pub trait WorktreeBackend: Send + Sync {
    /// Check the source without creating a worktree. Backends that do not
    /// consume a repository (e.g. plain directories) need no extra checks.
    fn validate_source(&self, _repo: &Path, _base_ref: &str) -> Result<()> {
        Ok(())
    }

    /// Provision an admitted task. Backends that discover parent repositories
    /// must ensure the submitted root still names a repository after queueing.
    fn create_from_root(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        self.create(repo, base_ref, task_id)
    }

    /// Create a worktree for the task and return its path. On error, roll back
    /// this attempt before returning so another backend can retry safely.
    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf>;
    /// Remove a worktree previously created by this backend.
    fn remove(&self, path: &Path) -> Result<()>;
}

/// Which worktree implementation to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeKind {
    /// gix first, git CLI if gix fails.
    Auto,
    /// gix only.
    Gix,
    /// git CLI only.
    GitCli,
    /// Plain directories, no git. Test and CI double.
    Plain,
}

impl WorktreeKind {
    /// Parse a backend name: auto, gix, git-cli or plain.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "auto" => Some(Self::Auto),
            "gix" => Some(Self::Gix),
            "git-cli" | "git" => Some(Self::GitCli),
            "plain" => Some(Self::Plain),
            _ => None,
        }
    }
}

/// Build a worktree backend rooted at the given directory.
pub fn build_worktree_backend(kind: WorktreeKind, root: &Path) -> Result<Arc<dyn WorktreeBackend>> {
    Ok(match kind {
        WorktreeKind::Gix => Arc::new(GixBackend::new(root)?),
        WorktreeKind::GitCli => Arc::new(GitCliBackend::new(root)?),
        WorktreeKind::Plain => Arc::new(PlainWorktreeBackend::new(root)?),
        WorktreeKind::Auto => Arc::new(FallbackWorktreeBackend::new(
            Arc::new(GixBackend {
                native_fallback: true,
                ..GixBackend::new(root)?
            }),
            Arc::new(GitCliBackend::new(root)?),
        )),
    })
}

fn prepare_root(root: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    Ok(std::fs::canonicalize(root)?)
}

fn check_repo_directory(repo: &Path) -> Result<()> {
    let read_error = |err: std::io::Error| match err.kind() {
        ErrorKind::NotFound
        | ErrorKind::PermissionDenied
        | ErrorKind::NotADirectory
        | ErrorKind::InvalidInput
        | ErrorKind::InvalidFilename => {
            HocketError::InvalidSpec(format!("cannot read repo {}: {err}", repo.display()))
        }
        _ => HocketError::Io(err),
    };
    // Opening "." inside the directory requires both read and search access.
    fs::read_dir(repo.join(".")).map_err(read_error)?;

    // Git may report an inaccessible object database as "not a repository".
    // Check actual access before either backend interprets the repository.
    // Linked worktrees have a gitfile and share objects and refs with the main checkout.
    let dot_git = repo.join(".git");
    let git_dir = if dot_git.is_file() {
        gix::discover::path::from_gitdir_file(&dot_git).map_err(|_| invalid_repo(repo))?
    } else if dot_git.is_dir() {
        dot_git
    } else if repo.join("HEAD").is_file() {
        repo.to_path_buf()
    } else {
        return Err(invalid_repo(repo));
    };
    let common = common_git_dir(&git_dir).map_err(read_error)?;
    for name in ["objects", "refs"] {
        fs::read_dir(common.join(name).join(".")).map_err(read_error)?;
    }
    for name in ["config", "packed-refs"] {
        let path = common.join(name);
        if path.is_file() {
            fs::File::open(path).map_err(read_error)?;
        }
    }
    Ok(())
}

pub(crate) fn common_git_dir(git_dir: &Path) -> std::io::Result<PathBuf> {
    Ok(
        gix::discover::path::from_plain_file_relative_to_file(&git_dir.join("commondir"))
            .transpose()?
            .unwrap_or_else(|| git_dir.to_owned()),
    )
}

fn invalid_repo(repo: &Path) -> HocketError {
    HocketError::InvalidSpec(format!(
        "expected a readable Git repository root at {}",
        repo.display()
    ))
}

// A repository with a valid layout can still fail to open, e.g. when its
// configuration is corrupt. Keep those failures distinct from bad paths.
fn open_failure(repo: &Path, detail: impl std::fmt::Display) -> HocketError {
    if gix::discover::is_git(&repo.join(".git")).is_ok() || gix::discover::is_git(repo).is_ok() {
        HocketError::Worktree(format!("cannot open repo {}: {detail}", repo.display()))
    } else {
        invalid_repo(repo)
    }
}

fn check_root(repo: &Path, actual: &Path) -> Result<()> {
    if repo.canonicalize()? != actual.canonicalize()? {
        return Err(invalid_repo(repo));
    }
    Ok(())
}

fn invalid_revision(base_ref: &str) -> HocketError {
    HocketError::InvalidSpec(format!("base_ref {base_ref} must resolve to one commit"))
}

pub(crate) fn gix_options() -> gix::open::Options {
    // The daemon can itself be launched from a Git hook. Open the requested
    // repository independently of that hook's worktree, index and namespace.
    let mut permissions = gix::open::Permissions::default();
    permissions.config.env = false;
    permissions.env.objects = gix::sec::Permission::Deny;
    gix::open::Options::default()
        .permissions(permissions)
        .clone_without_trust()
}

// prepare_add_worktree opens the linked repository to write its initial HEAD
// reflog. A fallback on the source's in-memory snapshot wouldn't reach it.
fn configure_worktree_reflog(
    related: gix::open::RelatedRepository<'_>,
    options: gix::open::Options,
    native_fallback: bool,
) -> gix::Result<ControlFlow<(), gix::open::Options>> {
    if related.kind != gix::open::RelatedRepositoryKind::LinkedWorktree {
        return Ok(ControlFlow::Continue(options));
    }

    // Only explicit gix accepts conditional or missing includes. Registration
    // can change which files exist as well as which conditions match.
    let linked;
    let mut config = related.parent.config_snapshot();
    let log_enabled = reflog_enabled(config.plumbing())?;
    if !native_fallback
        && ["include", "includeIf"]
            .iter()
            .any(|name| config.plumbing().sections_by_name(name).is_some())
    {
        linked = gix::open_opts(
            related.git_dir,
            options
                .clone_without_trust()
                .with_trust(related.initial_trust)
                .open_path_as_is(true),
        )?;
        let target = linked.config_snapshot();
        // Native Git initializes HEAD from the source. Don't let a detached
        // checkout change its logging policy or replace a source identity.
        if log_enabled != check_creation_config(&linked, false)? {
            gix::error::bail!("worktree and source reflog settings differ");
        }
        if log_enabled && !needs_reflog_identity(config.plumbing()) {
            for &key in IDENTITY_KEYS {
                if config.plumbing().string_implicit(key) != target.plumbing().string_implicit(key)
                {
                    gix::error::bail!("worktree and source committer settings differ");
                }
            }
        }
        config = target;
    }

    // A quoted zero with leading whitespace is false in Git. gix would
    // otherwise discard the value and default to logging in a checkout.
    if !log_enabled && config.boolean("core.logAllRefUpdates") != Some(false) {
        return Ok(ControlFlow::Continue(
            options.config_overrides(["core.logAllRefUpdates=false"]),
        ));
    }
    if log_enabled && needs_reflog_identity(config.plumbing()) {
        return Ok(ControlFlow::Continue(options.config_overrides([
            "gitoxide.committer.nameFallback=Hocket",
            "gitoxide.committer.emailFallback=worktree@hocket.invalid",
        ])));
    }
    Ok(ControlFlow::Continue(options))
}

// gix can silently skip non-files and some I/O errors. Only a missing
// optional file is equivalent to having no settings.
fn config_file_present(path: &Path) -> gix::Result<bool> {
    use gix::error::ResultExt;
    match fs::metadata(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Ok(meta) if meta.is_file() => {}
        Ok(_) => gix::error::bail!("expected a regular Git configuration file"),
        Err(err) => gix::error::bail!("cannot inspect Git configuration: {err}"),
    }
    fs::File::open(path).or_error()?;
    Ok(true)
}

// gix decides whether to read config.worktree from the common config before
// resolving includes, then uses the merged value to copy it. Require one
// direct switch that both parsers understand, including implicit true.
fn check_worktree_config(config: &gix::config::File, git_dir: &Path) -> gix::Result<()> {
    const SWITCH: &str = "extensions.worktreeConfig";
    let Some(values) = config.strings(SWITCH) else {
        return Ok(());
    };
    let Some(value) = config.string_implicit_filter(SWITCH, |meta| {
        meta.source == gix::config::Source::Local && meta.level == 0
    }) else {
        gix::error::bail!("extensions.worktreeConfig must come from the common config");
    };
    let enabled = match value {
        Some(value) => git_boolean(&value)?,
        None => true,
    };
    if values.len() != 1 || !matches!(config.boolean(SWITCH), Ok(Some(v)) if v == enabled) {
        gix::error::bail!("cannot reliably resolve extensions.worktreeConfig");
    }
    if enabled {
        config_file_present(&git_dir.join("config.worktree"))?;
    }
    Ok(())
}

fn check_includes(config: &gix::config::File, native_fallback: bool) -> gix::Result<()> {
    // gix-config 0.63 indexes section names case-insensitively, but expands
    // only the exact spellings below and reverses multiple paths in a section.
    // It also doesn't enforce Git's remote URL restrictions on hasconfig.
    // Check nested sections too, before trusting any identity or log setting.
    for name in ["include", "includeIf"] {
        for section in config.sections_by_name(name).into_iter().flatten() {
            let paths = section.values("path");
            if paths.is_empty() {
                continue;
            }
            // The new Git directory isn't known until gix registers it.
            // Let native Git handle conditional selection up front in auto.
            // Paths in copied config.worktree files can also change base.
            if (native_fallback && name == "includeIf")
                || section.meta().source == gix::config::Source::Worktree
            {
                gix::error::bail!("Git include depends on the new worktree");
            }
            let header = section.header();
            let [raw] = paths.as_slice() else {
                gix::error::bail!("multiple paths in a Git include section");
            };
            let path = gix::config::Path::from(gix::bstr::BStr::new(raw));
            if header.name() != name
                || path.is_optional
                || header
                    .subsection_name()
                    .is_some_and(|s| s.starts_with(b"hasconfig:"))
            {
                gix::error::bail!("cannot reliably resolve this Git include");
            }
            let Some(base) = section.meta().path.as_deref().and_then(Path::parent) else {
                gix::error::bail!("missing Git include origin");
            };
            // Resolve relative to the declaring file, even inside a nested
            // include. Hocket's installation prefix is not Git's prefix.
            let home = gix::path::env::home_dir();
            let path = path.interpolate(gix::config::path::interpolate::Context {
                home_dir: home.as_deref(),
                git_install_dir: None,
                home_for_user: None,
            })?;
            if !config_file_present(&base.join(path))? && native_fallback {
                gix::error::bail!("Git include may appear during worktree registration");
            }
        }
    }
    Ok(())
}

fn check_creation_config(repo: &gix::Repository, native_fallback: bool) -> gix::Result<bool> {
    let snapshot = repo.config_snapshot();
    let config = snapshot.plumbing();
    check_worktree_config(config, repo.git_dir())?;
    check_includes(config, native_fallback)?;
    // Git parses every useConfigOnly occurrence, even when overridden. Both
    // implicit true and explicit empty (false) are valid here.
    for value in config.strings("user.useConfigOnly").unwrap_or_default() {
        git_boolean(&value)?;
    }
    reflog_enabled(config)
}

fn reflog_enabled(config: &gix::config::File) -> gix::Result<bool> {
    // The ref store reads just the effective logAllRefUpdates value and
    // requires an argument. A missing key defaults to logging in a checkout.
    match config.string_implicit("core.logAllRefUpdates") {
        None => Ok(true),
        Some(None) => gix::error::bail!("core.logAllRefUpdates needs a value"),
        Some(Some(value)) if value.eq_ignore_ascii_case(b"always") => Ok(true),
        Some(Some(value)) => git_boolean(&value),
    }
}

fn git_boolean(value: &[u8]) -> gix::Result<bool> {
    // gix Boolean accepts i64. Git requires a signed int after scaling
    // k/m/g suffixes. Leave non-portable binary literals to native Git.
    // Git accepts leading whitespace for numbers only.
    let number = value.trim_ascii_start();
    match number {
        [b'0', b'b' | b'B', ..] | [b'+' | b'-', b'0', b'b' | b'B', ..] => {
            gix::error::bail!("unsupported binary boolean")
        }
        [b'+' | b'-' | b'0'..=b'9', ..] => {
            Ok(gix::config::Integer::from_bytes::<i32>(number)? != 0)
        }
        _ => Ok(gix::config::Boolean::try_from(gix::bstr::BStr::new(value))?.0),
    }
}

const IDENTITY_KEYS: &[&str] = &[
    "user.name",
    "user.email",
    "committer.name",
    "committer.email",
    "gitoxide.user.emailFallback",
    "gitoxide.committer.nameFallback",
    "gitoxide.committer.emailFallback",
    // Includes GIT_COMMITTER_DATE. gix can silently substitute the
    // current time for an invalid date that Git would reject.
    "gitoxide.commit.committerDate",
];

fn needs_reflog_identity(config: &gix::config::File) -> bool {
    // gix resolves each field independently, including environment overrides.
    // Never combine a partial or explicitly empty identity with a service field.
    IDENTITY_KEYS
        .iter()
        .all(|&key| config.string_implicit(key).is_none())
}

// A task owns one immediate child of the canonical root. Check the parent
// even for missing checkouts, and never follow a replacement symlink.
fn validate_path(root: &Path, path: &Path) -> Result<()> {
    if path.parent() != Some(root)
        || path.file_name().is_none_or(|name| name == STATE_DIR)
        || root.canonicalize()? != root
    {
        return Err(HocketError::Worktree(format!(
            "{} is not a task directory under {}",
            path.display(),
            root.display()
        )));
    }
    match path.symlink_metadata() {
        Ok(meta) if !meta.is_dir() || path.canonicalize()? != path => Err(HocketError::Worktree(
            format!("{} is not a directory", path.display()),
        )),
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

fn rollback_error(error: HocketError, cleanup: Result<()>) -> HocketError {
    match cleanup {
        Ok(()) => error,
        Err(cleanup @ HocketError::WorktreeOwnership(_)) => {
            HocketError::WorktreeOwnership(format!("{error} (rollback refused: {cleanup})"))
        }
        Err(cleanup) => HocketError::Worktree(format!("{error} (rollback failed: {cleanup})")),
    }
}

fn remove_directory(root: &Path, path: &Path) -> Result<()> {
    validate_path(root, path)?;
    match fs::remove_dir_all(path) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err.into()),
        _ => Ok(()),
    }
}

// A failed Git checkout may have been deleted by hand or removal may
// have stopped between deleting the tree and unregistering it. Never run
// repository-wide prune. Match one terminal task, its backlink and both
// original markers under the same locks as a normal remove.
pub(crate) fn retire_missing(repo: &Path, path: &Path) -> Result<()> {
    let root = path.parent().expect("validated task path");
    let marker = root
        .join(STATE_DIR)
        .join(path.file_name().expect("task id"));
    if !marker.try_exists()? {
        return Ok(()); // normal successful teardown
    }
    let reservation = Reservation::acquire(root, path)?;
    let source = gix::open_opts(repo, gix_options()).map_err(|e| open_failure(repo, e))?;
    let _guard = lock_registrations(source.common_dir())?;
    let entries = source
        .worktrees()
        .map_err(|e| HocketError::Worktree(e.to_string()))?;
    let mut matches = entries
        .into_iter()
        .filter(|entry| entry.base().as_deref().ok() == Some(path));
    let entry = matches.next().ok_or_else(|| {
        HocketError::WorktreeOwnership("cannot verify stale checkout registration".into())
    })?;
    if matches.next().is_some()
        || !entry.is_prunable()
        || !entry.git_dir().symlink_metadata()?.is_dir()
        || !path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == ErrorKind::NotFound)
    {
        return Err(HocketError::WorktreeOwnership(
            "ambiguous or locked registration".into(),
        ));
    }
    reservation.paired_token(entry.git_dir())?;
    entry
        .remove(gix::worktree::remove::Force::Never, gix::progress::Discard)
        .map_err(|e| HocketError::Worktree(e.to_string()))?;
    reservation.removed();
    Ok(())
}

/// gix based linked worktrees: the preferred backend.
pub struct GixBackend {
    root: PathBuf,
    native_fallback: bool,
}

// Both gix and Git scan sibling registrations. In particular Git can fail
// reading a commondir file being written or removed by another task.
// Always reserve the task path first, then lock the common Git directory.
#[cfg(unix)]
fn lock_registrations(common: &Path) -> Result<fs::File> {
    let dir = fs::File::open(common)?;
    dir.lock()?;
    Ok(dir)
}

#[cfg(not(unix))]
fn lock_registrations(common: &Path) -> Result<impl Drop> {
    use std::collections::HashSet;
    use std::sync::{Condvar, LazyLock, Mutex};

    // Directory locks are not portable. Coordinate per repository in process.
    static ACTIVE: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);
    static CHANGED: Condvar = Condvar::new();
    struct Guard(PathBuf);
    impl Drop for Guard {
        fn drop(&mut self) {
            crate::lock(&ACTIVE).remove(&self.0);
            CHANGED.notify_all();
        }
    }

    let path = common.canonicalize()?;
    let mut active = CHANGED
        .wait_while(crate::lock(&ACTIVE), |dirs| dirs.contains(&path))
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    active.insert(path.clone());
    Ok(Guard(path))
}

impl GixBackend {
    /// Create worktrees below the given root.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        Ok(Self {
            root: prepare_root(&root.into())?,
            native_fallback: false,
        })
    }

    pub(crate) fn resolve(
        repo: &Path,
        base_ref: &str,
        options: gix::open::Options,
    ) -> Result<(gix::Repository, gix::ObjectId)> {
        let repository = gix::open_opts(repo, options).map_err(|err| {
            if err.is_permission_denied() {
                invalid_repo(repo)
            } else {
                open_failure(repo, err)
            }
        })?;
        check_root(
            repo,
            repository.workdir().unwrap_or_else(|| repository.git_dir()),
        )?;
        let id = revision::resolve(&repository, base_ref)?;
        Ok((repository, id))
    }

    fn prune(&self, repo: &gix::Repository, destination: &Path) -> Result<()> {
        let worktrees = repo
            .worktrees()
            .map_err(|err| HocketError::Worktree(format!("gix could not list worktrees: {err}")))?;
        for worktree in worktrees {
            // is_prunable also covers unreadable links. Only reclaim unlocked
            // registrations for missing checkouts directly under our own root.
            if !worktree.is_prunable() {
                continue;
            }
            let Ok(base) = worktree.base() else { continue };
            if base.file_name() != destination.file_name()
                || base.parent().and_then(|p| p.canonicalize().ok()).as_ref() != Some(&self.root)
                || !base
                    .symlink_metadata()
                    .is_err_and(|err| err.kind() == ErrorKind::NotFound)
            {
                continue;
            }
            worktree
                .remove(gix::worktree::remove::Force::Never, gix::progress::Discard)
                .map_err(|err| {
                    HocketError::Worktree(format!("gix could not prune {}: {err}", base.display()))
                })?;
        }
        Ok(())
    }
}

impl WorktreeBackend for GixBackend {
    fn validate_source(&self, repo: &Path, base_ref: &str) -> Result<()> {
        check_repo_directory(repo)?;
        Self::resolve(repo, base_ref, gix_options()).map(|_| ())
    }

    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        let native_fallback = self.native_fallback;
        let options = gix_options().configure_related_repository(move |related, options| {
            configure_worktree_reflog(related, options, native_fallback)
        });
        let (repository, id) = Self::resolve(repo, base_ref, options).map_err(|err| match err {
            HocketError::InvalidSpec(detail) => {
                HocketError::Worktree(format!("gix could not open source: {detail}"))
            }
            other => other,
        })?;
        // Decline unsupported inputs before reserving, pruning or registering.
        check_creation_config(&repository, self.native_fallback)
            .map_err(|err| HocketError::Worktree(format!("gix worktree configuration: {err}")))?;
        let head = gix::worktree::add::Head::Detached(id);
        let mut reservation = reserve(&self.root, task_id)?;
        let destination = reservation.path.clone();
        let interrupt = AtomicBool::new(false);
        let add_error = |err: gix::Error| {
            HocketError::Worktree(format!(
                "gix could not add worktree {}: {err}",
                destination.display()
            ))
        };
        let guard = lock_registrations(repository.common_dir())?;
        self.prune(&repository, &destination)?;
        let checkout = reservation.create_directory()?;
        // PrepareCheckout::checkout can roll back by path before returning an
        // error. Persist under the lock so we control rollback after checkout.
        let linked = repository
            .prepare_add_worktree(&destination, head, &interrupt)
            .and_then(|prepared| prepared.persist())
            .map_err(|err| {
                let cleanup = reservation
                    .check_checkout(&checkout)
                    .and_then(|()| fs::remove_dir(&destination).map_err(Into::into))
                    .and_then(|()| self.prune(&repository, &destination));
                rollback_error(add_error(err), cleanup)
            })?;
        drop(guard);
        let add = linked
            .worktree()
            .ok_or_else(|| HocketError::Worktree("missing linked worktree".into()))
            .and_then(|tree| {
                tree.checkout(gix::progress::Discard, &interrupt)
                    .map_err(add_error)
            })
            .and_then(|_| registration(&destination))
            .and_then(|admin| reservation.record(&admin, &checkout));
        if let Err(err) = add {
            let cleanup = lock_registrations(repository.common_dir()).and_then(|_guard| {
                reservation.check_checkout(&checkout)?;
                let admin = registration(&destination)?;
                if admin != linked.git_dir().canonicalize()? {
                    return Err(HocketError::WorktreeOwnership(
                        "worktree registration changed".into(),
                    ));
                }
                ownership::check_unclaimed(&admin)?;
                repository
                    .remove_worktree(
                        &destination,
                        gix::worktree::remove::Force::DiscardChanges,
                        gix::progress::Discard,
                    )
                    .map_err(|e| HocketError::Worktree(e.to_string()))
            });
            return Err(rollback_error(err, cleanup));
        }
        Ok(destination)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        let reservation = Reservation::acquire(&self.root, path)?;
        let checkout = same_file::Handle::from_path(path)?;
        let git_dir = registration(path)?;
        let _guard = lock_registrations(&common_git_dir(&git_dir)?)?;
        reservation.verify_registration(&git_dir, &checkout)?;
        let repository = gix::open_opts(&git_dir, gix_options()).map_err(|err| {
            HocketError::Worktree(format!("gix could not open {}: {err}", path.display()))
        })?;
        let target = repository.prepare_remove_worktree(path).map_err(|err| {
            HocketError::Worktree(format!("gix could not locate {}: {err}", path.display()))
        })?;
        // gix also accepts suffix and case-insensitive matches.
        if target.base().canonicalize()? != path {
            return Err(HocketError::Worktree(format!(
                "registered checkout does not match {}",
                path.display()
            )));
        }
        target
            .remove(
                gix::worktree::remove::Force::DiscardChanges,
                gix::progress::Discard,
            )
            .map_err(|err| {
                HocketError::Worktree(format!(
                    "gix could not remove worktree {}: {err}",
                    path.display()
                ))
            })?;
        reservation.removed();
        Ok(())
    }
}

/// git CLI based linked worktrees: the fallback when gix cannot be used.
pub struct GitCliBackend {
    root: PathBuf,
}

impl GitCliBackend {
    /// Create worktrees below the given root.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        Ok(Self {
            root: prepare_root(&root.into())?,
        })
    }
}

// Keep the Git directory selected by discovery for the entire operation.
// Re-running discovery for each subprocess can silently select a parent
// repository if a nested checkout disappears between commands.
struct GitSource<'a> {
    cwd: &'a Path,
    git_dir: PathBuf,
}

impl<'a> GitSource<'a> {
    fn open(repo: &'a Path, require_root: bool) -> Result<Self> {
        let info = git_rev_parse(
            git_command(repo),
            &["--is-bare-repository", "--absolute-git-dir"],
        )?;
        if !info.status.success() {
            return Err(open_failure(repo, info.status));
        }
        let mut fields = info.stdout.splitn(2, |&byte| byte == b'\n');
        let bare = fields.next() == Some(b"true");
        let git_dir = git_output_path(repo, fields.next().unwrap_or_default())?.to_owned();
        if require_root {
            if bare {
                check_root(repo, &git_dir)?;
            } else {
                // --show-prefix is also empty inside Git's metadata directories.
                let root = git_rev_parse(git_command(repo), &["--show-toplevel"])?;
                if !root.status.success() {
                    return Err(invalid_repo(repo));
                }
                check_root(repo, git_output_path(repo, &root.stdout)?)?;
            }
        }
        Ok(Self { cwd: repo, git_dir })
    }

    fn command(&self) -> Command {
        let mut cmd = git_command(self.cwd);
        cmd.arg("--git-dir").arg(&self.git_dir);
        cmd
    }

    fn resolve(&self, base_ref: &str) -> Result<gix::ObjectId> {
        let resolve_one = |spec: &str| {
            let output = git_rev_parse(
                self.command(),
                &["--verify", "--quiet", "--end-of-options", spec],
            )?;
            if !output.status.success() {
                // Git uses 1 and 128 for both bad revisions and corrupt data.
                // Use typed errors to diagnose those failures without parsing
                // localized stderr. If the source checks out, Git itself failed.
                if matches!(output.status.code(), Some(1 | 128)) {
                    GixBackend::resolve(self.cwd, base_ref, gix_options())?;
                }
                return Err(HocketError::Worktree(format!(
                    "git rev-parse failed: {}",
                    output.status
                )));
            }
            // Exclusions like ^HEAD can succeed but print a caret before the ID.
            gix::ObjectId::from_hex(output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout))
                .map_err(|_| invalid_revision(base_ref))
        };
        // Resolve the original expression first. Appending a peel operator to
        // e.g. :/message would change the pattern being searched for.
        let object = resolve_one(base_ref)?;
        resolve_one(&format!("{object}^{{commit}}"))
    }
}

impl WorktreeBackend for GitCliBackend {
    fn validate_source(&self, repo: &Path, base_ref: &str) -> Result<()> {
        check_repo_directory(repo)?;
        GitSource::open(repo, true)?.resolve(base_ref).map(|_| ())
    }

    fn create_from_root(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        self.add(repo, base_ref, task_id, true)
    }

    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        // Direct callers can also use a subdirectory.
        self.add(repo, base_ref, task_id, false)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        let reservation = Reservation::acquire(&self.root, path)?;
        let checkout = same_file::Handle::from_path(path)?;
        let git_dir = registration(path)?;
        let _guard = lock_registrations(&common_git_dir(&git_dir)?)?;
        reservation.verify_registration(&git_dir, &checkout)?;
        git_remove(&GitSource { cwd: path, git_dir }, path)?;
        reservation.removed();
        Ok(())
    }
}

impl GitCliBackend {
    fn add(
        &self,
        repo: &Path,
        base_ref: &str,
        task_id: &str,
        require_root: bool,
    ) -> Result<PathBuf> {
        let provisioning_error = |err| match err {
            HocketError::InvalidSpec(detail) => HocketError::Worktree(detail),
            other => other,
        };
        let source = GitSource::open(repo, require_root).map_err(provisioning_error)?;
        let commit = source.resolve(base_ref).map_err(provisioning_error)?;
        let mut reservation = reserve(&self.root, task_id)?;
        let destination = reservation.path.clone();
        let common = common_git_dir(&source.git_dir)?.canonicalize()?;
        let mut guard = Some(lock_registrations(&common)?);
        let checkout = reservation.create_directory()?;
        // One --force reclaims a missing registration at this exact path
        // while preserving locks and unrelated worktrees.
        let mut command = source.command();
        command
            .args(["worktree", "add", "--detach", "--force", "--"])
            .arg(&destination)
            .arg(commit.to_string());
        let result = run_git_add(command, &destination, &common, || drop(guard.take()));
        let add = check_git(result, "worktree add")
            .and_then(|()| registration(&destination))
            .and_then(|admin| reservation.record(&admin, &checkout));
        if let Err(err) = add {
            let cleanup = guard
                .map(Ok)
                .unwrap_or_else(|| lock_registrations(&common))
                .and_then(|_guard| self.rollback(&source, &common, &reservation, &checkout));
            return Err(rollback_error(err, cleanup));
        }
        Ok(destination)
    }

    // A failing post-checkout hook may leave a missing or corrupt .git link.
    // Only remove our own checkout and its exact, unlocked registration.
    fn rollback(
        &self,
        source: &GitSource<'_>,
        common: &Path,
        reservation: &Reservation,
        checkout: &same_file::Handle,
    ) -> Result<()> {
        let path = &reservation.path;
        validate_path(&self.root, path)?;
        let list = source
            .command()
            .args(["worktree", "list", "--porcelain", "-z"])
            .output();
        let registered =
            list.is_ok_and(|out| out.status.success() && unlocked_registration(&out.stdout, path));
        if !path.try_exists()? && !registered {
            return Ok(()); // Git already rolled back its own failed add.
        }
        if registered {
            ownership::check_rollback_registration(common, path)?;
            reservation.check_checkout(checkout)?;
            remove_directory(&self.root, path)?;
            return git_remove(source, path);
        }
        // If Git never registered the worktree, or refused a locked
        // destination, only the empty directory we reserved can be removed.
        reservation.check_checkout(checkout)?;
        match fs::remove_dir(path) {
            Err(err) if err.kind() != ErrorKind::NotFound => Err(err.into()),
            _ => Ok(()),
        }
    }
}

// Keep Git's own checkout and hooks in one invocation. A hook can synchronously
// wait for another task in this repository, so release the registration lock
// as soon as both links and the shared directory are readable. Keep the task
// reservation until Git exits and ownership has been recorded or rolled back.
fn run_git_add(
    mut command: Command,
    path: &Path,
    common: &Path,
    unlock: impl FnOnce(),
) -> std::io::Result<std::process::Output> {
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;

    std::thread::scope(|scope| {
        let (done, pending) = channel::<()>();
        // Drain both pipes even if Git fails before publishing any links.
        let git = std::thread::Builder::new().spawn_scoped(scope, move || {
            let output = command.output();
            drop(done);
            output
        })?;
        // Check only while the single add is running, never repeat the command.
        while let Err(RecvTimeoutError::Timeout) = pending.recv_timeout(Duration::from_millis(2)) {
            if registration(path).is_ok_and(|admin| {
                common_git_dir(&admin)
                    .and_then(fs::canonicalize)
                    .is_ok_and(|dir| dir == common)
            }) {
                unlock();
                break;
            }
        }
        git.join()
            .map_err(|_| std::io::Error::other("git worktree add worker panicked"))?
    })
}

// Each porcelain -z record ends in an empty field. Compare path bytes to
// avoid quoting issues with spaces, newlines or non-UTF-8 directory names.
fn unlocked_registration(list: &[u8], path: &Path) -> bool {
    let mut fields = list.split(|b| *b == 0);
    fields
        .any(|field| field.strip_prefix(b"worktree ") == Some(path.as_os_str().as_encoded_bytes()))
        && !fields
            .take_while(|f| !f.is_empty())
            .any(|f| f == b"locked" || f.starts_with(b"locked "))
}

fn git_remove(source: &GitSource<'_>, path: &Path) -> Result<()> {
    check_git(
        source
            .command()
            .args(["worktree", "remove", "--force", "--"])
            .arg(path)
            .output(),
        "worktree remove",
    )
}

#[cfg(test)]
fn git(repo: &Path, args: &[&str]) -> Result<()> {
    check_git(git_command(repo).args(args).output(), &args.join(" "))
}

fn check_git(result: std::io::Result<std::process::Output>, operation: &str) -> Result<()> {
    let output =
        result.map_err(|err| HocketError::Worktree(format!("failed to run git: {err}")))?;
    if !output.status.success() {
        return Err(HocketError::Worktree(format!(
            "git {operation} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Plain directories without git: the in-memory style double for tests and CI.
pub struct PlainWorktreeBackend {
    root: PathBuf,
}

impl PlainWorktreeBackend {
    // Move an owned checkout out of its live name before recursive removal.
    // On restart a partially erased directory can have lost its marker.
    // Preserve that residue rather than guessing, or blocking the daemon.
    pub(crate) fn retire(&self, path: &Path) -> Result<()> {
        self.retire_with(path, |_| false)
    }

    // A checkout may prune subtrees while we still hold the reservation.
    // Give it the verified directory handle, never a live task path.
    pub(crate) fn retire_with(
        &self,
        path: &Path,
        prune: impl FnOnce(&fs::File) -> bool,
    ) -> Result<()> {
        let reservation = Reservation::acquire(&self.root, path)?;
        let trash = path.with_extension("retiring");
        validate_path(&self.root, &trash)?;
        if path.try_exists()? {
            if trash.try_exists()? {
                return Err(HocketError::WorktreeOwnership(
                    "retirement destination occupied".into(),
                ));
            }
            let checkout = same_file::Handle::from_path(path)?;
            reservation.verify(path, &checkout)?;
            reservation.check_checkout(&checkout)?;
            fs::rename(path, &trash)?;
        }
        if trash.try_exists()? {
            let checkout = same_file::Handle::from_path(&trash)?;
            reservation.verify(&trash, &checkout)?;
            if prune(checkout.as_file()) {
                // The sweep can be long. Confirm the name still identifies
                // the reserved directory before the final recursive pass.
                reservation.verify(&trash, &same_file::Handle::from_path(&trash)?)?;
            }
            remove_directory(&self.root, &trash)?;
        }
        reservation.removed();
        Ok(())
    }

    // A retained object store also needs both ownership records after a
    // restart. Keep this durability cost off the disposable checkout path.
    pub(crate) fn sync_owned_tree(&self, path: &Path) -> Result<()> {
        self.verify(path)?;
        let owners = self.root.join(STATE_DIR);
        let batch = crate::durability::SyncBatch::new(&self.root)?;
        batch.path(owners.join(path.file_name().expect("verified name")))?;
        batch.path(owners)?;
        batch.tree(path)?;
        batch.finish()?;
        Ok(())
    }

    pub(crate) fn verify(&self, path: &Path) -> Result<()> {
        let reservation = Reservation::acquire(&self.root, path)?;
        let checkout = same_file::Handle::from_path(path)?;
        reservation.verify(path, &checkout)?;
        reservation.check_checkout(&checkout)
    }

    /// Create directories below the given root.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        Ok(Self {
            root: prepare_root(&root.into())?,
        })
    }
}

impl WorktreeBackend for PlainWorktreeBackend {
    fn create(&self, _repo: &Path, _base_ref: &str, task_id: &str) -> Result<PathBuf> {
        let mut reservation = reserve(&self.root, task_id)?;
        let path = reservation.path.clone();
        let checkout = reservation.create_directory()?;
        if let Err(err) = reservation.record(&path, &checkout) {
            reservation.check_checkout(&checkout)?;
            return Err(rollback_error(err, remove_directory(&self.root, &path)));
        }
        Ok(path)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        let reservation = Reservation::acquire(&self.root, path)?;
        if path.try_exists()? {
            let checkout = same_file::Handle::from_path(path)?;
            reservation.verify(path, &checkout)?;
            reservation.check_checkout(&checkout)?;
            remove_directory(&self.root, path)?;
        }
        reservation.removed();
        Ok(())
    }
}

/// Tries the primary backend, then the fallback, keeping the interface fixed.
pub struct FallbackWorktreeBackend {
    primary: Arc<dyn WorktreeBackend>,
    fallback: Arc<dyn WorktreeBackend>,
}

impl FallbackWorktreeBackend {
    /// Prefer primary, fall back to fallback.
    pub fn new(primary: Arc<dyn WorktreeBackend>, fallback: Arc<dyn WorktreeBackend>) -> Self {
        Self { primary, fallback }
    }

    fn create_with(
        &self,
        task_id: &str,
        create: impl Fn(&dyn WorktreeBackend) -> Result<PathBuf>,
    ) -> Result<PathBuf> {
        let attempt = |backend: &dyn WorktreeBackend, role: &str| {
            let result = create(backend);
            tracing::debug!(
                task = task_id,
                backend = role,
                success = result.is_ok(),
                "worktree create"
            );
            result
        };
        attempt(self.primary.as_ref(), "primary").or_else(|err| {
            if matches!(err, HocketError::WorktreeOwnership(_)) {
                return Err(err);
            }
            tracing::warn!(error = %err, task = task_id, "primary worktree backend failed, using fallback");
            attempt(self.fallback.as_ref(), "fallback").map_err(|fallback| {
                HocketError::Worktree(format!("primary failed ({err}), fallback failed ({fallback})"))
            })
        })
    }
}

impl WorktreeBackend for FallbackWorktreeBackend {
    fn validate_source(&self, repo: &Path, base_ref: &str) -> Result<()> {
        let Err(primary) = self.primary.validate_source(repo, base_ref) else {
            return Ok(());
        };
        // The fallback may support more revisions. If both fail, preserve
        // storage errors even when the other backend reports a bad spec.
        match self.fallback.validate_source(repo, base_ref) {
            Err(HocketError::InvalidSpec(_)) => Err(primary),
            result => result,
        }
    }

    fn create_from_root(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        self.create_with(task_id, |backend| {
            backend.create_from_root(repo, base_ref, task_id)
        })
    }

    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        self.create_with(task_id, |backend| backend.create(repo, base_ref, task_id))
    }

    fn remove(&self, path: &Path) -> Result<()> {
        match self.primary.remove(path) {
            Ok(()) => Ok(()),
            Err(err @ HocketError::WorktreeOwnership(_)) => Err(err),
            Err(err) => {
                tracing::warn!(error = %err, path = %path.display(), "primary worktree backend failed, using fallback");
                self.fallback.remove(path)
            }
        }
    }
}

fn git_output_path<'a>(repo: &Path, bytes: &'a [u8]) -> Result<&'a Path> {
    let path = bytes
        .strip_suffix(b"\n")
        .ok_or_else(|| invalid_repo(repo))?;
    let path = gix::path::from_byte_slice(path).map_err(|_| invalid_repo(repo))?;
    if !path.is_absolute() {
        return Err(invalid_repo(repo));
    }
    Ok(path)
}

fn git_rev_parse(mut command: Command, args: &[&str]) -> Result<std::process::Output> {
    command
        .arg("rev-parse")
        .args(args)
        .output()
        .map_err(|err| HocketError::Worktree(format!("failed to run git: {err}")))
}

fn git_command(repo: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo);
    // Repository-local variables inherited from a parent Git process can
    // override -C. Apply the same selection to validation, checkout and cleanup.
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_IMPLICIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
        "GIT_SHALLOW_FILE",
        "GIT_GRAFT_FILE",
        "GIT_REPLACE_REF_BASE",
        "GIT_NO_REPLACE_OBJECTS",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(name);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    /// Create a repository with one commit and return its path.
    fn init_repo(root: &Path) -> PathBuf {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        git(&repo, &["init", "--quiet", "--initial-branch=main"]).expect("git init");
        git(&repo, &["config", "user.email", "hocket@example.com"]).expect("git config");
        git(&repo, &["config", "user.name", "Hocket Test"]).expect("git config");
        std::fs::write(
            repo.join("README.md"),
            "hocket
",
        )
        .expect("write file");
        git(&repo, &["add", "."]).expect("git add");
        git(&repo, &["commit", "--quiet", "-m", "init"]).expect("git commit");
        std::fs::canonicalize(repo).expect("canonical repo")
    }

    #[test]
    fn gix_backend_creates_isolated_worktrees() {
        if !git_available() {
            eprintln!("SKIPPED: git is not available");
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = init_repo(dir.path());
        let backend = GixBackend::new(dir.path().join("worktrees")).expect("backend");

        let first = backend.create(&repo, "HEAD", "task-a").expect("create a");
        let second = backend.create(&repo, "HEAD", "task-b").expect("create b");
        assert_ne!(first, second);
        assert!(first.join("README.md").exists());
        assert!(second.join("README.md").exists());

        std::fs::write(first.join("only-a.txt"), "a").expect("write");
        assert!(
            !second.join("only-a.txt").exists(),
            "worktrees are isolated"
        );

        backend.remove(&first).expect("remove a");
        assert!(!first.exists());
        assert!(second.exists(), "removing one worktree keeps the other");
        backend.remove(&second).expect("remove b");
    }

    #[test]
    fn git_cli_backend_creates_isolated_worktrees() {
        if !git_available() {
            eprintln!("SKIPPED: git is not available");
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = init_repo(dir.path());
        let backend = GitCliBackend::new(dir.path().join("worktrees")).expect("backend");

        let first = backend.create(&repo, "main", "task-a").expect("create a");
        let second = backend.create(&repo, "main", "task-b").expect("create b");
        assert!(first.join("README.md").exists());
        std::fs::write(second.join("only-b.txt"), "b").expect("write");
        assert!(!first.join("only-b.txt").exists(), "worktrees are isolated");

        backend.remove(&first).expect("remove a");
        assert!(!first.exists());
        backend.remove(&second).expect("remove b");
        assert!(!second.exists());
    }

    #[test]
    fn creating_over_an_existing_path_fails() {
        if !git_available() {
            eprintln!("SKIPPED: git is not available");
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = init_repo(dir.path());
        let backend = GixBackend::new(dir.path().join("worktrees")).expect("backend");
        backend.create(&repo, "HEAD", "task-a").expect("create");
        let err = backend
            .create(&repo, "HEAD", "task-a")
            .expect_err("duplicate must fail");
        assert!(matches!(err, HocketError::Worktree(_)));
    }

    #[test]
    fn unknown_revision_is_an_error() {
        if !git_available() {
            eprintln!("SKIPPED: git is not available");
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = init_repo(dir.path());
        let backend = GixBackend::new(dir.path().join("worktrees")).expect("backend");
        assert!(backend.create(&repo, "no-such-ref", "task-a").is_err());
    }

    #[test]
    fn retirement_rechecks_ownership_after_pruning_and_retries_partial_removal() {
        let dir = tempfile::tempdir().unwrap();
        let backend = PlainWorktreeBackend::new(dir.path()).unwrap();
        let task = backend.create(dir.path(), "", "task").unwrap();
        let retiring = task.with_extension("retiring");
        let original = dir.path().join("original");
        fs::create_dir(task.join("repo")).unwrap();
        let result = backend.retire_with(&task, |_| {
            fs::remove_dir(retiring.join("repo")).unwrap();
            fs::rename(&retiring, &original).unwrap();
            fs::create_dir(&retiring).unwrap();
            fs::copy(
                original.join(".hocket-owner"),
                retiring.join(".hocket-owner"),
            )
            .unwrap();
            true
        });
        assert!(matches!(result, Err(HocketError::WorktreeOwnership(_))));
        assert!(retiring.is_dir());
        fs::remove_dir_all(&retiring).unwrap();
        fs::rename(original, &retiring).unwrap();
        backend.retire(&task).unwrap();
        assert!(!retiring.exists());
    }

    #[test]
    fn plain_backend_creates_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backend = PlainWorktreeBackend::new(dir.path().join("worktrees")).expect("backend");
        let path = backend
            .create(Path::new("/unused"), "HEAD", "task-a")
            .expect("create");
        assert!(path.is_dir());
        backend.remove(&path).expect("remove");
        assert!(!path.exists());
        backend.remove(&path).expect("removing twice is fine");
    }

    #[test]
    fn fallback_backend_uses_secondary_on_failure() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plain =
            Arc::new(PlainWorktreeBackend::new(dir.path().join("worktrees")).expect("plain"));
        let fallback = FallbackWorktreeBackend::new(Arc::new(AlwaysFails), plain.clone());
        let path = fallback
            .create(Path::new("/unused"), "HEAD", "task-a")
            .expect("fallback create");
        assert!(path.is_dir());
        fallback.remove(&path).expect("fallback remove");
        assert!(!path.exists());
    }

    struct AlwaysFails;

    impl WorktreeBackend for AlwaysFails {
        fn create(&self, _repo: &Path, _base_ref: &str, _task_id: &str) -> Result<PathBuf> {
            Err(HocketError::Worktree("always fails".into()))
        }

        fn remove(&self, _path: &Path) -> Result<()> {
            Err(HocketError::Worktree("always fails".into()))
        }
    }

    #[test]
    fn kind_parsing() {
        assert_eq!(WorktreeKind::parse("auto"), Some(WorktreeKind::Auto));
        assert_eq!(WorktreeKind::parse("gix"), Some(WorktreeKind::Gix));
        assert_eq!(WorktreeKind::parse("git-cli"), Some(WorktreeKind::GitCli));
        assert_eq!(WorktreeKind::parse("git"), Some(WorktreeKind::GitCli));
        assert_eq!(WorktreeKind::parse("plain"), Some(WorktreeKind::Plain));
        assert_eq!(WorktreeKind::parse("nope"), None);
    }

    #[test]
    fn backend_factory_builds_each_kind() {
        let dir = tempfile::tempdir().expect("tempdir");
        for kind in [
            WorktreeKind::Gix,
            WorktreeKind::GitCli,
            WorktreeKind::Plain,
            WorktreeKind::Auto,
        ] {
            build_worktree_backend(kind, &dir.path().join(format!("{kind:?}")))
                .expect("backend construction");
        }
    }

    #[test]
    fn git_cli_reports_bad_repository_and_refuses_unowned_directories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backend = GitCliBackend::new(dir.path().join("worktrees")).expect("backend");
        let error = backend
            .create(Path::new("/path/that/does/not/exist"), "HEAD", "bad")
            .expect_err("bad repo");
        assert!(matches!(error, HocketError::Worktree(_)));

        let removable = backend.root.join("removable");
        std::fs::create_dir_all(&removable).expect("removable directory");
        assert!(backend.remove(&removable).is_err());
        assert!(removable.exists());
    }

    #[test]
    fn gix_reports_bad_repository_and_backend_roots_report_files() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let bad = GixBackend::new(dir.path().join("gix-worktrees")).expect("backend");
        let error = bad
            .create(Path::new("/path/that/does/not/exist"), "HEAD", "bad")
            .expect_err("bad gix repository");
        assert!(error.to_string().contains("gix could not open"));

        let file = dir.path().join("root-file");
        std::fs::write(&file, "file").expect("root file");
        assert!(GixBackend::new(&file).is_err());
        assert!(GitCliBackend::new(&file).is_err());
        assert!(PlainWorktreeBackend::new(&file).is_err());
    }

    #[test]
    fn fallback_backend_uses_primary_when_it_succeeds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let primary =
            Arc::new(PlainWorktreeBackend::new(dir.path().join("primary")).expect("primary"));
        let fallback = FallbackWorktreeBackend::new(primary.clone(), Arc::new(AlwaysFails));
        let path = fallback
            .create(Path::new("/unused"), "HEAD", "primary")
            .expect("primary create");
        assert!(path.exists());
        fallback.remove(&path).expect("primary remove");
    }

    #[test]
    fn backends_reject_paths_outside_the_task_root() {
        for kind in [
            WorktreeKind::GitCli,
            WorktreeKind::Gix,
            WorktreeKind::Plain,
            WorktreeKind::Auto,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("worktrees");
            let backend = build_worktree_backend(kind, &root).unwrap();
            let root = root.canonicalize().unwrap();
            let outside = root.with_file_name("other");
            std::fs::create_dir(&outside).unwrap();
            let marker = outside.join("keep");
            std::fs::write(&marker, "keep").unwrap();
            assert!(
                backend.remove(&outside).is_err(),
                "{kind:?} accepted an outside path"
            );
            assert!(backend.remove(&root.join("../other")).is_err());
            assert!(backend.remove(&root).is_err());
            #[cfg(unix)]
            {
                let link = root.join("link");
                std::os::unix::fs::symlink(&outside, &link).unwrap();
                assert!(backend.remove(&link).is_err());
                assert!(backend.remove(&link.join(".")).is_err());
                assert!(backend.remove(&link.join("keep")).is_err());
            }
            assert!(marker.exists());
        }
    }

    #[test]
    fn rollback_requires_the_reserved_directory_even_for_an_unlocked_registration() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = init_repo(dir.path());
        let source = GitSource::open(&repo, true).unwrap();
        let common = &source.git_dir;
        let backend = GitCliBackend::new(dir.path().join("trees")).unwrap();
        let reservation = reserve(&backend.root, "task").unwrap();
        let checkout = reservation.create_directory().unwrap();
        let path = &reservation.path;
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                path.to_str().unwrap(),
                "HEAD",
            ],
        )
        .unwrap();
        fs::write(path.join("keep"), "keep").unwrap();

        // Simulate a different handle surviving the wait for the common lock.
        let other = same_file::Handle::from_path(&repo).unwrap();
        assert!(matches!(
            backend.rollback(&source, common, &reservation, &other),
            Err(HocketError::WorktreeOwnership(_))
        ));
        assert!(path.join("keep").is_file());
        // A broken forward link must not hide an existing ownership marker.
        let marker = registration(path).unwrap().join(".hocket-owner");
        fs::write(&marker, "claimed").unwrap();
        fs::write(path.join(".git"), "").unwrap();
        assert!(matches!(
            backend.rollback(&source, common, &reservation, &checkout),
            Err(HocketError::WorktreeOwnership(_))
        ));
        assert!(path.join("keep").is_file());
        assert_eq!(fs::read_to_string(&marker).unwrap(), "claimed");
        fs::remove_file(marker).unwrap();
        backend
            .rollback(&source, common, &reservation, &checkout)
            .unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn reservation_outlives_the_checkout_during_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let first = reserve(&root, "task").unwrap();
        fs::create_dir(&first.path).unwrap();
        // Git can remove the checkout itself before returning a failure.
        fs::remove_dir(root.join("task")).unwrap();
        assert!(reserve(&root, "task").is_err());
        drop(first);
        assert!(reserve(&root, "task").is_ok());
    }
}
