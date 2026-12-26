use serde::{Deserialize, Serialize};

use crate::{WorkspaceError, WorkspaceManager};

/// Outcome of evaluating and safely migrating legacy (file-only) snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyMigrationReport {
    pub ws_id: String,
    pub migrated_snapshots: Vec<String>,
    pub migrated_count: usize,
    pub unmigratable_git_legacy_snapshots: Vec<String>,
    pub previous_head_snapshot_id: Option<String>,
    pub new_head_snapshot_id: Option<String>,
    pub head_upgraded: bool,
    pub remaining_legacy_snapshots: Vec<String>,
}

impl WorkspaceManager {
    /// A file-only manifest cannot prove that no repository existed at capture time.
    /// Keep it read-only and offer a separate checkpoint of the current workspace.
    pub fn migrate_legacy_snapshots(
        &self,
        ws_id: &str,
    ) -> Result<LegacyMigrationReport, WorkspaceError> {
        let _lease = self.workspace_guard(ws_id, false)?;
        let ws = self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;

        let legacy_ids = self.store.db().list_legacy_snapshot_ids(ws_id)?;
        let mut report = LegacyMigrationReport {
            ws_id: ws_id.to_string(),
            previous_head_snapshot_id: ws.head_snapshot_id.clone(),
            new_head_snapshot_id: ws.head_snapshot_id.clone(),
            ..Default::default()
        };
        if legacy_ids.is_empty() {
            report.remaining_legacy_snapshots =
                self.store.db().list_legacy_snapshot_ids(ws_id)?;
            return Ok(report);
        }

        report.unmigratable_git_legacy_snapshots.clone_from(&legacy_ids);
        let remaining_before_head = legacy_ids;
        let head_still_legacy = ws
            .head_snapshot_id
            .as_deref()
            .map(|h| remaining_before_head.iter().any(|id| id == h))
            .unwrap_or(false);
        if head_still_legacy && ws.state == "active" && paths.work.is_dir() {
            let ck = self.checkpoint_inner(
                ws_id,
                Some("verified v2 checkpoint upgrading legacy head snapshot".to_string()),
            )?;
            report.new_head_snapshot_id = Some(ck.snapshot.snap_id);
            report.head_upgraded = true;
        }

        report.remaining_legacy_snapshots = self.store.db().list_legacy_snapshot_ids(ws_id)?;
        Ok(report)
    }
}
