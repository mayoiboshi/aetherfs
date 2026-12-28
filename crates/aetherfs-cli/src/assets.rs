use crate::cli::AssetCommand;
use crate::output::CommandOutput;
use aetherfs_workspace::{WorkspaceError, WorkspaceManager};
use serde_json::json;

pub fn execute(mgr: &WorkspaceManager, cmd: AssetCommand) -> Result<CommandOutput, WorkspaceError> {
    let (asset, op, reused) = match cmd {
        AssetCommand::Import {
            project,
            source,
            name,
        } => {
            let (asset, reused) = mgr.import_project_asset(&project, &source, name.as_deref())?;
            (asset, if reused { "reused" } else { "imported" }, reused)
        }
        AssetCommand::SetDisplayName {
            project,
            asset_id,
            display_name,
            reset,
            if_current,
        } => {
            let asset = mgr.set_asset_display_name(
                &project,
                &asset_id,
                display_name.as_deref(),
                if_current.as_deref(),
            )?;
            let operation = if reset {
                "reset-display-name"
            } else {
                "set-display-name"
            };
            (asset, operation, false)
        }
        AssetCommand::Mount { ws, asset_id } => {
            (mgr.mount_asset(&ws, &asset_id)?, "mounted", false)
        }
        AssetCommand::Unmount { ws, asset_id } => {
            (mgr.unmount_asset(&ws, &asset_id)?, "unmounted", false)
        }
        AssetCommand::Verify {
            project,
            asset_id,
            rebind,
        } => {
            if rebind {
                (
                    mgr.rebind_restored_asset(&project, &asset_id)?,
                    "rebound",
                    false,
                )
            } else {
                (
                    mgr.verify_project_asset(&project, &asset_id)?,
                    "verified",
                    false,
                )
            }
        }
        AssetCommand::List { project, ws } => {
            let assets = if let Some(id) = ws {
                mgr.workspace_assets(&id)?
            } else {
                mgr.list_project_assets(&project.unwrap())?
            };
            let mut text = String::from(
                "ASSET_ID\tNAME\tFILES\tLOGICAL_BYTES\tWORKSPACES\tCHECKPOINTS\tDISPLAY_NAME\n",
            );
            for a in &assets {
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    a.asset_id,
                    a.name,
                    a.file_count,
                    a.logical_bytes,
                    a.workspace_count,
                    a.snapshot_count,
                    a.display_name
                ));
            }
            return Ok(CommandOutput::ok(
                json!({"assets":assets,"count":assets.len()}),
                text,
            ));
        }
        AssetCommand::Remove {
            project,
            asset_id,
            confirm,
        } => {
            if !confirm {
                return Err(WorkspaceError::PolicyRefusal {
                    code: "ASSET_CONFIRM_REQUIRED",
                    message: "Removing a library copy is permanent".into(),
                    recovery: "Review references first, then add --confirm if intended".into(),
                    next_command: Some(format!("afs asset list --project {project}")),
                });
            }
            mgr.delete_project_asset(&project, &asset_id)?;
            return Ok(CommandOutput::ok(
                json!({"asset_id":asset_id,"removed":true}),
                format!("Removed {asset_id}\n"),
            ));
        }
    };
    let path = format!("inputs/{}", asset.name);
    let text = format!(
        "{} {} · {} · {} · {} files · {} B\n",
        op, asset.asset_id, asset.display_name, path, asset.file_count, asset.logical_bytes
    );
    Ok(CommandOutput::ok(
        json!({"asset_id":asset.asset_id,"asset":asset,"operation":op,"reused":reused,"mount_path":path}),
        text,
    ))
}
