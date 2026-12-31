//! Keep the compiler's incremental work products and the registry portion of
//! Cargo's target directory. Local units must be checked again even if a
//! restored source file happens to be older than a cached fingerprint.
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
fn registry(repo: &Path) -> Option<HashSet<String>> {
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
    for pkg in lock.package {
        let registry = pkg
            .source
            .as_deref()
            .is_some_and(|s| s.starts_with("registry+"))
            && pkg
                .checksum
                .as_ref()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        *names.entry(pkg.name).or_insert(true) &= registry;
    }
    Some(
        names
            .into_iter()
            .filter_map(|(name, yes)| yes.then_some(name))
            .collect(),
    )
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
}

impl Registry {
    pub(super) fn read(repo: &Path, files: &[(PathBuf, fs::Metadata)]) -> Self {
        let Some(packages) = registry(repo) else {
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
        Self { packages, units }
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
                self.packages.contains(dir)
                    && matches!(tail.split('/').nth(1), Some("out" | "run" | "fingerprint"))
            }
            ".fingerprint" | "build" => {
                legacy_unit(dir).is_some_and(|(name, _)| self.packages.contains(name))
            }
            _ => false,
        }
    }
}
