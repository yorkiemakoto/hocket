mod common;

use common::HarnessBuilder;
use hocket_core::{TaskState, WorktreeKind};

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
