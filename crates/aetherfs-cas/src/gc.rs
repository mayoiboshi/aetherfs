use std::collections::HashSet;
use std::fs;
use std::os::macos::fs::MetadataExt;
use std::path::{Path, PathBuf};

use aetherfs_apfs::{fsync_dir, remove_tree_force};
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::CasError;
use crate::cas::{CasStore, random_hex_suffix, validate_hash};
use crate::journal::{JournalEntry, JournalOp, JournalPhase};

/// Report produced by dry-run or applied garbage collection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub dry_run: bool,
    pub unreferenced_blobs: Vec<String>,
    pub unreferenced_env_bases: Vec<String>,
    pub unreferenced_git_bases: Vec<String>,
    pub stale_views: Vec<PathBuf>,
    pub orphaned_quarantine: Vec<PathBuf>,
    pub reclaimed_allocated_bytes: u64,
}

impl GcReport {
    /// Total number of items selected for reclamation.
    pub fn total_items(&self) -> usize {
        self.unreferenced_blobs.len()
            + self.unreferenced_env_bases.len()
            + self.unreferenced_git_bases.len()
            + self.stale_views.len()
            + self.orphaned_quarantine.len()
    }
}

/// Aggregate storage statistics across CAS blobs, bases, workspaces, and snapshots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageStats {
    #[serde(default)]
    pub snapshot_logical_reused_bytes: u64,
    #[serde(default)]
    pub metadata_allocated_bytes: u64,
    #[serde(default)]
    pub wal_allocated_bytes: u64,
    #[serde(default)]
    pub remote_mirrors_allocated_bytes: u64,
    #[serde(default)]
    pub other_managed_allocated_bytes: u64,
    #[serde(default)]
    pub asset_count: u64,
    #[serde(default)]
    pub asset_mount_count: u64,
    #[serde(default)]
    pub assets_logical_bytes: u64,
    #[serde(default)]
    pub assets_allocated_bytes: u64,
    pub blob_count: u64,
    pub cas_logical_bytes: u64,
    pub cas_allocated_bytes: u64,
    pub cas_saved_bytes: u64,
    pub dedup_ratio: f64,
    pub env_base_count: u64,
    pub env_allocated_bytes: u64,
    pub git_base_count: u64,
    pub workspace_count: u64,
    pub snapshot_count: u64,
    #[serde(default)]
    pub cas_compressed_blob_count: usize,
    #[serde(default)]
    pub cas_uncompressed_blob_count: usize,
    #[serde(default)]
    pub cas_compression_ratio: f64,
    #[serde(default)]
    pub git_bases_allocated_bytes: u64,
    #[serde(default)]
    pub deliveries_allocated_bytes: u64,
    #[serde(default)]
    pub cas_compressed_bytes: u64,
    #[serde(default)]
    pub cas_uncompressed_bytes: u64,
}

fn path_allocated_bytes(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() {
                let mut total = (meta.st_blocks() * 512) as u64;
                if let Ok(rd) = fs::read_dir(path) {
                    for child in rd.flatten() {
                        total = total.saturating_add(path_allocated_bytes(&child.path()));
                    }
                }
                total
            } else {
                (meta.st_blocks() * 512) as u64
            }
        }
        Err(_) => 0,
    }
}

fn list_direct_children(dir: &Path) -> Result<Vec<PathBuf>, CasError> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| CasError::io(dir, e))? {
        let entry = entry.map_err(|e| CasError::io(dir, e))?;
        out.push(entry.path());
    }
    out.sort();
    Ok(out)
}

impl CasStore {
    /// Dry-run or apply garbage collection of unreferenced objects.
    pub fn gc(&self, apply: bool, include_env: bool) -> Result<GcReport, CasError> {
        let _guard = self.home.maintenance_guard(apply)?;
        let referenced_blobs = self.db.referenced_blob_hashes()?;
        let mut report = GcReport {
            dry_run: !apply,
            ..Default::default()
        };

        let mut blob_hashes: HashSet<String> = HashSet::new();
        for rec in self.db.list_blobs()? {
            if !referenced_blobs.contains(&rec.hash) {
                blob_hashes.insert(rec.hash);
            }
        }
        for shard in list_direct_children(&self.home.cas_dir())? {
            if !shard.is_dir() {
                continue;
            }
            let shard_name = shard
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if shard_name == ".metadata_never_index" || shard_name.len() != 2 {
                continue;
            }
            for file in list_direct_children(&shard)? {
                if !file.is_file() {
                    continue;
                }
                if let Some(name) = file.file_name().map(|s| s.to_string_lossy().into_owned()) {
                    if validate_hash(&name).is_ok() && !referenced_blobs.contains(&name) {
                        blob_hashes.insert(name);
                    }
                }
            }
        }
        report.unreferenced_blobs = blob_hashes.into_iter().collect();
        report.unreferenced_blobs.sort();

        for hash in &report.unreferenced_blobs {
            let p = self.blob_path(hash);
            if p.exists() {
                report.reclaimed_allocated_bytes =
                    report.reclaimed_allocated_bytes.saturating_add(path_allocated_bytes(&p));
            } else if let Some(rec) = self.db.get_blob(hash)? {
                report.reclaimed_allocated_bytes = report
                    .reclaimed_allocated_bytes
                    .saturating_add(rec.allocated_bytes.max(0) as u64);
            }
        }

        if include_env {
            for rec in self.env_gc_candidates()? {
                report.unreferenced_env_bases.push(rec.env_id);
            }
            report.unreferenced_env_bases.sort();
            for env_id in &report.unreferenced_env_bases {
                let dir = self.home.env_base_dir(env_id);
                report.reclaimed_allocated_bytes = report
                    .reclaimed_allocated_bytes
                    .saturating_add(path_allocated_bytes(&dir));
            }
        }

        let ws_list = self.db.list_workspaces()?;
        let protected_oids = self.db.protected_base_commit_oids()?;
        for base in self.db.list_git_bases()? {
            let used_by_commit = protected_oids.contains(&base.commit_oid)
                || ws_list.iter().any(|ws| {
                    ws.state != "removed" && ws.base_commit.as_deref() == Some(base.commit_oid.as_str())
                });
            let used_by_key = ws_list.iter().any(|ws| {
                ws.state != "removed"
                    && (ws.current_branch.as_deref() == Some(base.base_key.as_str())
                        || ws.origin_git_dir.as_deref() == Some(base.base_key.as_str()))
            });
            if !used_by_commit && !used_by_key {
                report.unreferenced_git_bases.push(base.base_key);
            }
        }
        report.unreferenced_git_bases.sort();
        for key in &report.unreferenced_git_bases {
            let dir = self.home.git_base_dir(key);
            report.reclaimed_allocated_bytes = report
                .reclaimed_allocated_bytes
                .saturating_add(path_allocated_bytes(&dir));
        }

        let active_ws = self.db.active_workspace_ids()?;
        for view in list_direct_children(&self.home.views_dir())? {
            let name = view
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name == ".metadata_never_index" {
                continue;
            }
            let belongs_to_active = active_ws.contains(&name)
                || active_ws.iter().any(|ws_id| name.starts_with(&format!("{ws_id}-")));
            if !belongs_to_active {
                report.reclaimed_allocated_bytes = report
                    .reclaimed_allocated_bytes
                    .saturating_add(path_allocated_bytes(&view));
                report.stale_views.push(view);
            }
        }

        let active_q_refs: HashSet<PathBuf> = self
            .journals()?
            .list_for_gc()?
            .into_iter()
            .filter(|j| !j.phase.is_terminal())
            .filter_map(|j| j.quarantine_path)
            .collect();
        for q in list_direct_children(&self.home.quarantine_dir())? {
            let name = q
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name == ".metadata_never_index"
                || name.ends_with(".uncommitted")
                || name.starts_with("del-ws-")
                || name.starts_with("del-project-")
            {
                continue;
            }
            if !active_q_refs.contains(&q) {
                report.reclaimed_allocated_bytes = report
                    .reclaimed_allocated_bytes
                    .saturating_add(path_allocated_bytes(&q));
                report.orphaned_quarantine.push(q);
            }
        }

        if !apply || report.total_items() == 0 {
            return Ok(report);
        }

        self.apply_gc(report, true)
    }

    /// Recheck live references under the same exclusive maintenance lock as GC.
    /// Never collect other orphaned objects as a side effect of thinning history.
    pub fn gc_history_blobs(&self, hashes: &[String]) -> Result<usize, CasError> {
        if hashes.is_empty() {
            return Ok(0);
        }
        let _guard = self.home.maintenance_guard(true)?;
        let protected = self.db.referenced_blob_hashes()?;
        let mut report = GcReport::default();
        for hash in hashes {
            crate::validate_hash(hash)?;
            if !protected.contains(hash) {
                let path = self.blob_path(hash);
                if !path.symlink_metadata().is_ok_and(|s| s.is_file())
                    || !path
                        .parent()
                        .is_some_and(|p| p.symlink_metadata().is_ok_and(|s| s.is_dir()))
                {
                    return Err(CasError::InvalidInput(
                        "Recheck missing or replaced CAS files before GC".into(),
                    ));
                }
                report.unreferenced_blobs.push(hash.clone());
            }
        }
        report.unreferenced_blobs.sort();
        report.unreferenced_blobs.dedup();
        if report.unreferenced_blobs.is_empty() {
            return Ok(0);
        }
        Ok(self.apply_gc(report, false)?.unreferenced_blobs.len())
    }

    fn apply_gc(&self, report: GcReport, sweep_empty_shards: bool) -> Result<GcReport, CasError> {
        let journals = self.journals()?;
        let q_session = self
            .home
            .quarantine_dir()
            .join(format!("gc-{}", random_hex_suffix(6)));
        let mut journal = JournalEntry::new(
            JournalOp::Gc,
            format!("gc-{}", random_hex_suffix(4)),
        );
        journal.target_path = Some(self.home.root().to_path_buf());
        journal.quarantine_path = Some(q_session.clone());
        journal.detail = Some("cas/git/env gc".into());
        journals.write(&mut journal)?;

        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        let apply_result = (|| -> Result<(), CasError> {
            for sub in ["blobs", "env", "git", "views"] {
                fs::create_dir_all(q_session.join(sub))
                    .map_err(|e| CasError::io(q_session.join(sub), e))?;
            }
            journal.phase = JournalPhase::Prepared;
            journals.write(&mut journal)?;

            for hash in &report.unreferenced_blobs {
                let src = self.blob_path(hash);
                if src.exists() {
                    let dst = q_session.join("blobs").join(hash);
                    fs::rename(&src, &dst).map_err(|e| CasError::io(&src, e))?;
                    moved.push((src, dst));
                }
            }
            for env_id in &report.unreferenced_env_bases {
                let src = self.home.env_base_dir(env_id);
                if src.exists() {
                    let dst = q_session.join("env").join(env_id);
                    fs::rename(&src, &dst).map_err(|e| CasError::io(&src, e))?;
                    moved.push((src, dst));
                }
            }
            for key in &report.unreferenced_git_bases {
                let src = self.home.git_base_dir(key);
                if src.exists() {
                    let dst = q_session.join("git").join(key);
                    fs::rename(&src, &dst).map_err(|e| CasError::io(&src, e))?;
                    moved.push((src, dst));
                }
            }
            for (idx, view) in report.stale_views.iter().enumerate() {
                if view.exists() {
                    let dst = q_session.join("views").join(format!("{idx}"));
                    fs::rename(view, &dst).map_err(|e| CasError::io(view, e))?;
                    moved.push((view.clone(), dst));
                }
            }

            let tx = self.db.unchecked_transaction()?;
            for hash in &report.unreferenced_blobs {
                tx.execute("DELETE FROM blobs WHERE hash = ?1", params![hash])?;
            }
            for env_id in &report.unreferenced_env_bases {
                tx.execute("DELETE FROM env_bases WHERE env_id = ?1", params![env_id])?;
            }
            for key in &report.unreferenced_git_bases {
                tx.execute("DELETE FROM git_bases WHERE base_key = ?1", params![key])?;
            }
            tx.commit()?;

            journal.phase = JournalPhase::Committed;
            journals.write(&mut journal)?;

            remove_tree_force(&q_session)?;
            for q in &report.orphaned_quarantine {
                if q.exists() && q.starts_with(self.home.quarantine_dir()) {
                    let is_dir_no_link = fs::symlink_metadata(q)
                        .map(|m| m.file_type().is_dir() && !m.file_type().is_symlink())
                        .unwrap_or(false);
                    if is_dir_no_link {
                        remove_tree_force(q)?;
                    } else {
                        let _ = fs::remove_file(q);
                    }
                }
            }
            fsync_dir(&self.home.quarantine_dir())?;
            journal.phase = JournalPhase::Completed;
            journals.write(&mut journal)?;
            Ok(())
        })();

        if let Err(err) = apply_result {
            if !journal.phase.is_committed() {
                for (orig, qpath) in moved.into_iter().rev() {
                    if qpath.exists() && !orig.exists() {
                        if let Some(parent) = orig.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let _ = fs::rename(qpath, orig);
                    }
                }
                let _ = Self::remove_path_force(&q_session);
            }
            return Err(err);
        }

        if sweep_empty_shards {
            for shard in list_direct_children(&self.home.cas_dir())? {
                if shard.is_dir() {
                    let _ = fs::remove_dir(&shard);
                }
            }
        }

        Ok(report)
    }

    /// Reports aggregate CAS, environment, git base, workspace, and snapshot statistics.
    pub fn storage_stats(&self) -> Result<StorageStats, CasError> {
        let db = &self.db;
        let blob_count = db.count_table("blobs")?.max(0) as u64;
        let cas_logical_bytes = db.sum_column("blobs", "logical_bytes")?.max(0) as u64;
        let cas_allocated_bytes = db.sum_column("blobs", "allocated_bytes")?.max(0) as u64;
        let cas_saved_bytes = cas_logical_bytes.saturating_sub(cas_allocated_bytes);
        let dedup_ratio = if cas_allocated_bytes > 0 {
            cas_logical_bytes as f64 / cas_allocated_bytes as f64
        } else {
            0.0
        };

        // Count repeated logical references, not a claim about physical extents.
        // Snapshot totals include aliases. Each distinct locator contributes once.
        let repeated: i64 = db.connection().query_row(
            "SELECT MAX(0, (SELECT COALESCE(SUM(total_logical_bytes),0) FROM snapshots)
             - (SELECT COALESCE(SUM(bytes),0) FROM
                (SELECT MAX(size_bytes) bytes FROM snapshot_entries
                 WHERE kind='file' AND blob_hash IS NOT NULL GROUP BY blob_hash)))",
            [],
            |r| r.get(0),
        )?;
        let root = self.home.root();
        let mut other = [
            "backups",
            "views",
            "quarantine",
            "journals",
            "tmp",
            "meta.db-shm",
            "apply-locks",
            "config.json",
            "links",
        ]
        .iter()
        .map(|name| path_allocated_bytes(&root.join(name)))
        .sum::<u64>();
        for ws in db.list_workspaces()? {
            let dir = self.home.workspaces_dir().join(ws.ws_id);
            for name in ["tmp", ".agent-home", ".aetherfs", "INDEX.md"] {
                other = other.saturating_add(path_allocated_bytes(&dir.join(name)));
            }
        }
        // Never walk game directories to compute the ledger.
        let (asset_count,asset_mount_count,assets_logical_bytes,assets_allocated_bytes)=db.connection().query_row(
            "SELECT COUNT(*),(SELECT COUNT(*) FROM workspace_assets),
            COALESCE(SUM(logical_bytes),0),COALESCE(SUM(allocated_bytes),0) FROM project_assets",
            [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        Ok(StorageStats {
            asset_count,asset_mount_count,assets_logical_bytes,assets_allocated_bytes,
            snapshot_logical_reused_bytes: repeated as u64,
            metadata_allocated_bytes: path_allocated_bytes(&self.home.meta_db_path()),
            wal_allocated_bytes: path_allocated_bytes(&root.join("meta.db-wal")),
            remote_mirrors_allocated_bytes: path_allocated_bytes(&root.join("bases/git-remotes")),
            other_managed_allocated_bytes: other,
            blob_count,
            cas_logical_bytes,
            cas_allocated_bytes,
            cas_saved_bytes,
            dedup_ratio,
            env_base_count: db.count_table("env_bases")?.max(0) as u64,
            env_allocated_bytes: db.sum_column("env_bases", "allocated_bytes")?.max(0) as u64,
            git_base_count: db.count_table("git_bases")?.max(0) as u64,
            workspace_count: db.count_table("workspaces")?.max(0) as u64,
            snapshot_count: db.count_table("snapshots")?.max(0) as u64,
            cas_compressed_blob_count: count_blobs_by_compressed(db, true)?,
            cas_uncompressed_blob_count: count_blobs_by_compressed(db, false)?,
            cas_compression_ratio: if cas_logical_bytes > 0 {
                cas_allocated_bytes as f64 / cas_logical_bytes as f64
            } else {
                0.0
            },
            git_bases_allocated_bytes: db.sum_column("git_bases", "allocated_bytes")?.max(0) as u64,
            deliveries_allocated_bytes: path_allocated_bytes(&self.home.deliveries_dir()),
            cas_compressed_bytes: sum_blobs_allocated_by_compressed(db, true)?,
            cas_uncompressed_bytes: sum_blobs_allocated_by_compressed(db, false)?,
        })
    }
}

fn sum_blobs_allocated_by_compressed(
    db: &crate::db::MetaDb,
    compressed: bool,
) -> Result<u64, CasError> {
    let n: i64 = db.connection().query_row(
        "SELECT COALESCE(SUM(allocated_bytes), 0) FROM blobs WHERE compressed = ?1",
        rusqlite::params![compressed],
        |r| r.get(0),
    )?;
    Ok(n.max(0) as u64)
}

/// Git base rows historically recorded `allocated_bytes = 0`; measure real on-disk blocks for honesty.

fn count_blobs_by_compressed(db: &crate::db::MetaDb, compressed: bool) -> Result<usize, CasError> {
    let n: i64 = db.connection().query_row(
        "SELECT COUNT(*) FROM blobs WHERE compressed = ?1",
        rusqlite::params![compressed],
        |r| r.get(0),
    )?;
    Ok(n.max(0) as usize)
}
