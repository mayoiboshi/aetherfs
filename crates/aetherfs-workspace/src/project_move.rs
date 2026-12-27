use aetherfs_cas::CasError;
use serde::{Deserialize, Serialize};

use crate::git_util::{now_rfc3339, validate_component};
use crate::{WorkspaceError, WorkspaceManager};

/// Membership and the resulting defaults. A dry run returns the same projection
/// as an execution, but never mutates a project or a workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMove {
    pub ws_id: String,
    pub from_project_id: Option<String>,
    pub to_project_id: String,
    pub source_default_ws_id: Option<String>,
    pub target_default_ws_id: Option<String>,
    pub changed: bool,
    pub dry_run: bool,
}

impl WorkspaceManager {
    /// Move membership only. Worktrees, repository origins, shortcuts, snapshot
    /// lineage and deliveries are keyed by the permanent workspace ID.
    /// An empty expected source denotes a workspace without a project.
    pub fn move_workspace(
        &self,
        id: &str,
        to: &str,
        expected_source: Option<&str>,
        dry_run: bool,
    ) -> Result<WorkspaceMove, WorkspaceError> {
        validate_component(to, "target project ID")?;
        let _lease = self.workspace_guard(id, true)?;
        let db = self.store.db();
        let from = self.get_workspace(id)?.project_id;
        let missing = || WorkspaceError::NotFound(format!("project `{to}` not found"));
        if db.get_project(to)?.is_none() {
            return Err(missing());
        }
        // Project deletion takes these same non-blocking leases, including
        // when detaching children without taking individual workspace leases.
        let _target = self.asset_lock(to)?;
        let _source = from
            .as_deref()
            .filter(|src| *src != to)
            .map(|src| self.asset_lock(src))
            .transpose()?;
        let tx = if dry_run {
            db.unchecked_transaction()?
        } else {
            db.write_transaction()?
        };
        let mut ws = self.get_workspace(id)?;
        if ws.project_id != from
            || expected_source.is_some_and(|s| s != from.as_deref().unwrap_or(""))
        {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_PROJECT_CHANGED",
                message: "The workspace no longer belongs to the expected project".into(),
                recovery: "Refresh the workspace and check its current project before moving it."
                    .into(),
                next_command: Some(format!("afs context --ws {id} --json")),
            });
        }
        let mut target = db.get_project(to)?.ok_or_else(missing)?;
        let mut source = from
            .as_deref()
            .map(|p| db.get_project(p))
            .transpose()?
            .flatten();
        let changed = from.as_deref() != Some(to);
        if changed {
            let (mounted, historical) = db.workspace_asset_references(id)?;
            if mounted || historical {
                return Err(WorkspaceError::PolicyRefusal {
                    code: if historical {
                        "WORKSPACE_ASSET_HISTORY"
                    } else {
                        "WORKSPACE_ASSETS_MOUNTED"
                    },
                    message: if historical {
                        "A checkpoint still refers to this project's shared assets".into()
                    } else {
                        "This workspace has mounted project assets".into()
                    },
                    recovery: if historical {
                        "Keep this history in its original project. Unmounting live inputs cannot move historical references.".into()
                    } else {
                        "Review and unmount the shared inputs before moving this workspace.".into()
                    },
                    next_command: Some(format!("afs status --ws {id} --json")),
                });
            }
            if let Some(p) = &mut source
                && p.default_ws_id.as_deref() == Some(id)
            {
                p.default_ws_id = db.next_project_workspace(&p.project_id, id)?;
            }
            if target.default_ws_id.is_none() {
                target.default_ws_id = Some(id.to_owned());
            }
            if !dry_run {
                let now = now_rfc3339();
                ws.project_id = Some(to.to_owned());
                ws.updated_at = now.clone();
                db.update_workspace(&ws)?;
                if let Some(p) = &mut source {
                    p.updated_at = now.clone();
                    db.update_project(p)?;
                }
                target.updated_at = now;
                db.update_project(&target)?;
            }
        }
        tx.commit().map_err(CasError::from)?;
        Ok(WorkspaceMove {
            ws_id: id.to_owned(),
            from_project_id: from,
            to_project_id: to.to_owned(),
            source_default_ws_id: source.and_then(|p| p.default_ws_id),
            target_default_ws_id: target.default_ws_id,
            changed,
            dry_run,
        })
    }
}
