//! MCP clients pass IDs, never a mutable session or a client-selected merge base.
use super::*;
use hocket_core::{workspace::WorkspaceTask, HocketError, TaskScheduler};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::LazyLock;

static TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "name": name, "description": description,
            "inputSchema": {"type":"object", "properties": properties, "required": required,
                            "additionalProperties": false}
        })
    };
    let uuid = json!({"type":"string","format":"uuid"});
    let text = json!({"type":"string","minLength":1});
    let label = json!({"type":"string","pattern":"^[a-z][a-z0-9_-]{0,31}$"});
    vec![
        tool("hocket_start_trials",
            "Capture current tracked files once, including unstaged edits. Return named trials with independent IDs and revisions. Use the absolute local repository root.",
            json!({"repo":text, "names":{"type":"array","minItems":1,"maxItems":8,"uniqueItems":true,"items":label}}), &["repo","names"]),
        tool("hocket_list_trials",
            "List unexpired trials and current revisions, optionally in one group.",
            json!({"group":uuid}), &[]),
        tool("hocket_read_trial",
            "Read a UTF-8 file at a pinned trial revision by relative path (up to 1 MiB).",
            json!({"id":uuid,"revision":uuid,"path":text}), &["id","revision","path"]),
        tool("hocket_edit_trial",
            "Submit a unified Git patch in a private trial. Name new paths in include_new. Poll hocket_get_task and use workspace.saved.revision on completion.",
            json!({"id":uuid,"revision":uuid,"patch":text,"include_new":{"type":"array","maxItems":128,"items":text},"idempotency_key":text}),
            &["id","revision","patch"]),
        tool("hocket_check_trial",
            "Run one approved foreground command outside the client sandbox. Writes are discarded. Poll hocket_get_task, then hocket_get_task_logs. Check the merged revision again before review.",
            json!({"id":uuid,"revision":uuid,"command":text,"idempotency_key":text}), &["id","revision","command"]),
        tool("hocket_diff_trial",
            "Show a pinned revision's patch relative to the tracked checkout captured at start or merge.",
            json!({"id":uuid,"revision":uuid}), &["id","revision"]),
        tool("hocket_merge_trial",
            "Merge exactly one trial revision onto the latest tracked checkout in a new named trial. Both inputs stay unchanged. Run a new check on the result.",
            json!({"id":uuid,"revision":uuid,"name":label}), &["id","revision","name"]),
        tool("hocket_review_trial",
            "Return the combined revision's diff and the successful check bound to it. Only the human reviewer can apply it locally.",
            json!({"id":uuid,"revision":uuid,"task_id":uuid}), &["id","revision","task_id"]),
        tool("hocket_drop_trial",
            "Delete one trial and its private history. An active task prevents deletion.",
            json!({"id":uuid}), &["id"]),
    ]
});

pub(super) fn definitions() -> impl Iterator<Item = Value> {
    TOOLS.iter().cloned()
}

pub(super) fn supports(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool["name"] == name)
}

#[derive(Deserialize)]
#[serde(
    tag = "name",
    content = "args",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Call {
    StartTrials {
        repo: PathBuf,
        names: Vec<String>,
    },
    ListTrials {
        group: Option<String>,
    },
    ReadTrial {
        id: String,
        revision: String,
        path: String,
    },
    EditTrial {
        id: String,
        revision: String,
        patch: String,
        #[serde(default)]
        include_new: Vec<String>,
        idempotency_key: Option<String>,
    },
    CheckTrial {
        id: String,
        revision: String,
        command: String,
        idempotency_key: Option<String>,
    },
    DiffTrial {
        id: String,
        revision: String,
    },
    MergeTrial {
        id: String,
        revision: String,
        name: String,
    },
    ReviewTrial {
        id: String,
        revision: String,
        task_id: String,
    },
    DropTrial {
        id: String,
    },
}

pub(super) async fn call(state: &AppState, name: &str, args: Value) -> Result<Value, ApiError> {
    let call: Call =
        serde_json::from_value(json!({"name":name.trim_start_matches("hocket_"), "args":args}))
            .map_err(|e| ApiError::bad_request("invalid_arguments", e.to_string()))?;
    let scheduler = state.scheduler.clone();
    tokio::task::spawn_blocking(move || call.run(&scheduler))
        .await
        .map_err(|e| HocketError::Worktree(format!("trial operation failed: {e}")))?
}

impl Call {
    fn run(self, scheduler: &TaskScheduler) -> Result<Value, ApiError> {
        Ok(match self {
            Self::StartTrials { repo, names } => json!(scheduler.start_trials(&repo, &names)?),
            Self::ListTrials { group } => json!(scheduler.list_trials(group.as_deref())?),
            Self::ReadTrial { id, revision, path } => {
                let text = scheduler.read_trial(&id, &revision, &path)?;
                json!({"id":id, "revision":revision, "path":path, "text":text})
            }
            Self::EditTrial {
                id,
                revision,
                patch,
                include_new,
                idempotency_key,
            } => {
                scheduler.trial(&id)?;
                // Pass literal data to git, including quotes, newlines and shell syntax.
                // Bound the expanded single argv below the Linux per-string limit.
                if patch.trim().is_empty() || patch.contains('\0') || patch.len() > 65536 {
                    return Err(ApiError::bad_request(
                        "invalid_arguments",
                        "expected a nonempty text patch up to 64 KiB",
                    ));
                }
                let literal = patch.replace('\'', "'\\''");
                let command = format!("printf '%s' '{literal}' | git apply --whitespace=nowarn -");
                submit(
                    scheduler,
                    &id,
                    WorkspaceTask {
                        revision,
                        commands: vec![command],
                        save: true,
                        include_new,
                    },
                    idempotency_key,
                )?
            }
            Self::CheckTrial {
                id,
                revision,
                command,
                idempotency_key,
            } => {
                scheduler.trial(&id)?;
                submit(
                    scheduler,
                    &id,
                    WorkspaceTask {
                        revision,
                        commands: vec![command],
                        save: false,
                        include_new: vec![],
                    },
                    idempotency_key,
                )?
            }
            Self::DiffTrial { id, revision } => {
                scheduler.trial(&id)?;
                let diff = scheduler.workspace_diff(&id, &revision)?;
                json!({"id":id, "revision":revision, "diff":diff})
            }
            Self::MergeTrial { id, revision, name } => {
                json!(scheduler.merge_trial(&id, &revision, &name)?)
            }
            Self::ReviewTrial {
                id,
                revision,
                task_id,
            } => json!(scheduler.review_trial(&id, &revision, &task_id)?),
            Self::DropTrial { id } => {
                scheduler.trial(&id)?;
                scheduler.delete_workspace(&id)?;
                json!({"dropped":id})
            }
        })
    }
}

fn submit(
    scheduler: &TaskScheduler,
    id: &str,
    task: WorkspaceTask,
    key: Option<String>,
) -> Result<Value, ApiError> {
    let command = &task.commands[0];
    if command.trim().is_empty() || command.contains('\0') || command.len() > 120 * 1024 {
        return Err(ApiError::bad_request(
            "invalid_arguments",
            "expected one foreground command up to 120 KiB",
        ));
    }
    let task_id = scheduler.submit_workspace(id, task, crate::validate_key(key.as_deref())?)?;
    let task = scheduler
        .task(&task_id)
        .ok_or(HocketError::UnknownTask(task_id))?;
    Ok(json!(TaskResource::from(task)))
}
