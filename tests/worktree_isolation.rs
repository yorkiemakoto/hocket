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
        for revision in ["no-such-ref", tree.trim(), "HEAD~1"] {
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
