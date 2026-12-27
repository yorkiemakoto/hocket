use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use same_file::Handle;

use super::{validate_path, HocketError, Result};

pub(super) const STATE_DIR: &str = ".hocket-owners";
const OWNER: &str = ".hocket-owner";

// Git may delete the checkout itself during a failed add. Lock a separate
// file for the whole attempt, including rollback, across backend instances.
// The OS releases the lock on process exit. A successful add leaves its
// ownership token here and in the private Git directory for restart recovery.
pub(super) struct Reservation {
    pub path: PathBuf,
    state: PathBuf,
    handle: Handle,
    keep: bool,
}

pub(super) fn reserve(root: &Path, task_id: &str) -> Result<Reservation> {
    let path = root.join(task_id);
    if path.file_name() != Some(task_id.as_ref()) {
        return Err(HocketError::Worktree(format!(
            "invalid task id {task_id:?}"
        )));
    }
    let reservation = Reservation::acquire(root, &path)?;
    if path.try_exists()? {
        return Err(HocketError::Worktree(format!(
            "{} already exists",
            path.display()
        )));
    }
    Ok(reservation)
}

impl Reservation {
    pub fn acquire(root: &Path, path: &Path) -> Result<Self> {
        validate_path(root, path)?;
        let dir = root.join(STATE_DIR);
        match fs::create_dir(&dir) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists && dir.symlink_metadata()?.is_dir() => {}
            Err(e) => return Err(e.into()),
            Ok(()) => {}
        }
        let state = dir.join(path.file_name().expect("validated task name"));
        let file = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&state)?;
        file.try_lock()
            .map_err(|e| HocketError::Worktree(format!("cannot lock {}: {e}", path.display())))?;
        let keep = file.metadata()?.len() != 0;
        let handle = Handle::from_file(file)?;
        // A previous holder may have unlinked this file between open and lock.
        if !state.symlink_metadata()?.is_file() || Handle::from_path(&state)? != handle {
            return Err(HocketError::Worktree("worktree reservation changed".into()));
        }
        Ok(Self {
            path: path.to_owned(),
            state,
            handle,
            keep,
        })
    }

    pub fn create_directory(&self) -> Result<Handle> {
        fs::create_dir(&self.path)?;
        Handle::from_path(&self.path).map_err(|err| {
            super::rollback_error(err.into(), fs::remove_dir(&self.path).map_err(Into::into))
        })
    }

    // A successful hook can replace a checkout with another fully linked
    // worktree. Valid links alone do not prove it is the one we reserved.
    pub fn record(&mut self, admin: &Path, checkout: &Handle) -> Result<()> {
        check_checkout(&self.path, checkout)?;
        let id = uuid::Uuid::new_v4();
        fs::File::create_new(admin.join(OWNER))?.write_all(id.as_bytes())?;
        let mut file = self.handle.as_file();
        file.set_len(0)?;
        file.write_all(id.as_bytes())?;
        self.keep = true;
        Ok(())
    }

    pub fn verify_registration(&self, admin: &Path) -> Result<()> {
        // Waiting for the repository lock may have given an external Git
        // operation time to replace the checkout or change either link.
        if registration(&self.path)? != admin {
            return Err(HocketError::Worktree(
                "worktree registration changed".into(),
            ));
        }
        self.verify(admin)
    }

    pub fn verify(&self, admin: &Path) -> Result<()> {
        let token = fs::read(&self.state)?;
        if token.len() != 16 || token != fs::read(admin.join(OWNER))? {
            return Err(HocketError::Worktree(format!(
                "{} changed ownership",
                self.path.display()
            )));
        }
        Ok(())
    }

    pub fn removed(mut self) {
        self.keep = false;
    }
}

pub(super) fn check_checkout(path: &Path, checkout: &Handle) -> Result<()> {
    if !path.symlink_metadata()?.is_dir() || Handle::from_path(path)? != *checkout {
        return Err(HocketError::Worktree(format!(
            "{} was replaced",
            path.display()
        )));
    }
    Ok(())
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.keep && Handle::from_path(&self.state).is_ok_and(|current| current == self.handle)
        {
            let _ = fs::remove_file(&self.state);
        }
        // A concurrently spawning process can briefly inherit the descriptor.
        let _ = self.handle.as_file().unlock();
    }
}

// Resolve both directions before using the private directory. A relative
// link through the checkout stops resolving as soon as the checkout is gone.
pub(super) fn registration(path: &Path) -> Result<PathBuf> {
    let link = path.join(".git");
    let invalid = || HocketError::Worktree(format!("invalid worktree link at {}", path.display()));
    if !link.symlink_metadata()?.is_file() {
        return Err(invalid());
    }
    let admin = gix::discover::path::from_gitdir_file(&link)
        .map_err(|_| invalid())?
        .canonicalize()?;
    let backlink = gix::discover::path::from_plain_file_relative_to_file(&admin.join("gitdir"))
        .ok_or_else(invalid)??;
    if backlink.canonicalize()? != link {
        return Err(invalid());
    }
    Ok(admin)
}
