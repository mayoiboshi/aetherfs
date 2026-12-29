//! A scoped, reviewed conversion of pre-UUID registrations. Unlike journal
//! repair this never moves, deletes, imports or rewrites a filesystem object.
use crate::{WorkspaceError, WorkspaceManager};
use aetherfs_apfs::IdentityMatch;
use aetherfs_cas::{CasError, ProjectAsset};
use serde::Serialize;
use std::fs;
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy)]
pub enum IdentityScope<'a> {
    /// Only live mounts and the registered scratch directory in this workspace.
    Workspace(&'a str),
    /// The whole asset library, including assets retained only by checkpoints.
    ProjectAssets(&'a str),
}

#[derive(Debug, Serialize)]
pub struct IdentityAsset {
    pub asset_id: String,
    pub name: String,
    pub display_name: String,
    pub device_changed: bool,
    pub logical_bytes: u64,
    pub file_count: u64,
}

#[derive(Debug, Serialize)]
pub struct IdentityRepair {
    pub ws_id: Option<String>,
    pub project_id: Option<String>,
    pub head_snapshot_id: Option<String>,
    pub assets: Vec<IdentityAsset>,
    pub verification_bytes: u64,
    pub scratch: &'static str,
    pub confirmation: Option<String>,
    pub applied: bool,
}

struct Plan {
    report: IdentityRepair,
    assets: Vec<(String, ProjectAsset)>,
    scratch: Option<String>,
}

fn stale() -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code: "IDENTITY_REVIEW_CHANGED",
        message: "The identity review is no longer current.".into(),
        recovery: "Preview the same scope again and check the new result.".into(),
        next_command: None,
    }
}

impl WorkspaceManager {
    /// Without confirmation only root metadata, registration records and
    /// symlinks are inspected. All expensive hashing precedes the transaction.
    pub fn repair_identities(
        &self,
        scope: IdentityScope<'_>,
        confirm: Option<&str>,
    ) -> Result<IdentityRepair, WorkspaceError> {
        let (ws, project) = match scope {
            IdentityScope::Workspace(id) => (Some(id), None),
            IdentityScope::ProjectAssets(id) => (None, Some(id)),
        };
        let _maintenance = project
            .map(|_| self.home().maintenance_guard(false))
            .transpose()?;
        let _lease = ws.map(|id| self.workspace_guard(id, true)).transpose()?;
        let _writer = ws
            .filter(|_| confirm.is_some())
            .map(|id| self.writer_guard(id))
            .transpose()?;
        let project_id = match ws {
            Some(id) => self.get_workspace(id)?.project_id,
            None => project.map(str::to_owned),
        };
        let _library = project_id
            .as_deref()
            .map(|id| self.asset_lock(id))
            .transpose()?;
        if let Some(pid) = project_id.as_deref() {
            self.check_pending_deletion(pid)?;
        }

        let mut plan = self.identity_plan(scope)?;
        let Some(token) = confirm else {
            return Ok(plan.report);
        };
        if plan.report.confirmation.as_deref() != Some(token) {
            return Err(stale());
        }
        for (_, candidate) in &mut plan.assets {
            candidate.allocated_bytes = self.verify_sealed_asset(candidate)?;
        }
        let db = self.store.db();
        let tx = db.write_transaction()?;
        // Recheck IDs, root identities, link destinations, permissions, and
        // scratch provenance even when verification took several minutes.
        if self.identity_plan(scope)?.report.confirmation.as_deref() != Some(token) {
            return Err(stale());
        }
        for (previous, candidate) in &plan.assets {
            if !db.rebind_verified_asset(candidate, previous)? {
                return Err(stale());
            }
        }
        if let (Some(id), Some(key)) = (ws, &plan.scratch) {
            db.set_scratch_identity(id, Some(key))?;
        }
        tx.commit().map_err(CasError::from)?;
        plan.report.applied = true;
        plan.report.confirmation = None;
        Ok(plan.report)
    }

    fn identity_plan(&self, scope: IdentityScope<'_>) -> Result<Plan, WorkspaceError> {
        let db = self.store.db();
        let mut report = IdentityRepair {
            ws_id: None,
            project_id: None,
            head_snapshot_id: None,
            assets: vec![],
            verification_bytes: 0,
            scratch: "not_in_scope",
            confirmation: None,
            applied: false,
        };
        let mut fingerprint = blake3::Hasher::new();
        fingerprint.update(b"afs-identity-repair-v1\0");
        let mut scratch = None;
        let mut rows = match scope {
            IdentityScope::ProjectAssets(pid) => {
                report.project_id = Some(pid.to_owned());
                self.list_project_assets(pid)?
            }
            IdentityScope::Workspace(id) => {
                let ws = self.get_workspace(id)?;
                let work = self.workspace_paths(id)?.work;
                if ws.state != "active"
                    || !work.symlink_metadata()?.is_dir()
                    || work.canonicalize()? != work
                    || work.metadata()?.dev() != self.home().root().metadata()?.dev()
                {
                    return Err(WorkspaceError::UsageError(
                        "Select an active workspace at its registered path.".into(),
                    ));
                }
                report.ws_id = Some(id.to_owned());
                report.project_id = ws.project_id;
                report.head_snapshot_id = ws.head_snapshot_id;
                report.scratch = "unmanaged";
                if let Some((stored, current, state)) = self.scratch_binding(id, &work)? {
                    fingerprint.update(&serde_json::to_vec(&(&stored, current.key()))?);
                    report.scratch = match state {
                        IdentityMatch::Current => "current",
                        IdentityMatch::Legacy | IdentityMatch::DeviceChanged
                            if db.confirms_scratch_owner(id)?
                                || (state == IdentityMatch::Legacy
                                    && report.head_snapshot_id.is_none()) =>
                        {
                            scratch = Some(current.key());
                            if state == IdentityMatch::Legacy {
                                "legacy"
                            } else {
                                "device_changed"
                            }
                        }
                        _ => "preserve_as_data",
                    };
                } else if db.scratch_identity(id)?.is_some() {
                    report.scratch = "preserve_as_data";
                }
                db.workspace_assets(id)?
            }
        };
        rows.sort_by(|a, b| a.asset_id.cmp(&b.asset_id));
        let mut assets = Vec::new();
        for mut a in rows {
            if Some(&a.project_id) != report.project_id.as_ref() {
                return Err(stale());
            }
            let (identity, state) = self.match_asset(&a)?;
            if let Some(id) = report.ws_id.as_deref() {
                let link = self.binding_path(id, &a)?;
                if fs::read_link(link).ok() != Some(self.asset_path(&a)?) {
                    return Err(WorkspaceError::PolicyRefusal {
                        code: "ASSET_MOUNT_CHANGED",
                        message: format!("Registered input {} is missing or replaced", a.name),
                        recovery: "Check the registered input before migrating its identity."
                            .into(),
                        next_command: None,
                    });
                }
            }
            // ProjectAsset intentionally does not serialize its internal identity.
            fingerprint.update(&serde_json::to_vec(&(
                &a.asset_id,
                &a.digest,
                &a.name,
                &a.identity,
                identity.key(),
            ))?);
            if state == IdentityMatch::Current {
                continue;
            }
            report.verification_bytes = report.verification_bytes.saturating_add(a.logical_bytes);
            report.assets.push(IdentityAsset {
                asset_id: a.asset_id.clone(),
                name: a.name.clone(),
                display_name: a.display_name.clone(),
                device_changed: state == IdentityMatch::DeviceChanged,
                logical_bytes: a.logical_bytes,
                file_count: a.file_count,
            });
            let previous = std::mem::replace(&mut a.identity, identity.key());
            assets.push((previous, a));
        }
        if !assets.is_empty() || scratch.is_some() {
            fingerprint.update(&serde_json::to_vec(&report)?);
            report.confirmation = Some(fingerprint.finalize().to_hex().to_string());
        }
        Ok(Plan {
            report,
            assets,
            scratch,
        })
    }
}
