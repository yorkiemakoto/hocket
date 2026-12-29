//! Flush a set of local files before publishing a workspace in SQLite.
use std::{fs::File, io, path::Path};

#[cfg(target_os = "macos")]
use {
    nix::fcntl::{fcntl, FcntlArg},
    std::os::unix::fs::MetadataExt,
};

/// On macOS fsync each changed file and directory, then drain the device
/// cache once. Darwin fcntl(2) documents that F_FULLFSYNC also covers
/// earlier fsyncs on the same device. Never batch across mount points.
/// Other platforms keep their usual sync_all per file and directory.
pub(crate) struct SyncBatch {
    directory: File,
    #[cfg(target_os = "macos")]
    device: u64,
}

impl SyncBatch {
    pub(crate) fn new(root: &Path) -> io::Result<Self> {
        let directory = File::open(root)?;
        Ok(Self {
            #[cfg(target_os = "macos")]
            device: directory.metadata()?.dev(),
            directory,
        })
    }

    pub(crate) fn path(&self, path: impl AsRef<Path>) -> io::Result<()> {
        self.file(&File::open(path)?)
    }

    /// Start writeback on a small group of loose objects before waiting on
    /// any one of them. Always fsync the same descriptors, even on success.
    pub(crate) fn objects(&self, paths: &[std::path::PathBuf]) -> io::Result<usize> {
        #[cfg(target_os = "linux")]
        if paths.len() > 1 {
            use nix::libc;
            use std::os::fd::AsRawFd;
            match paths.iter().map(File::open).collect::<io::Result<Vec<_>>>() {
                Ok(files) => {
                    let mut submitted = 0;
                    for file in &files {
                        // SAFETY: the descriptor is live, zero length means to EOF.
                        let rc = unsafe {
                            libc::sync_file_range(
                                file.as_raw_fd(),
                                0,
                                0,
                                libc::SYNC_FILE_RANGE_WRITE,
                            )
                        };
                        if rc != 0 {
                            let err = io::Error::last_os_error();
                            match err.raw_os_error() {
                                Some(
                                    libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP | libc::EPERM,
                                ) => break,
                                _ => return Err(err),
                            }
                        }
                        submitted += 1;
                    }
                    for file in &files {
                        self.file(file)?;
                    }
                    return Ok(submitted);
                }
                Err(e) if matches!(e.raw_os_error(), Some(libc::EMFILE | libc::ENFILE)) => (),
                Err(e) => return Err(e),
            }
        }
        for path in paths {
            self.path(path)?;
        }
        Ok(0)
    }

    pub(crate) fn tree(&self, root: &Path) -> io::Result<()> {
        for entry in std::fs::read_dir(root)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                self.tree(&entry.path())?;
            } else if kind.is_file() {
                self.path(entry.path())?;
            } else {
                return Err(io::Error::other("unexpected entry in private store"));
            }
        }
        self.path(root)
    }

    pub(crate) fn file(&self, file: &File) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            if file.metadata()?.dev() != self.device {
                return Err(io::Error::other("workspace crosses devices"));
            }
            nix::unistd::fsync(file)?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        file.sync_all()
    }

    /// Order a recovery marker before any provisional objects. Losing the
    /// marker is safe only if all subsequent writes are also lost. The final
    /// full sync in finish() must still succeed before the catalog commit.
    pub(crate) fn order_marker(&self, marker: &File) -> io::Result<()> {
        self.file(marker)?;
        #[cfg(target_os = "macos")]
        {
            fcntl(&self.directory, FcntlArg::F_BARRIERFSYNC)?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        self.directory.sync_all()
    }

    pub(crate) fn finish(self) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            fcntl(&self.directory, FcntlArg::F_FULLFSYNC)?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        self.directory.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_rejects_links_in_the_private_store() {
        let root = tempfile::tempdir().unwrap();
        let batch = SyncBatch::new(root.path()).unwrap();
        std::os::unix::fs::symlink("elsewhere", root.path().join("link")).unwrap();
        assert!(batch.tree(root.path()).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_different_device_cannot_join_the_flush() {
        let root = tempfile::tempdir().unwrap();
        let mut batch = SyncBatch::new(root.path()).unwrap();
        let file = File::create_new(root.path().join("pending")).unwrap();
        batch.device ^= 1;
        assert!(batch.order_marker(&file).is_err());
        assert!(batch.path(root.path()).is_err());
    }
}
