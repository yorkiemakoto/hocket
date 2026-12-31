//! Verify dispatch order from the dedicated one-slot scheduler's event stream.

use std::collections::HashSet;

use hocket_core::{Task, TaskId, TaskState};
use tokio::sync::broadcast;

/// A worker publishes Provisioning while it still owns the only compute
/// pair. Later snapshots can repeat that state as paths become available.
pub(super) async fn verify(
    mut events: broadcast::Receiver<Task>,
    expected: &[TaskId],
) -> Result<(), String> {
    let mut started = HashSet::new();
    let mut completed = HashSet::new();
    while completed.len() < expected.len() {
        let task = events
            .recv()
            .await
            .map_err(|e| format!("incomplete FIFO evidence: {e}"))?;
        let id = task.id;
        match task.state {
            TaskState::Provisioning if !started.contains(&id) => {
                let index = started.len();
                if expected.get(index) != Some(&id) {
                    return Err(format!(
                        "dispatch {} expected {:?}, got {id}",
                        index + 1,
                        expected.get(index)
                    ));
                }
                started.insert(id);
            }
            TaskState::Completed => {
                if !started.contains(&id) || !completed.insert(id.clone()) {
                    return Err(format!("unexpected completion for {id}"));
                }
            }
            TaskState::Cancelled | TaskState::Failed => {
                return Err(format!("FIFO task {id} ended in {}", task.state));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocket_core::TaskSpec;
    use TaskState::{Cancelled, Completed, Failed, Provisioning};

    // Buffer the entire run before the observer starts. A snapshot poll
    // would see both tasks completed and report the input order every time.
    async fn check(states: &[(&str, TaskState)], capacity: usize) -> Result<(), String> {
        let (tx, rx) = broadcast::channel(capacity);
        for &(id, state) in states {
            let mut task = Task::new(id.into(), TaskSpec::new(".", "HEAD"));
            task.state = state;
            tx.send(task).unwrap();
        }
        drop(tx);
        verify(rx, &["a".into(), "b".into()]).await
    }

    #[tokio::test]
    async fn repeated_snapshots_and_reversed_teardown_preserve_fifo() {
        check(
            &[
                ("a", Provisioning),
                ("a", Provisioning),
                ("b", Provisioning),
                ("b", Completed),
                ("a", Completed),
            ],
            8,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn ordered_completions_cannot_hide_a_dispatch_inversion() {
        let error = check(
            &[
                ("b", Provisioning),
                ("a", Provisioning),
                ("a", Completed),
                ("b", Completed),
            ],
            4,
        )
        .await
        .unwrap_err();
        assert!(error.contains("dispatch 1"));
    }

    #[tokio::test]
    async fn require_a_complete_stream_and_two_successes() {
        let ok = [
            ("a", Provisioning),
            ("b", Provisioning),
            ("a", Completed),
            ("b", Completed),
        ];
        assert!(check(&ok, 2)
            .await
            .unwrap_err()
            .contains("incomplete FIFO evidence"));
        assert!(check(&ok[..3], 4).await.is_err());
        for state in [Failed, Cancelled] {
            assert!(check(&[("a", Provisioning), ("a", state)], 4)
                .await
                .unwrap_err()
                .contains("ended in"));
        }
        assert!(check(&[("a", Completed)], 4).await.is_err());
        assert!(check(
            &[("a", Provisioning), ("a", Completed), ("a", Completed)],
            4
        )
        .await
        .is_err());
    }
}
