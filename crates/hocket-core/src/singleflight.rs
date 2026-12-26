use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::future::Future;
use std::hash::Hasher;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::error::{HocketError, Result};
use crate::lock;
use crate::metrics::Metrics;

/// The result shared between a singleflight leader and its joiners.
pub type SharedResult<T> = std::result::Result<Arc<T>, Arc<HocketError>>;

struct Call<T> {
    tx: watch::Sender<Option<SharedResult<T>>>,
}

struct Inner<T> {
    calls: Mutex<HashMap<String, Arc<Call<T>>>>,
}

/// Collapses concurrent calls with the same key into a single execution.
///
/// Only in-flight calls are de-duplicated: once the leader finishes, the key is
/// released and the next caller runs again. TTL caching is not implemented.
pub struct Singleflight<T> {
    inner: Arc<Inner<T>>,
    metrics: Metrics,
}

impl<T> Clone for Singleflight<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            metrics: self.metrics.clone(),
        }
    }
}

impl<T: Send + Sync + 'static> Singleflight<T> {
    /// Create a singleflight group reporting to the given metrics.
    pub fn new(metrics: Metrics) -> Self {
        Self {
            inner: Arc::new(Inner {
                calls: Mutex::new(HashMap::new()),
            }),
            metrics,
        }
    }

    /// Number of keys with an in-flight leader.
    pub fn in_flight(&self) -> usize {
        lock(&self.inner.calls).len()
    }

    /// Run the closure for the key, or join the leader already running it.
    ///
    /// Returns the shared result and whether this caller was the leader.
    pub async fn do_or_join<F, Fut>(&self, key: impl Into<String>, f: F) -> (SharedResult<T>, bool)
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let key = key.into();
        let (call, is_leader) = {
            let mut calls = lock(&self.inner.calls);
            match calls.get(&key) {
                Some(existing) => (existing.clone(), false),
                None => {
                    let (tx, _rx) = watch::channel(None);
                    let call = Arc::new(Call { tx });
                    calls.insert(key.clone(), call.clone());
                    (call, true)
                }
            }
        };

        if !is_leader {
            self.metrics.inc_singleflight_hit();
            let mut rx = call.tx.subscribe();
            loop {
                let current = { rx.borrow().as_ref().cloned() };
                if let Some(result) = current {
                    return (result, false);
                }
                if rx.changed().await.is_err() {
                    let err = Arc::new(HocketError::Command(
                        "singleflight leader disappeared without a result".into(),
                    ));
                    return (Err(err), false);
                }
            }
        }

        self.metrics.inc_singleflight_miss();
        let guard = LeaderGuard {
            inner: self.inner.clone(),
            key: key.clone(),
            call: call.clone(),
            completed: false,
        };
        let result: SharedResult<T> = f().await.map(Arc::new).map_err(Arc::new);
        let _ = call.tx.send_replace(Some(result.clone()));
        guard.complete();
        (result, true)
    }
}

struct LeaderGuard<T: Send + Sync + 'static> {
    inner: Arc<Inner<T>>,
    key: String,
    call: Arc<Call<T>>,
    completed: bool,
}

impl<T: Send + Sync + 'static> LeaderGuard<T> {
    fn complete(mut self) {
        self.completed = true;
        remove_if_same(&self.inner, &self.key, &self.call);
    }
}

impl<T: Send + Sync + 'static> Drop for LeaderGuard<T> {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        // The leader was cancelled: wake joiners instead of hanging them.
        let err = Arc::new(HocketError::Command(
            "singleflight leader was cancelled".into(),
        ));
        let _ = self.call.tx.send_replace(Some(Err(err)));
        remove_if_same(&self.inner, &self.key, &self.call);
    }
}

fn remove_if_same<T>(inner: &Inner<T>, key: &str, call: &Arc<Call<T>>) {
    let mut calls = lock(&inner.calls);
    if let Some(current) = calls.get(key) {
        if Arc::ptr_eq(current, call) {
            calls.remove(key);
        }
    }
}

/// Hash of the worktree state: the output of git rev-parse HEAD plus
/// git status --porcelain. Returns None when either git call fails, so callers
/// can fall back to cwd plus argv.
pub async fn worktree_state_hash(cwd: &Path) -> Option<String> {
    let head = git_output(cwd, &["rev-parse", "HEAD"]).await?;
    let status = git_output(cwd, &["status", "--porcelain"]).await?;
    let mut hasher = DefaultHasher::new();
    hasher.write(head.as_bytes());
    hasher.write(b"\0");
    hasher.write(status.as_bytes());
    Some(format!("{:016x}", hasher.finish()))
}

/// Singleflight key: hash of argv, cwd and the worktree state hash, degrading
/// to hash of argv and cwd when the state hash is unavailable.
pub fn command_key(command: &str, cwd: &Path, state_hash: Option<&str>) -> String {
    let mut hasher = DefaultHasher::new();
    hasher.write(b"argv\0");
    hasher.write(command.as_bytes());
    hasher.write(b"\0cwd\0");
    hasher.write(cwd.as_os_str().as_encoded_bytes());
    if let Some(state) = state_hash {
        hasher.write(b"\0state\0");
        hasher.write(state.as_bytes());
    }
    format!("{:016x}", hasher.finish())
}

async fn git_output(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = tokio::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn keys_separate_command_cwd_and_state() {
        let a = command_key("echo hi", Path::new("/tmp/a"), Some("s1"));
        let b = command_key("echo hi", Path::new("/tmp/b"), Some("s1"));
        let c = command_key("echo hi", Path::new("/tmp/a"), Some("s2"));
        let d = command_key("echo ho", Path::new("/tmp/a"), Some("s1"));
        let fallback = command_key("echo hi", Path::new("/tmp/a"), None);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_ne!(a, fallback);
        assert_eq!(a, command_key("echo hi", Path::new("/tmp/a"), Some("s1")));
    }

    #[tokio::test]
    async fn worktree_state_hash_requires_a_git_worktree() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(worktree_state_hash(dir.path()).await.is_none());
    }

    #[tokio::test]
    async fn worktree_state_hash_changes_with_worktree_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path();
        for args in [
            ["init", "--quiet", "--initial-branch=main"].as_slice(),
            ["config", "user.email", "test@example.invalid"].as_slice(),
            ["config", "user.name", "test"].as_slice(),
        ] {
            std::process::Command::new("git")
                .args(args)
                .current_dir(repo)
                .status()
                .expect("git command");
        }
        std::fs::write(repo.join("file"), "one").expect("file");
        std::process::Command::new("git")
            .args(["add", "file"])
            .current_dir(repo)
            .status()
            .expect("git add");
        std::process::Command::new("git")
            .args(["commit", "--quiet", "-m", "init"])
            .current_dir(repo)
            .status()
            .expect("git commit");
        let clean = worktree_state_hash(repo).await.expect("clean hash");
        std::fs::write(repo.join("file"), "two").expect("change");
        let dirty = worktree_state_hash(repo).await.expect("dirty hash");
        assert_ne!(clean, dirty);
    }

    #[tokio::test]
    async fn concurrent_duplicates_run_once() {
        let metrics = Metrics::new();
        let sf: Singleflight<u32> = Singleflight::new(metrics.clone());
        let runs = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Notify::new());

        let leader = {
            let sf = sf.clone();
            let runs = runs.clone();
            let gate = gate.clone();
            tokio::spawn(async move {
                sf.do_or_join("k", move || async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    gate.notified().await;
                    Ok(7u32)
                })
                .await
            })
        };
        while sf.in_flight() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        let joiner = {
            let sf = sf.clone();
            tokio::spawn(async move { sf.do_or_join("k", || async { Ok(99u32) }).await })
        };
        // Only let the leader finish once the joiner really joined.
        while metrics.singleflight_hits() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        gate.notify_one();

        let (leader_result, leader_flag) = leader.await.expect("leader");
        let (joiner_result, joiner_flag) = joiner.await.expect("joiner");
        assert!(leader_flag);
        assert!(!joiner_flag);
        assert_eq!(*leader_result.expect("leader value"), 7);
        assert_eq!(*joiner_result.expect("joiner value"), 7);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(metrics.singleflight_hits(), 1);
        assert_eq!(metrics.singleflight_misses(), 1);
        assert_eq!(sf.in_flight(), 0);
    }

    #[tokio::test]
    async fn sequential_calls_run_again() {
        let sf: Singleflight<u32> = Singleflight::new(Metrics::new());
        let (first, _) = sf.do_or_join("k", || async { Ok(1u32) }).await;
        let (second, _) = sf.do_or_join("k", || async { Ok(2u32) }).await;
        assert_eq!(*first.expect("first"), 1);
        assert_eq!(*second.expect("second"), 2);
    }

    #[tokio::test]
    async fn leader_error_is_shared() {
        let metrics = Metrics::new();
        let sf: Singleflight<u32> = Singleflight::new(metrics.clone());
        let gate = Arc::new(tokio::sync::Notify::new());
        let leader = {
            let sf = sf.clone();
            let gate = gate.clone();
            tokio::spawn(async move {
                sf.do_or_join("k", move || async move {
                    gate.notified().await;
                    Err(HocketError::Command("boom".into()))
                })
                .await
            })
        };
        while sf.in_flight() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let joiner = {
            let sf = sf.clone();
            tokio::spawn(async move { sf.do_or_join("k", || async { Ok(1u32) }).await })
        };
        while metrics.singleflight_hits() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        gate.notify_one();

        let (leader_result, leader_flag) = leader.await.expect("leader");
        let (joiner_result, joiner_flag) = joiner.await.expect("joiner");
        assert!(leader_flag);
        assert!(!joiner_flag);
        assert!(leader_result.is_err());
        assert!(joiner_result.is_err());
        assert_eq!(sf.in_flight(), 0);
    }

    #[tokio::test]
    async fn cancelled_leader_wakes_joiners() {
        let metrics = Metrics::new();
        let sf: Singleflight<u32> = Singleflight::new(metrics.clone());
        let leader = {
            let sf = sf.clone();
            tokio::spawn(async move {
                sf.do_or_join("k", || async {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    Ok(1u32)
                })
                .await
            })
        };
        while sf.in_flight() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let joiner = {
            let sf = sf.clone();
            tokio::spawn(async move { sf.do_or_join("k", || async { Ok(2u32) }).await })
        };
        while metrics.singleflight_hits() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        leader.abort();
        let _ = leader.await;

        let (result, was_leader) = tokio::time::timeout(Duration::from_secs(5), joiner)
            .await
            .expect("joiner must not hang")
            .expect("joiner task");
        assert!(!was_leader);
        assert!(result.is_err());
        assert_eq!(sf.in_flight(), 0);
    }
}
