//! Linux checkout acceleration for the daemon's immutable, self-contained packs.
//! Private workspace objects must never populate the shared cache.
use super::{entries, git_error, open_store, ObjectId, Path, PathBuf, Result, Stamp};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// One hot base per store, regardless of session count. Count payload bytes
// separately from the lookup table (bounded by the workspace path limit).
const MAX_BYTES: usize = 128 << 20;

#[derive(Default)]
pub(in crate::workspace) struct Cache(Mutex<Option<Arc<Base>>>);

pub(in crate::workspace) struct Base {
    dir: PathBuf,
    pack: Vec<(PathBuf, Stamp)>,
    tree: ObjectId,
    pub(super) index: Option<Box<[u8]>>,
    blobs: HashMap<ObjectId, Blob>,
    remaining: AtomicUsize,
}

// A checkout can reuse the same lookup when budgeting and writing. A
// concurrent writer may populate the cell between those two operations.
#[derive(Default)]
pub(super) struct Blob(OnceLock<Box<[u8]>>);

impl Blob {
    pub(super) fn read(&self) -> Option<&[u8]> {
        self.0.get().map(AsRef::as_ref)
    }
}

fn identity(dir: &Path) -> Option<Vec<(PathBuf, Stamp)>> {
    // Include every shard and its index. A missing/replaced file invalidates
    // the entire decoded generation. Also handles older one-pack imports.
    let mut files = Vec::new();
    for entry in dir.join("store.git/objects/pack").read_dir().ok()? {
        let entry = entry.ok()?;
        let meta = entry.metadata().ok()?;
        if !meta.is_file()
            || !meta.permissions().readonly()
            || !entry.file_name().to_str()?.starts_with("pack-")
        {
            return None;
        }
        files.push((entry.path(), Stamp::new(&meta)));
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let (pairs, trailing) = files.as_chunks::<2>();
    if pairs.is_empty()
        || !trailing.is_empty()
        || pairs.iter().any(|[(index, _), (data, _)]| {
            index.extension().is_none_or(|e| e != "idx") || *data != index.with_extension("pack")
        })
    {
        return None;
    }
    Some(files)
}

impl Cache {
    pub(super) fn get(&self, dir: &Path, tree: ObjectId) -> Option<Arc<Base>> {
        let pack = identity(dir)?;
        // Concurrent builders and checkouts of other bases can use Git.
        let mut slot = self.0.try_lock().ok()?;
        if let Some(base) = slot.as_ref() {
            if base.dir == dir && base.tree == tree && base.pack == pack {
                return Some(base.clone());
            }
            if Arc::strong_count(base) > 1 {
                return None;
            }
        }
        *slot = None;
        let owner = open_store(&dir.join("store.git")).ok()?;
        let files = entries(&owner, tree).ok()?;
        // A task may replace its .git/index. Generate the reusable bytes
        // from the immutable owner, never from an existing checkout. Bound
        // both the scratch space and the retained size on deep trees.
        let index = if files.keys().map(|key| key.len() + 96).sum::<usize>() <= 4 << 20 {
            let mut bytes = Vec::new();
            owner
                .index_from_tree(&tree)
                .ok()?
                .write_to(&mut bytes, Default::default())
                .ok()?;
            Some(bytes.into_boxed_slice())
        } else {
            None
        };
        let capacity = MAX_BYTES - index.as_ref().map_or(0, |i| i.len());
        let blobs = files
            .into_values()
            .map(|(_, id)| (id, Blob::default()))
            .collect();
        let base = Arc::new(Base {
            dir: dir.into(),
            pack,
            tree,
            index,
            blobs,
            remaining: AtomicUsize::new(capacity),
        });
        *slot = Some(base.clone());
        Some(base)
    }

    pub(in crate::workspace) fn take_idle(&self) -> Option<Arc<Base>> {
        let mut slot = self.0.try_lock().ok()?;
        if Arc::strong_count(slot.as_ref()?) != 1 {
            return None;
        }
        slot.take()
    }

    pub(in crate::workspace) fn retire(&self, dir: &Path) {
        let mut slot = crate::lock(&self.0);
        if slot.as_ref().is_some_and(|base| base.dir == dir) {
            *slot = None;
        }
    }
}

impl Base {
    pub(super) fn bytes(&self) -> usize {
        MAX_BYTES - self.remaining.load(Ordering::Relaxed)
    }

    pub(super) fn blob(&self, id: ObjectId) -> Option<&Blob> {
        self.blobs.get(&id)
    }

    #[cfg(test)]
    fn read(&self, id: ObjectId) -> Option<&[u8]> {
        self.blob(id)?.read()
    }

    pub(super) fn remember(&self, id: ObjectId, data: &[u8]) -> Result<()> {
        let Some(Blob(cell)) = self.blob(id) else {
            return Ok(());
        };
        if cell.get().is_some() || self.remaining.load(Ordering::Relaxed) < data.len() {
            return Ok(());
        }
        // The lookup may have traversed a private store. Validate the bytes
        // before making them visible to another workspace.
        if gix::objs::compute_hash(id.kind(), gix::objs::Kind::Blob, data).map_err(git_error)? != id
        {
            return Err(git_error("damaged workspace base blob"));
        }
        if self
            .remaining
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_sub(data.len())
            })
            .is_ok()
            && cell.set(data.into()).is_err()
        {
            self.remaining.fetch_add(data.len(), Ordering::Relaxed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::objects::{build_tree, init_git, pack_base, EntryKind, Files};
    use std::collections::BTreeSet;
    use std::fs;

    fn packed(root: &Path) -> (ObjectId, ObjectId) {
        let init = |name| {
            let path = root.join(name);
            init_git(
                &path,
                gix::hash::Kind::Sha1,
                gix::fs::Capabilities::probe_dir(root),
                true,
            )
            .unwrap();
            fs::write(path.join("HEAD"), "ref: refs/heads/main\n").unwrap();
            path
        };
        let source = open_store(&init("source")).unwrap();
        let blob = source.write_blob(b"reviewed").unwrap().detach();
        let tree = build_tree(
            &source,
            Files::from([("a".into(), (EntryKind::Blob, blob))]),
        )
        .unwrap();
        pack_base(
            &source,
            &init("store.git"),
            &BTreeSet::from([blob]),
            &BTreeSet::from([tree]),
        )
        .unwrap();
        (blob, tree)
    }

    #[test]
    fn drain_detaches_only_an_idle_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let (blob, tree) = packed(tmp.path());
        let cache = Cache::default();
        assert!(cache.take_idle().is_none());
        let reader = cache.get(tmp.path(), tree).unwrap();
        reader.remember(blob, b"reviewed").unwrap();
        assert!(cache.take_idle().is_none());
        drop(reader);
        let detached = cache.take_idle().unwrap();
        assert_eq!(detached.read(blob), Some(&b"reviewed"[..]));
        assert!(cache.take_idle().is_none());
        assert!(cache.get(tmp.path(), tree).unwrap().read(blob).is_none());
    }

    #[test]
    fn only_verified_base_blobs_are_charged_once_across_readers() {
        let tmp = tempfile::tempdir().unwrap();
        let (blob, tree) = packed(tmp.path());
        let cache = Cache::default();
        let base = cache.get(tmp.path(), tree).unwrap();
        let extra = ObjectId::empty_blob(gix::hash::Kind::Sha1);
        let index = base.index.as_deref().unwrap();
        assert!(index.starts_with(b"DIRC"));
        assert_eq!(base.bytes(), index.len());
        assert!(cache.get(tmp.path(), extra).is_none());
        base.remember(extra, b"").unwrap();
        assert_eq!(base.read(extra), None);
        assert!(base.remember(blob, b"modified").is_err());
        assert_eq!(base.read(blob), None);
        base.remaining.store(7, Ordering::Relaxed);
        base.remember(blob, b"reviewed").unwrap();
        assert_eq!(base.read(blob), None);
        let planned = base.blob(blob).unwrap();
        base.remaining.store(32, Ordering::Relaxed);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| base.remember(blob, b"reviewed").unwrap());
            }
        });
        let hit = cache.get(tmp.path(), tree).unwrap();
        assert_eq!(planned.read(), Some(b"reviewed".as_slice()));
        assert_eq!(hit.read(blob), Some(b"reviewed".as_slice()));
        assert_eq!(hit.remaining.load(Ordering::Relaxed), 24);
        drop((base, hit));
        cache.retire(tmp.path());
        assert!(crate::lock(&cache.0).is_none());
    }

    #[test]
    fn replacing_or_losing_either_pack_file_invalidates_hits() {
        for ext in ["pack", "idx"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let (blob, tree) = packed(root);
            let cache = Cache::default();
            cache
                .get(root, tree)
                .unwrap()
                .remember(blob, b"reviewed")
                .unwrap();
            let path = fs::read_dir(root.join("store.git/objects/pack"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.extension().unwrap() == ext)
                .unwrap();
            let old = root.join("previous");
            fs::rename(&path, &old).unwrap();
            assert!(cache.get(root, tree).is_none());
            fs::copy(&old, &path).unwrap();
            assert!(cache.get(root, tree).unwrap().read(blob).is_none());
        }
    }
}
