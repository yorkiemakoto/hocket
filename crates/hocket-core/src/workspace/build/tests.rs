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
    Key::parse(base, tree, commands, None).filter(|key| key.accepts(repo))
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

fn revision(path: &str, content: u8) -> Files {
    Files::from([(
        path.into(),
        (
            gix::objs::tree::EntryKind::Blob,
            gix::ObjectId::Sha1([content; 20]),
        ),
    )])
}

#[test]
fn only_rust_source_edits_with_the_same_build_inputs_can_borrow_a_slot() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = Cache::default();
    let base = tmp.path().join("one");
    let next = tmp.path().join("two");
    let recipe = |dir: &Path, files: &Files, cmd: &str, tree: &str| {
        cache.key(dir, tree, &[cmd.to_owned()], files).unwrap()
    };
    let src = "member/src/nested/lib.rs";
    let before = revision(src, 1);
    let after = revision(src, 2);
    let first = recipe(&base, &before, "cargo build", "a");
    assert!(first.compatible(&recipe(&base, &after, "cargo build", "b")));
    assert!(!first.compatible(&recipe(&base, &after, "cargo test", "b")));
    assert!(!first.compatible(&recipe(&next, &after, "cargo build", "b")));
    for name in [
        "Cargo.lock",
        "Cargo.toml",
        "member/Cargo.toml",
        "build.rs",
        "src/build.rs",
        ".cargo/config.toml",
        "rust-toolchain.toml",
        "src/data.txt",
        "vendor/bytes/src/lib.rs",
    ] {
        let mut original = before.clone();
        original.extend(revision(name, 1));
        let mut updated = after.clone();
        updated.extend(revision(name, 2));
        let key = recipe(&base, &original, "cargo build", "a");
        assert!(
            !key.compatible(&recipe(&base, &updated, "cargo build", "b")),
            "{name}"
        );
    }
    let mut added = after.clone();
    added.extend(revision("member/src/other.rs", 1));
    assert!(!first.compatible(&recipe(&base, &added, "cargo build", "b")));
    let zig = recipe(&base, &before, "zig build", "a");
    assert!(!zig.compatible(&recipe(&base, &after, "zig build", "b")));

    cache.register(base.clone(), tmp.path());
    cache.register(next.clone(), tmp.path());
    let same = recipe(&base, &before, "cargo build", "a");
    let pending = recipe(&next, &after, "cargo build", "b");
    assert!(same.compatible(&pending));
    assert!(cache.current_origin(&pending));
    let different = tempfile::tempdir().unwrap();
    cache.register(next.clone(), different.path());
    assert!(!cache.current_origin(&pending));
    assert!(!same.compatible(&recipe(&next, &after, "cargo build", "b")));
    cache.retire(&base);
    assert!(!crate::lock(&cache.origins).contains_key(&base));
}

#[test]
fn registry_seeds_exclude_local_and_ambiguous_units_in_both_layouts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = repo(tmp.path(), "source");
    write(&dir);
    let lock = dir.join("Cargo.lock");
    let registry = |name: &str| {
        format!("[[package]]\nname='{name}'\nsource='registry+https://example.org/index'\nchecksum='{}'\n","a".repeat(64))
    };
    fs::write(
        &lock,
        format!(
            "{}{}[[package]]\nname='ambiguous'\n[[package]]\nname='local'\n",
            registry("dep-lib"),
            registry("ambiguous")
        ),
    )
    .unwrap();
    let root = dir.join("target");
    let allowed = [
        "debug/build/dep-lib/0123456789abcdef/out/libdep.rlib",
        "debug/build/dep-lib/0123456789abcdef/fingerprint/lib-dep",
        "debug/build/dep-lib-0123456789abcdef/output",
        "debug/.fingerprint/dep-lib-0123456789abcdef/lib-dep",
        "debug/deps/libdep-0123456789abcdef.rlib",
    ];
    let skipped = [
        "debug/build/local/0123456789abcdef/fingerprint/lib-local",
        "debug/build/ambiguous/0123456789abcdef/out/libambiguous.rlib",
        "debug/deps/libdep-0123456789abcdee.rlib",
        "debug/deps/program-0123456789abcdef",
        "release/deps/libdep-0123456789abcdef.rlib",
        "debug/.fingerprint/local-0123456789abcdee/lib-local",
        "debug/build/dep-lib/not-a-hash/out/binary",
        "debug/build/dep-lib/0123456789abcdef/unknown/binary",
    ];
    for name in allowed.iter().chain(&skipped) {
        let p = root.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "unit").unwrap();
    }
    let read = |limit| {
        inventory(&root, Layout::Cargo, limit, &Default::default())
            .unwrap()
            .unwrap()
            .files
            .into_iter()
            .map(|(p, _)| p)
            .collect::<std::collections::HashSet<_>>()
    };
    let files = read(1000);
    assert!(allowed.iter().all(|n| files.contains(Path::new(n))));
    assert!(skipped.iter().all(|n| !files.contains(Path::new(n))));
    assert_eq!(read(8).len(), 1);
    fs::write(&lock, "[broken").unwrap();
    assert_eq!(read(1000).len(), 1);
    fs::remove_file(&lock).unwrap();
    symlink(dir.join("Cargo.toml"), &lock).unwrap();
    assert_eq!(read(1000).len(), 1);
    fs::remove_dir_all(root.join("debug/incremental")).unwrap();
    assert!(inventory(&root, Layout::Cargo, 1000, &Default::default())
        .unwrap()
        .is_none());
}

#[test]
fn plain_build_can_lend_only_unchanged_self_contained_libraries() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let slot = repo(base, "slot");
    let dir = repo(&slot, "repo");
    let cache = Cache::default();
    let mut pinned = revision("app/src/main.rs", 1);
    fs::create_dir_all(dir.join("leaf/src")).unwrap();
    for (path, content) in [
        ("leaf/Cargo.toml", "[package]\nname='leaf'\n"),
        ("leaf/src/lib.rs", "pub const N:u8=1;"),
    ] {
        fs::write(dir.join(path), content).unwrap();
        let id = gix::objs::compute_hash(
            gix::hash::Kind::Sha1,
            gix::objs::Kind::Blob,
            content.as_bytes(),
        )
        .unwrap();
        pinned.insert(path.into(), (gix::objs::tree::EntryKind::Blob, id));
    }
    let recipe =
        |files: &Files, cmd: &str, tree: &str| cache.key(base, tree, &[cmd.into()], files).unwrap();
    let owner = recipe(&pinned, "cargo build", "before");
    for cmd in ["cargo build --release", "cargo test", "cargo check"] {
        assert!(recipe(&pinned, cmd, "before").members.is_empty());
    }
    let mut script = pinned.clone();
    script.extend(revision("leaf/build.rs", 2));
    assert!(recipe(&script, "cargo build", "script").members.is_empty());
    let lock = format!("[[package]]\nname='leaf'\n[[package]]\nname='dep'\nsource='registry+https://example.org/'\nchecksum='{}'\n", "a".repeat(64));
    fs::write(dir.join("Cargo.lock"), &lock).unwrap();
    write(&dir);
    let target = dir.join("target");
    let unit = "debug/build/leaf/0123456789abcdef";
    let registry = "debug/build/dep/1111111111111111/fingerprint/lib-dep";
    let output = format!("{unit}/out/libleaf-0123456789abcdef.rlib");
    let info = format!("{unit}/fingerprint/lib-leaf.json");
    let depfile = format!(
        "{}/debug/libleaf.rlib: {}/leaf/src/lib.rs\n",
        target.display(),
        dir.display()
    );
    let put = |path: &str, data: &str| {
        let p = target.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    };
    put(&output, "fresh");
    put(&format!("{unit}/out/extra"), "unrelated");
    put(&format!("{unit}/fingerprint/lib-leaf"), "123456789abcdef0");
    put(&info, r#"{"deps":[[0,"dep",false,1]]}"#);
    put(registry, "0100000000000000");
    put("debug/libleaf.d", &depfile);
    let eligible = || {
        !inventory(&target, Layout::Cargo, 4096, &owner.members)
            .unwrap()
            .unwrap()
            .libraries
            .is_empty()
    };
    assert!(eligible());
    put(registry, "0200000000000000");
    assert!(!eligible());
    put(registry, "0100000000000000");
    put(
        "debug/libleaf.d",
        &format!("{} ../sibling/src/lib.rs", depfile.trim()),
    );
    assert!(!eligible());
    put("debug/libleaf.d", &depfile);
    fs::write(dir.join("leaf/src/lib.rs"), "different").unwrap();
    assert!(!eligible());
    fs::write(dir.join("leaf/src/lib.rs"), "pub const N:u8=1;").unwrap();
    fs::write(
        dir.join("Cargo.lock"),
        format!("{lock}[[package]]\nname='leaf'\n"),
    )
    .unwrap();
    assert!(!eligible());
    fs::write(dir.join("Cargo.lock"), lock).unwrap();
    let duplicate = "debug/build/leaf/2222222222222222/fingerprint/lib-leaf";
    put(duplicate, "0000000000000000");
    assert!(!eligible());
    fs::remove_file(target.join(duplicate)).unwrap();
    assert!(eligible());

    cache.remember(&dir, owner, 4096).unwrap();
    fs::remove_dir_all(&target).unwrap();
    pinned.extend(revision("app/src/main.rs", 2));
    let other = recipe(&pinned, "cargo build", "other");
    let ready = cache.prepare(&slot, &other).unwrap();
    assert!(!target.exists());
    assert!(ready.publish(&dir, &other));
    assert_eq!(fs::read(target.join(&output)).unwrap(), b"fresh");
    assert!(!target.join(unit).join("out/extra").exists());
    assert!(!target.join("debug/libleaf.d").exists());
    fs::remove_dir_all(&target).unwrap();
    pinned.extend(revision("leaf/src/lib.rs", 3));
    assert!(cache.restore(&dir, &recipe(&pinned, "cargo build", "edited")));
    assert!(!target.join(unit).exists());
    assert!(target.join(registry).exists());
    assert!(dir.join(PRODUCT).exists());
}

#[cfg(target_os = "macos")]
#[test]
fn large_tree_clone_is_private_and_unexpected_contents_abort_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    if !cow::supported(base, &repo(base, "tasks")).unwrap() {
        return;
    }
    let input = repo(base, "input");
    let owner = key(base, "a", &input);
    write(&input);
    File::options()
        .write(true)
        .open(input.join(PRODUCT))
        .unwrap()
        .set_len(32 << 20)
        .unwrap();
    for i in 1..128 {
        fs::write(
            input.join(PRODUCT).with_file_name(i.to_string()),
            i.to_string(),
        )
        .unwrap();
    }
    let cache = Cache::default();
    cache.remember(&input, owner, 64 << 20).unwrap();
    let tree = crate::lock(&cache.entries)[0]
        .tree
        .as_ref()
        .unwrap()
        .path()
        .to_owned();
    let output = repo(base, "output");
    assert!(cache.restore(&output, &key(base, "a", &output)));
    fs::write(output.join(PRODUCT), "local").unwrap();
    assert_eq!(
        tree.join("debug/incremental/crate/obj")
            .metadata()
            .unwrap()
            .len(),
        32 << 20
    );
    fs::write(tree.join("extra"), "not in inventory").unwrap();
    let damaged = repo(base, "damaged");
    assert!(!cache.restore(&damaged, &key(base, "a", &damaged)));
    assert!(!damaged.join("target").exists());
    assert!(!tree.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn same_size_rewrite_of_a_sealed_template_rechecks_file_contents() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    if !cow::supported(base, &repo(base, "tasks")).unwrap() {
        return;
    }
    let dir = repo(base, "input");
    let owner = key(base, "a", &dir);
    write(&dir);
    let product = dir.join(PRODUCT);
    File::create(product.with_file_name("large"))
        .unwrap()
        .set_len(32 << 20)
        .unwrap();
    for i in 0..126 {
        fs::write(product.with_file_name(i.to_string()), i.to_string()).unwrap();
    }
    let cache = Cache::default();
    cache.remember(&dir, owner, 64 << 20).unwrap();
    let tree = {
        let entries = crate::lock(&cache.entries);
        let entry = &entries[0];
        let path = entry.tree.as_ref().unwrap().path();
        assert!(entry.template.as_ref().unwrap().matches(path, true));
        path.to_owned()
    };
    let output = repo(base, "first");
    assert!(cache.restore(&output, &key(base, "a", &output)));
    let restored = output.join(PRODUCT).metadata().unwrap();
    let original = product.metadata().unwrap();
    assert_eq!(restored.mode(), original.mode());
    assert_eq!(restored.modified().unwrap(), original.modified().unwrap());
    let path = tree.join("debug/incremental/crate/obj");
    let time = path.metadata().unwrap().modified().unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&path, b"tampered").unwrap();
    let f = File::open(&path).unwrap();
    f.set_modified(time).unwrap();
    f.set_permissions(fs::Permissions::from_mode(0o400))
        .unwrap();
    assert!(!crate::lock(&cache.entries)[0]
        .template
        .as_ref()
        .unwrap()
        .matches(&tree, true));
    let next = repo(base, "second");
    assert!(!cache.restore(&next, &key(base, "a", &next)));
    assert!(!next.join("target").exists());
    assert!(!tree.exists());
}
