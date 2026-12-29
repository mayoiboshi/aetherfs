//! Hold the fixed child leases across the final review and batch decision.
use super::confirm_current;
use crate::git_util::random_hex;
use crate::{DeleteProjectPreflight, DeleteProjectResult, WorkspaceError, WorkspaceManager};

impl WorkspaceManager {
    pub fn project_delete(
        &self,
        project_id: &str,
        delete_workspaces: bool,
        force: bool,
    ) -> Result<DeleteProjectResult, WorkspaceError> {
        self.project_delete_checked(project_id, delete_workspaces, force, None)
    }

    pub fn grouping_preflight(&self, id: &str) -> Result<crate::ProjectDetail, WorkspaceError> {
        self.check_pending_deletion(id)?;
        let detail = self.project_show(id)?;
        for ws in &detail.workspaces {
            self.check_unfinished(&ws.ws_id)?;
        }
        Ok(detail)
    }

    pub fn project_delete_preflight(
        &self,
        id: &str,
    ) -> Result<DeleteProjectPreflight, WorkspaceError> {
        let _maintenance = self.home().maintenance_guard(false)?;
        let detail = self.grouping_preflight(id)?;
        self.project_check(&detail, false)
    }

    fn project_check(
        &self,
        detail: &crate::ProjectDetail,
        locked: bool,
    ) -> Result<DeleteProjectPreflight, WorkspaceError> {
        let mut ids: Vec<_> = detail.workspaces.iter().map(|w| &w.ws_id).collect();
        ids.sort();
        let workspaces = ids
            .into_iter()
            .map(|id| self.deletion_check(id, locked))
            .collect::<Result<Vec<_>, _>>()?;
        let busy = workspaces.iter().any(|w| w.busy);
        let complete = workspaces.iter().all(|w| w.verification_complete);
        let mut report = DeleteProjectPreflight {
            repositories: detail.repos.clone(),
            delete_workspaces: true,
            project_id: detail.project.project_id.clone(),
            name: detail.project.name.clone(),
            asset_count: detail.assets.len(),
            busy,
            requires_force: complete
                && !busy
                && detail.assets.is_empty()
                && workspaces.iter().any(|w| w.requires_force),
            can_delete_directly: detail.assets.is_empty()
                && workspaces.iter().all(|w| w.can_delete_directly),
            workspaces,
            confirmation: String::new(),
        };
        if complete && !busy && detail.assets.is_empty() {
            report.confirmation =
                aetherfs_cas::hash_bytes(&serde_json::to_vec(&(&detail.project, &report))?);
        }
        Ok(report)
    }

    pub fn project_delete_checked(
        &self,
        project_id: &str,
        delete_workspaces: bool,
        force: bool,
        expected: Option<&str>,
    ) -> Result<DeleteProjectResult, WorkspaceError> {
        self.execute_project_deletion(
            project_id,
            delete_workspaces,
            force,
            expected,
            |_, _| Ok(()),
        )
    }

    pub(crate) fn execute_project_deletion(
        &self,
        project_id: &str,
        delete_workspaces: bool,
        force: bool,
        expected: Option<&str>,
        observe: impl Fn(&str, usize) -> Result<(), aetherfs_cas::CasError>,
    ) -> Result<DeleteProjectResult, WorkspaceError> {
        let _maintenance = self.home().maintenance_guard(false)?;
        let _library = self.asset_lock(project_id)?;
        let detail = self.grouping_preflight(project_id)?;
        if !self.store.db().project_assets(project_id)?.is_empty() {
            return Err(WorkspaceError::PolicyRefusal {
                code: "PROJECT_HAS_ASSETS",
                message: "Project still owns a shared asset library".into(),
                recovery: "Review all mounts and checkpoint references before removing assets and the project".into(),
                next_command: Some(format!("afs asset list --project {project_id}")),
            });
        }
        if delete_workspaces {
            let mut ids: Vec<_> = detail.workspaces.iter().map(|c| c.ws_id.as_str()).collect();
            ids.sort();
            // Hold all child leases through the final removal. A writer cannot enter
            // a later sibling after its preflight and cause a partial cascade.
            let _leases = ids
                .iter()
                .map(|id| self.delete_guard(id))
                .collect::<Result<Vec<_>, _>>()?;
            let check = self.project_check(&detail, true)?;
            confirm_current(expected, &check.confirmation)?;
            for w in &check.workspaces {
                Self::require_clean(w, force)?;
            }
            let db = self.store.db();
            let home = self.home();
            let members = ids
                .iter()
                .zip(&check.workspaces)
                .map(|(id, preview)| -> Result<_, WorkspaceError> {
                    let mut paths = self.workspace_view_paths(id)?;
                    paths.extend(
                        db.list_delivery_ids_for_workspace(id)?
                            .into_iter()
                            .map(|d| home.delivery_dir(&d)),
                    );
                    Ok(aetherfs_cas::DeletionMember::capture(
                        home,
                        id,
                        paths,
                        crate::links::deletion_links(home, id),
                        preview.seal.clone().ok_or_else(|| {
                            WorkspaceError::UsageError("Incomplete removal preview".into())
                        })?,
                    )?)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let batch_id = format!("del-project-{}", random_hex(12));
            let mut batch = db.start_project_deletion(
                home,
                &batch_id,
                &detail.project,
                detail.repos.clone(),
                members,
            )?;
            let attempted = (|| -> Result<(), aetherfs_cas::CasError> {
                for i in 0..ids.len() {
                    observe("before-move", i)?;
                    batch.stage(home, db, i)?;
                    observe("moved", i)?;
                }
                observe("before-commit", ids.len())?;
                batch.commit(home, db, || {
                    check
                        .workspaces
                        .iter()
                        .all(|w| w.copies.still_present(self, &w.ws_id))
                })?;
                observe("committed", ids.len())?;
                Ok(())
            })();
            let receipt = db
                .resolve_project_deletion(home, &batch_id, |i| observe("cleanup", i))
                .map_err(|e| WorkspaceError::PolicyRefusal {
                    code: "PROJECT_DELETE_RECOVERY_PENDING",
                    message: format!("Batch {batch_id} requires recovery: {e}"),
                    recovery: "Check the durable decision before running afs repair.".into(),
                    next_command: Some(format!("afs project deletions --id {batch_id}")),
                })?;
            if !receipt.committed {
                let restored = receipt.status == aetherfs_cas::BatchStatus::Restored;
                return Err(WorkspaceError::PolicyRefusal {
                    code: if restored {
                        "PROJECT_DELETE_RESTORED"
                    } else {
                        "PROJECT_DELETE_NEEDS_REVIEW"
                    },
                    message: format!(
                        "Batch {batch_id} did not commit ({:?}): {}",
                        receipt.status,
                        attempted.err().map(|e| e.to_string()).unwrap_or_default()
                    ),
                    recovery: if restored {
                        "All workspace directories were restored. Resolve the cause before retrying.".into()
                    } else {
                        "Preserve both paths and review the batch before running afs repair.".into()
                    },
                    next_command: Some(format!("afs project deletions --id {batch_id}")),
                });
            }
            return Ok(DeleteProjectResult {
                project_id: project_id.into(),
                name: detail.project.name,
                detached_workspaces: Vec::new(),
                deleted_workspaces: ids.into_iter().map(str::to_owned).collect(),
                batch: Some(receipt),
            });
        }
        let detached_workspaces = self.store.db().delete_project(project_id)?;
        Ok(DeleteProjectResult {
            project_id: project_id.into(),
            name: detail.project.name,
            detached_workspaces,
            deleted_workspaces: Vec::new(),
            batch: None,
        })
    }
}
