use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn demo(root: &Path, args: &[&str]) -> Output {
    let tmp = tempfile::Builder::new()
        .prefix("scratch with spaces ")
        .tempdir()
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hocket"))
        .current_dir(root)
        .env("TMPDIR", tmp.path())
        .env("GIT_DIR", "does-not-exist")
        .args(["--token-file", "missing", "--server", "invalid", "demo"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        fs::read_dir(tmp.path()).unwrap().next().is_none(),
        "{out:?}"
    );
    out
}

#[test]
fn offline_demo_measures_both_sides_outside_a_repository() {
    let root = tempfile::tempdir().unwrap();
    let out = demo(root.path(), &[]);
    assert!(out.status.success(), "{out:?}");
    let report = String::from_utf8(out.stdout).unwrap();
    assert!(report.contains("generated Git fixture"));
    for name in ["Git worktrees", "Hocket workspaces"] {
        let line = report.lines().find(|line| line.contains(name)).unwrap();
        let number = line
            .trim()
            .strip_prefix(name)
            .unwrap()
            .trim()
            .strip_suffix(" KiB")
            .unwrap();
        assert!(number.parse::<u64>().unwrap() > 0);
    }
    assert!(report.contains("All demo files removed"));
    assert!(fs::read_dir(root.path()).unwrap().next().is_none());
}

#[test]
fn local_head_preserves_dirty_files_index_and_registrations() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("local repo");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q"]);
    fs::write(root.join("tracked"), "base").unwrap();
    git(&root, &["add", "tracked"]);
    git(&root, &["commit", "-qm", "base"]);
    let head = git(&root, &["rev-parse", "HEAD"]);
    fs::write(root.join("tracked"), "staged").unwrap();
    git(&root, &["add", "tracked"]);
    fs::write(root.join("tracked"), "unstaged").unwrap();
    fs::write(root.join(".hocket-demo-trial"), "untracked").unwrap();
    let trees = git(&root, &["worktree", "list", "--porcelain"]);
    let index = fs::read(root.join(".git/index")).unwrap();

    let out = demo(temp.path(), &["--repo", "local repo", "--copies", "2"]);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains(&head[..12]));
    assert_eq!(git(&root, &["worktree", "list", "--porcelain"]), trees);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read_to_string(root.join("tracked")).unwrap(),
        "unstaged"
    );
    assert_eq!(
        fs::read_to_string(root.join(".hocket-demo-trial")).unwrap(),
        "untracked"
    );
    assert!(!root.join(".git/worktrees").exists());

    git(&root, &["add", ".hocket-demo-trial"]);
    git(&root, &["commit", "-qm", "reserved file"]);
    let out = demo(&root, &["--repo", "."]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains(".hocket-demo-trial"));
}

#[test]
fn rejects_invalid_repositories_and_unbounded_counts() {
    let root = tempfile::tempdir().unwrap();
    for args in [["--repo", "."], ["--copies", "0"], ["--copies", "33"]] {
        let out = demo(root.path(), &args);
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stdout).contains("KiB"));
    }
}
