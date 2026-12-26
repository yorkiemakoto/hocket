mod common;

use common::HarnessBuilder;
use hocket_core::{build_worktree_backend, HocketError, TaskState, WorktreeKind};

async fn assert_isolation(kind: WorktreeKind) {
    if !common::git_available() {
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

#[test]
fn git_backends_require_a_readable_repo_and_a_commit_before_creation() {
    if !common::git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = common::init_repo(dir.path());
    let nested = repo.join("subdir");
    std::fs::create_dir(&nested).unwrap();
    common::git(&repo, &["tag", "-a", "release", "-m", "test"]);
    let commit = common::git(&repo, &["rev-parse", "HEAD"]);
    let tree = common::git(&repo, &["rev-parse", "HEAD^{tree}"]);
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let root = dir.path().join(format!("{kind:?}"));
        let backend = build_worktree_backend(kind, &root).unwrap();
        for revision in ["HEAD", "main", "release", commit.trim()] {
            backend.validate_source(&repo, revision).unwrap();
        }
        for revision in [
            "no-such-ref",
            tree.trim(),
            "HEAD~1",
            "^HEAD",
            "HEAD..HEAD",
            "HEAD@{999}",
        ] {
            assert!(
                matches!(
                    backend.validate_source(&repo, revision),
                    Err(HocketError::InvalidSpec(_))
                ),
                "{kind:?} accepted {revision}"
            );
        }
        for source in [&nested, &dir.path().join("missing"), dir.path()] {
            assert!(
                matches!(
                    backend.validate_source(source, "HEAD"),
                    Err(HocketError::InvalidSpec(_))
                ),
                "{kind:?} accepted {source:?}"
            );
        }
        assert_eq!(root.read_dir().unwrap().count(), 0);
    }
}

#[test]
fn git_backends_accept_only_the_actual_worktree_or_bare_root() {
    if !common::git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = common::init_repo(dir.path());
    common::git(&repo, &["worktree", "add", "--detach", "../linked", "HEAD"]);
    common::git(&repo, &["clone", "--bare", ".", "../bare"]);
    let linked = dir.path().join("linked");
    let bare = dir.path().join("bare");
    let private = common::git(&linked, &["rev-parse", "--absolute-git-dir"]);
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let backend = build_worktree_backend(kind, &dir.path().join(format!("{kind:?}"))).unwrap();
        for valid in [&repo, &linked, &bare] {
            backend.validate_source(valid, "HEAD").unwrap();
        }
        for invalid in [
            repo.join(".git"),
            repo.join(".git/objects"),
            bare.join("refs"),
            private.trim().into(),
        ] {
            let result = backend.validate_source(&invalid, "HEAD");
            assert!(
                matches!(result, Err(HocketError::InvalidSpec(_))),
                "{kind:?} {invalid:?}: {result:?}"
            );
        }
    }
}

#[test]
fn inherited_git_environment_cannot_select_a_different_repo() {
    // Isolate the inherited environment from other tests in this process.
    const SOURCE: &str = "HOCKET_TEST_REQUESTED_REPO";
    let dir = tempfile::tempdir().unwrap();
    if let Some(repo) = std::env::var_os(SOURCE) {
        let repo = std::path::Path::new(&repo);
        for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
            let backend =
                build_worktree_backend(kind, &dir.path().join(format!("{kind:?}"))).unwrap();
            backend.validate_source(repo, "HEAD").unwrap();
            let path = backend.create(repo, "HEAD", "selected").unwrap();
            assert_eq!(
                std::fs::read_to_string(path.join("README.md")).unwrap(),
                "requested"
            );
            backend.remove(&path).unwrap();
        }
        return;
    }
    if !common::git_available() {
        return;
    }
    let repo = common::init_repo(dir.path());
    let other = common::init_repo(&dir.path().join("other"));
    std::fs::write(repo.join("README.md"), "requested").unwrap();
    common::git(&repo, &["commit", "-am", "requested"]);
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "inherited_git_environment_cannot_select_a_different_repo",
        ])
        .env(SOURCE, &repo)
        .env("GIT_DIR", other.join(".git"))
        .env("GIT_WORK_TREE", &other)
        .env("GIT_COMMON_DIR", other.join(".git"))
        .env("GIT_INDEX_FILE", other.join(".git/index"))
        .env("GIT_OBJECT_DIRECTORY", other.join(".git/objects"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
}

#[test]
fn commit_search_checks_out_the_matching_revision() {
    if !common::git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = common::init_repo(dir.path());
    std::fs::write(repo.join("README.md"), "first").unwrap();
    common::git(&repo, &["commit", "-am", "alpha"]);
    std::fs::write(repo.join("README.md"), "latest").unwrap();
    common::git(&repo, &["commit", "-am", "beta"]);
    for kind in [WorktreeKind::Auto, WorktreeKind::GitCli] {
        let backend = build_worktree_backend(kind, &dir.path().join(format!("{kind:?}"))).unwrap();
        backend.validate_source(&repo, ":/alpha").unwrap();
        let checkout = backend.create(&repo, ":/alpha", "search").unwrap();
        assert_eq!(
            std::fs::read_to_string(checkout.join("README.md")).unwrap(),
            "first"
        );
        backend.remove(&checkout).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn unreadable_repo_is_invalid_even_if_git_can_search_the_directory() {
    use std::os::unix::fs::PermissionsExt;
    if !common::git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = common::init_repo(dir.path());
    let backend =
        build_worktree_backend(WorktreeKind::Auto, &dir.path().join("worktrees")).unwrap();
    let original = repo.metadata().unwrap().permissions();
    std::fs::set_permissions(&repo, std::fs::Permissions::from_mode(0o111)).unwrap();
    let unreadable = repo.read_dir().is_err();
    let result = backend.validate_source(&repo, "HEAD");
    std::fs::set_permissions(&repo, original).unwrap();
    // Privileged test runners can still read a mode 0111 directory.
    if unreadable {
        assert!(matches!(result, Err(HocketError::InvalidSpec(_))));
    }
}
