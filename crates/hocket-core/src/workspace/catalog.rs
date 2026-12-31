//! All decisions about visibility, expiry and writer ownership use the same
//! connection and transaction as durable task admission/completion.
use super::*;
use crate::{lock, Task, TaskState};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

impl Store {
    pub(crate) fn migrate(&self, tx: &Transaction<'_>, version: i64) -> Result<()> {
        let root = self
            .config
            .root
            .to_str()
            .ok_or_else(|| invalid("invalid workspace root"))?;
        if version < 2 {
            // Don't attach another database to an existing object store.
            if self.config.root.join(".catalog").try_exists()? {
                return Err(storage("workspace root belongs to another database"));
            }
            tx.execute_batch(
                "CREATE TABLE workspace_store(root TEXT NOT NULL, token TEXT NOT NULL) STRICT;
                 CREATE TABLE workspaces(
                    id TEXT PRIMARY KEY, base TEXT NOT NULL, head TEXT NOT NULL,
                    expires INTEGER NOT NULL, bytes INTEGER NOT NULL
                 ) STRICT;
                 CREATE TABLE revisions(
                    workspace TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
                    id TEXT NOT NULL, parent TEXT, tree TEXT NOT NULL,
                    PRIMARY KEY(workspace,id)
                 ) STRICT;
                 CREATE TABLE workspace_uses(
                    task TEXT PRIMARY KEY REFERENCES tasks(id),
                    workspace TEXT NOT NULL, revision TEXT NOT NULL, writer INTEGER NOT NULL,
                    FOREIGN KEY(workspace,revision) REFERENCES revisions(workspace,id)
                 ) STRICT;
                 CREATE TABLE workspace_cleanup(task TEXT PRIMARY KEY REFERENCES tasks(id)) STRICT;
                 CREATE UNIQUE INDEX workspace_writer ON workspace_uses(workspace) WHERE writer=1;
                 CREATE INDEX workspace_readers ON workspace_uses(workspace);
                 PRAGMA user_version=2;",
            )?;
            tx.execute(
                "INSERT INTO workspace_store VALUES (?,?)",
                params![root, self.token],
            )?;
        }
        let matches: bool = tx.query_row(
            "SELECT root=? AND token=? FROM workspace_store",
            params![root, self.token],
            |r| r.get(0),
        )?;
        if !matches {
            return Err(storage("restart with the original workspace root"));
        }
        if version < 3 {
            tx.execute_batch(
                "CREATE TABLE workspace_bases(
                    id TEXT PRIMARY KEY, commit_id TEXT UNIQUE NOT NULL,
                    tree TEXT NOT NULL, bytes INTEGER NOT NULL, logical INTEGER NOT NULL
                 ) STRICT;
                 ALTER TABLE workspaces ADD COLUMN base_id TEXT REFERENCES workspace_bases(id);
                 CREATE INDEX workspace_base_users ON workspaces(base_id);
                 CREATE TABLE workspace_blobs(
                    workspace TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
                    oid BLOB NOT NULL, bytes INTEGER NOT NULL,
                    PRIMARY KEY(workspace,oid)
                 ) STRICT, WITHOUT ROWID;
                 PRAGMA user_version = 3;",
            )?;
            // A v2 root may contain abandoned objects after a failed save.
            // Reprice only trees committed in SQL. Keep old checkouts standalone.
            if version == 2 {
                let mut ids = tx.prepare("SELECT id FROM workspaces")?;
                let ids = ids
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for id in ids {
                    let dir = self.dir(&id)?;
                    objects::check_alternate(&dir, None)?;
                    let mut stmt = tx.prepare("SELECT tree FROM revisions WHERE workspace=?")?;
                    let trees = stmt
                        .query_map([&id], |r| r.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    let blobs = objects::history(&dir, &trees)?;
                    let bytes = record_blobs(tx, &id, &blobs)?;
                    tx.execute(
                        "UPDATE workspaces SET bytes=? WHERE id=?",
                        params![bytes, id],
                    )?;
                }
            }
        }
        if version < 4 {
            // A reservation and its provisional ref name survive the same
            // FULL commit. No extra transaction is needed at admission.
            tx.execute_batch(
                "CREATE TABLE workspace_saves(
                    workspace TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
                    revision TEXT NOT NULL, abandoned INTEGER NOT NULL DEFAULT 0 CHECK(abandoned IN (0,1))
                 ) STRICT, WITHOUT ROWID;
                 PRAGMA user_version = 4;",
            )?;
            // Pristine admitted tasks can resume after upgrading an older DB.
            let mut writers = tx.prepare("SELECT workspace FROM workspace_uses WHERE writer=1")?;
            for id in writers.query_map([], |row| row.get::<_, String>(0))? {
                reserve_save(tx, &id?)?;
            }
        }
        // Optional metadata only. A v4 daemon can still use the underlying
        // workspaces and its deletes also cascade to this companion table.
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS workspace_trials(
               workspace TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
               group_id TEXT NOT NULL, name TEXT NOT NULL, repo TEXT NOT NULL,
               checkout_head TEXT NOT NULL, checkout_tree TEXT NOT NULL,
               source_revision TEXT, UNIQUE(group_id,name)
             ) STRICT;",
        )?;
        Ok(())
    }

    pub(crate) fn reconcile(&self, db: &Database) -> Result<()> {
        let marker = self.config.root.join(".catalog");
        if !marker.try_exists()? {
            File::create_new(&marker)?.sync_all()?;
            File::open(&self.config.root)?.sync_all()?;
        }
        // A crash can leave an unpublished import or a directory retired in SQL.
        // Only a matching ownership record permits removal.
        for entry in fs::read_dir(&self.config.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .map(|s| s.strip_suffix(".retiring").unwrap_or(s))
                .filter(|s| check_id(s).is_ok())
            else {
                continue;
            };
            if db.is_base(id)? {
                let base = self.dir(id)?;
                cow::reset(&base)?;
                let cache = base.join(build::DIRECTORY);
                if let Err(error) = fs::remove_dir_all(cache) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        tracing::warn!(%id,%error,"discarded build cache metadata, could not remove files");
                    }
                }
            } else if !db.exists(id)? {
                if let Err(error) = self.roots.retire(&self.config.root.join(id)) {
                    tracing::warn!(%id, %error,"preserving unverified workspace residue");
                }
            } else {
                let dir = self.dir(id)?;
                cow::reset(&dir)?;
                let abandoned = db.abandoned_save(id)?;
                if abandoned.is_some() || dir.join("pending").try_exists()? {
                    let shared = db.base_id(id)?.map(|key| self.dir(&key)).transpose()?;
                    objects::check_alternate(&dir, shared.as_deref())?;
                    self.reconcile_save(db, id, &dir, abandoned.as_deref())?;
                    if abandoned.is_some() {
                        // A later admitted writer may still need this reservation.
                        lock(&db.0).execute(
                            "DELETE FROM workspace_saves WHERE workspace=?1 AND abandoned=1
                             AND NOT EXISTS(SELECT 1 FROM workspace_uses WHERE workspace=?1 AND writer=1)",
                            [id],
                        )?;
                    }
                }
            }
        }
        let pending = {
            let conn = lock(&db.0);
            let mut stmt = conn.prepare("SELECT task FROM workspace_cleanup")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in pending {
            check_id(&id)?;
            let raw: String =
                lock(&db.0).query_row("SELECT snapshot FROM tasks WHERE id=?", [&id], |row| {
                    row.get(0)
                })?;
            let task: Task = serde_json::from_str(&raw).map_err(storage)?;
            if let Some(path) = task.worktree_path {
                match self.cleanup(&path) {
                    Ok(()) => db.cleaned(&id)?,
                    Err(error) => {
                        tracing::warn!(%id,%error,"preserving unverified workspace checkout")
                    }
                }
            }
        }
        self.expire(db)
    }

    pub(super) fn reconcile_save(
        &self,
        db: &Database,
        id: &str,
        dir: &Path,
        abandoned: Option<&str>,
    ) -> Result<()> {
        // Also handle the old on-disk marker during upgrades. A legacy
        // writer may have died after creating a pin unknown to schema 4.
        if dir.join("pending").try_exists()? {
            let pending = fs::read_to_string(dir.join("pending"))?;
            if Some(pending.as_str()) != abandoned && !db.published(id, &pending)? {
                objects::discard(dir, &pending)?;
            }
            fs::remove_file(dir.join("pending"))?;
        }
        if let Some(rev) = abandoned {
            check_id(rev)?;
            if db.published(id, rev)? {
                return Err(storage("abandoned save points to a published revision"));
            }
            objects::discard(dir, rev)?;
        }
        Ok(())
    }
}

impl Database {
    fn abandoned_save(&self, id: &str) -> Result<Option<String>> {
        Ok(lock(&self.0)
            .query_row(
                "SELECT revision FROM workspace_saves WHERE workspace=? AND abandoned=1",
                [id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub(super) fn reserved_save(&self, task: &str, input: &Binding) -> Result<(String, bool)> {
        let (revision, abandoned): (String, bool) = lock(&self.0).query_row(
            "SELECT s.revision,s.abandoned FROM workspace_saves s
             JOIN workspace_uses u ON u.workspace=s.workspace
             WHERE u.task=? AND u.workspace=? AND u.revision=? AND u.writer=1",
            params![task, input.id, input.revision],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        check_id(&revision)?;
        Ok((revision, abandoned))
    }

    pub(crate) fn cleanup_pending(&self, task: &str) -> Result<bool> {
        Ok(lock(&self.0).query_one(
            "SELECT EXISTS(SELECT 1 FROM workspace_cleanup WHERE task=?)",
            [task],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn cleaned(&self, task: &str) -> Result<()> {
        lock(&self.0).execute("DELETE FROM workspace_cleanup WHERE task=?", [task])?;
        Ok(())
    }

    pub(crate) fn check_count(&self, max: usize) -> Result<()> {
        let count: usize =
            lock(&self.0).query_row("SELECT count(*) FROM workspaces", [], |r| r.get(0))?;
        if count >= max {
            return Err(Error::WorkspaceLimit("workspace count".into()));
        }
        Ok(())
    }

    fn exists(&self, id: &str) -> Result<bool> {
        Ok(lock(&self.0).query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=?)",
            [id],
            |r| r.get(0),
        )?)
    }

    fn published(&self, id: &str, revision: &str) -> Result<bool> {
        Ok(lock(&self.0).query_row(
            "SELECT EXISTS(SELECT 1 FROM revisions WHERE workspace=? AND id=?)",
            [id, revision],
            |r| r.get(0),
        )?)
    }

    fn is_base(&self, id: &str) -> Result<bool> {
        Ok(lock(&self.0).query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_bases WHERE id=?)",
            [id],
            |r| r.get(0),
        )?)
    }

    // The lifecycle writer pins these owners until the import is published.
    pub(super) fn cas_owners(&self, hash_len: usize) -> Result<Vec<String>> {
        let conn = lock(&self.0);
        let mut stmt = conn.prepare(
            "SELECT id FROM workspace_bases WHERE length(commit_id)=? ORDER BY rowid DESC",
        )?;
        let rows = stmt.query_map([hash_len], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn shared_base(&self, commit: &str) -> Result<Option<SharedBase>> {
        Ok(lock(&self.0)
            .query_row(
                "SELECT id,tree,bytes,logical FROM workspace_bases WHERE commit_id=?",
                [commit],
                |r| {
                    Ok(SharedBase {
                        id: r.get(0)?,
                        commit: commit.into(),
                        tree: r.get(1)?,
                        bytes: r.get(2)?,
                        logical: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    pub(super) fn base_id(&self, id: &str) -> Result<Option<String>> {
        Ok(
            lock(&self.0).query_row("SELECT base_id FROM workspaces WHERE id=?", [id], |r| {
                r.get(0)
            })?,
        )
    }

    pub(super) fn charged(&self, id: &str, blob: gix::ObjectId) -> Result<bool> {
        Ok(lock(&self.0)
            .prepare("SELECT EXISTS(SELECT 1 FROM workspace_blobs WHERE workspace=? AND oid=?)")?
            .query_row(params![id, blob.as_slice()], |r| r.get(0))?)
    }

    pub(super) fn create_workspace(
        &self,
        ws: &Workspace,
        base: &SharedBase,
        tree: &str,
        added: &Charges,
        trial: Option<&trials::Origin>,
    ) -> Result<()> {
        let mut db = lock(&self.0);
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO workspace_bases VALUES (?,?,?,?,?) ON CONFLICT(id) DO NOTHING",
            params![base.id, base.commit, base.tree, base.bytes, base.logical],
        )?;
        tx.execute(
            "INSERT INTO workspaces(id,base,head,expires,bytes,base_id) VALUES (?,?,?,?,?,?)",
            params![
                ws.id,
                ws.base,
                ws.head,
                ws.expires_at_ms,
                ws.retained_bytes,
                base.id
            ],
        )?;
        tx.execute(
            "INSERT INTO revisions VALUES (?,?,NULL,?)",
            params![ws.id, ws.head, tree],
        )?;
        if let Some(t) = trial {
            let inserted = tx.execute(
                "INSERT INTO workspace_trials VALUES (?,?,?,?,?,?,?)
                 ON CONFLICT(group_id,name) DO NOTHING",
                params![
                    ws.id,
                    t.group,
                    t.name,
                    t.repo.to_str(),
                    t.checkout_head,
                    t.checkout_tree,
                    t.source_revision
                ],
            )?;
            if inserted == 0 {
                return Err(Error::WorkspaceConflict(
                    "trial name already used in group".into(),
                ));
            }
        }
        record_blobs(&tx, &ws.id, added)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn workspace(&self, id: &str) -> Result<Workspace> {
        workspace(&lock(&self.0), id, false)
    }

    pub(crate) fn revision(
        &self,
        id: &str,
        revision: &str,
        pinned: bool,
    ) -> Result<(Workspace, String)> {
        let db = lock(&self.0);
        let ws = workspace(&db, id, pinned)?;
        let tree = db
            .query_row(
                "SELECT tree FROM revisions WHERE workspace=? AND id=?",
                [id, revision],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::MissingWorkspace)?;
        Ok((ws, tree))
    }

    pub(crate) fn expired(&self) -> Result<Vec<String>> {
        let db = lock(&self.0);
        let mut q = db.prepare("SELECT id FROM workspaces WHERE expires<=?")?;
        let rows = q.query_map([now_ms()], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn retire(&self, id: &str, expiry: bool) -> Result<(bool, Option<String>)> {
        check_id(id)?;
        let mut db = lock(&self.0);
        let tx = db.transaction()?;
        let removed: Option<Option<String>> = tx
            .query_row(
                "DELETE FROM workspaces WHERE id=?1 AND NOT EXISTS(
               SELECT 1 FROM workspace_uses WHERE workspace=?1) RETURNING base_id",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        if removed.is_none() && !expiry {
            workspace(&tx, id, false)?;
            return Err(Error::WorkspaceConflict("workspace is in use".into()));
        }
        let changed = removed.is_some();
        let mut unused = None;
        if let Some(Some(base)) = removed {
            if tx.execute(
                "DELETE FROM workspace_bases WHERE id=?1 AND NOT EXISTS(
                    SELECT 1 FROM workspaces WHERE base_id=?1)",
                [&base],
            )? == 1
            {
                unused = Some(base);
            }
        }
        tx.commit()?;
        Ok((changed, unused))
    }
}

fn record_blobs(tx: &Transaction<'_>, id: &str, added: &Charges) -> Result<u64> {
    let mut insert = tx.prepare("INSERT INTO workspace_blobs VALUES (?,?,?)")?;
    let mut bytes = 0;
    for (blob, size) in added {
        insert.execute(params![id, blob.as_slice(), size])?;
        bytes += size;
    }
    Ok(bytes)
}

fn workspace(db: &Connection, id: &str, pinned: bool) -> Result<Workspace> {
    check_id(id)?;
    db.query_row(
        "SELECT base, head, expires, bytes FROM workspaces WHERE id=? AND (? OR expires>?)",
        params![id, pinned, now_ms()],
        |r| {
            Ok(Workspace {
                id: id.to_owned(),
                base: r.get(0)?,
                head: r.get(1)?,
                expires_at_ms: r.get(2)?,
                retained_bytes: r.get(3)?,
            })
        },
    )
    .optional()?
    .ok_or(Error::MissingWorkspace)
}

fn reserve_save(tx: &Transaction<'_>, id: &str) -> Result<()> {
    // Keep the name of a failed attempt until the next writer has removed
    // the unpublished ref. Even repeated cancellations use at most one row.
    if tx.execute(
        "INSERT INTO workspace_saves(workspace,revision) VALUES (?,?)
         ON CONFLICT(workspace) DO UPDATE SET abandoned=1 WHERE abandoned=1",
        params![id, Uuid::new_v4().to_string()],
    )? != 1
    {
        return Err(storage("unexpected active workspace save"));
    }
    Ok(())
}

pub(crate) fn reserve(tx: &Transaction<'_>, task: &Task) -> Result<()> {
    let Some(input) = &task.workspace else {
        return Ok(());
    };
    let ws = workspace(tx, &input.id, false)?;
    if input.save && ws.head != input.revision {
        return Err(Error::WorkspaceConflict("stale input revision".into()));
    }
    // A review always describes the original merge, including for HTTP callers.
    if input.save && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_trials WHERE workspace=? AND source_revision IS NOT NULL)",
        [&input.id], |r| r.get::<_, bool>(0),
    )? {
        return Err(Error::WorkspaceConflict("edit the original candidate and merge again".into()));
    }
    // Empty trees have zero logical bytes. Bound history independently.
    if input.save
        && tx.query_row(
            "SELECT count(*) FROM revisions WHERE workspace=?",
            [&input.id],
            |r| r.get::<_, usize>(0),
        )? >= 256
    {
        return Err(Error::WorkspaceLimit("256 revisions per workspace".into()));
    }
    let inserted = tx.execute(
        "INSERT INTO workspace_uses(task,workspace,revision,writer)
         SELECT ?1,workspace,id,?2 FROM revisions WHERE workspace=?3 AND id=?4
         ON CONFLICT(workspace) WHERE writer=1 DO NOTHING",
        params![task.id, input.save, input.id, input.revision],
    )?;
    if inserted == 0 {
        return Err(if input.save {
            Error::WorkspaceConflict("workspace already has a writer".into())
        } else {
            Error::MissingWorkspace
        });
    }
    if input.save {
        reserve_save(tx, &input.id)?;
    }
    Ok(())
}

pub(crate) fn finish(tx: &Transaction<'_>, task: &Task, added: &Charges) -> Result<()> {
    let Some(input) = &task.workspace else {
        return Ok(());
    };
    if task.state == TaskState::Completed {
        tx.execute("INSERT INTO workspace_cleanup VALUES (?)", [&task.id])?;
    }
    if task.state == TaskState::Completed && input.save {
        let saved = input
            .saved
            .as_ref()
            .ok_or_else(|| storage("missing staged revision"))?;
        if tx.execute(
            "DELETE FROM workspace_saves WHERE workspace=? AND revision=?",
            params![input.id, saved.revision],
        )? != 1
        {
            return Err(storage("lost provisional workspace revision"));
        }
        tx.execute(
            "INSERT INTO revisions VALUES (?,?,?,?)",
            params![input.id, saved.revision, input.revision, saved.tree],
        )?;
        let bytes = record_blobs(tx, &input.id, added)?;
        if tx.execute(
            "UPDATE workspaces SET head=?, bytes=bytes+? WHERE id=? AND head=?",
            params![saved.revision, bytes, input.id, input.revision],
        )? != 1
        {
            return Err(storage("workspace head changed under reserved writer"));
        }
    } else if input.save
        && tx.execute(
            "UPDATE workspace_saves SET abandoned=1 WHERE workspace=?",
            [&input.id],
        )? != 1
    {
        return Err(storage("lost workspace recovery record"));
    }
    if tx.execute(
        "DELETE FROM workspace_uses WHERE task=? AND workspace=? AND revision=? AND writer=?",
        params![task.id, input.id, input.revision, input.save],
    )? != 1
    {
        return Err(storage("lost workspace pin"));
    }
    Ok(())
}
