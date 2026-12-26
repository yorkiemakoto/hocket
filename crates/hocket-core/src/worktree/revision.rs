use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};
use std::io::ErrorKind;

use gix::revision::plumbing::spec::parse::delegate::Traversal;
use gix::{Commit, ObjectId, Repository};

use super::{invalid_repo, invalid_revision, HocketError, Result};

mod navigation;
use navigation::{Navigation, Step};

// libc does not expose the POSIX regex API on every Unix target (notably
// illumos and Solaris). Default to the Rust matcher outside known bindings.
#[cfg_attr(
    not(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        target_os = "l4re",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "aix",
        target_os = "nto",
    )),
    path = "revision/pattern_fallback.rs"
)]
mod pattern;
use pattern::MessagePattern;

pub(super) fn resolve(repo: &Repository, revision: &str) -> Result<ObjectId> {
    let source = Source { repo, revision };
    // gix 0.91's high-level traversal can discard an object read error,
    // or panic when a message search encounters both an error and no match.
    // Use its grammar but perform the object reads ourselves.
    if revision.starts_with(":/") || revision.contains(['^', '~']) {
        return source.walk();
    }
    Ok(source.commit(source.anchor(revision)?)?.id)
}

struct Source<'a> {
    repo: &'a Repository,
    revision: &'a str,
}

impl<'a> Source<'a> {
    fn anchor(&self, name: &str) -> Result<ObjectId> {
        let name = if name == "@" { "HEAD" } else { name };
        // Follow symbolic references before reading objects. This distinguishes
        // an unknown name or unborn HEAD from a ref with a missing target.
        if let Some(mut reference) = self.repo.try_find_reference(name).ok().flatten() {
            return reference
                .follow_to_object()
                .map(|id| id.detach())
                .map_err(|err| self.parse_error(err));
        }
        let spec = self
            .repo
            .rev_parse(name)
            .map_err(|err| self.parse_error(err))?;
        match spec.detach() {
            gix::revision::plumbing::Spec::Include(id) => Ok(id),
            _ => Err(invalid_revision(self.revision)),
        }
    }

    fn parse_error(&self, err: gix::Error) -> HocketError {
        if err.is_corrupted() || err.is_resource_exhausted() || err.can_retry() {
            self.storage_error(err)
        } else {
            invalid_revision(self.revision)
        }
    }

    fn storage_error(&self, err: gix::Error) -> HocketError {
        if err.is_permission_denied() {
            invalid_repo(self.repo.git_dir())
        } else {
            HocketError::Worktree(format!(
                "gix could not resolve base_ref {}: {err}",
                self.revision
            ))
        }
    }

    fn object(&self, id: ObjectId) -> Result<gix::Object<'a>> {
        self.repo.find_object(id).map_err(|err| {
            // A non-searchable object directory can look like a missing
            // object in gix. Recover the actual permission error.
            let hex = id.to_string();
            let path = self
                .repo
                .common_dir()
                .join("objects")
                .join(&hex[..2])
                .join(&hex[2..]);
            if path
                .metadata()
                .is_err_and(|e| e.kind() == ErrorKind::PermissionDenied)
            {
                invalid_repo(self.repo.git_dir())
            } else {
                self.storage_error(err)
            }
        })
    }

    // Read each target explicitly. A tree or blob cannot be checked out as
    // a commit, but is a legitimate ref to skip in a global message search.
    fn peel(&self, mut id: ObjectId) -> Result<Option<Commit<'a>>> {
        let mut tags = HashSet::new();
        loop {
            let object = self.object(id)?;
            match object.kind {
                gix::object::Kind::Tag => {
                    if !tags.insert(id) {
                        return Err(HocketError::Worktree(format!("cyclic Git tag at {id}")));
                    }
                    id = object
                        .into_tag()
                        .target_id()
                        .map_err(|err| self.storage_error(err))?
                        .detach();
                }
                gix::object::Kind::Commit => {
                    let commit = object.into_commit();
                    commit.decode().map_err(|err| self.storage_error(err))?;
                    return Ok(Some(commit));
                }
                _ => return Ok(None),
            }
        }
    }

    fn commit(&self, id: ObjectId) -> Result<Commit<'a>> {
        self.peel(id)?
            .ok_or_else(|| invalid_revision(self.revision))
    }

    fn walk(&self) -> Result<ObjectId> {
        let invalid = || invalid_revision(self.revision);
        let nav = Navigation::parse(self.revision).ok_or_else(invalid)?;
        if nav.unsupported {
            return Err(invalid());
        }
        let mut current = if self.revision.starts_with(":/") {
            None
        } else {
            let name = self.revision.split(['^', '~']).next().ok_or_else(invalid)?;
            Some(self.anchor(name)?)
        };
        let shallow = self
            .repo
            .shallow_commits()
            .map_err(|err| self.storage_error(err))?;
        let boundary = |id: &ObjectId| shallow.as_ref().is_some_and(|ids| ids.contains(id));
        for step in nav.steps {
            current = Some(match step {
                Step::RequireTag => {
                    let id = current.ok_or_else(invalid)?;
                    if self.object(id)?.kind != gix::object::Kind::Tag {
                        return Err(invalid());
                    }
                    id
                }
                Step::Peel => self.commit(current.ok_or_else(invalid)?)?.id,
                // Git treats rev^{/} as the starting commit even on systems
                // where regcomp rejects an empty expression.
                Step::Search(pattern, false) if pattern.is_empty() => {
                    self.commit(current.ok_or_else(invalid)?)?.id
                }
                Step::Search(pattern, negated) => {
                    pattern::with_pattern(&pattern, self.revision, |pattern| {
                        self.search(current, pattern, negated, boundary)
                    })?
                }
                Step::Traverse(kind) => {
                    let mut commit = self.commit(current.ok_or_else(invalid)?)?;
                    let (steps, parent) = match kind {
                        Traversal::NthAncestor(n) => (n, 0),
                        Traversal::NthParent(n) => (1, n.saturating_sub(1)),
                    };
                    for _ in 0..steps {
                        if boundary(&commit.id) {
                            return Err(invalid());
                        }
                        let next = commit
                            .parent_ids()
                            .nth(parent)
                            .ok_or_else(invalid)?
                            .detach();
                        commit = self.commit(next)?;
                    }
                    commit.id
                }
            });
        }
        Ok(self.commit(current.ok_or_else(invalid)?)?.id)
    }

    fn search(
        &self,
        start: Option<ObjectId>,
        pattern: &MessagePattern,
        negated: bool,
        boundary: impl Fn(&ObjectId) -> bool,
    ) -> Result<ObjectId> {
        // Git visits the newest committer time first and preserves insertion
        // order on ties. Do not inspect parents beyond a match or shallow tip.
        let mut pending = BinaryHeap::new();
        let mut seen = HashSet::new();
        let mut enqueue = |id: ObjectId, queue: &mut BinaryHeap<_>| -> Result<()> {
            if !seen.contains(&id) {
                if let Some(commit) = self.peel(id)? {
                    if !seen.insert(commit.id) {
                        return Ok(());
                    }
                    let time = commit.time().map_err(|err| self.storage_error(err))?;
                    queue.push((time.seconds, Reverse(seen.len()), commit.id));
                }
            }
            Ok(())
        };
        if let Some(id) = start {
            enqueue(id, &mut pending)?;
        } else {
            // Git prepends each ref to the starting list, then prepends HEAD
            // before the stable date sort. This matters for equal timestamps.
            if let Some(id) = self
                .repo
                .head()
                .map_err(|err| self.storage_error(err))?
                .id()
            {
                enqueue(id.detach(), &mut pending)?;
            }
            let refs = self
                .repo
                .references()
                .map_err(|err| self.storage_error(err))?;
            let mut tips = Vec::new();
            for item in refs.all().map_err(|err| self.storage_error(err))? {
                let id = item
                    .and_then(|mut r| r.follow_to_object())
                    .map_err(|err| self.storage_error(err))?;
                tips.push(id.detach());
            }
            for id in tips.into_iter().rev() {
                enqueue(id, &mut pending)?;
            }
        }
        while let Some((_, _, id)) = pending.pop() {
            let commit = self.commit(id)?;
            if pattern.is_match(commit.message_raw_sloppy())? != negated {
                return Ok(commit.id);
            }
            if !boundary(&id) {
                for parent in commit.parent_ids() {
                    enqueue(parent.detach(), &mut pending)?;
                }
            }
        }
        Err(invalid_revision(self.revision))
    }
}
