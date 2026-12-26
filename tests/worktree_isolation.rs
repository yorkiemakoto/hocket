mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{git, git_available, init_repo, HarnessBuilder};
use hocket_core::{
    build_worktree_backend, FallbackWorktreeBackend, GitCliBackend, GixBackend, TaskState,
    WorktreeBackend, WorktreeKind,
};

async fn assert_isolation(kind: WorktreeKind) {
    if !git_available() {
        eprintln!("SKIPPED: git is not available");
        return;
    }

    let harness = HarnessBuilder::new().worktree_kind(kind).build();
    let first = harness.submit_spec(harness.spec_keep(&["echo from-a > only-a.txt"], 0));
    let second = harness.submit_spec(harness.spec_keep(&["echo from-b > only-b.txt"], 0));

    let first_task = harness.wait(&first, TaskState::Completed).await;
    let second_task = harness.wait(&second, TaskState::Completed).await;
    let first_worktree = first_task.worktree_path.expect("worktree path");
    let second_worktree = second_task.worktree_path.expect("worktree path");

    assert_ne!(first_worktree, second_worktree);
    assert!(first_worktree.join("README.md").exists());
    assert!(second_worktree.join("README.md").exists());

    assert!(first_worktree.join("only-a.txt").exists());
    assert!(
        !first_worktree.join("only-b.txt").exists(),
        "task b file must not be visible in task a worktree"
    );
    assert!(second_worktree.join("only-b.txt").exists());
    assert!(
        !second_worktree.join("only-a.txt").exists(),
        "task a file must not be visible in task b worktree"
    );

    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn worktree_isolation_with_gix() {
    assert_isolation(WorktreeKind::Gix).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn worktree_isolation_with_git_cli() {
    assert_isolation(WorktreeKind::GitCli).await;
}

// Inspect the private directories too, including incomplete registrations
// that would be omitted from a normal worktree listing.
fn registrations(repo: &Path) -> Vec<PathBuf> {
    match fs::read_dir(repo.join(".git/worktrees")) {
        Ok(entries) => entries.map(|e| e.unwrap().path()).collect(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => panic!("cannot inspect registrations: {err}"),
    }
}

#[test]
fn concurrent_gix_creates_share_a_repository() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let root = dir.path().join("worktrees");
    let start = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for i in 0..8 {
            let (repo, root, start) = (&repo, &root, &start);
            scope.spawn(move || {
                let backend = GixBackend::new(root).unwrap();
                start.wait();
                let path = backend.create(repo, "HEAD", &format!("task-{i}")).unwrap();
                assert!(path.join("README.md").exists());
            });
        }
    });
    assert_eq!(registrations(&repo).len(), 8);
}

#[test]
fn fresh_backends_can_remove_worktrees_under_the_same_root() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = init_repo(dir.path());
    let root = dir.path().join("worktrees");
    for kind in [WorktreeKind::GitCli, WorktreeKind::Gix, WorktreeKind::Auto] {
        let worktree = build_worktree_backend(kind, &root)
            .unwrap()
            .create(&repo, "main", "derive")
            .unwrap();
        let fresh = build_worktree_backend(kind, &root).unwrap();
        let other = build_worktree_backend(kind, &dir.path().join("other")).unwrap();
        assert!(other.remove(&worktree).is_err());
        assert!(worktree.join("README.md").exists());
        fresh.remove(&worktree).expect("derive and remove");
        assert!(!worktree.exists());
        assert!(
            registrations(&repo).is_empty(),
            "{kind:?} left a registration"
        );
    }
}

#[test]
fn gix_removes_both_sides_of_a_relative_worktree_link() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    git(&repo, &["config", "worktree.useRelativePaths", "true"]);
    let root = dir.path().join("worktrees");
    let path = GixBackend::new(&root)
        .unwrap()
        .create(&repo, "HEAD", "relative")
        .unwrap();
    let link = fs::read_to_string(path.join(".git")).unwrap();
    assert!(link.starts_with("gitdir: .."));
    GixBackend::new(&root).unwrap().remove(&path).unwrap();
    assert!(!path.exists());
    assert!(registrations(&repo).is_empty());
}

#[test]
fn fallback_preserves_existing_directories_and_locks() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let root = dir.path().join("worktrees");
    let backend = build_worktree_backend(WorktreeKind::Auto, &root).unwrap();
    assert!(backend.create(&repo, "HEAD", "../outside").is_err());
    assert!(!dir.path().join("outside").exists());
    let path = backend.create(&repo, "HEAD", "task").unwrap();
    fs::write(path.join("keep"), "keep").unwrap();
    assert!(backend.create(&repo, "HEAD", "task").is_err());
    assert!(path.join("keep").exists());

    git(&repo, &["worktree", "lock", path.to_str().unwrap()]);
    assert!(backend.remove(&path).is_err());
    assert!(path.join("keep").exists());
    fs::remove_file(path.join(".git")).unwrap();
    assert!(backend.remove(&path).is_err());
    assert!(path.join("keep").exists());
    fs::remove_dir_all(&path).unwrap();
    assert!(backend.remove(&path).is_err());
    assert!(backend.create(&repo, "HEAD", "task").is_err());
    assert!(!path.exists());
    let entries = registrations(&repo);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].join("locked").is_file());
}

#[test]
fn removal_refuses_a_replacement_checkout_after_restart() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let root = dir.path().join(format!("{kind:?}"));
        let backend = build_worktree_backend(kind, &root).unwrap();
        let path = backend.create(&repo, "HEAD", "task").unwrap();
        let name = path.to_str().unwrap();
        git(
            &repo,
            &[
                "worktree",
                "move",
                name,
                root.join("moved").to_str().unwrap(),
            ],
        );
        git(&repo, &["worktree", "add", "--detach", name, "HEAD"]);
        fs::write(path.join("keep"), "keep").unwrap();
        assert!(backend.remove(&path).is_err());
        assert!(build_worktree_backend(kind, &root)
            .unwrap()
            .remove(&path)
            .is_err());
        assert!(path.join("keep").exists());
    }
}

#[test]
fn failed_add_keeps_unrelated_registrations() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let external = dir.path().join("external");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "--detach",
            external.to_str().unwrap(),
            "HEAD",
        ],
    );
    fs::rename(&external, dir.path().join("offline")).unwrap();
    let backend = build_worktree_backend(WorktreeKind::Auto, &dir.path().join("tasks")).unwrap();
    assert!(backend.create(&repo, "bad-ref", "task").is_err());
    assert_eq!(registrations(&repo).len(), 1);
}

#[test]
fn auto_retries_with_git_from_a_repo_subdirectory() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path()).join("subdirectory");
    fs::create_dir(&repo).unwrap();
    let root = dir.path().join("tasks");
    assert!(GixBackend::new(&root)
        .unwrap()
        .create(&repo, "HEAD", "task")
        .is_err());
    let backend = build_worktree_backend(WorktreeKind::Auto, &root).unwrap();
    let path = backend.create(&repo, "HEAD", "task").unwrap();
    assert!(path.join("README.md").is_file());
    backend.remove(&path).unwrap();
}

#[test]
fn stale_registration_does_not_block_recreation() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let root = dir.path().join("worktrees");
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli] {
        let backend = build_worktree_backend(kind, &root).unwrap();
        let path = backend.create(&repo, "HEAD", "stale").unwrap();
        fs::remove_dir_all(&path).unwrap();
        let fresh = build_worktree_backend(kind, &root).unwrap();
        let recreated = fresh.create(&repo, "HEAD", "stale").expect("recreate");
        assert!(recreated.join("README.md").exists());
        assert_eq!(registrations(&repo).len(), 1);
        fresh.remove(&recreated).unwrap();
    }
}

#[cfg(unix)]
fn install_hook(repo: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    git(
        repo,
        &[
            "config",
            "core.hooksPath",
            repo.join(".git/hooks").to_str().unwrap(),
        ],
    );
    let hook = repo.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, format!("#!/bin/sh\nset -e\n{script}\n")).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn successful_hook_cannot_claim_a_replacement_checkout() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    git(
        &repo,
        &["worktree", "add", "--detach", "../replacement", "HEAD"],
    );
    fs::write(dir.path().join("replacement/keep"), "keep").unwrap();
    let root = dir.path().join("worktrees");
    let backend = GitCliBackend::new(&root).unwrap();
    // Both checkouts have valid links. Swap them before Git reports success.
    install_hook(
        &repo,
        r#"
        unset GIT_DIR GIT_COMMON_DIR GIT_WORK_TREE GIT_INDEX_FILE
        cd ../../repo
        git worktree move ../worktrees/task ../moved
        git worktree move ../replacement ../worktrees/task
        touch ../hook-ok
    "#,
    );
    let result = backend.create(&repo, "HEAD", "task");
    assert!(dir.path().join("hook-ok").exists(), "{result:?}");
    assert!(result.is_err(), "the replacement must not be claimed");
    let replacement = root.join("task").canonicalize().unwrap();
    assert!(backend.remove(&replacement).is_err());
    assert!(replacement.join("keep").exists());
    assert!(dir.path().join("moved/README.md").is_file());
    let entries = registrations(&repo);
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|p| !p.join(".hocket-owner").exists()));
}

#[cfg(unix)]
#[test]
fn failed_checkout_rolls_back_before_fallback() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let root = dir.path().join("worktrees");
    // Git returns the hook's failure after registering and populating the checkout.
    let primary = Arc::new(GitCliBackend::new(&root).unwrap());
    for action in [":", "rm -f .git", ": > .git"] {
        install_hook(&repo, &format!("{action}\nexit 1"));
        assert!(primary.create(&repo, "HEAD", "task").is_err());
        assert!(
            !root.join("task").exists(),
            "hook left a directory after {action}"
        );
        assert!(
            registrations(&repo).is_empty(),
            "hook left a registration after {action}"
        );
    }

    let backend = FallbackWorktreeBackend::new(primary, Arc::new(GixBackend::new(&root).unwrap()));
    let path = backend.create(&repo, "HEAD", "task").expect("fallback");
    assert!(path.join("README.md").exists());
    backend.remove(&path).unwrap();
}
