//! Prepare private, single-use checkouts during build maintenance. No file
//! previously exposed to a task can enter this pool. The only inputs are the
//! pinned Git tree and the regular SHA-verified compiler restore path.
use super::*;
use crate::workspace::{is_build_slot, objects, Binding, Database, Result, Store};
use tempfile::TempDir;

const MAX_SOURCES: usize = 4;
const MAX_SOURCE_BYTES: u64 = 16 << 20;
const MAX_SOURCE_FILES: usize = 4096;

#[derive(Default)]
pub(super) struct Pool {
    target: Option<Sealed>,
    sources: VecDeque<Source>,
}

struct Source {
    owner: String,
    tree: String,
    copy: Sealed,
}

// Keep the inventory outside the filesystem. Check both directories and
// files so that an extra path (including .git), a replacement, a hard link
// or an in-place write invalidates the whole copy.
struct Sealed {
    temp: TempDir,
    stamps: HashMap<PathBuf, Stamp>,
    bytes: u64,
}

impl Sealed {
    fn scan(temp: &TempDir) -> io::Result<(HashMap<PathBuf, Stamp>, u64, usize)> {
        let mut stamps = HashMap::new();
        let mut pending = vec![temp.path().join("payload")];
        let mut bytes = 0u64;
        let mut files = 0;
        let mut names = 0;
        while let Some(path) = pending.pop() {
            let meta = path.symlink_metadata()?;
            if meta.is_dir() {
                for child in fs::read_dir(&path)? {
                    let child = child?.path();
                    names += child.as_os_str().len();
                    if pending.len() + stamps.len() >= MAX_PATHS || names > 8 << 20 {
                        return Err(io::Error::other("oversized private checkout"));
                    }
                    pending.push(child);
                }
            } else if meta.is_file() && meta.nlink() == 1 {
                files += 1;
                bytes = bytes.saturating_add(meta.len());
            } else {
                return Err(io::Error::other("unexpected private checkout entry"));
            }
            stamps.insert(path, Stamp::new(&meta));
        }
        Ok((stamps, bytes, files))
    }

    fn seal(temp: TempDir, count: usize, size: u64) -> io::Result<Self> {
        let (stamps, bytes, files) = Self::scan(&temp)?;
        let fence = File::create_new(temp.path().join("fence"))?.metadata()?;
        if count != files || size != bytes || !stamps.values().all(|s| s.before(&fence)) {
            return Err(io::Error::other("uncertain private checkout"));
        }
        Ok(Self {
            temp,
            stamps,
            bytes,
        })
    }

    fn take(self) -> Option<TempDir> {
        let (current, ..) = Self::scan(&self.temp).ok()?;
        (current == self.stamps).then_some(self.temp)
    }
}

impl Entry {
    pub(super) fn charge(&self) -> u64 {
        let hot = crate::lock(&self.hot);
        self.bytes
            + hot.target.as_ref().map_or(0, |t| t.bytes)
            + hot.sources.iter().map(|s| s.copy.bytes).sum::<u64>()
    }

    pub(super) fn take_target(&self, key: &Key) -> Option<TempDir> {
        // A changed local library must go through stage's filtered restore.
        if !self
            .key
            .members
            .iter()
            .all(|(name, data)| key.members.get(name) == Some(data))
        {
            return None;
        }
        let copy = crate::lock(&self.hot).target.take()?;
        copy.take()
    }
}

// A clean source for the exact workspace and tree predicts the next
// build. Do not pin an entry across an edit or revive an evicted cache.
pub(crate) struct Hint(std::sync::Weak<Entry>);
pub(crate) struct Candidate(Hint, Sealed);

impl Cache {
    pub(in crate::workspace) fn predict(&self, id: &str, tree: &str) -> Option<Hint> {
        let entries = crate::lock(&self.entries);
        let entry = entries.iter().rev().find(|e| {
            let hot = crate::lock(&e.hot);
            e.ready.load(Ordering::Relaxed)
                && hot.target.is_none()
                && hot.sources.iter().any(|s| s.owner == id && s.tree == tree)
        })?;
        Some(Hint(Arc::downgrade(entry)))
    }

    pub(in crate::workspace) fn forget_workspace(&self, id: &str) {
        let entries = crate::lock(&self.entries).clone();
        for entry in entries {
            let mut hot = crate::lock(&entry.hot);
            if let Some(index) = hot.sources.iter().position(|s| s.owner == id) {
                let retired = hot.sources.remove(index);
                drop(hot);
                drop(retired);
            }
        }
    }

    pub(in crate::workspace) fn take_source(&self, id: &str, tree: &str, path: &Path) -> bool {
        let source = crate::lock(&self.entries).iter().rev().find_map(|entry| {
            // A matching build has just reserved this exact slot. Other
            // tasks may take a source only after the preceding cleanup.
            if !entry.ready.load(Ordering::Relaxed) && path.parent() != Some(&entry.slot) {
                return None;
            }
            let mut hot = crate::lock(&entry.hot);
            let index = hot
                .sources
                .iter()
                .position(|s| s.owner == id && s.tree == tree)?;
            hot.sources.remove(index)
        });
        let Some(temp) = source.and_then(|s| s.copy.take()) else {
            return false;
        };
        if fs::rename(temp.path().join("payload"), path).is_err() {
            return false;
        }
        tracing::debug!(target: "hocket::timing", "workspace hot source restored");
        true
    }
}

impl Store {
    // Check the cache budget both before staging and after the edit.
    // Another command can evict the prediction or use the space meanwhile.
    fn predicted_entry(&self, hint: &Hint) -> Option<Arc<Entry>> {
        let entry = hint.0.upgrade()?;
        let entries = crate::lock(&self.builds.entries);
        let used: u64 = entries.iter().map(|e| e.charge()).sum();
        (entry.ready.load(Ordering::Relaxed)
            && entries.iter().any(|e| Arc::ptr_eq(e, &entry))
            && used + entry.bytes <= MAX_BYTES.min(self.config.max_bytes)
            && crate::lock(&entry.hot).target.is_none())
        .then(|| entry.clone())
    }

    pub(crate) fn prepare_edit(&self, hint: Hint) -> Option<Candidate> {
        let _guard = self.lifecycle.try_read().ok()?;
        let _writer = self.builds.writer.try_lock().ok()?;
        let _helpers = self.builds.helpers.try_lock().ok()?;
        let entry = self.predicted_entry(&hint)?;
        {
            let _guard = crate::lock(&self.verifying);
            self.roots.verify(&entry.key.base).ok()?;
        }
        let pool = entry.key.base.join(DIRECTORY);
        if !pool.symlink_metadata().ok()?.is_dir()
            || !room(
                &pool,
                entry.bytes,
                entry.products.len(),
                self.builds.reserve,
            )
        {
            return None;
        }
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        let (temp, files, bytes) = entry.stage(&pool, workers, &entry.key.members).ok()?;
        let target = Sealed::seal(temp, files, bytes).ok()?;
        tracing::debug!(target: "hocket::timing", bytes, files, "workspace hot target staged");
        Some(Candidate(hint, target))
    }

    pub(crate) fn publish_edit(&self, Candidate(hint, target): Candidate) {
        let (Ok(_guard), Ok(_writer)) = (self.lifecycle.try_read(), self.builds.writer.try_lock())
        else {
            return;
        };
        if let Some(entry) = self.predicted_entry(&hint) {
            crate::lock(&entry.hot).target = Some(target);
        }
    }

    // Charged to normal bounded maintenance, before cleanup acknowledgment.
    // Never wait on another capture or interfere with normal task admission.
    pub(crate) fn warm_workspace(&self, db: &Database, path: &Path, input: &Binding) -> Result<()> {
        let Some(slot) = path.parent().filter(|root| is_build_slot(root)) else {
            return Ok(());
        };
        let cache = &self.builds;
        let (Ok(_guard), Ok(_writer)) = (self.lifecycle.try_read(), cache.writer.try_lock()) else {
            return Ok(());
        };
        let entries = crate::lock(&cache.entries).clone();
        let Some(entry) = entries
            .iter()
            .find(|e| e.slot == slot && e.key.layout == Layout::Cargo)
        else {
            return Ok(());
        };
        // Skip small jobs where preparing a second checkout costs more
        // than a normal restore. Keep both roots on the same filesystem.
        if entry.bytes < 1 << 20 || entry.products.len() < 16 {
            return Ok(());
        }
        let (ws, tree) = db.revision(&input.id, &input.revision, false)?;
        let (dir, base) = self.paths(db, &ws)?;
        if ws.head != input.revision || base.as_ref() != Some(&entry.key.base) {
            return Ok(());
        }
        let pool = entry.key.base.join(DIRECTORY);
        let meta = pool.symlink_metadata()?;
        if !meta.is_dir() || meta.dev() != slot.symlink_metadata()?.dev() {
            return Ok(());
        }
        let spare = MAX_BYTES
            .min(self.config.max_bytes)
            .saturating_sub(entries.iter().map(|e| e.charge()).sum());
        if spare == 0
            || crate::lock(&entry.hot)
                .sources
                .iter()
                .any(|s| s.owner == ws.id && s.tree == tree)
        {
            return Ok(());
        }
        let plan = objects::plan(&dir, &tree)?;
        if !plan.links.is_empty() || plan.files.len() > MAX_SOURCE_FILES {
            return Ok(());
        }
        let files = plan.files.len();
        let bytes = plan.size()?;
        if bytes > spare.min(MAX_SOURCE_BYTES) || !room(&pool, bytes, files, cache.reserve) {
            return Ok(());
        }
        let temp = tempfile::tempdir_in(&pool)?;
        plan.write(
            &temp.path().join("payload"),
            self,
            &entry.key.base,
            &ws.base,
        )?;
        let copy = Sealed::seal(temp, files, bytes)?;
        let mut hot = crate::lock(&entry.hot);
        let evicted = if let Some(index) = hot.sources.iter().position(|s| s.owner == ws.id) {
            hot.sources.remove(index)
        } else if hot.sources.len() == MAX_SOURCES {
            hot.sources.pop_front()
        } else {
            None
        };
        hot.sources.push_back(Source {
            owner: ws.id,
            tree,
            copy,
        });
        drop(hot);
        drop(evicted);
        tracing::debug!(target: "hocket::timing", bytes, files, "workspace hot source staged");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn sealed(root: &Path) -> Sealed {
        let temp = tempfile::tempdir_in(root).unwrap();
        fs::create_dir(temp.path().join("payload")).unwrap();
        fs::write(temp.path().join("payload/item"), b"original").unwrap();
        // Give coarse filesystem clocks a distinct fence tick.
        std::thread::sleep(std::time::Duration::from_millis(15));
        Sealed::seal(temp, 1, 8).unwrap()
    }

    #[test]
    fn only_an_intact_private_copy_can_move() {
        let root = tempfile::tempdir().unwrap();
        assert!(sealed(root.path()).take().is_some());
        for case in 0..6 {
            let copy = sealed(root.path());
            let path = copy.temp.path().join("payload/item");
            let parent = path.parent().unwrap();
            match case {
                0 => {
                    let timestamp = path.metadata().unwrap().modified().unwrap();
                    fs::write(&path, b"modified").unwrap();
                    File::open(&path).unwrap().set_modified(timestamp).unwrap();
                }
                1 => fs::remove_file(&path).unwrap(),
                2 => fs::create_dir(parent.join(".git")).unwrap(),
                3 => fs::hard_link(&path, root.path().join("other")).unwrap(),
                4 => symlink(&path, parent.join("link")).unwrap(),
                _ => {
                    fs::remove_file(&path).unwrap();
                    fs::write(&path, b"original").unwrap();
                }
            }
            assert!(copy.take().is_none(), "case {case}");
            assert!(!parent.exists());
        }
    }

    #[test]
    fn one_owner_one_tree_and_only_one_consumer_after_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let cache = Cache::default();
        let mut key = Key::parse(root, "tree", &["cargo build".into()], None).unwrap();
        key.members.insert("leaf".into(), Default::default());
        let source = || Source {
            owner: "a".into(),
            tree: "tree".into(),
            copy: sealed(root),
        };
        let entry = Arc::new(Entry {
            key,
            slot: root.join("slot"),
            ready: AtomicBool::new(false),
            products: vec![],
            tree: None,
            bytes: 8,
            hot: Mutex::new(Pool {
                target: Some(sealed(root)),
                sources: VecDeque::from([source()]),
            }),
        });
        crate::lock(&cache.entries).push_back(entry.clone());
        let wrong = Key::parse(root, "tree", &["cargo build".into()], None).unwrap();
        assert!(entry.take_target(&wrong).is_none());
        assert_eq!(entry.charge(), 24);
        assert!(!cache.take_source("a", "tree", &root.join("pending")));
        cache.release(&entry.slot, true);
        assert!(cache.predict("a", "tree").is_none());
        assert!(!cache.take_source("b", "tree", &root.join("sibling")));
        assert!(!cache.take_source("a", "older", &root.join("stale")));
        std::thread::scope(|s| {
            let contender = s.spawn(|| cache.take_source("a", "tree", &root.join("one")));
            let local = cache.take_source("a", "tree", &root.join("two"));
            assert_ne!(contender.join().unwrap(), local);
        });
        assert_eq!(entry.charge(), 16);
        assert!(entry.take_target(&entry.key).is_some());
        assert!(entry.take_target(&entry.key).is_none());
        assert_eq!(entry.charge(), 8);
        crate::lock(&entry.hot).sources.push_back(source());
        assert!(cache.predict("a", "tree").is_some());
        assert!(cache.predict("b", "tree").is_none());
        assert!(cache.predict("a", "older").is_none());
        cache.forget_workspace("a");
        assert!(cache.predict("a", "tree").is_none());
        assert_eq!(entry.charge(), 8);
        cache.release(&entry.slot, false);
        assert!(cache.claim(&entry.key).is_none());
    }
}
