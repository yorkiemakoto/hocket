//! A shared immutable base and private workspace deltas. Import and snapshot
//! operate on raw blobs, independent of user hooks, index and clean filters.
use super::*;
use crate::durability::SyncBatch;
use crate::worktree::{gix_options, GixBackend};
use gix::objs::{tree::EntryKind, Write as _};
use gix::{ObjectId, Repository};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Mutex,
};
use std::time::Instant;

const PARALLEL_FILES: usize = 1024;
const MAX_FILES: usize = 100_000;
const MAX_FILE: u64 = 64 << 20;
const MAX_DIFF: u64 = 1 << 20;
pub(super) type Files = BTreeMap<String, (EntryKind, ObjectId)>;

pub(super) mod cas;
mod links;
mod merge;
pub(super) mod tracked;
pub(super) use merge::merge;

fn git_error(err: impl std::fmt::Display) -> Error {
    Error::Worktree(format!("workspace Git operation failed: {err}"))
}

pub(super) fn open_store(bare: &Path) -> Result<Repository> {
    gix::open_opts(bare, gix::open::Options::isolated().open_path_as_is(true)).map_err(git_error)
}

fn git(cwd: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args(["-c", "core.hooksPath=/dev/null", "-c", "gc.auto=0"])
        .stdin(Stdio::null());
    cmd
}

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if !status.success() {
        return Err(git_error(status));
    }
    Ok(())
}

pub(super) fn check_path(path: &str) -> Result<()> {
    if path.len() > 4096
        || path.split('/').count() > 128
        || path.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part.eq_ignore_ascii_case(".git")
                || part.contains(['\0', '\\'])
        })
    {
        return Err(invalid(
            "expected a relative file path outside Git metadata",
        ));
    }
    Ok(())
}

pub(super) fn oid(text: &str) -> Result<ObjectId> {
    ObjectId::from_hex(text.as_bytes()).map_err(git_error)
}

fn entries(repo: &Repository, tree: ObjectId) -> Result<Files> {
    collect_entries(repo, tree, |_| {})
}

fn collect_entries(
    repo: &Repository,
    tree: ObjectId,
    mut visit_tree: impl FnMut(ObjectId),
) -> Result<Files> {
    let mut files = Files::new();
    let mut has_links = false;
    let mut pending = vec![(String::new(), tree)];
    while let Some((prefix, id)) = pending.pop() {
        let dir = repo.find_tree(id).map_err(git_error)?;
        visit_tree(id);
        for entry in dir.iter() {
            let entry = entry.map_err(git_error)?;
            let name = std::str::from_utf8(entry.filename())
                .map_err(|_| invalid("workspace paths must be UTF-8"))?;
            if name.contains('/') {
                return Err(invalid("invalid tree component"));
            }
            let path = format!("{prefix}{name}");
            check_path(&path)?;
            if files.len() + pending.len() >= MAX_FILES {
                return Err(Error::WorkspaceLimit("too many paths".into()));
            }
            match entry.kind() {
                EntryKind::Tree => pending.push((format!("{path}/"), entry.object_id())),
                kind @ (EntryKind::Blob | EntryKind::BlobExecutable | EntryKind::Link) => {
                    has_links |= kind == EntryKind::Link;
                    if files.insert(path, (kind, entry.object_id())).is_some() {
                        return Err(invalid("duplicate tree entry"));
                    }
                }
                _ => return Err(invalid("workspace submodules are unsupported")),
            }
        }
    }
    if has_links {
        links::validate(repo, &files)?;
    }
    Ok(files)
}

fn charge(bytes: &mut u64, size: u64, budget: u64) -> Result<()> {
    *bytes = bytes.saturating_add(size);
    if size > MAX_FILE || *bytes > budget {
        return Err(Error::WorkspaceLimit("file or retained byte limit".into()));
    }
    Ok(())
}

fn build_tree(dest: &Repository, files: Files) -> Result<ObjectId> {
    // Git implementations can synthesize this well-known ID without
    // persisting a loose object. A private ref needs a durable target.
    if files.is_empty() {
        return dest
            .objects
            .write_buf(gix::objs::Kind::Tree, b"")
            .map_err(git_error);
    }
    let mut tree = dest
        .edit_tree(ObjectId::empty_tree(dest.object_hash()))
        .map_err(git_error)?;
    for (path, (kind, id)) in files {
        tree.upsert(path, kind, id).map_err(git_error)?;
    }
    Ok(tree.write().map_err(git_error)?.detach())
}

// Both the private store and detached checkouts need a repository without
// templates. Write a fresh config from the destination filesystem and source
// object format, never copying hooks or config from a user repository.
fn init_git(
    admin: &Path,
    hash: gix::hash::Kind,
    caps: gix::fs::Capabilities,
    bare: bool,
) -> Result<()> {
    fs::create_dir(admin)?;
    for sub in [
        "objects/info",
        "objects/pack",
        "refs/heads",
        "refs/tags",
        "info",
        "hooks",
    ] {
        fs::create_dir_all(admin.join(sub))?;
    }
    let format = match hash {
        gix::hash::Kind::Sha1 => "repositoryformatversion = 0",
        gix::hash::Kind::Sha256 => {
            "repositoryformatversion = 1\n[extensions]\nobjectformat = sha256"
        }
        _ => return Err(git_error("unsupported object format")),
    };
    fs::write(
        admin.join("config"),
        format!(
            "[core]\nbare = {bare}\nlogallrefupdates = {}\nfilemode = {}\nignorecase = {}\nprecomposeunicode = {}\nsymlinks = {}\n{format}\n",
            !bare, caps.executable_bit, caps.ignore_case, caps.precompose_unicode, caps.symlink,
        ),
    )?;
    Ok(())
}

// Both raw import and Linux reflink creation do per-file I/O. Use at
// most three helpers, inline small jobs and join before using the tree.
fn file_chunks<T: Sync, U: Send>(
    files: &[T],
    work: impl Fn(&[T]) -> Result<U> + Send + Clone,
) -> Result<Vec<U>> {
    chunks_with_limit(files, 4, work)
}

fn chunks_with_limit<T: Sync, U: Send>(
    files: &[T],
    limit: usize,
    work: impl Fn(&[T]) -> Result<U> + Send + Clone,
) -> Result<Vec<U>> {
    if files.len() < PARALLEL_FILES {
        return Ok(vec![work(files)?]);
    }
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(limit));
    join_chunks(files.chunks(files.len().div_ceil(workers)), work)
}

pub(super) fn join_chunks<T: Send, U: Send>(
    mut chunks: impl Iterator<Item = T>,
    work: impl Fn(T) -> Result<U> + Send + Clone,
) -> Result<Vec<U>> {
    std::thread::scope(|scope| {
        let first = chunks.next().unwrap();
        let mut handles = Vec::new();
        for chunk in chunks {
            let work = work.clone();
            handles.push(std::thread::Builder::new().spawn_scoped(scope, move || work(chunk))?);
        }
        let mut values = vec![work(first)?];
        for handle in handles {
            values.push(
                handle
                    .join()
                    .map_err(|_| git_error("workspace I/O thread panicked"))??,
            );
        }
        Ok(values)
    })
}

pub(super) fn resolve(
    source: &Path,
    base_ref: &str,
    root: &Path,
) -> Result<(Repository, ObjectId)> {
    let (src, base) = GixBackend::resolve(source, base_ref, gix_options())?;
    if overlaps(&src.git_dir().canonicalize()?, root) {
        return Err(invalid("workspace root and Git directory overlap"));
    }
    Ok((src, base))
}

#[cfg(target_os = "linux")]
use pack::pack_base;
#[cfg(target_os = "linux")]
pub(super) mod cache;
#[cfg(target_os = "linux")]
mod pack;

// On Linux each reflink needs two opens and an ioctl. On trees with
// many small files, read the blobs directly instead of retaining a second
// uncompressed tree. Retained bytes are a cheap hint, never a quota check.
#[cfg(target_os = "linux")]
fn prefer_direct_reads(paths: usize, retained: u64) -> bool {
    const SMALL_FILE: u64 = 16 * 1024;
    paths >= PARALLEL_FILES && retained <= paths as u64 * SMALL_FILE
}

pub(super) fn import(
    src: &Repository,
    base: ObjectId,
    dir: &Path,
    id: String,
    limit: u64,
    seeds: Option<&cas::Seeds>,
) -> Result<SharedBase> {
    let bare = dir.join("store.git");
    init_git(
        &bare,
        src.object_hash(),
        gix::fs::Capabilities::probe_dir(dir),
        true,
    )?;
    fs::write(bare.join("HEAD"), format!("{base}\n"))?;
    let dest = open_store(&bare)?;
    let commit = src.find_commit(base).map_err(git_error)?;
    let root = commit.tree_id().map_err(git_error)?.detach();
    #[cfg(target_os = "linux")]
    let mut trees = BTreeSet::new();
    #[cfg(target_os = "linux")]
    let files = collect_entries(src, root, |id| {
        trees.insert(id);
    })?;
    #[cfg(not(target_os = "linux"))]
    let files = entries(src, root)?;
    let mut bytes = 0;
    let mut logical = 0;
    let mut unique = BTreeSet::new();
    let mut paths = Vec::with_capacity(files.len());
    for (name, &(kind, id)) in &files {
        let size = src.find_header(id).map_err(git_error)?.size();
        charge(&mut logical, size, limit)?;
        if unique.insert(id) {
            bytes += size;
        }
        paths.push((name.as_str(), kind, id));
    }
    #[cfg(target_os = "linux")]
    let seeds = seeds.filter(|_| !prefer_direct_reads(files.len(), bytes));
    let seed = dir.join(cow::BASE);
    if seeds.is_some() {
        fs::create_dir(&seed)?;
    }
    #[cfg(target_os = "linux")]
    let packed = (unique.len() >= PARALLEL_FILES)
        .then(|| pack_base(src, &bare, &unique, &trees))
        .transpose()?;
    #[cfg(not(target_os = "linux"))]
    let packed = None::<Repository>;
    let dest = if let Some(store) = packed {
        if let Some(seeds) = seeds {
            materialize_seed(&store, &seed, &files, seeds)?;
        }
        store
    } else {
        let source = src.clone();
        let store = dest.clone();
        let seed = &seed;
        file_chunks(&paths, move |chunk| {
            for &(name, kind, id) in chunk {
                let blob = source.find_blob(id).map_err(git_error)?;
                if store.write_blob(&blob.data).map_err(git_error)?.detach() != id {
                    return Err(git_error("damaged source blob"));
                }
                if let Some(seeds) = seeds {
                    seeds.write(seed, name, kind, id, &blob.data)?;
                }
            }
            Ok(())
        })?;
        dest
    };
    if let Some(seeds) = seeds {
        seeds.remember(dir, &files);
    }
    // Rebuild from validated paths even for packed inputs. The tree editor
    // hashes the entries and skips writing objects that the pack already has.
    if build_tree(&dest, files)? != root
        || dest
            .objects
            .write_buf(gix::objs::Kind::Commit, &commit.data)
            .map_err(git_error)?
            != base
    {
        return Err(git_error("source tree or commit failed validation"));
    }
    fs::write(bare.join("shallow"), format!("{base}\n"))?;
    // Only import writes this repository. No task or workspace revision
    // gets a writable ref, index or object directory in the shared base.
    Ok(SharedBase {
        id,
        commit: base.to_string(),
        tree: root.to_string(),
        bytes,
        logical,
    })
}

fn alternate(dir: &Path) -> String {
    format!("{}/store.git/objects\n", dir.display())
}

pub(super) fn attach(
    dir: &Path,
    shared: &Path,
    base: &SharedBase,
    revision: &str,
    fork: Option<(&Repository, &str)>,
    limit: u64,
) -> Result<(String, Charges)> {
    check_alternate(shared, None)?;
    let commit = oid(&base.commit)?;
    let tree = oid(&base.tree)?;
    let bare = dir.join("store.git");
    init_git(
        &bare,
        commit.kind(),
        gix::fs::Capabilities::probe_dir(dir),
        true,
    )?;
    fs::write(bare.join("HEAD"), format!("{commit}\n"))?;
    fs::write(bare.join("shallow"), format!("{commit}\n"))?;
    fs::write(bare.join("objects/info/alternates"), alternate(shared))?;
    fs::create_dir(bare.join("refs/hocket"))?;
    let repo = open_store(&bare)?;
    if repo
        .find_commit(commit)
        .map_err(git_error)?
        .tree_id()
        .map_err(git_error)?
        .detach()
        != tree
        || !repo.has_object(tree)
    {
        return Err(git_error("incomplete workspace base"));
    }
    let (root, logical, added) = match fork {
        Some((source, selected)) if selected != base.tree => {
            let root = oid(selected)?;
            let (logical, added) = copy_revision(source, &repo, base, root, limit)?;
            (root, logical, added)
        }
        _ => (tree, base.logical, Charges::new()),
    };
    pin(dir, revision.into(), root, logical, 0)?;
    Ok((root.to_string(), added))
}

// Compare with the pinned base, never with the parent's current head.
// Equal subtrees need neither a checkout nor a scan of their file sizes.
fn copy_revision(
    source: &Repository,
    dest: &Repository,
    base: &SharedBase,
    root: ObjectId,
    limit: u64,
) -> Result<(u64, Charges)> {
    use gix::object::tree::diff::ChangeDetached::*;
    let old = oid(&base.tree)?;
    let mut delta = Vec::new();
    source
        .find_tree(old)
        .map_err(git_error)?
        .changes()
        .map_err(git_error)?
        .options(|o| {
            o.track_path().track_rewrites(None);
        })
        .for_each_to_obtain_tree(&source.find_tree(root).map_err(git_error)?, |c| {
            delta.push(c.detach());
            Ok(std::ops::ControlFlow::Continue(()))
        })
        .map_err(git_error)?;

    // Subtract all old paths first. This also handles directory-to-file
    // transitions and a rename at the exact logical byte limit.
    let mut logical = base.logical;
    let mut edit = dest.edit_tree(old).map_err(git_error)?;
    for change in &delta {
        let (mode, id) = match change {
            Deletion { entry_mode, id, .. } => (entry_mode, id),
            Modification {
                previous_entry_mode,
                previous_id,
                ..
            } => (previous_entry_mode, previous_id),
            Addition { .. } => continue,
            Rewrite { .. } => return Err(git_error("unexpected rename during fork")),
        };
        if mode.is_blob() {
            let size = dest.find_header(*id).map_err(git_error)?.size();
            logical = logical
                .checked_sub(size)
                .ok_or_else(|| git_error("invalid workspace size"))?;
            edit.remove(change.location()).map_err(git_error)?;
        }
    }

    // Only the immutable base and the objects copied so far are visible in
    // the new store. Count every path, but retain each new blob just once.
    let mut retained = base.bytes;
    let mut added = Charges::new();
    for change in &delta {
        if matches!(change, Deletion { .. }) {
            continue;
        }
        let (mode, id) = change.entry_mode_and_id();
        if mode.is_tree() {
            continue;
        }
        let header = source.find_header(id).map_err(git_error)?;
        if !mode.is_blob() || header.kind() != gix::objs::Kind::Blob {
            return Err(git_error("expected a workspace blob"));
        }
        charge(&mut logical, header.size(), limit)?;
        if !dest.has_object(id) {
            charge(&mut retained, header.size(), limit)?;
            let blob = source.find_blob(id).map_err(git_error)?;
            if blob.data.len() as u64 != header.size()
                || dest.write_blob(&blob.data).map_err(git_error)?.detach() != id
            {
                return Err(git_error("damaged workspace blob"));
            }
            added.insert(id.to_owned(), header.size());
        }
        edit.upsert(change.location(), mode.kind(), id.to_owned())
            .map_err(git_error)?;
    }
    let actual = if root.is_empty_tree() {
        build_tree(dest, Files::new())?
    } else {
        edit.write().map_err(git_error)?.detach()
    };
    if actual != root {
        return Err(git_error("forked tree differs from the selected revision"));
    }
    Ok((logical, added))
}

pub(super) fn check_alternate(dir: &Path, shared: Option<&Path>) -> Result<()> {
    let info = dir.join("store.git/objects/info/alternates");
    match shared {
        Some(path)
            if info.symlink_metadata()?.is_file()
                && fs::read_to_string(&info)? == alternate(path) =>
        {
            Ok(())
        }
        None if matches!(info.symlink_metadata(), Err(e) if e.kind()==std::io::ErrorKind::NotFound) => {
            Ok(())
        }
        _ => Err(git_error("unexpected workspace alternate")),
    }
}

pub(super) fn history(dir: &Path, trees: &[String]) -> Result<Charges> {
    let repo = open_store(&dir.join("store.git"))?;
    let mut blobs = Charges::new();
    for tree in trees {
        for (_, id) in entries(&repo, oid(tree)?)?.into_values() {
            if let std::collections::btree_map::Entry::Vacant(slot) = blobs.entry(id) {
                slot.insert(repo.find_header(id).map_err(git_error)?.size());
            }
        }
    }
    Ok(blobs)
}

fn write_file(root: &Path, name: &str, kind: EntryKind, data: &[u8]) -> Result<()> {
    let target = root.join(name);
    fs::create_dir_all(target.parent().unwrap())?;
    write_contents(File::create_new(target)?, kind, data).map(drop)
}

fn write_contents(mut file: File, kind: EntryKind, data: &[u8]) -> Result<File> {
    file.write_all(data)?;
    if kind == EntryKind::BlobExecutable {
        file.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    Ok(file)
}

fn materialize(src: &Repository, root: &Path, files: &Files) -> Result<()> {
    #[cfg(target_os = "linux")]
    if files.len() >= PARALLEL_FILES {
        return parallel_checkout(src, root, files, None, false, None).map(drop);
    }
    for (name, &(kind, id)) in files {
        let blob = src.find_blob(id).map_err(git_error)?;
        write_file(root, name, kind, &blob.data)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn checkout_chunks<T: Sync, U: Send>(
    files: &[T],
    store: Option<&Store>,
    size: impl Fn(&T) -> usize,
    work: impl Fn(&[T]) -> Result<U> + Send + Clone,
) -> Result<Vec<U>> {
    let Some(store) = store else {
        return file_chunks(files, work);
    };
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let batches = checkout_batches(files, size);
    let pressure = store.overlay_pressure.as_ref();
    let (result, widths) = write_batches(&batches, cpus, pressure, &store.maintenance, work)?;
    if pressure.is_some() {
        tracing::debug!(
            target: "hocket::timing",
            single = widths[0], dual = widths[1], triple = widths[2], quad = widths[3],
            "workspace overlay batches"
        );
    }
    Ok(result)
}

#[cfg(any(target_os = "linux", test))]
const BATCH_FILES: usize = 256;
#[cfg(any(target_os = "linux", test))]
const BATCH_BYTES: usize = 2 << 20;

// Budget cached bytes as well as names. Never open an object just to
// plan work. A file larger than the target gets a batch to itself.
#[cfg(any(target_os = "linux", test))]
fn checkout_batches<T>(files: &[T], size: impl Fn(&T) -> usize) -> Vec<&[T]> {
    let mut batches = Vec::with_capacity(files.len().div_ceil(BATCH_FILES));
    let mut start = 0;
    let mut bytes = 0usize;
    for (i, file) in files.iter().enumerate() {
        let len = size(file);
        if i > start && (i - start == BATCH_FILES || bytes.saturating_add(len) > BATCH_BYTES) {
            batches.push(&files[start..i]);
            start = i;
            bytes = 0;
        }
        bytes += len;
    }
    if start < files.len() {
        batches.push(&files[start..]);
    }
    batches
}

// Adjacent batches of sorted paths often write into the same directory.
// Deal from four contiguous ranges in turn so that up to four concurrent
// writers start apart. The first ranges get one extra batch if needed.
// The mapping must stay fixed when the live writer count changes.
#[cfg(any(target_os = "linux", test))]
fn batch_index(ticket: usize, total: usize) -> usize {
    let range = ticket % 4;
    range * (total / 4) + range.min(total % 4) + ticket / 4
}

// Reconsider maintenance pressure between batches. On OverlayFS count
// large saves as well as checkouts when dividing available workers.
// Even at saturation the caller keeps making progress.
#[cfg(any(target_os = "linux", test))]
fn write_batches<T: Sync, U: Send>(
    batches: &[&[T]],
    cpus: usize,
    pressure: Option<&OverlayPressure>,
    maintenance: &tokio::sync::Semaphore,
    work: impl Fn(&[T]) -> Result<U> + Send + Clone,
) -> Result<(Vec<U>, [usize; 4])> {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let _checkout = pressure.map(|p| OverlayActivity::new(&p.foreground));
    let capacity = || {
        let busy = MAINTENANCE_SLOTS.saturating_sub(maintenance.available_permits());
        let Some(p) = pressure else {
            return cpus.clamp(1, 4 - busy);
        };
        // A permit covers a cleanup's primary worker. Its optional helper
        // can take longer to yield when it has already claimed a large tree.
        let occupied = busy + p.cleanup_helpers.load(Relaxed);
        let share = cpus.saturating_sub(occupied) / p.foreground.load(Relaxed);
        share.min(4usize.saturating_sub(occupied)).max(1)
    };

    // Keep the same threads while pressure is steady. Assign each one a
    // batch up front, then let fast writers take more without a barrier.
    let total = batches.len();
    let mut next = 0;
    let mut result = Vec::with_capacity(total);
    let mut widths = [0usize; 4];
    while next < total {
        let limit = capacity();
        let workers = limit.min(total - next);
        let cursor = AtomicUsize::new(next + workers);
        let claim = &cursor;
        // If one writer sees a change, regroup even if the pressure was
        // transient. Otherwise a lone writer could drain the entire queue.
        let regroup = &std::sync::atomic::AtomicBool::new(false);
        let write = work.clone();
        let parts = join_chunks(next..next + workers, move |mut ticket| {
            let mut done = Vec::new();
            while ticket < total {
                let i = batch_index(ticket, total);
                done.push((i, write(batches[i])?));
                if regroup.load(Relaxed) || capacity() != limit {
                    regroup.store(true, Relaxed);
                    break;
                }
                ticket = claim.fetch_add(1, Relaxed);
            }
            Ok(done)
        })?;
        for part in parts {
            widths[workers - 1] += part.len();
            result.extend(part);
        }
        next = cursor.into_inner();
    }
    // Baseline::capture zips stamps with sorted paths, independent of
    // which worker claimed a batch or finished first.
    result.sort_unstable_by_key(|(i, _)| *i);
    Ok((
        result.into_iter().map(|(_, values)| values).collect(),
        widths,
    ))
}

// Resolve a shared parent just once for adjacent siblings. Only the final
// component of a validated tree path is passed to openat. Keep create_new's
// exclusive create and umask semantics, including for duplicate paths.
#[cfg(target_os = "linux")]
fn create_sibling(parent: &File, name: &str) -> std::io::Result<File> {
    use nix::fcntl::{openat, OFlag};
    use nix::sys::stat::Mode;
    let flags =
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW;
    Ok(openat(parent, name, flags, Mode::from_bits_truncate(0o666))?.into())
}

// Keep siblings together, and sample writable baselines on the same file
// descriptors that populated them. Workers join before creating the fence.
#[cfg(target_os = "linux")]
fn parallel_checkout(
    src: &Repository,
    root: &Path,
    files: &Files,
    cache: Option<&cache::Base>,
    save: bool,
    workspace: Option<&Store>,
) -> Result<Vec<Stamp>> {
    let entries: Vec<_> = files
        .iter()
        .map(|(name, entry)| (name, entry, cache.and_then(|base| base.blob(entry.1))))
        .collect();
    let store = src.clone();
    let chunks = checkout_chunks(
        &entries,
        workspace,
        |(_, _, blob)| blob.and_then(cache::Blob::read).map_or(0, <[u8]>::len),
        move |chunk| {
            let mut last = None;
            let mut hits = 0;
            let mut stamps = Vec::with_capacity(if save { chunk.len() } else { 0 });
            for &(name, &(kind, id), cached) in chunk {
                let (folder, leaf) = name.rsplit_once('/').unwrap_or(("", name));
                let parent = match &last {
                    Some((prev, dir)) if *prev == folder => dir,
                    _ => {
                        let parent = root.join(folder);
                        fs::create_dir_all(&parent)?;
                        let dir = File::options()
                            .read(true)
                            .custom_flags(
                                nix::libc::O_PATH | nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW,
                            )
                            .open(parent)?;
                        &last.insert((folder, dir)).1
                    }
                };
                let blob;
                let bytes = if let Some(hit) = cached.and_then(cache::Blob::read) {
                    hits += 1;
                    hit
                } else {
                    blob = store.find_blob(id).map_err(git_error)?;
                    if let Some(base) = cache {
                        base.remember(id, &blob.data)?;
                    }
                    &blob.data
                };
                let file = create_sibling(parent, leaf)?;
                let file = write_contents(file, kind, bytes)?;
                if save {
                    stamps.push(Stamp::private(&file.metadata()?)?);
                }
            }
            Ok((hits, stamps))
        },
    )?;
    let hits: usize = chunks.iter().map(|(hits, _)| hits).sum();
    let decoded = cache.map_or(0, cache::Base::bytes);
    tracing::debug!(target: "hocket::timing", hits, decoded, "workspace base cache");
    // Both checkout paths return chunks in file order, preserving files.keys().
    Ok(chunks.into_iter().flat_map(|(_, stamps)| stamps).collect())
}

// The cache must never mask a missing authoritative blob.
fn check_blob(src: &Repository, id: ObjectId) -> Result<()> {
    if !src.has_object(id) {
        return Err(git_error("missing workspace object"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn clone_files(
    src: &Repository,
    seed: &Path,
    path: &Path,
    base: &Files,
    target: &Files,
) -> Result<bool> {
    if !cow::clone_into(seed, path)? {
        // A failed directory clone may leave a partial hierarchy.
        if path.try_exists()? {
            fs::remove_dir_all(path)?;
        }
        return Ok(false);
    }
    // Apply the base-to-revision delta to the new copy only. Remove before
    // adding, including empty ancestors for directory-to-file transitions.
    for (name, value) in base {
        if value.0 == EntryKind::Link {
            continue;
        }
        if target.get(name) == Some(value) {
            check_blob(src, value.1)?;
            continue;
        }
        let file = path.join(name);
        fs::remove_file(&file)?;
        for parent in file.ancestors().skip(1).take_while(|p| *p != path) {
            match fs::remove_dir(parent) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => break,
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(true)
}

#[cfg(not(target_os = "macos"))]
fn clone_files(
    src: &Repository,
    seed: &Path,
    path: &Path,
    base: &Files,
    target: &Files,
) -> Result<bool> {
    fs::create_dir(path)?;
    let files: Vec<_> = target
        .iter()
        .filter(|(name, value)| base.get(*name) == Some(*value))
        .map(|(name, value)| (name, *value))
        .collect();
    let store = src.clone();
    let results = file_chunks(&files, move |chunk| {
        let mut last = PathBuf::new();
        for &(name, (kind, id)) in chunk {
            check_blob(&store, id)?;
            let file = path.join(name);
            let parent = file.parent().unwrap();
            if parent != last {
                fs::create_dir_all(parent)?;
                last = parent.to_owned();
            }
            if !cow::clone_into(&seed.join(name), &file)? {
                return Ok(false);
            }
            if kind == EntryKind::BlobExecutable {
                fs::set_permissions(file, fs::Permissions::from_mode(0o755))?;
            }
        }
        Ok(true)
    })?;
    let done = results.into_iter().all(|cloned| cloned);
    if !done {
        fs::remove_dir_all(path)?;
    }
    Ok(done)
}

fn materialize_seed(
    src: &Repository,
    root: &Path,
    files: &Files,
    seeds: &cas::Seeds,
) -> Result<()> {
    let files: Vec<_> = files.iter().collect();
    let src = src.clone();
    file_chunks(&files, move |chunk| {
        for &(name, &(kind, id)) in chunk {
            let blob = src.find_blob(id).map_err(git_error)?;
            seeds.write(root, name, kind, id, &blob.data)?;
        }
        Ok(())
    })?;
    Ok(())
}

fn restore_files(
    seeds: &cas::Seeds,
    src: &Repository,
    dir: &Path,
    path: &Path,
    base: ObjectId,
    target: &Files,
) -> Result<()> {
    // Rebuild and verify a shared template from the immutable owner only.
    // This also avoids probing every workspace delta directory per base file.
    let owner = open_store(&dir.join("store.git"))?;
    let original = entries(&owner, base)?;
    let mut built = false;
    let ready = cow::prepare(dir, |dest| {
        built = true;
        materialize_seed(&owner, dest, &original, seeds)
    })?;
    if built {
        seeds.remember(dir, &original);
    }
    if ready && clone_files(&owner, &dir.join(cow::BASE), path, &original, target)? {
        let mut cloned = 0;
        for (name, &(kind, id)) in target {
            if original.get(name) == Some(&(kind, id)) {
                cloned += 1;
            } else {
                let blob = src.find_blob(id).map_err(git_error)?;
                write_file(path, name, kind, &blob.data)?;
            }
        }
        tracing::debug!(target: "hocket::timing", cloned, "workspace cloned");
        Ok(())
    } else {
        fs::create_dir(path)?;
        materialize(src, path, target)
    }
}

// Capture this outside the task's writable .git directory. A command can
// change or replace its own index, reset mtime or stage an arbitrary tree.
#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    dev: u64,
    inode: u64,
    len: u64,
    mode: u32,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl Stamp {
    pub(super) fn before(&self, fence: &fs::Metadata) -> bool {
        self.dev == fence.dev()
            && self.ctime.1 != 0
            && self.ctime < (fence.ctime(), fence.ctime_nsec())
    }

    fn private(meta: &fs::Metadata) -> Result<Self> {
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(invalid("invalid workspace checkout"));
        }
        Ok(Self::new(meta))
    }

    pub(super) fn new(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            inode: m.ino(),
            len: m.len(),
            mode: m.mode(),
            mtime: (m.mtime(), m.mtime_nsec()),
            ctime: (m.ctime(), m.ctime_nsec()),
        }
    }
}

struct Original {
    present: AtomicBool,
    entry: (EntryKind, ObjectId),
    stamp: Option<Stamp>,
}

pub(crate) struct Baseline {
    // One lookup per tracked path in the post-command walk.
    files: HashMap<String, Original>,
    has_links: bool,
}

impl Baseline {
    #[cfg(target_os = "linux")]
    pub(super) fn large(&self) -> bool {
        self.files.len() >= PARALLEL_FILES
    }

    fn capture(
        root: &Path,
        files: Files,
        fence: &fs::Metadata,
        captured: Option<Vec<Stamp>>,
    ) -> Result<Self> {
        let mut originals = HashMap::with_capacity(files.len());
        if captured.as_ref().is_some_and(|v| v.len() != files.len()) {
            return Err(git_error("incomplete workspace baseline"));
        }
        let mut captured = captured.into_iter().flatten();
        for (name, entry) in files {
            let stamp = match captured.next() {
                Some(stamp) => stamp,
                None => Stamp::private(&root.join(&name).symlink_metadata()?)?,
            };
            // Files in the same timestamp tick as the end of checkout may
            // have indistinguishable writes. Re-read those and coarse clocks.
            let reusable = stamp.before(fence);
            originals.insert(
                name,
                Original {
                    present: AtomicBool::new(false),
                    entry,
                    stamp: reusable.then_some(stamp),
                },
            );
        }
        Ok(Self {
            files: originals,
            has_links: false,
        })
    }
}

pub(super) struct Checkout {
    pub baseline: Option<Baseline>,
    pub entries: Duration,
    pub materialize: Duration,
    pub setup: Duration,
}

// Enumerate the immutable revision before reserving a build slot. The
// compiler cache and the checkout must see exactly the same file set.
pub(super) struct CheckoutPlan {
    tree: String,
    src: Repository,
    pub files: Files,
    pub links: Files,
    listing: Duration,
}

impl CheckoutPlan {
    pub(super) fn size(&self) -> Result<u64> {
        self.files.values().try_fold(0u64, |sum, &(_, id)| {
            let size = self.src.find_header(id).map_err(git_error)?.size();
            Ok(sum.saturating_add(size))
        })
    }

    pub(super) fn write(self, path: &Path, store: &Store, base: &Path, commit: &str) -> Result<()> {
        if store.clone_checkouts && base.join(cow::BASE).is_dir() {
            let tree = self
                .src
                .find_commit(oid(commit)?)
                .map_err(git_error)?
                .tree_id()
                .map_err(git_error)?;
            return restore_files(
                &store.seeds,
                &self.src,
                base,
                path,
                tree.detach(),
                &self.files,
            );
        }
        fs::create_dir(path)?;
        materialize(&self.src, path, &self.files)
    }
}

pub(super) fn plan(dir: &Path, tree: &str) -> Result<CheckoutPlan> {
    let start = Instant::now();
    let mut src = open_store(&dir.join("store.git"))?;
    src.object_cache_size_if_unset(4 * 1024 * 1024);
    let mut files = entries(&src, oid(tree)?)?;
    let links = files
        .extract_if(.., |_, (kind, _)| *kind == EntryKind::Link)
        .collect();
    Ok(CheckoutPlan {
        tree: tree.to_owned(),
        src,
        files,
        links,
        listing: start.elapsed(),
    })
}

pub(super) fn checkout(
    dir: &Path,
    ws: &Workspace,
    plan: CheckoutPlan,
    path: &Path,
    store: &Store,
    shared: Option<&Path>,
    save: bool,
) -> Result<Checkout> {
    let start = Instant::now();
    let base = &ws.base;
    let bare = dir.join("store.git");
    let CheckoutPlan {
        tree,
        src,
        files,
        links,
        listing,
    } = plan;
    let base_tree = src
        .find_commit(oid(base)?)
        .map_err(git_error)?
        .tree_id()
        .map_err(git_error)?;
    let listed = Instant::now();
    let seed = store.clone_checkouts.then(|| shared.unwrap_or(dir));
    #[cfg(target_os = "linux")]
    let seed = seed.filter(|_| !prefer_direct_reads(files.len(), ws.retained_bytes));
    #[cfg(target_os = "linux")]
    let cached = shared
        .filter(|_| seed.is_none() && files.len() >= PARALLEL_FILES)
        .and_then(|dir| store.cache.get(dir, base_tree.detach()));
    let captured = if store.builds.take_source(&ws.id, &tree, path) {
        for &(_, id) in files.values() {
            check_blob(&src, id)?;
        }
        None
    } else if let Some(seed) = seed {
        restore_files(&store.seeds, &src, seed, path, base_tree.detach(), &files)?;
        None
    } else {
        fs::create_dir(path)?;
        #[cfg(target_os = "linux")]
        if files.len() >= PARALLEL_FILES {
            Some(parallel_checkout(
                &src,
                path,
                &files,
                cached.as_deref(),
                save,
                Some(store),
            )?)
        } else {
            materialize(&src, path, &files)?;
            None
        }
        #[cfg(not(target_os = "linux"))]
        {
            materialize(&src, path, &files)?;
            None
        }
    };
    let written = Instant::now();
    let admin = path.join(".git");
    init_git(&admin, src.object_hash(), store.checkout_fs, false)?;
    fs::write(admin.join("HEAD"), format!("{base}\n"))?;
    fs::write(admin.join("shallow"), format!("{base}\n"))?;
    fs::write(
        admin.join("objects/info/alternates"),
        format!("{}/objects\n", bare.display()),
    )?;
    // A fresh index always describes the base. Even a checkpoint from a
    // task that ran git add/commit restores as ordinary uncommitted edits.
    let index_file = File::create_new(admin.join("index"))?;
    #[cfg(target_os = "linux")]
    let index_bytes = cached.as_ref().and_then(|base| base.index.as_deref());
    #[cfg(not(target_os = "linux"))]
    let index_bytes: Option<&[u8]> = None;
    if let Some(bytes) = index_bytes {
        (&index_file).write_all(bytes)?;
    } else {
        let index = src.index_from_tree(&base_tree).map_err(git_error)?;
        let mut file = std::io::BufWriter::new(&index_file);
        index
            .write_to(&mut file, Default::default())
            .map_err(git_error)?;
        file.flush()?;
    }
    links::install(&src, path, &links)?;
    let mut baseline = save
        .then(|| Baseline::capture(path, files, &index_file.metadata()?, captured))
        .transpose()?;
    if let Some(base) = &mut baseline {
        base.has_links = !links.is_empty();
        for (name, entry) in links {
            base.files.insert(
                name,
                Original {
                    present: AtomicBool::new(false),
                    entry,
                    stamp: None,
                },
            );
        }
    }
    Ok(Checkout {
        baseline,
        entries: listing + (listed - start),
        materialize: written - listed,
        setup: written.elapsed(),
    })
}

// The immutable base's object set and the SQL ledger of published deltas
// determine membership. Loose files alone can include failed saves.
pub(super) struct SaveContext<'a> {
    db: &'a Database,
    workspace: &'a str,
    shared: Option<Repository>,
    store: &'a Store,
    retained: u64,
    added: Charges,
}

impl<'a> SaveContext<'a> {
    pub(super) fn new(
        db: &'a Database,
        ws: &'a Workspace,
        store: &'a Store,
        shared: Option<&Path>,
    ) -> Result<Self> {
        Ok(Self {
            db,
            workspace: &ws.id,
            shared: shared
                .map(|p| open_store(&p.join("store.git")))
                .transpose()?,
            store,
            retained: ws.retained_bytes,
            added: Charges::new(),
        })
    }

    fn account(&mut self, id: ObjectId, size: u64) -> Result<()> {
        if !self.added.contains_key(&id)
            && !self.shared.as_ref().is_some_and(|base| base.has_object(id))
            && !self.db.charged(self.workspace, id)?
        {
            charge(&mut self.retained, size, self.store.config.max_bytes)?;
            self.added.insert(id, size);
        }
        Ok(())
    }
}

struct Candidate {
    name: String,
    original: Option<(EntryKind, ObjectId)>,
    stamp: Stamp,
}

impl Candidate {
    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(path.join(&self.name))?;
        if Stamp::private(&file.metadata()?)? != self.stamp {
            return Err(Error::UncertainCheckout("file replaced during save".into()));
        }
        let mut data = Vec::new();
        Read::by_ref(&mut file)
            .take(self.stamp.len + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 != self.stamp.len || Stamp::private(&file.metadata()?)? != self.stamp {
            return Err(Error::UncertainCheckout("file changed during save".into()));
        }
        Ok(data)
    }
}

#[derive(Default)]
struct Scan {
    candidates: Vec<Candidate>,
    reused: usize,
    bytes: u64,
    omitted: usize,
    helper_files: usize,
}

// Each directory has a single owner. Workers share the immutable baseline
// and record only presence, never file contents or open descriptors.
struct Walk<'a> {
    path: &'a Path,
    previous: &'a HashMap<String, Original>,
    limit: u64,
    requested: BTreeMap<&'a str, AtomicBool>,
    dirs: Mutex<Vec<String>>,
    scanned: AtomicUsize,
}

impl Walk<'_> {
    fn directory(&self, mut folder: String, scan: &mut Scan) -> Result<()> {
        let entries = fs::read_dir(self.path.join(&folder))?;
        if !folder.is_empty() {
            folder.push('/');
        }
        let prefix = folder.len();
        for entry in entries {
            let entry = entry?;
            if self.scanned.fetch_add(1, Ordering::Relaxed) >= MAX_FILES {
                return Err(Error::WorkspaceLimit("too many checkout entries".into()));
            }
            folder.truncate(prefix);
            folder.push_str(
                entry
                    .file_name()
                    .to_str()
                    .ok_or_else(|| invalid("workspace paths must be UTF-8"))?,
            );
            let name = folder.as_str();
            if name == ".git" {
                continue;
            }
            // A byte-for-byte match was already validated when reading the
            // original Git tree. New names, including directories, must pass
            // the same path policy even if omitted from the snapshot.
            let original = self.previous.get(name);
            if original.is_none() {
                check_path(name)?;
            }
            let ty = entry.file_type()?;
            if let Some(old) = original.filter(|old| old.entry.0 == EntryKind::Link) {
                if !ty.is_symlink() || entry.metadata()?.nlink() != 1 {
                    return Err(invalid("cannot replace a tracked symbolic link"));
                }
                let bytes = links::verify(&entry.path(), old.entry.1)?;
                charge(&mut scan.bytes, bytes, self.limit)?;
                old.present.store(true, Ordering::Relaxed);
                scan.reused += 1;
                continue;
            }
            if ty.is_dir() {
                crate::lock(&self.dirs).push(name.to_owned());
                continue;
            }
            if !ty.is_file() {
                return Err(invalid("new symlinks and special files cannot be saved"));
            }
            let explicit = self.requested.get(name);
            if let Some(found) = explicit {
                found.store(true, Ordering::Relaxed);
            }
            if original.is_none() {
                if explicit.is_none() {
                    scan.omitted += 1;
                    continue;
                }
                let status = git(self.path)
                    .env_remove("GIT_LITERAL_PATHSPECS")
                    .args(["check-ignore", "--quiet", "--no-index", "--", name])
                    .stderr(Stdio::null())
                    .status()?;
                match status.code() {
                    Some(1) => (),
                    Some(0) => return Err(invalid("include_new contains an ignored path")),
                    _ => return Err(git_error(status)),
                }
            }
            // DirEntry::metadata does not follow links. On Linux this
            // also avoids resolving the whole path again for every file.
            let meta = entry.metadata()?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(invalid("workspace files must be private regular files"));
            }
            // Also bound a single materialized tree, even with duplicate paths.
            charge(&mut scan.bytes, meta.len(), self.limit)?;
            let stamp = Stamp::new(&meta);
            if let Some(old) = original {
                old.present.store(true, Ordering::Relaxed);
                if old.stamp.as_ref() == Some(&stamp) {
                    scan.reused += 1;
                    continue;
                }
            }
            scan.candidates.push(Candidate {
                name: name.to_owned(),
                original: original.map(|old| old.entry),
                stamp,
            });
        }
        Ok(())
    }

    fn drain(&self, scan: &mut Scan, activity: Option<&AtomicUsize>) -> Result<()> {
        // The helper yields between directories when an OverlayFS checkout
        // or another large save starts. The caller always runs to completion.
        while activity.is_none_or(|n| n.load(Ordering::Relaxed) <= 1) {
            // Release the queue lock before doing I/O or queuing children.
            let next = crate::lock(&self.dirs).pop();
            let Some(folder) = next else { return Ok(()) };
            self.directory(folder, scan)?;
        }
        Ok(())
    }
}

fn scan_checkout(
    path: &Path,
    include: &[String],
    limit: u64,
    previous: &mut HashMap<String, Original>,
    activity: Option<&AtomicUsize>,
) -> Result<Scan> {
    let walk = Walk {
        path,
        previous,
        limit,
        requested: include
            .iter()
            .map(|s| (s.as_str(), AtomicBool::new(false)))
            .collect(),
        dirs: Mutex::default(),
        scanned: AtomicUsize::new(0),
    };
    let mut scan = Scan::default();
    walk.directory(String::new(), &mut scan)?;
    // Only a large Linux tree with enough CPU and independent directories
    // gets a helper. The caller participates and joins before staging blobs.
    if cfg!(target_os = "linux")
        && previous.len() >= PARALLEL_FILES
        && activity.is_none_or(|n| n.load(Ordering::Relaxed) <= 1)
        && crate::lock(&walk.dirs).len() > 1
        && std::thread::available_parallelism().is_ok_and(|n| n.get() >= 4)
    {
        let other = std::thread::scope(|s| -> Result<Scan> {
            let helper = std::thread::Builder::new().spawn_scoped(s, || -> Result<Scan> {
                let mut part = Scan::default();
                walk.drain(&mut part, activity)?;
                Ok(part)
            });
            let primary = walk.drain(&mut scan, None);
            let other = match helper {
                Ok(t) => t
                    .join()
                    .map_err(|_| git_error("workspace scan thread panicked"))??,
                Err(_) => Scan::default(),
            };
            primary?;
            Ok(other)
        })?;
        scan.bytes = scan
            .bytes
            .checked_add(other.bytes)
            .filter(|sum| *sum <= limit)
            .ok_or_else(|| Error::WorkspaceLimit("file or retained byte limit".into()))?;
        scan.helper_files = other.candidates.len() + other.reused + other.omitted;
        scan.reused += other.reused;
        scan.omitted += other.omitted;
        scan.candidates.extend(other.candidates);
    }
    // A worker can enqueue children after the caller observed an empty
    // queue and then yield to a checkout. Drain again after joining it.
    walk.drain(&mut scan, None)?;
    if walk.requested.values().any(|v| !v.load(Ordering::Relaxed)) {
        return Err(invalid("include_new must name existing regular files"));
    }
    // After the join only missing tracked paths remain for tree deletion.
    previous.retain(|_, old| !*old.present.get_mut());
    if previous.values().any(|old| old.entry.0 == EntryKind::Link) {
        return Err(invalid("cannot remove a tracked symbolic link"));
    }
    Ok(scan)
}

pub(super) fn snapshot(
    dir: &Path,
    tree: &str,
    path: &Path,
    include: &[String],
    mut context: SaveContext<'_>,
    baseline: Baseline,
    revision: String,
) -> Result<Staged> {
    let repo = open_store(&dir.join("store.git"))?;
    let mut previous = baseline.files;
    let original_count = previous.len();
    if !path.symlink_metadata()?.is_dir() {
        return Err(Error::UncertainCheckout("replaced checkout".into()));
    }
    let batch = SyncBatch::new(dir)?;
    let started = Instant::now();
    // Linux already committed the provisional ref name with the writer in
    // SQLite. Keep the device-local barrier on macOS and the portable path.
    let ordered = if cfg!(target_os = "linux") {
        started
    } else {
        let mut pending = File::create_new(dir.join("pending"))?;
        pending.write_all(revision.as_bytes())?;
        batch.order_marker(&pending)?;
        Instant::now()
    };
    #[cfg(target_os = "linux")]
    let activity = context
        .store
        .overlay_pressure
        .as_ref()
        .map(|p| &p.foreground);
    #[cfg(not(target_os = "linux"))]
    let activity = None;
    let Scan {
        candidates,
        reused,
        bytes,
        omitted,
        helper_files,
    } = scan_checkout(
        path,
        include,
        context.store.config.max_bytes,
        &mut previous,
        activity,
    )?;
    let scan_files = candidates.len() + reused + omitted;
    let walked = Instant::now();
    let mut quota_time = Duration::ZERO;
    let mut changes = Files::new();
    for candidate in candidates {
        let data = candidate.read(path)?;
        let Candidate {
            name,
            original,
            stamp,
        } = candidate;
        let kind = if stamp.mode & 0o100 == 0 {
            EntryKind::Blob
        } else {
            EntryKind::BlobExecutable
        };
        let id = gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Blob, &data)
            .map_err(git_error)?;
        if original != Some((kind, id)) {
            let start = Instant::now();
            context.account(id, stamp.len)?;
            quota_time += start.elapsed();
            if !repo.has_object(id) {
                repo.write_blob(&data).map_err(git_error)?;
            }
            changes.insert(name, (kind, id));
        }
    }
    // Remaining input paths are deletions. Remove them first so that
    // swapping files and directories works in both directions.
    tracing::debug!(target:"hocket::timing", reused, changed=changes.len(), deleted=previous.len(), "workspace snapshot");
    let old = oid(tree)?;
    let deleted_paths = !previous.is_empty();
    let root = if previous.is_empty() && changes.is_empty() {
        old
    } else if previous.len() == original_count && changes.is_empty() {
        build_tree(&repo, Files::new())?
    } else {
        let mut edit = repo.edit_tree(old).map_err(git_error)?;
        let mut deleted: Vec<_> = previous.into_keys().collect();
        deleted.sort_unstable();
        for name in deleted {
            edit.remove(name.as_str()).map_err(git_error)?;
        }
        for (name, (kind, id)) in changes {
            edit.upsert(name, kind, id).map_err(git_error)?;
        }
        edit.write().map_err(git_error)?.detach()
    };
    // An unchanged link can become dangling if its last target is deleted.
    if deleted_paths && baseline.has_links {
        entries(&repo, root)?;
    }
    let saved = pin(dir, revision, root, bytes, omitted)?;
    let pinned = Instant::now();
    let writeback_files = sync_delta(&batch, &repo, context.shared.as_ref(), old, root)?;
    let refs = dir.join("store.git/refs/hocket");
    batch.path(refs.join(&saved.revision))?;
    batch.path(refs)?;
    batch.finish()?;
    Ok(Staged {
        checkpoint: saved,
        added: context.added,
        timing: SaveTiming {
            marker: ordered - started,
            scan: walked - ordered,
            preparation: walked - started,
            quota: quota_time,
            tree: pinned - walked,
            sync: pinned.elapsed(),
            writeback_files,
            scan_files,
            helper_files,
        },
    })
}

// Private snapshots write only loose objects. A published input has
// already been synced. Flush only the newly reachable blobs and trees,
// including the directories that link their names, before exposing a pin.
fn sync_delta(
    batch: &SyncBatch,
    repo: &Repository,
    shared: Option<&Repository>,
    old: ObjectId,
    new: ObjectId,
) -> Result<usize> {
    if old == new {
        return Ok(0);
    }
    const GROUP: usize = 8;
    let mut group = Vec::with_capacity(GROUP);
    let mut submitted = 0;
    let root = repo.git_dir().join("objects");
    let mut dirs = BTreeSet::new();
    let mut synced = BTreeSet::new();
    let mut stack = vec![(new, EntryKind::Tree, Some(old))];
    while let Some((id, kind, prior)) = stack.pop() {
        if prior == Some(id) || !synced.insert(id) {
            continue;
        }
        // Compare just the touched branches. Matching tree IDs mean the
        // whole subtree was flushed before the previous pin was published.
        if kind == EntryKind::Tree {
            let mut children = BTreeMap::new();
            if let Some(before) = prior {
                for child in repo.find_tree(before).map_err(git_error)?.iter() {
                    let child = child.map_err(git_error)?;
                    children.insert(child.filename().to_vec(), (child.kind(), child.object_id()));
                }
            }
            for entry in repo.find_tree(id).map_err(git_error)?.iter() {
                let entry = entry.map_err(git_error)?;
                let previous = children
                    .get::<[u8]>(entry.filename())
                    .filter(|(kind, _)| *kind == entry.kind())
                    .map(|(_, id)| *id);
                stack.push((entry.object_id(), entry.kind(), previous));
            }
        }
        let hex = id.to_string();
        let dir = root.join(&hex[..2]);
        let file = dir.join(&hex[2..]);
        // A revert can point back to a blob or subtree that lives only
        // in the already durable base. Never ignore a missing delta.
        if !file.try_exists()? && shared.is_some_and(|base| base.has_object(id)) {
            continue;
        }
        group.push(file);
        if group.len() == GROUP {
            submitted += batch.objects(&group)?;
            group.clear();
        }
        dirs.insert(dir);
    }
    submitted += batch.objects(&group)?;
    for dir in dirs {
        batch.path(dir)?;
    }
    batch.path(root)?;
    Ok(submitted)
}

fn pin(
    dir: &Path,
    revision: String,
    root: ObjectId,
    bytes: u64,
    omitted_files: usize,
) -> Result<Checkpoint> {
    let bare = dir.join("store.git");
    let mut pin = File::create_new(bare.join("refs/hocket").join(&revision))?;
    writeln!(pin, "{root}")?;
    Ok(Checkpoint {
        revision,
        tree: root.to_string(),
        bytes,
        omitted_files,
    })
}

pub(super) fn discard(dir: &Path, pending: &str) -> Result<()> {
    let bare = dir.join("store.git");
    if check_id(pending).is_ok() {
        let pin = bare.join("refs/hocket").join(pending);
        if pin.try_exists()? {
            fs::remove_file(pin)?;
        }
    }
    run(git(&bare).args(["prune", "--expire=now"]))?;
    // Make the removal durable before forgetting the recovery record,
    // including retries after an interrupted directory sync.
    File::open(bare.join("refs/hocket"))?.sync_all()?;
    Ok(())
}

// Ordinary text edits can be reviewed without launching a process. Leave
// path quoting, attributes, binary files and structural changes to Git.
// Bound the input to the line interner independently of the HTTP limit.
fn text_diff(repo: &Repository, base: ObjectId, tree: ObjectId) -> Result<Option<String>> {
    use gix::diff::blob::{self, unified_diff::ConsumeBinaryHunk, Algorithm, InternedInput};
    use gix::object::tree::diff::ChangeDetached;
    let old = repo
        .find_commit(base)
        .map_err(git_error)?
        .tree()
        .map_err(git_error)?;
    let new = repo.find_tree(tree).map_err(git_error)?;
    const MAX_CHANGES: usize = 128;
    let mut changes = Vec::new();
    let walk = old
        .changes()
        .map_err(git_error)?
        .options(|opts| {
            opts.track_path().track_rewrites(None);
        })
        .for_each_to_obtain_tree(&new, |change| {
            use std::ops::ControlFlow;
            changes.push(change.detach());
            Ok(if changes.len() > MAX_CHANGES {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            })
        });
    // gix reports an explicit early break as a cancelled walk.
    if changes.len() > MAX_CHANGES {
        return Ok(None);
    }
    walk.map_err(git_error)?;
    changes.sort_by(|a, b| a.location().cmp(b.location()));
    let mut patch = String::new();
    let mut remaining = 256 * 1024;
    for change in changes {
        let ChangeDetached::Modification {
            location,
            previous_entry_mode,
            entry_mode,
            previous_id,
            id,
        } = change
        else {
            return Ok(None);
        };
        if entry_mode.is_tree() && previous_entry_mode.is_tree() {
            continue;
        }
        if !entry_mode.is_blob()
            || entry_mode != previous_entry_mode
            || !location
                .iter()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
        {
            return Ok(None);
        }
        let path = std::str::from_utf8(&location).map_err(git_error)?;
        for parent in Path::new(path).ancestors().skip(1) {
            if old
                .lookup_entry_by_path(parent.join(".gitattributes"))
                .map_err(git_error)?
                .is_some()
            {
                return Ok(None);
            }
        }
        for oid in [previous_id, id] {
            let len = repo.find_header(oid).map_err(git_error)?.size();
            if len == 0 || len > remaining {
                return Ok(None);
            }
            remaining -= len;
        }
        let a = repo.find_blob(previous_id).map_err(git_error)?;
        let b = repo.find_blob(id).map_err(git_error)?;
        if [&a.data, &b.data]
            .iter()
            .any(|s| !s.ends_with(b"\n") || s.contains(&0) || std::str::from_utf8(s).is_err())
        {
            return Ok(None);
        }
        patch.push_str(&format!(
            "diff --git a/{path} b/{path}\nindex {previous_id}..{id} {:o}\n--- a/{path}\n+++ b/{path}\n",
            entry_mode.value(),
        ));
        let input = InternedInput::new(a.data.as_slice(), b.data.as_slice());
        let delta = blob::diff_with_slider_heuristics(Algorithm::Myers, &input);
        let output = ConsumeBinaryHunk::new(patch, "\n");
        patch = blob::UnifiedDiff::new(&delta, &input, output, Default::default()).consume()?;
        if patch.len() as u64 > MAX_DIFF {
            return Err(Error::WorkspaceLimit("diff exceeds 1 MiB".into()));
        }
    }
    Ok(Some(patch))
}

pub(super) fn diff(dir: &Path, base: &str, tree: &str) -> Result<String> {
    let repo = open_store(&dir.join("store.git"))?;
    if let Some(patch) = text_diff(&repo, oid(base)?, oid(tree)?)? {
        return Ok(patch);
    }
    let (status, bytes) = bounded_output(
        git(&dir.join("store.git")).args([
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            base,
            tree,
            "--",
        ]),
        "diff",
    )?;
    if !status.success() {
        return Err(git_error(status));
    }
    String::from_utf8(bytes).map_err(|_| git_error("diff is not UTF-8"))
}

fn bounded_output(
    cmd: &mut Command,
    operation: &str,
) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    limited_output(cmd, operation, MAX_DIFF)
}

fn limited_output(
    cmd: &mut Command,
    operation: &str,
    limit: u64,
) -> Result<(std::process::ExitStatus, Vec<u8>)> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > limit {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    if bytes.len() as u64 > limit {
        return Err(Error::WorkspaceLimit(format!(
            "{operation} exceeds {} MiB",
            limit >> 20
        )));
    }
    Ok((status, bytes))
}

#[test]
fn snapshot_rejects_same_size_replacement_after_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("tracked");
    fs::write(&file, "one").unwrap();
    let id = gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, b"one").unwrap();
    let mut base = HashMap::from([(
        "tracked".into(),
        Original {
            present: AtomicBool::new(false),
            entry: (EntryKind::Blob, id),
            stamp: None,
        },
    )]);
    let scan = scan_checkout(tmp.path(), &[], 3, &mut base, None).unwrap();
    assert_eq!(scan.candidates.len(), 1);
    let candidate = &scan.candidates[0];
    assert_eq!(candidate.read(tmp.path()).unwrap(), b"one");
    let replacement = tmp.path().join("other");
    fs::write(&replacement, "two").unwrap();
    fs::rename(replacement, file).unwrap();
    assert!(matches!(
        candidate.read(tmp.path()),
        Err(Error::UncertainCheckout(_))
    ));
}

#[test]
fn baseline_pairs_sorted_paths_and_keeps_entries_with_ambiguous_stamps() {
    let tmp = tempfile::tempdir().unwrap();
    let fence = fs::metadata(tmp.path()).unwrap();
    let mut earlier = Stamp::new(&fence);
    earlier.ctime = (fence.ctime() - 1, 1);
    let same_tick = Stamp::new(&fence);
    let mut coarse = Stamp::new(&fence);
    coarse.ctime = (fence.ctime() - 1, 0);
    let id = gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, b"ok").unwrap();
    let files = Files::from([
        ("z".into(), (EntryKind::Blob, id)),
        ("a".into(), (EntryKind::BlobExecutable, id)),
        ("b".into(), (EntryKind::Blob, id)),
    ]);
    let base = Baseline::capture(
        tmp.path(),
        files,
        &fence,
        Some(vec![earlier, same_tick, coarse]),
    )
    .unwrap();
    assert_eq!(base.files["a"].entry.0, EntryKind::BlobExecutable);
    assert!(base.files["a"].stamp.is_some());
    assert!(base.files["b"].stamp.is_none());
    assert!(base.files["z"].stamp.is_none());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn large_scan_accounts_for_all_directories_under_pressure() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    let id = gix::ObjectId::empty_blob(gix::hash::Kind::Sha1);
    let mut files = Files::new();
    for i in 0..PARALLEL_FILES {
        let name = format!("d{}/item-{i}", i % 16);
        write_file(path, &name, EntryKind::Blob, b"x").unwrap();
        files.insert(name, (EntryKind::Blob, id));
    }
    let mut initial = Baseline::capture(path, files, &path.metadata().unwrap(), None).unwrap();
    // Exercise deletion, replacement, a new omitted file and file -> directory.
    fs::remove_file(path.join("d1/item-1")).unwrap();
    fs::write(path.join("d2/item-2"), b"abc").unwrap();
    fs::remove_file(path.join("d3/item-3")).unwrap();
    write_file(path, "d3/item-3/nested", EntryKind::Blob, b"omit").unwrap();
    fs::write(path.join("d4/extra"), b"omit").unwrap();
    let baseline = || {
        initial
            .files
            .iter()
            .map(|(name, old)| {
                (
                    name.clone(),
                    Original {
                        entry: old.entry,
                        stamp: None,
                        present: AtomicBool::new(false),
                    },
                )
            })
            .collect::<HashMap<_, _>>()
    };
    let mut parallel = baseline();
    let mut serial = baseline();
    let mut limited = baseline();
    let busy = AtomicUsize::new(2);
    let size = PARALLEL_FILES as u64;
    let include = ["d2/item-2".to_owned()];
    let a = scan_checkout(path, &include, size, &mut parallel, None).unwrap();
    let b = scan_checkout(path, &include, size, &mut serial, Some(&busy)).unwrap();
    assert_eq!(b.helper_files, 0);
    for scan in [&a, &b] {
        assert_eq!(
            (scan.bytes, scan.omitted, scan.candidates.len()),
            (size, 2, PARALLEL_FILES - 2)
        );
        let file = scan
            .candidates
            .iter()
            .find(|c| c.name == "d2/item-2")
            .unwrap();
        assert_eq!(file.read(path).unwrap(), b"abc");
    }
    for removed in [parallel, serial] {
        assert_eq!(removed.len(), 2);
        assert!(removed.contains_key("d1/item-1") && removed.contains_key("d3/item-3"));
    }
    assert!(matches!(
        scan_checkout(path, &[], size - 1, &mut limited, None),
        Err(Error::WorkspaceLimit(_))
    ));
    fs::hard_link(path.join("d4/item-4"), path.join("d15/other")).unwrap();
    assert!(scan_checkout(path, &[], size, &mut initial.files, None).is_err());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn scan_helper_yields_between_directories_without_losing_children() {
    let tmp = tempfile::tempdir().unwrap();
    write_file(tmp.path(), "a/child/file", EntryKind::Blob, b"extra").unwrap();
    let walk = Walk {
        path: tmp.path(),
        previous: &HashMap::new(),
        limit: 1,
        requested: Default::default(),
        dirs: Mutex::default(),
        scanned: AtomicUsize::new(0),
    };
    let mut scan = Scan::default();
    walk.directory("a".into(), &mut scan).unwrap();
    walk.drain(&mut scan, Some(&AtomicUsize::new(2))).unwrap();
    assert_eq!(scan.omitted, 0);
    walk.drain(&mut scan, None).unwrap();
    assert_eq!(scan.omitted, 1);
    walk.scanned.store(MAX_FILES, Ordering::Relaxed);
    assert!(matches!(
        walk.directory("a".into(), &mut scan),
        Err(Error::WorkspaceLimit(_))
    ));
}

#[test]
fn checkout_batches_bound_known_bytes_and_unknown_files() {
    assert!(checkout_batches::<usize>(&[], |n| *n).is_empty());
    let mut sizes = vec![1, BATCH_BYTES - 1, 1, BATCH_BYTES + 1];
    sizes.extend([0; BATCH_FILES + 1]);
    let batches = checkout_batches(&sizes, |n| *n);
    assert_eq!(
        batches.iter().map(|b| b.len()).collect::<Vec<_>>(),
        [2, 1, 1, BATCH_FILES, 1]
    );
    let slots = tokio::sync::Semaphore::new(0);
    let (chunks, widths) = write_batches(&batches, 4, None, &slots, |b| Ok(b.to_vec())).unwrap();
    assert_eq!(widths, [0, 5, 0, 0]);
    assert_eq!(chunks.concat(), sizes);
}

#[test]
fn checkout_batch_order_visits_every_path_range_once() {
    assert_eq!([0, 1, 2, 3].map(|i| batch_index(i, 26)), [0, 7, 14, 20]);
    for total in (1..=MAX_FILES.div_ceil(BATCH_FILES)).chain([MAX_FILES - 1, MAX_FILES]) {
        let mut order: Vec<_> = (0..total).map(|i| batch_index(i, total)).collect();
        order.sort_unstable();
        assert!(order.into_iter().eq(0..total));
    }
}

#[test]
fn overlay_checkout_counts_cleanup_helper_until_it_returns() {
    let slots = tokio::sync::Semaphore::new(0);
    let pressure = OverlayPressure::default();
    let helper = Mutex::new(Some(OverlayActivity::new(&pressure.cleanup_helpers)));
    let files: Vec<_> = (0..7 * BATCH_FILES).collect();
    let (chunks, widths) = write_batches(
        &checkout_batches(&files, |_| 0),
        4,
        Some(&pressure),
        &slots,
        |chunk| {
            if chunk[0] == 0 {
                drop(helper.lock().unwrap().take());
            }
            Ok(chunk.to_vec())
        },
    )
    .unwrap();
    assert_eq!(widths, [1, 6, 0, 0]);
    assert_eq!(chunks.concat(), files);
}

#[test]
fn overlay_checkout_starts_under_pressure_then_expands_in_order() {
    use std::sync::atomic::Ordering::Relaxed;

    let slots = tokio::sync::Semaphore::new(0);
    let pressure = OverlayPressure::default();
    let files: Vec<_> = (0..8 * BATCH_FILES + 4).collect();
    let (chunks, widths) = write_batches(
        &checkout_batches(&files, |_| 0),
        3,
        Some(&pressure),
        &slots,
        |chunk| {
            if chunk[0] == 0 {
                // Release both slots only after the first batch has started.
                slots.add_permits(2);
            }
            Ok(chunk.to_vec())
        },
    )
    .unwrap();
    assert_eq!(widths, [1, 0, 8, 0]);
    assert_eq!(chunks.concat(), files);
    assert_eq!(pressure.foreground.load(Relaxed), 0);
    assert_eq!(slots.available_permits(), 2);
}

#[test]
fn overlay_save_shares_workers_until_staging_finishes() {
    use std::sync::atomic::Ordering::Relaxed;

    let pressure = OverlayPressure::default();
    let slots = tokio::sync::Semaphore::new(2);
    let _permit = slots.try_acquire().unwrap();
    let files: Vec<_> = (0..7 * BATCH_FILES).collect();
    let saving = std::sync::Mutex::new(Some(OverlayActivity::new(&pressure.foreground)));
    let (chunks, widths) = write_batches(
        &checkout_batches(&files, |_| 0),
        4,
        Some(&pressure),
        &slots,
        |chunk| {
            if chunk[0] == 0 {
                assert_eq!(pressure.foreground.load(Relaxed), 2);
                // A save can finish before its cleanup releases the permit.
                drop(saving.lock().unwrap().take());
            }
            Ok(chunk.to_vec())
        },
    )
    .unwrap();
    assert_eq!(widths, [1, 0, 6, 0]);
    assert_eq!(chunks.concat(), files);
    assert_eq!(pressure.foreground.load(Relaxed), 0);
    assert_eq!(slots.available_permits(), 1);
}

#[test]
fn overlay_checkout_shrinks_when_maintenance_starts() {
    let slots = tokio::sync::Semaphore::new(2);
    let pressure = OverlayPressure::default();
    let first_pair = std::sync::Barrier::new(2);
    let files: Vec<_> = (0..4 * BATCH_FILES).collect();
    let (chunks, widths) = write_batches(
        &checkout_batches(&files, |_| 0),
        2,
        Some(&pressure),
        &slots,
        |chunk| {
            if chunk[0] < 2 * BATCH_FILES {
                if chunk[0] == 0 {
                    slots.try_acquire().unwrap().forget();
                }
                first_pair.wait();
            }
            Ok(chunk.to_vec())
        },
    )
    .unwrap();
    assert_eq!(widths, [2, 2, 0, 0]);
    assert_eq!(chunks.concat(), files);
}

#[test]
fn overlay_checkout_shares_cpus_and_drops_its_count_on_error() {
    use std::sync::atomic::Ordering::Relaxed;

    let slots = tokio::sync::Semaphore::new(2);
    let pressure = OverlayPressure::default();
    let _other = OverlayActivity::new(&pressure.foreground);
    let files: Vec<_> = (0..4 * PARALLEL_FILES + 2).collect();
    let (_, widths) = write_batches(
        &checkout_batches(&files, |_| 0),
        4,
        Some(&pressure),
        &slots,
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(widths, [0, files.len().div_ceil(BATCH_FILES), 0, 0]);
    let _busy = slots.try_acquire_many(2).unwrap();
    let result = write_batches(
        &checkout_batches(&files, |_| 0),
        1,
        Some(&pressure),
        &slots,
        |chunk| {
            assert_eq!(chunk.len(), BATCH_FILES);
            Err::<(), _>(git_error("injected write failure"))
        },
    );
    assert!(result.is_err());
    assert_eq!(pressure.foreground.load(Relaxed), 1);
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn linux_keeps_reflinks_for_small_trees_and_large_files() {
    let limit = PARALLEL_FILES as u64 * 16 * 1024;
    assert!(!prefer_direct_reads(PARALLEL_FILES - 1, 1));
    assert!(prefer_direct_reads(PARALLEL_FILES, limit));
    assert!(!prefer_direct_reads(PARALLEL_FILES, limit + 1));
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn packed_base_materializes_without_reflinks_and_preserves_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let init = |name: &str| {
        let path = tmp.path().join(name);
        init_git(
            &path,
            gix::hash::Kind::Sha256,
            gix::fs::Capabilities::probe_dir(tmp.path()),
            true,
        )
        .unwrap();
        fs::write(path.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        path
    };
    let source = open_store(&init("source")).unwrap();
    let id = source.write_blob(b"tool").unwrap().detach();
    let packed = pack_base(
        &source,
        &init("bare"),
        &BTreeSet::from([id]),
        &BTreeSet::new(),
    )
    .unwrap();
    let out = tmp.path().join("out");
    let files = (0..PARALLEL_FILES)
        .map(|n| (format!("bin/tool-{n}"), (EntryKind::BlobExecutable, id)))
        .collect();
    materialize(&packed, &out, &files).unwrap();
    assert_eq!(
        fs::read_dir(out.join("bin")).unwrap().count(),
        PARALLEL_FILES
    );
    let tool = out.join("bin/tool-0");
    assert_eq!(fs::read(&tool).unwrap(), b"tool");
    assert_ne!(fs::metadata(&tool).unwrap().mode() & 0o111, 0);
    fs::write(&tool, b"changed").unwrap();
    assert!(materialize(&packed, &out, &files).is_err());
    assert_eq!(fs::read(&tool).unwrap(), b"changed");
    assert_eq!(fs::read(out.join("bin/tool-1")).unwrap(), b"tool");
}
