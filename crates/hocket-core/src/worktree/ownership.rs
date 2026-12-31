use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use same_file::Handle;

use super::{validate_path, HocketError, Result};

pub(super) const STATE_DIR: &str = ".hocket-owners";
const OWNER: &str = ".hocket-owner";

// A valid .git file and both copies of a random token can survive a directory
// replacement. Bind the token to the directory opened at creation as well.
#[cfg(any(unix, windows))]
fn directory_id(checkout: &Handle) -> Result<Vec<u8>> {
    #[cfg(unix)]
    let (device, file) = (checkout.dev(), checkout.ino());
    #[cfg(windows)]
    let (device, file) = {
        let info = winapi_util::file::information(checkout.as_file())?;
        (info.volume_serial_number(), info.file_index())
    };
    let mut id = Vec::from(device.to_le_bytes());
    id.extend(file.to_le_bytes());
    // Some filesystems recycle file numbers quickly. Include birth time
    // when the filesystem supplies it, without relying on mutable mtime.
    if let Ok(created) = checkout.as_file().metadata()?.created() {
        if let Ok(timestamp) = created.duration_since(std::time::UNIX_EPOCH) {
            id.extend(timestamp.as_nanos().to_le_bytes());
        }
    }
    Ok(id)
}

#[cfg(not(any(unix, windows)))]
fn directory_id(_: &Handle) -> Result<Vec<u8>> {
    Err(HocketError::Unsupported(
        "no persistent directory identity on this platform".into(),
    ))
}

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
            HocketError::WorktreeOwnership(format!(
                "cannot identify the directory created at {}, preserving it: {err}",
                self.path.display()
            ))
        })
    }

    // Keep both handles open across waits, including the wait to roll back.
    pub fn check_checkout(&self, checkout: &Handle) -> Result<()> {
        if !self.state.symlink_metadata().is_ok_and(|m| m.is_file())
            || !Handle::from_path(&self.state).is_ok_and(|current| current == self.handle)
        {
            return Err(HocketError::WorktreeOwnership(
                "worktree reservation changed".into(),
            ));
        }
        if !self.path.symlink_metadata().is_ok_and(|m| m.is_dir())
            || !Handle::from_path(&self.path).is_ok_and(|current| current == *checkout)
        {
            return Err(HocketError::WorktreeOwnership(format!(
                "cannot confirm original directory identity at {}, preserving checkout",
                self.path.display()
            )));
        }
        Ok(())
    }

    // A successful hook can replace a checkout with another fully linked
    // worktree. Valid links alone do not prove it is the one we reserved.
    pub fn record(&mut self, admin: &Path, checkout: &Handle) -> Result<()> {
        self.check_checkout(checkout)?;
        let mut token = uuid::Uuid::new_v4().as_bytes().to_vec();
        token.extend(directory_id(checkout)?);
        fs::File::create_new(admin.join(OWNER))?.write_all(&token)?;
        let mut file = self.handle.as_file();
        file.set_len(0)?;
        file.write_all(&token)?;
        self.keep = true;
        Ok(())
    }

    pub fn verify_registration(&self, admin: &Path, checkout: &Handle) -> Result<()> {
        // Waiting for the repository lock may have given an external Git
        // operation time to replace the checkout or change either link.
        self.check_checkout(checkout)?;
        if !registration(&self.path).is_ok_and(|current| current == admin) {
            return Err(HocketError::WorktreeOwnership(
                "worktree registration changed".into(),
            ));
        }
        self.verify(admin, checkout)
    }

    // Once a checkout has gone, only an exact marker pair can authorize
    // pruning the stale registration. Never accept two empty markers.
    pub fn paired_token(&self, admin: &Path) -> Result<Vec<u8>> {
        let token = fs::read(&self.state).map_err(|err| {
            HocketError::WorktreeOwnership(format!(
                "cannot verify ownership of {}: {err}",
                self.path.display()
            ))
        })?;
        let owner = admin.join(OWNER);
        if token.len() < 32
            || !owner.symlink_metadata().is_ok_and(|m| m.is_file())
            || !fs::read(owner).is_ok_and(|bytes| bytes == token)
        {
            return Err(HocketError::WorktreeOwnership(format!(
                "{} changed ownership",
                self.path.display()
            )));
        }
        Ok(token)
    }

    pub fn verify(&self, admin: &Path, checkout: &Handle) -> Result<()> {
        let token = self.paired_token(admin)?;
        if !directory_id(checkout).is_ok_and(|id| token.get(16..) == Some(id.as_slice())) {
            return Err(HocketError::WorktreeOwnership(format!(
                "{} has missing or mismatched directory identity, preserving checkout",
                self.path.display()
            )));
        }
        Ok(())
    }

    pub fn removed(mut self) {
        self.keep = false;
    }
}

// Before record() succeeds we own only our reserved directory. A marker
// already in the private directory cannot be assumed to belong to this add.
pub(super) fn check_unclaimed(admin: &Path) -> Result<()> {
    match admin.join(OWNER).symlink_metadata() {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        _ => Err(HocketError::WorktreeOwnership(format!(
            "cannot confirm unclaimed registration at {}",
            admin.display()
        ))),
    }
}

// A failed CLI hook may have removed or damaged .git. Find the private
// directory from the source side so we still check its ownership marker.
pub(super) fn check_rollback_registration(common: &Path, path: &Path) -> Result<()> {
    let ambiguous = || {
        HocketError::WorktreeOwnership(format!(
            "cannot confirm a unique registration for {}",
            path.display()
        ))
    };
    let mut found = None;
    for entry in fs::read_dir(common.join("worktrees"))? {
        let admin = entry?.path();
        let Some(Ok(link)) =
            gix::discover::path::from_plain_file_relative_to_file(&admin.join("gitdir"))
        else {
            continue;
        };
        if link.file_name() != Some(".git".as_ref())
            || link.parent().and_then(|p| p.canonicalize().ok()).as_deref() != Some(path)
        {
            continue;
        }
        if found.replace(admin).is_some() {
            return Err(ambiguous());
        }
    }
    let admin = found.ok_or_else(ambiguous)?;
    if registration(path).is_ok_and(|current| current != admin) {
        return Err(ambiguous());
    }
    check_unclaimed(&admin)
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
