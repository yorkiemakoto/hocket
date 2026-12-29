//! A shallow, private Git object store per workspace. Import and snapshot
//! operate on raw blobs, independent of user hooks, index and clean filters.
use super::*;
use crate::worktree::{gix_options, GixBackend};
use gix::objs::{tree::EntryKind, Write as _};
use gix::{ObjectId, Repository};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::process::{Command, Stdio};

const MAX_FILES: usize = 100_000;
const MAX_FILE: u64 = 64 << 20;
const MAX_DIFF: u64 = 1 << 20;
type Files = BTreeMap<String, (EntryKind, ObjectId)>;

fn git_error(err: impl std::fmt::Display) -> Error {
    Error::Worktree(format!("workspace Git operation failed: {err}"))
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

fn oid(text: &str) -> Result<ObjectId> {
    ObjectId::from_hex(text.as_bytes()).map_err(git_error)
}

fn entries(repo: &Repository, tree: ObjectId) -> Result<Files> {
    let mut files = Files::new();
    let mut pending = vec![(String::new(), tree)];
    while let Some((prefix, id)) = pending.pop() {
        let dir = repo.find_tree(id).map_err(git_error)?;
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
                kind @ (EntryKind::Blob | EntryKind::BlobExecutable) => {
                    if files.insert(path, (kind, entry.object_id())).is_some() {
                        return Err(invalid("duplicate tree entry"));
                    }
                }
                _ => return Err(invalid("workspaces support regular files only")),
            }
        }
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

pub(super) fn import(
    source: &Path,
    base_ref: &str,
    dir: &Path,
    revision: String,
    limit: u64,
) -> Result<(String, Checkpoint)> {
    let (src, base) = GixBackend::resolve(source, base_ref, gix_options())?;
    if overlaps(&src.git_dir().canonicalize()?, dir.parent().unwrap()) {
        return Err(invalid("workspace root and Git directory overlap"));
    }
    let bare = dir.join("store.git");
    fs::create_dir(&bare)?;
    run(git(&bare)
        .args(["init", "--bare", "-q", "--template="])
        .arg(format!("--object-format={}", src.object_hash())))?;
    let dest = gix::open_opts(&bare, gix_options()).map_err(git_error)?;
    let commit = src.find_commit(base).map_err(git_error)?;
    let root = commit.tree_id().map_err(git_error)?.detach();
    let files = entries(&src, root)?;
    let mut bytes = 0;
    for (_, id) in files.values() {
        charge(
            &mut bytes,
            src.find_header(*id).map_err(git_error)?.size(),
            limit,
        )?;
        let blob = src.find_blob(*id).map_err(git_error)?;
        if dest.write_blob(&blob.data).map_err(git_error)?.detach() != *id {
            return Err(git_error("damaged source blob"));
        }
    }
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
    fs::write(bare.join("HEAD"), format!("{base}\n"))?;
    fs::create_dir(bare.join("refs/hocket"))?;
    let saved = pin(dir, revision, root, bytes, 0, None)?;
    Ok((base.to_string(), saved))
}

pub(super) fn checkout(dir: &Path, base: &str, tree: &str, path: &Path) -> Result<()> {
    let bare = dir.join("store.git");
    let src = gix::open_opts(&bare, gix_options()).map_err(git_error)?;
    let options = gix::create::Options {
        object_hash: Some(src.object_hash()),
        destination_must_be_empty: Some(true),
        ..Default::default()
    };
    gix::ThreadSafeRepository::init_opts(
        path,
        gix::create::Kind::WithWorktree,
        options,
        gix_options(),
    )
    .map_err(git_error)?;
    let admin = path.join(".git");
    fs::write(admin.join("HEAD"), format!("{base}\n"))?;
    fs::write(admin.join("shallow"), format!("{base}\n"))?;
    fs::write(
        admin.join("objects/info/alternates"),
        format!("{}/objects\n", bare.display()),
    )?;
    // A fresh index always describes the base. Even a checkpoint from a
    // task that ran git add/commit restores as ordinary uncommitted edits.
    let base_tree = src
        .find_commit(oid(base)?)
        .map_err(git_error)?
        .tree_id()
        .map_err(git_error)?;
    let index = src.index_from_tree(&base_tree).map_err(git_error)?;
    index
        .write_to(File::create_new(admin.join("index"))?, Default::default())
        .map_err(git_error)?;
    for (name, (kind, id)) in entries(&src, oid(tree)?)? {
        let target = path.join(name);
        fs::create_dir_all(target.parent().unwrap())?;
        let mut file = File::create_new(target)?;
        let blob = src.find_blob(id).map_err(git_error)?;
        file.write_all(&blob.data)?;
        if kind == EntryKind::BlobExecutable {
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

pub(super) fn snapshot(
    dir: &Path,
    tree: &str,
    path: &Path,
    include: &[String],
    budget: u64,
) -> Result<Checkpoint> {
    use std::os::unix::fs::MetadataExt;
    let repo = gix::open_opts(dir.join("store.git"), gix_options()).map_err(git_error)?;
    let previous = entries(&repo, oid(tree)?)?;
    let mut requested: BTreeSet<_> = include.iter().cloned().collect();
    if !path.symlink_metadata()?.is_dir() {
        return Err(Error::UncertainCheckout("replaced checkout".into()));
    }
    let revision = Uuid::new_v4().to_string();
    // Until the SQL transaction commits this pin is provisional. A single
    // writer owns the marker. Reconcile it on restart or before the next save.
    let mut pending = File::create_new(dir.join("pending"))?;
    pending.write_all(revision.as_bytes())?;
    pending.sync_all()?;
    File::open(dir)?.sync_all()?;
    let mut files = Files::new();
    let mut bytes = 0;
    let mut omitted = 0;
    let mut dirs = vec![path.to_owned()];
    let mut scanned = 0;
    while let Some(folder) = dirs.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            scanned += 1;
            if scanned > MAX_FILES {
                return Err(Error::WorkspaceLimit("too many checkout entries".into()));
            }
            let full = entry.path();
            let name = full
                .strip_prefix(path)
                .unwrap()
                .to_str()
                .ok_or_else(|| invalid("workspace paths must be UTF-8"))?;
            if name == ".git" {
                continue;
            }
            check_path(name)?;
            let ty = entry.file_type()?;
            if ty.is_dir() {
                dirs.push(full);
                continue;
            }
            if !ty.is_file() {
                return Err(invalid("symlinks and special files cannot be saved"));
            }
            let explicit = requested.remove(name);
            if !previous.contains_key(name) {
                if !explicit {
                    omitted += 1;
                    continue;
                }
                let status = git(path)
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
            let mut file = OpenOptions::new()
                .read(true)
                .custom_flags(nix::libc::O_NOFOLLOW)
                .open(&full)?;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(invalid("workspace files must be private regular files"));
            }
            charge(&mut bytes, meta.len(), budget)?;
            let mut data = Vec::new();
            Read::by_ref(&mut file)
                .take(meta.len() + 1)
                .read_to_end(&mut data)?;
            if data.len() as u64 != meta.len() || meta.modified()? != file.metadata()?.modified()? {
                return Err(Error::UncertainCheckout("file changed during save".into()));
            }
            let kind = if meta.mode() & 0o100 == 0 {
                EntryKind::Blob
            } else {
                EntryKind::BlobExecutable
            };
            let id = repo.write_blob(&data).map_err(git_error)?.detach();
            files.insert(name.to_owned(), (kind, id));
        }
    }
    if !requested.is_empty() {
        return Err(invalid("include_new must name existing regular files"));
    }
    let root = build_tree(&repo, files)?;
    pin(
        dir,
        revision,
        root,
        bytes,
        omitted,
        Some((&repo, oid(tree)?)),
    )
}

fn sync_dir(path: &Path) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_dir(&entry.path())?;
        } else if entry.file_type()?.is_file() {
            File::open(entry.path())?.sync_all()?;
        } else {
            return Err(git_error("unexpected entry in private store"));
        }
    }
    File::open(path)?.sync_all()?;
    Ok(())
}

// The managed store writes only loose objects. A published input has
// already been synced. Flush only the newly reachable blobs and trees,
// including the directories that link their names, before exposing a pin.
fn sync_delta(repo: &Repository, old: ObjectId, new: ObjectId) -> Result<()> {
    if old == new {
        return Ok(());
    }
    let mut durable = BTreeSet::new();
    let mut pending = vec![old];
    while let Some(id) = pending.pop() {
        durable.insert(id);
        for entry in repo.find_tree(id).map_err(git_error)?.iter() {
            let entry = entry.map_err(git_error)?;
            if durable.insert(entry.object_id()) && entry.kind() == EntryKind::Tree {
                pending.push(entry.object_id());
            }
        }
    }
    let root = repo.git_dir().join("objects");
    let mut dirs = BTreeSet::new();
    let mut stack = vec![(new, EntryKind::Tree)];
    while let Some((id, kind)) = stack.pop() {
        if !durable.insert(id) {
            continue;
        }
        if kind == EntryKind::Tree {
            for entry in repo.find_tree(id).map_err(git_error)?.iter() {
                let entry = entry.map_err(git_error)?;
                stack.push((entry.object_id(), entry.kind()));
            }
        }
        let hex = id.to_string();
        let dir = root.join(&hex[..2]);
        File::open(dir.join(&hex[2..]))?.sync_all()?;
        dirs.insert(dir);
    }
    for dir in dirs {
        File::open(dir)?.sync_all()?;
    }
    File::open(root)?.sync_all()?;
    Ok(())
}

fn pin(
    dir: &Path,
    revision: String,
    root: ObjectId,
    bytes: u64,
    omitted_files: usize,
    previous: Option<(&Repository, ObjectId)>,
) -> Result<Checkpoint> {
    let bare = dir.join("store.git");
    let mut pin = File::create_new(bare.join("refs/hocket").join(&revision))?;
    writeln!(pin, "{root}")?;
    if let Some((repo, input)) = previous {
        sync_delta(repo, input, root)?;
        pin.sync_all()?;
        File::open(bare.join("refs/hocket"))?.sync_all()?;
    } else {
        sync_dir(&bare)?;
    }
    File::open(dir)?.sync_all()?;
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
    run(git(&bare).args(["prune", "--expire=now"]))
}

pub(super) fn diff(dir: &Path, base: &str, tree: &str) -> Result<String> {
    let mut child = git(&dir.join("store.git"))
        .args([
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            base,
            tree,
            "--",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(MAX_DIFF + 1)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > MAX_DIFF {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    if bytes.len() as u64 > MAX_DIFF {
        return Err(Error::WorkspaceLimit("diff exceeds 1 MiB".into()));
    }
    if !status.success() {
        return Err(git_error(status));
    }
    String::from_utf8(bytes).map_err(|_| git_error("diff is not UTF-8"))
}
