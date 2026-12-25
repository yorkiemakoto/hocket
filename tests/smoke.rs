//! Fast sanity check that the workspace is wired together.

use hocket_core::TaskState;

#[test]
fn core_state_machine_is_reachable() {
    assert_eq!(TaskState::Admitted.as_str(), "admitted");
    assert!(TaskState::Running.can_transition_to(TaskState::SuspendedLlm));
    assert!(!TaskState::Completed.can_transition_to(TaskState::Running));
}
