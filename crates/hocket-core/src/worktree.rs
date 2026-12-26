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
    std::fs::read_dir(repo.join(".")).map_err(read_error)?;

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
    let common = gix::discover::path::from_plain_file_relative_to_file(&git_dir.join("commondir"))
        .transpose()
        .map_err(read_error)?
        .unwrap_or(git_dir);
    for name in ["objects", "refs"] {
        std::fs::read_dir(common.join(name).join(".")).map_err(read_error)?;
    }
    for name in ["config", "packed-refs"] {
        let path = common.join(name);
        if path.is_file() {
            std::fs::File::open(path).map_err(read_error)?;
        }
    }
    Ok(())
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

fn open_gix(repo: &Path) -> gix::Result<gix::Repository> {
    // The daemon can itself be launched from a Git hook. Open the requested
    // repository independently of that hook's worktree, index and namespace.
    let mut permissions = gix::open::Permissions::default();
    permissions.config.env = false;
    permissions.env.objects = gix::sec::Permission::Deny;
    let options = gix::open::Options::default()
        .permissions(permissions)
        .clone_without_trust();
    gix::open_opts(repo, options)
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
        let repository = open_gix(repo).map_err(|err| {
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
        let revision_error = |err: gix::Error| {
            // A missing name (including an unborn HEAD) is a bad revision.
            // A real ref pointing to an absent object is a damaged repository.
            let broken_ref = err.is_not_found()
                && repository
                    .find_reference(base_ref)
                    .and_then(|mut r| r.follow_to_object())
                    .is_ok_and(|id| matches!(repository.try_find_object(id), Ok(None)));
            if broken_ref || err.is_resource_exhausted() || err.is_corrupted() || err.can_retry() {
                HocketError::Worktree(format!("gix could not resolve base_ref {base_ref}: {err}"))
            } else {
                invalid_revision(base_ref)
            }
        };
        let spec = repository.rev_parse(base_ref).map_err(revision_error)?;
        let gix::revision::plumbing::Spec::Include(object) = spec.detach() else {
            return Err(invalid_revision(base_ref));
        };
        let id = repository
            .find_object(object)
            .and_then(|obj| obj.peel_to_commit())
            .map_err(revision_error)?
            .id;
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
            HocketError::InvalidSpec(detail) => {
                HocketError::Worktree(format!("gix could not open source: {detail}"))
            }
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
            Some(repo) => open_gix(&repo).map_err(|err| {
                HocketError::Worktree(format!("gix could not open {}: {err}", repo.display()))
            })?,
            None => open_gix(path).map_err(|err| {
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

    fn resolve(repo: &Path, base_ref: &str) -> Result<gix::ObjectId> {
        let rev_parse = |args: &[&str]| {
            git_command(repo)
                .arg("rev-parse")
                .args(args)
                .output()
                .map_err(|err| HocketError::Worktree(format!("failed to run git: {err}")))
        };
        // --show-prefix is also empty inside Git's own metadata directories.
        let bare = rev_parse(&["--is-bare-repository"])?;
        if !bare.status.success() {
            return Err(open_failure(repo, bare.status));
        }
        let root_flag = if bare.stdout == b"true\n" {
            "--absolute-git-dir"
        } else {
            "--show-toplevel"
        };
        let root = rev_parse(&[root_flag])?;
        if !root.status.success() {
            return Err(invalid_repo(repo));
        }
        let path = root
            .stdout
            .strip_suffix(b"\n")
            .ok_or_else(|| invalid_repo(repo))?;
        check_root(
            repo,
            gix::path::from_byte_slice(path).map_err(|_| invalid_repo(repo))?,
        )?;

        let resolve_one = |spec: &str| {
            let output = rev_parse(&["--verify", "--quiet", "--end-of-options", spec])?;
            if !output.status.success() {
                // Git uses 1 and 128 for both bad revisions and corrupt data.
                // Use typed errors to diagnose those failures without parsing
                // localized stderr. If the source checks out, Git itself failed.
                if matches!(output.status.code(), Some(1 | 128)) {
                    GixBackend::resolve(repo, base_ref)?;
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
        let commit = Self::resolve(repo, base_ref).map_err(|err| match err {
            HocketError::InvalidSpec(detail) => HocketError::Worktree(detail),
            other => other,
        })?;
        // Drop stale registrations of deleted worktrees before adding a new one.
        let _ = git(repo, &["worktree", "prune"]);
        let output = git_command(repo)
            .args(["worktree", "add", "--detach"])
            .arg(&destination)
            .arg(commit.to_string())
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
            Some(repo) => git_command(repo)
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

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = git_command(repo)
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
    let output = git_command(worktree)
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
