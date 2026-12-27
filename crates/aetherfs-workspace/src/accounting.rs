use serde::{Deserialize, Serialize};

use crate::manager::{combine_usage, measure_optional_tree};
use crate::types::{TreeUsageSummary, WorkspacePaths};
use crate::{WorkspaceError, WorkspaceManager};

/// Per-workspace honest storage accounting separating COW-shared extents from private delta.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSpaceAccounting {
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub private_bytes: Option<u64>,
    pub cow_shared_bytes: Option<u64>,
    pub reclaimable_on_dehydrate_bytes: Option<u64>,
}

/// Global storage accounting across workspaces, CAS, env bases, git bases, and deliveries.
///
/// `sum_workspace_allocated_non_additive_bytes` and `max_workspace_cow_shared_bytes` are
/// intentionally excluded from `estimated_physical_footprint_bytes` because COW clones share
/// extents with bases and with each other (summing them would double-count shared blocks).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GlobalSpaceAccounting {
    pub measured_at: String,
    pub assets_logical_bytes: u64,
    pub assets_allocated_bytes: u64,
    pub unknown_private_workspaces: usize,
    pub snapshot_logical_reused_bytes: u64,
    pub metadata_allocated_bytes: u64,
    pub wal_allocated_bytes: u64,
    pub remote_mirrors_allocated_bytes: u64,
    pub other_managed_allocated_bytes: u64,
    pub total_workspace_logical_bytes: u64,
    pub sum_workspace_private_bytes: u64,
    pub max_workspace_cow_shared_bytes: u64,
    pub sum_workspace_allocated_non_additive_bytes: u64,
    pub cas_logical_bytes: u64,
    pub cas_allocated_bytes: u64,
    pub cas_compressed_bytes: u64,
    pub cas_uncompressed_bytes: u64,
    pub cas_dedup_ratio: f64,
    pub cas_compression_ratio: f64,
    #[serde(default)]
    pub cas_saved_bytes: u64,
    #[serde(default)]
    pub cas_savings_pct: f64,
    pub env_bases_allocated_bytes: u64,
    pub git_bases_allocated_bytes: u64,
    pub deliveries_allocated_bytes: u64,
    pub estimated_physical_footprint_bytes: u64,
    pub note: String,
}

pub(crate) fn build_workspace_space_accounting(
    work_usage: &Option<TreeUsageSummary>,
    outputs_usage: &Option<TreeUsageSummary>,
) -> WorkspaceSpaceAccounting {
    let combined = combine_usage(work_usage, outputs_usage);
    match combined {
        Some(u) => {
            let cow_shared = u.private_bytes.map(|p| u.logical_bytes.saturating_sub(p));
            WorkspaceSpaceAccounting {
                logical_bytes: u.logical_bytes,
                allocated_bytes: u.allocated_bytes,
                private_bytes: u.private_bytes,
                cow_shared_bytes: cow_shared,
                reclaimable_on_dehydrate_bytes: u.private_bytes,
            }
        }
        None => WorkspaceSpaceAccounting {
            logical_bytes: 0,
            allocated_bytes: 0,
            private_bytes: Some(0),
            cow_shared_bytes: Some(0),
            reclaimable_on_dehydrate_bytes: Some(0),
        },
    }
}

impl WorkspaceManager {
    /// Computes global space accounting without double-counting COW-shared workspace extents.
    pub fn global_space_accounting(&self) -> Result<GlobalSpaceAccounting, WorkspaceError> {
        self.global_space_with_stats(&self.store.storage_stats()?)
    }

    pub fn global_space_with_stats(
        &self,
        stats: &aetherfs_cas::StorageStats,
    ) -> Result<GlobalSpaceAccounting, WorkspaceError> {
        let mut usage = Vec::new();
        for ws in self.list_active_workspaces()? {
            let paths = self.workspace_paths(&ws.ws_id)?;
            let mut acc = build_workspace_space_accounting_for_paths(&paths);
            if ws.state == "active" && (!paths.work.is_dir() || !paths.outputs.is_dir()) {
                acc.private_bytes = None;
            }
            usage.push(acc);
        }
        Ok(Self::summarize_space(stats, usage.iter()))
    }

    pub fn summarize_space<'a>(
        stats: &aetherfs_cas::StorageStats,
        usage: impl IntoIterator<Item = &'a WorkspaceSpaceAccounting>,
    ) -> GlobalSpaceAccounting {
        let mut total_workspace_logical_bytes = 0u64;
        let mut sum_workspace_private_bytes = 0u64;
        let mut max_workspace_cow_shared_bytes = 0u64;
        let mut sum_workspace_allocated_non_additive_bytes = 0u64;
        let mut unknown_private_workspaces = 0;
        for acc in usage {
            total_workspace_logical_bytes =
                total_workspace_logical_bytes.saturating_add(acc.logical_bytes);
            if let Some(private) = acc.private_bytes {
                sum_workspace_private_bytes = sum_workspace_private_bytes.saturating_add(private);
            } else {
                unknown_private_workspaces += 1;
            }
            max_workspace_cow_shared_bytes =
                max_workspace_cow_shared_bytes.max(acc.cow_shared_bytes.unwrap_or(0));
            sum_workspace_allocated_non_additive_bytes =
                sum_workspace_allocated_non_additive_bytes.saturating_add(acc.allocated_bytes);
        }

        let cas_savings_pct = if stats.cas_logical_bytes > 0 {
            (stats.cas_saved_bytes as f64 / stats.cas_logical_bytes as f64) * 100.0
        } else {
            0.0
        };
        let estimated_physical_footprint_bytes = stats
            .cas_allocated_bytes
            .saturating_add(stats.assets_allocated_bytes)
            .saturating_add(stats.env_allocated_bytes)
            .saturating_add(stats.git_bases_allocated_bytes)
            .saturating_add(stats.deliveries_allocated_bytes)
            .saturating_add(stats.metadata_allocated_bytes)
            .saturating_add(stats.wal_allocated_bytes)
            .saturating_add(stats.remote_mirrors_allocated_bytes)
            .saturating_add(stats.other_managed_allocated_bytes)
            .saturating_add(sum_workspace_private_bytes);

        GlobalSpaceAccounting {
            measured_at: crate::git_util::now_rfc3339(),
            assets_logical_bytes:stats.assets_logical_bytes,
            assets_allocated_bytes:stats.assets_allocated_bytes,
            unknown_private_workspaces,
            snapshot_logical_reused_bytes: stats.snapshot_logical_reused_bytes,
            metadata_allocated_bytes: stats.metadata_allocated_bytes,
            wal_allocated_bytes: stats.wal_allocated_bytes,
            remote_mirrors_allocated_bytes: stats.remote_mirrors_allocated_bytes,
            other_managed_allocated_bytes: stats.other_managed_allocated_bytes,
            total_workspace_logical_bytes,
            sum_workspace_private_bytes,
            max_workspace_cow_shared_bytes,
            sum_workspace_allocated_non_additive_bytes,
            cas_logical_bytes: stats.cas_logical_bytes,
            cas_allocated_bytes: stats.cas_allocated_bytes,
            cas_compressed_bytes: stats.cas_compressed_bytes,
            cas_uncompressed_bytes: stats.cas_uncompressed_bytes,
            cas_dedup_ratio: stats.dedup_ratio,
            cas_compression_ratio: stats.cas_compression_ratio,
            cas_saved_bytes: stats.cas_saved_bytes,
            cas_savings_pct,
            env_bases_allocated_bytes: stats.env_allocated_bytes,
            git_bases_allocated_bytes: stats.git_bases_allocated_bytes,
            deliveries_allocated_bytes: stats.deliveries_allocated_bytes,
            estimated_physical_footprint_bytes,
            note: concat!(
                "Totals include the shared project library once, metadata, WAL, mirrors and other managed allocations. ",
                "Unknown private sizes are omitted. Snapshot reuse is logical, never a physical savings claim. ",
                "COW shared extents in workspaces are shared with env bases, git bases, or other clones; ",
                "workspace allocated_bytes and COW shared_bytes are NOT summed across workspaces. ",
                "Only private (unshared) bytes are additive across workspaces, while CAS, env bases, git bases, ",
                "and deliveries are counted once at their allocated footprint. ",
                "0 B private bytes means zero private delta, NOT zero total disk usage. ",
                "cas_dedup_ratio = cas_logical_bytes / cas_allocated_bytes; ",
                "cas_compression_ratio = cas_allocated_bytes / cas_logical_bytes. ",
                "estimated_physical_footprint_bytes is an estimate because uncompressed hot CAS blobs may still share COW extents with live clones. ",
                "cas_saved_bytes is logical bytes minus allocated CAS bytes, and cas_savings_pct is cas_saved_bytes / cas_logical_bytes * 100."
            )
            .to_string(),
        }
    }
}

pub(crate) fn build_workspace_space_accounting_for_paths(
    paths: &WorkspacePaths,
) -> WorkspaceSpaceAccounting {
    let work = measure_optional_tree(&paths.work).map(TreeUsageSummary::from);
    let outputs = measure_optional_tree(&paths.outputs).map(TreeUsageSummary::from);
    let mut acc = build_workspace_space_accounting(&work, &outputs);
    if (paths.work.exists() && work.is_none()) || (paths.outputs.exists() && outputs.is_none()) {
        acc.private_bytes = None;
        acc.cow_shared_bytes = None;
        acc.reclaimable_on_dehydrate_bytes = None;
    }
    acc
}
