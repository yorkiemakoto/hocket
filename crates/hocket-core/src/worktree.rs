use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use crate::error::{HocketError, Result};
use crate::lock;

/// Creates and removes the isolated worktree of a task.
pub trait WorktreeBackend: Send + Sync {
    /// Check the source without creating a worktree. Backends that do not
    /// consume a repository (e.g. plain directories) need no extra checks.
    fn validate_source(&self, _repo: &Path, _base_ref: &str) -> Result<()> {
        Ok(())
    }

    /// Create a worktree for the task and return its path.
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

fn check_repo_directory(repo: &Path) -> Result<()> {
    use std::io::ErrorKind;
    // Opening the directory also checks read access, unlike metadata alone.
    std::fs::read_dir(repo).map_err(|err| match err.kind() {
        ErrorKind::NotFound
        | ErrorKind::PermissionDenied
        | ErrorKind::NotADirectory
        | ErrorKind::InvalidInput
        | ErrorKind::InvalidFilename => {
            HocketError::InvalidSpec(format!("cannot read repo {}: {err}", repo.display()))
        }
        _ => HocketError::Io(err),
    })?;
    Ok(())
}

/// gix based linked worktrees: the preferred backend.
pub struct GixBackend {
    root: PathBuf,
    repos: Mutex<HashMap<PathBuf, PathBuf>>,
}

impl GixBackend {
    /// Create worktrees below the given root.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        Ok(Self {
            root: prepare_root(&root.into())?,
            repos: Mutex::new(HashMap::new()),
        })
    }

    fn resolve(repo: &Path, base_ref: &str) -> Result<(gix::Repository, gix::ObjectId)> {
        fn source_error(context: String, err: gix::Error) -> HocketError {
            let detail = format!("{context}: {err}");
            if err.is_resource_exhausted() || err.is_corrupted() || err.can_retry() {
                HocketError::Worktree(detail)
            } else {
                HocketError::InvalidSpec(detail)
            }
        }
        let repository = gix::open(repo).map_err(|err| {
            source_error(format!("gix could not open repo {}", repo.display()), err)
        })?;
        // Peel to a commit so tags and revisions work like git worktree add --detach.
        let spec = format!("{base_ref}^{{commit}}");
        let id = repository
            .rev_parse_single(spec.as_str())
            .map_err(|err| source_error(format!("gix could not resolve base_ref {base_ref}"), err))?
            .detach();
        Ok((repository, id))
    }
}

impl WorktreeBackend for GixBackend {
    fn validate_source(&self, repo: &Path, base_ref: &str) -> Result<()> {
        check_repo_directory(repo)?;
        Self::resolve(repo, base_ref).map(|_| ())
    }

    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        let destination = self.root.join(task_id);
        if destination.exists() {
            return Err(HocketError::Worktree(format!(
                "{} already exists",
                destination.display()
            )));
        }
        let (repository, id) = Self::resolve(repo, base_ref).map_err(|err| match err {
            HocketError::InvalidSpec(detail) => HocketError::Worktree(detail),
            other => other,
        })?;
        let head = gix::worktree::add::Head::Detached(id);
        let interrupt = AtomicBool::new(false);
        repository
            .add_worktree(&destination, head, gix::progress::Discard, &interrupt)
            .map_err(|err| {
                HocketError::Worktree(format!(
                    "gix could not add worktree {}: {err}",
                    destination.display()
                ))
            })?;
        lock(&self.repos).insert(destination.clone(), repo.to_path_buf());
        Ok(destination)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        let recorded = lock(&self.repos).get(path).cloned();
        let repository = match recorded {
            Some(repo) => gix::open(&repo).map_err(|err| {
                HocketError::Worktree(format!("gix could not open {}: {err}", repo.display()))
            })?,
            None => gix::open(path).map_err(|err| {
                HocketError::Worktree(format!("gix could not open {}: {err}", path.display()))
            })?,
        };
        repository
            .remove_worktree(
                path,
                gix::worktree::remove::Force::DiscardChanges,
                gix::progress::Discard,
            )
            .map_err(|err| {
                HocketError::Worktree(format!(
                    "gix could not remove worktree {}: {err}",
                    path.display()
                ))
            })?;
        lock(&self.repos).remove(path);
        Ok(())
    }
}

/// git CLI based linked worktrees: the fallback when gix cannot be used.
pub struct GitCliBackend {
    root: PathBuf,
    repos: Mutex<HashMap<PathBuf, PathBuf>>,
}

impl GitCliBackend {
    /// Create worktrees below the given root.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        Ok(Self {
            root: prepare_root(&root.into())?,
            repos: Mutex::new(HashMap::new()),
        })
    }
}

impl WorktreeBackend for GitCliBackend {
    fn validate_source(&self, repo: &Path, base_ref: &str) -> Result<()> {
        check_repo_directory(repo)?;
        // --show-prefix is empty at the repository root. Do not silently
        // discover a different repository in a parent of the supplied path.
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args([
                "rev-parse",
                "--show-prefix",
                "--verify",
                "--quiet",
                "--end-of-options",
            ])
            .arg(format!("{base_ref}^{{commit}}"))
            .output()
            .map_err(|err| HocketError::Worktree(format!("failed to run git: {err}")))?;
        let invalid_repo = || {
            HocketError::InvalidSpec(format!(
                "cannot open repo {} as a Git repository root",
                repo.display()
            ))
        };
        match output.status.code() {
            Some(0) if output.stdout.starts_with(b"\n") => Ok(()),
            Some(0) => Err(invalid_repo()),
            Some(1) => Err(HocketError::InvalidSpec(format!(
                "cannot resolve base_ref {base_ref} to a commit"
            ))),
            // A fatal Git exit can also mean an operational failure. Only
            // classify it as a bad path when the repository layout is absent.
            Some(128)
                if gix::discover::is_git(&repo.join(".git")).is_err()
                    && gix::discover::is_git(repo).is_err() =>
            {
                Err(invalid_repo())
            }
            _ => Err(HocketError::Worktree(format!(
                "git rev-parse failed: {}",
                output.status
            ))),
        }
    }

    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        let destination = self.root.join(task_id);
        if destination.exists() {
            return Err(HocketError::Worktree(format!(
                "{} already exists",
                destination.display()
            )));
        }
        // Drop stale registrations of deleted worktrees before adding a new one.
        let _ = git(repo, &["worktree", "prune"]);
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["worktree", "add", "--detach"])
            .arg(&destination)
            .arg(base_ref)
            .output()
            .map_err(|err| HocketError::Worktree(format!("failed to run git: {err}")))?;
        if !output.status.success() {
            return Err(HocketError::Worktree(format!(
                "git worktree add failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        lock(&self.repos).insert(destination.clone(), repo.to_path_buf());
        Ok(destination)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        let repo = lock(&self.repos)
            .get(path)
            .cloned()
            .or_else(|| derive_main_repo(path));
        let removed = match repo.as_deref() {
            Some(repo) => Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(["worktree", "remove", "--force"])
                .arg(path)
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false),
            None => false,
        };
        if !removed {
            if path.exists() {
                std::fs::remove_dir_all(path)?;
            }
            if let Some(repo) = repo.as_deref() {
                let _ = git(repo, &["worktree", "prune"]);
            }
        }
        lock(&self.repos).remove(path);
        Ok(())
    }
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
        let destination = self.root.join(task_id);
        std::fs::create_dir_all(&destination)?;
        Ok(destination)
    }

    fn remove(&self, path: &Path) -> Result<()> {
        if path.exists() {
            std::fs::remove_dir_all(path)?;
        }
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
    fn validate_source(&self, repo: &Path, base_ref: &str) -> Result<()> {
        self.primary
            .validate_source(repo, base_ref)
            .or_else(|_| self.fallback.validate_source(repo, base_ref))
    }

    fn create(&self, repo: &Path, base_ref: &str, task_id: &str) -> Result<PathBuf> {
        match self.primary.create(repo, base_ref, task_id) {
            Ok(path) => Ok(path),
            Err(err) => {
                tracing::warn!(error = %err, task = task_id, "primary worktree backend failed, using fallback");
                self.fallback.create(repo, base_ref, task_id)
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

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|err| HocketError::Worktree(format!("failed to run git: {err}")))?;
    if !output.status.success() {
        return Err(HocketError::Worktree(format!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Resolve the repository that owns a linked worktree, used when the backend
/// has no record of creating it.
fn derive_main_repo(worktree: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["rev-parse", "--git-common-dir"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if raw.is_empty() {
        return None;
    }
    let common = PathBuf::from(raw);
    let common = if common.is_absolute() {
        common
    } else {
        worktree.join(common)
    };
    let common = std::fs::canonicalize(common).ok()?;
    if common.file_name().is_some_and(|name| name == ".git") {
        common.parent().map(Path::to_path_buf)
    } else {
        Some(common)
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
    fn git_cli_reports_bad_repository_and_plain_remove_handles_missing_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backend = GitCliBackend::new(dir.path().join("worktrees")).expect("backend");
        let error = backend
            .create(Path::new("/path/that/does/not/exist"), "HEAD", "bad")
            .expect_err("bad repo");
        assert!(matches!(error, HocketError::Worktree(_)));

        let plain = PlainWorktreeBackend::new(dir.path().join("plain")).expect("plain");
        plain
            .remove(&dir.path().join("missing"))
            .expect("missing is fine");
        let removable = dir.path().join("removable");
        std::fs::create_dir_all(&removable).expect("removable directory");
        backend.remove(&removable).expect("fallback removal");
        assert!(!removable.exists());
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
    fn derive_main_repo_resolves_a_linked_worktree_and_rejects_plain_paths() {
        if !git_available() {
            return;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = init_repo(dir.path());
        let backend = GitCliBackend::new(dir.path().join("worktrees")).expect("backend");
        let worktree = backend.create(&repo, "main", "derive").expect("worktree");
        let fresh_backend = GitCliBackend::new(dir.path().join("other")).expect("backend");
        fresh_backend.remove(&worktree).expect("derive and remove");
        assert_eq!(derive_main_repo(&repo), Some(repo.clone()));
        assert!(derive_main_repo(Path::new("/definitely/not/a/repo")).is_none());
    }
}
