//! Compare and protect both namespaces before the existing journaled swap.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::git_util::{now_rfc3339, random_hex, run_git, safe_join_rel};
use crate::health::dir_has_external_entries;
use crate::retention::verified_git;
use crate::{RollbackResult, WorkspaceError, WorkspaceManager};
use aetherfs_apfs::{clone_path, fsync_dir, remove_tree_force, write_metadata_never_index};
use aetherfs_cas::{JournalEntry, JournalOp, JournalPhase, SnapshotEntry, WorkspaceRecord};
use serde::{Deserialize, Serialize};

const SAMPLE: usize = 100;

#[derive(Debug, Serialize)]
pub struct RollbackPreview {
    pub ws_id: String,
    pub target_snapshot_id: String,
    pub previous_head_snapshot_id: Option<String>,
    pub safety_snapshot_id: Option<String>,
    pub needs_safety_snapshot: bool,
    pub has_changes: bool,
    pub files_total: usize,
    pub files: Vec<String>,
    pub git_changes: Vec<String>,
    pub staged: Vec<String>,
    pub untracked: Vec<String>,
    pub ignored: Vec<String>,
    pub excluded: Vec<String>,
    pub confirmation: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RestorePlan {
    target_snapshot_id: String,
    previous_head_snapshot_id: Option<String>,
    safety_snapshot_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RollbackReceipt {
    pub op_id: String,
    pub phase: JournalPhase,
    pub committed: bool,
    pub preserved: Option<std::path::PathBuf>,
    pub target_snapshot_id: String,
    pub previous_head_snapshot_id: Option<String>,
    pub safety_snapshot_id: Option<String>,
    pub updated_at: String,
}

fn refuse(code: &'static str, msg: &str) -> WorkspaceError {
    WorkspaceError::PolicyRefusal{code,message:msg.to_owned(),
        recovery:"Check the current files and preview the rollback again. Run afs repair for an interrupted operation.".into(),
        next_command:None}
}

type Key = (String, String);
type Contents = (String, i64, Option<String>, Option<String>);
type Manifest = BTreeMap<Key, Contents>;

fn git_roots(entries: &[SnapshotEntry]) -> BTreeSet<String> {
    entries
        .iter()
        .filter(|e| e.scope == "work" && e.kind == "file")
        .filter_map(|e| match e.rel_path.as_str() {
            ".git/HEAD" => Some(".".to_owned()),
            name => name.strip_suffix("/.git/HEAD").map(str::to_owned),
        })
        .collect()
}

fn entry_exists(path: &Path) -> Result<bool, WorkspaceError> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(WorkspaceError::Io(e)),
    }
}

fn branch(dir: &Path) -> Result<String, WorkspaceError> {
    if !dir
        .join(".git/HEAD")
        .symlink_metadata()
        .is_ok_and(|m| m.is_file())
    {
        return Err(refuse(
            "MISSING_REPOSITORY",
            "A bound repository is missing its Git HEAD",
        ));
    }
    run_git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .or_else(|_| run_git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]))
}

fn sample(list: &mut Vec<String>, item: String) {
    if list.len() < SAMPLE {
        list.push(item);
    }
}

impl WorkspaceManager {
    fn rollback_manifest(&self, entries: &[SnapshotEntry]) -> Result<Manifest, WorkspaceError> {
        let mut map = BTreeMap::new();
        for e in entries {
            let hash = e
                .blob_hash
                .as_deref()
                .map(|v| self.expected_content_hash(v))
                .transpose()?;
            map.insert(
                (e.scope.clone(), e.rel_path.clone()),
                (e.kind.clone(), e.mode, hash, e.symlink_target.clone()),
            );
        }
        Ok(map)
    }

    /// Journals are read only on demand, not by the workbench's activity poll.
    pub fn rollback_history(&self, id: &str) -> Result<Vec<RollbackReceipt>, WorkspaceError> {
        self.get_workspace(id)?;
        let mut receipts = Vec::new();
        for j in self.store.journals()?.list()? {
            if j.op != JournalOp::Rollback || j.db_row_id.as_deref() != Some(id) {
                continue;
            }
            let Some(detail) = j.detail else {
                continue;
            };
            let p = serde_json::from_str::<RestorePlan>(&detail).unwrap_or_else(|_| RestorePlan {
                target_snapshot_id: detail,
                previous_head_snapshot_id: None,
                safety_snapshot_id: None,
            });
            let safety_snapshot_id = if let Some(snap) = p.safety_snapshot_id
                && self
                    .store
                    .db()
                    .get_snapshot(&snap)?
                    .is_some_and(|s| s.ws_id == id)
            {
                Some(snap)
            } else {
                None
            };
            let committed = j.phase.is_committed()
                || (!j.phase.is_terminal() && self.store.db().rollback_committed(id, &j.op_id)?);
            receipts.push(RollbackReceipt {
                committed,
                preserved: j.preserved,
                op_id: j.op_id,
                phase: j.phase,
                target_snapshot_id: p.target_snapshot_id,
                previous_head_snapshot_id: p.previous_head_snapshot_id,
                safety_snapshot_id,
                updated_at: j.updated_at,
            });
        }
        receipts.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.op_id.cmp(&a.op_id))
        });
        Ok(receipts)
    }

    pub fn rollback_preview(
        &self,
        ws_id: &str,
        target: &str,
    ) -> Result<RollbackPreview, WorkspaceError> {
        let _lease = self.workspace_guard(ws_id, true)?;
        let ws = self.get_workspace(ws_id)?;
        self.prepare_rollback(&ws, target).map(|p| p.0)
    }

    fn prepare_rollback(
        &self,
        ws: &WorkspaceRecord,
        target_snap_id: &str,
    ) -> Result<(RollbackPreview, Vec<SnapshotEntry>), WorkspaceError> {
        let ws_id = ws.ws_id.as_str();
        if ws.state == "removed" {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_DEHYDRATED",
                message: "cannot rollback a removed workspace".into(),
                recovery: "Spawn a new workspace instead".into(),
                next_command: Some("afs spawn".into()),
            });
        }
        let snap = self
            .store
            .db()
            .get_snapshot(target_snap_id)?
            .ok_or_else(|| {
                WorkspaceError::NotFound(format!("snapshot `{target_snap_id}` not found"))
            })?;
        if snap.ws_id != ws_id {
            return Err(WorkspaceError::UsageError(format!(
                "snapshot {target_snap_id} belongs to workspace {}, not {ws_id}",
                snap.ws_id
            )));
        }

        let paths = self.workspace_paths(ws_id)?;
        if ws.state == "dehydrated"
            && (dir_has_external_entries(&paths.work) || dir_has_external_entries(&paths.outputs))
        {
            return Err(WorkspaceError::PolicyRefusal {
                code: "EXTERNAL_FILES_DETECTED",
                message: "external files appeared in the dehydrated workspace".into(),
                recovery: "Inspect and move the external files before rollback".into(),
                next_command: None,
            });
        }
        if self
            .store
            .db()
            .snapshot_scratch_policy(target_snap_id)?
            .is_none()
            && paths.work.join("scratch").symlink_metadata().is_ok()
            && !self.managed_scratch(ws_id, &paths.work)?
            && self.store.db().has_snapshot_git(target_snap_id)?
        {
            return Err(WorkspaceError::PolicyRefusal {
                code: "LEGACY_SCRATCH_UNKNOWN",
                message: "the old snapshot cannot prove it captured the current scratch path"
                    .into(),
                recovery: "Preserve scratch separately and inspect the old snapshot in a fork"
                    .into(),
                next_command: None,
            });
        }
        let target = self.complete_entries(target_snap_id)?;
        self.validate_asset_entries(&self.store.db().snapshot_assets(target_snap_id)?, &target)?;
        let cold = ws.state == "dehydrated";
        let scratch = self.managed_scratch(ws_id, &paths.work)?;
        let mut excluded = vec!["tmp/".into()];
        if scratch {
            excluded.push("work/scratch/".into());
        }
        let current = if cold {
            let previous = ws
                .head_snapshot_id
                .as_deref()
                .ok_or_else(|| refuse("MISSING_HEAD", "No archived checkpoint"))?;
            self.complete_entries(previous)?
        } else {
            self.check_live_assets(ws_id)?;
            self.live_entries(ws_id)?
        };
        let mut fingerprint = blake3::Hasher::new();
        fingerprint.update(&serde_json::to_vec(&(ws, target_snap_id, scratch))?);
        for e in current.iter().chain(&target) {
            fingerprint.update(&serde_json::to_vec(e)?);
        }
        let before = self.rollback_manifest(&current)?;
        let after = self.rollback_manifest(&target)?;
        let mut files = Vec::new();
        let mut git_changes = BTreeSet::new();
        let mut files_total = 0;
        for key in before
            .keys()
            .chain(after.keys().filter(|k| !before.contains_key(*k)))
        {
            if before.get(key) == after.get(key) {
                continue;
            }
            let (scope, rel) = key;
            if scope == "work"
                && let Some((root, detail)) = rel.split_once(".git/")
                && (root.is_empty() || root.ends_with('/'))
            {
                let group = if detail == "index" {
                    "index"
                } else if detail.ends_with("/stash") {
                    "stash"
                } else if detail == "HEAD" || detail.starts_with("refs/") {
                    detail
                } else if detail.starts_with("objects/") {
                    "objects"
                } else if detail.starts_with("logs/") {
                    "reflog"
                } else {
                    detail
                };
                git_changes.insert(format!("{root}.git/{group}"));
                continue;
            }
            files_total += 1;
            let action = if !after.contains_key(key) {
                "-"
            } else if !before.contains_key(key) {
                "+"
            } else {
                "~"
            };
            sample(&mut files, format!("{action} {scope}/{rel}"));
        }
        let has_changes = before != after;
        let mut safety_snapshot_id = None;
        if has_changes && let Some(head) = &ws.head_snapshot_id {
            // Compare actual file and Git bytes; timestamp-only changes do not
            // justify a second checkpoint. File-only legacy snapshots cannot qualify.
            if cold
                || (self.store.db().has_snapshot_git(head)?
                    && self.store.db().snapshot_scratch_policy(head)? == Some(scratch)
                    && before == self.rollback_manifest(&self.complete_entries(head)?)?)
            {
                safety_snapshot_id = Some(head.clone());
            }
        }
        let mut staged = Vec::new();
        let mut ignored = Vec::new();
        let mut untracked = Vec::new();
        if !cold && has_changes {
            let mut roots: BTreeSet<_> = self
                .store
                .db()
                .list_workspace_repos(ws_id)?
                .into_iter()
                .map(|r| r.rel_path)
                .collect();
            roots.extend(git_roots(&current));
            for rel in roots {
                let dir = safe_join_rel(&paths.work, &rel)?;
                // A deliberately removed child repository is a recoverable
                // absence. A directory that lost only .git is ambiguous.
                if rel != "."
                    && dir
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                {
                    continue;
                }
                let prefix = if rel == "." {
                    String::new()
                } else {
                    format!("{rel}/")
                };
                if !dir
                    .join(".git")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
                {
                    return Err(refuse(
                        "MISSING_REPOSITORY",
                        "A bound repository cannot be restored from the current directory",
                    ));
                }
                let status = verified_git(
                    &dir,
                    &[
                        "status",
                        "--porcelain=v1",
                        "--ignored",
                        "--no-renames",
                        "--untracked-files=all",
                        "-z",
                    ],
                )?;
                for line in status.split('\0').filter(|p| !p.is_empty()) {
                    let Some(name) = line.get(3..) else {
                        return Err(refuse("GIT_STATE_UNKNOWN", "Incomplete status record"));
                    };
                    let file = format!("{prefix}{name}");
                    match line.as_bytes()[0] {
                        b'?' => sample(&mut untracked, file),
                        b'!' => sample(&mut ignored, file),
                        b' ' => (),
                        _ => sample(&mut staged, file),
                    }
                }
            }
        }
        Ok((
            RollbackPreview {
                ws_id: ws_id.to_owned(),
                target_snapshot_id: target_snap_id.into(),
                previous_head_snapshot_id: ws.head_snapshot_id.clone(),
                needs_safety_snapshot: has_changes && safety_snapshot_id.is_none(),
                safety_snapshot_id,
                has_changes,
                files_total,
                files,
                git_changes: git_changes.into_iter().take(SAMPLE).collect(),
                staged,
                ignored,
                untracked,
                excluded,
                confirmation: fingerprint.finalize().to_hex().to_string(),
            },
            current,
        ))
    }

    pub(crate) fn verify_git_restore(&self, id: &str, work: &Path) -> Result<(), WorkspaceError> {
        let db = self.store.db();
        let snap = db
            .get_snapshot(id)?
            .ok_or_else(|| WorkspaceError::NotFound(id.into()))?;
        let mut workspace = self.get_workspace(&snap.ws_id)?;
        let mut roots = git_roots(&self.git_entries(id)?);
        roots.extend(
            db.restore_binding(&mut workspace, id)?
                .into_iter()
                .map(|r| r.rel_path),
        );
        if workspace.mode == "git" {
            roots.insert(".".into());
        }
        for root in roots {
            let dir = safe_join_rel(work, &root)?;
            if root != "."
                && dir
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                continue;
            }
            branch(&dir)?;
            let args = ["fsck", "--connectivity-only", "--no-dangling"];
            // An unborn branch can have an empty cached index tree not stored
            // as an object yet. Verify the empty index independently and check
            // all refs and objects without that cache extension.
            if !crate::git_util::git_success(&dir, &["rev-parse", "--verify", "HEAD"])
                && verified_git(&dir, &["ls-files", "--stage", "-z"])?.is_empty()
            {
                let temp = tempfile::Builder::new()
                    .prefix("empty-index-")
                    .tempdir_in(self.home().tmp_dir())?;
                // fsck also inspects the worktree's default index even with
                // GIT_INDEX_FILE. Move only the staged verification copy,
                // never the live workspace, and restore the exact same inode.
                let empty = dir.join(".git/index");
                let saved = temp.path().join("index");
                let present = empty.try_exists()?;
                if present {
                    fs::rename(&empty, &saved)?;
                }
                let verified = run_git(&dir, &args);
                if present {
                    fs::rename(&saved, &empty)?;
                }
                verified?;
            } else {
                run_git(&dir, &args)?;
            }
        }
        Ok(())
    }

    pub fn rollback(
        &self,
        ws_id: &str,
        target_snap_id: &str,
    ) -> Result<RollbackResult, WorkspaceError> {
        self.rollback_checked(ws_id, target_snap_id, None)
    }

    pub fn rollback_checked(
        &self,
        ws_id: &str,
        target_snap_id: &str,
        expected: Option<&str>,
    ) -> Result<RollbackResult, WorkspaceError> {
        self.execute_rollback(ws_id, target_snap_id, expected, |_| Ok(()))
    }

    pub(crate) fn execute_rollback(
        &self,
        ws_id: &str,
        target_snap_id: &str,
        expected: Option<&str>,
        observe: impl Fn(&str) -> Result<(), WorkspaceError>,
    ) -> Result<RollbackResult, WorkspaceError> {
        let _lease = self.workspace_guard(ws_id, true)?;
        let ws = self.get_workspace(ws_id)?;
        let (preview, current) = self.prepare_rollback(&ws, target_snap_id)?;
        if expected.is_some_and(|v| v != preview.confirmation) {
            return Err(refuse(
                "ROLLBACK_PREVIEW_STALE",
                "Files or Git state changed after preview",
            ));
        }
        let paths = self.workspace_paths(ws_id)?;
        let home = self.home();
        let skip_scratch = self.managed_scratch(ws_id, &paths.work)?;
        let op_id = format!("rb-{}", random_hex(6));
        let staging_root = home.tmp_dir().join(format!("rollback-{op_id}"));
        let q_path = home.quarantine_dir().join(&op_id);
        if staging_root.try_exists()? || q_path.try_exists()? {
            return Err(refuse(
                "ROLLBACK_PATH_IN_USE",
                "Unexpected rollback destination",
            ));
        }
        let journals = self.store.journals()?;

        let mut journal = JournalEntry::new(JournalOp::Rollback, format!("rollback-{op_id}"));
        journal.original_tree = Some(if ws.state == "active" {
            aetherfs_cas::TreeSeal::active(
                &current,
                skip_scratch
                    .then(|| aetherfs_cas::scratch_identity(&paths.work))
                    .flatten(),
            )?
        } else {
            aetherfs_cas::TreeSeal::archived()
        });
        journal.pin_original(&paths.root)?;
        journal.target_path = Some(paths.root.clone());
        journal.db_table = Some("workspaces".into());
        journal.db_row_id = Some(ws_id.into());
        let safety_snapshot_id = if preview.needs_safety_snapshot {
            Some(format!("snap-{}", random_hex(6)))
        } else {
            preview.safety_snapshot_id.clone()
        };
        journal.detail = Some(serde_json::to_string(&RestorePlan {
            target_snapshot_id: target_snap_id.into(),
            previous_head_snapshot_id: ws.head_snapshot_id.clone(),
            safety_snapshot_id: safety_snapshot_id.clone(),
        })?);
        journal.quarantine_path = Some(q_path.clone());
        journal.temp_paths = vec![staging_root.clone()];
        journals.write(&mut journal)?;

        let mut scratch = None;
        let build_staged = (|| -> Result<(), WorkspaceError> {
            fs::create_dir_all(staging_root.join("work"))?;
            fs::create_dir_all(staging_root.join("outputs"))?;
            self.materialize_snapshot_entries(
                target_snap_id,
                &staging_root.join("work"),
                &staging_root.join("outputs"),
            )?;

            self.verify_git_restore(target_snap_id, &staging_root.join("work"))?;
            if preview.needs_safety_snapshot {
                observe("before-protection")?;
                self.capture_checkpoint(
                    ws_id,
                    Some(format!("Before rollback to {target_snap_id}")),
                    safety_snapshot_id.as_deref(),
                    |_, _, _| Ok(()),
                )?;
            }
            if let Some(id) = &safety_snapshot_id {
                let saved = self.complete_entries(id)?;
                if self.rollback_manifest(&saved)? != self.rollback_manifest(&current)? {
                    return Err(refuse(
                        "WORKSPACE_CHANGED",
                        "Safety checkpoint differs from preview",
                    ));
                }
                // Verify a real independent restoration, not just the metadata.
                let check = tempfile::Builder::new()
                    .prefix("verify-safety-")
                    .tempdir_in(home.tmp_dir())?;
                let work = check.path().join("work");
                self.materialize_snapshot_entries(id, &work, &check.path().join("outputs"))?;
                self.verify_git_restore(id, &work)?;
            }
            observe("protected")?;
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
            observe("before-swap")?;
            let verify_source = |root: &Path| -> Result<(), WorkspaceError> {
                let work = root.join("work");
                let outputs = root.join("outputs");
                if ws.state == "active" {
                    if self.managed_scratch(ws_id, &work)? != skip_scratch {
                        return Err(refuse("WORKSPACE_CHANGED", "Scratch directory changed"));
                    }
                    self.verify_entries(&work, &outputs, &current, skip_scratch)?;
                } else if dir_has_external_entries(&work) || dir_has_external_entries(&outputs) {
                    return Err(refuse(
                        "EXTERNAL_FILES_DETECTED",
                        "Archived workspace changed during rollback",
                    ));
                }
                Ok(())
            };
            verify_source(&paths.root)?;
            if !journal.original_at(&paths.root)? {
                return Err(refuse("WORKSPACE_CHANGED", "Workspace disappeared"));
            }
            fs::rename(&paths.root, &q_path)?;
            moved_old_root = true;
            observe("quarantined")?;
            verify_source(&q_path)?;
            fs::rename(&staging_root, &paths.root)?;
            observe("swapped")?;
            fsync_dir(&home.workspaces_dir())?;
            fsync_dir(&home.quarantine_dir())?;

            let mut updated = ws.clone();
            updated.head_snapshot_id = Some(target_snap_id.to_string());
            updated.state = "active".to_string();
            self.store
                .db()
                .restore_binding(&mut updated, target_snap_id)?;
            if updated.mode == "git" {
                updated.current_branch = Some(branch(&paths.work)?);
            }
            updated.updated_at = now_rfc3339();
            observe("before-commit")?;
            verify_source(&q_path)?;
            self.store.db().save_restored_workspace(
                &updated,
                scratch.as_deref(),
                Some(&journal.op_id),
            )?;
            Ok(())
        })();

        if let Err(e) = swap_result
            && !self.store.db().rollback_committed(ws_id, &journal.op_id)?
        {
            if moved_old_root {
                if !journal.original_at(&q_path).unwrap_or(false) {
                    return Err(refuse(
                        "ROLLBACK_PENDING",
                        "Cannot verify the original directory in quarantine",
                    ));
                }
                if entry_exists(&paths.root)? {
                    let conflicts = q_path.with_extension("uncommitted");
                    if entry_exists(&conflicts)? {
                        return Err(refuse(
                            "ROLLBACK_PENDING",
                            "An interrupted replacement already exists",
                        ));
                    }
                    fs::rename(&paths.root, &conflicts)?;
                    fsync_dir(&home.quarantine_dir())?;
                    journal.preserved = Some(conflicts);
                }
                fs::rename(&q_path, &paths.root)?;
                fsync_dir(&home.workspaces_dir())?;
            }
            let _ = remove_tree_force(&staging_root);
            journal.phase = JournalPhase::RolledBack;
            journals.write(&mut journal)?;
            if let Some(path) = journal.preserved {
                return Err(WorkspaceError::PolicyRefusal{
                    code:"ROLLBACK_RESTORED",
                    message:format!("Original workspace restored. Interrupted replacement retained at {}: {e}",path.display()),
                    recovery:"Review both directories before proceeding. The retained copy is excluded from GC.".into(),
                    next_command:Some(format!("afs rollback --ws {ws_id} --history --json")),
                });
            }
            return Err(e);
        }

        let finish = (|| -> Result<(), WorkspaceError> {
            observe("committed")?;
            journal.phase = JournalPhase::Committed;
            journals.write(&mut journal)?;
            journal.preserved =
                aetherfs_cas::finish_saved_tree(&q_path, journal.original_tree.as_ref())?;
            fsync_dir(&home.quarantine_dir())?;
            self.refresh_index_md(ws_id)?;
            journal.phase = JournalPhase::Completed;
            journals.write(&mut journal)?;

            Ok(())
        })();
        if let Err(e) = finish {
            return Err(WorkspaceError::PolicyRefusal {
                code: "ROLLBACK_COMMITTED",
                message: format!("Restored {target_snap_id}. Cleanup is incomplete: {e}"),
                recovery: "Do not start another rollback. Review the receipt, then run afs repair."
                    .into(),
                next_command: Some(format!("afs rollback --ws {ws_id} --history --json")),
            });
        }

        Ok(RollbackResult {
            ws_id: ws_id.to_string(),
            restored_snapshot_id: target_snap_id.to_string(),
            previous_head_snapshot_id: previous_head,
            safety_snapshot_id,
            safety_created: preview.needs_safety_snapshot,
            preserved: journal.preserved,
            entries_restored,
        })
    }
}
