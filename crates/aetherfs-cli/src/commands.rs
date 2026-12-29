use std::collections::BTreeMap;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};

use aetherfs_cas::{AetherHome, CasStore, detect_lockfile};
use aetherfs_cas::WorkspaceRecord;
use aetherfs_host::{
    HostClient, HostResponse, ManagedHostSession, WorkspaceContext,
};
use aetherfs_sandbox::{AgentProfile, RunOptions, run_in_sandbox};
use aetherfs_view::{UiConfig, bind_server};
use aetherfs_workspace::{
    AddProjectRepoRequest, AddWorkspaceRepoRequest, ApplyMode, ApplyRequest, CreateProjectRequest,
    DeliveryApplyDryRunRequest, DeliveryCreateRequest, EnvMountSpec, PublishRequest, SpawnRequest,
    ProjectRepoAction, ProjectRepoChange, SpawnSource, WorkspaceError, WorkspaceManager,
};
use aetherfs_workspace::{
    config_path, default_external_shortcuts_dir, external_shortcuts_dir, read_config,
    set_shortcuts_dir,
};
use aetherfs_workspace::is_git_url;
use serde_json::json;

use crate::cli::{
    AuthArgs, AuthCommand, Command, ConfigArgs, ConfigSubcommand, ContextArgs, DeliveryCommand, EnvBuildArgs, EnvCommand,
    ProjectCommand, RepoCommand, QuickAgentArgs, RunArgs, UiArgs, ViewCommand,
};
use crate::output::CommandOutput;

fn template_result(change: ProjectRepoChange) -> Result<CommandOutput, WorkspaceError> {
    let old = &change.before;
    let action = match (&change.after, change.dry_run, change.changed) {
        (_, _, false) => "Unchanged",
        (None, true, _) => "Would remove",
        (None, false, _) => "Removed",
        (Some(_), true, _) => "Would update",
        (Some(_), false, _) => "Updated",
    };
    let mut text = format!(
        "{action} template in {}: {} @ {}",
        old.project_id, old.rel_path, old.default_ref,
    );
    if let Some(next) = &change.after {
        text.push_str(&format!(" -> {} @ {}", next.rel_path, next.default_ref));
    }
    if let Some(commit) = &change.resolved_commit {
        text.push_str(&format!(" ({commit})"));
    }
    text.push_str("\nSource and existing workspaces unchanged.\n");
    Ok(CommandOutput::ok(serde_json::to_value(change)?, text))
}

fn removal_summary(check: &aetherfs_workspace::DeleteWorkspacePreflight) -> String {
    let mut text = format!(
        "{} · {} · {} snapshots, {} deliveries will be removed\n",
        check.ws_id,
        check.blocked_reason.as_deref().unwrap_or("ready"),
        check.snapshot_count,
        check.delivery_count
    );
    if check.ignored_file_total > 0 {
        text.push_str(&format!(
            "  Ignored: {} files, {} logical bytes (showing {})\n",
            check.ignored_file_total,
            check.ignored_bytes,
            check.ignored_files.len()
        ));
    }
    for reason in &check.risks {
        text.push_str(&format!(
            "  {} · {} · {} · {}\n",
            reason.repo.as_deref().unwrap_or("."),
            reason.kind,
            reason.path,
            reason.action
        ));
    }
    if !check.verification_complete {
        text.push_str("  Incomplete scan. Restore access, remove unsupported file types from the selection or rehydrate first. Deletion is blocked, including --force.\n");
    }
    if check.removes_scratch {
        text.push_str(
            "  Managed scratch/ is excluded from checkpoints and will also be removed.\n",
        );
    }
    text
}

pub fn execute(cli: crate::cli::Cli) -> Result<CommandOutput, WorkspaceError> {
    #[cfg(feature = "dev-instance")]
    let cli = if matches!(cli.command, Command::Version{build_only:true}) { cli } else { development_config(cli)? };
    set_json_mode(cli.json);
    if let Command::Version { build_only } = cli.command {
        let dev = cfg!(feature = "dev-instance");
        let info = if build_only || HostClient::from_env().is_some() {
            aetherfs_cas::BuildInfo::new(dev, None)
        } else {
            let root = match cli.home {
                Some(path) => path,
                None => AetherHome::default_path()?,
            };
            aetherfs_cas::BuildInfo::probe(dev, &root)
        };
        let text = format!(
            "AetherFS {} ({})\nCommit: {}\nSource: {}\nReadable schema: {}–{} (upgrade from {}–{})\nDatabase: {} ({})\n",
            info.version,
            info.channel,
            info.commit,
            info.source_id,
            info.schema_min,
            info.schema_max,
            info.migrates_from[0],
            info.migrates_from[1],
            info.database_schema
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            info.database_state,
        );
        return Ok(CommandOutput::ok(json!(info), text));
    }
    // A location probe outside AFS must not initialize storage. Managed
    // callers query the authenticated host even when HOME is isolated.
    if let Command::Whereami { expect } = cli.command {
        return crate::whereami::probe(cli.home, expect.as_deref());
    }
    let is_ui = matches!(cli.command, Command::Ui(_));
    if is_ui {
        let Command::Ui(args) = cli.command else {
            unreachable!()
        };
        let home = open_home(cli.home)?;
        return run_ui(home, args);
    }

    if let Some(client) = HostClient::from_env() {
        return route_managed_command(&client, &cli.command);
    }

    if let Command::Storage(ref cmd @ crate::storage::StorageCommand::Backup { .. }) = cli.command {
        return crate::storage::backup(cli.home,cmd);
    }

    if matches!(cli.command, Command::Auth(_)) {
        let Command::Auth(args) = cli.command else {
            unreachable!()
        };
        let home = open_home(cli.home)?;
        return cmd_auth(&home, args);
    }

    let mgr = open_manager(cli.home)?;
    match cli.command {
        Command::Spawn(args) => {
            let source = build_spawn_source(
                mgr.store(),
                args.git,
                args.git_url,
                args.rev,
                args.from,
            )?;
            let env = parse_env_mount(&args.env)?;
            let labels = parse_labels(&args.labels)?;
            let req = SpawnRequest {
                source,
                name: args.name,
                env,
                labels,
                ttl_days: args.ttl_days,
                no_scaffold: args.no_scaffold,
                include_local: args.include_local,
                project_id: args.project,
            };
            let res = mgr.spawn(req)?;
            let mut human = format!(
                "Workspace {} spawned (name: {}, mode: {}, state: {})\n  work:    {}\n  outputs: {}\n  index:   {}\n  env_id:  {}\n",
                res.workspace.ws_id,
                res.workspace.name,
                res.workspace.mode,
                res.workspace.state,
                res.paths.work.display(),
                res.paths.outputs.display(),
                res.paths.index_md.display(),
                res.workspace.env_id.as_deref().unwrap_or("-"),
            );
            if res.paths.artifacts_dir.is_dir() {
                human.push_str(&format!("  artifacts: {}\n", res.paths.artifacts_dir.display()));
            }
            Ok(CommandOutput::ok(serde_json::to_value(&res)?, human))
        }
        Command::Remove(args) => {
            if args.dry_run {
                let check = mgr.workspace_delete_preflight(&args.ws)?;
                let mut text = removal_summary(&check);
                if !check.confirmation.is_empty() {
                    text.push_str(&format!("Preview: {}\n", check.confirmation));
                }
                return Ok(CommandOutput::ok(json!(check), text));
            }
            let res =
                mgr.workspace_delete_checked(&args.ws, args.force, args.confirm.as_deref())?;
            let mut human = format!(
                "Workspace {} ({}) deleted (removed_dir: {}, views removed: {}, deliveries removed: {}). Original repositories are untouched.\n",
                res.ws_id, res.name, res.removed_dir, res.removed_views, res.removed_deliveries
            );
            if let Some(path) = &res.preserved {
                human.push_str(&format!("Late edits retained at {}\n", path.display()));
            }
            Ok(CommandOutput::ok(serde_json::to_value(&res)?, human))
        }
        Command::Asset(cmd) => crate::assets::execute(&mgr, cmd),
        Command::Project(args) => match args.command {
            ProjectCommand::Create(create) => {
                let detail = mgr.project_create(CreateProjectRequest {
                    name: create.name,
                    root_path: create.root,
                    description: create.description,
                    create_default_workspace: !create.no_default_ws,
                })?;
                let mut human = format!(
                    "Project {} created (name: {})\n  root_path:     {}\n  repos:         {}\n  default_ws_id: {}\n",
                    detail.project.project_id,
                    detail.project.name,
                    detail.project.root_path.as_deref().unwrap_or("-"),
                    detail.repos.len(),
                    detail.project.default_ws_id.as_deref().unwrap_or("-"),
                );
                for r in &detail.repos {
                    human.push_str(&format!(
                        "  repo {} -> {} (ref: {})\n",
                        r.rel_path, r.origin_path, r.default_ref
                    ));
                }
                Ok(CommandOutput::ok(serde_json::to_value(&detail)?, human))
            }
            ProjectCommand::List => {
                let projects = mgr.project_list()?;
                let human = if projects.is_empty() {
                    "No projects found.\n".to_string()
                } else {
                    let mut s = String::from("PROJECT_ID\tNAME\tDEFAULT_WS\tROOT_PATH\n");
                    for p in &projects {
                        s.push_str(&format!(
                            "{}\t{}\t{}\t{}\n",
                            p.project_id,
                            p.name,
                            p.default_ws_id.as_deref().unwrap_or("-"),
                            p.root_path.as_deref().unwrap_or("-"),
                        ));
                    }
                    s
                };
                Ok(CommandOutput::ok(
                    json!({ "count": projects.len(), "projects": projects }),
                    human,
                ))
            }
            ProjectCommand::Show(show) => {
                let detail = mgr.project_show(&show.project_id)?;
                let mut human = format!(
                    "Project {} (name: {})\n  root_path:     {}\n  default_ws_id: {}\n  workspaces:    {}\n",
                    detail.project.project_id,
                    detail.project.name,
                    detail.project.root_path.as_deref().unwrap_or("-"),
                    detail.project.default_ws_id.as_deref().unwrap_or("-"),
                    detail.workspaces.len(),
                );
                for r in &detail.repos {
                    human.push_str(&format!(
                        "  repo {} -> {} (ref: {})\n",
                        r.rel_path, r.origin_path, r.default_ref
                    ));
                }
                Ok(CommandOutput::ok(serde_json::to_value(&detail)?, human))
            }
            ProjectCommand::AddRepo(add) => {
                let origin_url = normalize_optional_url(add.url);
                let origin_path = add.origin.unwrap_or_default();
                let rel_path = match add.rel {
                    Some(r) if !r.trim().is_empty() => r,
                    _ if origin_url.is_some()
                        || is_git_url(&origin_path.to_string_lossy()) =>
                    {
                        String::new()
                    }
                    _ => {
                        return Err(WorkspaceError::UsageError(
                            "`--rel` is required with `--origin` (or pass `--url <URL>` to auto-derive `repos/<name>`)".into(),
                        ));
                    }
                };
                if origin_url.is_none() && origin_path.as_os_str().is_empty() {
                    return Err(WorkspaceError::UsageError(
                        "either `--origin <PATH>` or `--url <URL>` is required".into(),
                    ));
                }
                let rec = mgr.project_add_repo(AddProjectRepoRequest {
                    project_id: add.project_id,
                    rel_path,
                    origin_path,
                    default_ref: add.rev,
                    origin_url,
                })?;
                let human = format!(
                    "Added repo {} to project {}\n  origin: {}\n  ref:    {}\n",
                    rec.rel_path, rec.project_id, rec.origin_path, rec.default_ref
                );
                Ok(CommandOutput::ok(serde_json::to_value(&rec)?, human))
            }
            ProjectCommand::UpdateRepo { project_id, rel, new_rel, rev, dry_run } => {
                template_result(mgr.project_change_repo(
                    &project_id, &rel,
                    ProjectRepoAction::Update { new_rel_path: new_rel, default_ref: rev },
                    None, dry_run,
                )?)
            }
            ProjectCommand::RemoveRepo { project_id, rel, dry_run } => {
                template_result(mgr.project_change_repo(
                    &project_id, &rel, ProjectRepoAction::Remove, None, dry_run,
                )?)
            }
            ProjectCommand::MoveWorkspace { ws, to, from, dry_run } => {
                let result = mgr.move_workspace(&ws, &to, from.as_deref(), dry_run)?;
                let action = match (result.changed, dry_run) {
                    (false, _) => "Already in target",
                    (true, true) => "Would move",
                    (true, false) => "Moved",
                };
                let human = format!(
                    "{action} {ws}: {} -> {to}\n  source default: {}\n  target default: {}\n  Worktree and repository origins unchanged.\n",
                    result.from_project_id.as_deref().unwrap_or("(ungrouped)"),
                    result.source_default_ws_id.as_deref().unwrap_or("-"),
                    result.target_default_ws_id.as_deref().unwrap_or("-"),
                );
                Ok(CommandOutput::ok(serde_json::to_value(result)?, human))
            }
            ProjectCommand::Deletions { id, pending } => {
                let batches = mgr.store().db().project_deletions(id.as_deref(), pending)?;
                if id.is_some() && batches.is_empty() && !pending {
                    return Err(WorkspaceError::NotFound(
                        "Unknown project deletion batch".into(),
                    ));
                }
                let mut text = String::new();
                for b in &batches {
                    text.push_str(&format!(
                        "{} · {} · {:?} · committed={}\n",
                        b.batch_id, b.project_id, b.status, b.committed
                    ));
                    for item in &b.items {
                        text.push_str(&format!("  {} · {}\n", item.ws_id, item.progress));
                        if let Some(issue) = &item.issue {
                            text.push_str(&format!(
                                "    {} · {} · {}\n    original: {}\n    quarantine: {}\n",
                                issue.stage,
                                issue.reason,
                                issue.action,
                                issue
                                    .original
                                    .as_deref()
                                    .unwrap_or(Path::new("-"))
                                    .display(),
                                issue
                                    .quarantine
                                    .as_deref()
                                    .unwrap_or(Path::new("-"))
                                    .display()
                            ));
                        }
                    }
                    if !b.terminal() {
                        text.push_str("  Review the paths before running afs repair.\n");
                    }
                }
                Ok(CommandOutput::ok(json!({"batches":batches}), text))
            }
            ProjectCommand::Delete(del) => {
                if del.dry_run {
                    if !del.delete_workspaces {
                        let detail = mgr.grouping_preflight(&del.project_id)?;
                        let keep: Vec<_> = detail.workspaces.iter().map(|w| &w.ws_id).collect();
                        let ok = detail.assets.is_empty();
                        let text = format!(
                            "{} · keep {} workspaces · {} shared assets · {}\n",
                            detail.project.name,
                            keep.len(),
                            detail.assets.len(),
                            if ok { "detach only" } else { "blocked" }
                        );
                        return Ok(CommandOutput::ok(
                            json!({
                                "delete_workspaces":false,"project_id":detail.project.project_id,
                                "name":detail.project.name,"detached_workspaces":keep,"repositories":detail.repos,
                                "asset_count":detail.assets.len(),"can_delete_directly":ok,"requires_force":false
                            }),
                            text,
                        ));
                    }
                    let check = mgr.project_delete_preflight(&del.project_id)?;
                    let mut text = format!(
                        "{} · {} · {} shared assets\n",
                        check.name, check.project_id, check.asset_count
                    );
                    for w in &check.workspaces {
                        text.push_str(&removal_summary(w));
                    }
                    if !check.confirmation.is_empty() {
                        text.push_str(&format!("Preview: {}\n", check.confirmation));
                    }
                    return Ok(CommandOutput::ok(json!(check), text));
                }
                let res = mgr.project_delete_checked(
                    &del.project_id,
                    del.delete_workspaces,
                    del.force,
                    del.confirm.as_deref(),
                )?;
                let mut human = format!(
                    "Project {} ({}) deleted (workspaces deleted: {}, workspaces detached: {}). Original repositories are untouched.\n",
                    res.project_id,
                    res.name,
                    res.deleted_workspaces.len(),
                    res.detached_workspaces.len()
                );
                if let Some(batch) = &res.batch {
                    human.push_str(&format!("Batch {} · {:?}\n", batch.batch_id, batch.status));
                    if !batch.terminal() {
                        human.push_str("Metadata committed. Physical cleanup is incomplete. Review afs project deletions --pending before afs repair.\n");
                    }
                }
                Ok(CommandOutput::ok(serde_json::to_value(&res)?, human))
            }
        },
        Command::Repo(args) => match args.command {
            RepoCommand::Add(add) => {
                let origin_url = normalize_optional_url(add.url);
                let origin_path = add.origin.unwrap_or_default();
                let rel_path = match add.rel {
                    Some(r) if !r.trim().is_empty() => r,
                    _ if origin_url.is_some()
                        || is_git_url(&origin_path.to_string_lossy()) =>
                    {
                        String::new()
                    }
                    _ => {
                        return Err(WorkspaceError::UsageError(
                            "`--rel` is required with `--origin` (or pass `--url <URL>` to auto-derive `repos/<name>`)".into(),
                        ));
                    }
                };
                if origin_url.is_none() && origin_path.as_os_str().is_empty() {
                    return Err(WorkspaceError::UsageError(
                        "either `--origin <PATH>` or `--url <URL>` is required".into(),
                    ));
                }
                let rec = mgr.workspace_add_repo(AddWorkspaceRepoRequest {
                    ws_id: add.ws,
                    rel_path,
                    origin_path,
                    rev: add.rev,
                    include_local: add.include_local,
                    origin_url,
                })?;
                let human = format!(
                    "Bound repo {} to workspace {}\n  origin:       {}\n  base_commit:  {}\n  local_import: {}\n",
                    rec.rel_path, rec.ws_id, rec.origin_path, rec.base_commit, rec.inherited_local
                );
                Ok(CommandOutput::ok(serde_json::to_value(&rec)?, human))
            }
        },
        Command::Env(args) => match args.command {
            EnvCommand::Build(build_args) => cmd_env_build(mgr.store(), build_args),
            EnvCommand::List => {
                let bases = mgr.store().list_env_bases()?;
                let human = if bases.is_empty() {
                    "No environment bases found.\n".to_string()
                } else {
                    let mut s = String::from("ENV_ID\tKIND\tMOUNT\tFILES\tLOGICAL_BYTES\tLAST_USED\n");
                    for b in &bases {
                        s.push_str(&format!(
                            "{}\t{}\t{}\t{}\t{}\t{}\n",
                            b.env_id, b.kind, b.mount_relpath, b.file_count, b.logical_bytes, b.last_used_at
                        ));
                    }
                    s
                };
                Ok(CommandOutput::ok(
                    json!({ "count": bases.len(), "env_bases": bases }),
                    human,
                ))
            }
            EnvCommand::Gc(gc_args) => {
                let reclaimed = mgr.store().gc_env_bases(gc_args.apply)?;
                let action = if gc_args.apply { "Reclaimed" } else { "Dry-run candidates" };
                let human = format!("{} {} unreferenced env base(s)\n", action, reclaimed.len());
                Ok(CommandOutput::ok(
                    json!({
                        "dry_run": !gc_args.apply,
                        "count": reclaimed.len(),
                        "env_bases": reclaimed,
                    }),
                    human,
                ))
            }
        },
        Command::Run(args) => cmd_run(&mgr, args),
        Command::Codex(args) => cmd_quick_agent(&mgr, args, "codex", cli.json),
        Command::Claude(args) => cmd_quick_agent(&mgr, args, "claude", cli.json),
        Command::Agy(args) => cmd_quick_agent(&mgr, args, "antigravity", cli.json),
        Command::Dsh { workspace, ws } => {
            let task = resolve_quick_workspace(&mgr, ws.or(workspace).as_deref())?;
            let result = aetherfs_view::launch_deepseek_desktop(&mgr, &task.ws_id)?;
            let display = format!(
                "DeepSeek Harness · {} ({})\n{}\n{}\n",
                task.name, task.ws_id, mgr.workspace_paths(&task.ws_id)?.work.display(),
                result["hint"].as_str().unwrap_or_default(),
            );
            Ok(CommandOutput::ok(result, display))
        }
        Command::Checkpoint(args) => {
            let res = mgr.checkpoint(&args.ws, Some(args.message))?;
            let mut human = format!(
                "Checkpoint {} created for workspace {}\n  files: {}, entries: {}, reused_blobs: {}, new_blobs: {}, shared asset references: {}\n",
                res.snapshot.snap_id, args.ws, res.snapshot.file_count, res.entries_count, res.reused_blobs, res.new_blobs, res.asset_ids.len()
            );
            if !res.storage_warnings.is_empty() {
                human.push_str(&format!("  Storage warnings: {}. Inspect with afs storage review --ws {}.\n", res.storage_warnings.len(),args.ws));
            }
            Ok(CommandOutput::ok(serde_json::to_value(&res)?, human))
        }
        Command::Rollback(args) => {
            if args.history {
                let receipts = mgr.rollback_history(&args.ws)?;
                let mut text = String::new();
                for entry in &receipts {
                    if let Some(saved) = &entry.preserved {
                        text.push_str(&format!(
                            "Preserved conflicting files at {}\n",
                            saved.display()
                        ));
                    }
                    text.push_str(&format!(
                        "{} · {:?} · committed={} · {} · safety {}\n",
                        entry.updated_at,
                        entry.phase,
                        entry.committed,
                        entry.target_snapshot_id,
                        entry.safety_snapshot_id.as_deref().unwrap_or("-")
                    ));
                }
                return Ok(CommandOutput::ok(
                    json!({"ws_id":args.ws,"rollbacks":receipts}),
                    text,
                ));
            }
            let target = args
                .to
                .as_deref()
                .ok_or_else(|| WorkspaceError::UsageError("Provide --to or --history".into()))?;
            if args.dry_run {
                let p = mgr.rollback_preview(&args.ws, target)?;
                let mut text = format!(
                    "{} → {} · {} changed paths\n",
                    p.ws_id, target, p.files_total
                );
                for (label, rows) in [
                    ("Paths", &p.files),
                    ("Git", &p.git_changes),
                    ("Staged", &p.staged),
                    ("Untracked", &p.untracked),
                    ("Ignored", &p.ignored),
                    ("Excluded", &p.excluded),
                ] {
                    if !rows.is_empty() {
                        text.push_str(&format!("  {label}: {}\n", rows.join(", ")));
                    }
                }
                let protection = if p.needs_safety_snapshot {
                    "create and verify"
                } else {
                    p.safety_snapshot_id.as_deref().unwrap_or("unchanged")
                };
                text.push_str(&format!(
                    "Safety checkpoint: {protection}\nPreview: {}\n",
                    p.confirmation
                ));
                return Ok(CommandOutput::ok(json!(p), text));
            }
            let res = mgr.rollback_checked(&args.ws, target, args.confirm.as_deref())?;
            let mut human = format!(
                "Workspace {} rolled back to {}\n  previous_head: {}\n  entries_restored: {}\n",
                res.ws_id,
                res.restored_snapshot_id,
                res.previous_head_snapshot_id.as_deref().unwrap_or("-"),
                res.entries_restored
            );
            if let Some(saved) = &res.preserved {
                human.push_str(&format!("  Late edits retained at {}\n", saved.display()));
            }
            if let Some(id) = &res.safety_snapshot_id {
                human.push_str(&format!(
                    "  safety_snapshot: {id}\n  Restore: afs rollback --ws {} --to {id}\n",
                    res.ws_id
                ));
            }
            Ok(CommandOutput::ok(serde_json::to_value(&res)?, human))
        }
        Command::Fork(args) => {
            let labels = parse_labels(&args.labels)?;
            let res = mgr.fork(&args.from, args.name, labels)?;
            let human = format!(
                "Forked workspace {} from snapshot {}\n  work: {}\n  index: {}\n",
                res.workspace.ws_id, args.from, res.paths.work.display(), res.paths.index_md.display()
            );
            Ok(CommandOutput::ok(serde_json::to_value(&res)?, human))
        }
        Command::Diff(args) => {
            let report = mgr.diff(&args.ws, args.from.as_deref(), args.to.as_deref())?;
            let mut human = format!(
                "Diff {}..{} for workspace {}\n  added: {}, modified: {}, removed: {}, +{} / -{} lines\n",
                report.from, report.to, report.ws_id, report.added_files, report.modified_files,
                report.removed_files, report.total_added_lines, report.total_removed_lines
            );
            for f in &report.files {
                let kind_tag = match f.kind {
                    aetherfs_workspace::DiffKind::Added => "A",
                    aetherfs_workspace::DiffKind::Removed => "D",
                    aetherfs_workspace::DiffKind::Modified => "M",
                    aetherfs_workspace::DiffKind::TypeChanged => "T",
                };
                if f.binary {
                    human.push_str(&format!("  {} {}/{} (binary {} -> {} bytes)\n", kind_tag, f.scope, f.rel_path, opt_u64(f.old_size), opt_u64(f.new_size)));
                } else {
                    human.push_str(&format!("  {} {}/{} (+{}/-{})\n", kind_tag, f.scope, f.rel_path, f.added_lines, f.removed_lines));
                }
            }
            Ok(CommandOutput::ok(serde_json::to_value(&report)?, human))
        }
        Command::Publish(args) => {
            if let Some(ref k) = args.kind {
                if !matches!(k.as_str(), "doc" | "code" | "data" | "media" | "other") {
                    return Err(WorkspaceError::UsageError(format!(
                        "invalid --kind `{k}` (expected doc, code, data, media, or other)"
                    )));
                }
            }
            let req = PublishRequest {
                ws_id: args.ws,
                rel_path: args.path,
                title: Some(args.title),
                kind: args.kind,
                summary: args.summary,
            };
            let art = mgr.publish(req)?;
            let human = format!(
                "Published artifact {} ({})\n  rel_path: {}\n  size_bytes: {}\n  blob_hash: {}\n",
                art.artifact_id,
                art.kind,
                art.rel_path,
                art.size_bytes,
                art.blob_hash.as_deref().unwrap_or("-")
            );
            Ok(CommandOutput::ok(serde_json::to_value(&art)?, human))
        }
        Command::View(args) => match args.command {
            ViewCommand::Code(code_args) => {
                let (ws_arg, del_arg) = match (code_args.ws, code_args.delivery) {
                    (Some(ws), None) => (Some(ws), None),
                    (None, Some(d)) => (None, Some(d)),
                    (None, None) => {
                        return Err(WorkspaceError::UsageError(
                            "`afs view code` requires either `--ws <ID>` or `--delivery <DELIVERY_ID>`".into(),
                        ));
                    }
                    (Some(_), Some(_)) => {
                        return Err(WorkspaceError::UsageError(
                            "`--ws` and `--delivery` are mutually exclusive".into(),
                        ));
                    }
                };
                let view = if let Some(delivery_id) = &del_arg {
                    mgr.materialize_code_view_for_delivery(delivery_id)?
                } else {
                    mgr.materialize_code_view_readonly(ws_arg.as_deref().unwrap())?
                };
                if code_args.open {
                    ProcessCommand::new("open")
                        .arg(&view.path)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .map_err(WorkspaceError::Io)?;
                }
                let human = format!(
                    "Read-only code view for workspace {}\n  path:       {}\n  file_count: {}\n",
                    del_arg.as_deref().unwrap_or(&view.ws_id),
                    view.path.display(),
                    view.file_count
                );
                let payload = json!({
                    "ws_id": view.ws_id,
                    "delivery_id": del_arg,
                    "path": view.path,
                    "file_count": view.file_count,
                });
                Ok(CommandOutput::ok(payload, human))
            }
        },
        Command::Delivery(args) => match args.command {
            DeliveryCommand::Create(create) => {
                let detail = mgr.delivery_create(DeliveryCreateRequest {
                    ws_id: create.ws,
                    title: create.title,
                    summary: create.summary,
                    evidence: create.evidence,
                    commit_message: create.commit_message,
                    branch: create.branch,
                })?;
                let active_repos = detail
                    .repos
                    .iter()
                    .filter(|r| r.commits_ahead > 0)
                    .count();
                let mut human = format!(
                    "Delivery {} frozen (title: {})\n  ws_id:       {}\n  snapshot_id: {}\n  repos:       {} total, {} with changes\n  artifacts:   {} published version(s)\n  status:      {}\n",
                    detail.delivery.delivery_id,
                    detail.delivery.title,
                    detail.delivery.ws_id,
                    detail.delivery.snapshot_id,
                    detail.repos.len(),
                    active_repos,
                    detail.artifacts.len(),
                    detail.delivery.status,
                );
                if let Some(review) = &detail.storage_review {
                    human.push_str(&crate::storage::summary(review));
                }
                human.push_str(&format_artifact_review(&detail.artifact_review));
                for r in &detail.repos {
                    human.push_str(&format!(
                        "    {}: ahead={} files={} candidate={} bundle={}\n",
                        r.rel_path,
                        r.commits_ahead,
                        serde_json::from_str::<Vec<String>>(&r.changed_files_json)
                            .map(|v| v.len())
                            .unwrap_or(0),
                        &r.candidate_commit[..r.candidate_commit.len().min(12)],
                        if r.candidate_bundle_path.is_empty() {
                            "-"
                        } else {
                            "frozen"
                        }
                    ));
                }
                Ok(CommandOutput::ok(serde_json::to_value(&detail)?, human))
            }
            DeliveryCommand::Revoke { delivery_id, ws } => {
                let record = mgr.delivery_revoke(&delivery_id, ws.as_deref())?;
                let human = format!(
                    "Revoked {} in {}. Checkpoint {} retained. Previous previews cannot be applied.\n",
                    record.delivery_id, record.ws_id, record.snapshot_id
                );
                Ok(CommandOutput::ok(json!({"delivery": record, "revoked": true}), human))
            }
            DeliveryCommand::List(list) => {
                let deliveries = mgr.delivery_list(list.ws.as_deref())?;
                let human = if deliveries.is_empty() {
                    "No deliveries found.\n".to_string()
                } else {
                    let mut s = String::from("DELIVERY_ID\tWS_ID\tSTATUS\tCREATED_AT\tTITLE\n");
                    for d in &deliveries {
                        s.push_str(&format!(
                            "{}\t{}\t{}\t{}\t{}\n",
                            d.delivery_id, d.ws_id, if d.is_revoked() { "revoked" } else { &d.status }, d.created_at, d.title
                        ));
                    }
                    s
                };
                Ok(CommandOutput::ok(
                    json!({ "count": deliveries.len(), "deliveries": deliveries }),
                    human,
                ))
            }
            DeliveryCommand::Show(show) => {
                let detail = mgr.delivery_show(&show.delivery_id)?;
                let mut human = format!(
                    "Delivery {} (title: {}, status: {})\n  ws_id:       {}\n  snapshot_id: {}\n  created_at:  {}\n",
                    detail.delivery.delivery_id,
                    detail.delivery.title,
                    if detail.delivery.is_revoked() {
                        "revoked"
                    } else {
                        &detail.delivery.status
                    },
                    detail.delivery.ws_id,
                    detail.delivery.snapshot_id,
                    detail.delivery.created_at,
                );
                for r in &detail.repos {
                    human.push_str(&format!(
                        "  repo {}: base={} candidate={} ahead={} target_branch={}\n",
                        r.rel_path,
                        if r.base_commit.is_empty() {
                            "-"
                        } else {
                            &r.base_commit
                        },
                        r.candidate_commit,
                        r.commits_ahead,
                        r.target_branch,
                    ));
                }
                for a in &detail.artifacts {
                    human.push_str(&format!(
                        "  artifact {} (version {}): {}\n",
                        a.rel_path, a.version_id, a.blob_hash
                    ));
                }
                let mut value = serde_json::to_value(&detail)?;
                for (i, p) in detail.plans.iter().enumerate() {
                    let status = if detail.delivery.is_revoked() && p.status == "planned" {
                        "expired"
                    } else {
                        &p.status
                    };
                    human.push_str(&format!(
                        "  plan {} [{}] mode={}\n",
                        p.plan_id, status, p.mode
                    ));
                    if p.mode == "git" && matches!(p.status.as_str(), "applied" | "completed") {
                        let targets = detail.git_destinations(p);
                        for r in &targets {
                            human.push_str(&format!(
                                "    {} · local main ancestry={} tree={} · {}={} · checked {}\n",
                                r.rel_path,
                                r.main_status,
                                r.tree_status,
                                r.target_branch,
                                r.branch_status,
                                r.checked_at.as_deref().unwrap_or("unknown")
                            ));
                        }
                        value["plans"][i]["git_targets"] = json!(targets);
                    }
                }
                Ok(CommandOutput::ok(value, human))
            }
        },
        Command::Apply(args) => {
            if let Some(delivery_id) = args.delivery {
                if let Some(plan_id) = args.confirm {
                    let result = mgr.apply_delivery_confirm(&delivery_id, &plan_id)?;
                    let mut human = format!(
                        "Delivery apply ({}) {}: {}\n  plan_id:        {}\n  already_applied: {}\n  branch:         {}\n  ahead_commits:  {}\n  files:          {}\n",
                        result.delivery_id,
                        if result.already_applied { "already applied" } else { "applied" },
                        result.summary,
                        result.plan_id,
                        result.already_applied,
                        result.branch.as_deref().unwrap_or("-"),
                        result.ahead_commits,
                        result.changed_files,
                    );
                    for r in &result.repo_results {
                        human.push_str(&format!(
                            "    {} -> branch {} (commits_ahead: {}): {}\n",
                            r.rel_path,
                            r.target_branch,
                            r.commits_ahead,
                            if r.applied { "applied" } else { "not applied" }
                        ));
                    }
                    return Ok(CommandOutput::ok(serde_json::to_value(&result)?, human));
                }
                let preview = mgr.apply_delivery_dry_run(DeliveryApplyDryRunRequest {
                    delivery_id,
                    branch: args.branch,
                    target_dir: args.target,
                })?;
                let mut human = format!(
                    "Delivery apply dry-run: {}\n  confirmable:    {}\n  plan_id:        {}\n  branch:         {}\n  conflicts:      {}\n  ahead_commits:  {}\n",
                    preview.summary,
                    preview.confirmable,
                    preview.plan_id.as_deref().unwrap_or("-"),
                    preview.branch.as_deref().unwrap_or("-"),
                    preview.conflicts.len(),
                    preview.ahead_commits,
                );
                human.push_str(&format_artifact_review(&preview.artifact_review));
                if let Some(target) = &preview.target_dir {
                    human.push_str(&format!("  target: {}\n", target.display()));
                }
                if !preview.repo_results.is_empty() {
                    human.push_str("  sub-repos:\n");
                    for r in &preview.repo_results {
                        let status = if let Some(reason) = &r.skipped_reason {
                            format!("skipped ({reason})")
                        } else {
                            format!("would apply {} commit(s)", r.commits_ahead)
                        };
                        human.push_str(&format!(
                            "    {} -> branch {} (commits_ahead: {}): {}\n",
                            r.rel_path, r.target_branch, r.commits_ahead, status
                        ));
                    }
                }
                if let Some(pid) = &preview.plan_id {
                    human.push_str(&format!(
                        "  next: afs apply --delivery {} --confirm {}\n",
                        preview.delivery_id, pid
                    ));
                }
                return Ok(CommandOutput::ok(serde_json::to_value(&preview)?, human));
            }

            let ws_id = args.ws.ok_or_else(|| {
                WorkspaceError::UsageError(
                    "`afs apply` requires either `--ws <ID>` (preview/patch only) or `--delivery <DELIVERY_ID>`".into(),
                )
            })?;
            let req = ApplyRequest {
                ws_id,
                mode: ApplyMode::Auto,
                target_dir: args.target,
                branch: args.branch,
                commit_message: args.commit_message,
                patch_out: args.patch,
                dry_run: args.dry_run,
                force: args.force,
                allow_dirty: args.allow_dirty,
            };
            let report = mgr.apply(req)?;
            let mut human = format!(
                "Apply ({}): {}\n  applied: {}, changed_files: {}, ahead_commits: {}, conflicts: {}\n  summary: {}\n",
                report.mode, if report.dry_run { "dry-run" } else { "execute" },
                report.applied, report.changed_files, report.ahead_commits, report.conflicts.len(), report.summary
            );
            if !report.repo_results.is_empty() {
                human.push_str(&format!("  sub-repos ({}):\n", report.repo_results.len()));
                for r in &report.repo_results {
                    let status = if let Some(reason) = r.skipped_reason.as_deref() {
                        format!("skipped ({reason})")
                    } else if r.applied {
                        "applied".to_string()
                    } else if report.dry_run {
                        format!("dry-run (would apply {} commit(s))", r.commits_ahead)
                    } else {
                        "not applied".to_string()
                    };
                    human.push_str(&format!(
                        "    {} -> branch {} (commits_ahead: {}): {}\n",
                        r.rel_path, r.target_branch, r.commits_ahead, status
                    ));
                }
            }
            Ok(CommandOutput::ok(serde_json::to_value(&report)?, human))
        }
        Command::Version { .. } | Command::Whereami { .. } => unreachable!("handled before manager open"),
        Command::Ui(_) => unreachable!("handled before manager open"),
        Command::Auth(_) => unreachable!("handled before manager open"),
        Command::Context(args) => {
            let ws_id = resolve_context_ws(&mgr, args)?;
            let ctx = aetherfs_host::build_workspace_context(&mgr, &ws_id, None)
                .map_err(WorkspaceError::from)?;
            let human = format_context_human(&ctx);
            Ok(CommandOutput::ok(serde_json::to_value(&ctx)?, human))
        }
        Command::Status(args) => {
            if args.quick {
                let workspaces = mgr.list_active_workspaces()?;
                let human: String = workspaces.iter().map(|w|
                    format!("{} [{}] {}\n", w.ws_id, w.state, w.name)).collect();
                return Ok(CommandOutput::ok(json!({
                    "quick": true, "workspace_count": workspaces.len(), "workspaces": workspaces,
                }), human));
            }
            if let Some(ws_id) = args.ws {
                let detail = mgr.workspace_detail(&ws_id)?;
                let sa = &detail.space_accounting;
                let mut human = format!(
                    "Workspace {} (name: {}, mode: {}, state: {})\n  work: {}\n  snapshots: {}, artifacts: {}, apply_events: {}\n  index: {}\n  health: {} (degraded={}, external_writes={}, external_files_while_dehydrated={}, legacy_snapshots={})\n  space: logical={} B, allocated={} B, private={} B, cow_shared={} B (COW shared bytes are not exclusive disk usage)\n",
                    detail.workspace.ws_id,
                    detail.workspace.name,
                    detail.workspace.mode,
                    detail.workspace.state,
                    detail.paths.work.display(),
                    detail.snapshots.len(),
                    detail.artifacts.len(),
                    detail.apply_events.len(),
                    detail.paths.index_md.display(),
                    detail.health.status,
                    detail.health.degraded,
                    detail.health.external_writes_detected,
                    detail.health.external_files_while_dehydrated,
                    detail.health.legacy_snapshot_count,
                    sa.logical_bytes,
                    sa.allocated_bytes,
                    fmt_opt_u64(sa.private_bytes),
                    fmt_opt_u64(sa.cow_shared_bytes),
                );
                for asset in &detail.mounted_assets {
                    human.push_str(&format!("  shared input: inputs/{} ({}, read-only) · {}\n",asset.name,asset.asset_id,asset.display_name));
                }
                for w in &detail.health.warnings {
                    human.push_str(&format!("  warning: {w}\n"));
                }
                if !detail.git_repos.is_empty() {
                    human.push_str(&format!("  git_repos ({}):\n", detail.git_repos.len()));
                    for r in &detail.git_repos {
                        let branch = r.branch.as_deref().unwrap_or("-");
                        let head = r.head_short.as_deref().unwrap_or("-");
                        let dirty = if r.dirty { "dirty" } else { "clean" };
                        let origin_flag = if r.has_origin_counterpart {
                            "origin=yes"
                        } else {
                            "origin=no"
                        };
                        human.push_str(&format!(
                            "    {}: branch={}, HEAD={}, {dirty}, {origin_flag}\n",
                            r.rel_path, branch, head
                        ));
                    }
                }
                Ok(CommandOutput::ok(serde_json::to_value(&detail)?, human))
            } else {
                let stats = mgr.store().storage_stats()?;
                let space = mgr.global_space_with_stats(&stats)?;
                let workspaces = mgr.list_workspaces()?;
                let env_bases = mgr.store().list_env_bases()?;
                let projects = mgr.project_list()?;
                let payload = json!({
                    "home": mgr.home().root(),
                    "storage": stats,
                    "space_accounting": space,
                    "workspace_count": workspaces.len(),
                    "workspaces": workspaces,
                    "env_bases": env_bases,
                    "projects": projects,
                });
                let mut human = format!(
                    "AetherFS home: {}\nWorkspaces: {}  Env bases: {}\nCAS blobs: {} (logical: {} B, allocated: {} B, saved: {} B)\nHonest space ledger:\n  workspace logical (sum): {} B\n  workspace private (sum, additive): {} B\n  workspace COW shared (max, non-additive): {} B\n  env bases allocated: {} B, git bases allocated: {} B, deliveries allocated: {} B\n  estimated physical footprint: {} B\n  note: {}\n",
                    mgr.home().root().display(),
                    workspaces.len(),
                    env_bases.len(),
                    stats.blob_count,
                    stats.cas_logical_bytes,
                    stats.cas_allocated_bytes,
                    stats.cas_saved_bytes,
                    space.total_workspace_logical_bytes,
                    space.sum_workspace_private_bytes,
                    space.max_workspace_cow_shared_bytes,
                    space.env_bases_allocated_bytes,
                    space.git_bases_allocated_bytes,
                    space.deliveries_allocated_bytes,
                    space.estimated_physical_footprint_bytes,
                    space.note,
                );
                human.push_str(&format!(
                    "  logical snapshot reuse: {} B, metadata: {} B, WAL: {} B, mirrors: {} B, other managed: {} B, unknown private sizes: {}\n",
                    space.snapshot_logical_reused_bytes, space.metadata_allocated_bytes, space.wal_allocated_bytes,
                    space.remote_mirrors_allocated_bytes, space.other_managed_allocated_bytes, space.unknown_private_workspaces));
                human.push_str(&format!("  shared library: {} assets, {} B logical, {} B allocated, {} mounts\n",
                    stats.asset_count,stats.assets_logical_bytes,stats.assets_allocated_bytes,stats.asset_mount_count));
                for w in &workspaces {
                    human.push_str(&format!("  {} [{} / {}] {}\n", w.ws_id, w.mode, w.state, w.name));
                }
                Ok(CommandOutput::ok(payload, human))
            }
        }
        Command::Dehydrate(args) => {
            let res = mgr.dehydrate(&args.ws)?;
            let human = format!(
                "Workspace {} dehydrated (state: {}, final snapshot: {}, reclaimed logical bytes: {})\n",
                res.ws_id, res.state, res.final_snapshot_id, res.reclaimed_logical_bytes
            );
            Ok(CommandOutput::ok(serde_json::to_value(&res)?, human))
        }
        Command::Rehydrate(args) => {
            let ws = mgr.rehydrate(&args.ws)?;
            let human = format!("Workspace {} rehydrated (state: {})\n", ws.ws_id, ws.state);
            Ok(CommandOutput::ok(serde_json::to_value(&ws)?, human))
        }
        Command::Storage(cmd) => crate::storage::execute(&mgr, cmd),
        Command::Gc(args) => {
            let report = mgr.store().gc(args.apply, args.include_env)?;
            let human = format!(
                "GC {}:\n  blobs: {}, git_bases: {}, env_bases: {}, stale_views: {}, orphaned_quarantine: {}\n  reclaimed_allocated_bytes: {}\n",
                if report.dry_run { "dry-run" } else { "applied" },
                report.unreferenced_blobs.len(),
                report.unreferenced_git_bases.len(),
                report.unreferenced_env_bases.len(),
                report.stale_views.len(),
                report.orphaned_quarantine.len(),
                report.reclaimed_allocated_bytes
            );
            Ok(CommandOutput::ok(serde_json::to_value(&report)?, human))
        }
        Command::Repair(args) => {
            if args.identities {
                use aetherfs_workspace::IdentityScope;
                let (scope, target) = match (args.ws.as_deref(), args.project.as_deref()) {
                    (Some(id), None) => (IdentityScope::Workspace(id), format!("--ws {id}")),
                    (None, Some(id)) => (IdentityScope::ProjectAssets(id), format!("--project {id}")),
                    _ => {
                        return Err(WorkspaceError::UsageError(
                            "Specify --ws or --project with repair --identities.".into(),
                        ));
                    }
                };
                let report = mgr.repair_identities(scope, args.confirm.as_deref())?;
                let mut text = format!(
                    "{} {target}\n  Assets: {} ({} bytes for full verification)\n  Scratch: {}\n",
                    if report.applied {
                        "Migrated"
                    } else {
                        "Preview"
                    },
                    report.assets.len(),
                    report.verification_bytes,
                    report.scratch
                );
                for asset in &report.assets {
                    text.push_str(&format!(
                        "  {} · {} · {} bytes{}\n",
                        asset.asset_id,
                        asset.name,
                        asset.logical_bytes,
                        if asset.device_changed {
                            " (device changed)"
                        } else {
                            ""
                        }
                    ));
                }
                if let Some(token) = &report.confirmation {
                    text.push_str("Review the list first. Managed scratch is disposable and excluded from checkpoints.\n");
                    text.push_str(&format!(
                        "{} repair --identities {target} --confirm {token}\n",
                        if cfg!(feature = "dev-instance") {
                            "afs-dev"
                        } else {
                            "afs"
                        }
                    ));
                } else if !report.applied {
                    text.push_str("No eligible identity updates.\n");
                }
                return Ok(CommandOutput::ok(serde_json::to_value(report)?, text));
            }
            let mut report = mgr.store().repair()?;
            for id in &report.restored_rollback_ids {
                if let Err(e) = mgr
                    .workspace_guard(id, true)
                    .and_then(|_lease| mgr.refresh_index_md(id))
                {
                    report
                        .warnings
                        .push(format!("Refresh {id} index after recovery: {e}"));
                }
            }
            let mut migrated_total = 0usize;
            let mut head_upgraded = Vec::new();
            if args.migrate_legacy {
                for ws in mgr.list_workspaces()? {
                    if ws.state != "active" {
                        continue;
                    }
                    if !ws_paths_root_exists(&mgr, &ws.ws_id) {
                        report.warnings.push(format!(
                            "skipped legacy migration for {}: workspace directory missing",
                            ws.ws_id
                        ));
                        continue;
                    }
                    let mr = mgr.migrate_legacy_snapshots(&ws.ws_id)?;
                    migrated_total += mr.migrated_count;
                    for unm in &mr.unmigratable_git_legacy_snapshots {
                        report.warnings.push(format!(
                            "unmigratable git legacy snapshot {unm} in {} (previewable read-only; Git history never fabricated)",
                            ws.ws_id
                        ));
                    }
                    if mr.head_upgraded {
                        if let Some(new_head) = &mr.new_head_snapshot_id {
                            head_upgraded.push(format!("{} -> {}", ws.ws_id, new_head));
                        }
                    }
                }
            }
            let mut all_legacy = Vec::new();
            for ws in mgr.list_workspaces()? {
                if ws.state == "removed" {
                    continue;
                }
                for snap_id in mgr.store().db().list_legacy_snapshot_ids(&ws.ws_id)? {
                    all_legacy.push(format!("{}/{}", ws.ws_id, snap_id));
                }
            }
            if !all_legacy.is_empty() {
                report.warnings.push(format!(
                    "{} legacy snapshot(s) still lack complete Git manifests: {}",
                    all_legacy.len(),
                    all_legacy.join(", ")
                ));
            }
            report.legacy_snapshots = all_legacy;
            let mut human = format!(
                "{}: scanned {}, restored {}, rolled_back {}, completed {}, orphaned_tmp_removed {}, errors {}\n  legacy snapshots remaining: {}{}\n",
                if report.errors.is_empty() {
                    "Repair complete"
                } else {
                    "Repair incomplete"
                },
                report.scanned,
                report.restored,
                report.rolled_back,
                report.completed,
                report.orphaned_tmp_removed,
                report.errors.len(),
                report.legacy_snapshots.len(),
                if args.migrate_legacy {
                    format!(
                        " (migrate-legacy enabled: migrated {migrated_total}, upgraded heads: {})",
                        if head_upgraded.is_empty() {
                            "none".into()
                        } else {
                            head_upgraded.join(", ")
                        }
                    )
                } else {
                    String::new()
                }
            );
            for e in &report.errors {
                human.push_str(&format!("  unresolved: {e}\n"));
            }
            for w in &report.warnings {
                human.push_str(&format!("  warning: {w}\n"));
            }
            let workspaces = mgr.list_workspaces()?;
            let (synced_links, shortcuts_dir) =
                aetherfs_workspace::links::reconcile_all_links(mgr.home(), &workspaces);
            let mut report_json = serde_json::to_value(&report)?;
            if let Some(obj) = report_json.as_object_mut() {
                obj.insert("synced_links".into(), json!(synced_links));
                obj.insert("shortcuts_dir".into(), json!(shortcuts_dir));
            }
            human.push_str(&format!(
                "  synced shortcut links: {synced_links} (shortcuts dir: {})\n",
                shortcuts_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "-".into())
            ));
            if !report.errors.is_empty() && cli.json_errors {
                report_json["ok"] = json!(false);
                report_json["exit_code"] = json!(3);
                report_json["error"] = json!({
                    "code":"REPAIR_INCOMPLETE","category":"policy",
                    "message":report.errors.join("\n"),
                    "recovery":"Keep the recorded paths. Resolve the reported conflicts before retrying repair.",
                    "next_command":"afs project deletions --pending --json"
                });
                let mut output = CommandOutput::with_exit(report_json, human, 3);
                output.error_receipt = Some(output.payload.clone());
                return Ok(output);
            }
            Ok(CommandOutput::with_exit(
                report_json,
                human,
                if report.errors.is_empty() { 0 } else { 3 },
            ))
        }
        Command::Config(args) => cmd_config(&mgr, args),
    }
}

fn ensure_shortcuts_dir_key(key: &str) -> Result<(), WorkspaceError> {
    if matches!(key, "shortcuts-dir" | "shortcuts_dir") {
        Ok(())
    } else {
        Err(WorkspaceError::UsageError(format!(
            "unsupported config key `{key}` (expected `shortcuts-dir`)"
        )))
    }
}

fn fmt_display_opt(path: Option<&Path>) -> String {
    path.map(|p| p.display().to_string())
        .unwrap_or_else(|| "(none)".into())
}

fn cmd_config(mgr: &WorkspaceManager, args: ConfigArgs) -> Result<CommandOutput, WorkspaceError> {
    let home = mgr.home();
    match args.subcommand.unwrap_or(ConfigSubcommand::Show) {
        ConfigSubcommand::Show => {
            let cfg = read_config(home);
            let env_override = std::env::var_os("AETHERFS_SHORTCUTS_DIR")
                .is_some_and(|v| !v.is_empty());
            let effective = external_shortcuts_dir(home);
            let default_dir = default_external_shortcuts_dir(home);
            let cpath = config_path(home);
            let payload = json!({
                "home": home.root(),
                "config_path": cpath,
                "shortcuts_dir": cfg.shortcuts_dir,
                "effective_shortcuts_dir": effective,
                "default_shortcuts_dir": default_dir,
                "env_override": env_override,
            });
            let human = format!(
                "AetherFS config\n  home:                      {}\n  config_path:               {}\n  shortcuts_dir:             {}\n  effective_shortcuts_dir:   {}\n  default_shortcuts_dir:     {}\n  env_override:              {}\n",
                home.root().display(),
                cpath.display(),
                fmt_display_opt(cfg.shortcuts_dir.as_deref()),
                fmt_display_opt(effective.as_deref()),
                fmt_display_opt(default_dir.as_deref()),
                env_override,
            );
            Ok(CommandOutput::ok(payload, human))
        }
        ConfigSubcommand::Set { key, value } => {
            ensure_shortcuts_dir_key(&key)?;
            let upd = set_shortcuts_dir(
                home,
                Some(PathBuf::from(value)),
                &mgr.list_workspaces()?,
            )?;
            let human = format!(
                "Updated shortcuts_dir: {}\n  effective: {}\n  synced links: {}, cleaned old links: {}\n",
                fmt_display_opt(upd.shortcuts_dir.as_deref()),
                fmt_display_opt(upd.effective_shortcuts_dir.as_deref()),
                upd.synced_links,
                upd.cleaned_old_links,
            );
            Ok(CommandOutput::ok(serde_json::to_value(&upd)?, human))
        }
        ConfigSubcommand::Unset { key } => {
            ensure_shortcuts_dir_key(&key)?;
            let upd = set_shortcuts_dir(home, None, &mgr.list_workspaces()?)?;
            let human = format!(
                "Unset shortcuts_dir\n  effective: {}\n  synced links: {}, cleaned old links: {}\n",
                fmt_display_opt(upd.effective_shortcuts_dir.as_deref()),
                upd.synced_links,
                upd.cleaned_old_links,
            );
            Ok(CommandOutput::ok(serde_json::to_value(&upd)?, human))
        }
    }
}

fn ws_paths_root_exists(mgr: &WorkspaceManager, ws_id: &str) -> bool {
    mgr.workspace_paths(ws_id).map(|p| p.root.is_dir()).unwrap_or(false)
}

fn fmt_opt_u64(v: Option<u64>) -> String {
    v.map(|n| n.to_string()).unwrap_or_else(|| "-".into())
}

/// Guard against accidentally using an inherited production home or host
/// socket. Only the opt-in development build uses this policy.
#[cfg(feature = "dev-instance")]
fn development_config(mut cli: crate::cli::Cli) -> Result<crate::cli::Cli, WorkspaceError> {
    let refuse = |message: &str| WorkspaceError::PolicyRefusal {
        code: "INSTANCE_MISMATCH",
        message: message.into(),
        recovery: "Use the stable afs for production. Run afs-dev from the host for isolated tests.".into(),
        next_command: None,
    };
    if matches!(&cli.command, Command::Ui(args) if args.port == 4888) {
        return Err(refuse("Port 4888 belongs to the stable workbench"));
    }
    let managed = HostClient::from_env().is_some();
    if managed {
        if std::env::var_os("AETHERFS_DEV_HOST").as_deref() != Some(std::ffi::OsStr::new("1")) {
            // Keep the managed host refusal contract without forwarding a
            // request to a host belonging to the other channel.
            return Err(WorkspaceError::PolicyRefusal {
                code: "FORBIDDEN_OPERATION",
                message: "A development client cannot use a stable managed session".into(),
                recovery: "Use afs for this workspace. Launch afs-dev separately on the host.".into(),
                next_command: None,
            });
        }
        // The host owns the registered directory even with --isolated-home.
        if !matches!(cli.command, Command::Ui(_)) {
            return Ok(cli);
        }
    }
    let user = PathBuf::from(std::env::var_os("HOME")
        .filter(|p| !p.is_empty()).ok_or_else(|| refuse("No home directory for the development instance"))?);
    let selected = cli.home.take()
        .or_else(|| std::env::var_os("AETHERFS_HOME").filter(|p| !p.is_empty()).map(PathBuf::from))
        .unwrap_or_else(|| user.join(".aetherfs-dev"));
    let stable = canonicalize_lenient(&user.join(".aetherfs"));
    let target = canonicalize_lenient(&selected);
    if target.starts_with(&stable) || stable.starts_with(&target)
        || (selected.components().any(|c| c == std::path::Component::ParentDir) && !selected.exists()) {
        return Err(refuse("Development storage must be separate from the stable AetherFS home"));
    }
    cli.home = Some(selected);
    Ok(cli)
}

fn open_home(home_arg: Option<PathBuf>) -> Result<AetherHome, WorkspaceError> {
    match home_arg {
        Some(path) => Ok(AetherHome::open(path)?),
        None => Ok(AetherHome::open_default()?),
    }
}

fn open_manager(home_arg: Option<PathBuf>) -> Result<WorkspaceManager, WorkspaceError> {
    Ok(WorkspaceManager::open(open_home(home_arg)?)?)
}

fn build_spawn_source(
    store: &CasStore,
    git: Option<PathBuf>,
    git_url: Vec<String>,
    rev: Option<String>,
    from: Option<String>,
) -> Result<SpawnSource, WorkspaceError> {
    if git.is_some() && (from.is_some() || !git_url.is_empty()) {
        return Err(WorkspaceError::UsageError(
            "`--git`, `--git-url`, and `--from` are mutually exclusive".into(),
        ));
    }
    if !git_url.is_empty() {
        if from.is_some() {
            return Err(WorkspaceError::UsageError(
                "`--git-url` and `--from` are mutually exclusive".into(),
            ));
        }
        if git_url.len() == 1 {
            return Ok(SpawnSource::GitUrl {
                url: git_url.into_iter().next().unwrap_or_default(),
                rev,
            });
        }
        return Ok(SpawnSource::GitUrls {
            urls: git_url,
            rev,
        });
    }
    if let Some(repo) = git {
        return Ok(SpawnSource::Git { repo_path: repo, rev });
    }
    if let Some(val) = from {
        if val.starts_with("snap-") || store.db().get_snapshot(&val)?.is_some() {
            if rev.is_some() {
                return Err(WorkspaceError::UsageError(
                    "`--ref` cannot be used with a snapshot `--from`".into(),
                ));
            }
            return Ok(SpawnSource::Snapshot { snap_id: val });
        }
        if is_git_url(&val) {
            return Ok(SpawnSource::GitUrl { url: val, rev });
        }
        if rev.is_some() {
            return Err(WorkspaceError::UsageError(
                "`--ref` can only be used together with `--git` or `--git-url`".into(),
            ));
        }
        let p = PathBuf::from(&val);
        if !p.exists() {
            return Err(WorkspaceError::NotFound(format!(
                "`--from` directory does not exist: {val}"
            )));
        }
        return Ok(SpawnSource::Dir { source_dir: p });
    }
    if rev.is_some() {
        return Err(WorkspaceError::UsageError(
            "`--ref` can only be used together with `--git` or `--git-url`".into(),
        ));
    }
    Ok(SpawnSource::Empty)
}

fn normalize_optional_url(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn parse_env_mount(raw: &str) -> Result<EnvMountSpec, WorkspaceError> {
    let trimmed = raw.trim();
    match trimmed {
        "auto" => Ok(EnvMountSpec::Auto),
        "none" => Ok(EnvMountSpec::None),
        other if !other.is_empty() => Ok(EnvMountSpec::EnvId(other.to_string())),
        _ => Err(WorkspaceError::UsageError(
            "`--env` must be `auto`, `none`, or an env base ID".into(),
        )),
    }
}

fn parse_labels(raw: &[String]) -> Result<BTreeMap<String, String>, WorkspaceError> {
    let mut map = BTreeMap::new();
    for item in raw {
        let Some((k, v)) = item.split_once('=') else {
            return Err(WorkspaceError::UsageError(format!(
                "invalid --label `{item}` (expected KEY=VALUE)"
            )));
        };
        if k.trim().is_empty() {
            return Err(WorkspaceError::UsageError(format!(
                "invalid --label `{item}` (key must not be empty)"
            )));
        }
        map.insert(k.to_string(), v.to_string());
    }
    Ok(map)
}

fn default_mount_for_kind(kind: &str) -> &'static str {
    match kind {
        "uv" | "poetry" => ".venv",
        _ => "node_modules",
    }
}

fn infer_kind_from_lockfile_name(name: &str) -> Option<&'static str> {
    match name {
        "pnpm-lock.yaml" => Some("pnpm"),
        "package-lock.json" => Some("npm"),
        "uv.lock" => Some("uv"),
        "poetry.lock" => Some("poetry"),
        _ => None,
    }
}

fn cmd_env_build(store: &CasStore, args: EnvBuildArgs) -> Result<CommandOutput, WorkspaceError> {
    let mut kind = args.kind.clone();
    let mut lockfile = args.lockfile.clone();
    let mut mount = args.mount.clone();

    if let Some(dir) = args.dir.as_deref() {
        if lockfile.is_none() {
            if let Some(det) = detect_lockfile(dir) {
                lockfile = Some(det.lockfile_path);
                if kind.is_none() {
                    kind = Some(det.kind);
                }
                if mount.is_none() {
                    mount = Some(det.mount_relpath.to_string_lossy().into_owned());
                }
            }
        }
    }

    if let Some(lf) = lockfile.as_deref() {
        let fname = lf
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if kind.is_none() {
            kind = infer_kind_from_lockfile_name(&fname).map(str::to_string);
        }
    }

    let kind = kind.ok_or_else(|| {
        WorkspaceError::UsageError(
            "env build requires --kind or a detectable lockfile (--dir / --lockfile)".into(),
        )
    })?;
    let mount = mount.unwrap_or_else(|| default_mount_for_kind(&kind).to_string());

    let lockfile_path = match lockfile {
        Some(lf) => lf,
        None => {
            if args.custom_key.is_none() {
                return Err(WorkspaceError::UsageError(
                    "env build needs a lockfile (--dir / --lockfile) or explicit --key".into(),
                ));
            }
            args.dir
                .clone()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(format!(".{kind}-no-lockfile"))
        }
    };

    let source_dir = match args.source {
        Some(s) => s,
        None => {
            let base = args
                .dir
                .clone()
                .or_else(|| lockfile_path.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("."));
            base.join(&mount)
        }
    };

    let rec = store.build_env_base(
        &kind,
        &lockfile_path,
        &source_dir,
        Path::new(&mount),
        args.custom_key.as_deref(),
    )?;
    let human = format!(
        "Env base {} (kind: {}, mount: {}, files: {}, logical_bytes: {})\n  tree: {}\n",
        rec.env_id,
        rec.kind,
        rec.mount_relpath,
        rec.file_count,
        rec.logical_bytes,
        store.home().env_base_tree(&rec.env_id).display()
    );
    Ok(CommandOutput::ok(serde_json::to_value(&rec)?, human))
}

fn format_artifact_review(rows: &[aetherfs_workspace::ArtifactReview]) -> String {
    let mut text = String::new();
    for row in rows {
        let export = row
            .version_num
            .map(|n| format!("v{n}"))
            .unwrap_or_else(|| "excluded".into());
        let draft = match &row.draft_hash {
            None => "absent",
            Some(_) if row.draft_hash == row.export_hash => "published",
            Some(_) => "unpublished",
        };
        text.push_str(&format!(
            "    {}: draft={draft}, directory={export}, git={}\n",
            row.rel_path,
            if row.in_git { "included" } else { "excluded" }
        ));
    }
    text
}

fn cmd_run(mgr: &WorkspaceManager, args: RunArgs) -> Result<CommandOutput, WorkspaceError> {
    let profile = match args.profile.parse::<AgentProfile>() {
        Ok(p) => p,
        Err(_) => {
            return Err(WorkspaceError::UsageError(format!(
                "unknown --profile `{}` (expected codex, claude, antigravity, or generic)",
                args.profile
            )));
        }
    };

    let _lease = mgr.workspace_guard(&args.ws, false)?;
    // Rejects dehydrated/removed workspaces with WORKSPACE_DEHYDRATED (exit 3).
    mgr.ensure_work_dir_present(&args.ws)?;

    let mut cfg = mgr.build_sandbox_config(&args.ws, profile, args.isolated_home, true)?;

    let cache = cfg.tmp_dir.join("build-cache");
    cfg.extra_env.insert(
        "AETHERFS_CACHE".into(),
        cache.to_string_lossy().into_owned(),
    );
    if args.build_cache {
        cfg.extra_env.insert(
            "CARGO_TARGET_DIR".into(),
            cache.join("cargo").to_string_lossy().into_owned(),
        );
        cfg.extra_env.insert(
            "CARGO_BUILD_BUILD_DIR".into(),
            cache.join("intermediate").to_string_lossy().into_owned(),
        );
    }

    for extra in &args.allow_write {
        let target = canonicalize_lenient(extra);
        let internal = canonicalize_lenient(mgr.home().root());
        let already_writable = [&cfg.work_dir, &cfg.outputs_dir, &cfg.tmp_dir]
            .iter()
            .any(|path| target.starts_with(canonicalize_lenient(path)));
        if !already_writable && (target.starts_with(&internal) || internal.starts_with(&target)) {
            return Err(WorkspaceError::PolicyRefusal {
                code: "ALLOW_WRITE_DENIED",
                message:
                    "Additional write access cannot include another workspace or internal storage"
                        .into(),
                recovery: "Choose a dedicated directory outside the AetherFS home".into(),
                next_command: None,
            });
        }
        if let Some(conflict) = find_deny_overlap(extra, &cfg.deny_write) {
            return Err(WorkspaceError::PolicyRefusal {
                code: "ALLOW_WRITE_DENIED",
                message: format!(
                    "`--allow-write {}` overlaps protected path `{}`",
                    extra.display(),
                    conflict.display()
                ),
                recovery:
                    "Do not grant write access to origin repos, .git, or AetherFS internal stores"
                        .into(),
                next_command: None,
            });
        }
        if !cfg.allow_write.contains(extra) {
            cfg.allow_write.push(extra.clone());
        }
    }

    let session =
        ManagedHostSession::start(mgr.home().clone(), args.ws.clone(), args.profile.clone())
            .map_err(WorkspaceError::from)?;
    #[cfg(feature = "dev-instance")]
    cfg.extra_env.insert("AETHERFS_DEV_HOST".into(), "1".into());
    for (key, value) in session.env_vars() {
        cfg.extra_env.insert(key, value);
    }

    if !json_mode_requested() {
        let run_result = run_in_sandbox(&cfg, &args.command, RunOptions { capture: false });
        session.close();
        let out = run_result?;
        return Ok(CommandOutput::already_printed(out.exit_code));
    }

    let run_result = run_in_sandbox(&cfg, &args.command, RunOptions { capture: true });
    session.close();
    let out = run_result?;
    let payload = json!({
        "ok": out.exit_code == 0,
        "exit_code": out.exit_code,
        "stdout": out.stdout,
        "stderr": out.stderr,
        "profile_path": out.profile_path,
    });
    Ok(CommandOutput::with_exit(
        payload,
        String::new(),
        out.exit_code,
    ))
}

fn resolve_context_ws(mgr: &WorkspaceManager, args: ContextArgs) -> Result<String, WorkspaceError> {
    if let Some(ws) = args.ws.filter(|s| !s.trim().is_empty()) {
        return Ok(ws);
    }
    if let Ok(env_ws) = std::env::var("AETHERFS_WS") {
        if !env_ws.trim().is_empty() {
            return Ok(env_ws);
        }
    }
    let _ = mgr;
    Err(WorkspaceError::UsageError(
        "`afs context` requires `--ws <ID>` outside a managed `afs run` session".into(),
    ))
}

pub fn resolve_quick_workspace(
    mgr: &WorkspaceManager,
    explicit: Option<&str>,
) -> Result<WorkspaceRecord, WorkspaceError> {
    let all = mgr.list_workspaces()?;
    let active: Vec<WorkspaceRecord> = all
        .into_iter()
        .filter(|w| w.state == "active")
        .collect();

    let available_hint = || {
        if active.is_empty() {
            "no active workspaces currently exist".to_string()
        } else {
            let list = active
                .iter()
                .map(|w| format!("{} ({})", w.name, w.ws_id))
                .collect::<Vec<_>>()
                .join(", ");
            format!("available active workspaces: {list}")
        }
    };

    if let Some(raw_q) = explicit {
        let q = raw_q.trim();
        if q.is_empty() {
            return Err(WorkspaceError::UsageError(format!(
                "workspace selector cannot be empty; {}",
                available_hint()
            )));
        }
        // 1. Exact match on ws_id across all non-removed workspaces (even dehydrated,
        // so `cmd_run` returns WORKSPACE_DEHYDRATED with rehydrate guidance).
        if let Some(found) = all_non_removed_match(mgr, q)? {
            return Ok(found);
        }
        // 2. Exact match on active name.
        let exact_name: Vec<&WorkspaceRecord> =
            active.iter().filter(|w| w.name == q).collect();
        if exact_name.len() == 1 {
            return Ok(exact_name[0].clone());
        }
        if exact_name.len() > 1 {
            let ids = exact_name
                .iter()
                .map(|w| w.ws_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(WorkspaceError::UsageError(format!(
                "multiple active workspaces are named `{q}` ({ids}); pass the workspace ID explicitly, e.g. `afs codex {}`",
                exact_name[0].ws_id
            )));
        }
        // 3. Unique case-insensitive match on active name.
        let ci_name: Vec<&WorkspaceRecord> = active
            .iter()
            .filter(|w| w.name.eq_ignore_ascii_case(q))
            .collect();
        if ci_name.len() == 1 {
            return Ok(ci_name[0].clone());
        }
        if ci_name.len() > 1 {
            let ids = ci_name
                .iter()
                .map(|w| w.ws_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(WorkspaceError::UsageError(format!(
                "multiple active workspaces match `{q}` case-insensitively ({ids}); pass the workspace ID explicitly"
            )));
        }
        return Err(WorkspaceError::NotFound(format!(
            "workspace `{q}` not found among active workspaces ({})",
            available_hint()
        )));
    }

    // 1. AETHERFS_WS env var (when non-empty and resolves cleanly).
    if let Ok(env_ws) = std::env::var("AETHERFS_WS") {
        let env_ws = env_ws.trim();
        if !env_ws.is_empty() {
            return resolve_quick_workspace(mgr, Some(env_ws)).map_err(|err| match err {
                WorkspaceError::NotFound(_) => WorkspaceError::UsageError(format!(
                    "AETHERFS_WS=`{env_ws}` does not match an active workspace ({})",
                    available_hint()
                )),
                other => other,
            });
        }
    }

    // 2. Current directory inside an active workspace root or work dir.
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_canon = std::fs::canonicalize(&cwd).unwrap_or(cwd);
        let cwd_matches: Vec<&WorkspaceRecord> = active
            .iter()
            .filter(|w| {
                let root = mgr
                    .workspace_paths(&w.ws_id)
                    .map(|p| p.root)
                    .unwrap_or_else(|_| mgr.home().workspaces_dir().join(&w.ws_id));
                let work = root.join("work");
                let root_canon = std::fs::canonicalize(&root).unwrap_or(root);
                let work_canon = std::fs::canonicalize(&work).unwrap_or(work);
                cwd_canon.starts_with(&root_canon) || cwd_canon.starts_with(&work_canon)
            })
            .collect();
        if cwd_matches.len() == 1 {
            return Ok(cwd_matches[0].clone());
        }
        if cwd_matches.len() > 1 {
            let mut sorted = cwd_matches;
            sorted.sort_by_key(|w| w.ws_id.len());
            return Ok(sorted[0].clone());
        }
    }

    // 3. Sole active workspace.
    if active.len() == 1 {
        return Ok(active[0].clone());
    }
    // 4. Zero active workspaces.
    if active.is_empty() {
        return Err(WorkspaceError::UsageError(
            "no active workspace found; create one first with `afs spawn --from .`".into(),
        ));
    }
    // 5. Multiple active workspaces without context.
    Err(WorkspaceError::UsageError(format!(
        "multiple active workspaces found ({}); specify one by name or ID, e.g. `afs codex {}`",
        available_hint(),
        active[0].name
    )))
}

fn all_non_removed_match(
    mgr: &WorkspaceManager,
    ws_id: &str,
) -> Result<Option<WorkspaceRecord>, WorkspaceError> {
    match mgr.get_workspace(ws_id) {
        Ok(ws) if ws.state != "removed" => Ok(Some(ws)),
        Ok(_) | Err(WorkspaceError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn resolve_agent_binary(agent: &str) -> Option<PathBuf> {
    resolve_agent_binary_with(
        agent,
        std::env::var_os("PATH").as_deref(),
        std::env::var_os("HOME").as_deref().map(Path::new),
    )
}

fn resolve_agent_binary_with(
    agent: &str,
    path_var: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    fn is_executable_file(p: &Path) -> bool {
        p.is_file()
            && p.metadata()
                .map(|m| m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
    }

    fn nvm_candidates(home: &Path, agent: &str) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(home.join(".nvm/versions/node"))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort_by(|a, b| {
            fn version_key(p: &Path) -> Vec<u64> {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .trim_start_matches('v')
                    .split('.')
                    .map(|part| part.parse::<u64>().unwrap_or(0))
                    .collect()
            }
            version_key(a).cmp(&version_key(b)).then_with(|| a.cmp(b))
        });
        dirs.into_iter()
            .rev()
            .map(|d| d.join("bin").join(agent))
            .collect()
    }

    let bin_name = match agent {
        "antigravity" | "agy" => "agy",
        other => other,
    };
    if let Some(path_var) = path_var {
        for dir in std::env::split_paths(path_var) {
            let candidate = dir.join(bin_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    let mut fallbacks = Vec::new();
    if agent == "codex" {
        fallbacks.push(PathBuf::from(
            "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
        ));
        fallbacks.push(PathBuf::from("/Applications/Codex.app/Contents/Resources/codex"));
    }
    if let Some(home) = home {
        fallbacks.push(home.join(".local/bin").join(bin_name));
        if agent == "claude" {
            fallbacks.extend(nvm_candidates(home, agent));
        }
    }
    fallbacks.push(PathBuf::from("/opt/homebrew/bin").join(bin_name));
    fallbacks.push(PathBuf::from("/usr/local/bin").join(bin_name));
    if agent == "claude" {
        if let Some(home) = home {
            fallbacks.extend(nvm_candidates(home, agent));
        }
    }

    fallbacks.into_iter().find(|p| is_executable_file(p))
}

const CLAUDE_NO_INNER_SANDBOX_SETTINGS: &str = r#"{"sandbox":{"enabled":false}}"#;

fn agent_profile_name(agent_name: &str) -> &'static str {
    match agent_name {
        "codex" => "codex",
        "claude" => "claude",
        "antigravity" | "agy" => "antigravity",
        _ => "generic",
    }
}

fn codex_has_sandbox_flag(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "-s" | "--sandbox" | "--dangerously-bypass-approvals-and-sandbox"
        ) || arg.starts_with("--sandbox=")
    })
}

fn codex_allows_outer_sandbox_override(args: &[String]) -> bool {
    const PASSTHROUGH_FIRST_ARGS: &[&str] = &[
        "--version",
        "-V",
        "--help",
        "-h",
        "help",
        "login",
        "logout",
        "mcp",
        "features",
        "app",
        "completion",
        "update",
        "doctor",
        "sandbox",
        "debug",
        "app-server",
        "exec-server",
        "remote-control",
        "plugin",
        "migrate-rollouts",
        "migrate-nfs-db",
    ];
    match args.first().map(String::as_str) {
        None => true,
        Some(first) => !PASSTHROUGH_FIRST_ARGS.contains(&first),
    }
}

pub fn nested_agent_args(agent_name: &str, args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 4);
    match agent_name {
        "codex" => {
            if !codex_has_sandbox_flag(args) && codex_allows_outer_sandbox_override(args) {
                out.push("-s".to_string());
                out.push("danger-full-access".to_string());
            }
            out.extend(args.iter().cloned());
        }
        "claude" => {
            let skip = match args.first().map(String::as_str) {
                Some("--version" | "-v" | "--help" | "-h" | "help" | "doctor" | "update" | "install") => true,
                _ => args.iter().any(|arg| {
                    arg == "--settings" || arg.starts_with("--settings=")
                }),
            };
            if !skip {
                out.push("--settings".to_string());
                out.push(CLAUDE_NO_INNER_SANDBOX_SETTINGS.to_string());
            }
            out.extend(args.iter().cloned());
        }
        _ => out.extend(args.iter().cloned()),
    }
    out
}

pub fn cmd_quick_agent(
    mgr: &WorkspaceManager,
    args: QuickAgentArgs,
    agent_name: &str,
    json: bool,
) -> Result<CommandOutput, WorkspaceError> {
    let selector = args
        .ws
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            args.workspace
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let ws = resolve_quick_workspace(mgr, selector)?;

    let profile_name = agent_profile_name(agent_name);
    let bin_lookup = if profile_name == "antigravity" { "agy" } else { agent_name };
    let agent_bin = resolve_agent_binary(bin_lookup).ok_or_else(|| {
        WorkspaceError::UsageError(format!(
            "未找到 `{bin_lookup}` 可执行文件（已检查 PATH、ChatGPT.app/Codex.app 内置路径、~/.local/bin、Homebrew 及 nvm）。请先安装 `{bin_lookup}` 或将其加入 PATH。"
        ))
    })?;

    let mut command = vec![agent_bin.to_string_lossy().into_owned()];
    command.extend(nested_agent_args(profile_name, &args.args));
    set_json_mode(json);
    cmd_run(
        mgr,
        RunArgs {
            ws: ws.ws_id,
            profile: profile_name.to_string(),
            isolated_home: args.isolated_home,
            build_cache: args.build_cache,
            allow_write: args.allow_write,
            command,
        },
    )
}

fn format_context_human(ctx: &WorkspaceContext) -> String {
    let mut s = format!(
        "Workspace {} ({}) state={} managed={}\n",
        ctx.ws_id, ctx.name, ctx.state, ctx.managed
    );
    if let Some(sid) = &ctx.session_id {
        s.push_str(&format!("  session: {sid}\n"));
    }
    if let Some(project) = &ctx.project {
        s.push_str(&format!("  project: {} ({})\n", project.project_id, project.name));
    }
    s.push_str(&format!(
        "  goal: {}\n",
        ctx.goal.as_deref().unwrap_or("(not set)")
    ));
    if !ctx.progress.is_empty() {
        s.push_str("  progress:\n");
        for p in &ctx.progress {
            s.push_str(&format!("    - {p}\n"));
        }
    }
    if !ctx.next_steps.is_empty() {
        s.push_str("  next steps:\n");
        for n in &ctx.next_steps {
            s.push_str(&format!("    - {n}\n"));
        }
    }
    s.push_str(&format!(
        "  baselines: {} repo(s), git_repos: {}, inherited_changes: {}\n",
        ctx.baselines.len(),
        ctx.git_repos.len(),
        ctx.inherited_changes.len()
    ));
    for asset in &ctx.mounted_assets {
        s.push_str(&format!("  read-only: inputs/{} ({}, {} files) · {}\n",asset.name,asset.asset_id,asset.file_count,asset.display_name));
    }
    if let Some(snap) = &ctx.latest_checkpoint {
        s.push_str(&format!("  latest_checkpoint: {} ({})\n", snap.snap_id, snap.created_at));
    }
    if let Some(d) = &ctx.latest_delivery {
        s.push_str(&format!("  latest_delivery: {} [{}] {}\n", d.delivery_id, d.status, d.title));
    }
    s.push_str(&format!("  published_artifacts: {}\n", ctx.published_artifacts.len()));
    s
}

fn forbidden_in_sandbox(cmd_name: &str) -> CommandOutput {
    let resp = HostResponse::policy(
        "FORBIDDEN_OPERATION",
        format!("`afs {cmd_name}` is forbidden inside a managed sandbox session"),
        "Exit the sandbox and run this command on the host after human review",
    );
    host_response_to_output(resp, "")
}

fn host_response_to_output(resp: HostResponse, fallback_human: &str) -> CommandOutput {
    if resp.ok {
        let data = resp.data.unwrap_or(serde_json::Value::Null);
        let human = if fallback_human.is_empty() {
            serde_json::to_string_pretty(&data).unwrap_or_default()
        } else {
            fallback_human.to_string()
        };
        CommandOutput::ok(data, human)
    } else if let Some(err) = &resp.error {
        CommandOutput::host_failure(resp.exit_code, err)
    } else {
        CommandOutput::with_exit(
            json!({"ok": false, "exit_code": resp.exit_code}),
            format!("host operation failed (exit {})", resp.exit_code),
            resp.exit_code,
        )
    }
}

fn route_managed_command(client: &HostClient, cmd: &Command) -> Result<CommandOutput, WorkspaceError> {
    enum Route {
        Call(&'static str, serde_json::Value),
        Refuse(&'static str),
    }

    let route = match cmd {
        Command::Version { .. } | Command::Whereami { .. } => unreachable!("handled before routing"),
        Command::Context(args) => {
            let mut params = json!({});
            if let Some(ws) = &args.ws {
                params["ws_id"] = json!(ws);
            }
            Route::Call("context", params)
        }
        Command::Status(args) => {
            let mut params = json!({"quick": args.quick});
            if let Some(ws) = &args.ws {
                params["ws_id"] = json!(ws);
            }
            Route::Call("status", params)
        }
        Command::Checkpoint(args) => {
            Route::Call("checkpoint", json!({"ws_id": args.ws, "message": args.message}))
        }
        Command::Publish(args) => {
            if let Some(ref k) = args.kind {
                if !matches!(k.as_str(), "doc" | "code" | "data" | "media" | "other") {
                    return Err(WorkspaceError::UsageError(format!(
                        "invalid --kind `{k}` (expected doc, code, data, media, or other)"
                    )));
                }
            }
            Route::Call(
                "publish",
                json!({
                    "ws_id": args.ws,
                    "rel_path": args.path,
                    "title": args.title,
                    "kind": args.kind,
                    "summary": args.summary,
                }),
            )
        }
        Command::Diff(args) => Route::Call(
            "diff",
            json!({
                "ws_id": args.ws,
                "from": args.from,
                "to": args.to,
            }),
        ),
        Command::Delivery(d) => match &d.command {
            crate::cli::DeliveryCommand::Create(create) => Route::Call(
                "delivery_create",
                json!({
                    "ws_id": create.ws,
                    "title": create.title,
                    "summary": create.summary,
                    "evidence": create.evidence,
                    "commit_message": create.commit_message,
                    "branch": create.branch,
                }),
            ),
            crate::cli::DeliveryCommand::List(_) => Route::Refuse("delivery list"),
            crate::cli::DeliveryCommand::Revoke { .. } => Route::Refuse("delivery revoke"),
            crate::cli::DeliveryCommand::Show(_) => Route::Refuse("delivery show"),
        },
        Command::Apply(_) => Route::Refuse("apply"),
        Command::Storage(crate::storage::StorageCommand::Review { ws }) =>
            Route::Call("storage_review", json!({"ws_id":ws})),
        Command::Storage(crate::storage::StorageCommand::Backup { .. }) => Route::Refuse("storage backup"),
        Command::Storage(crate::storage::StorageCommand::RestoreScratch { .. }) => Route::Refuse("storage restore-scratch"),
        Command::Storage(_) => Route::Refuse("storage history"),
        Command::Gc(_) => Route::Refuse("gc"),
        Command::Repair(_) => Route::Refuse("repair"),
        Command::Rollback(_) => Route::Refuse("rollback"),
        Command::Dehydrate(_) => Route::Refuse("dehydrate"),
        Command::Rehydrate(_) => Route::Refuse("rehydrate"),
        Command::Spawn(_) => Route::Refuse("spawn"),
        Command::Remove(_) => Route::Refuse("remove"),
        Command::Fork(_) => Route::Refuse("fork"),
        Command::Project(_) => Route::Refuse("project"),
        Command::Asset(_) => Route::Refuse("asset"),
        Command::Repo(_) => Route::Refuse("repo"),
        Command::Run(_) => Route::Refuse("run"),
        Command::Codex(_) => Route::Refuse("codex"),
        Command::Claude(_) => Route::Refuse("claude"),
        Command::Agy(_) => Route::Refuse("agy"),
        Command::Dsh { .. } => Route::Refuse("dsh"),
        Command::Env(env) => match &env.command {
            crate::cli::EnvCommand::List => Route::Refuse("env list"),
            crate::cli::EnvCommand::Build(_) => Route::Refuse("env build"),
            crate::cli::EnvCommand::Gc(_) => Route::Refuse("env gc"),
        },
        Command::View(_) => Route::Refuse("view"),
        Command::Ui(_) => Route::Refuse("ui"),
        Command::Auth(_) => Route::Refuse("auth"),
        Command::Config(_) => Route::Refuse("config"),
    };

    match route {
        Route::Refuse(name) => Ok(forbidden_in_sandbox(name)),
        Route::Call(op, params) => {
            let resp = client.call(op, params).map_err(WorkspaceError::from)?;
            Ok(host_response_to_output(resp, ""))
        }
    }
}

/// Thread-local / scoped flag set by `execute` via `cli.json` before running `cmd_run`.
fn json_mode_requested() -> bool {
    JSON_MODE.with(|cell| cell.get())
}

thread_local! {
    static JSON_MODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn set_json_mode(value: bool) {
    JSON_MODE.with(|cell| cell.set(value));
}

fn find_deny_overlap(target: &Path, deny_paths: &[PathBuf]) -> Option<PathBuf> {
    let t = canonicalize_lenient(target);
    for deny in deny_paths {
        let d = canonicalize_lenient(deny);
        if t.starts_with(&d) || d.starts_with(&t) {
            return Some(d);
        }
    }
    None
}

fn canonicalize_lenient(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(path)
    };
    if let Ok(c) = abs.canonicalize() {
        return c;
    }
    let mut existing = abs.as_path();
    let mut missing = Vec::new();
    while let Some(parent) = existing.parent() {
        missing.push(existing.file_name().map(|s| s.to_os_string()));
        if let Ok(c) = parent.canonicalize() {
            let mut result = c;
            for comp in missing.iter().rev().flatten() {
                result.push(comp);
            }
            return result;
        }
        existing = parent;
    }
    abs
}

fn cmd_auth(home: &AetherHome, args: AuthArgs) -> Result<CommandOutput, WorkspaceError> {
    match args.command {
        AuthCommand::Status => {
            let summary = aetherfs_view::auth::read_ui_auth_summary(home)?;
            let payload = json!({
                "configured": summary.configured,
                "username": summary.username,
                "auth_file": home.root().join("ui_auth.json"),
            });
            let human = if summary.configured {
                format!(
                    "Local UI login: configured (username: {})\nBookmark http://127.0.0.1:{}/ after logging in once; sessions last 30 days.\n",
                    summary.username.as_deref().unwrap_or("admin"), crate::cli::DEFAULT_UI_PORT
                )
            } else {
                let tool = if cfg!(feature = "dev-instance") { "afs-dev" } else { "afs" };
                format!("Local UI login: not configured (bootstrap token auth only)\nRun `{tool} auth set-password` to set a username and password, or set one on the web login page.\n")
            };
            Ok(CommandOutput::ok(payload, human))
        }
        AuthCommand::SetPassword { username, password } => {
            let existing = aetherfs_view::auth::read_ui_auth_summary(home)?;
            let effective_username = match username {
                Some(name) => name,
                None => existing.username.unwrap_or_else(|| "admin".to_string()),
            };
            let effective_password = match password {
                Some(pw) => pw,
                None => read_password_interactive()?,
            };
            if let Err(msg) = aetherfs_view::auth::validate_username_and_password(&effective_username, &effective_password) {
                return Err(WorkspaceError::UsageError(msg.to_string()));
            }
            aetherfs_view::auth::set_ui_credentials(home, &effective_username, &effective_password)?;
            let trimmed_name = effective_username.trim();
            let payload = json!({
                "ok": true,
                "configured": true,
                "username": trimmed_name,
            });
            let human = format!(
                "Local UI password updated for `{trimmed_name}`. Existing browser sessions were signed out.\nOpen http://127.0.0.1:{}/ and log in once; the session cookie stays valid across UI restarts.\n", crate::cli::DEFAULT_UI_PORT
            );
            Ok(CommandOutput::ok(payload, human))
        }
        AuthCommand::Reset => {
            let removed = aetherfs_view::auth::reset_ui_credentials(home)?;
            let payload = json!({
                "ok": true,
                "removed": removed,
                "configured": false,
            });
            let human = if removed {
                "Local UI credentials and sessions have been reset.\nRestart `afs ui` (if running) or open the web UI to set a new password on the login screen.\n".to_string()
            } else {
                "No local UI credentials were configured.\n".to_string()
            };
            Ok(CommandOutput::ok(payload, human))
        }
    }
}

fn read_password_interactive() -> Result<String, WorkspaceError> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        eprint!("Enter password (at least 4 characters): ");
        let _ = std::io::stderr().flush();
        let stty_disabled = ProcessCommand::new("stty")
            .arg("-echo")
            .stdin(Stdio::inherit())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let mut line = String::new();
        let read_res = std::io::BufRead::read_line(&mut std::io::BufReader::new(stdin.lock()), &mut line);
        if stty_disabled {
            let _ = ProcessCommand::new("stty")
                .arg("echo")
                .stdin(Stdio::inherit())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        eprintln!();
        read_res.map_err(WorkspaceError::Io)?;
        let pw = line.trim_end_matches(['\r', '\n']).to_string();
        if pw.is_empty() {
            return Err(WorkspaceError::UsageError(
                "empty password input; pass --password <PW> or pipe a password on stdin".to_string(),
            ));
        }
        return Ok(pw);
    }

    let mut buf = String::new();
    std::io::stdin()
        .lock()
        .read_to_string(&mut buf)
        .map_err(WorkspaceError::Io)?;
    let pw = buf.trim_end_matches(['\r', '\n']).to_string();
    if pw.trim().is_empty() {
        return Err(WorkspaceError::UsageError(
            "missing --password <PW> (stdin is non-interactive and empty); pass --password <PW> or pipe a password via stdin".to_string(),
        ));
    }
    Ok(pw)
}

fn run_ui(home: AetherHome, args: UiArgs) -> Result<CommandOutput, WorkspaceError> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(WorkspaceError::Io)?;

    rt.block_on(async move {
        let cfg = UiConfig {
            home: home.clone(),
            port: args.port,
            token: args.token,
            open_browser: false,
        };
        let bound = bind_server(cfg).await.map_err(map_view_error)?;
        let url = bound.url();
        let clean_url = bound.base_url();
        let use_clean_url = aetherfs_view::auth::is_ui_auth_configured(&home);
        let addr_str = bound.addr().to_string();
        let token = bound.token().to_string();

        if args.open {
            let url_for_open = if use_clean_url { clean_url.clone() } else { url.clone() };
            tokio::task::spawn_blocking(move || {
                let _ = ProcessCommand::new("open")
                    .arg(url_for_open)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            });
        }

        // Emit URL immediately on bind and flush stdout before entering serve loop.
        let wants_json = JSON_MODE.with(|cell| cell.get());
        if wants_json {
            let line = serde_json::to_string(&json!({
                "url": url,
                "addr": addr_str,
                "token": token,
            }))
            .unwrap_or_else(|_| "{}".to_string());
            println!("{line}");
        } else {
            if use_clean_url {
                println!("{clean_url}");
            } else {
                println!("{url}");
            }
        }
        std::io::stdout()
            .flush()
            .map_err(WorkspaceError::Io)?;

        bound
            .serve_until(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(map_view_error)?;

        Ok(CommandOutput::already_printed(0))
    })
}

fn map_view_error(err: aetherfs_view::ViewError) -> WorkspaceError {
    match err {
        aetherfs_view::ViewError::Workspace(e) => e,
        aetherfs_view::ViewError::Cas(e) => WorkspaceError::Cas(e),
        aetherfs_view::ViewError::Io(e) => WorkspaceError::Io(e),
        aetherfs_view::ViewError::Serve(msg) => {
            WorkspaceError::Io(std::io::Error::other(msg))
        }
    }
}

fn opt_u64(v: Option<u64>) -> String {
    v.map(|n| n.to_string()).unwrap_or_else(|| "-".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn write_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn resolve_agent_binary_with_prefers_executable_path_and_handles_fallbacks() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let dir_a = tmp.path().join("a");
        let dir_b = tmp.path().join("b");
        write_executable(&dir_a.join("my-agent"));
        write_executable(&dir_b.join("my-agent"));
        let path_var = std::env::join_paths([&dir_a, &dir_b]).unwrap();
        assert_eq!(
            resolve_agent_binary_with("my-agent", Some(path_var.as_os_str()), Some(&home)),
            Some(dir_a.join("my-agent"))
        );

        let non_exec = dir_a.join("nonexec-agent");
        std::fs::create_dir_all(&non_exec.parent().unwrap()).unwrap();
        std::fs::write(&non_exec, "#!/bin/sh\n").unwrap();
        let non_exec_path = std::env::join_paths([&dir_a]).unwrap();
        assert_eq!(
            resolve_agent_binary_with("nonexec-agent", Some(non_exec_path.as_os_str()), Some(&home)),
            None
        );

        let nvm_old = home.join(".nvm/versions/node/v18.20.0/bin/claude");
        let nvm_new = home.join(".nvm/versions/node/v22.11.0/bin/claude");
        write_executable(&nvm_old);
        write_executable(&nvm_new);
        let empty_path = std::env::join_paths([&tmp.path().join("empty-bin")]).unwrap();
        assert_eq!(
            resolve_agent_binary_with("claude", Some(empty_path.as_os_str()), Some(&home)),
            Some(nvm_new)
        );

        std::fs::remove_file(home.join(".nvm/versions/node/v22.11.0/bin/claude")).unwrap();
        assert_eq!(
            resolve_agent_binary_with("claude", Some(empty_path.as_os_str()), Some(&home)),
            Some(nvm_old)
        );
    }

    #[test]
    fn antigravity_alias_and_help_parse() {
        use clap::Parser;

        let cli = crate::cli::Cli::try_parse_from(["afs", "agy", "--help"]);
        assert!(cli.is_err());
        let help_err = cli.unwrap_err();
        assert_eq!(help_err.kind(), clap::error::ErrorKind::DisplayHelp);
        let help_text = help_err.to_string();
        assert!(help_text.contains("--isolated-home"));

        for argv in [
            vec!["afs", "agy", "ws-1"],
            vec!["afs", "antigravity", "--ws", "ws-1"],
        ] {
            let cli = crate::cli::Cli::try_parse_from(argv).unwrap();
            assert!(matches!(cli.command, Command::Agy(_)));
        }

        let cli = crate::cli::Cli::try_parse_from([
            "afs",
            "run",
            "--ws",
            "ws-1",
            "--profile",
            "antigravity",
            "--",
            "agy",
        ])
        .unwrap();
        let Command::Run(run_args) = cli.command else {
            panic!("expected run command");
        };
        assert!(run_args.profile.parse::<AgentProfile>().is_ok());
        assert_eq!(agent_profile_name("agy"), "antigravity");
        assert_eq!(agent_profile_name("antigravity"), "antigravity");
    }

    #[test]
    fn antigravity_resolves_agy_binary_from_path_and_local_bin() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin");
        write_executable(&bin_dir.join("agy"));
        let path_var = std::env::join_paths([&bin_dir]).unwrap();
        assert_eq!(
            resolve_agent_binary_with("agy", Some(path_var.as_os_str()), Some(&home)),
            Some(bin_dir.join("agy"))
        );
        assert_eq!(
            resolve_agent_binary_with("antigravity", Some(path_var.as_os_str()), Some(&home)),
            Some(bin_dir.join("agy"))
        );

        write_executable(&home.join(".local/bin/agy"));
        let empty_path = std::env::join_paths([tmp.path().join("empty")]).unwrap();
        assert_eq!(
            resolve_agent_binary_with("antigravity", Some(empty_path.as_os_str()), Some(&home)),
            Some(home.join(".local/bin/agy"))
        );
    }

    #[test]
    fn nested_agent_args_disable_inner_seatbelt_without_breaking_meta_commands() {
        fn strings(items: &[&str]) -> Vec<String> {
            items.iter().map(|s| (*s).to_string()).collect()
        }

        for untouched in [
            strings(&["--version"]),
            strings(&["-V"]),
            strings(&["--help"]),
            strings(&["-h"]),
            strings(&["login"]),
            strings(&["logout"]),
            strings(&["mcp", "list"]),
            strings(&["features"]),
            strings(&["app"]),
            strings(&["completion", "zsh"]),
            strings(&["--sandbox", "read-only"]),
            strings(&["-s", "workspace-write"]),
            strings(&["--sandbox=read-only"]),
            strings(&["--dangerously-bypass-approvals-and-sandbox"]),
        ] {
            assert_eq!(nested_agent_args("codex", &untouched), untouched);
        }
        assert_eq!(
            nested_agent_args("codex", &[]),
            strings(&["-s", "danger-full-access"])
        );
        assert_eq!(
            nested_agent_args("codex", &strings(&["resume", "--last"])),
            strings(&["-s", "danger-full-access", "resume", "--last"])
        );
        assert_eq!(
            nested_agent_args("codex", &strings(&["fix bug"])),
            strings(&["-s", "danger-full-access", "fix bug"])
        );

        for untouched in [
            strings(&["--version"]),
            strings(&["-v"]),
            strings(&["--help"]),
            strings(&["-h"]),
            strings(&["--settings", "{}"]),
            strings(&[r#"--settings={"sandbox":{"enabled":true}}"#]),
        ] {
            assert_eq!(nested_agent_args("claude", &untouched), untouched);
        }
        assert_eq!(
            nested_agent_args("claude", &strings(&["--resume", "abc"])),
            strings(&[
                "--settings",
                r#"{"sandbox":{"enabled":false}}"#,
                "--resume",
                "abc",
            ])
        );

        let agy_args = strings(&["--continue"]);
        assert_eq!(nested_agent_args("antigravity", &agy_args), agy_args);
        assert_eq!(nested_agent_args("agy", &agy_args), agy_args);
    }
}
