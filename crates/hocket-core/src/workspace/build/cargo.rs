//! Cargo keeps responsibility for checking freshness. Only lend a local
//! library if its immutable inputs also match independently of mtimes.
use super::{regular, Hash};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

// Only the contents of existing ordinary Rust sources may vary. In
// particular a new module, build script, config or lockfile changes this
// digest. Key the immutable input tree, never the task's writable files.
pub(super) fn inputs(files: &super::super::objects::Files) -> Hash {
    use gix::objs::tree::EntryKind;
    let mut h = Sha256::new();
    for (name, (kind, id)) in files {
        let path = Path::new(name);
        h.update((name.len() as u64).to_le_bytes());
        h.update(name.as_bytes());
        h.update((*kind as u16).to_le_bytes());
        let editable = *kind == EntryKind::Blob
            && name.ends_with(".rs")
            && path.file_name().is_some_and(|s| s != "build.rs")
            && path.iter().any(|s| s == "src")
            && !path.iter().any(|s| s == ".cargo" || s == "vendor");
        if editable {
            h.update([0]);
        } else {
            h.update([id.as_bytes().len() as u8]);
            h.update(id.as_bytes());
        }
    }
    h.finalize().into()
}

#[derive(Deserialize)]
struct Lock {
    package: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    source: Option<String>,
    checksum: Option<String>,
}

// Never grant a name to a mixture of registry and local/path/git packages.
// A missing or unfamiliar lock format still allows the rustc-only cache.
fn packages(repo: &Path) -> Option<(HashSet<String>, HashSet<String>)> {
    const LIMIT: u64 = 4 << 20;
    let file = regular(&repo.join("Cargo.lock")).ok()?;
    let meta = file.metadata().ok()?;
    if meta.len() > LIMIT || std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return None;
    }
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 != meta.len() {
        return None;
    }
    let lock: Lock = toml::from_str(&text).ok()?;
    let mut names = HashMap::new();
    let mut local = HashSet::new();
    for pkg in lock.package {
        let registry = pkg
            .source
            .as_deref()
            .is_some_and(|s| s.starts_with("registry+"))
            && pkg
                .checksum
                .as_ref()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        if pkg.source.is_none() && !names.contains_key(&pkg.name) {
            local.insert(pkg.name.clone());
        } else {
            local.remove(&pkg.name);
        }
        *names.entry(pkg.name).or_insert(true) &= registry;
    }
    Some((
        names
            .into_iter()
            .filter_map(|(name, yes)| yes.then_some(name))
            .collect(),
        local,
    ))
}

fn unit_id(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn legacy_unit(s: &str) -> Option<(&str, &str)> {
    let (name, id) = s.rsplit_once('-')?;
    unit_id(id).then_some((name, id))
}

fn profile(path: &Path) -> Option<(&str, &str, &str)> {
    let (profile, rest) = path.to_str()?.split_once('/')?;
    if !matches!(profile, "debug" | "release") {
        return None;
    }
    let (kind, rest) = rest.split_once('/')?;
    Some((profile, kind, rest))
}

#[derive(Default)]
pub(super) struct Registry {
    packages: HashSet<String>,
    // Legacy deps filenames carry a target name, not a package name. Join
    // their disambiguator to the package's fingerprint in the same profile.
    units: HashSet<(String, String)>,
    pub(super) libraries: HashSet<PathBuf>,
}

impl Registry {
    pub(super) fn read(repo: &Path, files: &[(PathBuf, fs::Metadata)], members: &Members) -> Self {
        let Some((packages, local)) = packages(repo) else {
            return Self::default();
        };
        let mut units = HashSet::new();
        for (file, _) in files {
            if let Some((profile, ".fingerprint", rest)) = profile(file) {
                if let Some((name, id)) = rest.split_once('/').and_then(|(dir, _)| legacy_unit(dir))
                {
                    if packages.contains(name) {
                        units.insert((profile.to_owned(), id.to_owned()));
                    }
                }
            }
        }
        let libraries = if members.is_empty() {
            HashSet::new()
        } else {
            libraries(&repo.join("target"), files, &packages, &local, members)
        };
        Self {
            packages,
            units,
            libraries,
        }
    }

    pub(super) fn accepts(&self, file: &Path) -> bool {
        let Some((profile, kind, rest)) = profile(file) else {
            return false;
        };
        if kind == "deps" {
            if rest.contains('/') {
                return false;
            }
            let Some((stem, ext)) = rest.split_once('.') else {
                return false;
            };
            return matches!(ext, "rlib" | "rmeta" | "so" | "dylib" | "d")
                && legacy_unit(stem).is_some_and(|(_, id)| {
                    self.units.contains(&(profile.to_owned(), id.to_owned()))
                });
        }
        let Some((dir, tail)) = rest.split_once('/') else {
            return false;
        };
        match kind {
            // Current Cargo puts unit metadata and intermediate outputs in
            // build/<package>/<hash>/. Never restore a top-level binary.
            "build" if tail.split_once('/').is_some_and(|(id, _)| unit_id(id)) => {
                if self.packages.contains(dir) {
                    return matches!(tail.split('/').nth(1), Some("out" | "run" | "fingerprint"));
                }
                let Some(root) = library_root(file) else {
                    return false;
                };
                self.libraries.contains(root) && library_file(dir, tail)
            }
            ".fingerprint" | "build" => {
                legacy_unit(dir).is_some_and(|(name, _)| self.packages.contains(name))
            }
            _ => false,
        }
    }
}

fn library_file(name: &str, tail: &str) -> bool {
    let Some((unit, path)) = tail.split_once('/') else {
        return false;
    };
    let Some((kind, file)) = path.split_once('/') else {
        return false;
    };
    let lib = name.replace('-', "_");
    match kind {
        "fingerprint" => {
            file == "invoked.timestamp"
                || file == format!("lib-{lib}")
                || file == format!("dep-lib-{lib}")
                || file == format!("output-lib-{lib}")
                || file == format!("lib-{lib}.json")
        }
        "out" => {
            file == format!("{lib}-{unit}.d")
                || file
                    .strip_prefix(&format!("lib{lib}-{unit}."))
                    .is_some_and(|ext| matches!(ext, "rlib" | "rmeta" | "dylib" | "so"))
        }
        _ => false,
    }
}

// Keep the pinned blob IDs. A checkout can restore old mtimes, including
// after a revert. The family key already covers non-editable inputs.
type Sources = HashMap<String, gix::ObjectId>;
pub(super) type Members = HashMap<String, Sources>;

pub(super) fn members(files: &super::super::objects::Files) -> Members {
    let mut members = Members::new();
    for (path, (kind, id)) in files {
        let Some((name, rel)) = path.split_once('/') else {
            continue;
        };
        if *kind != gix::objs::tree::EntryKind::Blob
            || !(rel == "Cargo.toml" || rel.starts_with("src/") && rel.ends_with(".rs"))
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            continue;
        }
        members
            .entry(name.to_owned())
            .or_default()
            .insert(rel.to_owned(), *id);
    }
    members.retain(|name, files_for_member| {
        files_for_member.contains_key("Cargo.toml")
            && files_for_member.contains_key("src/lib.rs")
            && !files.contains_key(&format!("{name}/build.rs"))
    });
    members
}

// Depfiles are produced by a command. Only open pinned names and check
// that the inputs still match the revision after the build.
fn sources_match(dir: &Path, inputs: &str, sources: &Sources, budget: &mut u64) -> Option<()> {
    if !dir.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let mut lib = false;
    if *budget == 0 {
        return None;
    }
    for file in inputs
        .split(' ')
        .map(Path::new)
        .chain([dir.join("Cargo.toml").as_path()])
    {
        let rel = file.strip_prefix(dir).ok()?;
        let id = sources.get(rel.to_str()?)?;
        lib |= rel == Path::new("src/lib.rs");
        for parent in rel
            .ancestors()
            .skip(1)
            .take_while(|p| !p.as_os_str().is_empty())
        {
            if !dir.join(parent).symlink_metadata().ok()?.is_dir() {
                return None;
            }
        }
        let mut data = Vec::new();
        regular(&dir.join(rel))
            .ok()?
            .take(*budget + 1)
            .read_to_end(&mut data)
            .ok()?;
        if data.len() as u64 > *budget {
            *budget = 0;
            return None;
        }
        *budget -= data.len() as u64;
        if gix::objs::compute_hash(id.kind(), gix::objs::Kind::Blob, &data).ok()? != *id {
            return None;
        }
    }
    lib.then_some(())
}

pub(super) fn member(path: &Path) -> Option<&str> {
    let (_, "build", rest) = profile(path)? else {
        return None;
    };
    rest.split('/').next()
}

fn library_root(file: &Path) -> Option<&Path> {
    let root = file.parent()?.parent()?;
    (root.components().count() == 4 && unit_id(root.file_name()?.to_str()?)).then_some(root)
}

fn text(path: &Path, limit: u64) -> Option<String> {
    let mut s = String::new();
    regular(path)
        .ok()?
        .take(limit + 1)
        .read_to_string(&mut s)
        .ok()?;
    (s.len() as u64 <= limit).then_some(s)
}

#[derive(Deserialize)]
struct Fingerprint {
    deps: Vec<(u64, String, bool, u64)>,
}

// Limit this optimization to Cargo's per-unit layout. Require both a
// self-contained depfile and independently recognized registry inputs.
// Unsupported paths, build scripts and dependencies on local units miss.
fn libraries(
    root: &Path,
    files: &[(PathBuf, fs::Metadata)],
    registry: &HashSet<String>,
    local: &HashSet<String>,
    members: &Members,
) -> HashSet<PathBuf> {
    let mut known = HashSet::new();
    let mut candidates = std::collections::BTreeMap::new();
    for (path, _) in files {
        let Some(dir) = library_root(path) else {
            continue;
        };
        let Some((profile, "build", rest)) = profile(dir) else {
            continue;
        };
        let Some((name, _)) = rest.split_once('/') else {
            continue;
        };
        if !path.parent().is_some_and(|p| p.ends_with("fingerprint")) {
            continue;
        }
        let Some(lib) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("lib-"))
        else {
            continue;
        };
        if lib.is_empty() || lib.contains('.') {
            continue;
        }
        if registry.contains(name) {
            if let Some(hex) = text(&root.join(path), 16).filter(|s| unit_id(s)) {
                if let Ok(value) = u64::from_str_radix(&hex, 16) {
                    // Cargo stores the u64 in little-endian hex on disk.
                    known.insert((profile, lib, value.swap_bytes()));
                }
            }
        } else if local.contains(name)
            && members.contains_key(name)
            && name.replace('-', "_") == lib
        {
            // One top-level depfile cannot identify multiple units.
            candidates
                .entry((profile, name))
                .and_modify(|e| *e = None)
                .or_insert(Some((dir, path, lib)));
        }
    }
    let mut selected = HashSet::new();
    let mut budget = 16 << 20;
    if candidates.len() > 128 {
        return selected;
    }
    for ((profile, name), candidate) in candidates {
        let Some((dir, path, lib)) = candidate else {
            continue;
        };
        let Some(json) = text(&root.join(path).with_extension("json"), 65536) else {
            continue;
        };
        let Ok(unit) = serde_json::from_str::<Fingerprint>(&json) else {
            continue;
        };
        if !unit
            .deps
            .iter()
            .all(|(_, dep, _, id)| known.contains(&(profile, dep.as_str(), *id)))
        {
            continue;
        }
        // Cargo's top-level depfile includes transitive workspace sources.
        // Its producer must be the library and all paths must stay in src.
        let base = root.join(profile).join(format!("lib{lib}"));
        let Some(deps) = text(&base.with_extension("d"), 65536) else {
            continue;
        };
        let Some((output, inputs)) = deps.trim_end().split_once(": ") else {
            continue;
        };
        let member = root.parent().unwrap().join(name);
        if ["rlib", "dylib", "so"]
            .iter()
            .any(|ext| base.with_extension(ext) == Path::new(output))
            && sources_match(&member, inputs, &members[name], &mut budget).is_some()
        {
            selected.insert(dir.to_owned());
        }
    }
    selected
}
