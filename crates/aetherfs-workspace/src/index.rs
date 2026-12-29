use std::path::Path;

use aetherfs_apfs::atomic_write_file;

use crate::WorkspaceError;
use crate::WorkspaceManager;
use crate::git_util::now_rfc3339;

impl WorkspaceManager {
    /// Renders human-readable `INDEX.md` content for a workspace.
    pub fn render_index_md(&self, ws_id: &str) -> Result<String, WorkspaceError> {
        let detail = self.workspace_detail(ws_id)?;
        Ok(self.index_from_detail(&detail, self.global_space_accounting().ok().as_ref()))
    }

    /// Event-driven rendering must never enumerate unrelated workspaces.
    pub fn index_from_detail(&self, detail: &crate::WorkspaceDetail,
        global: Option<&crate::GlobalSpaceAccounting>) -> String {
        let ws = &detail.workspace;
        let mut out = String::new();

        out.push_str(&format!("# Workspace {} (`{}`)\n\n", ws.name, ws.ws_id));
        out.push_str("| Field | Value |\n|---|---|\n");
        out.push_str(&format!("| Mode | `{}` |\n", ws.mode));
        out.push_str(&format!("| State | `{}` |\n", ws.state));
        out.push_str(&format!("| Origin path | `{}` |\n", ws.origin_path));
        if let Some(gd) = &ws.origin_git_dir {
            out.push_str(&format!("| Origin git dir | `{gd}` |\n"));
        }
        if let Some(bc) = &ws.base_commit {
            out.push_str(&format!("| Base commit | `{bc}` |\n"));
        }
        if let Some(branch) = &ws.current_branch {
            out.push_str(&format!("| Current branch | `{branch}` |\n"));
        }
        if let Some(head) = &ws.head_snapshot_id {
            out.push_str(&format!("| Head snapshot | `{head}` |\n"));
        }
        if let Some(env_id) = &ws.env_id {
            out.push_str(&format!("| Env base | `{env_id}` |\n"));
        }
        if let Some(ttl) = ws.ttl_days {
            out.push_str(&format!("| TTL (days) | {ttl} |\n"));
        }
        out.push_str(&format!("| Created at | {} |\n", ws.created_at));
        out.push_str(&format!("| Updated at | {} |\n", ws.updated_at));
        out.push_str(&format!("| Rendered at | {} |\n\n", now_rfc3339()));

        out.push_str("## APFS Disk Ledger\n\n");
        out.push_str("| Scope | Files | Logical Bytes | Allocated Bytes | Private Bytes | COW Shared Bytes | Saved Bytes |\n|---|---:|---:|---:|---:|---:|---:|\n");
        for (label, usage) in [("work", &detail.work_usage), ("outputs", &detail.outputs_usage)] {
            if let Some(u) = usage {
                    let cow_shared = u.private_bytes.map(|p| u.logical_bytes.saturating_sub(p));
                    out.push_str(&format!(
                        "| {} | {} | {} | {} | {} | {} | {} |\n",
                        label,
                        u.file_count,
                        u.logical_bytes,
                        u.allocated_bytes,
                        opt_u64_str(u.private_bytes),
                        opt_u64_str(cow_shared),
                        opt_u64_str(u.saved_bytes)
                    ));
            } else {
                out.push_str(&format!("| {label} | - | - | - | - | - | - |\n"));
            }
        }
        out.push('\n');

        let sa = &detail.space_accounting;
        out.push_str("### Honest Space Accounting\n\n");
        out.push_str("| Metric | Value (bytes unless noted) |\n|---|---:|\n");
        out.push_str(&format!("| Workspace logical bytes | {} |\n", sa.logical_bytes));
        out.push_str(&format!("| Workspace allocated bytes (includes COW shared extents) | {} |\n", sa.allocated_bytes));
        out.push_str(&format!("| Workspace private (unshared) bytes | {} |\n", opt_u64_str(sa.private_bytes)));
        out.push_str(&format!("| Workspace COW shared bytes (shared with bases/clones, not exclusive) | {} |\n", opt_u64_str(sa.cow_shared_bytes)));
        out.push_str(&format!("| Estimated private reclaimable on dehydrate | {} |\n\n", opt_u64_str(sa.reclaimable_on_dehydrate_bytes)));
        if let Some(g) = global {
            out.push_str("| Global Scope | Bytes |\n|---|---:|\n");
            out.push_str(&format!("| Sum workspace private (additive) bytes | {} |\n", g.sum_workspace_private_bytes));
            out.push_str(&format!("| Sum workspace logical bytes (non-physical) | {} |\n", g.total_workspace_logical_bytes));
            out.push_str(&format!("| CAS allocated bytes ({} compressed + {} uncompressed/COW) | {} |\n", g.cas_compressed_bytes, g.cas_uncompressed_bytes, g.cas_allocated_bytes));
            out.push_str(&format!("| CAS logical bytes (dedup ratio {:.2}x, compression ratio {:.2}) | {} |\n", g.cas_dedup_ratio, g.cas_compression_ratio, g.cas_logical_bytes));
            out.push_str(&format!("| Env bases allocated bytes | {} |\n", g.env_bases_allocated_bytes));
            out.push_str(&format!("| Git bases allocated bytes | {} |\n", g.git_bases_allocated_bytes));
            out.push_str(&format!("| Deliveries allocated bytes | {} |\n", g.deliveries_allocated_bytes));
            out.push_str(&format!("| Estimated physical footprint (excludes double-counted workspace COW shared extents) | {} |\n\n", g.estimated_physical_footprint_bytes));
        }
        if global.is_none() {
            out.push_str("For the current global ledger run `afs status --json`.\n\n");
        }
        out.push_str(
            "> Note: COW shared extents are shared with env bases, git bases, CAS, or sibling clones and are NOT additive across workspaces. 0 B private bytes means zero private delta, NOT zero total disk usage.\n\n",
        );
        out.push('\n');

        if !detail.health.warnings.is_empty() || detail.health.degraded {
            out.push_str(&format!(
                "> Workspace health: **{}** (external_writes={}, legacy_snapshots={})\n>\n",
                detail.health.status, detail.health.external_writes_detected, detail.health.legacy_snapshot_count
            ));
            for w in &detail.health.warnings {
                out.push_str(&format!("> - {}\n", escape_table(w)));
            }
            out.push_str("\n");
        }

        let registered = detail.git_repos.iter().filter(|repo| {
            detail.workspace_repos.iter().any(|r| r.rel_path == repo.rel_path)
        }).collect::<Vec<_>>();
        if !registered.is_empty() {
            out.push_str("## Git Repositories\n\n");
            out.push_str("| Rel Path | Branch | HEAD | Dirty | Origin Counterpart |\n|---|---|---|:---:|---:|\n");
            for r in registered {
                out.push_str(&format!(
                    "| `{}` | {} | `{}` | {} | {} |\n",
                    r.rel_path,
                    r.branch.as_deref().unwrap_or("-"),
                    r.head_short.as_deref().unwrap_or("-"),
                    if r.dirty { "yes" } else { "no" },
                    if r.has_origin_counterpart { "yes" } else { "no" }
                ));
            }
            out.push('\n');
        }

        if !detail.mounted_assets.is_empty() {
            out.push_str("## Shared inputs (read-only)\n\n| Input | Asset | Files | Logical bytes |\n|---|---|---:|---:|\n");
            for a in &detail.mounted_assets {
                out.push_str(&format!("| inputs/{} | {} | {} | {} |\n",escape_table(&a.name),a.asset_id,a.file_count,a.logical_bytes));
            }
            out.push('\n');
        }

        out.push_str("## Deliverables\n\n");
        if detail.artifacts.is_empty() {
            out.push_str("_No published deliverables yet._\n\n");
        } else {
            out.push_str("| Title | Kind | Published path | Size Bytes | Updated At |\n|---|---|---|---:|---|\n");
            for art in &detail.artifacts {
                let title = art.title.as_deref().unwrap_or("-");
                out.push_str(&format!(
                    "| {} | {} | `{}` | {} | {} |\n",
                    escape_table(title),
                    art.kind,
                    art.rel_path,
                    art.size_bytes,
                    art.updated_at
                ));
            }
            out.push('\n');
        }

        out.push_str("## Checkpoint Timeline\n\n");
        if detail.snapshots.is_empty() {
            out.push_str("_No checkpoints yet._\n\n");
        } else {
            out.push_str("| Snapshot | Created At | Files | Logical Bytes | Message |\n|---|---|---:|---:|---|\n");
            for snap in detail.snapshots.iter().rev() {
                let msg = snap.message.as_deref().unwrap_or("-");
                out.push_str(&format!(
                    "| `{}` | {} | {} | {} | {} |\n",
                    snap.snap_id,
                    snap.created_at,
                    snap.file_count,
                    snap.total_logical_bytes,
                    escape_table(msg)
                ));
            }
            out.push('\n');
        }

        if !detail.operation_origins.is_empty() {
            out.push_str("## Operation initiators (not file authors)\n\n| Object | Session or local host |\n|---|---|\n");
            for (object, session) in &detail.operation_origins {
                out.push_str(&format!("| `{object}` | `{}` |\n", session.as_deref().unwrap_or("host")));
            }
            out.push('\n');
        }

        out.push_str("## Apply History\n\n");
        if detail.apply_events.is_empty() {
            out.push_str("_No apply events yet._\n");
        } else {
            out.push_str("| Created At | Kind | Target | Dry Run | Summary |\n|---|---|---|:---:|---|\n");
            for ev in &detail.apply_events {
                let target = ev.target.as_deref().unwrap_or("-");
                let summary = ev.summary.as_deref().unwrap_or("-");
                out.push_str(&format!(
                    "| {} | {} | `{}` | {} | {} |\n",
                    ev.created_at,
                    escape_table(&ev.kind),
                    escape_table(target),
                    ev.dry_run,
                    escape_table(summary)
                ));
            }
        }

        out
    }

    /// Writes `<ws>/INDEX.md` atomically (creating parent directory if needed).
    pub fn refresh_index_md(&self, ws_id: &str) -> Result<(), WorkspaceError> {
        let paths = self.workspace_paths(ws_id)?;
        std::fs::create_dir_all(&paths.root).map_err(WorkspaceError::Io)?;
        let detail = self.workspace_detail(ws_id)?;
        let content = self.index_from_detail(&detail, None);
        atomic_write_file(Path::new(&paths.index_md), content.as_bytes())?;
        Ok(())
    }
}

fn opt_u64_str(v: Option<u64>) -> String {
    v.map(|n| n.to_string()).unwrap_or_else(|| "-".to_string())
}

fn escape_table(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}
