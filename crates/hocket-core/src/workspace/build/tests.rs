use super::*;
use std::os::unix::fs::symlink;

const PRODUCT: &str = "target/debug/incremental/crate/obj";

fn repo(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir(&path).unwrap();
    fs::write(path.join("Cargo.toml"), "").unwrap();
    path
}

fn detect(base: &Path, tree: &str, repo: &Path, commands: &[String]) -> Option<Key> {
    Key::parse(base, tree, commands).filter(|key| key.accepts(repo))
}

fn key(base: &Path, tree: &str, path: &Path) -> Key {
    detect(base, tree, path, &["cargo build".into()]).unwrap()
}

fn write(path: &Path) {
    let file = path.join(PRODUCT);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, b"compiled").unwrap();
    fs::write(path.join("target/debug/app"), b"local binary").unwrap();
}

#[test]
fn cache_never_claims_a_tracked_root_or_a_shell_pipeline() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let path = repo(base, "input");
    for cmd in [
        "cargo clean",
        "cargo build && echo changed",
        "cargo build --target-dir other",
        "./cargo build",
        "zig build",
    ] {
        assert!(detect(base, "a", &path, &[cmd.into()]).is_none());
    }
    assert!(detect(base, "a", &path, &["cargo build".into(), "echo x".into()]).is_none());
    fs::create_dir(path.join("target")).unwrap();
    assert!(detect(base, "a", &path, &["cargo build".into()]).is_none());
    fs::write(path.join("build.zig"), "").unwrap();
    let owner = detect(base, "a", &path, &["zig build".into()]).unwrap();
    fs::create_dir_all(path.join(".zig-cache/tmp")).unwrap();
    fs::write(path.join(".zig-cache/tmp/partial"), "bad").unwrap();
    fs::write(path.join(".zig-cache/state"), "ok").unwrap();
    let cache = Cache::default();
    cache.remember(&path, owner, 64).unwrap();
    let out = repo(base, "out");
    fs::write(out.join("build.zig"), "").unwrap();
    assert!(cache.restore(
        &out,
        &detect(base, "a", &out, &["zig build".into()]).unwrap()
    ));
    assert!(out.join(".zig-cache/state").is_file());
    assert!(!out.join(".zig-cache/tmp").exists());
}

#[test]
fn links_outside_the_build_tree_and_limits_leave_no_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    for name in ["symlink", "hardlink", "quota", "disk"] {
        let path = repo(base, name);
        let key = key(base, "a", &path);
        write(&path);
        let cache = Cache::new((name == "disk").then_some(u64::MAX));
        match name {
            "symlink" => symlink(base, path.join("target/escape")).unwrap(),
            "hardlink" => fs::hard_link(path.join(PRODUCT), path.join("outside")).unwrap(),
            _ => (),
        }
        cache
            .remember(&path, key, if name == "quota" { 7 } else { 100 })
            .unwrap();
        assert!(crate::lock(&cache.entries).is_empty());
        assert!(!base.join(DIRECTORY).exists());
    }
}

#[test]
fn concurrent_forks_get_private_copies_and_a_damaged_entry_is_a_miss() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let path = repo(base, "src");
    let owner = key(base, "a", &path);
    write(&path);
    let cache = Cache::default();
    cache.remember(&path, owner, 64).unwrap();
    let blob = crate::lock(&cache.entries)[0].products[0]
        .blob
        .to_path_buf();
    let read = |name| {
        let out = repo(base, name);
        assert!(cache.restore(&out, &key(base, "a", &out)));
        assert!(!out.join("target/debug/app").exists());
        assert_eq!(fs::read(out.join(PRODUCT)).unwrap(), b"compiled");
        assert_ne!(
            fs::metadata(out.join(PRODUCT)).unwrap().ino(),
            blob.metadata().unwrap().ino()
        );
        fs::write(out.join(PRODUCT), b"mutated").unwrap();
    };
    std::thread::scope(|s| {
        s.spawn(|| read("one"));
        read("two");
    });
    assert_eq!(fs::read(&blob).unwrap(), b"compiled");
    fs::set_permissions(&blob, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&blob, b"damaged!").unwrap();
    let out = repo(base, "three");
    assert!(!cache.restore(&out, &key(base, "a", &out)));
    assert!(!out.join("target").exists());
    assert!(!blob.exists());
}

#[test]
fn identical_payloads_survive_owner_removal_without_cross_revision_hits() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cache = Cache::default();
    let first = repo(root, "base-a");
    let next = repo(root, "base-b");
    for base in [&first, &next] {
        let input = repo(base, "src");
        let owner = key(base, "tree", &input);
        assert!(!cache.restore(&input, &owner));
        write(&input);
        cache.remember(&input, owner, 64).unwrap();
    }
    let identity = |base: &Path| {
        base.join(DIRECTORY)
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .metadata()
            .unwrap()
            .ino()
    };
    assert_eq!(identity(&first), identity(&next));
    cache.retire(&first);
    fs::remove_dir_all(first).unwrap();
    let out = repo(root, "out");
    assert!(!cache.restore(&out, &key(&next, "changed", &out)));
    assert!(cache.restore(&out, &key(&next, "tree", &out)));
    let other = repo(root, "other");
    let new = key(&next, "changed", &other);
    write(&other);
    cache.remember(&other, new, 8).unwrap();
    let last = repo(root, "last");
    assert!(!cache.restore(&last, &key(&next, "tree", &last)));
    assert!(cache.restore(&last, &key(&next, "changed", &last)));
}

#[test]
fn only_one_build_claims_a_name_after_cleanup_and_failure_retires_it() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let slot = repo(base, "slot");
    let path = repo(&slot, "repo");
    let key = || key(base, "same", &path);
    let owner = key();
    let other = key();
    let cache = Cache::default();
    write(&path);
    cache.remember(&path, owner, 64).unwrap();
    assert!(cache.claim(&other).is_none());
    fs::remove_dir_all(&slot).unwrap();
    cache.release(&slot, true);
    std::thread::scope(|s| {
        let worker = s.spawn(|| cache.claim(&other));
        let local = cache.claim(&other);
        assert_eq!(local.xor(worker.join().unwrap()), Some(slot.clone()));
    });
    cache.release(&slot, false);
    assert!(cache.claim(&other).is_none());
    assert!(crate::lock(&cache.entries).is_empty());
}
