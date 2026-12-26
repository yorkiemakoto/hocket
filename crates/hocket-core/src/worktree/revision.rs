use std::io::ErrorKind;

use super::{invalid_repo, invalid_revision, HocketError, Result};

pub(super) fn resolve(repo: &gix::Repository, revision: &str) -> Result<gix::ObjectId> {
    let failure = |err: gix::Error| {
        if err.is_permission_denied() {
            return invalid_repo(repo.git_dir());
        }
        if err.is_resource_exhausted() || err.is_corrupted() || err.can_retry() {
            return storage_error(revision, err);
        }
        // Some gix lookups lose the underlying I/O error. Retry just the
        // referenced history, never scan the entire repository for damage.
        if err.is_not_found() || revision.contains('~') {
            if let Err(cause) = check_history(repo, revision) {
                return cause;
            }
        }
        invalid_revision(revision)
    };
    let spec = repo.rev_parse(revision).map_err(failure)?;
    let gix::revision::plumbing::Spec::Include(id) = spec.detach() else {
        return Err(invalid_revision(revision));
    };
    repo.find_object(id)
        .and_then(|object| object.peel_to_commit())
        .map(|commit| commit.id)
        .map_err(failure)
}

fn storage_error(revision: &str, err: gix::Error) -> HocketError {
    HocketError::Worktree(format!("gix could not resolve base_ref {revision}: {err}"))
}

// Called only on failure. An unknown name or a parent beyond the end of
// history is a client error. A ref or parent pointing at a missing object is
// a repository fault. gix can report both as NotFound, and its first-parent
// traversal can discard an object error as an out-of-range ancestor.
fn check_history(repo: &gix::Repository, revision: &str) -> Result<()> {
    let (anchor, mut suffix) =
        revision.split_at(revision.find(['^', '~', ':']).unwrap_or(revision.len()));
    let name = if anchor == "@" { "HEAD" } else { anchor };
    if name.is_empty() {
        return Ok(());
    }
    let Ok(id) = repo
        .find_reference(name)
        .and_then(|mut r| r.follow_to_object())
        .or_else(|_| repo.rev_parse_single(name))
    else {
        return Ok(());
    };
    let mut commit = read_commit(repo, id.detach(), revision)?;
    let shallow = repo
        .shallow_commits()
        .map_err(|err| storage_error(revision, err))?;
    loop {
        // Only replay parent selectors. Keep all other syntax, including
        // searches and ranges, under the revision parser's control.
        while let Some(rest) = suffix
            .strip_prefix("^{commit}")
            .or_else(|| suffix.strip_prefix("^{}"))
        {
            suffix = rest;
        }
        let Some(op @ (b'^' | b'~')) = suffix.as_bytes().first().copied() else {
            return Ok(());
        };
        suffix = &suffix[1..];
        let end = suffix.bytes().take_while(u8::is_ascii_digit).count();
        if !suffix[end..].is_empty() && !suffix[end..].starts_with(['~', '^', ':']) {
            return Ok(());
        }
        let count = match &suffix[..end] {
            "" => 1,
            num => num
                .parse::<usize>()
                .map_err(|_| invalid_revision(revision))?,
        };
        suffix = &suffix[end..];
        if count == 0 {
            continue;
        }
        let (steps, parent) = if op == b'~' {
            (count, 0)
        } else {
            (1, count - 1)
        };
        for _ in 0..steps {
            if shallow.as_ref().is_some_and(|ids| ids.contains(&commit.id)) {
                return Ok(());
            }
            let Some(next) = commit.parent_ids().nth(parent) else {
                return Ok(());
            };
            commit = read_commit(repo, next.detach(), revision)?;
        }
    }
}

fn read_commit<'a>(
    repo: &'a gix::Repository,
    id: gix::ObjectId,
    revision: &str,
) -> Result<gix::Commit<'a>> {
    let object = repo.find_object(id).map_err(|err| {
        // The loose-object lookup may treat a non-searchable fan-out
        // directory as a missing object. Ask the filesystem for the cause.
        let hex = id.to_string();
        let path = repo
            .common_dir()
            .join("objects")
            .join(&hex[..2])
            .join(&hex[2..]);
        if err.is_permission_denied()
            || path
                .metadata()
                .is_err_and(|e| e.kind() == ErrorKind::PermissionDenied)
        {
            invalid_repo(repo.git_dir())
        } else {
            storage_error(revision, err)
        }
    })?;
    object
        .peel_to_commit()
        .map_err(|_| invalid_revision(revision))
}
