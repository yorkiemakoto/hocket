use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::error::{HocketError, Result};
use crate::model::{now_ms, Task, TaskId, TaskState};

impl TaskState {
    /// Whether `self -> next` is a legal transition.
    pub fn can_transition_to(self, next: TaskState) -> bool {
        use TaskState::{
            Admitted, Cancelled, Completed, Failed, Provisioning, Running, SuspendedLlm,
            SuspendedTool,
        };
        matches!(
            (self, next),
            (Admitted, Provisioning)
                | (Admitted, Cancelled)
                | (Admitted, Failed)
                | (Provisioning, Running)
                | (Provisioning, Cancelled)
                | (Provisioning, Failed)
                | (Running, SuspendedLlm)
                | (Running, SuspendedTool)
                | (Running, Completed)
                | (Running, Cancelled)
                | (Running, Failed)
                | (SuspendedLlm, Running)
                | (SuspendedLlm, Cancelled)
                | (SuspendedLlm, Failed)
                | (SuspendedTool, Running)
                | (SuspendedTool, Cancelled)
                | (SuspendedTool, Failed)
        )
    }

    /// Validate a transition and return the new state.
    pub fn transition(self, next: TaskState) -> Result<TaskState> {
        if self.can_transition_to(next) {
            Ok(next)
        } else {
            Err(HocketError::InvalidTransition {
                from: self,
                to: next,
            })
        }
    }

    /// `Completed`, `Failed` or `Cancelled`.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        )
    }

    /// `SuspendedLlm` or `SuspendedTool`.
    pub fn is_suspended(self) -> bool {
        matches!(self, TaskState::SuspendedLlm | TaskState::SuspendedTool)
    }

    /// Stable snake_case name, matching the serde representation.
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Admitted => "admitted",
            TaskState::Provisioning => "provisioning",
            TaskState::Running => "running",
            TaskState::SuspendedLlm => "suspended_llm",
            TaskState::SuspendedTool => "suspended_tool",
            TaskState::Completed => "completed",
            TaskState::Failed => "failed",
            TaskState::Cancelled => "cancelled",
        }
    }

    /// Parse the stable snake_case name back into a state.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "admitted" => TaskState::Admitted,
            "provisioning" => TaskState::Provisioning,
            "running" => TaskState::Running,
            "suspended_llm" => TaskState::SuspendedLlm,
            "suspended_tool" => TaskState::SuspendedTool,
            "completed" => TaskState::Completed,
            "failed" => TaskState::Failed,
            "cancelled" => TaskState::Cancelled,
            _ => return None,
        })
    }
}

impl std::fmt::Display for TaskState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Aggregate task counts used by `/metrics`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskCounts {
    /// Tasks known to the store.
    pub total: usize,
    /// Tasks in a non-terminal state.
    pub active: usize,
    /// Tasks waiting in `SuspendedLlm` or `SuspendedTool`.
    pub suspended: usize,
    /// Tasks still waiting for admission.
    pub queued: usize,
    /// Successfully finished tasks.
    pub completed: usize,
    /// Cancelled tasks.
    pub cancelled: usize,
    /// Failed tasks.
    pub failed: usize,
}

impl TaskCounts {
    fn bucket(&mut self, state: TaskState) -> Option<&mut usize> {
        match state {
            TaskState::Completed => Some(&mut self.completed),
            TaskState::Cancelled => Some(&mut self.cancelled),
            TaskState::Failed => Some(&mut self.failed),
            TaskState::Admitted => Some(&mut self.queued),
            s if s.is_suspended() => Some(&mut self.suspended),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Registry {
    tasks: HashMap<TaskId, Task>,
    order: BTreeSet<(u64, TaskId)>,
    counts: TaskCounts,
}

impl Registry {
    fn put(&mut self, task: Task) {
        let id = task.id.clone();
        let created = task.created_at;
        let state = task.state;
        if let Some(old) = self.tasks.insert(id.clone(), task) {
            if old.created_at != created {
                self.order.remove(&(old.created_at, old.id));
                self.order.insert((created, id));
            }
            if old.state == state {
                return;
            }
            self.unaccount(old.state);
        } else {
            self.order.insert((created, id));
        }
        self.counts.total += 1;
        self.counts.active += usize::from(!state.is_terminal());
        if let Some(count) = self.counts.bucket(state) {
            *count += 1;
        }
    }

    fn unaccount(&mut self, state: TaskState) {
        self.counts.total -= 1;
        self.counts.active -= usize::from(!state.is_terminal());
        if let Some(count) = self.counts.bucket(state) {
            *count -= 1;
        }
    }
}

struct TaskStoreInner {
    tasks: RwLock<Registry>,
    events: broadcast::Sender<Task>,
}

/// Shared, cloneable task registry.
#[derive(Clone)]
pub struct TaskStore {
    inner: Arc<TaskStoreInner>,
}

impl Default for TaskStore {
    fn default() -> Self {
        let (events, _) = broadcast::channel(1024);
        Self {
            inner: Arc::new(TaskStoreInner {
                tasks: RwLock::default(),
                events,
            }),
        }
    }
}

impl TaskStore {
    /// Create an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribe to every task mutation. A slow subscriber that lags behind
    /// receives `Lagged` and should resynchronise from [`TaskStore::get`].
    pub fn subscribe(&self) -> broadcast::Receiver<Task> {
        self.inner.events.subscribe()
    }

    fn publish(&self, task: Task) {
        let _ = self.inner.events.send(task);
    }

    /// Insert or replace a task.
    pub fn insert(&self, task: Task) {
        self.write().put(task.clone());
        self.publish(task);
    }

    /// Read a task snapshot.
    pub fn get(&self, id: &str) -> Option<Task> {
        self.read().tasks.get(id).cloned()
    }

    /// Snapshot of every task, ordered by creation time.
    pub fn list(&self) -> Vec<Task> {
        self.page(None, 0, usize::MAX).0
    }

    /// Clone only the requested page, with a stable task-id tie break.
    /// The second value indicates that another matching task exists.
    pub fn page(
        &self,
        filter: Option<TaskState>,
        offset: usize,
        limit: usize,
    ) -> (Vec<Task>, bool) {
        let registry = self.read();
        let mut matches = registry
            .order
            .iter()
            .map(|(_, id)| &registry.tasks[id])
            .filter(|task| filter.is_none_or(|state| state == task.state))
            .skip(offset);
        let items = matches.by_ref().take(limit).cloned().collect();
        (items, matches.next().is_some())
    }

    pub(crate) fn expired(&self, now: u64) -> Vec<TaskId> {
        self.read().tasks.values()
            .filter(|task| task.state.is_terminal() && !task.spec.keep_worktree &&
                matches!(task.retention, Some(crate::model::TaskRetention::Until(at)) if at <= now))
            .map(|task| task.id.clone())
            .collect()
    }

    pub(crate) fn forget(&self, id: &str) {
        let mut registry = self.write();
        if let Some(task) = registry.tasks.remove(id) {
            registry.order.remove(&(task.created_at, task.id));
            registry.unaccount(task.state);
        }
    }

    /// Number of tasks in the store.
    pub fn len(&self) -> usize {
        self.read().counts.total
    }

    /// Whether the store holds no tasks.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Mutate a task in place and bump `updated_at`.
    pub fn update(&self, id: &str, f: impl FnOnce(&mut Task)) -> Result<()> {
        self.update_with(id, |task| {
            f(task);
            Ok(())
        })
    }

    /// Like [`TaskStore::update`], but the closure may fail.
    ///
    /// The closure runs against a copy and the result is committed only when it
    /// returns `Ok`, so a rejected change never publishes a half applied
    /// snapshot. A state transition and a lease change therefore land in one
    /// snapshot: no reader can observe a state that disagrees with the leases.
    pub fn update_with(&self, id: &str, f: impl FnOnce(&mut Task) -> Result<()>) -> Result<()> {
        let snapshot = {
            let mut guard = self.write();
            let mut next = guard
                .tasks
                .get(id)
                .cloned()
                .ok_or_else(|| HocketError::UnknownTask(id.to_string()))?;
            f(&mut next)?;
            next.id = id.to_owned();
            next.updated_at = now_ms();
            guard.put(next.clone());
            next
        };
        self.publish(snapshot);
        Ok(())
    }

    /// Apply a validated state transition.
    pub fn transition(&self, id: &str, next: TaskState) -> Result<TaskState> {
        self.update_with(id, |task| {
            task.state = task.state.transition(next)?;
            Ok(())
        })?;
        Ok(next)
    }

    /// Move a task to `Failed` and record the error. A task that already
    /// reached a terminal state only gets its error recorded.
    pub fn fail(&self, id: &str, error: impl Into<String>) -> Result<()> {
        self.update(id, |task| {
            task.error = Some(error.into());
            if !task.state.is_terminal() {
                task.state = TaskState::Failed;
            }
        })
    }

    /// Aggregate counts, updated under the same lock as each snapshot.
    pub fn counts(&self) -> TaskCounts {
        self.read().counts
    }

    /// Wait until the task reaches `state`, fails, or the timeout expires.
    pub async fn wait_for_state(
        &self,
        id: &str,
        state: TaskState,
        timeout: Duration,
    ) -> Result<Task> {
        let deadline = Instant::now() + timeout;
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        let mut events = self.subscribe();
        loop {
            let task = self
                .get(id)
                .ok_or_else(|| HocketError::UnknownTask(id.to_string()))?;
            if task.state == state {
                return Ok(task);
            }
            if task.state.is_terminal() {
                return Err(HocketError::Conflict {
                    task: id.to_string(),
                    state: task.state,
                    expected: state,
                });
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(HocketError::Timeout(timeout_ms));
            };
            if remaining.is_zero() {
                return Err(HocketError::Timeout(timeout_ms));
            }
            match tokio::time::timeout(remaining, events.recv()).await {
                Ok(Ok(updated)) if updated.id == id => {}
                Ok(Ok(_)) => {}
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return Err(HocketError::Io(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "task store event channel closed",
                    )));
                }
                Err(_) => return Err(HocketError::Timeout(timeout_ms)),
            }
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Registry> {
        self.inner
            .tasks
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Registry> {
        self.inner
            .tasks
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TaskSpec;

    fn spec() -> TaskSpec {
        TaskSpec::new("/tmp/repo", "HEAD")
    }

    #[test]
    fn legal_transitions_are_accepted() {
        use TaskState::*;
        let legal = [
            (Admitted, Provisioning),
            (Admitted, Cancelled),
            (Admitted, Failed),
            (Provisioning, Running),
            (Provisioning, Cancelled),
            (Provisioning, Failed),
            (Running, SuspendedLlm),
            (Running, SuspendedTool),
            (Running, Completed),
            (Running, Cancelled),
            (Running, Failed),
            (SuspendedLlm, Running),
            (SuspendedLlm, Cancelled),
            (SuspendedLlm, Failed),
            (SuspendedTool, Running),
            (SuspendedTool, Cancelled),
            (SuspendedTool, Failed),
        ];
        for (from, to) in legal {
            assert!(from.can_transition_to(to), "{from} -> {to} must be legal");
            assert_eq!(from.transition(to).unwrap(), to);
        }
    }

    #[test]
    fn illegal_transitions_are_rejected() {
        use TaskState::*;
        let illegal = [
            (Admitted, Running),
            (Admitted, Completed),
            (Provisioning, SuspendedLlm),
            (Running, Admitted),
            (SuspendedLlm, Completed),
            (Completed, Running),
            (Completed, Failed),
            (Completed, Cancelled),
            (Failed, Running),
            (Failed, Completed),
            (Failed, Cancelled),
            (Cancelled, Running),
            (Cancelled, Completed),
        ];
        for (from, to) in illegal {
            assert!(
                !from.can_transition_to(to),
                "{from} -> {to} must be illegal"
            );
            assert!(matches!(
                from.transition(to),
                Err(HocketError::InvalidTransition { .. })
            ));
        }
    }

    #[test]
    fn terminal_and_suspended_predicates() {
        assert!(TaskState::Completed.is_terminal());
        assert!(TaskState::Failed.is_terminal());
        assert!(TaskState::Cancelled.is_terminal());
        assert!(!TaskState::Running.is_terminal());
        assert!(TaskState::SuspendedLlm.is_suspended());
        assert!(TaskState::SuspendedTool.is_suspended());
        assert!(!TaskState::Running.is_suspended());
    }

    #[test]
    fn store_transitions_and_counts() {
        let store = TaskStore::new();
        let id = "t1".to_string();
        store.insert(Task::new(id.clone(), spec()));
        store.transition(&id, TaskState::Provisioning).unwrap();
        store.transition(&id, TaskState::Running).unwrap();
        store.transition(&id, TaskState::SuspendedLlm).unwrap();

        let counts = store.counts();
        assert_eq!(counts.total, 1);
        assert_eq!(counts.active, 1);
        assert_eq!(counts.suspended, 1);
        assert_eq!(counts.queued, 0);

        assert!(store.transition(&id, TaskState::Completed).is_err());
        store.transition(&id, TaskState::Running).unwrap();
        store.transition(&id, TaskState::Completed).unwrap();

        let counts = store.counts();
        assert_eq!(counts.completed, 1);
        assert_eq!(counts.active, 0);
        assert!(store.transition(&id, TaskState::Running).is_err());
    }

    #[test]
    fn pagination_and_live_counts_follow_replacement_and_collection() {
        let store = TaskStore::new();
        for id in ["c", "a", "b"] {
            let mut task = Task::new(id.into(), spec());
            task.created_at = 5;
            store.insert(task);
        }
        let (page, more) = store.page(None, 1, 1);
        assert!(more);
        assert_eq!(page[0].id, "b");
        store.fail("b", "failed").unwrap();
        let mut old = store.get("c").unwrap();
        old.created_at = 1;
        store.insert(old);
        store.forget("b");
        assert_eq!(
            store.counts(),
            TaskCounts {
                total: 2,
                active: 2,
                queued: 2,
                ..Default::default()
            }
        );
        let (page, more) = store.page(Some(TaskState::Admitted), 0, 2);
        assert!(!more);
        assert_eq!([&page[0].id[..], &page[1].id[..]], ["c", "a"]);
        assert!(store.page(None, usize::MAX, 2).0.is_empty());
    }

    #[test]
    fn store_counts_cancelled_tasks() {
        let store = TaskStore::new();
        let id = "t-cancel".to_string();
        store.insert(Task::new(id.clone(), spec()));
        store.transition(&id, TaskState::Provisioning).unwrap();
        store.transition(&id, TaskState::Cancelled).unwrap();
        let counts = store.counts();
        assert_eq!(counts.cancelled, 1);
        assert_eq!(counts.active, 0);
        assert_eq!(counts.completed, 0);
        assert_eq!(counts.failed, 0);
    }

    #[test]
    fn state_names_round_trip() {
        for state in [
            TaskState::Admitted,
            TaskState::Provisioning,
            TaskState::Running,
            TaskState::SuspendedLlm,
            TaskState::SuspendedTool,
            TaskState::Completed,
            TaskState::Failed,
            TaskState::Cancelled,
        ] {
            assert_eq!(TaskState::parse(state.as_str()), Some(state));
        }
        assert_eq!(TaskState::parse("nope"), None);
    }

    #[test]
    fn store_fail_records_error() {
        let store = TaskStore::new();
        let id = "t2".to_string();
        store.insert(Task::new(id.clone(), spec()));
        store.fail(&id, "boom").unwrap();
        let task = store.get(&id).unwrap();
        assert_eq!(task.state, TaskState::Failed);
        assert_eq!(task.error.as_deref(), Some("boom"));
        assert_eq!(store.counts().failed, 1);
        assert!(store.get("missing").is_none());
    }

    #[test]
    fn store_basics_update_and_terminal_fail_keep_expected_values() {
        let store = TaskStore::new();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
        let first = Task::new("first".into(), spec());
        let second = Task::new("second".into(), spec());
        store.insert(second);
        store.insert(first);
        assert!(!store.is_empty());
        assert_eq!(store.len(), 2);
        assert_eq!(store.list().len(), 2);

        store
            .update("first", |task| task.error = Some("updated".into()))
            .expect("update");
        assert_eq!(
            store.get("first").unwrap().error.as_deref(),
            Some("updated")
        );
        assert!(matches!(
            store.update("missing", |_| {}),
            Err(HocketError::UnknownTask(_))
        ));
        assert!(matches!(
            store.transition("missing", TaskState::Running),
            Err(HocketError::UnknownTask(_))
        ));

        store
            .transition("first", TaskState::Provisioning)
            .expect("provisioning");
        store
            .transition("first", TaskState::Running)
            .expect("running");
        store
            .transition("first", TaskState::Completed)
            .expect("completed");
        store
            .fail("first", "late error")
            .expect("record late error");
        let task = store.get("first").unwrap();
        assert_eq!(task.state, TaskState::Completed);
        assert_eq!(task.error.as_deref(), Some("late error"));
        assert_eq!(store.counts().completed, 1);
        assert_eq!(store.counts().queued, 1);
    }

    #[test]
    fn update_with_commits_atomically_or_not_at_all() {
        let store = TaskStore::new();
        let id = "t-atomic".to_string();
        store.insert(Task::new(id.clone(), spec()));
        let mut events = store.subscribe();

        // A rejected change leaves the task untouched and publishes nothing.
        let err = store
            .update_with(&id, |task| {
                task.state = task.state.transition(TaskState::Completed)?;
                task.leases.cpu = true;
                Ok(())
            })
            .expect_err("Admitted -> Completed is illegal");
        assert!(matches!(err, HocketError::InvalidTransition { .. }));
        let task = store.get(&id).expect("task");
        assert_eq!(task.state, TaskState::Admitted);
        assert_eq!(task.leases, crate::model::LeaseSummary::default());
        assert!(
            events.try_recv().is_err(),
            "a rejected change publishes no snapshot"
        );

        // A state change and a lease change land in the same snapshot.
        store
            .update_with(&id, |task| {
                task.state = task.state.transition(TaskState::Provisioning)?;
                task.leases.cpu = true;
                task.leases.io = true;
                Ok(())
            })
            .expect("valid transition");
        let published = events.try_recv().expect("one snapshot");
        assert_eq!(published.state, TaskState::Provisioning);
        assert!(published.leases.cpu && published.leases.io);
        assert_eq!(store.get(&id).expect("task").state, TaskState::Provisioning);
        assert!(matches!(
            store.update_with("missing", |_| Ok(())),
            Err(HocketError::UnknownTask(_))
        ));
    }

    #[tokio::test]
    async fn wait_for_state_returns_on_match_and_conflict_on_terminal() {
        let store = TaskStore::new();
        let id = "t3".to_string();
        store.insert(Task::new(id.clone(), spec()));
        let err = store
            .wait_for_state(&id, TaskState::Running, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(matches!(err, HocketError::Timeout(_)));

        store.transition(&id, TaskState::Provisioning).unwrap();
        store.transition(&id, TaskState::Running).unwrap();
        let task = store
            .wait_for_state(&id, TaskState::Running, Duration::from_millis(50))
            .await
            .unwrap();
        assert_eq!(task.state, TaskState::Running);

        store.fail(&id, "nope").unwrap();
        let err = store
            .wait_for_state(&id, TaskState::Completed, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(matches!(err, HocketError::Conflict { .. }));
    }

    #[tokio::test]
    async fn wait_for_state_handles_unknown_task_and_zero_timeout() {
        let store = TaskStore::new();
        assert!(matches!(
            store
                .wait_for_state("missing", TaskState::Running, Duration::from_secs(1))
                .await,
            Err(HocketError::UnknownTask(_))
        ));
        let id = "zero-timeout".to_string();
        store.insert(Task::new(id.clone(), spec()));
        assert!(matches!(
            store
                .wait_for_state(&id, TaskState::Running, Duration::ZERO)
                .await,
            Err(HocketError::Timeout(0))
        ));
    }

    #[tokio::test]
    async fn wait_for_state_ignores_other_task_events_and_lagged_events() {
        let store = TaskStore::new();
        let id = "target".to_string();
        store.insert(Task::new(id.clone(), spec()));
        let other = "other".to_string();
        store.insert(Task::new(other.clone(), spec()));

        let waiting = {
            let store = store.clone();
            let id = id.clone();
            tokio::spawn(async move {
                store
                    .wait_for_state(&id, TaskState::Running, Duration::from_secs(2))
                    .await
            })
        };
        store
            .transition(&other, TaskState::Provisioning)
            .expect("other event");
        store
            .transition(&id, TaskState::Provisioning)
            .expect("target");
        store
            .transition(&id, TaskState::Running)
            .expect("target running");
        assert_eq!(
            waiting.await.expect("waiter").expect("state").state,
            TaskState::Running
        );

        // A receiver that falls behind is handled by resynchronizing from the
        // store. The sender retains a bounded channel, so enough mutations
        // force the Lagged branch deterministically.
        let id = "lagged".to_string();
        store.insert(Task::new(id.clone(), spec()));
        let mut receiver = store.subscribe();
        for _ in 0..1100 {
            store.update(&id, |_| {}).expect("mutation");
        }
        assert!(matches!(
            receiver.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        store
            .transition(&id, TaskState::Provisioning)
            .expect("provisioning");
        store.transition(&id, TaskState::Running).expect("running");
        assert_eq!(
            store
                .wait_for_state(&id, TaskState::Running, Duration::from_secs(1))
                .await
                .expect("resynchronized")
                .state,
            TaskState::Running
        );
    }
}
