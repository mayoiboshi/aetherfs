//! Per-workspace history thinning. Plans are never scheduled or applied on read.
use crate::{WorkspaceError, WorkspaceManager};
use aetherfs_cas::{CasError, MetaDb, SnapshotRecord};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryPolicy {
    pub keep_last: Option<u32>,
    pub keep_days: Option<u32>,
    pub max_bytes: Option<u64>,
    pub keep: BTreeSet<String>,
}
#[derive(Debug, Serialize)]
pub struct HistoryItem {
    pub snapshot: SnapshotRecord,
    pub protected_by: Option<&'static str>,
    pub delivery_ids: Vec<String>,
    pub asset_ids: Vec<String>,
    pub scratch_files: u64,
    pub scratch_bytes: u64,
    pub cas_bytes: u64,
    pub exclusive_cas_bytes: u64,
    pub selected: bool,
}
#[derive(Debug, Serialize)]
pub struct ContentUsage {
    pub path: String,
    pub cas_bytes: u64,
    pub checkpoints: Vec<String>,
    pub other_workspaces: Vec<String>,
    pub published: bool,
}
#[derive(Debug, Serialize)]
pub struct HistoryPlan {
    pub largest: Vec<ContentUsage>,
    pub ws_id: String,
    pub policy: HistoryPolicy,
    pub snapshots: Vec<HistoryItem>,
    pub selected: usize,
    /// Includes Git data, counted once per hash. Excludes mounts and env: references.
    pub cas_bytes: u64,
    pub remaining_cas_bytes: u64,
    pub other_workspace_bytes: u64,
    pub published_bytes: u64,
    pub orphan_bytes: u64,
    pub orphan_blobs: usize,
    pub private_bytes: Option<u64>,
    pub budget_reached: bool,
    pub confirmation: Option<String>,
    pub applied: bool,
    pub collected_blobs: usize,
    pub warnings: Vec<String>,
}

fn refuse(code: &'static str, msg: &str) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code,
        message: msg.into(),
        recovery: "Review workspace history and request a fresh preview.".into(),
        next_command: None,
    }
}

impl WorkspaceManager {
    /// A preview uses one SQLite read view. A confirmation builds a fresh plan under
    /// an exclusive workspace lease. An intervening database commit cannot upgrade
    /// a stale WAL read view to a writer.
    pub fn history_retention(
        &self,
        id: &str,
        policy: HistoryPolicy,
        confirm: Option<&str>,
    ) -> Result<HistoryPlan, WorkspaceError> {
        if policy.keep_last == Some(0) || policy.keep_days == Some(0) || policy.max_bytes == Some(0)
        {
            return Err(WorkspaceError::UsageError(
                "Retention limits must be positive".into(),
            ));
        }
        let (mut report, hashes) = {
            let _lease = self.workspace_guard(id, confirm.is_some())?;
            let _writer = confirm.map(|_| self.writer_guard(id)).transpose()?;
            let db = self.store.db();
            let tx = db.unchecked_transaction()?;
            let (mut plan, hashes) = self.history_plan(id, policy)?;
            let Some(token) = confirm else {
                return Ok(plan);
            };
            if plan.confirmation.as_deref() != Some(token) {
                return Err(refuse(
                    "HISTORY_PREVIEW_CHANGED",
                    "History or selection changed after preview",
                ));
            }
            let chosen: Vec<_> = plan
                .snapshots
                .iter()
                .filter(|x| x.selected)
                .map(|x| x.snapshot.snap_id.clone())
                .collect();
            MetaDb::prune_history_tx(&tx, id, &chosen)?;
            tx.commit().map_err(CasError::from)?;
            plan.applied = true;
            plan.confirmation = None;
            if self.refresh_index_md(id).is_err() {
                plan.warnings.push("index_refresh_pending".into());
            }
            (plan, hashes)
        };
        // The durable metadata commit happens first. A busy volume can delay GC,
        // never leave a surviving snapshot with missing files.
        match self.store.gc_history_blobs(&hashes) {
            Ok(n) => report.collected_blobs = n,
            Err(_) => report.warnings.push("gc_pending".into()),
        }
        Ok(report)
    }

    fn history_plan(
        &self,
        id: &str,
        policy: HistoryPolicy,
    ) -> Result<(HistoryPlan, Vec<String>), WorkspaceError> {
        let db = self.store.db();
        let ws = self.get_workspace(id)?;
        if !matches!(ws.state.as_str(), "active" | "dehydrated") {
            return Err(refuse("HISTORY_UNAVAILABLE", "Workspace is unavailable"));
        }
        let all = db.list_snapshots_for_workspace(id)?;
        if !all.is_empty()
            && !all
                .iter()
                .any(|s| Some(&s.snap_id) == ws.head_snapshot_id.as_ref())
        {
            return Err(refuse(
                "HISTORY_UNAVAILABLE",
                "Workspace has no verifiable HEAD",
            ));
        }
        if policy
            .keep
            .iter()
            .any(|k| !all.iter().any(|s| s.snap_id == *k))
        {
            return Err(WorkspaceError::UsageError(
                "Pinned snapshot does not belong to this workspace".into(),
            ));
        }
        let cutoff = policy
            .keep_days
            .map(|days| {
                Utc::now()
                    .checked_sub_signed(Duration::days(i64::from(days)))
                    .ok_or_else(|| WorkspaceError::UsageError("Day limit out of range".into()))
            })
            .transpose()?;
        let mut usage = db.history_usage(id)?;
        for r in self.rollback_history(id)? {
            for k in [
                r.safety_snapshot_id,
                r.previous_head_snapshot_id,
                Some(r.target_snapshot_id),
            ]
            .into_iter()
            .flatten()
            {
                usage.protected.entry(k).or_insert("rollback");
            }
        }
        let mut deliveries = BTreeMap::<String, Vec<String>>::new();
        for d in db.list_deliveries(Some(id))? {
            deliveries
                .entry(d.snapshot_id)
                .or_default()
                .push(d.delivery_id);
        }
        let mut groups = BTreeMap::<String, Vec<usize>>::new();
        let mut rows = vec![];
        let policy_set =
            policy.keep_last.is_some() || cutoff.is_some() || policy.max_bytes.is_some();
        let recent = all
            .len()
            .saturating_sub(policy.keep_last.unwrap_or(0) as usize);
        for (index, snapshot) in all.into_iter().enumerate() {
            let k = &snapshot.snap_id;
            let owner = usage.aliases.get(k).unwrap_or(k);
            groups.entry(owner.clone()).or_default().push(index);
            let date = DateTime::parse_from_rfc3339(&snapshot.created_at);
            let reason = if let Some(r) = usage.protected.get(k) {
                Some(*r)
            } else if policy.keep.contains(k) {
                Some("pinned")
            } else if date.is_err() || !db.has_snapshot_git(k)? {
                Some("legacy")
            } else if index >= recent {
                Some("recent")
            } else if cutoff.is_some_and(|limit| date.is_ok_and(|d| d >= limit)) {
                Some("age")
            } else {
                None
            };
            let (scratch_files, scratch_bytes) =
                usage.scratch.get(owner).copied().unwrap_or_default();
            let asset_ids = db
                .snapshot_assets(k)?
                .into_iter()
                .map(|a| a.asset_id)
                .collect();
            rows.push(HistoryItem {
                protected_by: reason,
                asset_ids,
                delivery_ids: deliveries.remove(k).unwrap_or_default(),
                scratch_files,
                scratch_bytes,
                snapshot,
                cas_bytes: 0,
                exclusive_cas_bytes: 0,
                selected: false,
            });
        }
        let mut by_owner = BTreeMap::<&str, Vec<usize>>::new();
        let mut counts = vec![];
        let mut total = 0u64;
        let (mut external, mut published) = (0, 0);
        let mut fingerprint = blake3::Hasher::new();
        fingerprint.update(b"afs-history-v1\0");
        fingerprint.update(self.home().root().as_os_str().as_encoded_bytes());
        for (i, (hash, blob)) in usage.blobs.iter().enumerate() {
            fingerprint.update(hash.as_bytes());
            let mut refs = 0;
            total += blob.allocated;
            if !blob.other_workspaces.is_empty() {
                external += blob.allocated
            }
            if blob.published {
                published += blob.allocated
            }
            for owner in &blob.owners {
                fingerprint.update(owner.as_bytes());
                let indexes = groups
                    .get(owner)
                    .ok_or_else(|| refuse("HISTORY_UNAVAILABLE", "Missing manifest owner"))?;
                refs += indexes.len();
                by_owner.entry(owner).or_default().push(i);
                for &index in indexes {
                    rows[index].cas_bytes += blob.allocated
                }
            }
            if refs == 1 && blob.other_workspaces.is_empty() && !blob.published {
                let owner = blob.owners.first().expect("local reference");
                rows[groups[owner][0]].exclusive_cas_bytes += blob.allocated;
            }
            counts.push((refs, blob.allocated));
        }
        // Show the largest distinct contents, including all checkpoints and
        // external workspaces holding them. Do not expose local absolute paths.
        let mut largest: Vec<_> = usage.blobs.values().filter(|b| b.allocated != 0).collect();
        largest.sort_by_key(|b| std::cmp::Reverse(b.allocated));
        let largest = largest
            .into_iter()
            .take(10)
            .map(|blob| ContentUsage {
                path: blob.example.clone(),
                cas_bytes: blob.allocated,
                checkpoints: blob
                    .owners
                    .iter()
                    .flat_map(|owner| {
                        groups[owner]
                            .iter()
                            .map(|&i| rows[i].snapshot.snap_id.clone())
                    })
                    .collect(),
                other_workspaces: blob.other_workspaces.iter().cloned().collect(),
                published: blob.published,
            })
            .collect();
        let mut remaining = total;
        let mut selected = 0;
        // Counts and age are minimum guarantees. An optional capacity budget
        // stops eviction as soon as the remaining distinct bytes fit.
        for row in &mut rows {
            if !policy_set || policy.max_bytes.is_some_and(|limit| remaining <= limit) {
                break;
            }
            if row.protected_by.is_some() {
                continue;
            }
            let k = &row.snapshot.snap_id;
            let owner = usage.aliases.get(k).unwrap_or(k);
            row.selected = true;
            selected += 1;
            if let Some(indices) = by_owner.get(owner.as_str()) {
                for &index in indices {
                    counts[index].0 -= 1;
                    if counts[index].0 == 0 {
                        remaining -= counts[index].1
                    }
                }
            }
        }
        let mut candidates = vec![];
        let mut private = Some(0u64);
        let mut orphan = 0u64;
        for ((hash, blob), (count, _)) in usage.blobs.iter().zip(counts) {
            if count != 0 || !blob.other_workspaces.is_empty() || blob.published {
                continue;
            }
            candidates.push(hash.clone());
            orphan += blob.allocated;
            let path = self.store.blob_path(hash);
            let bytes = path
                .symlink_metadata()
                .ok()
                .filter(|m| m.is_file() && m.nlink() == 1)
                .and_then(|_| aetherfs_apfs::private_size(&path).ok().flatten());
            private = private.zip(bytes).map(|(a, b)| a.saturating_add(b));
        }
        let budget_reached = policy.max_bytes.is_none_or(|limit| remaining <= limit);
        let mut report = HistoryPlan {
            largest,
            ws_id: id.to_string(),
            policy,
            snapshots: rows,
            selected,
            cas_bytes: total,
            remaining_cas_bytes: remaining,
            other_workspace_bytes: external,
            published_bytes: published,
            orphan_bytes: orphan,
            private_bytes: private,
            orphan_blobs: candidates.len(),
            budget_reached,
            confirmation: None,
            applied: false,
            collected_blobs: 0,
            warnings: vec![],
        };
        if selected > 0 {
            fingerprint.update(&serde_json::to_vec(&(
                &ws.head_snapshot_id,
                &ws.state,
                &report,
                &candidates,
            ))?);
            report.confirmation = Some(fingerprint.finalize().to_hex().to_string());
        }
        Ok((report, candidates))
    }
}
