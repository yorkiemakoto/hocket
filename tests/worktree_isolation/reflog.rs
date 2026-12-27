use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Barrier;

use super::{
    build_worktree_backend, git, git_available, init_repo, registrations, HarnessBuilder,
    TaskState, WorktreeKind,
};

// Isolate Git and gix from the developer's identity without mutating the test runner.
#[tokio::test]
async fn linked_head_identity() {
    const CHILD: &str = "HOCKET_REFLOG_TEST";
    if let Some(home) = std::env::var_os(CHILD) {
        let home = Path::new(&home);
        let repo = init_repo(home);
        let root = home.join("tasks");
        let trace = home.join("trace");
        configured(&repo, &root, &trace);
        git(&repo, &["config", "--unset", "user.name"]);
        git(&repo, &["config", "--unset", "user.email"]);
        anonymous(&repo, &root, &trace);
        boolean_settings(&repo, &trace).await;
        included_settings(&repo, &root, &trace);
        explicit_settings(&repo, &root, &trace);
        appearing_include(home, &trace);
        return;
    }
    if !git_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "reflog::linked_head_identity", "--nocapture"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TRACE2_EVENT", home.join("trace"))
        .env(CHILD, &home)
        .output()
        .unwrap();
    assert!(
        output.status.success() && home.join("trace").is_file(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!home.join(".gitconfig").exists());
    assert!(!home.join("xdg/git/config").exists());
}

// Count real Git invocations. Include an explicit CLI control so broken
// instrumentation cannot make the zero-fallback assertion pass.
fn cli_adds(trace: &Path) -> usize {
    fs::read_to_string(trace)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|event| {
            event["event"] == "start"
                && event["argv"]
                    .as_array()
                    .unwrap()
                    .windows(2)
                    .any(|args| args[0] == "worktree" && args[1] == "add")
        })
        .count()
}

fn configured(repo: &Path, root: &Path, trace: &Path) {
    for kind in [WorktreeKind::Auto, WorktreeKind::GitCli] {
        let backend = build_worktree_backend(kind, root).unwrap();
        fs::write(trace, "").unwrap();
        let path = backend
            .create_from_root(repo, "HEAD", "configured")
            .unwrap();
        assert_eq!(cli_adds(trace), usize::from(kind == WorktreeKind::GitCli));
        assert_eq!(identity(&path), "Hocket Test <hocket@example.com>");
        backend.remove(&path).unwrap();
    }
}

fn identity(path: &Path) -> String {
    git(path, &["reflog", "-1", "--format=%gn <%ge>", "HEAD"])
        .trim()
        .to_owned()
}

fn appearing_include(home: &Path, trace: &Path) {
    // Git creates this directory during registration. It isn't safe to
    // treat a missing include as permanently absent.
    for kind in [WorktreeKind::Auto, WorktreeKind::Gix] {
        let dir = tempfile::tempdir_in(home).unwrap();
        let repo = init_repo(dir.path());
        let root = dir.path().join("tasks");
        let backend = build_worktree_backend(kind, &root).unwrap();
        git(&repo, &["config", "include.path", "worktrees"]);
        assert!(!repo.join(".git/worktrees").exists());
        fs::write(trace, "").unwrap();
        assert!(backend.create(&repo, "HEAD", "probe").is_err());
        assert_eq!(cli_adds(trace), usize::from(kind == WorktreeKind::Auto));
        assert!(!root.join("probe").exists());
        assert!(!root.join(".hocket-owners/probe").exists());
        assert!(registrations(&repo).is_empty());
    }
}

fn anonymous(repo: &Path, root: &Path, trace: &Path) {
    let gix = build_worktree_backend(WorktreeKind::Gix, root).unwrap();
    let auto = build_worktree_backend(WorktreeKind::Auto, root).unwrap();
    git(repo, &["config", "user.useConfigOnly", "true"]);
    let config = fs::read(repo.join(".git/config")).unwrap();
    let original = git(repo, &["worktree", "list", "--porcelain"]);
    let refs = git(repo, &["show-ref", "--head"]);
    let branch = git(repo, &["symbolic-ref", "HEAD"]);
    let log = fs::read(repo.join(".git/logs/HEAD")).unwrap();
    let head = git(repo, &["rev-parse", "HEAD"]);
    let head = head.trim();

    fs::write(trace, "").unwrap();
    let start = Barrier::new(4);
    std::thread::scope(|scope| {
        for i in 0..4 {
            let (start, auto) = (&start, &auto);
            scope.spawn(move || {
                start.wait();
                auto.validate_source(repo, "HEAD").unwrap();
                auto.create_from_root(repo, "HEAD", &format!("task-{i}"))
                    .unwrap();
            });
        }
    });
    assert_eq!(cli_adds(trace), 0);
    assert_eq!(registrations(repo).len(), 4);
    let list = git(repo, &["worktree", "list", "--porcelain", "-z"]);
    for i in 0..4 {
        let path = root.join(format!("task-{i}"));
        assert!(list.contains(&format!(
            "worktree {}\0HEAD {head}\0detached\0",
            path.display()
        )));
        assert_eq!(
            fs::read_to_string(path.join("README.md")).unwrap(),
            "hocket\n"
        );
        assert!(git(&path, &["status", "--porcelain"]).is_empty());
        assert_eq!(git(&path, &["rev-parse", "HEAD@{0}"]).trim(), head);
        assert_eq!(identity(&path), "Hocket <worktree@hocket.invalid>");
        let ident = Command::new("git")
            .current_dir(&path)
            .args(["var", "GIT_COMMITTER_IDENT"])
            .output()
            .unwrap();
        assert_eq!(ident.status.code(), Some(128));
        auto.remove(&path).unwrap();
        assert!(!path.exists());
    }
    assert!(registrations(repo).is_empty());
    assert!(fs::read_dir(root.join(".hocket-owners"))
        .unwrap()
        .next()
        .is_none());
    assert_eq!(git(repo, &["worktree", "list", "--porcelain"]), original);
    assert_eq!(git(repo, &["show-ref", "--head"]), refs);
    assert_eq!(git(repo, &["symbolic-ref", "HEAD"]), branch);
    assert_eq!(fs::read(repo.join(".git/logs/HEAD")).unwrap(), log);
    assert_eq!(fs::read(repo.join(".git/config")).unwrap(), config);
    assert!(git(repo, &["status", "--porcelain"]).is_empty());

    git(repo, &["config", "--unset", "user.useConfigOnly"]);
    let path = gix.create_from_root(repo, "HEAD", "task-0").unwrap();
    assert_eq!(identity(&path), "Hocket <worktree@hocket.invalid>");
    gix.remove(&path).unwrap();
}

// A non-Git command must not run just because gix can read the checkout.
async fn boolean_settings(repo: &Path, trace: &Path) {
    let h = HarnessBuilder::new().without_repo().build();
    let config = repo.join(".git/config");
    let original = fs::read_to_string(&config).unwrap();
    let bad = repo.join(".git/bad.inc");
    fs::write(&bad, "[user]\nuseConfigOnly = oops\n").unwrap();
    let good_log = repo.join(".git/first.inc");
    let bad_log = repo.join(".git/second.inc");
    fs::write(&good_log, "[core]\nlogAllRefUpdates = true\n").unwrap();
    fs::write(&bad_log, "[core]\nlogAllRefUpdates = 2g\n").unwrap();
    let nested = repo.join(".git/nested.inc");
    fs::write(&nested, "[Include]\npath = bad.inc\n").unwrap();
    let local = repo.join(".git/config.worktree");
    git(repo, &["config", "extensions.worktreeConfig", " 1"]);
    git(
        repo,
        &["config", "--worktree", "user.useConfigOnly", "oops"],
    );
    let spaced = fs::read_to_string(&config).unwrap();
    let local_bytes = fs::read(&local).unwrap();
    let owners = h.worktrees_root.join(".hocket-owners");
    for (settings, valid) in [
        (spaced.strip_prefix(&original).unwrap(), false),
        ("[include]\npath = refs", false),
        (
            "[include]\npath = refs\n[core]\nlogAllRefUpdates = false",
            false,
        ),
        ("[extensions]\nworktreeConfig = true", false),
        ("[extensions]\nworktreeConfig = false", true),
        (
            "[includeIf \"gitdir:**/.git/worktrees/**\"]\npath = refs",
            false,
        ),
        ("[user]\nuseConfigOnly = oops\nuseConfigOnly = true", false),
        ("[user]\nuseConfigOnly = 2147483648", false),
        ("[core]\nlogAllRefUpdates = 2147483648", false),
        ("[user]\nuseConfigOnly = -2147483649", false),
        ("[core]\nlogAllRefUpdates = 2g", false),
        (
            "[user]\nuseConfigOnly = oops\n[core]\nlogAllRefUpdates =",
            false,
        ),
        ("[includeIf \"onbranch:main\"]\npath = bad.inc", false),
        (
            "[includeif \"onbranch:main\"]\npath = bad.inc\n[user]\nuseConfigOnly = true",
            false,
        ),
        ("[include]\npath = first.inc\npath = second.inc", false),
        (
            "[includeIf \"gitdir:**/.git/worktrees/**\"]\npath = nested.inc",
            false,
        ),
        (
            "[Include]\npath = bad.inc\n[core]\nlogAllRefUpdates = false",
            false,
        ),
        (
            "[includeIf \"gitdir:**/.git/worktrees/**\"]\npath = bad.inc",
            false,
        ),
        (
            "[user]\nuseConfigOnly\nuseConfigOnly =\nuseConfigOnly = true",
            true,
        ),
        (
            "[user]\nuseConfigOnly = -2147483648\nuseConfigOnly = 2147483647",
            true,
        ),
        (
            "[core]\nlogAllRefUpdates = oops\nlogAllRefUpdates = -2G",
            true,
        ),
    ] {
        let contents = format!("{original}\n{settings}\n");
        fs::write(&config, &contents).unwrap();
        fs::write(trace, "").unwrap();
        let fresh = !owners.exists();
        let mut spec = h.spec(&[r#"echo ran > "$HOME/ran""#], 0);
        spec.repo = repo.to_owned();
        let id = h.submit_spec(spec);
        let state = if valid {
            TaskState::Completed
        } else {
            TaskState::Failed
        };
        let task = h.wait(&id, state).await;
        let marker = h.outputs_root.join(&id).join("home/ran");
        assert_eq!(marker.exists(), valid, "{settings}");
        if valid {
            assert!(fs::read(trace).unwrap().is_empty(), "{settings}");
        } else {
            assert!(
                task.error.unwrap().contains("fallback failed"),
                "{settings}"
            );
            // A failed source check should never even reserve a checkout.
            // The ownership directory survives a reservation and rollback.
            if fresh && cli_adds(trace) == 0 {
                assert!(!owners.exists(), "{settings}");
            }
        }
        assert!(!h.worktrees_root.join(&id).exists());
        assert!(!owners.join(&id).exists());
        assert!(registrations(repo).is_empty());
        assert_eq!(fs::read_to_string(&config).unwrap(), contents);
        assert_eq!(fs::read(&local).unwrap(), local_bytes);
    }
    h.shutdown().await;
    fs::remove_file(local).unwrap();
    fs::remove_file(bad).unwrap();
    fs::remove_file(good_log).unwrap();
    fs::remove_file(bad_log).unwrap();
    fs::remove_file(nested).unwrap();
    fs::write(config, original).unwrap();
    assert!(git(repo, &["status", "--porcelain"]).is_empty());
}

fn included_settings(repo: &Path, root: &Path, trace: &Path) {
    let auto = build_worktree_backend(WorktreeKind::Auto, root).unwrap();
    let gix = build_worktree_backend(WorktreeKind::Gix, root).unwrap();
    let cli = build_worktree_backend(WorktreeKind::GitCli, root).unwrap();
    let config = repo.join(".git/config");
    let original = fs::read_to_string(&config).unwrap();
    let head = git(repo, &["rev-parse", "HEAD"]);
    let log = fs::read(repo.join(".git/logs/HEAD")).unwrap();
    let first = repo.join(".git/first.inc");
    let second = repo.join(".git/second.inc");
    fs::write(
        &first,
        "[user]\nname = Local\nemail = local@example.org\n[core]\nlogAllRefUpdates = true\n",
    )
    .unwrap();
    fs::write(&second, "[core]\nlogAllRefUpdates = false\n").unwrap();
    let local = repo.join(".git/config.worktree");
    let logged_identity = |path: &Path| {
        registrations(repo)[0]
            .join("logs/HEAD")
            .exists()
            .then(|| identity(path))
    };
    let spaced = "[extensions]\nworktreeConfig = \" 1\"";
    let direct = "[extensions]\nworktreeConfig = true";
    let missing = "[include]\npath = missing.inc";
    let user = "[user]\nname = Local\nemail = local@example.org";
    let disabled = "[core]\nlogAllRefUpdates = false";
    for (settings, worktree) in [
        (spaced, user),
        (spaced, disabled),
        (direct, user),
        (direct, disabled),
        (missing, ""),
        ("[Include]\npath = first.inc", ""),
        ("[include]\npath = first.inc\npath = second.inc", ""),
        ("[includeIf \"onbranch:main\"]\npath = first.inc", ""),
        ("[core]\nlogAllRefUpdates = false\n[includeIf \"gitdir:**/.git/worktrees/**\"]\npath = first.inc", ""),
    ] {
        fs::write(&local, worktree).unwrap();
        let contents = format!("{original}\n{settings}\n");
        fs::write(&config, &contents).unwrap();
        // Compare with Git's actual initial HEAD, including when source and
        // detached worktree conditions select different configurations.
        let native = cli.create(repo, "HEAD", "retry").unwrap();
        let expected = logged_identity(&native);
        cli.remove(&native).unwrap();
        fs::write(trace, "").unwrap();
        let result = gix.create(repo, "HEAD", "retry");
        assert!(fs::read(trace).unwrap().is_empty());
        if settings == direct || settings == missing {
            let path = result.unwrap();
            if settings == missing {
                assert_eq!(identity(&path), "Hocket <worktree@hocket.invalid>");
            } else {
                assert_eq!(logged_identity(&path), expected);
            }
            gix.remove(&path).unwrap();
        } else {
            assert!(result.is_err());
        }
        assert!(registrations(repo).is_empty());
        fs::write(trace, "").unwrap();
        let path = auto.create(repo, "HEAD", "retry").unwrap();
        assert_eq!(cli_adds(trace), usize::from(settings != direct));
        assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
        assert_eq!(logged_identity(&path), expected, "{settings}");
        auto.remove(&path).unwrap();
        assert!(!path.exists());
        assert!(!root.join(".hocket-owners/retry").exists());
        assert!(registrations(repo).is_empty());
        assert_eq!(fs::read_to_string(&config).unwrap(), contents);
        assert_eq!(fs::read_to_string(&local).unwrap(), worktree);
        assert_eq!(fs::read(repo.join(".git/logs/HEAD")).unwrap(), log);
    }
    fs::write(config, original).unwrap();
    fs::remove_file(local).unwrap();
    fs::remove_file(first).unwrap();
    fs::remove_file(second).unwrap();
}

fn explicit_settings(repo: &Path, root: &Path, trace: &Path) {
    let gix = build_worktree_backend(WorktreeKind::Gix, root).unwrap();
    let config = repo.join(".git/config");
    let original = fs::read_to_string(&config).unwrap();
    for setting in [
        "[user]\nname = Partial",
        "[committer]\nemail = only@example.invalid",
        "[user]\nemail =",
        "[user]\nname",
        "[gitoxide \"commit\"]\ncommitterDate = invalid",
        "[user]\nuseConfigOnly = invalid",
        "[core]\nlogAllRefUpdates = invalid",
        "[core]\nlogAllRefUpdates",
        "[user]\nuseConfigOnly = 0b1",
        "[user]\nuseConfigOnly = \" true\"",
        "[core]\nlogAllRefUpdates = \" 1 \"",
        "[include]\npath =",
        "[includeIf \"hasconfig:remote.*.url:**\"]\npath = remote.inc",
    ] {
        fs::write(&config, format!("{original}\n{setting}\n")).unwrap();
        fs::write(trace, "").unwrap();
        assert!(gix.create(repo, "HEAD", "retry").is_err(), "{setting}");
        assert_eq!(cli_adds(trace), 0);
        assert!(!root.join("retry").exists());
        assert!(!root.join(".hocket-owners/retry").exists());
        assert!(registrations(repo).is_empty());
    }

    for (number, enabled) in [(" -2147483648", true), (" 0", false)] {
        let settings = format!(
            "{original}\n[user]\nname = Local\nemail = local@example.org\n\
             useConfigOnly = \" +1\"\n[core]\nlogAllRefUpdates = \"{number}\"\n"
        );
        fs::write(&config, settings).unwrap();
        fs::write(trace, "").unwrap();
        let path = gix.create(repo, "HEAD", "retry").unwrap();
        assert!(fs::read(trace).unwrap().is_empty());
        assert_eq!(registrations(repo)[0].join("logs/HEAD").exists(), enabled);
        if enabled {
            assert_eq!(identity(&path), "Local <local@example.org>");
        }
        gix.remove(&path).unwrap();
    }

    fs::write(&config, &original).unwrap();
    git(repo, &["config", "core.logAllRefUpdates", "false"]);
    let path = gix.create(repo, "HEAD", "retry").unwrap();
    assert!(!registrations(repo)[0].join("logs/HEAD").exists());
    gix.remove(&path).unwrap();

    // A conditional include can supply a fallback only in the new worktree.
    git(repo, &["config", "core.logAllRefUpdates", "always"]);
    let extra = repo.join(".git/linked-config");
    fs::write(
        &extra,
        "[gitoxide \"committer\"]\nnameFallback = Linked\nemailFallback = linked@example.invalid\n",
    )
    .unwrap();
    git(
        repo,
        &[
            "config",
            "includeIf.gitdir:**/.git/worktrees/**.path",
            extra.to_str().unwrap(),
        ],
    );
    let path = gix.create(repo, "HEAD", "retry").unwrap();
    assert_eq!(identity(&path), "Linked <linked@example.invalid>");
    gix.remove(&path).unwrap();
}
