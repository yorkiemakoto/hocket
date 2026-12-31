//! Disposable build state. A manifest is visible only after a successful
//! command. Commands always run in private directories, even on a hit.
//! Keep the policy for *which* files a compiler can validate separate from
//! the content store. Never substitute a task result or a final executable.
use super::objects::{cas, Stamp};
use super::{cow, fs, File, OpenOptionsExt, Path, PathBuf, PermissionsExt};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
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
            // Let rustc validate its own incremental work products. Never seed
            // Cargo's freshness records, build script output, deps or binaries
            // with paths from a different checkout.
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
}

impl Key {
    pub(super) fn parse(base: &Path, tree: &str, commands: &[String]) -> Option<Self> {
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
    bytes: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    writer: Mutex<()>,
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

    pub(super) fn retire(&self, base: &Path) {
        crate::lock(&self.entries).retain(|e| e.key.base != base);
    }

    // rustc records the absolute checkout path. Lend its *name* to at
    // most one subsequent build. Every invocation gets a newly reserved
    // directory and owner token. Contenders proceed on a fresh path.
    pub(super) fn claim(&self, key: &Key) -> Option<PathBuf> {
        let entries = crate::lock(&self.entries);
        let entry = entries.iter().find(|entry| entry.key == *key)?;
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
    pub(super) fn restore(&self, repo: &Path, key: &Key) -> bool {
        let entry = {
            let mut entries = crate::lock(&self.entries);
            let Some(i) = entries.iter().position(|e| e.key == *key) else {
                return false;
            };
            let entry = entries.remove(i).unwrap();
            entries.push_back(entry.clone());
            entry
        };
        if !room(repo, entry.bytes, entry.products.len(), self.reserve) {
            return false;
        }
        match entry.install(repo) {
            Ok(()) => {
                tracing::debug!(target: "hocket::timing", bytes = entry.bytes,
                    files = entry.products.len(), "workspace build cache restored");
                true
            }
            Err(error) => {
                crate::lock(&self.entries).retain(|e| !Arc::ptr_eq(e, &entry));
                tracing::debug!(%error,"discarding workspace build cache");
                false
            }
        }
    }

    pub(super) fn remember(&self, repo: &Path, key: Key, max: u64) -> io::Result<()> {
        let limit = max.min(MAX_BYTES);
        // Serialize captures without holding the lookup lock over file I/O.
        let Ok(_writer) = self.writer.try_lock() else {
            return Ok(());
        };
        let snapshot = crate::lock(&self.entries).clone();
        if snapshot.iter().any(|e| e.key == key) {
            return Ok(());
        }
        let root = repo.join(key.layout.root());
        if !repo.symlink_metadata()?.is_dir() || !root.symlink_metadata()?.is_dir() {
            return Ok(());
        }
        let Some(Inventory { files, bytes }) = inventory(&root, key.layout, limit)? else {
            return Ok(());
        };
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
        let mut products = Vec::with_capacity(files.len());
        for (name, meta) in files {
            let mut input = regular(&root.join(&name))?;
            let stamp = |m: &fs::Metadata| (Stamp::new(m), m.nlink());
            if stamp(&input.metadata()?) != stamp(&meta) {
                return Ok(());
            }
            // Each retained base owns a link to its sealed bytes. Share
            // payloads across keys, never a recipe or writable directory.
            let path = pool.join(uuid::Uuid::new_v4().to_string());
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
                (hash, file.into_temp_path())
            };
            if stamp(&root.join(&name).symlink_metadata()?) != stamp(&meta) {
                return Ok(());
            }
            let blob = if let Some(other) = known.get(&hash) {
                if other.parent() == Some(pool.as_path())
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
        let mut entries = crate::lock(&self.entries);
        while entries.len() >= MAX_RECIPES
            || entries.iter().map(|e| e.bytes).sum::<u64>() + bytes > limit
        {
            entries.pop_front();
        }
        tracing::debug!(target: "hocket::timing", bytes,
            files = products.len(), "workspace build cache stored");
        entries.push_back(Arc::new(Entry {
            slot: repo.parent().expect("workspace task root").to_owned(),
            ready: AtomicBool::new(false),
            key,
            products,
            bytes,
        }));
        Ok(())
    }
}

struct Inventory {
    files: Vec<(PathBuf, fs::Metadata)>,
    bytes: u64,
}

fn inventory(root: &Path, layout: Layout, limit: u64) -> io::Result<Option<Inventory>> {
    let mut links = HashMap::new();
    let mut pending = vec![PathBuf::new()];
    let mut files = Vec::new();
    let mut paths = 0;
    let mut path_bytes = 0;
    let mut bytes = 0u64;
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
            }
        }
    }
    if files.is_empty() || links.values().any(|n| *n != 0) {
        return Ok(None);
    }
    Ok(Some(Inventory { files, bytes }))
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

impl Entry {
    fn install(&self, repo: &Path) -> io::Result<()> {
        let temp = tempfile::tempdir_in(repo.parent().expect("workspace task root"))?;
        for p in &self.products {
            let dst = temp.path().join(&p.name);
            fs::create_dir_all(dst.parent().unwrap())?;
            let mut input = regular(&p.blob)?;
            let len = p.len;
            if input.metadata()?.len() != len {
                return Err(io::Error::other("invalid cache file size"));
            }
            let hash = if cow::clone_into(&p.blob, &dst)? {
                transfer(&mut regular(&dst)?, io::sink(), len)?
            } else {
                transfer(&mut input, File::create_new(&dst)?, len)?
            };
            if hash != p.hash {
                return Err(io::Error::other("damaged build cache"));
            }
            let file = regular(&dst)?;
            file.set_permissions(fs::Permissions::from_mode(p.mode))?;
            file.set_modified(p.modified)?;
        }
        fs::rename(temp.path(), repo.join(self.key.layout.root()))
    }
}

#[cfg(test)]
mod tests;
