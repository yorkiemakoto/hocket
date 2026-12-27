mod common;
#[cfg(unix)]
#[path = "worktree_isolation/reflog.rs"]
mod reflog;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{git, git_available, init_repo, HarnessBuilder};
use hocket_core::{
    build_worktree_backend, FallbackWorktreeBackend, GitCliBackend, GixBackend, HocketError,
    TaskState, WorktreeBackend, WorktreeKind,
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

#[cfg(unix)]
#[test]
fn git_backends_wait_for_sibling_registrations() {
    use std::sync::mpsc;
    use std::time::Duration;

    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let commit = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("README.md"), "newer").unwrap();
    git(&repo, &["commit", "-am", "second"]);
    git(&repo, &["worktree", "add", "--detach", "../linked", "HEAD"]);
    let refs = git(&repo, &["show-ref", "--head"]);
    let linked = repo.parent().unwrap().join("linked");
    let root = dir.path().join("tasks");
    let cli = GitCliBackend::new(&root).unwrap();
    let gix = GixBackend::new(&root).unwrap();
    let sibling = gix.create(&repo, "HEAD", "sibling").unwrap();
    let admin = repo.join(".git/worktrees/sibling");
    fs::write(sibling.join("keep"), "keep").unwrap();

    // Freeze the interval between creating commondir and writing its contents.
    // Git scans sibling registrations even for a detached add or removal.
    let during_write = |operation: &(dyn Fn() -> hocket_core::Result<()> + Sync)| {
        std::thread::scope(|scope| {
            let guard = fs::File::open(repo.join(".git")).unwrap();
            guard.lock().unwrap();
            let link = admin.join("commondir");
            let original = fs::read(&link).unwrap();
            fs::write(&link, b"").unwrap();
            let (tx, rx) = mpsc::channel();
            scope.spawn(move || tx.send(operation()).unwrap());
            let early = rx.recv_timeout(Duration::from_millis(250));
            fs::write(link, original).unwrap();
            drop(guard);
            assert!(
                matches!(early, Err(mpsc::RecvTimeoutError::Timeout)),
                "operation finished during a sibling write: {early:?}"
            );
            rx.recv_timeout(common::WAIT).unwrap().unwrap();
        });
    };

    during_write(&|| cli.create_from_root(&linked, "HEAD~1", "first").map(drop));
    let first = root.join("first").canonicalize().unwrap();
    assert_eq!(git(&first, &["rev-parse", "HEAD"]), commit);
    assert!(git(&first, &["branch", "--show-current"]).trim().is_empty());
    assert_eq!(
        fs::read_to_string(first.join("README.md")).unwrap(),
        "hocket\n"
    );
    assert_eq!(
        fs::read_to_string(sibling.join("README.md")).unwrap(),
        "newer"
    );
    during_write(&|| gix.remove(&first));
    let second = gix.create(&repo, "HEAD", "second").unwrap();
    during_write(&|| cli.remove(&second));
    assert!(sibling.join("keep").is_file());
    assert!(!first.exists() && !second.exists());
    assert_eq!(registrations(&repo).len(), 2);
    gix.remove(&sibling).unwrap();
    assert_eq!(registrations(&repo).len(), 1);
    assert_eq!(git(&repo, &["show-ref", "--head"]), refs);
    assert_eq!(
        fs::read_dir(root.join(".hocket-owners")).unwrap().count(),
        0
    );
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
fn removal_requires_the_created_directory_even_if_git_links_and_tokens_match() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let root = dir.path().join(format!("{kind:?}"));
        let path = build_worktree_backend(kind, &root)
            .unwrap()
            .create(&repo, "HEAD", "task")
            .unwrap();
        let fresh = build_worktree_backend(kind, &root).unwrap();
        let state = root.join(".hocket-owners/task");
        let owner = registrations(&repo)[0].join(".hocket-owner");
        let token = fs::read(&state).unwrap();

        // Reuse just the link in a second directory, leaving both original
        // ownership records and the reverse link intact.
        let original = root.join("original");
        fs::rename(&path, &original).unwrap();
        fs::create_dir(&path).unwrap();
        fs::copy(original.join(".git"), path.join(".git")).unwrap();
        fs::write(path.join("keep"), "keep").unwrap();
        let err = fresh.remove(&path).unwrap_err();
        assert!(matches!(err, HocketError::WorktreeOwnership(_)), "{err}");
        assert_eq!(fs::read_to_string(path.join("keep")).unwrap(), "keep");
        assert!(original.join("README.md").is_file());
        assert_eq!(fs::read(&state).unwrap(), token);
        assert_eq!(fs::read(&owner).unwrap(), token);

        fs::rename(&path, root.join("replacement")).unwrap();
        fs::rename(&original, &path).unwrap();
        // A legacy token on both sides lacks proof of directory identity.
        for marker in [&state, &owner] {
            fs::write(marker, &token[..16]).unwrap();
        }
        assert!(matches!(
            fresh.remove(&path),
            Err(HocketError::WorktreeOwnership(_))
        ));
        assert!(path.join("README.md").exists());
        for marker in [&state, &owner] {
            fs::write(marker, &token).unwrap();
        }
        fresh.remove(&path).unwrap();
        assert!(registrations(&repo).is_empty());
        assert!(root.join("replacement/keep").is_file());
    }
}

#[test]
fn failed_gix_checkout_releases_the_registration_and_task_id() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let root = dir.path().join("tasks");
    let backend = GixBackend::new(&root).unwrap();
    // A valid tree with a filename too long for the checkout filesystem.
    let blob = git(&repo, &["rev-parse", "HEAD:README.md"]);
    git(
        &repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "100644",
            blob.trim(),
            &"z".repeat(5000),
        ],
    );
    let tree = git(&repo, &["write-tree"]);
    let commit = git(&repo, &["commit-tree", tree.trim(), "-m", "long name"]);
    let err = backend.create(&repo, commit.trim(), "task").unwrap_err();
    assert!(err.to_string().contains("gix could not add"), "{err}");
    assert!(registrations(&repo).is_empty());
    assert!(!root.join("task").exists());
    assert!(!root.join(".hocket-owners/task").exists());

    let path = backend.create(&repo, "HEAD", "task").unwrap();
    assert!(path.join("README.md").is_file());
    backend.remove(&path).unwrap();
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
#[tokio::test]
async fn post_checkout_can_wait_for_another_task_in_the_same_repo() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let first = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("README.md"), "second").unwrap();
    git(&repo, &["commit", "-am", "second"]);
    let root = dir.path().join("tasks");
    let other = init_repo(&dir.path().join("other"));
    let cli = GitCliBackend::new(&root).unwrap();
    let gix = GixBackend::new(&root).unwrap();
    install_hook(
        &repo,
        r#"
        test "$(git rev-parse HEAD)" = "$2"
        git diff --cached --quiet HEAD --
        test "$(cat README.md)" = hocket
        echo "$@" >> ../calls
        i=0
        while ! test -f ../ready; do
            i=$((i+1))
            test "$i" -lt 200 || { echo "inner task blocked" >&2; exit 1; }
            sleep 0.02
        done
        "#,
    );
    let source = repo.clone();
    let outer = tokio::task::spawn_blocking(move || cli.create(&source, "HEAD~1", "outer"));
    common::wait_until(
        || root.join("calls").exists() || outer.is_finished(),
        common::WAIT,
        "post-checkout",
    )
    .await;
    for source in [&other, &repo] {
        let inner = gix.create(source, "HEAD", "inner").unwrap();
        gix.remove(&inner).unwrap();
    }
    fs::write(root.join("ready"), "").unwrap();
    let path = outer.await.unwrap().unwrap();
    let id = first.trim();
    assert_eq!(
        fs::read_to_string(root.join("calls")).unwrap(),
        format!("{} {id} 1\n", "0".repeat(id.len()))
    );
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), first);
    assert!(git(&path, &["status", "--porcelain"]).is_empty());
    gix.remove(&path).unwrap();
    assert!(registrations(&repo).is_empty());
    assert!(registrations(&other).is_empty());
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
        install_hook(&repo, &format!("{action}\necho rejected >&2\nexit 1"));
        let err = primary.create(&repo, "HEAD", "task").unwrap_err();
        assert!(err.to_string().contains("rejected"), "{err}");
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

#[test]
fn git_backends_require_a_readable_repo_and_a_commit_before_creation() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let nested = repo.join("subdir");
    fs::create_dir(&nested).unwrap();
    git(&repo, &["tag", "-a", "release", "-m", "test"]);
    let commit = git(&repo, &["rev-parse", "HEAD"]);
    let tree = git(&repo, &["rev-parse", "HEAD^{tree}"]);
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
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    git(&repo, &["worktree", "add", "--detach", "../linked", "HEAD"]);
    git(&repo, &["clone", "--bare", ".", "../bare"]);
    let linked = dir.path().join("linked");
    let bare = dir.path().join("bare");
    let private = git(&linked, &["rev-parse", "--absolute-git-dir"]);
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

#[tokio::test]
async fn provisioning_cannot_switch_to_a_parent_repository_after_validation() {
    if !git_available() {
        return;
    }
    for kind in [WorktreeKind::Gix, WorktreeKind::GitCli, WorktreeKind::Auto] {
        let harness = HarnessBuilder::new().worktree_kind(kind).build();
        let nested = init_repo(&harness.repo);
        let mut spec = harness.spec_keep(&[], 0);
        spec.repo = nested.clone();
        let checked = harness.scheduler.prepare_submission(spec).unwrap();
        fs::rename(nested.join(".git"), harness.dir.path().join("moved")).unwrap();
        let id = checked.enqueue().unwrap();
        let task = harness.wait(&id, TaskState::Failed).await;
        assert!(task.worktree_path.is_none());
        assert!(registrations(&harness.repo).is_empty());
        harness.shutdown().await;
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
                fs::read_to_string(path.join("README.md")).unwrap(),
                "requested"
            );
            backend.remove(&path).unwrap();
        }
        return;
    }
    if !git_available() {
        return;
    }
    let repo = init_repo(dir.path());
    let other = init_repo(&dir.path().join("other"));
    fs::write(repo.join("README.md"), "requested").unwrap();
    git(&repo, &["commit", "-am", "requested"]);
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

#[cfg(unix)]
#[test]
fn git_commands_stay_in_the_checked_repository_when_metadata_disappears() {
    use std::os::unix::fs::PermissionsExt;
    const SOURCE: &str = "HOCKET_NESTED_REPO";
    if let Some(child) = std::env::var_os(SOURCE) {
        let repo = Path::new(&child);
        let parent = repo.parent().unwrap();
        let root = parent.join("tasks");
        for kind in [WorktreeKind::GitCli, WorktreeKind::Auto] {
            let backend = build_worktree_backend(kind, &root).unwrap();
            // Force Auto to fall back to the CLI. The wrapper restores .git
            // immediately before the CLI's first command.
            if kind == WorktreeKind::Auto {
                fs::rename(repo.join(".git"), repo.join("saved")).unwrap();
            }
            let result = backend.create_from_root(repo, "HEAD", "task");
            assert!(repo.join("moved").is_dir(), "{kind:?}: {result:?}");
            assert!(
                result.is_err(),
                "{kind:?} switched to the parent repository"
            );
            assert!(registrations(parent).is_empty());
            assert!(!root.join("task").exists());
            fs::rename(repo.join("moved"), repo.join(".git")).unwrap();
        }
        return;
    }
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let parent = init_repo(dir.path());
    // Both repositories contain the same commit, so pinning just the SHA
    // cannot prevent creation in the wrong repository.
    git(&parent, &["clone", "--quiet", ".", "child"]);
    let wrapper = dir.path().join("git");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -e
cd "$HOCKET_NESTED_REPO"
if test -d saved; then mv saved .git; fi
PATH="$HOCKET_ORIGINAL_PATH" git "$@"
case " $* " in
    *" $HOCKET_MOVE_AFTER "*) mv .git moved ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let paths = std::iter::once(dir.path().to_path_buf()).chain(std::env::split_paths(&path));
    let wrapped_path = std::env::join_paths(paths).unwrap();
    let id = git(&parent, &["rev-parse", "HEAD"]);
    for after in ["--show-toplevel", &format!("{}^{{commit}}", id.trim())] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git_commands_stay_in_the_checked_repository_when_metadata_disappears",
            ])
            .env(SOURCE, parent.join("child"))
            .env("HOCKET_MOVE_AFTER", after)
            .env("HOCKET_ORIGINAL_PATH", &path)
            .env("PATH", &wrapped_path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{after}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn commit_search_checks_out_the_matching_revision() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    fs::write(repo.join("README.md"), "first").unwrap();
    git(&repo, &["commit", "-am", "alpha"]);
    fs::write(repo.join("README.md"), "latest").unwrap();
    git(&repo, &["commit", "-am", "beta"]);
    git(&repo, &["tag", "-a", "release", "-m", "release"]);
    for kind in [WorktreeKind::Gix, WorktreeKind::Auto, WorktreeKind::GitCli] {
        let backend = build_worktree_backend(kind, &dir.path().join(format!("{kind:?}"))).unwrap();
        for rev in [
            ":/alpha",
            "HEAD^{/beta}^",
            "HEAD^{/}^",
            "release^{tag}^{/alph[a]}",
            "HEAD^{/!-beta}",
        ] {
            backend.validate_source(&repo, rev).unwrap();
            let checkout = backend.create_from_root(&repo, rev, "search").unwrap();
            assert_eq!(
                fs::read_to_string(checkout.join("README.md")).unwrap(),
                "first",
                "{kind:?} {rev}"
            );
            backend.remove(&checkout).unwrap();
        }
    }
}

#[test]
fn shallow_boundary_is_not_a_missing_object() {
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    git(&repo, &["commit", "--allow-empty", "-m", "tip"]);
    git(
        &repo,
        &["clone", "--no-local", "--depth=1", ".", "../shallow"],
    );
    let shallow = dir.path().join("shallow");
    for kind in [WorktreeKind::Gix, WorktreeKind::Auto, WorktreeKind::GitCli] {
        let backend = build_worktree_backend(kind, &dir.path().join(format!("{kind:?}"))).unwrap();
        backend.validate_source(&shallow, "HEAD^{/tip}").unwrap();
        for rev in ["HEAD^", "HEAD~1", "HEAD^{/init}", ":/init"] {
            assert!(
                matches!(
                    backend.validate_source(&shallow, rev),
                    Err(HocketError::InvalidSpec(_))
                ),
                "{kind:?} {rev}"
            );
        }
    }
}

fn version_commit(repo: &Path, date: &str, message: &str, version: &str) {
    fs::write(repo.join("version.txt"), format!("{version}\n")).unwrap();
    git(repo, &["add", "version.txt"]);
    let result = std::process::Command::new("git")
        .current_dir(repo)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .args(["commit", "-qm", message])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

async fn assert_search_matches_git(h: &common::Harness, rev: &str) {
    let expected = git(&h.repo, &["rev-parse", "--verify", "--end-of-options", rev]);
    let version = git(
        &h.repo,
        &["show", &format!("{}:version.txt", expected.trim())],
    );
    let mut spec = h.spec_keep(&["cat version.txt"], 0);
    spec.base_ref = rev.into();
    let id = h.submit_spec(spec);
    let task = h.wait(&id, TaskState::Completed).await;
    let checkout = task.worktree_path.unwrap();
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), expected, "{rev}");
    let stdout = fs::read_to_string(task.output_dir.unwrap().join("stdout.log")).unwrap();
    assert!(
        stdout.lines().any(|line| line == version.trim()),
        "{rev}: {stdout}"
    );
}

#[tokio::test]
async fn message_patterns_match_the_whole_commit_message() {
    if !git_available() {
        return;
    }
    for kind in [WorktreeKind::Auto, WorktreeKind::Gix, WorktreeKind::GitCli] {
        let h = HarnessBuilder::new().worktree_kind(kind).build();
        version_commit(&h.repo, "1700000000 +0000", "fix older bug 12", "old");
        version_commit(
            &h.repo,
            "1700000100 +0000",
            "fix latest change\n\nbug 34",
            "new",
        );
        for rev in [":/fix.*bug", "HEAD^{/fix.*bug}", ":/bug [[:digit:]]+"] {
            assert_search_matches_git(&h, rev).await;
        }
        h.shutdown().await;
    }
}

#[tokio::test]
async fn message_search_ties_match_git_for_loose_and_packed_refs() {
    if !git_available() {
        return;
    }
    for kind in [WorktreeKind::Auto, WorktreeKind::Gix, WorktreeKind::GitCli] {
        let h = HarnessBuilder::new().worktree_kind(kind).build();
        for branch in ["red", "green"] {
            git(&h.repo, &["checkout", "-qb", branch, "main"]);
            version_commit(
                &h.repo,
                "1700000100 +0000",
                &format!("pick {branch}"),
                branch,
            );
        }
        git(&h.repo, &["checkout", "-q", "main"]);
        assert_search_matches_git(&h, ":/pick").await;
        git(&h.repo, &["pack-refs", "--all", "--prune"]);
        assert_search_matches_git(&h, ":/pick").await;
        git(&h.repo, &["checkout", "-q", "green"]);
        assert_search_matches_git(&h, ":/pick").await;
        h.shutdown().await;
    }
}

#[cfg(unix)]
#[test]
fn unreadable_repo_is_invalid_even_if_git_can_search_the_directory() {
    use std::os::unix::fs::PermissionsExt;
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = init_repo(dir.path());
    let backend =
        build_worktree_backend(WorktreeKind::Auto, &dir.path().join("worktrees")).unwrap();
    let original = repo.metadata().unwrap().permissions();
    fs::set_permissions(&repo, fs::Permissions::from_mode(0o111)).unwrap();
    let unreadable = repo.read_dir().is_err();
    let result = backend.validate_source(&repo, "HEAD");
    fs::set_permissions(&repo, original).unwrap();
    // Privileged test runners can still read a mode 0111 directory.
    if unreadable {
        assert!(matches!(result, Err(HocketError::InvalidSpec(_))));
    }
}
