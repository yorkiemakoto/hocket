//! Single-owner SQLite journal. Only blocking threads touch the connection.
//! A row is the acceptance decision, immutable request (Task.spec), optional
//! scoped retry key and latest scheduler checkpoint, all in one transaction.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};

use crate::model::now_ms;
use crate::{lock, HocketError, LeaseSummary, Result, Task, TaskState};

// HTTP and MCP currently share one trusted domain. Only a future authenticated
// principal may select another scope. Never derive it from request metadata.
const SCOPE: &str = "local";

pub(crate) struct Database(Mutex<Connection>);

pub(crate) struct Record {
    pub task: Task,
    pub key: Option<String>,
    pub deadline_ms: Option<u64>,
}

pub(crate) fn storage(error: impl std::fmt::Display) -> HocketError {
    HocketError::Storage(error.to_string())
}

impl From<rusqlite::Error> for HocketError {
    fn from(error: rusqlite::Error) -> Self {
        storage(error)
    }
}

impl Database {
    pub fn open(path: &Path) -> Result<(Self, Vec<Record>)> {
        // No SQLite URI options, temporary databases or in-memory aliases.
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        db.busy_timeout(Duration::ZERO)?;
        // Set EXCLUSIVE before WAL. Keep the connection (and the OS lock)
        // alive for the scheduler's lifetime, including time between writes.
        db.execute_batch("PRAGMA locking_mode = EXCLUSIVE;")?;
        let mode: String = db.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        if mode != "wal" {
            return Err(storage("a local file with SQLite WAL support is required"));
        }
        db.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let cwd = std::env::current_dir().map_err(storage)?;
        let cwd = cwd
            .to_str()
            .ok_or_else(|| storage("non-UTF-8 working directory"))?;
        match version {
            0 => {
                if tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| {
                    r.get::<_, i64>(0)
                })? != 0
                {
                    return Err(storage("expected an empty task database"));
                }
                tx.execute_batch(
                    "CREATE TABLE settings (cwd TEXT NOT NULL) STRICT;
                     CREATE TABLE tasks (
                        id TEXT PRIMARY KEY,
                        scope TEXT NOT NULL,
                        retry_key TEXT,
                        deadline_ms INTEGER,
                        snapshot TEXT NOT NULL,
                        UNIQUE(scope, retry_key)
                     ) STRICT;
                     PRAGMA user_version = 1;",
                )?;
                tx.execute("INSERT INTO settings VALUES (?)", [cwd])?;
            }
            1 => {
                // Task specs and log paths may be relative to this directory.
                let original: String =
                    tx.query_one("SELECT cwd FROM settings", [], |r| r.get(0))?;
                if original != cwd {
                    return Err(storage(format!(
                        "restart from the original directory {original}"
                    )));
                }
            }
            _ => {
                return Err(storage(format!(
                    "unsupported task database version {version}"
                )))
            }
        }
        let mut records = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, scope, retry_key, deadline_ms, snapshot FROM tasks ORDER BY rowid",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let task: Task =
                    serde_json::from_str(&row.get::<_, String>(4)?).map_err(storage)?;
                if row.get::<_, String>(0)? != task.id
                    || row.get::<_, String>(1)? != SCOPE
                    || uuid::Uuid::parse_str(&task.id).is_err()
                {
                    return Err(storage(
                        "inconsistent task identity or unsupported caller scope",
                    ));
                }
                records.push(Record {
                    task,
                    key: row.get(2)?,
                    deadline_ms: row.get(3)?,
                });
            }
        }
        for record in &mut records {
            if record.reconcile(now_ms())? {
                update(&tx, &record.task)?;
            }
        }
        tx.commit()?;
        Ok((Self(Mutex::new(db)), records))
    }

    pub fn admit(&self, task: &Task, key: Option<&str>, deadline_ms: Option<u64>) -> Result<()> {
        let json = serde_json::to_string(task).map_err(storage)?;
        let mut db = lock(&self.0);
        let tx = db.transaction()?;
        let changed = tx.execute(
            "INSERT INTO tasks (id, scope, retry_key, deadline_ms, snapshot) VALUES (?, ?, ?, ?, ?)",
            params![task.id, SCOPE, key, deadline_ms, json],
        )?;
        if changed != 1 {
            return Err(storage("task was not inserted"));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn save(&self, task: &Task) -> Result<()> {
        update(&lock(&self.0), task)
    }
}

fn update(db: &Connection, task: &Task) -> Result<()> {
    let changed = db.execute(
        "UPDATE tasks SET snapshot = ? WHERE id = ?",
        params![serde_json::to_string(task).map_err(storage)?, task.id],
    )?;
    if changed != 1 {
        return Err(storage("task checkpoint was not written"));
    }
    Ok(())
}

impl Record {
    /// Only a pristine Admitted snapshot is behind the pre-provisioning fence.
    /// Never signal a recycled PID or remove a checkout an orphan may still use.
    fn reconcile(&mut self, now: u64) -> Result<bool> {
        let task = &mut self.task;
        let was = task.state;
        if was.is_terminal() {
            return Ok(false);
        }
        if was == TaskState::Admitted
            && task.worktree_path.is_none()
            && task.output_dir.is_none()
            && task.leases == LeaseSummary::default()
            && task.error.is_none()
        {
            if self.deadline_ms.is_none_or(|at| at > now) {
                return Ok(false);
            }
            task.state = was.transition(TaskState::Cancelled)?;
            task.error = Some("task deadline exceeded".into());
        } else {
            task.state = was.transition(TaskState::Failed)?;
            task.error = Some(format!(
                "interrupted during {was}; outcome unknown, inspect processes, worktree and external effects before retrying"
            ));
            tracing::warn!(task = %task.id, state = %was, "interrupted task requires manual review");
        }
        task.updated_at = now;
        task.leases = LeaseSummary::default();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TaskSpec;

    fn task() -> Task {
        Task::new(uuid::Uuid::new_v4().to_string(), TaskSpec::new(".", "HEAD"))
    }

    #[test]
    fn only_pristine_unexpired_admissions_survive_in_fifo_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let (db, _) = Database::open(&path).unwrap();
        let first = task();
        let last = task();
        db.admit(&first, Some("first"), None).unwrap();
        assert!(db.admit(&task(), Some("first"), None).is_err());
        db.admit(&task(), None, Some(1)).unwrap();
        for state in [
            TaskState::Admitted,
            TaskState::Provisioning,
            TaskState::Running,
            TaskState::SuspendedLlm,
            TaskState::SuspendedTool,
        ] {
            let mut interrupted = task();
            db.admit(&interrupted, None, None).unwrap();
            interrupted.state = state;
            interrupted.leases.io = true;
            db.save(&interrupted).unwrap();
        }
        db.admit(&last, Some("last"), None).unwrap();
        drop(db);

        let (db, records) = Database::open(&path).unwrap();
        assert_eq!(records.len(), 8);
        assert_eq!(records[0].task.id, first.id);
        assert_eq!(records[7].task.id, last.id);
        assert_eq!(records[0].task.state, TaskState::Admitted);
        assert_eq!(records[7].task.state, TaskState::Admitted);
        assert_eq!(records[1].task.state, TaskState::Cancelled);
        for record in &records[2..7] {
            assert_eq!(record.task.state, TaskState::Failed);
            assert_eq!(record.task.leases, LeaseSummary::default());
            assert!(record
                .task
                .error
                .as_deref()
                .unwrap()
                .contains("outcome unknown"));
        }
        drop(db);
        let (_, again) = Database::open(&path).unwrap();
        for (a, b) in records.iter().zip(again) {
            assert_eq!(
                serde_json::to_string(&a.task).unwrap(),
                serde_json::to_string(&b.task).unwrap()
            );
        }
    }

    #[test]
    fn temporary_and_unsupported_stores_are_not_silently_replaced() {
        assert!(Database::open(Path::new(":memory:")).is_err());
        assert!(Database::open(Path::new("")).is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        assert!(Database::open(dir.path()).is_err());
        let (db, _) = Database::open(&path).unwrap();
        db.admit(&task(), Some("key"), None).unwrap();
        drop(db);
        Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version = 2;")
            .unwrap();
        assert!(Database::open(&path).is_err());
        Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version = 1; UPDATE tasks SET snapshot = 'truncated';")
            .unwrap();
        assert!(Database::open(&path).is_err());
    }
}
