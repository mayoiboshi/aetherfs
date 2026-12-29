use std::fs;
use std::path::{Path, PathBuf};

use aetherfs_apfs::{
    clone_path, fsync_dir, measure_tree_usage, remove_tree_force, same_volume,
    write_metadata_never_index,
};
use aetherfs_cas::{
    EnvBaseRecord, GitBaseRecord, JournalEntry, JournalOp, JournalPhase, WorkspaceRecord,
    WorkspaceRepoRecord, detect_lockfile,
};

use crate::WorkspaceError;
use crate::WorkspaceManager;
use crate::git_util::{
    canonicalize_existing, check_git_layout, discover_git_repos, now_rfc3339, random_hex,
    run_git, switch_branch_ref_no_worktree,
};
use crate::project::{
    git_dir_of, merge_inherited_changes, mount_repo_auto_env, porcelain_files,
    populate_repo_at_path, resolve_commit, validate_repo_origin,
};
use crate::remote::{ensure_remote_mirror, repo_name_from_git_url};
use crate::types::{EnvMountSpec, InheritedChange, SpawnRequest, SpawnResult, SpawnSource};

struct PreparedGit {
    repo_root: PathBuf,
    origin_git_dir: String,
    base_commit: String,
    current_branch: String,
    git_base_key: Option<String>,
    inherited_files: Vec<String>,
}

fn prepare_git_work(
    mgr: &WorkspaceManager,
    repo_path: &Path,
    rev: Option<&str>,
    ws_id: &str,
    ws_work: &Path,
    include_local: bool,
) -> Result<PreparedGit, WorkspaceError> {
    check_git_layout(repo_path)?;
    let git_out = run_git(repo_path, &["rev-parse", "--show-toplevel"])?;
    let repo_root = canonicalize_existing(Path::new(git_out.trim()))?;
    ensure_same_volume(&repo_root, mgr.home().root(), "git spawn")?;

    let gd_out = run_git(&repo_root, &["rev-parse", "--absolute-git-dir"])?;
    let git_dir = canonicalize_existing(Path::new(gd_out.trim()))?;
    if git_dir != repo_root.join(".git") {
        return Err(WorkspaceError::PolicyRefusal {
            code: "GIT_NOT_SELF_CONTAINED",
            message: "Git directory is outside the repository".into(),
            recovery: "Use a standalone Git clone".into(),
            next_command: None,
        });
    }
    if repo_path.canonicalize()? != repo_root {
        check_git_layout(&repo_root)?;
    }

    let rev_arg = rev.unwrap_or("HEAD");
    let commit_spec = format!("{rev_arg}^{{commit}}");
    let rev_commit_oid = run_git(&repo_root, &["rev-parse", &commit_spec])?
        .trim()
        .to_string();

    let (git_base_key, base_commit, inherited_files) = if !include_local {
        let (base_repo, key) = mgr.ensure_git_base(&repo_root, &rev_commit_oid, true)?;
        clone_path(&base_repo, ws_work)?;
        (Some(key), rev_commit_oid, Vec::new())
    } else {
        clone_path(&repo_root, ws_work)?;
        let live_head = run_git(ws_work, &["rev-parse", "HEAD"])?.trim().to_string();
        (None, live_head, porcelain_files(ws_work))
    };

    check_git_layout(ws_work)?;
    let head_branch = run_git(ws_work, &["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_string();
    let target_branch = format!("aetherfs/{ws_id}");
    let current_branch = if (!include_local && rev.is_some()) || head_branch == "HEAD" {
        run_git(ws_work, &["checkout", "-B", &target_branch, &base_commit])?;
        target_branch
    } else {
        head_branch
    };

    Ok(PreparedGit {
        repo_root,
        origin_git_dir: git_dir.to_string_lossy().into_owned(),
        base_commit,
        current_branch,
        git_base_key,
        inherited_files,
    })
}

fn path_basename(path: &Path) -> Option<String> {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
}

/// The document scaffold can itself contain discovered repositories. Copy
/// those exclusively through project_repos, even after a rename or removal.
fn copy_project_material(
    src: &Path,
    dest: &Path,
    depth: usize,
    merge_parents: bool,
) -> Result<(), WorkspaceError> {
    let dir = src.symlink_metadata()?.is_dir();
    if dir && src.join(".git").symlink_metadata().is_ok() {
        return Ok(());
    }
    let existing = dest.symlink_metadata().ok();
    if let Some(meta) = &existing
        && (!merge_parents
            || !dir
            || !meta.is_dir()
            || dest.join(".git").symlink_metadata().is_ok())
    {
        return Ok(());
    }
    // Match project discovery (three levels from the project root). Preserve
    // the APFS whole-tree fast path outside the few mixed directories.
    let mixed = dir
        && depth < 3
        && walkdir::WalkDir::new(src)
            .follow_root_links(false)
            .min_depth(1)
            .max_depth(3 - depth)
            .into_iter()
            .any(|entry| {
                entry.is_ok_and(|e| {
                    e.file_type().is_dir() && e.path().join(".git").symlink_metadata().is_ok()
                })
            });
    if existing.is_none() && !mixed {
        if depth > 1 && src.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(src)?, dest)?;
        } else {
            clone_path(src, dest)?;
        }
        return Ok(());
    }
    if existing.is_none() {
        fs::create_dir(dest)?;
    }
    for item in fs::read_dir(src)? {
        let item = item?;
        copy_project_material(
            &item.path(),
            &dest.join(item.file_name()),
            depth + 1,
            merge_parents,
        )?;
    }
    Ok(())
}

impl WorkspaceManager {
    /// Creates a new independent workspace from empty, git, directory, or snapshot source.
    pub fn spawn(&self, req: SpawnRequest) -> Result<SpawnResult, WorkspaceError> {
        let _guard = self.home().maintenance_guard(false)?;
        let ws_id = self.allocate_ws_id()?;
        let paths = self.workspace_paths(&ws_id)?;
        let home = self.store.home();
        let journals = self.store.journals()?;

        let mut journal = JournalEntry::new(
            JournalOp::Spawn,
            format!("spawn-{ws_id}-{}", random_hex(4)),
        );
        journal.target_path = Some(paths.root.clone());
        journal.db_table = Some("workspaces".to_string());
        journal.db_row_id = Some(ws_id.clone());
        journals.write(&mut journal)?;

        let build_result = (|| -> Result<SpawnResult, WorkspaceError> {
            fs::create_dir_all(&paths.root)?;
            write_metadata_never_index(&paths.root)?;

            let mut mode = "generic".to_string();
            let mut origin_path = String::new();
            let mut origin_git_dir: Option<String> = None;
            let mut base_commit: Option<String> = None;
            let mut current_branch: Option<String> = None;
            let mut git_base_key: Option<String> = None;
            let mut inherited_env_id: Option<String> = None;
            let mut snapshot_lineage: Option<String> = None;
            let mut inherited_local = false;
            let _source_lease;
            let mut default_basename: Option<String> = None;
            let mut inherited_name: Option<String> = None;
            let mut project_id = req.project_id.clone();
            let mut workspace_repos: Vec<WorkspaceRepoRecord> = Vec::new();
            let mut inherited_changes: Vec<InheritedChange> = Vec::new();
            let mut update_project_default = false;

            match &req.source {
                SpawnSource::Empty => {
                    if let Some(pid) = req.project_id.as_deref() {
                        let proj = self.store.db().get_project(pid)?.ok_or_else(|| {
                            WorkspaceError::NotFound(format!("project `{pid}` not found"))
                        })?;
                        let mut project_repos = self.store.db().list_project_repos(pid)?;
                        // Populate the root before any subdirectory, even for
                        // a renamed path that sorts before ".".
                        project_repos.sort_by_key(|r| r.rel_path != ".");
                        project_id = Some(pid.to_string());
                        if project_repos.iter().any(|r| r.rel_path == ".") {
                            mode = "git".to_string();
                        }
                        if let Some(root_str) = proj.root_path.as_deref() {
                            let root = PathBuf::from(root_str);
                            if root.is_dir() {
                                ensure_same_volume(&root, home.root(), "project spawn root")?;
                                origin_path = root.to_string_lossy().into_owned();
                            }
                        }
                        if !project_repos.is_empty() {
                            if let Some(first_rel) = project_repos.first().map(|r| r.rel_path.as_str()) {
                                if first_rel == "." && mode == "git" {
                                    origin_path = project_repos[0].origin_path.clone();
                                } else if origin_path.is_empty() {
                                    let first_origin = PathBuf::from(&project_repos[0].origin_path);
                                    if let Some(parent) = first_origin.parent() {
                                        origin_path = parent.to_string_lossy().into_owned();
                                    }
                                }
                            }
                        }

                        fs::create_dir_all(&paths.work)?;
                        for pr in &project_repos {
                            let rel = pr.rel_path.as_str();
                            let origin_sub = validate_repo_origin(
                                Path::new(&pr.origin_path),
                                home.root(),
                            )?;
                            let dest = if rel == "." {
                                paths.work.clone()
                            } else {
                                paths.work.join(rel)
                            };
                            if rel == "." && paths.work.exists() {
                                remove_tree_force(&paths.work)?;
                            }
                            let rev_opt = if pr.default_ref.trim().is_empty() {
                                None
                            } else {
                                Some(pr.default_ref.as_str())
                            };
                            let (commit_oid, base_ref) = populate_repo_at_path(
                                self,
                                &origin_sub,
                                rev_opt,
                                req.include_local,
                                &ws_id,
                                &dest,
                            )?;
                            let sub_env = mount_repo_auto_env(self, &dest)?;
                            if req.include_local {
                                let files = porcelain_files(&dest);
                                inherited_changes = merge_inherited_changes(
                                    &inherited_changes,
                                    rel,
                                    files,
                                );
                            }
                            let now = now_rfc3339();
                            workspace_repos.push(WorkspaceRepoRecord {
                                ws_id: ws_id.clone(),
                                rel_path: rel.to_string(),
                                origin_path: origin_sub.to_string_lossy().into_owned(),
                                origin_git_dir: git_dir_of(&origin_sub),
                                base_commit: commit_oid,
                                base_ref,
                                inherited_local: req.include_local,
                                env_id: sub_env,
                                created_at: now.clone(),
                                updated_at: now,
                            });
                            if rel == "." {
                                origin_path = origin_sub.to_string_lossy().into_owned();
                                origin_git_dir = git_dir_of(&origin_sub);
                                base_commit = Some(resolve_commit(&dest, Some("HEAD"))?);
                                current_branch = run_git(&dest, &["rev-parse", "--abbrev-ref", "HEAD"])
                                    .ok()
                                    .map(|s| s.trim().to_string());
                            }
                        }

                        if let Some(root_str) = proj.root_path.as_deref() {
                            let root = PathBuf::from(root_str);
                            if root.is_dir() {
                                for doc in ["AGENTS.md", "STATUS.md", "docs", "inputs"] {
                                    let src_doc = root.join(doc);
                                    let dst_doc = paths.work.join(doc);
                                    if src_doc.exists() {
                                        copy_project_material(&src_doc, &dst_doc, 1, mode != "git")?;
                                    }
                                }
                            }
                        }
                        if let Some(repo_rel_dot) = workspace_repos.iter().find(|r| r.rel_path == ".") {
                            default_basename = path_basename(Path::new(&repo_rel_dot.origin_path));
                            if base_commit.is_none() {
                                base_commit = Some(repo_rel_dot.base_commit.clone());
                            }
                            if current_branch.is_none() {
                                current_branch = run_git(&paths.work, &["rev-parse", "--abbrev-ref", "HEAD"])
                                    .ok()
                                    .map(|s| s.trim().to_string());
                            }
                        }
                        if proj.default_ws_id.is_none() {
                            update_project_default = true;
                        }
                    } else {
                        fs::create_dir_all(&paths.work)?;
                    }
                }
                SpawnSource::Dir { source_dir } => {
                    let src_canon = canonicalize_existing(source_dir)?;
                    if !src_canon.is_dir() {
                        return Err(WorkspaceError::UsageError(format!(
                            "source_dir is not a directory: {}",
                            source_dir.display()
                        )));
                    }
                    ensure_same_volume(&src_canon, home.root(), "dir spawn")?;
                    default_basename = path_basename(&src_canon);

                    if std::fs::symlink_metadata(src_canon.join(".git")).is_ok() {
                        let prepared = prepare_git_work(
                            self, &src_canon, None, &ws_id, &paths.work, req.include_local,
                        )?;
                        mode = "git".to_string();
                        origin_path = prepared.repo_root.to_string_lossy().into_owned();
                        origin_git_dir = Some(prepared.origin_git_dir);
                        base_commit = Some(prepared.base_commit);
                        current_branch = Some(prepared.current_branch);
                        git_base_key = prepared.git_base_key;
                        if req.include_local && !prepared.inherited_files.is_empty() {
                            inherited_changes = merge_inherited_changes(
                                &inherited_changes, ".", prepared.inherited_files,
                            );
                        }
                        workspace_repos.push(WorkspaceRepoRecord {
                            ws_id: ws_id.clone(),
                            rel_path: ".".to_string(),
                            origin_path: origin_path.clone(),
                            origin_git_dir: origin_git_dir.clone(),
                            base_commit: base_commit.clone().unwrap_or_default(),
                            base_ref: Some("HEAD".to_string()),
                            inherited_local: req.include_local,
                            env_id: None,
                            created_at: now_rfc3339(),
                            updated_at: now_rfc3339(),
                        });
                    } else {
                        check_git_layout(&src_canon)?;
                        let nested = discover_git_repos(&src_canon, Some(&src_canon));
                        clone_path(&src_canon, &paths.work)?;
                        check_git_layout(&paths.work)?;
                        origin_path = src_canon.to_string_lossy().into_owned();
                        for d in &nested {
                            let rel = d.rel_path.as_str();
                            let origin_sub = src_canon.join(rel);
                            validate_repo_origin(&origin_sub, home.root())?;
                            let dest = paths.work.join(rel);
                            let (commit_oid, base_ref) = if !req.include_local {
                                remove_tree_force(&dest)?;
                                populate_repo_at_path(
                                    self, &origin_sub, None, false, &ws_id, &dest,
                                )?
                            } else {
                                let head = resolve_commit(&dest, Some("HEAD"))?;
                                (head, Some("HEAD".to_string()))
                            };
                            let sub_env = mount_repo_auto_env(self, &dest)?;
                            if req.include_local {
                                let files = porcelain_files(&dest);
                                inherited_changes = merge_inherited_changes(
                                    &inherited_changes, rel, files,
                                );
                            }
                            let now = now_rfc3339();
                            workspace_repos.push(WorkspaceRepoRecord {
                                ws_id: ws_id.clone(),
                                rel_path: rel.to_string(),
                                origin_path: origin_sub.to_string_lossy().into_owned(),
                                origin_git_dir: git_dir_of(&origin_sub),
                                base_commit: commit_oid,
                                base_ref,
                                inherited_local: req.include_local,
                                env_id: sub_env,
                                created_at: now.clone(),
                                updated_at: now,
                            });
                        }
                    }
                }
                SpawnSource::Git { repo_path, rev } => {
                    let prepared = prepare_git_work(
                        self, repo_path, rev.as_deref(), &ws_id, &paths.work, req.include_local,
                    )?;
                    mode = "git".to_string();
                    origin_path = prepared.repo_root.to_string_lossy().into_owned();
                    default_basename = path_basename(&prepared.repo_root);
                    origin_git_dir = Some(prepared.origin_git_dir);
                    base_commit = Some(prepared.base_commit);
                    current_branch = Some(prepared.current_branch);
                    git_base_key = prepared.git_base_key;
                    if req.include_local && !prepared.inherited_files.is_empty() {
                        inherited_changes = merge_inherited_changes(
                            &inherited_changes, ".", prepared.inherited_files,
                        );
                    }
                    workspace_repos.push(WorkspaceRepoRecord {
                        ws_id: ws_id.clone(),
                        rel_path: ".".to_string(),
                        origin_path: origin_path.clone(),
                        origin_git_dir: origin_git_dir.clone(),
                        base_commit: base_commit.clone().unwrap_or_default(),
                        base_ref: rev.clone().or_else(|| Some("HEAD".to_string())),
                        inherited_local: req.include_local,
                        env_id: None,
                        created_at: now_rfc3339(),
                        updated_at: now_rfc3339(),
                    });
                }
                SpawnSource::GitUrl { url, rev } => {
                    if req.include_local {
                        return Err(WorkspaceError::UsageError(
                            "--include-local cannot be used with a remote Git URL".into(),
                        ));
                    }
                    let (mirror_path, commit_oid) =
                        ensure_remote_mirror(home, url, rev.as_deref())?;
                    let prepared = prepare_git_work(
                        self,
                        &mirror_path,
                        Some(&commit_oid),
                        &ws_id,
                        &paths.work,
                        false,
                    )?;
                    mode = "git".to_string();
                    origin_path = mirror_path.to_string_lossy().into_owned();
                    default_basename = Some(repo_name_from_git_url(url));
                    origin_git_dir = Some(prepared.origin_git_dir);
                    base_commit = Some(prepared.base_commit);
                    current_branch = Some(prepared.current_branch);
                    git_base_key = prepared.git_base_key;
                    workspace_repos.push(WorkspaceRepoRecord {
                        ws_id: ws_id.clone(),
                        rel_path: ".".to_string(),
                        origin_path: origin_path.clone(),
                        origin_git_dir: origin_git_dir.clone(),
                        base_commit: base_commit.clone().unwrap_or_default(),
                        base_ref: rev.clone().or_else(|| Some("HEAD".to_string())),
                        inherited_local: false,
                        env_id: None,
                        created_at: now_rfc3339(),
                        updated_at: now_rfc3339(),
                    });
                    self.populate_project_extra_repos(
                        req.project_id.as_deref(),
                        &ws_id,
                        &paths.work,
                        &mut workspace_repos,
                    )?;
                }
                SpawnSource::GitUrls { urls, rev } => {
                    if urls.is_empty() {
                        return Err(WorkspaceError::UsageError(
                            "--git-url requires at least one Git URL".into(),
                        ));
                    }
                    if req.include_local {
                        return Err(WorkspaceError::UsageError(
                            "--include-local cannot be used with a remote Git URL".into(),
                        ));
                    }
                    if urls.len() == 1 && !self.project_has_non_root_repos(project_id.as_deref())? {
                        let url = &urls[0];
                        let (mirror_path, commit_oid) =
                            ensure_remote_mirror(home, url, rev.as_deref())?;
                        let prepared = prepare_git_work(
                            self,
                            &mirror_path,
                            Some(&commit_oid),
                            &ws_id,
                            &paths.work,
                            false,
                        )?;
                        mode = "git".to_string();
                        origin_path = mirror_path.to_string_lossy().into_owned();
                        default_basename = Some(repo_name_from_git_url(url));
                        origin_git_dir = Some(prepared.origin_git_dir);
                        base_commit = Some(prepared.base_commit);
                        current_branch = Some(prepared.current_branch);
                        git_base_key = prepared.git_base_key;
                        workspace_repos.push(WorkspaceRepoRecord {
                            ws_id: ws_id.clone(),
                            rel_path: ".".to_string(),
                            origin_path: origin_path.clone(),
                            origin_git_dir: origin_git_dir.clone(),
                            base_commit: base_commit.clone().unwrap_or_default(),
                            base_ref: rev.clone().or_else(|| Some("HEAD".to_string())),
                            inherited_local: false,
                            env_id: None,
                            created_at: now_rfc3339(),
                            updated_at: now_rfc3339(),
                        });
                    } else {
                        fs::create_dir_all(&paths.work)?;
                        default_basename = if urls.len() == 1 {
                            Some(repo_name_from_git_url(&urls[0]))
                        } else {
                            Some("multi-repo".to_string())
                        };
                        self.populate_project_extra_repos(
                            req.project_id.as_deref(),
                            &ws_id,
                            &paths.work,
                            &mut workspace_repos,
                        )?;
                        for url in urls {
                            let (mirror_path, commit_oid) =
                                ensure_remote_mirror(home, url, rev.as_deref())?;
                            let base_name = repo_name_from_git_url(url);
                            let rel = self.dedup_multi_repo_rel(
                                &paths.work,
                                &workspace_repos,
                                &base_name,
                            );
                            let dest = paths.work.join(&rel);
                            let (bc, _) = populate_repo_at_path(
                                self,
                                &mirror_path,
                                Some(&commit_oid),
                                false,
                                &ws_id,
                                &dest,
                            )?;
                            let sub_env = mount_repo_auto_env(self, &dest)?;
                            let now = now_rfc3339();
                            workspace_repos.push(WorkspaceRepoRecord {
                                ws_id: ws_id.clone(),
                                rel_path: rel,
                                origin_path: mirror_path.to_string_lossy().into_owned(),
                                origin_git_dir: git_dir_of(&mirror_path),
                                base_commit: bc,
                                base_ref: rev.clone().or_else(|| Some("HEAD".to_string())),
                                inherited_local: false,
                                env_id: sub_env,
                                created_at: now.clone(),
                                updated_at: now,
                            });
                        }
                    }
                }
                SpawnSource::Snapshot { snap_id } => {
                    let snap = self.store.db().get_snapshot(snap_id)?.ok_or_else(|| {
                        WorkspaceError::NotFound(format!("snapshot `{snap_id}` not found"))
                    })?;
                    _source_lease = self.workspace_guard(&snap.ws_id, false)?;
                    let mut src_ws = self.get_workspace(&snap.ws_id)?;
                    let repos = self.store.db().restore_binding(&mut src_ws, snap_id)?;
                    inherited_local = src_ws.include_local;
                    inherited_changes = serde_json::from_str(&src_ws.inherited_changes_json)?;
                    mode = src_ws.mode.clone();
                    origin_path = src_ws.origin_path.clone();
                    origin_git_dir = src_ws.origin_git_dir.clone();
                    base_commit = src_ws.base_commit.clone();
                    current_branch = src_ws.current_branch.clone();
                    inherited_env_id = src_ws.env_id.clone();
                    snapshot_lineage = Some(snap_id.clone());
                    if !src_ws.name.trim().is_empty() {
                        inherited_name = Some(src_ws.name.clone());
                    }
                    if project_id.is_none() {
                        project_id = src_ws.project_id.clone();
                    }
                    self.check_asset_destination(snap_id, project_id.as_deref())?;

                    fs::create_dir_all(&paths.work)?;
                    self.materialize_snapshot_entries(snap_id, &paths.work, &paths.outputs)?;
                    if mode == "git" && paths.work.join(".git").exists() {
                        let branch = format!("aetherfs/{ws_id}");
                        switch_branch_ref_no_worktree(&paths.work, &branch)?;
                        current_branch = Some(branch);
                    }
                    for mut wr in repos {
                        wr.ws_id = ws_id.clone();
                        wr.created_at = now_rfc3339();
                        wr.updated_at = wr.created_at.clone();
                        workspace_repos.push(wr);
                    }
                }
            }

            let include_local = req.include_local || inherited_local
                || matches!(&req.source, SpawnSource::Snapshot { .. })
                    && workspace_repos.iter().any(|r| r.inherited_local);

            for dir in [&paths.outputs, &paths.tmp, &paths.meta, &paths.agent_home] {
                fs::create_dir_all(dir)?;
            }

            let name = req
                .name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| inherited_name.filter(|s| !s.trim().is_empty()))
                .or_else(|| default_basename.filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| ws_id.clone());

            // Distinguish a user's preexisting STATUS.md or AGENTS.md from
            // files about to be generated by the AFS scaffold.
            let ordinary_source = if (matches!(req.source,SpawnSource::Dir{..}) || (matches!(req.source,SpawnSource::Empty) && !origin_path.is_empty())) && mode!="git" {
                let generated = ["STATUS.md","AGENTS.md"].into_iter()
                    .filter(|name| paths.work.join(name).symlink_metadata()
                        .is_err_and(|e|e.kind()==std::io::ErrorKind::NotFound))
                    .map(str::to_owned).collect();
                Some((PathBuf::from(&origin_path),generated))
            }else{None};
            let scratch = if let Some(snap_id) = snapshot_lineage.as_deref() {
                self.restore_scratch(snap_id, &paths.work)?
            } else if mode != "git" && !req.no_scaffold {
                crate::scaffold::create_layout(&paths.work, &name)?
            } else {
                None
            };

            let env_id = if snapshot_lineage.is_some() && matches!(req.env, EnvMountSpec::Auto) {
                inherited_env_id
            } else {
                self.apply_env_mount(&paths.work, &req.env, inherited_env_id)?
            };
            for wr in &mut workspace_repos {
                if wr.rel_path == "." && wr.env_id.is_none() {
                    wr.env_id = env_id.clone();
                }
            }

            if update_project_default
                && let Some(pid) = project_id.as_deref()
                && let Some(mut proj) = self.store.db().get_project(pid)?
                && proj.default_ws_id.is_none()
            {
                proj.default_ws_id = Some(ws_id.clone());
                proj.updated_at = now_rfc3339();
                self.store.db().update_project(&proj)?;
            }

            let now = now_rfc3339();
            let labels_json = serde_json::to_string(&req.labels)?;
            let record = WorkspaceRecord {
                ws_id: ws_id.clone(),
                name,
                mode,
                state: "active".to_string(),
                origin_path,
                origin_git_dir,
                base_commit,
                current_branch,
                head_snapshot_id: None,
                env_id,
                labels_json,
                created_at: now.clone(),
                updated_at: now,
                ttl_days: req.ttl_days,
                project_id,
                include_local,
                inherited_changes_json: serde_json::to_string(&inherited_changes)?,
            };

            self.store.db().insert_workspace(&record)?;
            if let Some(identity) = scratch {
                self.store.db().set_scratch_identity(&ws_id, Some(&identity))?;
            }
            for wr in &workspace_repos {
                self.store.db().insert_workspace_repo(wr)?;
            }

            let baseline_ws = snapshot_lineage.as_deref()
                .map(|id| self.store.db().get_snapshot(id)).transpose()?.flatten();
            self.record_import(&ws_id, baseline_ws.as_ref().map(|s| s.ws_id.as_str()), ordinary_source)?;

            if let Some(src_snap_id) = snapshot_lineage {
                self.insert_snapshot_copy(
                    &ws_id,
                    &src_snap_id,
                    Some(src_snap_id.clone()),
                    Some("spawn baseline".to_string()),
                )?;
            }

            journal.phase = JournalPhase::Prepared;
            journals.write(&mut journal)?;
            fsync_dir(&home.workspaces_dir())?;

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
                git_base_key,
            })
        })();

        match build_result {
            Ok(res) => Ok(res),
            Err(err) => {
                let _ = remove_tree_force(&paths.root);
                let _ = self.store.db().delete_workspace(&ws_id);
                journal.phase = JournalPhase::RolledBack;
                let _ = journals.write(&mut journal);
                Err(err)
            }
        }
    }

    fn project_has_non_root_repos(&self, pid: Option<&str>) -> Result<bool, WorkspaceError> {
        let Some(pid) = pid else { return Ok(false) };
        let repos = self.store.db().list_project_repos(pid)?;
        Ok(repos.iter().any(|r| r.rel_path != "."))
    }

    fn dedup_multi_repo_rel(
        &self,
        work: &Path,
        existing: &[WorkspaceRepoRecord],
        base_name: &str,
    ) -> String {
        for idx in 1..=1024 {
            let name = if idx == 1 {
                base_name.to_string()
            } else {
                format!("{base_name}-{idx}")
            };
            let rel = format!("repos/{name}");
            let taken = existing.iter().any(|r| r.rel_path == rel)
                || fs::symlink_metadata(work.join(&rel)).is_ok();
            if !taken {
                return rel;
            }
        }
        format!("repos/{base_name}-{}", random_hex(4))
    }

    fn populate_project_extra_repos(
        &self,
        pid: Option<&str>,
        ws_id: &str,
        work: &Path,
        workspace_repos: &mut Vec<WorkspaceRepoRecord>,
    ) -> Result<(), WorkspaceError> {
        let Some(pid) = pid else { return Ok(()) };
        let project_repos = self.store.db().list_project_repos(pid)?;
        for pr in &project_repos {
            if pr.rel_path == "." || workspace_repos.iter().any(|r| r.rel_path == pr.rel_path) {
                continue;
            }
            let dest = work.join(&pr.rel_path);
            if fs::symlink_metadata(&dest).is_ok() {
                continue;
            }
            let origin_sub = validate_repo_origin(Path::new(&pr.origin_path), self.home().root())?;
            let rev_opt = if pr.default_ref.trim().is_empty() {
                None
            } else {
                Some(pr.default_ref.as_str())
            };
            let (commit_oid, base_ref) =
                populate_repo_at_path(self, &origin_sub, rev_opt, false, ws_id, &dest)?;
            let sub_env = mount_repo_auto_env(self, &dest)?;
            let now = now_rfc3339();
            workspace_repos.push(WorkspaceRepoRecord {
                ws_id: ws_id.to_string(),
                rel_path: pr.rel_path.clone(),
                origin_path: origin_sub.to_string_lossy().into_owned(),
                origin_git_dir: git_dir_of(&origin_sub),
                base_commit: commit_oid,
                base_ref,
                inherited_local: false,
                env_id: sub_env,
                created_at: now.clone(),
                updated_at: now,
            });
        }
        Ok(())
    }

    pub(crate) fn allocate_ws_id(&self) -> Result<String, WorkspaceError> {
        for _ in 0..32 {
            let candidate = format!("ws-{}", random_hex(4));
            if self.store.db().get_workspace(&candidate)?.is_none()
                && !self.home().workspaces_dir().join(&candidate).exists()
            {
                return Ok(candidate);
            }
        }
        Err(WorkspaceError::UsageError(
            "exhausted ws_id allocation attempts".into(),
        ))
    }

    pub(crate) fn ensure_git_base(
        &self,
        repo_root: &Path,
        commit_oid: &str,
        checkout_rev: bool,
    ) -> Result<(PathBuf, String), WorkspaceError> {
        let canonical_repo = canonicalize_existing(repo_root)?;
        let key_material = format!("{}\0{}", canonical_repo.display(), commit_oid);
        let base_key =
            blake3::hash(key_material.as_bytes()).to_hex().to_string()[..24].to_string();
        let base_dir = self.home().git_base_dir(&base_key);
        let base_repo = base_dir.join("repo");

        // Fast path without lock when base is already committed and complete on disk.
        if self.store.db().get_git_base(&base_key)?.is_some() && base_repo.is_dir() {
            self.store.db().touch_git_base(&base_key, &now_rfc3339())?;
            return Ok((base_repo, base_key));
        }

        ensure_same_volume(&canonical_repo, self.home().root(), "git base build")?;

        // Cross-process advisory lock via atomic mkdir (safe for concurrent `afs` processes).
        let locks_dir = self.home().git_bases_dir().join(".locks");
        fs::create_dir_all(&locks_dir)?;
        let lock_path = locks_dir.join(&base_key);
        let _lock_guard = acquire_dir_lock(&lock_path, std::time::Duration::from_secs(60))?;

        // Double-check under lock: another process may have just finished building this base.
        if self.store.db().get_git_base(&base_key)?.is_some() && base_repo.is_dir() {
            self.store.db().touch_git_base(&base_key, &now_rfc3339())?;
            return Ok((base_repo, base_key));
        }

        let staging_parent = self
            .home()
            .tmp_dir()
            .join(format!("git-base-stage-{base_key}-{}", random_hex(4)));
        fs::create_dir_all(&staging_parent)?;
        let staged_repo = staging_parent.join("repo");

        let res = (|| -> Result<GitBaseRecord, WorkspaceError> {
            clone_path(&canonical_repo, &staged_repo)?;
            crate::git_util::check_git_layout(&staged_repo)?;
            if checkout_rev {
                run_git(&staged_repo, &["checkout", "--force", commit_oid])?;
            }
            // Always strip untracked and ignored caches (node_modules/, target/, .venv/, etc.)
            // so cached bases contain only tracked files + .git/ and Auto env mount can attach.
            run_git(&staged_repo, &["clean", "-fdx"])?;
            let usage = measure_tree_usage(&staged_repo)?;
            let now = now_rfc3339();
            Ok(GitBaseRecord {
                base_key: base_key.clone(),
                origin_path: canonical_repo.to_string_lossy().into_owned(),
                commit_oid: commit_oid.to_string(),
                logical_bytes: usage.logical_bytes as i64,
                allocated_bytes: usage.allocated_bytes as i64,
                created_at: now.clone(),
                last_used_at: now,
            })
        })();

        let record = match res {
            Ok(r) => r,
            Err(e) => {
                let _ = remove_tree_force(&staging_parent);
                return Err(e);
            }
        };

        // Inside the exclusive lock, no other builder is racing on base_dir.
        if base_dir.exists() {
            remove_tree_force(&base_dir)?;
        }
        if let Some(parent) = base_dir.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&staging_parent, &base_dir)?;
        fsync_dir(&self.home().git_bases_dir())?;
        self.store.db().insert_git_base(&record)?;
        Ok((base_repo, base_key))
    }

    pub(crate) fn apply_env_mount(
        &self,
        work_dir: &Path,
        spec: &EnvMountSpec,
        inherited_env_id: Option<String>,
    ) -> Result<Option<String>, WorkspaceError> {
        match spec {
            EnvMountSpec::None => Ok(inherited_env_id),
            EnvMountSpec::EnvId(env_id) => {
                let rec = self.store.db().get_env_base(env_id)?.ok_or_else(|| {
                    WorkspaceError::NotFound(format!("env_base `{env_id}` not found"))
                })?;
                self.ensure_env_mount_dir(work_dir, &rec)?;
                Ok(Some(env_id.clone()))
            }
            EnvMountSpec::Auto => {
                if let Some(detected) = detect_lockfile(work_dir) {
                    let mount_rel = detected.mount_relpath.to_string_lossy().replace('\\', "/");
                    if work_dir.join(&mount_rel).exists() {
                        return Ok(inherited_env_id);
                    }
                    if let Some(rec) = self.store.find_env_base_for_dir(work_dir)? {
                        self.ensure_env_mount_dir(work_dir, &rec)?;
                        return Ok(Some(rec.env_id));
                    }
                }
                Ok(inherited_env_id)
            }
        }
    }

    pub(crate) fn ensure_env_mount_dir(
        &self,
        work_dir: &Path,
        rec: &EnvBaseRecord,
    ) -> Result<PathBuf, WorkspaceError> {
        let mount_dest = work_dir.join(&rec.mount_relpath);
        if fs::symlink_metadata(&mount_dest).is_ok() {
            remove_tree_force(&mount_dest)?;
        }
        let mounted = self.store.mount_env_base(&rec.env_id, work_dir)?;
        Ok(mounted)
    }
}

pub(crate) fn ensure_same_volume(a: &Path, b: &Path, context: &str) -> Result<(), WorkspaceError> {
    if !same_volume(a, b)? {
        return Err(WorkspaceError::PolicyRefusal {
            code: "CROSS_VOLUME",
            message: format!("{context}: {a} and {b} are on different volumes", a = a.display(), b = b.display()),
            recovery: "Place source and AetherFS home on the same APFS volume (or specify AETHERFS_HOME on that volume)".into(),
            next_command: None,
        });
    }
    Ok(())
}

struct DirLockGuard {
    path: PathBuf,
}

impl Drop for DirLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.path);
    }
}

fn acquire_dir_lock(
    lock_path: &Path,
    timeout: std::time::Duration,
) -> Result<DirLockGuard, WorkspaceError> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match fs::create_dir(lock_path) {
            Ok(()) => return Ok(DirLockGuard { path: lock_path.to_path_buf() }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Break stale locks left behind by a crashed process (older than 120s).
                let stale = fs::metadata(lock_path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|age| age > std::time::Duration::from_secs(120))
                    .unwrap_or(false);
                if stale {
                    let _ = fs::remove_dir(lock_path);
                    continue;
                }
                if std::time::Instant::now() >= deadline {
                    return Err(WorkspaceError::UsageError(format!(
                        "timed out waiting for git base lock {}",
                        lock_path.display()
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(WorkspaceError::Io(e)),
        }
    }
}
