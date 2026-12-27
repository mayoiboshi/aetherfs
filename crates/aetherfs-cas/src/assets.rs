//! Project-scoped immutable assets. Mounts and historical references are
//! independent of the CAS, so a checkpoint only needs to copy a few IDs.
use crate::{CasError, MetaDb};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS project_assets (
    asset_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE RESTRICT,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('file','directory')),
    digest TEXT NOT NULL,
    identity TEXT NOT NULL,
    file_count INTEGER NOT NULL,
    logical_bytes INTEGER NOT NULL,
    allocated_bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(project_id, name COLLATE NOCASE),
    UNIQUE(project_id, digest)
);
CREATE TABLE IF NOT EXISTS workspace_assets (
    ws_id TEXT NOT NULL REFERENCES workspaces(ws_id) ON DELETE CASCADE,
    asset_id TEXT NOT NULL REFERENCES project_assets(asset_id) ON DELETE RESTRICT,
    PRIMARY KEY(ws_id,asset_id)
);
CREATE TABLE IF NOT EXISTS snapshot_assets (
    snap_id TEXT NOT NULL REFERENCES snapshots(snap_id) ON DELETE CASCADE,
    asset_id TEXT NOT NULL REFERENCES project_assets(asset_id) ON DELETE RESTRICT,
    PRIMARY KEY(snap_id,asset_id)
);
CREATE INDEX IF NOT EXISTS workspace_assets_asset ON workspace_assets(asset_id);
CREATE INDEX IF NOT EXISTS snapshot_assets_asset ON snapshot_assets(asset_id);
CREATE TRIGGER IF NOT EXISTS asset_workspace_scope BEFORE INSERT ON workspace_assets
WHEN NOT EXISTS(SELECT 1 FROM workspaces w JOIN project_assets a ON a.project_id=w.project_id
                WHERE w.ws_id=NEW.ws_id AND a.asset_id=NEW.asset_id)
BEGIN SELECT RAISE(ABORT,'asset belongs to another project'); END;
CREATE TRIGGER IF NOT EXISTS asset_snapshot_scope BEFORE INSERT ON snapshot_assets
WHEN NOT EXISTS(SELECT 1 FROM snapshots s JOIN workspaces w ON s.ws_id=w.ws_id
                JOIN project_assets a ON a.project_id=w.project_id
                WHERE s.snap_id=NEW.snap_id AND a.asset_id=NEW.asset_id)
BEGIN SELECT RAISE(ABORT,'asset snapshot belongs to another project'); END;
"#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectAsset {
    pub asset_id: String,
    pub project_id: String,
    /// Stable component of inputs/<name>. Never replace this with display text.
    pub name: String,
    /// Effective catalog title (defaults to the mount name).
    #[serde(default)]
    pub display_name: String,
    pub kind: String,
    pub digest: String,
    #[serde(skip)]
    pub identity: String,
    pub file_count: u64,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub created_at: String,
    pub workspace_count: u64,
    pub snapshot_count: u64,
}

const SELECT: &str = "SELECT a.asset_id,a.project_id,a.name,a.kind,a.digest,a.identity,
    a.file_count,a.logical_bytes,a.allocated_bytes,a.created_at,
    (SELECT count(*) FROM workspace_assets w WHERE w.asset_id=a.asset_id),
    (SELECT count(*) FROM snapshot_assets s WHERE s.asset_id=a.asset_id)";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectAsset> {
    Ok(ProjectAsset {
        asset_id: r.get(0)?,
        project_id: r.get(1)?,
        name: r.get(2)?,
        kind: r.get(3)?,
        digest: r.get(4)?,
        identity: r.get(5)?,
        file_count: r.get(6)?,
        logical_bytes: r.get(7)?,
        allocated_bytes: r.get(8)?,
        created_at: r.get(9)?,
        workspace_count: r.get(10)?,
        snapshot_count: r.get(11)?,
        display_name: r.get(12)?,
    })
}

impl MetaDb {
    /// Optional catalog extension. Plain v5 registries need no upgrade or write
    /// on open. Older hosts keep using project_assets.name and the same IDs.
    fn asset_select(&self) -> Result<String, CasError> {
        let has_titles: bool = self.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='asset_display_names')",
            [], |r| r.get(0),
        )?;
        let source = if has_titles {
            "COALESCE(t.display_name,a.name) FROM project_assets a
             LEFT JOIN asset_display_names t ON t.asset_id=a.asset_id"
        } else {
            "a.name FROM project_assets a"
        };
        Ok(format!("{SELECT}, {source}"))
    }

    /// Only named assets need a row. Deleting the asset retires the title,
    /// never the other way around. The project lock serializes user edits.
    pub fn set_asset_display_name(
        &self,
        project: &str,
        id: &str,
        display_name: Option<&str>,
    ) -> Result<(), CasError> {
        let tx = self.write_transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS asset_display_names (
                asset_id TEXT PRIMARY KEY REFERENCES project_assets(asset_id) ON DELETE CASCADE,
                display_name TEXT NOT NULL CHECK(length(display_name)>0)
             ) WITHOUT ROWID;",
        )?;
        let affected = if let Some(name) = display_name {
            tx.execute(
                "INSERT INTO asset_display_names(asset_id,display_name)
                 SELECT asset_id,?3 FROM project_assets WHERE project_id=?1 AND asset_id=?2
                 ON CONFLICT(asset_id) DO UPDATE SET display_name=excluded.display_name",
                params![project, id, name],
            )?
        } else {
            tx.execute(
                "DELETE FROM asset_display_names WHERE asset_id=?2
                 AND EXISTS (SELECT 1 FROM project_assets WHERE project_id=?1 AND asset_id=?2)",
                [project, id],
            )?
        };
        if affected != 1 {
            return Err(CasError::NotFound(format!(
                "asset {id} in project {project}"
            )));
        }
        tx.commit()?;
        Ok(())
    }

    fn assets_matching(&self, filter: &str, key: &str) -> Result<Vec<ProjectAsset>, CasError> {
        let mut stmt = self.connection().prepare(&format!(
            "{} WHERE {filter} ORDER BY a.name,a.asset_id",
            self.asset_select()?
        ))?;
        let rows = stmt.query_map([key], row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn project_assets(&self, project: &str) -> Result<Vec<ProjectAsset>, CasError> {
        self.assets_matching("a.project_id=?1", project)
    }
    pub fn workspace_assets(&self, ws: &str) -> Result<Vec<ProjectAsset>, CasError> {
        self.assets_matching(
            "a.asset_id IN (SELECT asset_id FROM workspace_assets WHERE ws_id=?1)",
            ws,
        )
    }
    /// Includes unmounted assets retained only by older checkpoints. Do not
    /// materialize manifests or read a single file from the asset library.
    pub fn workspace_asset_references(&self, ws: &str) -> Result<(bool, bool), CasError> {
        Ok(self.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_assets WHERE ws_id=?1),
                    EXISTS(SELECT 1 FROM snapshots s JOIN snapshot_assets a ON a.snap_id=s.snap_id
                           WHERE s.ws_id=?1)",
            [ws],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }
    pub fn snapshot_assets(&self, snap: &str) -> Result<Vec<ProjectAsset>, CasError> {
        self.assets_matching(
            "a.asset_id IN (SELECT asset_id FROM snapshot_assets WHERE snap_id=?1)",
            snap,
        )
    }
    pub fn get_asset(&self, id: &str) -> Result<Option<ProjectAsset>, CasError> {
        Ok(self
            .connection()
            .query_row(
                &format!("{} WHERE a.asset_id=?1", self.asset_select()?),
                [id],
                row,
            )
            .optional()?)
    }
    pub fn insert_asset(&self, a: &ProjectAsset) -> Result<(), CasError> {
        self.connection().execute("INSERT INTO project_assets
            (asset_id,project_id,name,kind,digest,identity,file_count,logical_bytes,allocated_bytes,created_at)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![
            a.asset_id,a.project_id,a.name,a.kind,a.digest,a.identity,a.file_count,
            a.logical_bytes,a.allocated_bytes,a.created_at])?;
        Ok(())
    }
    /// Change only the device/inode identity and allocation after verifying
    /// the entire offline restore against the existing immutable digest.
    pub fn rebind_verified_asset(&self, a: &ProjectAsset) -> Result<bool, CasError> {
        Ok(self.connection().execute(
            "UPDATE project_assets SET identity=?1,allocated_bytes=?2
             WHERE project_id=?3 AND asset_id=?4 AND digest=?5",
            params![
                a.identity,
                a.allocated_bytes,
                a.project_id,
                a.asset_id,
                a.digest
            ],
        )? == 1)
    }
    pub fn remove_asset(&self, project: &str, id: &str) -> Result<bool, CasError> {
        Ok(self.connection().execute(
            "DELETE FROM project_assets WHERE project_id=?1 AND asset_id=?2",
            [project, id],
        )? == 1)
    }
    pub fn set_asset_mounted(&self, ws: &str, id: &str, mounted: bool) -> Result<(), CasError> {
        let sql = if mounted {
            "INSERT OR IGNORE INTO workspace_assets(ws_id,asset_id) VALUES (?1,?2)"
        } else {
            "DELETE FROM workspace_assets WHERE ws_id=?1 AND asset_id=?2"
        };
        self.connection().execute(sql, [ws, id])?;
        Ok(())
    }
    // Called inside the workspace restore transaction, or on a new workspace
    // that has not yet been published by its spawn journal.
    pub fn restore_asset_bindings(&self, ws: &str, snap: &str) -> Result<(), CasError> {
        self.connection()
            .execute("DELETE FROM workspace_assets WHERE ws_id=?1", [ws])?;
        self.connection().execute(
            "INSERT INTO workspace_assets(ws_id,asset_id)
            SELECT ?1,asset_id FROM snapshot_assets WHERE snap_id=?2",
            [ws, snap],
        )?;
        Ok(())
    }
}

impl MetaDb {
    pub fn asset_history(
        &self,
        ws: &str,
    ) -> Result<std::collections::BTreeMap<String, Vec<String>>, CasError> {
        let mut map = std::collections::BTreeMap::<String, Vec<String>>::new();
        let mut stmt = self.connection().prepare(
            "SELECT sa.snap_id,sa.asset_id FROM snapshots s JOIN snapshot_assets sa ON sa.snap_id=s.snap_id
             WHERE s.ws_id=?1 ORDER BY sa.snap_id,sa.asset_id")?;
        for row in stmt.query_map([ws], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (id, asset) = row?;
            map.entry(id).or_default().push(asset);
        }
        Ok(map)
    }
}
