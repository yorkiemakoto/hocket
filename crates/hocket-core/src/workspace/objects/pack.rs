//! Linux import of independent Git entries into a new, unpublished base.
use super::{fs, git_error, join_chunks, open_store, BTreeSet, ObjectId, Path, Repository, Result};
use gix::hash::{io::Write as HashWriter, Kind};
use gix_pack::{data, data::input::Entry, index};
use std::io::{BufWriter, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::AtomicBool;

// Stable object-ID buckets keep a small edit local. Keep entry boundaries
// as we write so the indexer can verify the objects without first having to
// inflate the entire pack just to find the next header.
pub(super) fn pack_base(
    src: &Repository,
    bare: &Path,
    ids: &BTreeSet<ObjectId>,
    trees: &BTreeSet<ObjectId>,
) -> Result<Repository> {
    use gix::objs::Kind as ObjectKind;
    use gix_pack::{Find as _, FindExt as _};
    let hash = src.object_hash();
    // One tree shard and sixteen blob shards, independent of input ordering,
    // worker count and commit ID. A changed directory never reshuffles blobs.
    let mut shards: [Vec<_>; 17] = std::array::from_fn(|_| Vec::new());
    for &id in ids {
        shards[usize::from(id.as_slice()[0] >> 4)].push((id, ObjectKind::Blob));
    }
    shards[16].extend(trees.iter().map(|&id| (id, ObjectKind::Tree)));
    let jobs: Vec<_> = shards
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.is_empty())
        .collect();
    let dir = bare.join("objects/pack");
    let source = src.objects.clone().into_inner();
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let copied = join_chunks(jobs.chunks(jobs.len().div_ceil(workers)), move |group| {
        let mut source = source.clone();
        source.prevent_pack_unload();
        let mut buf = Vec::new();
        let mut copied = 0;
        for &(slot, chunk) in group {
            let temp = dir.join(format!("base-{slot}.tmp"));
            let mut writer = Writer::new(&temp, hash, chunk.len())?;
            for &(id, kind) in chunk {
                let (obj, location) = source.find(&id, &mut buf).map_err(git_error)?;
                if obj.kind != kind {
                    return Err(git_error(format!("unexpected Git object kind for {id}")));
                }
                // Only copy independent entries. Deltas and loose objects get
                // their own zlib stream, with no dependency on the source.
                let raw = location
                    .as_ref()
                    .and_then(|loc| source.entry_by_location(loc));
                let entry = if let Some(entry) = reuse(raw, hash, &obj)? {
                    copied += 1;
                    entry
                } else {
                    data::input::Entry::from_data_obj(&obj, 0, gix::zlib::Compression::BEST_SPEED)
                        .map_err(git_error)?
                };
                writer.append(entry)?;
            }
            let index = writer.finish(&temp, hash)?;
            if chunk.iter().any(|(id, _)| index.lookup(id).is_none()) {
                return Err(git_error("damaged source object"));
            }
        }
        Ok(copied)
    })?
    .into_iter()
    .sum::<usize>();
    tracing::debug!(target: "hocket::timing", blobs = ids.len(), trees = trees.len(), copied, "workspace packed");
    open_store(bare)
}

fn create_owned(path: &Path) -> std::io::Result<fs::File> {
    // The creating descriptor can write. Subsequent opens see a read-only file.
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(path)
}

fn reuse(
    raw: Option<gix_pack::find::Entry>,
    hash: Kind,
    obj: &gix::objs::Data<'_>,
) -> Result<Option<Entry>> {
    let Some(mut raw) = raw else { return Ok(None) };
    let desc = data::Entry::from_bytes(&raw.data, 0, hash).map_err(git_error)?;
    if desc.header.as_kind() != Some(obj.kind) {
        return Ok(None);
    }
    // The original header can have a non-canonical size encoding. Both
    // the CRC and the offset must use the new header's length.
    raw.data.drain(..desc.header_size());
    let mut entry = Entry {
        header_size: desc.header.size(desc.decompressed_size) as u16,
        header: desc.header,
        pack_offset: 0,
        compressed_size: raw.data.len() as u64,
        compressed: Some(raw.data),
        decompressed_size: desc.decompressed_size,
        crc32: None,
        trailer: None,
    };
    entry.crc32 = Some(entry.compute_crc32());
    Ok(Some(entry))
}

struct Writer {
    stream: HashWriter<BufWriter<fs::File>>,
    offset: u64,
    entries: Vec<Entry>,
}

impl Writer {
    fn new(temp: &Path, hash: Kind, count: usize) -> Result<Self> {
        let file = create_owned(temp)?;
        let mut stream = HashWriter::new(BufWriter::new(file), hash);
        let header = data::header::encode(Default::default(), count as u32);
        stream.write_all(&header)?;
        Ok(Self {
            stream,
            offset: header.len() as u64,
            entries: Vec::with_capacity(count),
        })
    }

    fn append(&mut self, mut entry: Entry) -> Result<()> {
        entry.pack_offset = self.offset;
        entry
            .header
            .write_to(entry.decompressed_size, &mut self.stream)?;
        self.stream
            .write_all(&entry.compressed.take().expect("prepared entry"))?;
        self.offset += entry.bytes_in_pack();
        self.entries.push(entry);
        Ok(())
    }

    fn finish(mut self, temp: &Path, hash: Kind) -> Result<index::File> {
        let digest = self.stream.hash.try_finalize().map_err(git_error)?;
        self.stream.inner.write_all(digest.as_slice())?;
        self.stream.inner.flush()?;
        self.entries
            .last_mut()
            .ok_or_else(|| git_error("empty workspace pack"))?
            .trailer = Some(digest);

        let path = temp.with_file_name(format!("pack-{digest}.pack"));
        fs::rename(temp, &path)?;
        let data = data::File::at(&path, hash).map_err(git_error)?;
        data.verify_checksum(&mut gix::progress::Discard, &AtomicBool::new(false))
            .map_err(git_error)?;
        let idx_path = path.with_extension("idx");
        let mut idx = create_owned(&idx_path)?;
        index::write_data_iter_to_stream(
            Default::default(),
            || Ok((resolve, data)),
            &mut self.entries.into_iter().map(Ok),
            Some(1),
            &mut gix::progress::Discard,
            &mut idx,
            &AtomicBool::new(false),
            hash,
            Some(super::MAX_FILE as usize),
            Default::default(),
        )
        .map_err(git_error)?;
        drop(idx);
        index::File::at(idx_path, hash).map_err(git_error)
    }
}

fn resolve(range: data::EntryRange, file: &data::File) -> Option<&[u8]> {
    file.entry_slice(range)
}

#[test]
fn reuse_normalizes_a_padded_git_header_before_indexing() {
    let hash = Kind::Sha1;
    let blob = gix::objs::Data::new(b"abc", gix::objs::Kind::Blob, hash);
    let canonical = Entry::from_data_obj(&blob, 0, gix::zlib::Compression::BEST_SPEED).unwrap();
    // Git accepts a redundant zero byte after the continuation bit.
    let mut data = vec![0xb3, 0x00];
    data.extend_from_slice(canonical.compressed.as_deref().unwrap());
    let raw = gix_pack::find::Entry {
        data,
        version: Default::default(),
    };
    assert_eq!(reuse(Some(raw), hash, &blob).unwrap(), Some(canonical));
}
