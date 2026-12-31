//! Opt-in controls for trusted local clients and repository inputs.

use std::borrow::Cow;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::{CommandPolicy, HocketError, Result};

/// Read one RFC 6750 bearer value from a local file. Accept a final LF or
/// CRLF, reject extra lines, and never include the file contents in errors.
pub fn read_token(path: &Path) -> io::Result<String> {
    const MAX: usize = 4096;
    let mut raw = String::new();
    // An accidentally selected FIFO must not block startup before the type check.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular token file"));
    }
    file.take((MAX + 3) as u64).read_to_string(&mut raw)?;
    let token = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(&raw);
    let data = token.trim_end_matches('=');
    if data.is_empty()
        || token.len() > MAX
        || !data
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._~+/".contains(&c))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected one bearer token of at most 4096 bytes",
        ));
    }
    Ok(token.to_owned())
}

/// Limit input directories, including the admin directories of linked
/// worktrees. This is a path policy for trusted repositories, not a sandbox.
pub struct RepoRoots(Vec<PathBuf>);

impl RepoRoots {
    /// Resolve the operator's roots once. An empty list preserves the
    /// unrestricted behavior of embedded schedulers and plain tasks.
    pub fn new(roots: &[PathBuf]) -> io::Result<Self> {
        let mut allowed = Vec::new();
        for root in roots {
            let canonical = root.canonicalize().map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("--allow-repo-root {}: {e}", root.display()),
                )
            })?;
            if !canonical.is_dir() {
                return Err(io::Error::other(format!(
                    "--allow-repo-root {} must be a directory",
                    root.display()
                )));
            }
            allowed.push(canonical);
        }
        Ok(Self(allowed))
    }

    fn checked(&self, path: &Path) -> Result<PathBuf> {
        let path = path
            .canonicalize()
            .map_err(|_| HocketError::InvalidSpec("cannot resolve repository path".into()))?;
        if !self.0.iter().any(|root| path.starts_with(root)) {
            return Err(HocketError::RepositoryDenied);
        }
        Ok(path)
    }

    fn check_git_dirs(&self, repo: &Path) -> Result<()> {
        // A linked checkout can have its .git file, admin directory and
        // common directory in three different places.
        let dot = repo.join(".git");
        let admin = match dot.symlink_metadata() {
            Ok(_) => {
                let path = self.checked(&dot)?;
                if path.is_file() {
                    let target = gix::discover::path::from_gitdir_file(&dot).map_err(|_| {
                        HocketError::InvalidSpec("cannot read Git directory".into())
                    })?;
                    self.checked(&target)?
                } else {
                    path
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let common = crate::worktree::common_git_dir(&admin)
            .map_err(|_| HocketError::InvalidSpec("cannot read common Git directory".into()))?;
        self.checked(&common)?;
        Ok(())
    }
}

impl CommandPolicy for RepoRoots {
    fn resolve_repo<'a>(&self, repo: &'a Path) -> Result<Cow<'a, Path>> {
        if self.0.is_empty() {
            return Ok(Cow::Borrowed(repo));
        }
        let path = self.checked(repo)?;
        if !path.is_dir() {
            return Err(HocketError::InvalidSpec("repo must be a directory".into()));
        }
        self.check_git_dirs(&path)?;
        Ok(Cow::Owned(path))
    }

    fn check(&self, _command: &str) -> Result<()> {
        Ok(())
    }
}
