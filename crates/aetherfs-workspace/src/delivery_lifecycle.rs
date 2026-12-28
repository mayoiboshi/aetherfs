//! A delivery freezes content. Titles, timestamps, Git housekeeping and
//! publication sequence numbers do not make a new version of that content.
use std::collections::{BTreeMap, BTreeSet};

use aetherfs_apfs::{OperationLock, try_operation_lock};
use aetherfs_cas::{ArtifactVersionRecord, DeliveryRecord, SnapshotEntry, WorkspaceRecord};

use crate::git_util::validate_component;
use crate::{WorkspaceError, WorkspaceManager};

fn repository_roots(entries: &[SnapshotEntry]) -> BTreeSet<&str> {
    entries
        .iter()
        .filter_map(|e| {
            if e.rel_path == ".git" {
                Some(".")
            } else {
                e.rel_path.strip_suffix("/.git")
            }
        })
        .collect()
}

impl WorkspaceManager {
    pub(crate) fn delivery_record(&self, id: &str) -> Result<DeliveryRecord, WorkspaceError> {
        validate_component(id, "delivery_id")?;
        self.store
            .db()
            .get_delivery(id)?
            .ok_or_else(|| WorkspaceError::NotFound(format!("delivery `{id}` not found")))
    }

    /// A managed session may finalize a version while holding its shared
    /// workspace lease. Serialize the entire comparison through bundle commit,
    /// not just the checkpoint, so two clients cannot freeze the same change.
    pub(crate) fn finalization_guard(&self, ws: &str) -> Result<OperationLock, WorkspaceError> {
        let lock = self.workspace_paths(ws)?.meta.join("finalize.lock");
        try_operation_lock(&lock, true).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                WorkspaceError::PolicyRefusal {
                    code: "WORKSPACE_BUSY",
                    message: "Another finalization is in progress".into(),
                    recovery: "Wait for it to finish and check the latest delivery.".into(),
                    next_command: Some(format!("afs delivery list --ws {ws}")),
                }
            } else {
                e.into()
            }
        })
    }

    pub(crate) fn check_delivery_changes(
        &self,
        ws: &WorkspaceRecord,
        entries: &[SnapshotEntry],
        git: &[SnapshotEntry],
        shared: Option<&str>,
        versions: &[ArtifactVersionRecord],
    ) -> Result<(), WorkspaceError> {
        let db = self.store.db();
        let Some(previous) = db.latest_active_delivery(&ws.ws_id)? else {
            return Ok(());
        };
        let snap = &previous.snapshot_id;
        // A shared manifest has already been verified against the live bytes,
        // including Git metadata. Avoid decoding a second copy on this path.
        let identical_manifest = if let Some(head) = shared {
            head == snap || db.manifest_owner(head)? == db.manifest_owner(snap)?
        } else {
            false
        };
        if !identical_manifest && self.delivery_tree_changed(ws, &previous, entries, git)? {
            return Ok(());
        }
        // A separately published file can change while its draft returns to
        // the previous bytes. Match the exact export set used by the freezer.
        let before: BTreeMap<_, _> = db
            .list_delivery_artifacts(&previous.delivery_id)?
            .into_iter()
            .map(|v| (v.rel_path, v.blob_hash))
            .collect();
        let current: BTreeMap<_, _> = latest_publications(versions)
            .into_values()
            .map(|v| (v.rel_path.clone(), v.blob_hash.clone()))
            .collect();
        if before != current {
            return Ok(());
        }

        Err(WorkspaceError::PolicyRefusal {
            code: "DELIVERY_UNCHANGED",
            message: format!(
                "Content matches {}. No checkpoint or delivery created.",
                previous.delivery_id
            ),
            recovery:
                "Use the existing delivery or change the workspace content before finalizing."
                    .into(),
            next_command: Some(format!("afs delivery show {}", previous.delivery_id)),
        })
    }

    fn delivery_tree_changed(
        &self,
        ws: &WorkspaceRecord,
        previous: &DeliveryRecord,
        entries: &[SnapshotEntry],
        git: &[SnapshotEntry],
    ) -> Result<bool, WorkspaceError> {
        let db = self.store.db();
        let snap = &previous.snapshot_id;
        let old = db.list_snapshot_entries(snap, None)?;
        if entries.len() != old.len() {
            return Ok(true);
        }
        // Both manifests are ordered by scope and relative path. Resolve an
        // env reference only if the storage representation actually changed.
        for (a, b) in entries.iter().zip(&old) {
            if a.scope != b.scope
                || a.rel_path != b.rel_path
                || a.kind != b.kind
                || a.mode != b.mode
                || a.symlink_target != b.symlink_target
                || a.size_bytes != b.size_bytes
            {
                return Ok(true);
            }
            if a.blob_hash != b.blob_hash {
                let Some((x, y)) = a.blob_hash.as_deref().zip(b.blob_hash.as_deref()) else {
                    return Ok(true);
                };
                if self.expected_content_hash(x)? != self.expected_content_hash(y)? {
                    return Ok(true);
                }
            }
        }
        // The Git index, refs, logs and object packing can change without a
        // working-tree diff. Adding or removing a repository is meaningful.
        if let Some(prior) = db.git_manifest(snap)?
            && repository_roots(&prior) != repository_roots(git)
        {
            return Ok(true);
        }
        let work = self.workspace_paths(&ws.ws_id)?.work;
        // Explicitly staging a previously excluded artifact changes what will
        // reach Git, even if the file bytes and directory export are identical.
        if work.join(".git").is_dir()
            && entries
                .iter()
                .any(|e| e.scope == "work" && e.rel_path.starts_with("artifacts/"))
            && let Some(raw) = db.delivery_review(&previous.delivery_id)?
        {
            let prior: Vec<crate::ArtifactReview> = serde_json::from_str(&raw)?;
            let paths: BTreeSet<_> = prior
                .into_iter()
                .filter(|r| r.in_git)
                .map(|r| format!("artifacts/{}", r.rel_path))
                .collect();
            let now: BTreeSet<_> = self
                .artifact_git_paths(&ws.ws_id, &work)?
                .into_iter()
                .collect();
            if now != paths {
                return Ok(true);
            }
        }
        // Even a metadata-only change must not hide a tracked library mount.
        for asset in db.workspace_assets(&ws.ws_id)? {
            crate::assets::check_untracked(&work, &asset)?;
        }
        Ok(false)
    }

    pub(crate) fn require_active_delivery(
        &self,
        record: &DeliveryRecord,
    ) -> Result<(), WorkspaceError> {
        if record.is_revoked() {
            return Err(WorkspaceError::PolicyRefusal {
                code: "DELIVERY_REVOKED",
                message: "This delivery was revoked. Its previews are no longer executable.".into(),
                recovery: "Select an active delivery or finalize the current workspace.".into(),
                next_command: Some(format!("afs delivery list --ws {}", record.ws_id)),
            });
        }
        Ok(())
    }

    pub fn delivery_revoke(
        &self,
        id: &str,
        expected_ws: Option<&str>,
    ) -> Result<DeliveryRecord, WorkspaceError> {
        let record = self.delivery_record(id)?;
        if expected_ws.is_some_and(|ws| ws != record.ws_id) {
            return Err(WorkspaceError::UsageError(
                "delivery belongs to a different workspace".into(),
            ));
        }
        // An exclusive lease excludes preview, confirmation, finalization and
        // repair. The database also checks an interrupted apply after a crash.
        let _lease = self.workspace_guard(&record.ws_id, true)?;
        if !self.store.db().retire_delivery(&record.ws_id, id)? {
            let current = self.delivery_record(id)?;
            if current.is_revoked() {
                return Ok(current);
            }
            return Err(WorkspaceError::PolicyRefusal {
                code: "DELIVERY_NOT_REVOCABLE",
                message: "Delivery is already applied or has an unresolved apply attempt.".into(),
                recovery: "Review the delivery receipt. Revocation cannot undo external writes."
                    .into(),
                next_command: Some(format!("afs delivery show {id}")),
            });
        }
        self.delivery_record(id)
    }
}

pub(crate) fn latest_publications(
    versions: &[ArtifactVersionRecord],
) -> BTreeMap<&str, &ArtifactVersionRecord> {
    let mut latest: BTreeMap<&str, &ArtifactVersionRecord> = BTreeMap::new();
    for v in versions {
        if latest
            .get(v.rel_path.as_str())
            .is_none_or(|old| old.version_num < v.version_num)
        {
            latest.insert(&v.rel_path, v);
        }
    }
    latest
}
