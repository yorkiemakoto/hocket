//! Opportunistic removal of independent subtrees on an OverlayFS task root.
//! The ordinary retirement pass always removes the rest and confirms success.
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;

use nix::libc;
use nix::sys::statfs::{statfs, PROC_SUPER_MAGIC};

use super::{OverlayActivity, OverlayPressure, MAINTENANCE_SLOTS};

// Limit planning even if a command left an unusually wide directory tree.
const MAX_PARENTS: usize = 32;
const MAX_SUBTREES: usize = 512;
const MIN_SUBTREES: usize = 16;

fn anchored(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

fn open_dir(path: PathBuf) -> io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

// Each path has exactly one untrusted component below a pinned descriptor.
// remove_dir_all does not follow a symlink at that final component. Keep
// every parent open until both workers finish, including on error.
#[derive(Default)]
struct Plan {
    parents: Vec<File>,
    paths: Vec<PathBuf>,
}

impl Plan {
    fn collect(checkout: &File) -> io::Result<Self> {
        let repo = open_dir(anchored(checkout).join("repo"))?;
        let mut plan = Self::default();
        for entry in fs::read_dir(anchored(&repo))?.take(MAX_SUBTREES) {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let parent = open_dir(entry.path())?;
            for child in fs::read_dir(anchored(&parent))?.take(MAX_SUBTREES) {
                let child = child?;
                if child.file_type()?.is_dir() {
                    plan.paths.push(child.path());
                    if plan.paths.len() == MAX_SUBTREES {
                        break;
                    }
                }
            }
            plan.parents.push(parent);
            if plan.parents.len() == MAX_PARENTS || plan.paths.len() == MAX_SUBTREES {
                break;
            }
        }
        Ok(plan)
    }

    fn remove(&self, pressure: &OverlayPressure) -> io::Result<()> {
        let next = AtomicUsize::new(0);
        let run = |helper: bool| -> io::Result<()> {
            while !helper || pressure.foreground.load(Relaxed) == 0 {
                let Some(path) = self.paths.get(next.fetch_add(1, Relaxed)) else {
                    break;
                };
                fs::remove_dir_all(path)?;
            }
            Ok(())
        };
        thread::scope(|scope| {
            let helper = thread::Builder::new().spawn_scoped(scope, || {
                let _helper = OverlayActivity::new(&pressure.cleanup_helpers);
                run(true)
            })?;
            let primary = run(false);
            let secondary = helper
                .join()
                .map_err(|_| io::Error::other("cleanup helper panicked"))?;
            primary.and(secondary)
        })
    }
}

pub(super) fn prune(checkout: &File, pressure: &OverlayPressure) -> bool {
    // At most one helper per maintenance permit. No waiting for CPU or
    // another checkout. A large checkout or save stops further helper claims.
    if pressure.foreground.load(Relaxed) != 0
        || thread::available_parallelism().map_or(1, usize::from) < 2 * MAINTENANCE_SLOTS
        || !statfs("/proc/self/fd").is_ok_and(|s| s.filesystem_type() == PROC_SUPER_MAGIC)
    {
        return false;
    }
    if let Ok(plan) = Plan::collect(checkout) {
        if plan.paths.len() >= MIN_SUBTREES && pressure.foreground.load(Relaxed) == 0 {
            let removed = plan.remove(pressure);
            tracing::debug!(target: "hocket::timing", subtrees = plan.paths.len(),
                complete = removed.is_ok(), "workspace parallel cleanup");
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn pinned_parents_and_leaf_symlinks_keep_other_trees_intact() {
        let temp = tempfile::tempdir().unwrap();
        let checkout = temp.path().join("checkout");
        let parent = checkout.join("repo/src");
        let other = temp.path().join("other");
        fs::create_dir_all(other.join("lib")).unwrap();
        fs::write(other.join("lib/keep"), b"other").unwrap();
        fs::create_dir_all(parent.join("lib")).unwrap();
        fs::create_dir_all(parent.join("bin")).unwrap();
        symlink(&other, checkout.join("repo/link")).unwrap();
        let dir = File::open(&checkout).unwrap();
        let plan = Plan::collect(&dir).unwrap();
        assert_eq!(plan.paths.len(), 2);
        fs::remove_dir(parent.join("bin")).unwrap();
        symlink(other.join("lib"), parent.join("bin")).unwrap();
        let original = checkout.join("repo/old");
        fs::rename(&parent, &original).unwrap();
        symlink(&other, &parent).unwrap();
        let pressure = OverlayPressure::default();
        plan.remove(&pressure).unwrap();
        assert_eq!(pressure.cleanup_helpers.load(Relaxed), 0);
        assert_eq!(fs::read_dir(original).unwrap().count(), 0);
        assert_eq!(fs::read(other.join("lib/keep")).unwrap(), b"other");
    }

    #[test]
    fn skip_an_active_checkout_and_refuse_a_linked_repo() {
        let temp = tempfile::tempdir().unwrap();
        let dir = File::open(temp.path()).unwrap();
        symlink(temp.path(), temp.path().join("repo")).unwrap();
        let pressure = OverlayPressure::default();
        let _writer = OverlayActivity::new(&pressure.foreground);
        assert!(!prune(&dir, &pressure));
        assert!(Plan::collect(&dir).is_err());
    }
}
