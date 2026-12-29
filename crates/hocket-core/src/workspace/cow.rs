//! Disposable local copies. The managed Git objects are always authoritative.
//! Never use hard links between the template, a command and another task.
use std::fs::{self, File};
use std::io;
use std::path::Path;

use nix::libc;

fn unsupported(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(
            libc::EXDEV
                | libc::ENOTSUP
                | libc::ENOSYS
                | libc::EINVAL
                | libc::ENOTTY
                | libc::EPERM
                | libc::EISDIR
        )
    )
}

#[cfg(target_os = "macos")]
fn try_clone(src: &Path, dst: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let src = CString::new(src.as_os_str().as_bytes())?;
    let dst = CString::new(dst.as_os_str().as_bytes())?;
    // SAFETY: live NUL-terminated paths, no borrowed output. Both names
    // belong to the daemon. The destination must be a fresh entry.
    const CLONE_NOFOLLOW: u32 = 1;
    if unsafe { libc::clonefile(src.as_ptr(), dst.as_ptr(), CLONE_NOFOLLOW) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn try_clone(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let input = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(src)?;
    let output = File::create_new(dst)?;
    // SAFETY: FICLONE takes a source fd by value. Both descriptors stay
    // open during the call and the destination was created exclusively.
    if unsafe { libc::ioctl(output.as_raw_fd(), libc::FICLONE, input.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        let e = io::Error::last_os_error();
        fs::remove_file(dst)?;
        Err(e)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn try_clone(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::from_raw_os_error(libc::ENOTSUP))
}

/// Probe the actual pair of roots. A Linux host can have filesystems with
/// different reflink capabilities, even within a single container.
pub(super) fn supported(store: &Path, tasks: &Path) -> io::Result<bool> {
    let name = format!(".clone-{}", uuid::Uuid::new_v4());
    let src = store.join(&name);
    let dst = tasks.join(name);
    let mut probe = File::create_new(&src)?;
    let result = (|| {
        use std::io::Write;
        probe.write_all(b"hocket")?;
        match try_clone(&src, &dst) {
            Ok(()) => {
                fs::remove_file(dst)?;
                Ok(true)
            }
            Err(e) if unsupported(&e) => Ok(false),
            Err(e) => Err(e),
        }
    })();
    fs::remove_file(src)?;
    result
}

pub(super) const BASE: &str = "checkout-base";
const BUILDING: &str = "checkout-base.tmp";

/// Neither a partial copy nor a cache from a previous daemon is trusted.
pub(super) fn reset(dir: &Path) -> io::Result<()> {
    for name in [BASE, BUILDING] {
        match fs::remove_dir_all(dir.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            result => result?,
        }
    }
    Ok(())
}

/// A concurrent first reader can use Git while another builds the cache.
/// Nothing is visible at BASE until the complete tree has been materialized.
pub(super) fn prepare(
    dir: &Path,
    fill: impl FnOnce(&Path) -> super::Result<()>,
) -> super::Result<bool> {
    let base = dir.join(BASE);
    if base.try_exists()? {
        return Ok(base.symlink_metadata()?.is_dir());
    }
    let staging = dir.join(BUILDING);
    match fs::create_dir(&staging) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        result => result?,
    }
    if base.try_exists()? {
        fs::remove_dir(staging)?;
        return Ok(base.symlink_metadata()?.is_dir());
    }
    let result = fill(&staging).and_then(|()| Ok(fs::rename(&staging, &base)?));
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result.map(|()| true)
}

// APFS can clone a complete private hierarchy. Linux FICLONE operates on
// regular files. An unsupported operation falls back to managed Git data.
pub(super) fn clone_into(src: &Path, dst: &Path) -> io::Result<bool> {
    match try_clone(src, dst) {
        Ok(()) => Ok(true),
        Err(e) if unsupported(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn clones_are_private_and_unknown_io_errors_propagate() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        for code in [libc::EXDEV, libc::ENOTSUP, libc::ENOTTY] {
            assert!(unsupported(&io::Error::from_raw_os_error(code)));
        }
        assert!(!unsupported(&io::Error::from_raw_os_error(libc::EIO)));
        let tasks = tempfile::tempdir().unwrap();
        let can_clone = supported(root, tasks.path()).unwrap();
        assert_eq!(fs::read_dir(tasks.path()).unwrap().count(), 0);
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
        let source = root.join("source");
        let dest = tasks.path().join("copy");
        fs::write(&source, b"initial").unwrap();
        assert_eq!(clone_into(&source, &dest).unwrap(), can_clone);
        if can_clone {
            assert_ne!(
                source.metadata().unwrap().ino(),
                dest.metadata().unwrap().ino()
            );
            assert_eq!(fs::read(&dest).unwrap(), b"initial");
            fs::write(&dest, b"edited").unwrap();
            assert_eq!(fs::read(source).unwrap(), b"initial");
        } else {
            assert!(!dest.exists());
        }
    }

    #[test]
    fn incomplete_templates_never_become_visible_to_readers() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let failed = prepare(root, |path| {
            fs::write(path.join("partial"), b"x")?;
            assert!(!prepare(root, |_| panic!("duplicate builder"))?);
            Err(io::Error::other("interrupted").into())
        });
        assert!(failed.is_err());
        assert!(!root.join(BASE).exists() && !root.join(BUILDING).exists());
        assert!(prepare(root, |_| Ok(())).unwrap());
        assert!(prepare(root, |_| panic!("already built")).unwrap());
        reset(root).unwrap();
        assert!(!root.join(BASE).exists());
    }
}
