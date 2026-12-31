//! Keep link blobs in Git. Templates, regular-file writers and compiler
//! caches never see a filesystem link. Only a private checkout gets one.
use super::*;
use std::os::unix::fs::symlink;

fn target(repo: &Repository, id: ObjectId) -> Result<String> {
    let header = repo.find_header(id).map_err(git_error)?;
    if header.size() > 4096 || header.kind() != gix::objs::Kind::Blob {
        return Err(invalid("expected a short symbolic link blob"));
    }
    let data = repo.find_blob(id).map_err(git_error)?.detach().data;
    if blob_id(&data, id)? != id {
        return Err(git_error("damaged symbolic link"));
    }
    String::from_utf8(data).map_err(|_| invalid("expected a UTF-8 symbolic link"))
}

fn blob_id(data: &[u8], expected: ObjectId) -> Result<ObjectId> {
    gix::objs::compute_hash(expected.kind(), gix::objs::Kind::Blob, data).map_err(git_error)
}

// Resolve against Git names, never the source filesystem. Only leading
// parent steps are allowed: folding 'alias/../' lexically is not safe.
fn check(files: &Files, name: &str, raw: &str) -> Result<()> {
    let mut parent = name.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut rest = raw;
    loop {
        if let Some(next) = rest.strip_prefix("./") {
            rest = next;
        } else if let Some(next) = rest.strip_prefix("../") {
            if parent.is_empty() {
                return Err(invalid("symbolic link escapes the workspace"));
            }
            parent = parent.rsplit_once('/').map_or("", |(dir, _)| dir);
            rest = next;
        } else {
            break;
        }
    }
    let dest = if parent.is_empty() {
        rest.to_owned()
    } else {
        format!("{parent}/{rest}")
    };
    check_path(&dest)?;
    if let Some((kind, _)) = files.get(&dest) {
        if *kind != EntryKind::Link {
            return Ok(());
        }
    } else {
        let prefix = format!("{dest}/");
        if !name.starts_with(&prefix)
            && files
                .range(prefix.clone()..)
                .next()
                .is_some_and(|(key, _)| key.starts_with(&prefix))
        {
            return Ok(());
        }
    }
    Err(invalid(
        "expected a direct link to a tracked file or directory",
    ))
}

pub(super) fn validate(repo: &Repository, files: &Files) -> Result<()> {
    for (name, &(kind, id)) in files {
        if kind == EntryKind::Link {
            check(files, name, &target(repo, id)?)?;
        }
    }
    Ok(())
}

pub(super) fn install(repo: &Repository, root: &Path, links: &Files) -> Result<()> {
    // Reserve every parent before adding the first link. Even a case-folded
    // collision then fails at symlink(2) instead of redirecting a later write.
    for name in links.keys() {
        fs::create_dir_all(root.join(name).parent().unwrap())?;
    }
    for (name, &(_, id)) in links {
        symlink(target(repo, id)?, root.join(name))?;
    }
    Ok(())
}

pub(super) fn verify(path: &Path, id: ObjectId) -> Result<u64> {
    let dest = fs::read_link(path)?;
    let bytes = dest.as_os_str().as_encoded_bytes();
    if blob_id(bytes, id)? != id {
        return Err(invalid("cannot retarget a tracked symbolic link"));
    }
    Ok(bytes.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_tracked_targets_inside_the_snapshot_are_valid() {
        let id = ObjectId::empty_blob(gix::hash::Kind::Sha1);
        let files = Files::from([
            ("lib/src/file".into(), (EntryKind::Blob, id)),
            ("lib/src/tool".into(), (EntryKind::BlobExecutable, id)),
            ("lib/src/link".into(), (EntryKind::Link, id)),
            ("alias".into(), (EntryKind::Link, id)),
        ]);
        for target in ["./lib/src/file", "lib/src/tool", "lib/src"] {
            check(&files, "alias", target).unwrap();
        }
        check(&files, "lib/src/link", "../../lib/src/file").unwrap();
        for target in [
            "",
            "/lib/src",
            "../lib/src",
            ".git/HEAD",
            "alias",
            "alias/../lib/src",
            "lib/src/link",
            "lib/src/link/file",
            "missing",
            "lib/s",
            "lib\\src",
            "lib/src/file\0",
        ] {
            assert!(check(&files, "alias", target).is_err(), "{target:?}");
        }
        assert!(check(&files, "lib/src/link", "../../lib").is_err());
        assert!(check(&files, "lib/src/link", "../../../lib/src/file").is_err());
    }
}
