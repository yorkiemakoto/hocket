//! API data transfer objects.
//!
//! The wire format separates the immutable task request (`spec`) from the
//! mutable lifecycle (`status`). Host-local paths are deliberately not part of
//! the public resource; logs are exposed through the logs endpoint instead.

use hocket_core::{LeaseSummary, Task, TaskSpec, TaskState};
use serde::{Deserialize, Serialize};

/// Body of a successful `POST /v1/tasks`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CreateTaskResponse {
    /// Id of the queued task.
    pub id: String,
    /// State at the moment the task was accepted.
    pub state: TaskState,
}

/// Body of a successful `POST /v1/tasks/{id}/resume`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResumeResponse {
    /// Task id.
    pub id: String,
    /// State the task is in after the request was accepted.
    pub state: String,
}

/// Mutable part of a task resource.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskStatus {
    /// Lifecycle state.
    pub state: TaskState,
    /// Leases currently held by the task future.
    pub leases: LeaseSummary,
    /// Creation time, RFC 3339 in UTC.
    pub created_at: String,
    /// Last state or lease change, RFC 3339 in UTC.
    pub updated_at: String,
    /// Failure or cancellation reason, when set.
    pub error: Option<String>,
}

/// Public task resource returned by the v1 API.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskResource {
    /// Task id.
    pub id: String,
    /// Pinned input and optional checkpoint of a workspace task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<hocket_core::workspace::Binding>,
    /// Submitted spec.
    pub spec: TaskSpec,
    /// Lifecycle status.
    pub status: TaskStatus,
}

impl From<Task> for TaskResource {
    fn from(task: Task) -> Self {
        Self {
            id: task.id,
            spec: task.spec,
            workspace: task.workspace,
            status: TaskStatus {
                state: task.state,
                leases: task.leases,
                created_at: format_rfc3339(task.created_at),
                updated_at: format_rfc3339(task.updated_at),
                error: task.error,
            },
        }
    }
}

/// Paginated task list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskListResponse {
    /// Tasks in creation order.
    pub items: Vec<TaskResource>,
    /// Opaque cursor for the next page, when one exists.
    pub next_cursor: Option<String>,
}

/// Health check body.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthResponse {
    /// Always `ok` while the daemon is serving.
    pub status: String,
}

/// Format milliseconds since the UNIX epoch as an RFC 3339 UTC timestamp.
pub fn format_rfc3339(ms: u64) -> String {
    let total_seconds = ms / 1000;
    let millis = ms % 1000;
    let days = (total_seconds / 86_400) as i64;
    let secs_of_day = total_seconds % 86_400;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_rfc3339_utc() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_rfc3339(1), "1970-01-01T00:00:00.001Z");
        assert_eq!(format_rfc3339(951_782_400_250), "2000-02-29T00:00:00.250Z");
        assert_eq!(
            format_rfc3339(1_798_205_093_844),
            "2026-12-25T13:24:53.844Z"
        );
    }
}
