use crate::output::CommandOutput;
use aetherfs_workspace::{HistoryPolicy, StorageReview, WorkspaceError, WorkspaceManager};
use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum StorageCommand {
    /// Inspect directory policy, large files, cache folders and potential temporary dependencies.
    Review {
        #[arg(long)]
        ws: String,
    },
    /// Preview or create an offline APFS upgrade copy. Stop all writers, including the UI.
    Backup {
        /// New directory outside the source AFS home.
        #[arg(long)]
        destination: std::path::PathBuf,
        /// Preserve all temporary directories.
        #[arg(long, conflicts_with = "keep_temporary")]
        full: bool,
        /// Preserve this workspace's temporary directories. Repeatable.
        #[arg(long)]
        keep_temporary: Vec<String>,
        #[arg(long, conflicts_with = "confirm")]
        dry_run: bool,
        /// Acknowledge exactly the listed exclusions after checking rebuildability.
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Register a restored empty scratch only if HEAD proves it was managed. Host only.
    RestoreScratch {
        #[arg(long)]
        ws: String,
        #[arg(long, conflicts_with = "confirm")]
        dry_run: bool,
        #[arg(long)]
        confirm: Option<String>,
    },
    /// Inspect history, preview retention limits or confirm this exact preview on the host.
    History {
        #[arg(long)]
        ws: String,
        /// Retain at least the most recent N checkpoints, including protected checkpoints.
        #[arg(long)]
        keep_last: Option<u32>,
        /// Retain everything newer than this many days.
        #[arg(long)]
        keep_days: Option<u32>,
        /// Stop removing oldest eligible checkpoints when the distinct CAS size fits.
        #[arg(long)]
        max_bytes: Option<u64>,
        /// Additional snapshot ID to preserve in this plan. Repeatable.
        #[arg(long)]
        keep: Vec<String>,
        /// Preview only (the default).
        #[arg(long, conflicts_with = "confirm")]
        dry_run: bool,
        /// Apply only with the confirmation from a fresh matching preview.
        #[arg(long)]
        confirm: Option<String>,
    },
}

pub fn summary(r: &StorageReview) -> String {
    let mut s = format!(
        "{} · scratch: {} · {} cache paths · {} large files · {} possible temporary references\n",
        r.ws_id, r.scratch, r.cache_paths, r.large_files, r.temporary_references
    );
    for f in &r.findings {
        s.push_str(&format!(
            "  {}  {}{}\n",
            f.kind,
            f.path.escape_default(),
            f.line.map(|n| format!(":{n}")).unwrap_or_default()
        ));
    }
    if r.incomplete {
        s.push_str(
            "Partial scan. Check omitted files and test a rebuild without temporary inputs.\n",
        )
    }
    s
}
pub fn execute(
    m: &WorkspaceManager,
    command: StorageCommand,
) -> Result<CommandOutput, WorkspaceError> {
    match command {
        StorageCommand::RestoreScratch { ws, confirm, .. } => {
            let receipt = m.register_restored_scratch(&ws, confirm.as_deref())?;
            let human = match &receipt.confirmation {
                Some(token) => format!(
                    "Empty restored scratch in {ws}. Future checkpoints will exclude it. Verify backup provenance, then repeat with --confirm {token}.\n"
                ),
                None => format!("Registered empty scratch for {ws}. No files removed.\n"),
            };
            Ok(CommandOutput::ok(serde_json::to_value(receipt)?, human))
        }
        StorageCommand::Backup { .. } => unreachable!("handled before opening the registry"),
        StorageCommand::Review { ws } => {
            let report = m.storage_review(&ws)?;
            Ok(CommandOutput::ok(
                serde_json::to_value(&report)?,
                summary(&report),
            ))
        }
        StorageCommand::History {
            ws,
            keep_last,
            keep_days,
            max_bytes,
            keep,
            confirm,
            ..
        } => {
            let plan = m.history_retention(
                &ws,
                HistoryPolicy {
                    keep_last,
                    keep_days,
                    max_bytes,
                    keep: keep.into_iter().collect(),
                },
                confirm.as_deref(),
            )?;
            let mut text = format!(
                "{} · {} · {} checkpoints selected · unique CAS bytes {} → {}\n",
                ws,
                if plan.applied {
                    "Applied"
                } else {
                    "Preview only"
                },
                plan.selected,
                plan.cas_bytes,
                plan.remaining_cas_bytes
            );
            for row in &plan.snapshots {
                text.push_str(&format!(
                    "  {}  {}  {}  {} CAS bytes  {} scratch bytes\n",
                    row.snapshot.snap_id,
                    row.snapshot.created_at,
                    if row.selected {
                        if plan.applied { "removed" } else { "remove" }
                    } else {
                        row.protected_by.unwrap_or("keep")
                    },
                    row.cas_bytes,
                    row.scratch_bytes
                ));
            }
            text.push_str(&format!("  Unreferenced CAS: {} bytes · estimated private bytes: {} · blobs collected: {}\n",
                plan.orphan_bytes,plan.private_bytes.map(|n|n.to_string()).unwrap_or_else(||"unknown".to_string()),plan.collected_blobs));
            if !plan.budget_reached {
                text.push_str("  Protected content exceeds the budget.\n")
            }
            for warning in &plan.warnings {
                text.push_str(&format!("  Warning: {warning}\n"))
            }
            if let Some(token) = &plan.confirmation {
                text.push_str(&format!("  Irreversible. Repeat the reviewed policy with --confirm {token} to proceed.\n"))
            }
            Ok(CommandOutput::ok(serde_json::to_value(&plan)?, text))
        }
    }
}

pub fn backup(
    home: Option<std::path::PathBuf>,
    command: &StorageCommand,
) -> Result<CommandOutput, WorkspaceError> {
    let StorageCommand::Backup {
        destination,
        full,
        keep_temporary,
        confirm,
        ..
    } = command
    else {
        unreachable!()
    };
    let source = match home {
        Some(path) => path,
        None => aetherfs_cas::AetherHome::default_path()?,
    };
    let plan = aetherfs_workspace::offline_backup(
        &source,
        destination,
        *full,
        keep_temporary.iter().cloned().collect(),
        confirm.as_deref(),
    )?;
    let mut text = format!(
        "{} · schema {} · retained {} logical bytes · excluded {} logical bytes\n",
        if plan.applied {
            "Backup verified"
        } else {
            "Preview only"
        },
        plan.schema,
        plan.logical_bytes,
        plan.excluded_bytes
    );
    for w in &plan.workspaces {
        text.push_str(&format!(
            "  {} {} {} bytes {:?}\n",
            w.ws_id, w.decision, w.excluded_bytes, w.excluded
        ))
    }
    if let Some(token) = &plan.confirmation {
        text.push_str(&format!("  Keep unique inputs with --keep-temporary <ws> or --full. Review that all exclusions can be rebuilt. Repeat with --confirm {token}.\n"));
    }
    Ok(CommandOutput::ok(serde_json::to_value(&plan)?, text))
}
