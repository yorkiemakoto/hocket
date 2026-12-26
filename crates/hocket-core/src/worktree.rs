use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::error::{HocketError, Result};

mod ownership;
use ownership::{registration, reserve, Reservation, STATE_DIR};

/// Creates and removes the isolated worktree of a task.
pub trait WorktreeBackend: Send + Sync {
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
            Arc::new(GixBackend::new(root)?),
            Arc::new(GitCliBackend::new(root)?),
        )),
    })
}

fn prepare_root(root: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    Ok(std::fs::canonicalize(root)?)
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

/// gix based linked worktrees: the preferred backend.
pub struct GixBackend {
    root: PathBuf,
}

impl GixBackend {
    /// Create worktrees below the given root.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        Ok(Self {
            root: prepare_root(&root.into())?,
        })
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
    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        let repository = gix::open(repo).map_err(|err| {
            HocketError::Worktree(format!("gix could not open {}: {err}", repo.display()))
        })?;
        // Peel to a commit so tags and revisions work like git worktree add --detach.
        let spec = format!("{base_ref}^{{commit}}");
        let id = repository.rev_parse_single(spec.as_str()).map_err(|err| {
            HocketError::Worktree(format!("gix could not resolve {base_ref}: {err}"))
        })?;
        let head = gix::worktree::add::Head::Detached(id.detach());
        let mut reservation = reserve(&self.root, task_id)?;
        let destination = reservation.path.clone();
        self.prune(&repository, &destination)?;
        fs::create_dir(&destination)?;
        if let Err(err) = repository.add_worktree(
            &destination,
            head,
            gix::progress::Discard,
            &AtomicBool::new(false),
        ) {
            let error = HocketError::Worktree(format!(
                "gix could not add worktree {}: {err}",
                destination.display()
            ));
            // gix rolls back its own files but leaves the caller's directory.
            let cleanup = remove_directory(&self.root, &destination)
                .and_then(|()| self.prune(&repository, &destination));
            return Err(rollback_error(error, cleanup));
        }
        if let Err(err) = registration(&destination).and_then(|admin| reservation.record(&admin)) {
            let cleanup = repository
                .remove_worktree(
                    &destination,
                    gix::worktree::remove::Force::DiscardChanges,
                    gix::progress::Discard,
                )
                .map_err(|e| HocketError::Worktree(e.to_string()));
            return Err(rollback_error(err, cleanup));
        }
        Ok(destination)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        let reservation = Reservation::acquire(&self.root, path)?;
        let git_dir = registration(path)?;
        reservation.verify(&git_dir)?;
        let repository = gix::open(git_dir).map_err(|err| {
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

impl WorktreeBackend for GitCliBackend {
    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        let mut reservation = reserve(&self.root, task_id)?;
        let destination = reservation.path.clone();
        fs::create_dir(&destination)?;
        let checkout = same_file::Handle::from_path(&destination).map_err(|err| {
            rollback_error(err.into(), fs::remove_dir(&destination).map_err(Into::into))
        })?;
        // One --force reclaims a missing registration at this exact path
        // while preserving locks and unrelated worktrees.
        let result = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["worktree", "add", "--detach", "--force", "--"])
            .arg(&destination)
            .arg(base_ref)
            .output();
        let add = check_git(result, "worktree add")
            .and_then(|()| registration(&destination))
            .and_then(|admin| reservation.record(&admin));
        if let Err(err) = add {
            return Err(rollback_error(
                err,
                self.rollback(repo, &destination, &checkout),
            ));
        }
        Ok(destination)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        let reservation = Reservation::acquire(&self.root, path)?;
        reservation.verify(&registration(path)?)?;
        git_remove(path, path)?;
        reservation.removed();
        Ok(())
    }
}

impl GitCliBackend {
    // A failing post-checkout hook may leave a missing or corrupt .git link.
    // Only remove our own checkout and its exact, unlocked registration.
    fn rollback(&self, repo: &Path, path: &Path, checkout: &same_file::Handle) -> Result<()> {
        validate_path(&self.root, path)?;
        let list = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["worktree", "list", "--porcelain", "-z"])
            .output();
        if path.try_exists()? && same_file::Handle::from_path(path)? != *checkout {
            return Err(HocketError::Worktree(format!(
                "{} was replaced",
                path.display()
            )));
        }
        if list.is_ok_and(|out| out.status.success() && unlocked_registration(&out.stdout, path)) {
            remove_directory(&self.root, path)?;
            return git_remove(repo, path);
        }
        // If Git never registered the worktree, or refused a locked
        // destination, only the empty directory we reserved can be removed.
        match fs::remove_dir(path) {
            Err(err) if err.kind() != ErrorKind::NotFound => Err(err.into()),
            _ => Ok(()),
        }
    }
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

fn git_remove(repo: &Path, path: &Path) -> Result<()> {
    check_git(
        Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["worktree", "remove", "--force", "--"])
            .arg(path)
            .output(),
        "worktree remove",
    )
}

#[cfg(test)]
fn git(repo: &Path, args: &[&str]) -> Result<()> {
    check_git(
        Command::new("git").arg("-C").arg(repo).args(args).output(),
        &args.join(" "),
    )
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
        fs::create_dir(&path)?;
        if let Err(err) = reservation.record(&path) {
            return Err(rollback_error(err, remove_directory(&self.root, &path)));
        }
        Ok(path)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        let reservation = Reservation::acquire(&self.root, path)?;
        if path.try_exists()? {
            reservation.verify(path)?;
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
}

impl WorktreeBackend for FallbackWorktreeBackend {
    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        match self.primary.create(repo, base_ref, task_id) {
            Ok(path) => Ok(path),
            Err(err) => {
                tracing::warn!(error = %err, task = task_id, "primary worktree backend failed, using fallback");
                self.fallback
                    .create(repo, base_ref, task_id)
                    .map_err(|fallback| {
                        HocketError::Worktree(format!(
                            "primary failed ({err}), fallback failed ({fallback})"
                        ))
                    })
            }
        }
    }

    fn remove(&self, path: &Path) -> Result<()> {
        match self.primary.remove(path) {
            Ok(()) => Ok(()),
            Err(err) => {
                tracing::warn!(error = %err, path = %path.display(), "primary worktree backend failed, using fallback");
                self.fallback.remove(path)
            }
        }
    }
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
    fn fresh_backends_can_remove_worktrees_under_the_same_root() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = init_repo(dir.path());
        let root = dir.path().join("worktrees");
        for kind in [WorktreeKind::GitCli, WorktreeKind::Gix, WorktreeKind::Auto] {
            let worktree = build_worktree_backend(kind, &root)
                .unwrap()
                .create(&repo, "main", "derive")
                .unwrap();
            let fresh = build_worktree_backend(kind, &root).unwrap();
            let other = build_worktree_backend(kind, &dir.path().join("other")).unwrap();
            assert!(other.remove(&worktree).is_err());
            assert!(worktree.join("README.md").exists());
            fresh.remove(&worktree).expect("derive and remove");
            assert!(!worktree.exists());
            assert!(
                gix::open(&repo).unwrap().worktrees().unwrap().is_empty(),
                "{kind:?} left a registration"
            );
        }
    }

    #[test]
    fn gix_removes_both_sides_of_a_relative_worktree_link() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = init_repo(dir.path());
        git(&repo, &["config", "worktree.useRelativePaths", "true"]).unwrap();
        let root = dir.path().join("worktrees");
        let path = GixBackend::new(&root)
            .unwrap()
            .create(&repo, "HEAD", "relative")
            .unwrap();
        let link = fs::read_to_string(path.join(".git")).unwrap();
        assert!(link.starts_with("gitdir: .."));
        GixBackend::new(&root).unwrap().remove(&path).unwrap();
        assert!(!path.exists());
        assert!(gix::open(&repo).unwrap().worktrees().unwrap().is_empty());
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
    fn fallback_preserves_existing_directories_and_locks() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = init_repo(dir.path());
        let root = dir.path().join("worktrees");
        let backend = build_worktree_backend(WorktreeKind::Auto, &root).unwrap();
        assert!(backend.create(&repo, "HEAD", "../outside").is_err());
        assert!(!dir.path().join("outside").exists());
        let path = backend.create(&repo, "HEAD", "task").unwrap();
        fs::write(path.join("keep"), "keep").unwrap();
        assert!(backend.create(&repo, "HEAD", "task").is_err());
        assert!(path.join("keep").exists());

        git(&repo, &["worktree", "lock", path.to_str().unwrap()]).unwrap();
        assert!(backend.remove(&path).is_err());
        assert!(path.join("keep").exists());
        fs::remove_file(path.join(".git")).unwrap();
        assert!(backend.remove(&path).is_err());
        assert!(path.join("keep").exists());
        fs::remove_dir_all(&path).unwrap();
        assert!(backend.remove(&path).is_err());
        assert!(backend.create(&repo, "HEAD", "task").is_err());
        assert!(!path.exists());
        let repository = gix::open(&repo).unwrap();
        let entries = repository.worktrees().unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_locked());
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

    #[test]
    fn removal_refuses_a_replacement_checkout_after_restart() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = init_repo(dir.path());
        for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
            let root = dir.path().join(format!("{kind:?}"));
            let backend = build_worktree_backend(kind, &root).unwrap();
            let path = backend.create(&repo, "HEAD", "task").unwrap();
            let name = path.to_str().unwrap();
            git(
                &repo,
                &[
                    "worktree",
                    "move",
                    name,
                    root.join("moved").to_str().unwrap(),
                ],
            )
            .unwrap();
            git(&repo, &["worktree", "add", "--detach", name, "HEAD"]).unwrap();
            fs::write(path.join("keep"), "keep").unwrap();
            assert!(backend.remove(&path).is_err());
            assert!(build_worktree_backend(kind, &root)
                .unwrap()
                .remove(&path)
                .is_err());
            assert!(path.join("keep").exists());
        }
    }

    #[test]
    fn failed_add_keeps_unrelated_registrations() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = init_repo(dir.path());
        let external = dir.path().join("external");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                external.to_str().unwrap(),
                "HEAD",
            ],
        )
        .unwrap();
        fs::rename(&external, dir.path().join("offline")).unwrap();
        let backend =
            build_worktree_backend(WorktreeKind::Auto, &dir.path().join("tasks")).unwrap();
        assert!(backend.create(&repo, "bad-ref", "task").is_err());
        assert_eq!(gix::open(&repo).unwrap().worktrees().unwrap().len(), 1);
    }

    #[test]
    fn auto_retries_with_git_from_a_repo_subdirectory() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = init_repo(dir.path()).join("subdirectory");
        fs::create_dir(&repo).unwrap();
        let root = dir.path().join("tasks");
        assert!(GixBackend::new(&root)
            .unwrap()
            .create(&repo, "HEAD", "task")
            .is_err());
        let backend = build_worktree_backend(WorktreeKind::Auto, &root).unwrap();
        let path = backend.create(&repo, "HEAD", "task").unwrap();
        assert!(path.join("README.md").is_file());
        backend.remove(&path).unwrap();
    }

    #[test]
    fn stale_registration_does_not_block_recreation() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = init_repo(dir.path());
        let root = dir.path().join("worktrees");
        for kind in [WorktreeKind::Gix, WorktreeKind::GitCli] {
            let backend = build_worktree_backend(kind, &root).unwrap();
            let path = backend.create(&repo, "HEAD", "stale").unwrap();
            std::fs::remove_dir_all(&path).unwrap();
            let fresh = build_worktree_backend(kind, &root).unwrap();
            let recreated = fresh.create(&repo, "HEAD", "stale").expect("recreate");
            assert!(recreated.join("README.md").exists());
            assert_eq!(gix::open(&repo).unwrap().worktrees().unwrap().len(), 1);
            fresh.remove(&recreated).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn failed_checkout_rolls_back_before_fallback() {
        use std::os::unix::fs::PermissionsExt;
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let repo = init_repo(dir.path());
        let root = dir.path().join("worktrees");
        // Git returns the hook's failure *after* registering and populating the checkout.
        git(
            &repo,
            &[
                "config",
                "core.hooksPath",
                repo.join(".git/hooks").to_str().unwrap(),
            ],
        )
        .unwrap();
        let hook = repo.join(".git/hooks/post-checkout");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let primary = Arc::new(GitCliBackend::new(&root).unwrap());
        assert!(primary.create(&repo, "HEAD", "task").is_err());
        assert!(
            !root.join("task").exists(),
            "failed checkout left a directory"
        );
        assert!(gix::open(&repo).unwrap().worktrees().unwrap().is_empty());

        fs::write(&hook, "#!/bin/sh\nrm -f .git\nexit 1\n").unwrap();
        assert!(primary.create(&repo, "HEAD", "task").is_err());
        assert!(!root.join("task").exists());
        assert!(gix::open(&repo).unwrap().worktrees().unwrap().is_empty());

        fs::write(&hook, "#!/bin/sh\n: > .git\nexit 1\n").unwrap();
        assert!(primary.create(&repo, "HEAD", "task").is_err());
        assert!(!root.join("task").exists());
        assert!(gix::open(&repo).unwrap().worktrees().unwrap().is_empty());

        let backend =
            FallbackWorktreeBackend::new(primary, Arc::new(GixBackend::new(&root).unwrap()));
        let path = backend.create(&repo, "HEAD", "task").expect("fallback");
        assert!(path.join("README.md").exists());
        backend.remove(&path).unwrap();
    }
}
