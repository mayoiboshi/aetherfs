//! One durable decision for the entire project. The fixed manifest is saved
//! before the first rename. Cleanup only uses identity-checked quarantine slots.
use aetherfs_apfs::{fsync_dir, remove_tree_force};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use std::{fs, io};

use crate::db::now_rfc3339;
use crate::{AetherHome, CasError, MetaDb, ProjectRecord, RepairReport};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS project_deletions(
    batch_id TEXT PRIMARY KEY, project_id TEXT NOT NULL, committed INTEGER NOT NULL,
    terminal INTEGER NOT NULL, updated_at TEXT NOT NULL, record TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS one_project_deletion
  ON project_deletions(project_id) WHERE terminal=0 AND committed=0;
CREATE INDEX IF NOT EXISTS project_deletion_status ON project_deletions(terminal,updated_at);
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    Preparing,
    CommittedPendingCleanup,
    Completed,
    Restored,
    NeedsReview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberProgress {
    pub ws_id: String,
    pub progress: String,
    #[serde(default)]
    pub issue: Option<BatchIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchIssue {
    pub stage: String,
    pub reason: String,
    pub original: Option<PathBuf>,
    pub quarantine: Option<PathBuf>,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchReceipt {
    pub batch_id: String,
    pub project_id: String,
    pub name: String,
    pub committed: bool,
    pub status: BatchStatus,
    pub items: Vec<MemberProgress>,
    pub updated_at: String,
    pub problem: Option<String>,
}

impl BatchReceipt {
    pub fn terminal(&self) -> bool {
        matches!(self.status, BatchStatus::Completed | BatchStatus::Restored)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Identity {
    device: u64,
    inode: u64,
    created_ns: u64,
}

fn ambiguous() -> CasError {
    CasError::Journal(
        "Project deletion path has a different identity. Preserve both paths for review.".into(),
    )
}
pub(crate) fn identity(path: &Path) -> Result<Option<Identity>, CasError> {
    match path.symlink_metadata() {
        Ok(m) => {
            let birth = m
                .created()
                .map_err(|e| CasError::io(path, e))?
                .duration_since(UNIX_EPOCH)
                .map_err(|_| ambiguous())?;
            Ok(Some(Identity {
                device: m.dev(),
                inode: m.ino(),
                created_ns: birth.as_nanos() as u64,
            }))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CasError::io(path, e)),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OwnedPath {
    path: PathBuf,
    identity: Identity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeletionMember {
    ws_id: String,
    #[serde(default)]
    seal: Option<crate::TreeSeal>,
    #[serde(default)]
    cleanup_started: bool,
    roots: Vec<OwnedPath>,
    links: Vec<OwnedPath>,
}

fn component(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn valid_root(home: &AetherHome, ws: &str, path: &Path) -> bool {
    if path == home.workspaces_dir().join(ws) {
        return true;
    }
    let Some(name) = path.file_name().and_then(|v| v.to_str()) else {
        return false;
    };
    (path.parent() == Some(home.deliveries_dir().as_path())
        && name.starts_with("del-")
        && component(name))
        || (path.parent() == Some(home.views_dir().as_path())
            && name.starts_with(&format!("{ws}-")))
}
fn owned_link(home: &AetherHome, id: &str, path: &Path) -> bool {
    let Ok(target) = fs::read_link(path) else {
        return false;
    };
    let root = home.workspaces_dir().join(id);
    target == root || target == root.join("work")
}

impl DeletionMember {
    pub fn capture(
        home: &AetherHome,
        id: &str,
        sidecars: Vec<PathBuf>,
        shortcuts: Vec<PathBuf>,
        seal: crate::TreeSeal,
    ) -> Result<Self, CasError> {
        if !component(id) {
            return Err(ambiguous());
        }
        let mut roots = Vec::new();
        let mut links = Vec::new();
        for path in std::iter::once(home.workspaces_dir().join(id)).chain(sidecars) {
            if !valid_root(home, id, &path) {
                return Err(ambiguous());
            }
            if let Some(identity) = identity(&path)? {
                if !path
                    .symlink_metadata()
                    .map_err(|e| CasError::io(&path, e))?
                    .is_dir()
                {
                    return Err(ambiguous());
                }
                roots.push(OwnedPath { path, identity });
            }
        }
        for path in shortcuts {
            if owned_link(home, id, &path)
                && let Some(identity) = identity(&path)?
            {
                links.push(OwnedPath { path, identity });
            }
        }
        Ok(Self {
            ws_id: id.into(),
            seal: Some(seal),
            cleanup_started: false,
            roots,
            links,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeletionBatch {
    receipt: BatchReceipt,
    project_created: String,
    #[serde(default)]
    repositories: Vec<crate::ProjectRepoRecord>,
    members: Vec<DeletionMember>,
}

impl DeletionBatch {
    fn validate(&self, home: &AetherHome) -> Result<(), CasError> {
        if !self.receipt.batch_id.starts_with("del-project-")
            || !component(&self.receipt.batch_id)
            || self.members.len() != self.receipt.items.len()
            || self.members.windows(2).any(|p| p[0].ws_id >= p[1].ws_id)
        {
            return Err(ambiguous());
        }
        for (item, member) in self.receipt.items.iter().zip(&self.members) {
            if !component(&member.ws_id)
                || member.ws_id != item.ws_id
                || member
                    .roots
                    .iter()
                    .any(|r| !valid_root(home, &member.ws_id, &r.path))
            {
                return Err(ambiguous());
            }
        }
        Ok(())
    }
    fn slot(&self, home: &AetherHome, i: usize, j: usize) -> PathBuf {
        home.quarantine_dir()
            .join(format!("{}-{i}-{j}", self.receipt.batch_id))
    }

    fn persist(&mut self, conn: &rusqlite::Connection) -> Result<(), CasError> {
        self.receipt.updated_at = now_rfc3339();
        let r = &self.receipt;
        if conn.execute(
            "UPDATE project_deletions SET committed=?2, terminal=?3, updated_at=?4,record=?5
            WHERE batch_id=?1 AND terminal=0 AND committed<=?2",
            params![
                r.batch_id,
                r.committed,
                r.terminal(),
                r.updated_at,
                serde_json::to_string(&self)?
            ],
        )? != 1
        {
            return Err(CasError::Journal("Project deletion state changed".into()));
        }
        Ok(())
    }

    /// No directory is unlinked until the transaction has durably committed.
    pub fn stage(&mut self, home: &AetherHome, db: &MetaDb, i: usize) -> Result<(), CasError> {
        for (j, entry) in self.members[i].roots.iter().enumerate() {
            let slot = self.slot(home, i, j);
            if identity(&entry.path)?.as_ref() != Some(&entry.identity)
                || identity(&slot)?.is_some()
            {
                return Err(ambiguous());
            }
            rename(&entry.path, &slot)?;
        }
        self.receipt.items[i].progress = "staged".into();
        self.persist(db.connection())
    }

    pub fn commit(
        &mut self,
        home: &AetherHome,
        db: &MetaDb,
        verify_copies: impl FnOnce() -> bool,
    ) -> Result<(), CasError> {
        self.validate(home)?;
        // External editors need not hold our lease. Re-read the staged trees
        // after the last rename, outside SQLite's single-writer section.
        for (i, m) in self.members.iter().enumerate() {
            let q = self.slot(home, i, 0);
            if m.roots
                .first()
                .is_none_or(|r| r.path != home.workspaces_dir().join(&m.ws_id))
                || !m.seal.as_ref().ok_or_else(ambiguous)?.matches(&q)?
            {
                return Err(CasError::Journal(
                    "Workspace contents changed after review".into(),
                ));
            }
        }
        if !verify_copies() {
            return Err(CasError::Journal(
                "Independent copies changed before commit".into(),
            ));
        }
        let tx = db.unchecked_transaction()?;
        // Obtain SQLite's writer lease before checking the complete membership.
        self.persist(&tx)?;
        let mut statement =
            tx.prepare("SELECT ws_id FROM workspaces WHERE project_id=?1 ORDER BY ws_id")?;
        let ids = statement
            .query_map([&self.receipt.project_id], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        if !ids.iter().eq(self.members.iter().map(|m| &m.ws_id))
            || db.list_project_repos(&self.receipt.project_id)? != self.repositories
            || !db.project_assets(&self.receipt.project_id)?.is_empty()
            || self.receipt.items.iter().any(|r| r.progress != "staged")
        {
            return Err(CasError::Journal(
                "Project membership changed before commit".into(),
            ));
        }
        for (i, m) in self.members.iter().enumerate() {
            for (j, r) in m.roots.iter().enumerate() {
                if identity(&self.slot(home, i, j))?.as_ref() != Some(&r.identity)
                    || identity(&r.path)?.is_some()
                {
                    return Err(ambiguous());
                }
            }
            if !MetaDb::remove_workspace_rows(&tx, &m.ws_id)? {
                return Err(ambiguous());
            }
        }
        tx.execute(
            "DELETE FROM project_repos WHERE project_id=?1",
            [&self.receipt.project_id],
        )?;
        if tx.execute(
            "DELETE FROM projects WHERE project_id=?1 AND created_at=?2",
            params![self.receipt.project_id, self.project_created],
        )? != 1
        {
            return Err(ambiguous());
        }
        self.receipt.committed = true;
        self.receipt.status = BatchStatus::CommittedPendingCleanup;
        self.persist(&tx)?;
        tx.commit()?;
        Ok(())
    }
}

fn rename(from: &Path, to: &Path) -> Result<(), CasError> {
    fs::rename(from, to).map_err(|e| CasError::io(from, e))?;
    fsync_dir(from.parent().ok_or_else(ambiguous)?)?;
    fsync_dir(to.parent().ok_or_else(ambiguous)?)?;
    Ok(())
}

impl MetaDb {
    pub fn start_project_deletion(
        &self,
        home: &AetherHome,
        id: &str,
        project: &ProjectRecord,
        repositories: Vec<crate::ProjectRepoRecord>,
        members: Vec<DeletionMember>,
    ) -> Result<DeletionBatch, CasError> {
        let r = BatchReceipt {
            batch_id: id.into(),
            project_id: project.project_id.clone(),
            name: project.name.clone(),
            committed: false,
            status: BatchStatus::Preparing,
            items: members
                .iter()
                .map(|m| MemberProgress {
                    ws_id: m.ws_id.clone(),
                    progress: "pending".into(),
                    issue: None,
                })
                .collect(),
            updated_at: now_rfc3339(),
            problem: None,
        };
        let batch = DeletionBatch {
            receipt: r,
            project_created: project.created_at.clone(),
            repositories,
            members,
        };
        batch.validate(home)?;
        self.connection().execute("INSERT INTO project_deletions(batch_id,project_id,committed,terminal,updated_at,record)
            VALUES(?1,?2,0,0,?3,?4)",params![id,project.project_id,batch.receipt.updated_at,serde_json::to_string(&batch)?])?;
        Ok(batch)
    }

    fn load_batch(&self, id: &str) -> Result<DeletionBatch, CasError> {
        let (record,committed,project,terminal):(String,bool,String,bool)=self.connection()
            .query_row("SELECT record,committed,project_id,terminal FROM project_deletions WHERE batch_id=?1",[id],
                |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).optional()?
            .ok_or_else(||CasError::NotFound(id.into()))?;
        let b: DeletionBatch = serde_json::from_str(&record)?;
        if b.receipt.batch_id != id
            || b.receipt.project_id != project
            || b.receipt.committed != committed
            || b.receipt.terminal() != terminal
        {
            return Err(ambiguous());
        }
        Ok(b)
    }

    pub fn project_deletions(
        &self,
        id: Option<&str>,
        pending: bool,
    ) -> Result<Vec<BatchReceipt>, CasError> {
        let mut stmt=self.connection().prepare("SELECT batch_id FROM project_deletions
            WHERE (?1 IS NULL OR batch_id=?1) AND (?2=0 OR terminal=0) ORDER BY updated_at DESC,batch_id")?;
        let ids = stmt.query_map(params![id, pending], |r| r.get::<_, String>(0))?;
        ids.map(|v| Ok(self.load_batch(&v?)?.receipt)).collect()
    }

    pub fn unfinished_project_deletion(&self, project: &str) -> Result<bool, CasError> {
        Ok(self.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM project_deletions
            WHERE project_id=?1 AND committed=0 AND terminal=0)",
            [project],
            |r| r.get(0),
        )?)
    }

    /// Always read back the durable decision, including after a SQLite commit error.
    pub fn resolve_project_deletion(
        &self,
        home: &AetherHome,
        id: &str,
        before_cleanup: impl Fn(usize) -> Result<(), CasError>,
    ) -> Result<BatchReceipt, CasError> {
        let mut batch = self.load_batch(id)?;
        if batch.receipt.terminal() {
            return Ok(batch.receipt);
        }
        batch.validate(home)?;
        let committed = batch.receipt.committed;
        let done = if committed { "cleaned" } else { "restored" };
        let mut problem = None;
        for i in 0..batch.members.len() {
            if batch.receipt.items[i].progress == done {
                continue;
            }
            let mut slot = 0;
            let mut reason = None;
            let result = (|| -> Result<(), CasError> {
                if committed {
                    before_cleanup(i)?;
                    if !batch.members[i].cleanup_started {
                        let q = batch.slot(home, i, 0);
                        let member = &batch.members[i];
                        let Some(seal) = member.seal.as_ref() else {
                            reason = Some("legacy_unverified");
                            return Err(ambiguous());
                        };
                        if identity(&q)?.as_ref() != member.roots.first().map(|r| &r.identity) {
                            return Err(ambiguous());
                        }
                        if !seal.matches(&q)? {
                            reason = Some("content_changed");
                            return Err(ambiguous());
                        }
                        batch.members[i].cleanup_started = true;
                        batch.persist(self.connection())?;
                    }
                }
                let entry = &batch.members[i];
                for (j, root) in entry.roots.iter().enumerate() {
                    slot = j;
                    let q = batch.slot(home, i, j);
                    let staged = identity(&q)?;
                    if let Some(pin) = &staged
                        && pin != &root.identity
                    {
                        return Err(ambiguous());
                    }
                    if committed {
                        // Never look for a replacement at the old live path.
                        if staged.is_some() {
                            remove_tree_force(&q)?;
                            fsync_dir(&home.quarantine_dir())?;
                        }
                    } else {
                        match (staged, identity(&root.path)?) {
                            (Some(_), None) => rename(&q, &root.path)?,
                            (None, Some(found)) if found == root.identity => (),
                            _ => return Err(ambiguous()),
                        }
                    }
                }
                if committed && self.get_workspace(&entry.ws_id)?.is_none() {
                    for link in &entry.links {
                        if identity(&link.path)?.as_ref() == Some(&link.identity)
                            && owned_link(home, &entry.ws_id, &link.path)
                        {
                            fs::remove_file(&link.path).map_err(|e| CasError::io(&link.path, e))?;
                            if let Some(parent) = link.path.parent() {
                                fsync_dir(parent)?;
                            }
                        }
                    }
                }
                Ok(())
            })();
            match result {
                Ok(()) => {
                    batch.receipt.items[i].progress = done.into();
                    batch.receipt.items[i].issue = None;
                }
                Err(err) => {
                    let manual = matches!(err, CasError::Journal(_)) || !committed;
                    let state = if manual {
                        "needs_review"
                    } else {
                        "pending_cleanup"
                    };
                    let reason = reason.unwrap_or(match err {
                        CasError::Journal(_) => "identity_changed",
                        CasError::Db(_) => "database_write_failed",
                        _ => "filesystem_error",
                    });
                    let original = batch.members[i]
                        .roots
                        .get(slot)
                        .and_then(|r| r.path.strip_prefix(home.root()).ok().map(Path::to_owned));
                    let quarantine = batch
                        .slot(home, i, slot)
                        .strip_prefix(home.root())
                        .ok()
                        .map(Path::to_owned);
                    batch.receipt.items[i].issue = Some(BatchIssue {
                        stage: if committed { "cleanup" } else { "restore" }.into(),
                        reason: reason.into(),
                        original,
                        quarantine,
                        action: if manual {
                            "preserve_and_review"
                        } else {
                            "retry_repair"
                        }
                        .into(),
                    });
                    batch.receipt.items[i].progress = state.into();
                    if problem.is_none() || manual {
                        problem = Some((state, batch.members[i].ws_id.clone(), manual));
                    }
                }
            }
            // Never stop restoring the remaining original directories because
            // a progress update failed. Persist the whole decision once more
            // at the end. Slot identities also make a failed final write retryable.
            if let Err(error) = batch.persist(self.connection())
                && committed
            {
                return Err(error);
            }
        }
        batch.receipt.problem = problem.as_ref().map(|(why, ws, _)| format!("{ws}: {why}"));
        batch.receipt.status = match problem {
            Some((_, _, true)) => BatchStatus::NeedsReview,
            Some(_) => BatchStatus::CommittedPendingCleanup,
            None if committed => BatchStatus::Completed,
            None => BatchStatus::Restored,
        };
        batch.persist(self.connection())?;
        Ok(batch.receipt)
    }

    pub(crate) fn repair_project_deletions(
        &self,
        home: &AetherHome,
        report: &mut RepairReport,
    ) -> Result<(), CasError> {
        for batch in self.project_deletions(None, true)? {
            report.scanned += 1;
            match self.resolve_project_deletion(home, &batch.batch_id, |_| Ok(())) {
                Ok(r) if r.status == BatchStatus::Completed => report.completed += 1,
                Ok(r) if r.status == BatchStatus::Restored => report.restored += 1,
                Ok(r) => report.errors.push(format!(
                    "{}: {:?}. Inspect with afs project deletions --id {}",
                    r.batch_id, r.problem, r.batch_id
                )),
                Err(e) => report.errors.push(format!("{}: {e}", batch.batch_id)),
            }
        }
        Ok(())
    }
}
