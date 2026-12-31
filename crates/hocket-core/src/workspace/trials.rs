//! Named workspaces shared by independent clients. No session owns a trial.
//! Each group imports the tracked checkout once. The original import remains
//! the common ancestor even after multiple saves or deletion of a sibling.
use super::*;
use crate::{lock, TaskScheduler, TaskState};
use objects::tracked::Snapshot;
use rusqlite::params;
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub group: String,
    pub name: String,
    pub repo: PathBuf,
    pub checkout_head: String,
    pub checkout_tree: String,
    /// Present only for a new merge result. The input can be retired later.
    pub source_revision: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trial {
    #[serde(flatten)]
    pub origin: Origin,
    pub id: String,
    pub revision: String,
    pub tree: String,
    pub expires_at_ms: u64,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    pub trial: Trial,
    pub task_id: String,
    pub command: String,
    pub diff: String,
}

impl Review {
    /// Local checkout write. Only call after explicit approval of this review.
    pub fn apply(&self, repo: &Path) -> Result<()> {
        let origin = &self.trial.origin;
        if origin.source_revision.is_none() || repo.canonicalize()? != origin.repo {
            return Err(invalid(
                "apply a merged trial from its original checkout root",
            ));
        }
        let snapshot = Snapshot::capture(&origin.repo, u64::MAX)?;
        if snapshot.head != origin.checkout_head || snapshot.tree != origin.checkout_tree {
            return Err(Error::WorkspaceConflict(
                "HEAD or tracked files changed. Merge and verify again".into(),
            ));
        }
        snapshot.apply(&self.diff, &self.trial.tree)
    }
}

fn check_name(name: &str) -> Result<()> {
    if name.len() > 32
        || !name.starts_with(|c: char| c.is_ascii_lowercase())
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(invalid(
            "expected a trial name matching [a-z][a-z0-9_-]{0,31}",
        ));
    }
    Ok(())
}

impl Database {
    fn trials(&self, group: Option<&str>, id: Option<&str>) -> Result<Vec<Trial>> {
        let db = lock(&self.0);
        let mut query = db.prepare(
            "SELECT t.group_id,t.name,t.repo,t.checkout_head,t.checkout_tree,t.source_revision,
                    w.id,w.head,r.tree,w.expires
             FROM workspace_trials t JOIN workspaces w ON w.id=t.workspace
             JOIN revisions r ON r.workspace=w.id AND r.id=w.head
             WHERE w.expires>?1 AND (?2 IS NULL OR t.group_id=?2) AND (?3 IS NULL OR w.id=?3)
             ORDER BY t.rowid",
        )?;
        let rows = query.query_map(params![now_ms(), group, id], |row| {
            Ok(Trial {
                origin: Origin {
                    group: row.get(0)?,
                    name: row.get(1)?,
                    repo: PathBuf::from(row.get::<_, String>(2)?),
                    checkout_head: row.get(3)?,
                    checkout_tree: row.get(4)?,
                    source_revision: row.get(5)?,
                },
                id: row.get(6)?,
                revision: row.get(7)?,
                tree: row.get(8)?,
                expires_at_ms: row.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn trial(&self, id: &str) -> Result<Trial> {
        self.trials(None, Some(id))?
            .pop()
            .ok_or(Error::MissingWorkspace)
    }
}

impl Store {
    fn capture(&self, repo: &Path) -> Result<Snapshot> {
        if overlaps(&repo.canonicalize()?, &self.config.root) {
            return Err(invalid("workspace root and repository must be disjoint"));
        }
        Snapshot::capture(repo, self.config.max_bytes)
    }
}

impl TaskScheduler {
    /// One import, independent writers. As with workspace creation, run on a blocking thread.
    pub fn start_trials(&self, repo: &Path, names: &[String]) -> Result<Vec<Trial>> {
        if !(1..=8).contains(&names.len())
            || names.iter().collect::<HashSet<_>>().len() != names.len()
        {
            return Err(invalid("choose one to eight distinct trial names"));
        }
        for name in names {
            check_name(name)?;
        }
        let (store, db) = self.workspace_store()?;
        if !repo.is_absolute() {
            return Err(invalid("expected an absolute path to a Git checkout"));
        }
        let snapshot = store.capture(&self.resolve_repo(repo)?)?;
        let (source, commit) = snapshot.source()?;
        store.expire(db)?;
        let _guard = store.lifecycle.write().map_err(storage)?;
        let group = Uuid::new_v4().to_string();
        let mut ids = Vec::new();
        let result = (|| {
            for name in names {
                db.check_count(store.config.max_workspaces)?;
                let origin = Origin {
                    name: name.clone(),
                    group: group.clone(),
                    repo: snapshot.repo.clone(),
                    checkout_head: snapshot.head.clone(),
                    checkout_tree: snapshot.tree.clone(),
                    source_revision: None,
                };
                let ws = store.create_locked(db, &source, commit, None, Some(&origin))?;
                ids.push(ws.id);
            }
            db.trials(Some(&group), None)
        })();
        if result.is_err() {
            for id in ids {
                if let Err(error) = store.retire(db, &id, false) {
                    tracing::warn!(%group, %id, %error, "trial cleanup deferred");
                }
            }
        }
        result
    }

    pub fn list_trials(&self, group: Option<&str>) -> Result<Vec<Trial>> {
        let (store, db) = self.workspace_store()?;
        let _guard = store.lifecycle.read().map_err(storage)?;
        db.trials(group, None)
    }

    pub fn trial(&self, id: &str) -> Result<Trial> {
        self.workspace_store()?.1.trial(id)
    }

    pub fn read_trial(&self, id: &str, revision: &str, path: &str) -> Result<String> {
        let (store, db) = self.workspace_store()?;
        let _guard = store.lifecycle.read().map_err(storage)?;
        db.trial(id)?;
        let (ws, tree) = db.revision(id, revision, false)?;
        let (dir, _) = store.paths(db, &ws)?;
        objects::tracked::read(&dir, &tree, path)
    }

    /// The destination is a temporary, private Git store. It never consumes
    /// a visible workspace or changes either input. Only the result is published.
    pub fn merge_trial(&self, id: &str, revision: &str, name: &str) -> Result<Trial> {
        check_name(name)?;
        let (store, db) = self.workspace_store()?;
        let candidate = db.trial(id)?;
        let snapshot = store.capture(&self.resolve_repo(&candidate.origin.repo)?)?;
        let (_repo, commit) = snapshot.source()?;
        let target = MergeTarget {
            dir: snapshot.scratch.path(),
            commit: &commit.to_string(),
            tree: &snapshot.tree,
        };
        let origin = Origin {
            group: candidate.origin.group,
            name: name.into(),
            repo: snapshot.repo.clone(),
            checkout_head: snapshot.head.clone(),
            checkout_tree: snapshot.tree.clone(),
            source_revision: Some(revision.into()),
        };
        store.expire(db)?;
        let _guard = store.lifecycle.write().map_err(storage)?;
        let (source, tree) = db.revision(id, revision, false)?;
        if tree == candidate.origin.checkout_tree {
            return Err(Error::WorkspaceConflict("no candidate changes".into()));
        }
        let merged = store.merge_locked(db, &source, &source.base, &tree, target, Some(&origin))?;
        db.trial(&merged.workspace.id)
    }

    /// A test is evidence only for the exact, immutable combined input.
    /// A write, a run on either parent or a no-command task cannot approve it.
    pub fn review_trial(&self, id: &str, revision: &str, task_id: &str) -> Result<Review> {
        let trial = self.trial(id)?;
        let task = self
            .task(task_id)
            .ok_or_else(|| Error::UnknownTask(task_id.into()))?;
        if trial.origin.source_revision.is_none()
            || trial.revision != revision
            || task.state != TaskState::Completed
            || !task
                .workspace
                .as_ref()
                .is_some_and(|b| b.id == id && b.revision == revision && !b.save)
            || task.spec.commands.len() != 1
            || task.spec.commands[0].trim().is_empty()
        {
            return Err(Error::WorkspaceConflict(
                "require a successful non-saving check on this merged trial and revision".into(),
            ));
        }
        let diff = self.workspace_diff(id, revision)?;
        if diff.is_empty() {
            return Err(invalid("no changes to apply"));
        }
        Ok(Review {
            trial,
            task_id: task.id,
            command: task.spec.commands[0].clone(),
            diff,
        })
    }
}
