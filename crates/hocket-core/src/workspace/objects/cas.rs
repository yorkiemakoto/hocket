//! The existing Git object fanouts are a content index. An immutable file
//! can have a name in several live bases. Unlinking the last name reclaims
//! the bytes, even across crashes, without a second reference-count ledger.
use super::*;
use std::io::{self, BufRead, BufReader};

// Link only identical, sealed encodings in Hocket's own unpublished base.
// In particular, never link from a user repo, a template, or a checkout.
// Reuse is optional. A miss leaves the independently validated file intact.
pub(in crate::workspace) fn identical(a: &Path, b: &Path) -> io::Result<bool> {
    let open = |path: &Path| {
        File::options()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(path)
    };
    let (a, b) = (open(a)?, open(b)?);
    let (left, right) = (a.metadata()?, b.metadata()?);
    if !left.is_file()
        || !right.is_file()
        || !left.permissions().readonly()
        || left.mode() != right.mode()
        || left.len() != right.len()
    {
        return Ok(false);
    }
    let (mut a, mut b) = (BufReader::new(a), BufReader::new(b));
    loop {
        let (x, y) = (a.fill_buf()?, b.fill_buf()?);
        if x.is_empty() || y.is_empty() {
            return Ok(x == y);
        }
        let n = x.len().min(y.len());
        if x[..n] != y[..n] {
            return Ok(false);
        }
        a.consume(n);
        b.consume(n);
    }
}

// Another name in the new owner lets either base expire first. The
// validated destination stays intact until the replacement is ready.
pub(in crate::workspace) fn coalesce(src: &Path, dst: &Path, tmp: &Path) -> bool {
    if !identical(src, dst).unwrap_or(false) || fs::hard_link(src, tmp).is_err() {
        return false;
    }
    if fs::rename(tmp, dst).is_err() {
        let _ = fs::remove_file(tmp);
        return false;
    }
    true
}

pub(in crate::workspace) fn share(dir: &Path, sources: &[PathBuf]) -> Result<()> {
    if sources.is_empty() {
        return Ok(());
    }
    let objects = dir.join("store.git/objects");
    let tmp = dir.join("cas-link");
    let mut shared = 0;
    for bucket in objects.read_dir()? {
        let bucket = bucket?;
        let name = bucket.file_name();
        if name != "pack" && name.len() != 2 {
            continue;
        }
        let donors: Vec<_> = sources
            .iter()
            .map(|base| base.join("store.git/objects").join(&name))
            .filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
            .collect();
        for file in bucket.path().read_dir()? {
            let file = file?;
            let dst = file.path();
            for donor in &donors {
                let src = donor.join(file.file_name());
                if coalesce(&src, &dst, &tmp) {
                    shared += 1;
                    break;
                }
            }
        }
    }
    tracing::debug!(target:"hocket::timing",shared,"workspace shared Git objects");
    Ok(())
}

// A bounded hint for expanded files. A missing, retired or stale template
// is just a miss. Verify against the import bytes, also after a restart.
#[derive(Default)]
pub(in crate::workspace) struct Seeds(Mutex<HashMap<ObjectId, PathBuf>>);

impl Seeds {
    pub(in crate::workspace) fn retire(&self, dir: &Path) {
        crate::lock(&self.0).retain(|_, v| !v.starts_with(dir));
    }

    pub(super) fn remember(&self, dir: &Path, files: &Files) {
        let mut map = crate::lock(&self.0);
        for (name, (kind, oid)) in files {
            if map.len() >= MAX_FILES {
                break;
            }
            if *kind != EntryKind::Link && name.len() <= 256 {
                map.entry(*oid)
                    .or_insert_with(|| dir.join(cow::BASE).join(name));
            }
        }
    }

    pub(super) fn write(
        &self,
        root: &Path,
        name: &str,
        kind: EntryKind,
        id: ObjectId,
        bytes: &[u8],
    ) -> Result<()> {
        if kind == EntryKind::Link {
            return Ok(());
        }
        let donor = crate::lock(&self.0).get(&id).cloned();
        if let Some(src) = donor {
            let dst = root.join(name);
            fs::create_dir_all(dst.parent().unwrap())?;
            if src
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
                && cow::clone_into(&src, &dst).unwrap_or(false)
            {
                if fs::read(&dst)?.as_slice() == bytes {
                    fs::set_permissions(
                        &dst,
                        fs::Permissions::from_mode(if kind == EntryKind::BlobExecutable {
                            0o755
                        } else {
                            0o644
                        }),
                    )?;
                    return Ok(());
                }
                fs::remove_file(&dst)?;
            }
        }
        write_file(root, name, kind, bytes)
    }
}

#[cfg(test)]
#[test]
fn same_name_and_size_do_not_authorize_a_link() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a");
    let b = root.path().join("b");
    let tmp = root.path().join("link");
    fs::write(&a, b"old").unwrap();
    fs::write(&b, b"new").unwrap();
    let seal = |path: &Path| fs::set_permissions(path, fs::Permissions::from_mode(0o444)).unwrap();
    seal(&a);
    seal(&b);
    assert!(!coalesce(&a, &b, &tmp));
    assert_eq!(fs::read(&b).unwrap(), b"new");
    fs::remove_file(&a).unwrap();
    fs::write(&a, b"new").unwrap();
    assert!(!coalesce(&a, &b, &tmp));
    seal(&a);
    assert!(coalesce(&a, &b, &tmp));
    assert_eq!(fs::metadata(&a).unwrap().nlink(), 2);
    fs::remove_file(&a).unwrap();
    assert_eq!(fs::read(&b).unwrap(), b"new");
}
