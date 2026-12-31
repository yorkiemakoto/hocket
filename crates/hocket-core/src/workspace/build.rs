//! Disposable build state. A manifest is visible only after a successful
//! command. Commands always run in private directories, even on a hit.
//! Keep the policy for *which* files a compiler can validate separate from
//! the content store. Never substitute a task result or a final executable.
mod cargo;
mod hot;
use super::objects::{cas, Files, Stamp};
use super::{cow, fs, File, OpenOptionsExt, Path, PathBuf, PermissionsExt};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use tempfile::TempPath;

pub(super) const DIRECTORY: &str = "build-cache";
const MAX_BYTES: u64 = 1 << 30;
const MAX_PATHS: usize = 32_768;
const MAX_RECIPES: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Cargo,
    Zig,
}

impl Layout {
    fn root(self) -> &'static str {
        match self {
            Self::Cargo => "target",
            Self::Zig => ".zig-cache",
        }
    }

    fn accepts(self, path: &Path) -> bool {
        match self {
            // Select eligible Cargo units separately after validating the tree.
            Self::Cargo => {
                let mut parts = path.iter();
                matches!(
                    parts.next().and_then(|s| s.to_str()),
                    Some("debug" | "release")
                ) && parts.next().is_some_and(|s| s == "incremental")
                    && parts.next().is_some()
            }
            Self::Zig => !path.starts_with("tmp"),
        }
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Key {
    pub(super) base: PathBuf,
    tree: String,
    command: String,
    layout: Layout,
    inputs: Option<Hash>,
    members: cargo::Members,
    origin: Option<Origin>,
}

// Only imports from the same live Git common directory may lend a
// compiler entry across commits. Historical/offline bases stay local.
#[derive(Clone, PartialEq, Eq)]
struct Origin(PathBuf, u64, u64);

impl Key {
    fn compatible(&self, other: &Self) -> bool {
        if self.command != other.command {
            return false;
        }
        if self.base == other.base && self.tree == other.tree {
            return true;
        }
        let same_repo =
            self.base == other.base || (self.origin.is_some() && self.origin == other.origin);
        same_repo && self.inputs.is_some() && self.inputs == other.inputs
    }

    fn parse(base: &Path, tree: &str, commands: &[String], files: Option<&Files>) -> Option<Self> {
        let [command] = commands else { return None };
        let args = crate::exec::plain_argv(command)?;
        let args = match args.as_slice() {
            [env, path, args @ ..] if env == "env" && path.starts_with("PATH=") => args,
            args => args,
        };
        let [program, verb, rest @ ..] = args else {
            return None;
        };
        let tool = Path::new(program);
        if !tool.is_absolute() && tool.components().count() != 1 {
            return None;
        }
        let layout = match (tool.file_name()?.to_str()?, verb.as_str()) {
            ("cargo", "build" | "check" | "test")
                if !rest.iter().any(|s| {
                    s.starts_with("--target-dir")
                        || s.starts_with("--manifest-path")
                        || s.starts_with("--config")
                }) =>
            {
                Layout::Cargo
            }
            ("zig", "build") if !rest.iter().any(|s| s.starts_with("--cache-dir")) => Layout::Zig,
            _ => return None,
        };
        Some(Self {
            base: base.into(),
            tree: tree.into(),
            command: command.clone(),
            layout,
            inputs: None,
            members: if layout == Layout::Cargo && verb == "build" && rest.is_empty() {
                files.map(cargo::members).unwrap_or_default()
            } else {
                Default::default()
            },
            origin: None,
        })
    }

    pub(super) fn accepts(&self, repo: &Path) -> bool {
        let project = match self.layout {
            Layout::Cargo => "Cargo.toml",
            Layout::Zig => "build.zig",
        };
        repo.join(project).is_file()
            && matches!(repo.join(self.layout.root()).try_exists(), Ok(false))
    }
}

type Hash = [u8; 32];

struct Product {
    name: PathBuf,
    hash: Hash,
    len: u64,
    blob: Arc<TempPath>,
    mode: u32,
    modified: SystemTime,
}

struct Entry {
    key: Key,
    slot: PathBuf,
    ready: AtomicBool,
    products: Vec<Product>,
    // Keep the sealed files at their relative paths for an APFS tree clone.
    tree: Option<tempfile::TempDir>,
    template: Option<hot::Inventory>,
    hot: Mutex<hot::Pool>,
    bytes: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    origins: Mutex<HashMap<PathBuf, Option<Origin>>>,
    writer: Mutex<()>,
    helpers: Mutex<()>,
    entries: Mutex<VecDeque<Arc<Entry>>>,
    reserve: u64,
}

fn room(path: &Path, payload: u64, files: usize, reserve: u64) -> bool {
    let Ok(fs) = nix::sys::statvfs::statvfs(path) else {
        return false;
    };
    let unit = u128::from(fs.fragment_size());
    u128::from(fs.blocks_available()) * unit
        >= u128::from(reserve) + u128::from(payload) + unit * files as u128
}

impl Cache {
    pub(super) fn new(reserve: Option<u64>) -> Self {
        Self {
            reserve: reserve.unwrap_or(0),
            ..Default::default()
        }
    }

    pub(super) fn register(&self, base: PathBuf, git_dir: &Path) {
        let origin = git_dir.canonicalize().ok().and_then(|p| {
            let m = p.metadata().ok()?;
            Some(Origin(p, m.dev(), m.ino()))
        });
        let mut origins = crate::lock(&self.origins);
        let registered = origins
            .entry(base.clone())
            .or_insert_with(|| origin.clone());
        if *registered != origin {
            // The same commit was imported from multiple repositories.
            *registered = None;
            crate::lock(&self.entries).retain(|e| e.key.base != base);
        }
    }

    pub(super) fn key(
        &self,
        base: &Path,
        tree: &str,
        commands: &[String],
        files: &Files,
    ) -> Option<Key> {
        let mut key = Key::parse(base, tree, commands, Some(files))?;
        if key.layout == Layout::Cargo {
            key.inputs = Some(cargo::inputs(files));
            key.origin = crate::lock(&self.origins).get(base).cloned().flatten();
        }
        Some(key)
    }

    // A second import can make the origin ambiguous while the task is
    // running. Recheck under the lifecycle read lock before taking or
    // publishing a cross-commit seed.
    fn current_origin(&self, key: &Key) -> bool {
        key.origin.is_none() || crate::lock(&self.origins).get(&key.base) == Some(&key.origin)
    }

    pub(super) fn retire(&self, base: &Path) {
        crate::lock(&self.origins).remove(base);
        crate::lock(&self.entries).retain(|e| e.key.base != base);
    }

    // rustc records the absolute checkout path. Lend its *name* to at
    // most one subsequent build. Every invocation gets a newly reserved
    // directory and owner token. Contenders proceed on a fresh path.
    pub(super) fn claim(&self, key: &Key) -> Option<PathBuf> {
        let entries = crate::lock(&self.entries);
        let entry = entries.iter().find(|entry| entry.key.compatible(key))?;
        entry
            .ready
            .swap(false, Ordering::Relaxed)
            .then(|| entry.slot.clone())
    }

    // The previous task must be gone from both the filesystem and the
    // durable cleanup queue before its name can be reserved again.
    pub(super) fn release(&self, slot: &Path, completed: bool) {
        let mut entries = crate::lock(&self.entries);
        if completed {
            if let Some(entry) = entries.iter().find(|e| e.slot == slot) {
                entry.ready.store(true, Ordering::Relaxed);
            }
        } else {
            entries.retain(|e| e.slot != slot);
        }
    }

    // Insufficient room, failed validation and unsupported filesystems are
    // ordinary misses. Installation uses one rename from outside the repo.
    pub(super) fn prepare(&self, slot: &Path, key: &Key) -> Option<Prepared> {
        if !self.current_origin(key) {
            return None;
        }
        let entry = {
            let mut entries = crate::lock(&self.entries);
            let i = entries.iter().position(|e| {
                e.key.compatible(key) && (e.key.inputs.is_none() || e.slot == slot)
            })?;
            let entry = entries.remove(i).unwrap();
            entries.push_back(entry.clone());
            entry
        };
        if !room(slot, entry.bytes, entry.products.len(), self.reserve) {
            return None;
        }
        let prepared = |staging, files, bytes| Prepared {
            staging,
            files,
            bytes,
            cross_revision: entry.key.tree != key.tree,
            cross_commit: entry.key.base != key.base,
        };
        if let Some(staging) = entry.take_target(key) {
            tracing::debug!(target: "hocket::timing", "workspace hot target restored");
            return Some(prepared(staging, entry.products.len(), entry.bytes));
        }
        // One large restore at a time may borrow up to three more workers.
        // Contending restores continue without waiting for them.
        let helpers = (entry.bytes >= 32 << 20)
            .then(|| self.helpers.try_lock().ok())
            .flatten();
        let workers = if helpers.is_some() {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
        } else {
            1
        };
        match entry.stage(slot, workers, &key.members) {
            Ok((staging, files, bytes)) => Some(prepared(staging, files, bytes)),
            Err(error) => {
                crate::lock(&self.entries).retain(|e| !Arc::ptr_eq(e, &entry));
                tracing::debug!(%error,"discarding workspace build cache");
                None
            }
        }
    }

    #[cfg(test)]
    fn restore(&self, repo: &Path, key: &Key) -> bool {
        self.prepare(repo.parent().unwrap(), key)
            .is_some_and(|prepared| prepared.publish(repo, key))
    }

    pub(super) fn remember(&self, repo: &Path, mut key: Key, max: u64) -> io::Result<()> {
        let limit = max.min(MAX_BYTES);
        // Serialize captures without holding the lookup lock over file I/O.
        let Ok(_writer) = self.writer.try_lock() else {
            return Ok(());
        };
        let snapshot = crate::lock(&self.entries).clone();
        if !self.current_origin(&key) || snapshot.iter().any(|e| e.key.compatible(&key)) {
            return Ok(());
        }
        let root = repo.join(key.layout.root());
        if !repo.symlink_metadata()?.is_dir() || !root.symlink_metadata()?.is_dir() {
            return Ok(());
        }
        let Some(Inventory {
            files,
            bytes,
            libraries,
        }) = inventory(&root, key.layout, limit, &key.members)?
        else {
            return Ok(());
        };
        let selected: HashSet<_> = libraries.iter().filter_map(|p| cargo::member(p)).collect();
        key.members
            .retain(|name, _| selected.contains(name.as_str()));
        if !room(&key.base, bytes, files.len(), self.reserve) {
            return Ok(());
        }
        let pool = key.base.join(DIRECTORY);
        if !pool.try_exists()? {
            fs::create_dir(&pool)?;
        }
        if !pool.symlink_metadata()?.is_dir() {
            return Ok(());
        }
        let mut known: HashMap<_, _> = snapshot
            .iter()
            .flat_map(|e| e.products.iter().map(|p| (p.hash, p.blob.clone())))
            .collect();
        let tree = if cfg!(target_os = "macos") && bytes >= 32 << 20 && files.len() >= 128 {
            Some(tempfile::tempdir_in(&pool)?)
        } else {
            None
        };
        let mut products = Vec::with_capacity(files.len());
        for (name, meta) in files {
            let mut input = regular(&root.join(&name))?;
            let stamp = |m: &fs::Metadata| (Stamp::new(m), m.nlink());
            if stamp(&input.metadata()?) != stamp(&meta) {
                return Ok(());
            }
            // Each retained base owns a link to its sealed bytes. Share
            // payloads across keys, never a recipe or writable directory.
            let path = if let Some(dir) = &tree {
                let path = dir.path().join(&name);
                fs::create_dir_all(path.parent().unwrap())?;
                path
            } else {
                pool.join(uuid::Uuid::new_v4().to_string())
            };
            let (hash, file) = if cow::clone_into(&root.join(&name), &path)? {
                let file = TempPath::try_from_path(path)?;
                let mut copy = regular(&file)?;
                let hash = transfer(&mut copy, io::sink(), meta.len())?;
                copy.set_permissions(fs::Permissions::from_mode(0o400))?;
                (hash, file)
            } else {
                let mut file = tempfile::NamedTempFile::new_in(&pool)?;
                let hash = transfer(&mut input, &mut file, meta.len())?;
                file.as_file()
                    .set_permissions(fs::Permissions::from_mode(0o400))?;
                let file = file.into_temp_path();
                if tree.is_some() {
                    file.persist_noclobber(&path).map_err(|e| e.error)?;
                    (hash, TempPath::try_from_path(path)?)
                } else {
                    (hash, file)
                }
            };
            if stamp(&root.join(&name).symlink_metadata()?) != stamp(&meta) {
                return Ok(());
            }
            let blob = if let Some(other) = known.get(&hash) {
                if tree.is_none()
                    && other.parent() == Some(pool.as_path())
                    && cas::identical(other, &file).unwrap_or(false)
                {
                    other.clone()
                } else {
                    cas::coalesce(other, &file, &pool.join("link.tmp"));
                    Arc::new(file)
                }
            } else {
                Arc::new(file)
            };
            known.insert(hash, blob.clone());
            products.push(Product {
                name,
                hash,
                len: meta.len(),
                blob,
                mode: meta.mode() & 0o777,
                modified: meta.modified()?,
            });
        }
        // Every file was hashed above before sealing. Trust that check
        // across an atomic directory clone only while the entire source
        // inventory (including the directories) still matches.
        let template = tree
            .as_ref()
            .and_then(|dir| hot::Inventory::capture(dir.path(), products.len(), bytes, true).ok());
        let mut entries = crate::lock(&self.entries);
        while entries.len() >= MAX_RECIPES
            || entries.iter().map(|e| e.charge()).sum::<u64>() + bytes > limit
        {
            entries.pop_front();
        }
        tracing::debug!(target: "hocket::timing", bytes,
            files = products.len(), "workspace build cache stored");
        entries.push_back(Arc::new(Entry {
            slot: repo.parent().expect("workspace task root").to_owned(),
            ready: AtomicBool::new(false),
            hot: Mutex::default(),
            template,
            key,
            products,
            tree,
            bytes,
        }));
        Ok(())
    }
}

struct Inventory {
    libraries: HashSet<PathBuf>,
    files: Vec<(PathBuf, fs::Metadata)>,
    bytes: u64,
}

fn inventory(
    root: &Path,
    layout: Layout,
    limit: u64,
    members: &cargo::Members,
) -> io::Result<Option<Inventory>> {
    let mut links = HashMap::new();
    let mut pending = vec![PathBuf::new()];
    let mut files = Vec::new();
    let mut paths = 0;
    let mut path_bytes = 0;
    let mut bytes = 0u64;
    let mut deps = Vec::new();
    while let Some(dir) = pending.pop() {
        for child in fs::read_dir(root.join(&dir))? {
            let child = child?;
            paths += 1;
            let name = dir.join(child.file_name());
            path_bytes += name.as_os_str().len();
            if paths > MAX_PATHS
                || path_bytes > 4 << 20
                || name.components().count() > 64
                || child.file_name().eq_ignore_ascii_case(".git")
            {
                return Ok(None);
            }
            let meta = child.metadata()?;
            if meta.is_dir() {
                pending.push(name);
                continue;
            }
            if !meta.is_file() {
                return Ok(None);
            }
            // Cargo hard-links work products inside target. Never import
            // an inode with a link outside that directory.
            if meta.nlink() > 1 {
                let count = links
                    .entry((meta.dev(), meta.ino()))
                    .or_insert(meta.nlink());
                *count = count.saturating_sub(1);
            }
            if layout.accepts(&name) {
                bytes = bytes.saturating_add(meta.len());
                if bytes > limit {
                    return Ok(None);
                }
                files.push((name, meta));
            } else if layout == Layout::Cargo {
                deps.push((name, meta));
            }
        }
    }
    if files.is_empty() || links.values().any(|n| *n != 0) {
        return Ok(None);
    }
    let mut libraries = HashSet::new();
    if !deps.is_empty() {
        let registry =
            cargo::Registry::read(root.parent().expect("target directory"), &deps, members);
        // Cargo keys its small compiler-probe cache by the toolchain.
        deps.retain(|(path, meta)| {
            registry.accepts(path)
                || (path == Path::new(".rustc_info.json") && meta.len() <= 64 << 10)
        });
        let total = deps
            .iter()
            .fold(bytes, |n, (_, meta)| n.saturating_add(meta.len()));
        // Do not let a large dependency displace a usable incremental seed.
        if total <= limit {
            bytes = total;
            libraries = registry.libraries;
            files.extend(deps);
        }
    }
    Ok(Some(Inventory {
        files,
        bytes,
        libraries,
    }))
}

fn regular(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("invalid cache file"));
    }
    Ok(file)
}

fn transfer(input: &mut File, mut output: impl Write, mut bytes: u64) -> io::Result<Hash> {
    let mut digest = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes = bytes
            .checked_sub(n as u64)
            .ok_or_else(|| io::Error::other("cache file grew"))?;
        digest.update(&buf[..n]);
        output.write_all(&buf[..n])?;
    }
    if bytes != 0 {
        return Err(io::Error::other("short cache file"));
    }
    Ok(digest.finalize().into())
}

// Prepared outside the repo while its sources are being materialized.
// Publication happens only after checkout succeeds and confirms the root
// is absent. Dropping a failed or cancelled preparation removes its files.
pub(super) struct Prepared {
    staging: tempfile::TempDir,
    files: usize,
    bytes: u64,
    cross_revision: bool,
    cross_commit: bool,
}

impl Prepared {
    pub(super) fn publish(self, repo: &Path, key: &Key) -> bool {
        if fs::rename(
            self.staging.path().join("payload"),
            repo.join(key.layout.root()),
        )
        .is_err()
        {
            return false;
        }
        tracing::debug!(target: "hocket::timing", cross_revision = self.cross_revision,
            cross_commit = self.cross_commit, bytes = self.bytes, files = self.files,
            "workspace build cache restored");
        true
    }
}

impl Entry {
    fn stage(
        &self,
        slot: &Path,
        workers: usize,
        members: &cargo::Members,
    ) -> super::Result<(tempfile::TempDir, usize, u64)> {
        let temp = tempfile::tempdir_in(slot)?;
        let changed: HashSet<_> = self
            .key
            .members
            .iter()
            .filter_map(|(name, data)| (members.get(name) != Some(data)).then_some(name.as_str()))
            .collect();
        let mut files: Vec<_> = self
            .products
            .iter()
            .filter(|p| !cargo::member(&p.name).is_some_and(|name| changed.contains(name)))
            .collect();
        let staged = temp.path().join("payload");
        let mut intact = false;
        let cloned = if let Some(tree) = self
            .tree
            .as_ref()
            .filter(|_| files.len() == self.products.len())
        {
            let unchanged = || {
                self.template
                    .as_ref()
                    .is_some_and(|t| t.matches(tree.path(), true))
            };
            let verified = unchanged();
            let cloned = cow::clone_into(tree.path(), &staged)?;
            if cloned {
                check_tree(&staged, &files)?;
                intact = verified && unchanged();
            } else if staged.try_exists()? {
                // A failed directory clone can leave a partial copy.
                fs::remove_dir_all(&staged)?;
            }
            cloned
        } else {
            false
        };
        // A few large metadata and dependency files account for most of the
        // bytes. Start those first and let idle workers take the next file.
        files.sort_unstable_by_key(|p| std::cmp::Reverse(p.len));
        let index = std::sync::atomic::AtomicUsize::new(0);
        super::objects::join_chunks(0..workers.min(files.len()), |_| {
            let mut last = PathBuf::new();
            while let Some(product) = files.get(index.fetch_add(1, Ordering::Relaxed)) {
                let dst = staged.join(&product.name);
                let parent = dst.parent().unwrap();
                if !cloned && parent != last {
                    fs::create_dir_all(parent)?;
                    last = parent.to_owned();
                }
                product.install(&dst, cloned, intact)?;
            }
            Ok(())
        })?;
        if intact {
            tracing::debug!(target: "hocket::timing", "workspace hot target cloned");
        }
        Ok((temp, files.len(), files.iter().map(|f| f.len).sum()))
    }
}

// A recursive clone could also pick up files outside the manifest.
// Check the complete directory topology before opening any child. Each
// expected file is then independently opened before publication.
fn check_tree(root: &Path, files: &[&Product]) -> io::Result<()> {
    let invalid = || io::Error::other("unexpected build cache entry");
    if !root.symlink_metadata()?.is_dir() {
        return Err(invalid());
    }
    let dirs: HashSet<_> = files
        .iter()
        .flat_map(|f| f.name.ancestors().skip(1))
        .collect();
    let mut pending = vec![PathBuf::new()];
    let mut expected: HashSet<_> = files.iter().map(|f| f.name.as_path()).collect();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(root.join(&dir))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                let child = dir.join(entry.file_name());
                if !dirs.contains(child.as_path()) {
                    return Err(invalid());
                }
                pending.push(child);
            } else if !kind.is_file() || !expected.remove(dir.join(entry.file_name()).as_path()) {
                return Err(invalid());
            }
        }
    }
    if !expected.is_empty() {
        return Err(invalid());
    }
    Ok(())
}

impl Product {
    fn install(&self, dst: &Path, cloned: bool, intact: bool) -> io::Result<()> {
        let input = if cloned {
            None
        } else {
            let input = regular(&self.blob)?;
            if input.metadata()?.len() != self.len {
                return Err(io::Error::other("invalid cache file size"));
            }
            Some(input)
        };
        let (hash, file) = if cloned || cow::clone_into(&self.blob, dst)? {
            let mut file = regular(dst)?;
            let meta = file.metadata()?;
            if meta.len() != self.len || meta.nlink() != 1 {
                return Err(io::Error::other("invalid private cache copy"));
            }
            if intact {
                file.set_permissions(fs::Permissions::from_mode(self.mode))?;
                if meta.modified()? != self.modified {
                    file.set_modified(self.modified)?;
                }
                return Ok(());
            }
            (transfer(&mut file, io::sink(), self.len)?, file)
        } else {
            let mut input = input.expect("per-file copy");
            let mut file = File::create_new(dst)?;
            (transfer(&mut input, &mut file, self.len)?, file)
        };
        if hash != self.hash {
            return Err(io::Error::other("damaged build cache"));
        }
        file.set_permissions(fs::Permissions::from_mode(self.mode))?;
        file.set_modified(self.modified)
    }
}

#[cfg(test)]
mod tests;
