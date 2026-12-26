use std::net::TcpListener;
use std::path::Path;
use std::process::Command;

fn assert_rejected(cwd: &Path, trees: &str, outputs: &Path) {
    // An occupied address keeps a regression from starting a long-lived
    // daemon and proves validation happens before the listener is bound.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_hocketd"))
        .current_dir(cwd)
        .arg("--addr")
        .arg(listener.local_addr().unwrap().to_string())
        .args(["--worktrees-root", trees, "--outputs-root"])
        .arg(outputs)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let error = String::from_utf8(result.stderr).unwrap();
    for message in ["--worktrees-root", "--outputs-root", "same directory"] {
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn relative_and_absolute_roots_collide_even_before_creation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("new/tasks");
    assert_rejected(dir.path(), "./new//tasks", &root);
}

#[cfg(unix)]
#[test]
fn symlink_alias_preserves_existing_contents() {
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("tasks");
    fs::create_dir(&root).unwrap();
    let sentinel = root.join("existing.log");
    fs::write(&sentinel, "keep").unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    assert_rejected(dir.path(), "tasks", &alias);
    assert!(alias.is_symlink());
    assert_eq!(fs::read_to_string(sentinel).unwrap(), "keep");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    assert_rejected(dir.path(), "alias/new", &root.join("new"));
}
