use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use aetherfs_apfs::{
    atomic_write_file, clone_path, fsync_dir, measure_tree_usage, remove_tree_force,
    write_metadata_never_index,
};
use walkdir::WalkDir;
use aetherfs_cas::{
    JournalEntry, JournalOp, JournalPhase, SnapshotEntry, SnapshotRecord, WorkspaceRecord,
    parse_env_blob_ref,
};

use crate::WorkspaceError;
use crate::WorkspaceManager;
use crate::git_util::{now_rfc3339, random_hex, run_git, safe_join_rel, validate_component};
use crate::health::dir_has_external_entries;
use crate::types::{
    CheckpointResult, DehydrateResult, RollbackResult, SpawnResult,
};

impl WorkspaceManager {
    /// Freeze file contents and independent Git metadata together.
    pub fn checkpoint(
        &self,
        ws_id: &str,
        message: Option<String>,
    ) -> Result<CheckpointResult, WorkspaceError> {
        let _lease = self.workspace_guard(ws_id, false)?;
        self.checkpoint_inner(ws_id, message)
    }

    pub(crate) fn checkpoint_inner(
        &self, ws_id: &str, message: Option<String>,
    ) -> Result<CheckpointResult, WorkspaceError> {
        self.checkpoint_checked(ws_id, message, |_, _, _| Ok(()))
    }

    /// Inspect the exact verified manifest before recording a checkpoint.
    /// This avoids a second scan of live files and a check-then-capture race.
    pub(crate) fn checkpoint_checked(
        &self,
        ws_id: &str,
        message: Option<String>,
        check: impl FnOnce(&[SnapshotEntry], &[SnapshotEntry], Option<&str>) -> Result<(), WorkspaceError>,
    ) -> Result<CheckpointResult, WorkspaceError> {
        // A run session may stay active, but each new checkpoint must observe its predecessor.
        validate_component(ws_id, "ws_id")?;
        let lock = self.home().workspaces_dir().join(format!(".{ws_id}.checkpoint.lock"));
        let start = std::time::Instant::now();
        let _writer = loop {
            match aetherfs_apfs::try_operation_lock(&lock, true) {
                Ok(guard) => break guard,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if start.elapsed() >= Duration::from_secs(5) {
                        return Err(WorkspaceError::PolicyRefusal {
                            code: "WORKSPACE_BUSY",
                            message: format!("another checkpoint is in progress for {ws_id}"),
                            recovery: "Wait for the other checkpoint to finish and retry".into(),
                            next_command: None,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(e) => return Err(e.into()),
            }
        };
        let ws = self.get_workspace(ws_id)?;
        if ws.state != "active" {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_DEHYDRATED",
                message: format!("cannot checkpoint workspace in `{}` state", ws.state),
                recovery: format!("Run `afs rehydrate --ws {ws_id}` to make the workspace active again"),
                next_command: Some(format!("afs rehydrate --ws {ws_id}")),
            });
        }
        let paths = self.workspace_paths(ws_id)?;
        if !paths.work.is_dir() {
            return Err(WorkspaceError::NotFound(format!(
                "work/ directory does not exist for workspace {ws_id}"
            )));
        }

        let mounts = self.check_live_assets(ws_id)?;
        let skip_scratch = self.managed_scratch(ws_id, &paths.work)?;
        let mut parent_hashes = BTreeMap::new();
        let mut reusable = None;
        if let Some(head) = ws.head_snapshot_id.as_deref() {
            let mut old = self.store.db().list_snapshot_entries(head, None)?;
            for e in &old {
                parent_hashes.insert((e.scope.clone(), e.rel_path.clone()), e.blob_hash.clone());
            }
            if let Some(git) = self.store.db().git_manifest(head)? {
                old.extend(git);
                old.sort_by(|a,b| (&a.scope, &a.rel_path).cmp(&(&b.scope, &b.rel_path)));
                // Reuse a proven complete manifest only after comparing actual live bytes.
                if self.verify_entries(&paths.work, &paths.outputs, &old, skip_scratch).is_ok()
                    && old.iter().filter_map(|e| e.blob_hash.as_deref())
                        .all(|hash| self.snapshot_blob_available(hash)) {
                    reusable = Some(old);
                }
            }
        }
        let shared_manifest = reusable.is_some();
        let mut pending = std::collections::HashMap::new();
        let captured = match reusable {
            Some(entries) => entries,
            None => self.capture(ws_id, &paths.work, &paths.outputs, skip_scratch, &mut pending)?,
        };
        let (mut git, mut entries): (Vec<_>, Vec<_>) = captured.into_iter().partition(|e| {
            e.scope == "work" && e.rel_path.split('/').any(|p| p == ".git")
        });
        let reused_blobs = entries.iter().filter(|e| e.kind == "file"
            && parent_hashes.get(&(e.scope.clone(), e.rel_path.clone())) == Some(&e.blob_hash)
        ).count();

        let snap_id = format!("snap-{}", random_hex(6));
        for e in entries.iter_mut().chain(&mut git) {
            e.snap_id = snap_id.clone();
        }

        let file_count = entries.iter().filter(|e| e.kind == "file").count() as i64;
        let new_blobs = file_count as usize - reused_blobs;
        let total_logical_bytes: i64 = entries
            .iter()
            .filter(|e| e.kind == "file")
            .map(|e| e.size_bytes)
            .sum();
        let now = now_rfc3339();
        let snap_rec = SnapshotRecord {
            snap_id: snap_id.clone(),
            ws_id: ws_id.to_string(),
            parent_snap_id: ws.head_snapshot_id.clone(),
            message,
            file_count,
            total_logical_bytes,
            created_at: now.clone(),
        };

        if skip_scratch && !self.managed_scratch(ws_id, &paths.work)? {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_CHANGED",
                message: "scratch changed during checkpoint".into(),
                recovery: "Stop concurrent writers and retry".into(),
                next_command: None,
            });
        }
        self.validate_asset_entries(&mounts, &entries)?;
        self.check_live_assets(ws_id)?;
        let owner = if shared_manifest { ws.head_snapshot_id.as_deref() } else { None };
        check(&entries, &git, owner)?;
        // Hash, clone, fsync and verify before acquiring SQLite's single writer.
        // The workspace lease excludes GC until the transaction is durable.
        let db = self.store.db();
        let tx = db.snapshot_transaction()?;
        let write_start = std::time::Instant::now();
        db.insert_staged_blobs(pending.into_values())?;
        db.commit_manifest(tx, &snap_rec, &entries, &git, Some(skip_scratch), owner)?;
        let write_lock_us = write_start.elapsed().as_micros() as u64;
        self.refresh_index_md(ws_id)?;

        Ok(CheckpointResult {
            snapshot: snap_rec,
            entries_count: entries.len(),
            shared_manifest,
            asset_ids: mounts.into_iter().map(|a|a.asset_id).collect(),
            write_lock_us,
            reused_blobs,
            new_blobs,
        })
    }

    /// Restores `work/` and `outputs/` from `target_snap_id` with journaled atomic root swap.
    pub fn rollback(
        &self,
        ws_id: &str,
        target_snap_id: &str,
    ) -> Result<RollbackResult, WorkspaceError> {
        let _lease = self.workspace_guard(ws_id, true)?;
        let ws = self.get_workspace(ws_id)?;
        if ws.state == "removed" {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_DEHYDRATED",
                message: "cannot rollback a removed workspace".into(),
                recovery: "Spawn a new workspace instead".into(),
                next_command: Some("afs spawn".into()),
            });
        }
        let snap = self.store.db().get_snapshot(target_snap_id)?.ok_or_else(|| {
            WorkspaceError::NotFound(format!("snapshot `{target_snap_id}` not found"))
        })?;
        if snap.ws_id != ws_id {
            return Err(WorkspaceError::UsageError(format!(
                "snapshot {target_snap_id} belongs to workspace {}, not {ws_id}",
                snap.ws_id
            )));
        }

        let paths = self.workspace_paths(ws_id)?;
        let home = self.store.home();
        if ws.state == "dehydrated" &&
            (dir_has_external_entries(&paths.work) || dir_has_external_entries(&paths.outputs)) {
            return Err(WorkspaceError::PolicyRefusal {
                code: "EXTERNAL_FILES_DETECTED",
                message: "external files appeared in the dehydrated workspace".into(),
                recovery: "Inspect and move the external files before rollback".into(),
                next_command: None,
            });
        }
        if self.store.db().snapshot_scratch_policy(target_snap_id)?.is_none()
            && paths.work.join("scratch").symlink_metadata().is_ok()
            && !self.managed_scratch(ws_id, &paths.work)?
            && self.store.db().has_snapshot_git(target_snap_id)?
        {
            return Err(WorkspaceError::PolicyRefusal {
                code: "LEGACY_SCRATCH_UNKNOWN",
                message: "the old snapshot cannot prove it captured the current scratch path".into(),
                recovery: "Preserve scratch separately and inspect the old snapshot in a fork".into(),
                next_command: None,
            });
        }
        let op_id = format!("rb-{}", random_hex(6));
        let staging_root = home.tmp_dir().join(format!("rollback-{op_id}"));
        let q_path = home.quarantine_dir().join(&op_id);
        let journals = self.store.journals()?;

        let mut journal = JournalEntry::new(JournalOp::Rollback, format!("rollback-{op_id}"));
        journal.target_path = Some(paths.root.clone());
        journal.db_table = Some("workspaces".into());
        journal.db_row_id = Some(ws_id.into());
        journal.detail = Some(target_snap_id.into());
        journal.quarantine_path = Some(q_path.clone());
        journal.temp_paths = vec![staging_root.clone()];
        journals.write(&mut journal)?;

        let mut scratch = None;
        let build_staged = (|| -> Result<(), WorkspaceError> {
            if staging_root.exists() {
                remove_tree_force(&staging_root)?;
            }
            fs::create_dir_all(staging_root.join("work"))?;
            fs::create_dir_all(staging_root.join("outputs"))?;
            self.materialize_snapshot_entries(
                target_snap_id,
                &staging_root.join("work"),
                &staging_root.join("outputs"),
            )?;

            for sidecar in [".aetherfs", ".agent-home"] {
                let src = paths.root.join(sidecar);
                if src.exists() {
                    clone_path(&src, &staging_root.join(sidecar))?;
                } else {
                    fs::create_dir_all(staging_root.join(sidecar))?;
                }
            }
            write_metadata_never_index(&staging_root)?;

            fs::create_dir_all(staging_root.join("tmp"))?;
            scratch = self.restore_scratch(target_snap_id, &staging_root.join("work"))?;

            journal.phase = JournalPhase::Prepared;
            journals.write(&mut journal)?;
            Ok(())
        })();

        if let Err(e) = build_staged {
            let _ = remove_tree_force(&staging_root);
            journal.phase = JournalPhase::RolledBack;
            let _ = journals.write(&mut journal);
            return Err(e);
        }

        let previous_head = ws.head_snapshot_id.clone();
        let entries_restored = self
            .store
            .db()
            .list_snapshot_entries(target_snap_id, None)?
            .len();

        let mut moved_old_root = false;
        let swap_result = (|| -> Result<(), WorkspaceError> {
            if q_path.exists() {
                remove_tree_force(&q_path)?;
            }
            if paths.root.exists() {
                fs::rename(&paths.root, &q_path)?;
                moved_old_root = true;
            }
            fs::rename(&staging_root, &paths.root)?;
            fsync_dir(&home.workspaces_dir())?;
            fsync_dir(&home.quarantine_dir())?;

            let mut updated = ws.clone();
            updated.head_snapshot_id = Some(target_snap_id.to_string());
            updated.state = "active".to_string();
            if ws.mode == "git" {
                updated.current_branch = Some(run_git(&paths.work, &["rev-parse", "--abbrev-ref", "HEAD"])?);
            }
            updated.updated_at = now_rfc3339();
            self.store.db().save_restored_workspace(&updated, scratch.as_deref(), Some(&journal.op_id))?;
            Ok(())
        })();

        if let Err(e) = swap_result {
            if moved_old_root && q_path.exists() {
                if paths.root.exists() {
                    fs::rename(&paths.root, &staging_root)?;
                }
                fs::rename(&q_path, &paths.root)?;
                fsync_dir(&home.workspaces_dir())?;
            }
            let _ = remove_tree_force(&staging_root);
            journal.phase = JournalPhase::RolledBack;
            let _ = journals.write(&mut journal);
            return Err(e);
        }

        journal.phase = JournalPhase::Committed;
        journals.write(&mut journal)?;
        if q_path.exists() {
            remove_tree_force(&q_path)?;
        }
        fsync_dir(&home.quarantine_dir())?;
        self.refresh_index_md(ws_id)?;
        journal.phase = JournalPhase::Completed;
        journals.write(&mut journal)?;

        Ok(RollbackResult {
            ws_id: ws_id.to_string(),
            restored_snapshot_id: target_snap_id.to_string(),
            previous_head_snapshot_id: previous_head,
            entries_restored,
        })
    }

    /// Forks a new independent sibling workspace from `snap_id`.
    pub fn fork(
        &self,
        snap_id: &str,
        name: Option<String>,
        labels: BTreeMap<String, String>,
    ) -> Result<SpawnResult, WorkspaceError> {
        let _guard = self.home().maintenance_guard(false)?;
        let snap = self.store.db().get_snapshot(snap_id)?.ok_or_else(|| {
            WorkspaceError::NotFound(format!("snapshot `{snap_id}` not found"))
        })?;
        let _source = self.workspace_guard(&snap.ws_id, false)?;
        let mut src_ws = self.get_workspace(&snap.ws_id)?;
        let repos = self.store.db().restore_binding(&mut src_ws, snap_id)?;

        let ws_id = self.allocate_ws_id()?;
        let paths = self.workspace_paths(&ws_id)?;
        let journals = self.store.journals()?;
        let mut journal = JournalEntry::new(
            JournalOp::Spawn,
            format!("fork-{ws_id}-{}", random_hex(4)),
        );
        journal.target_path = Some(paths.root.clone());
        journal.db_table = Some("workspaces".to_string());
        journal.db_row_id = Some(ws_id.clone());
        journals.write(&mut journal)?;

        let result = (|| -> Result<SpawnResult, WorkspaceError> {
            fs::create_dir_all(&paths.work)?;
            fs::create_dir_all(&paths.outputs)?;
            self.materialize_snapshot_entries(snap_id, &paths.work, &paths.outputs)?;
            let scratch = self.restore_scratch(snap_id, &paths.work)?;
            for dir in [&paths.tmp, &paths.meta, &paths.agent_home] {
                fs::create_dir_all(dir)?;
            }
            write_metadata_never_index(&paths.root)?;

            let mut current_branch = src_ws.current_branch.clone();
            if src_ws.mode == "git" && paths.work.join(".git").exists() {
                let branch = format!("aetherfs/{ws_id}");
                crate::git_util::switch_branch_ref_no_worktree(&paths.work, &branch)?;
                current_branch = Some(branch);
            }

            let env_id = src_ws.env_id.clone();

            let now = now_rfc3339();
            let ws_name = name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("{}-fork", src_ws.name));
            let record = WorkspaceRecord {
                ws_id: ws_id.clone(),
                name: ws_name,
                mode: src_ws.mode.clone(),
                state: "active".to_string(),
                origin_path: src_ws.origin_path.clone(),
                origin_git_dir: src_ws.origin_git_dir.clone(),
                base_commit: src_ws.base_commit.clone(),
                current_branch,
                head_snapshot_id: None,
                env_id,
                labels_json: serde_json::to_string(&labels)?,
                created_at: now.clone(),
                updated_at: now,
                ttl_days: src_ws.ttl_days,
                project_id: src_ws.project_id.clone(),
                include_local: src_ws.include_local,
                inherited_changes_json: src_ws.inherited_changes_json.clone(),
            };
            self.store.db().insert_workspace(&record)?;
            if let Some(identity) = scratch {
                self.store.db().set_scratch_identity(&ws_id, Some(&identity))?;
            }
            for mut wr in repos {
                wr.ws_id = ws_id.clone();
                wr.created_at = now_rfc3339();
                wr.updated_at = wr.created_at.clone();
                self.store.db().insert_workspace_repo(&wr)?;
            }

            self.record_import(&ws_id, Some(&src_ws.ws_id))?;
            self.insert_snapshot_copy(
                &ws_id,
                snap_id,
                Some(snap_id.to_string()),
                Some(format!("fork baseline from {snap_id}")),
            )?;

            journal.phase = JournalPhase::Prepared;
            journals.write(&mut journal)?;
            journal.phase = JournalPhase::Committed;
            journals.write(&mut journal)?;

            self.refresh_index_md(&ws_id)?;
            let final_ws = self.get_workspace(&ws_id)?;
            journal.phase = JournalPhase::Completed;
            journals.write(&mut journal)?;
            let _ = crate::links::sync_workspace_link(&self.home(), &final_ws);

            Ok(SpawnResult {
                workspace: final_ws,
                paths: paths.clone(),
                git_base_key: None,
            })
        })();

        match result {
            Ok(r) => Ok(r),
            Err(e) => {
                let _ = remove_tree_force(&paths.root);
                let _ = self.store.db().delete_workspace(&ws_id);
                journal.phase = JournalPhase::RolledBack;
                let _ = journals.write(&mut journal);
                Err(e)
            }
        }
    }

    /// Dehydrates a workspace: takes a final snapshot if active, moves `work/` (and `outputs/`, `tmp/`) out.
    pub fn dehydrate(&self, ws_id: &str) -> Result<DehydrateResult, WorkspaceError> {
        let _lease = self.workspace_guard(ws_id, true)?;
        let ws = self.get_workspace(ws_id)?;
        if ws.state == "removed" {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_DEHYDRATED",
                message: "workspace is already removed".into(),
                recovery: "Spawn a new workspace".into(),
                next_command: Some("afs spawn".into()),
            });
        }

        let paths = self.workspace_paths(ws_id)?;
        if ws.state == "dehydrated" {
            if dir_has_external_entries(&paths.work) || dir_has_external_entries(&paths.outputs) {
                return Err(WorkspaceError::PolicyRefusal {
                    code: "EXTERNAL_FILES_DETECTED",
                    message: "external files appeared in the dehydrated workspace".into(),
                    recovery: "Inspect and move external files before rehydrating".into(),
                    next_command: None,
                });
            }
            return Ok(DehydrateResult {
                ws_id: ws_id.into(),
                state: ws.state,
                final_snapshot_id: ws.head_snapshot_id.ok_or_else(||
                    WorkspaceError::NotFound(format!("head snapshot for {ws_id}")))?,
                reclaimed_logical_bytes: 0,
            });
        }
        if !paths.work.symlink_metadata()?.is_dir() || !paths.outputs.symlink_metadata()?.is_dir() {
            return Err(WorkspaceError::UsageError("workspace roots must be real directories".into()));
        }
        let mut reclaimed_logical_bytes = 0u64;
        for dir in [&paths.work, &paths.outputs] {
            if dir.exists() {
                if let Ok(u) = measure_tree_usage(dir) {
                    reclaimed_logical_bytes = reclaimed_logical_bytes.saturating_add(u.logical_bytes);
                }
            }
        }

        let final_snapshot_id = if ws.state == "active" && paths.work.is_dir() {
            let ckpt = self.checkpoint_inner(
                ws_id,
                Some("final checkpoint before dehydrate".to_string()),
            )?;
            ckpt.snapshot.snap_id
        } else {
            ws.head_snapshot_id.clone().ok_or_else(|| {
                WorkspaceError::UsageError(format!(
                    "workspace {ws_id} has no snapshot to dehydrate"
                ))
            })?
        };

        if ws.state == "active" {
            let check = tempfile::Builder::new().prefix("verify-").tempdir_in(self.home().tmp_dir())?;
            let work = check.path().join("work");
            self.materialize_snapshot_entries(&final_snapshot_id, &work, &check.path().join("outputs"))?;
            for item in self.git_entries(&final_snapshot_id)? {
                let rel = Path::new(&item.rel_path);
                if rel.ends_with(".git/HEAD") {
                    let root = rel.parent().and_then(Path::parent).unwrap();
                    run_git(&work.join(root), &["fsck", "--connectivity-only", "--no-dangling"])?;
                }
            }
        }
        self.finish_dehydrate(ws_id, &final_snapshot_id, reclaimed_logical_bytes)
    }

    fn finish_dehydrate(
        &self,
        ws_id: &str,
        final_snapshot_id: &str,
        reclaimed_logical_bytes: u64,
    ) -> Result<DehydrateResult, WorkspaceError> {
        let ws = self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;
        let home = self.store.home();
        let op_id = format!("dehyd-{}", random_hex(6));
        let q_extra = home.quarantine_dir().join(&op_id);
        let q_work = q_extra.join("work");
        let journals = self.store.journals()?;

        let mut journal = JournalEntry::new(JournalOp::Dehydrate, format!("dehydrate-{op_id}"));
        journal.target_path = Some(paths.root.clone());
        journal.quarantine_path = Some(q_extra.clone());
        journal.db_table = Some("workspaces".into());
        journal.db_row_id = Some(ws_id.to_owned());
        journal.detail = Some(final_snapshot_id.to_string());
        journals.write(&mut journal)?;

        let exec = (|| -> Result<(), WorkspaceError> {
            fs::create_dir_all(&q_extra)?;
            for (src, name) in [(&paths.outputs, "outputs"), (&paths.tmp, "tmp")] {
                if src.exists() {
                    fs::rename(src, q_extra.join(name))?;
                }
            }
            if paths.work.exists() {
                fs::rename(&paths.work, &q_work)?;
            }
            fsync_dir(&q_extra)?;
            fsync_dir(&paths.root)?;
            let skip_scratch = self.store.db().snapshot_has_scratch(final_snapshot_id)?
                && self.managed_scratch(ws_id, &q_work)?;
            self.verify_entries(&q_work, &q_extra.join("outputs"),
                &self.complete_entries(final_snapshot_id)?, skip_scratch)?;
            fs::create_dir_all(&paths.tmp)?;

            let mut updated = ws.clone();
            updated.state = "dehydrated".to_string();
            updated.head_snapshot_id = Some(final_snapshot_id.to_string());
            updated.updated_at = now_rfc3339();
            self.store.db().update_workspace(&updated)?;
            Ok(())
        })();

        if let Err(e) = exec {
            if q_work.exists() && !paths.work.exists() {
                fs::rename(&q_work, &paths.work)?;
            }
            for (dst, name) in [(&paths.outputs, "outputs"), (&paths.tmp, "tmp")] {
                let src = q_extra.join(name);
                if src.exists() {
                    if name == "tmp" && dst.exists() { fs::remove_dir(dst)?; }
                    fs::rename(src, dst)?;
                }
            }
            journal.phase = JournalPhase::RolledBack;
            let _ = journals.write(&mut journal);
            return Err(e);
        }

        journal.phase = JournalPhase::Committed;
        journals.write(&mut journal)?;
        if q_work.exists() {
            remove_tree_force(&q_work)?;
        }
        if q_extra.exists() {
            remove_tree_force(&q_extra)?;
        }
        fsync_dir(&home.quarantine_dir())?;
        self.refresh_index_md(ws_id)?;
        journal.phase = JournalPhase::Completed;
        journals.write(&mut journal)?;
        crate::links::remove_workspace_link(home, ws_id);

        Ok(DehydrateResult {
            ws_id: ws_id.to_string(),
            final_snapshot_id: final_snapshot_id.to_string(),
            reclaimed_logical_bytes,
            state: "dehydrated".to_string(),
        })
    }

    /// Rehydrates a dehydrated workspace from its head snapshot.
    pub fn rehydrate(&self, ws_id: &str) -> Result<WorkspaceRecord, WorkspaceError> {
        let _lease = self.workspace_guard(ws_id, true)?;
        let ws = self.get_workspace(ws_id)?;
        if ws.state == "removed" {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_DEHYDRATED",
                message: "cannot rehydrate a removed workspace".into(),
                recovery: "Spawn a new workspace".into(),
                next_command: Some("afs spawn".into()),
            });
        }
        let paths = self.workspace_paths(ws_id)?;
        if ws.state == "active" && paths.work.is_dir() {
            let _ = crate::links::sync_workspace_link(&self.home(), &ws);
            return Ok(ws);
        }

        // Refuse to clobber external files that appeared inside work/ or outputs/ while away.
        let mut external_in = Vec::new();
        if dir_has_external_entries(&paths.work) {
            external_in.push("work/");
        }
        if dir_has_external_entries(&paths.outputs) {
            external_in.push("outputs/");
        }
        if !external_in.is_empty() {
            return Err(WorkspaceError::PolicyRefusal {
                code: "EXTERNAL_FILES_DETECTED",
                message: format!(
                    "Refusing to rehydrate workspace {ws_id}: external entries exist in {}",
                    external_in.join(" and ")
                ),
                recovery: "Inspect or move external files in work/ or outputs/ before rehydrating.".into(),
                next_command: None,
            });
        }

        let snap_id = ws.head_snapshot_id.clone().ok_or_else(|| {
            WorkspaceError::UsageError(format!(
                "workspace {ws_id} has no head snapshot to rehydrate from"
            ))
        })?;

        let home = self.store.home();
        let op_id = format!("rehyd-{}", random_hex(6));
        let staging_root = home.tmp_dir().join(format!("rehydrate-{op_id}"));
        let q_path = home.quarantine_dir().join(&op_id);
        let journals = self.store.journals()?;

        let mut journal = JournalEntry::new(JournalOp::Rehydrate, format!("rehydrate-{op_id}"));
        journal.target_path = Some(paths.root.clone());
        journal.quarantine_path = Some(q_path.clone());
        journal.temp_paths = vec![staging_root.clone()];
        journal.db_table = Some("workspaces".to_string());
        journal.db_row_id = Some(ws_id.to_string());
        journal.detail = Some(snap_id.clone());
        journals.write(&mut journal)?;

        let mut scratch = None;
        let build_staged = (|| -> Result<(), WorkspaceError> {
            if staging_root.exists() {
                remove_tree_force(&staging_root)?;
            }
            fs::create_dir_all(staging_root.join("work"))?;
            fs::create_dir_all(staging_root.join("outputs"))?;
            self.materialize_snapshot_entries(
                &snap_id,
                &staging_root.join("work"),
                &staging_root.join("outputs"),
            )?;
            scratch = self.restore_scratch(&snap_id, &staging_root.join("work"))?;
            for sidecar in [".aetherfs", ".agent-home"] {
                let src = paths.root.join(sidecar);
                if src.exists() {
                    clone_path(&src, &staging_root.join(sidecar))?;
                } else {
                    fs::create_dir_all(staging_root.join(sidecar))?;
                }
            }
            fs::create_dir_all(staging_root.join("tmp"))?;
            write_metadata_never_index(&staging_root)?;
            journal.phase = JournalPhase::Prepared;
            journals.write(&mut journal)?;
            Ok(())
        })();

        if let Err(e) = build_staged {
            let _ = remove_tree_force(&staging_root);
            journal.phase = JournalPhase::RolledBack;
            let _ = journals.write(&mut journal);
            return Err(e);
        }

        let swap_result = (|| -> Result<(), WorkspaceError> {
            if q_path.exists() {
                remove_tree_force(&q_path)?;
            }
            if paths.root.exists() {
                fs::rename(&paths.root, &q_path)?;
            }
            fs::rename(&staging_root, &paths.root)?;
            fsync_dir(&home.workspaces_dir())?;
            fs::create_dir_all(&paths.tmp)?;
            fs::create_dir_all(&paths.meta)?;
            write_metadata_never_index(&paths.root)?;

            let mut updated = ws.clone();
            updated.state = "active".to_string();
            updated.updated_at = now_rfc3339();
            self.store.db().save_restored_workspace(&updated, scratch.as_deref(), None)?;
            Ok(())
        })();

        if let Err(e) = swap_result {
            // If DB state was not persisted as active, restore original root from quarantine if needed.
            let db_active = self
                .store
                .db()
                .get_workspace(ws_id)
                .ok()
                .flatten()
                .map(|w| w.state == "active")
                .unwrap_or(false);
            if !db_active {
                if q_path.exists() {
                    if paths.root.exists() {
                        let _ = remove_tree_force(&paths.root);
                    }
                    let _ = fs::rename(&q_path, &paths.root);
                }
                let _ = remove_tree_force(&staging_root);
                journal.phase = JournalPhase::RolledBack;
                let _ = journals.write(&mut journal);
            } else {
                journal.phase = JournalPhase::Committed;
                let _ = journals.write(&mut journal);
                let _ = remove_tree_force(&q_path);
                let _ = remove_tree_force(&staging_root);
                journal.phase = JournalPhase::Completed;
                let _ = journals.write(&mut journal);
            }
            return Err(e);
        }

        journal.phase = JournalPhase::Committed;
        journals.write(&mut journal)?;
        if q_path.exists() {
            remove_tree_force(&q_path)?;
        }
        if staging_root.exists() {
            remove_tree_force(&staging_root)?;
        }
        fsync_dir(&home.quarantine_dir())?;
        self.refresh_index_md(ws_id)?;
        journal.phase = JournalPhase::Completed;
        journals.write(&mut journal)?;
        let rehydrated = self.get_workspace(ws_id)?;
        let _ = crate::links::sync_workspace_link(&self.home(), &rehydrated);
        Ok(rehydrated)
    }

    /// Materializes an immutable APFS-cloned view at `<home>/views/<ws_id>-<snap_id>/`.
    pub fn materialize_snapshot_readonly(
        &self,
        ws_id: &str,
        snap_id: &str,
    ) -> Result<PathBuf, WorkspaceError> {
        let snap = self.store.db().get_snapshot(snap_id)?.ok_or_else(|| {
            WorkspaceError::NotFound(format!("snapshot `{snap_id}` not found"))
        })?;
        if snap.ws_id != ws_id {
            return Err(WorkspaceError::UsageError(format!(
                "snapshot {snap_id} does not belong to workspace {ws_id}"
            )));
        }

        let _lease = self.workspace_guard(ws_id, false)?;
        let view_dir = self.home().views_dir().join(format!("{ws_id}-{snap_id}"));
        let marker = view_dir.join(".READONLY_SNAPSHOT");
        if view_dir.is_dir() && marker.is_file() {
            return Ok(view_dir);
        }
        if view_dir.exists() {
            remove_tree_force(&view_dir)?;
        }

        let staging = self
            .home()
            .tmp_dir()
            .join(format!("view-{}-{}", snap_id, random_hex(4)));
        fs::create_dir_all(&staging)?;

        let entries = self.store.db().list_snapshot_entries(snap_id, None)?;
        self.validate_asset_entries(&self.store.db().snapshot_assets(snap_id)?, &entries)?;
        let build = (|| -> Result<(), WorkspaceError> {
            fs::create_dir_all(staging.join("work"))?;
            fs::create_dir_all(staging.join("outputs"))?;
            for e in entries.iter().filter(|e| e.kind == "dir") {
                let root = if e.scope == "outputs" {
                    staging.join("outputs")
                } else {
                    staging.join("work")
                };
                fs::create_dir_all(safe_join_rel(&root, &e.rel_path)?)?;
            }

            for e in entries.iter().filter(|e| e.kind != "dir") {
                let root = if e.scope == "outputs" {
                    staging.join("outputs")
                } else {
                    staging.join("work")
                };
                let dst = safe_join_rel(&root, &e.rel_path)?;
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                match e.kind.as_str() {
                    "file" => {
                        let hash = e.blob_hash.as_deref().ok_or_else(|| {
                            WorkspaceError::UsageError(format!(
                                "file entry {} missing blob_hash",
                                e.rel_path
                            ))
                        })?;
                        self.materialize_entry_blob(hash, &dst, 0o444)?;
                    }
                    "symlink" => {
                        if let Some(target) = e.symlink_target.as_deref() {
                            symlink(target, &dst)?;
                        }
                    }
                    _ => {}
                }
            }

            let mut dirs = vec![staging.clone()];
            for entry in WalkDir::new(&staging)
                .min_depth(1)
                .into_iter()
                .filter_map(|e| e.ok())
            {
                if entry.file_type().is_dir() {
                    dirs.push(entry.path().to_path_buf());
                }
            }
            for d in dirs {
                fs::set_permissions(&d, fs::Permissions::from_mode(0o755))?;
            }

            let content = format!(
                "AetherFS read-only snapshot view\nworkspace_id: {ws_id}\nsnapshot_id: {snap_id}\ncreated_at: {}\n",
                now_rfc3339()
            );
            atomic_write_file(&staging.join(".READONLY_SNAPSHOT"), content.as_bytes())?;
            fs::rename(&staging, &view_dir)?;
            Ok(())
        })();

        if let Err(e) = build {
            let _ = remove_tree_force(&staging);
            return Err(e);
        }
        Ok(view_dir)
    }

    // ---- shared helpers for spawn / fork / rollback / rehydrate ----

    pub(crate) fn materialize_entry_blob(
        &self,
        hash: &str,
        dst: &Path,
        mode: u32,
    ) -> Result<(), WorkspaceError> {
        if hash.starts_with("env:") {
            let (env_id, subpath) = parse_env_blob_ref(hash).ok_or_else(|| {
                WorkspaceError::UsageError(format!("malformed env blob reference `{hash}`"))
            })?;
            let src = self.store.env_blob_source_path(&env_id, &subpath);
            let meta = fs::symlink_metadata(&src).map_err(|_| {
                WorkspaceError::PolicyRefusal {
                    code: "ENV_BASE_MISSING",
                    message: format!("env_base file `{hash}` missing at {}", src.display()),
                    recovery: "Rebuild or restore the referenced env_base before restoring this snapshot".into(),
                    next_command: None,
                }
            })?;
            if !meta.is_file() || meta.file_type().is_symlink() {
                return Err(WorkspaceError::PolicyRefusal {
                    code: "ENV_BASE_MISSING",
                    message: format!("env_base file `{hash}` is not a regular file"),
                    recovery: "Rebuild or restore the referenced env_base before restoring this snapshot".into(),
                    next_command: None,
                });
            }
            if fs::symlink_metadata(dst).is_ok() {
                remove_tree_force(dst)?;
            }
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            clone_path(&src, dst)?;
            fs::set_permissions(dst, fs::Permissions::from_mode(mode & 0o7777))?;
            return Ok(());
        }
        self.store.materialize_blob(hash, dst, mode)?;
        Ok(())
    }

    pub(crate) fn materialize_snapshot_entries(
        &self,
        snap_id: &str,
        work_dst: &Path,
        outputs_dst: &Path,
    ) -> Result<usize, WorkspaceError> {
        let entries = self.complete_entries(snap_id)?;
        self.validate_asset_entries(&self.store.db().snapshot_assets(snap_id)?, &entries)?;
        fs::create_dir_all(work_dst)?;
        fs::create_dir_all(outputs_dst)?;

        let mut dirs: Vec<&SnapshotEntry> =
            entries.iter().filter(|e| e.kind == "dir").collect();
        dirs.sort_by_key(|e| e.rel_path.matches('/').count());
        for e in &dirs {
            let base = if e.scope == "outputs" {
                outputs_dst
            } else {
                work_dst
            };
            let p = safe_join_rel(base, &e.rel_path)?;
            fs::create_dir_all(&p)?;
        }

        for e in entries.iter().filter(|e| e.kind != "dir") {
            let base = if e.scope == "outputs" {
                outputs_dst
            } else {
                work_dst
            };
            let dst = safe_join_rel(base, &e.rel_path)?;
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            match e.kind.as_str() {
                "file" => {
                    let hash = e.blob_hash.as_deref().ok_or_else(|| {
                        WorkspaceError::UsageError(format!(
                            "snapshot file {} missing blob_hash",
                            e.rel_path
                        ))
                    })?;
                    self.materialize_entry_blob(hash, &dst, e.mode.max(0) as u32)?;
                    let dur = if e.mtime_secs >= 0 {
                        Duration::new(e.mtime_secs as u64, e.mtime_nanos.clamp(0, 999_999_999) as u32)
                    } else {
                        Duration::from_secs(0)
                    };
                    if let Ok(f) = fs::File::open(&dst) {
                        let _ = f.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + dur));
                    }
                }
                "symlink" => {
                    if let Some(target) = e.symlink_target.as_deref() {
                        if fs::symlink_metadata(&dst).is_ok() {
                            remove_tree_force(&dst)?;
                        }
                        aetherfs_apfs::symlink_with_mode(Path::new(target), &dst, e.mode as u32)
                            .map_err(|err| WorkspaceError::PolicyRefusal {
                                code: "SYMLINK_RESTORE_FAILED",
                                message: format!("Cannot restore link {}/{} (mode {:04o}): {err}",
                                    e.scope, e.rel_path, e.mode),
                                recovery: "Check the saved link and its parent folder. The link target was not modified.".into(),
                                next_command: None,
                            })?;
                    }
                }
                _ => {}
            }
        }

        // Restore saved directory modes after contents are in place.
        let mut all_dirs = dirs;
        all_dirs.reverse();
        for e in all_dirs {
            let base = if e.scope == "outputs" {
                outputs_dst
            } else {
                work_dst
            };
            let p = safe_join_rel(base, &e.rel_path)?;
            fs::set_permissions(&p, fs::Permissions::from_mode(e.mode.max(0) as u32))?;
        }
        self.verify_restored_entries(work_dst, outputs_dst, &entries)?;
        crate::git_util::check_git_layout(work_dst)?;
        Ok(entries.len())
    }

    pub(crate) fn insert_snapshot_copy(
        &self,
        new_ws_id: &str,
        from_snap_id: &str,
        parent_snap_id: Option<String>,
        message: Option<String>,
    ) -> Result<String, WorkspaceError> {
        validate_component(new_ws_id, "ws_id")?;
        let mut entries = self.store.db().list_snapshot_entries(from_snap_id, None)?;
        let new_snap_id = format!("snap-{}", random_hex(6));
        for e in &mut entries {
            e.snap_id = new_snap_id.clone();
        }
        let file_count = entries.iter().filter(|e| e.kind == "file").count() as i64;
        let total_logical_bytes: i64 =
            entries.iter().filter(|e| e.kind == "file").map(|e| e.size_bytes).sum();
        let rec = SnapshotRecord {
            snap_id: new_snap_id.clone(),
            ws_id: new_ws_id.to_string(),
            parent_snap_id,
            message,
            file_count,
            total_logical_bytes,
            created_at: now_rfc3339(),
        };
        let mut git = self.git_entries(from_snap_id)?;
        for entry in &mut git {
            entry.snap_id.clone_from(&new_snap_id);
        }
        let tx = self.store.db().snapshot_transaction()?;
        self.store.db().restore_asset_bindings(new_ws_id, from_snap_id)?;
        let managed = self.store.db().snapshot_scratch_policy(from_snap_id)?;
        self.store.db().commit_snapshot_with_scratch(tx, &rec, &entries, &git, managed)?;
        Ok(new_snap_id)
    }
}

