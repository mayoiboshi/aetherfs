use std::fs;
use std::path::{Path, PathBuf};

use aetherfs_apfs::{atomic_write_file, clone_path};
use aetherfs_cas::WorkspaceRecord;

use crate::WorkspaceError;
use crate::WorkspaceManager;
use crate::git_util::{
    git_success, random_hex, run_git, run_git_commit, validate_component,
};
use crate::types::{ApplyMode, ApplyReport, ApplyRequest, DetectedGitRepo, RepoApplySummary};
use crate::git_util::{check_git_layout, discover_git_repos, git_command};

/// Stage changes on a private clone, including its Git index.
fn candidate(src: &Path, tmp: &Path, msg: Option<&str>) -> Result<PathBuf, WorkspaceError> {
    let path = tmp.join(random_hex(10));
    clone_path(src, &path)?;
    check_git_layout(&path)?;
    if let Some(message) = msg {
        run_git_commit(&path, message)?;
    }
    Ok(path)
}

impl WorkspaceManager {
    /// Mutable workspaces can only be previewed or exported as single-repo patches.
    pub fn apply(&self, req: ApplyRequest) -> Result<ApplyReport, WorkspaceError> {
        validate_component(&req.ws_id, "ws_id")?;
        let ws = self.get_workspace(&req.ws_id)?;
        let _lease = self.workspace_guard(&req.ws_id, false)?;
        if ws.state != "active" {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_DEHYDRATED",
                message: format!("cannot apply from workspace in `{}` state", ws.state),
                recovery: format!("Run `afs rehydrate --ws {}` first", ws.ws_id),
                next_command: Some(format!("afs rehydrate --ws {}", ws.ws_id)),
            });
        }

        if req.patch_out.is_some() {
            if ws.mode != "git" || req.target_dir.is_some() || req.mode == ApplyMode::Directory {
                return Err(WorkspaceError::PolicyRefusal {
                    code: "PATCH_UNSUPPORTED",
                    message: "Patch export requires one root Git repository and no directory target".into(),
                    recovery: "Use a single Git workspace, or freeze and review a multi-repository delivery".into(),
                    next_command: None,
                });
            }
            return self.apply_git(&ws, &req);
        }
        if !req.dry_run {
            return Err(WorkspaceError::PolicyRefusal {
                code: "DELIVERY_CONFIRM_REQUIRED",
                message: "Direct apply from mutable workspace is disabled; freeze an immutable delivery, preview a plan, and confirm the plan-id.".into(),
                recovery: "Run `afs delivery create --ws <id> --title \"...\"`, then `afs apply --delivery <delivery_id> --dry-run`, then `afs apply --delivery <delivery_id> --confirm <plan_id>`.".into(),
                next_command: Some(format!(
                    "afs delivery create --ws {} --title \"delivery\"",
                    req.ws_id
                )),
            });
        }

        let is_git_apply = match req.mode {
            ApplyMode::Git => true,
            ApplyMode::Directory => false,
            ApplyMode::Auto => ws.mode == "git" && req.target_dir.is_none(),
        };

        if req.target_dir.is_none()
            && ws.mode == "generic"
            && !matches!(req.mode, ApplyMode::Directory)
        {
            let paths = self.workspace_paths(&ws.ws_id)?;
            if paths.work.is_dir() {
                let origin = Path::new(&ws.origin_path);
                let repos = discover_git_repos(&paths.work, Some(origin));
                let bound = self.store.db().list_workspace_repos(&ws.ws_id)?;
                let mut repos = repos;
                for r in &mut repos {
                    if !r.has_origin_counterpart
                        && let Some(b) = bound.iter().find(|b| b.rel_path == r.rel_path)
                        && Path::new(&b.origin_path).join(".git").exists()
                    {
                        r.has_origin_counterpart = true;
                    }
                }
                if repos.iter().any(|r| r.has_origin_counterpart)
                    && (!ws.origin_path.is_empty() || bound.iter().any(|b| b.rel_path != "."))
                {
                    return self.apply_multirepo_git(&ws, &req, origin, &bound, &repos);
                }
            }
        }

        if is_git_apply {
            self.apply_git(&ws, &req)
        } else {
            self.apply_directory(&ws, &req)
        }
    }

    fn apply_git(
        &self,
        ws: &WorkspaceRecord,
        req: &ApplyRequest,
    ) -> Result<ApplyReport, WorkspaceError> {
        let paths = self.workspace_paths(&ws.ws_id)?;
        let work = paths.work;
        if !work.is_dir() {
            return Err(WorkspaceError::NotFound(format!(
                "work directory missing: {}",
                work.display()
            )));
        }
        let origin = PathBuf::from(&ws.origin_path);
        if !origin.is_dir() {
            return Err(WorkspaceError::NotFound(format!(
                "origin repository path does not exist: {}",
                origin.display()
            )));
        }

        let branch = req
            .branch
            .clone()
            .unwrap_or_else(|| format!("aetherfs/{}", ws.ws_id));
        validate_branch_name(&branch)?;

        let tmp = tempfile::Builder::new().prefix("candidate-").tempdir_in(self.home().tmp_dir())?;
        if let Some(patch_out) = req.patch_out.as_deref() {
            let base = ws.base_commit.as_deref().unwrap_or("HEAD");
            let work = candidate(&work, tmp.path(), None)?;
            run_git(&work, &["add", "-A", "-N"])?;
            if !req.dry_run {
                // run_git trims newlines and decodes text, both would corrupt a binary patch.
                let patch = git_command(&work).args(["diff", "--binary", "--no-ext-diff", base])
                    .output()?;
                if !patch.status.success() {
                    return Err(WorkspaceError::GitFailed(String::from_utf8_lossy(&patch.stderr).into_owned()));
                }
                if let Some(parent) = patch_out.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(parent)?;
                }
                atomic_write_file(patch_out, &patch.stdout)?;
            }
            let files = crate::git_util::git_paths(&work, &["diff", "--name-only", "-z", base])?;
            let commit_oid = run_git(&work, &["rev-parse", "HEAD"])?;
            return Ok(ApplyReport {
                ws_id: ws.ws_id.clone(),
                mode: "git".to_string(),
                dry_run: req.dry_run,
                applied: !req.dry_run,
                branch: Some(branch),
                commit_oid: Some(commit_oid),
                ahead_commits: 0,
                changed_files: files.len(),
                files,
                conflicts: Vec::new(),
                patch_path: Some(patch_out.to_path_buf()),
                event_id: None,
                summary: format!("{} {}", if req.dry_run { "Would export patch to" } else { "Wrote patch to" }, patch_out.display()),
                repo_results: Vec::new(),
            });
        }

        let target_ref = format!("refs/heads/{branch}");
        let branch_exists = git_success(&origin, &["show-ref", "--verify", "--quiet", &target_ref]);
        let status = run_git(&work, &["status", "--porcelain"])?;
        let is_dirty = !status.trim().is_empty();

        if is_dirty && req.commit_message.is_none() && !req.allow_dirty {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKTREE_DIRTY",
                message: format!("workspace {} has uncommitted changes in work/", ws.ws_id),
                recovery: "Commit changes inside work/ or pass commit_message to commit automatically, or set allow_dirty=true".into(),
                next_command: Some(format!(
                    "git -C {} add -A && git -C {} commit -m \"checkpoint\"",
                    work.display(),
                    work.display()
                )),
            });
        }

        let work = if is_dirty && req.commit_message.is_some() {
            candidate(&work, tmp.path(), req.commit_message.as_deref())?
        } else {
            work
        };
        let commit_oid = run_git(&work, &["rev-parse", "HEAD"])?.trim().to_string();

        let (ahead_commits, files) = if let Some(base) = ws.base_commit.as_deref() {
            let range = format!("{base}..HEAD");
            let count_str = run_git(&work, &["rev-list", "--count", &range])?;
            let count = count_str.trim().parse::<usize>().unwrap_or(0);
            (count, crate::delivery::changed_files_between(&work, base, "HEAD")?)
        } else {
            (1, crate::git_util::git_paths(&work, &["ls-files", "-z"])?)
        };

        let mut conflicts = Vec::new();
        if branch_exists {
            conflicts.push(format!(
                "branch {branch} already exists in origin (force required)"
            ));
        }
        Ok(ApplyReport {
            ws_id: ws.ws_id.clone(),
            mode: "git".to_string(),
            dry_run: true,
            applied: false,
            branch: Some(branch.clone()),
            commit_oid: Some(commit_oid),
            ahead_commits,
            changed_files: files.len(),
            files,
            conflicts,
            patch_path: None,
            event_id: None,
            summary: format!(
                "Dry-run: would fetch HEAD to refs/heads/{branch} in origin (origin worktree untouched)"
            ),
            repo_results: Vec::new(),
        })
    }
}

impl WorkspaceManager {
    fn apply_directory(
        &self,
        ws: &WorkspaceRecord,
        req: &ApplyRequest,
    ) -> Result<ApplyReport, WorkspaceError> {
        let target_dir = req.target_dir.clone().ok_or_else(|| {
            WorkspaceError::UsageError("target_dir is required for directory apply".into())
        })?;
        let mut collected = Vec::new();
        for artifact in self.store.db().list_artifacts(Some(&ws.ws_id))? {
            let rel = artifact.rel_path;
            let hash = artifact.blob_hash.ok_or_else(|| WorkspaceError::NotFound(rel.clone()))?;
            if self.published_file(&ws.ws_id, &rel)?.as_deref() != Some(self.store.blob_path(&hash).as_path()) {
                return Err(WorkspaceError::NotFound(rel));
            }
            collected.push((rel, hash));
        }
        collected.sort();

        if collected.is_empty() {
            return Err(WorkspaceError::PolicyRefusal {
                code: "NO_OUTPUTS",
                message: format!("workspace {} has no published files", ws.ws_id),
                recovery: "Publish the deliverables before applying".into(),
                next_command: Some(format!("afs publish --ws {} <file>", ws.ws_id)),
            });
        }

        let mut conflicts: Vec<String> = Vec::new();
        let mut files: Vec<String> = Vec::new();
        for (rel, _) in &collected {
            let dst = crate::git_util::safe_join_rel(&target_dir, rel)?;
            if dst.parent().into_iter().flat_map(Path::ancestors)
                .take_while(|p| p.starts_with(&target_dir))
                .any(|p| p.is_symlink() || (p.exists() && !p.is_dir()))
                || (dst.symlink_metadata().is_ok() && !dst.symlink_metadata()?.is_file())
            {
                return Err(WorkspaceError::PolicyRefusal {
                    code: "APPLY_CONFLICT",
                    message: format!("Refusing a non-file destination or linked parent: {}", dst.display()),
                    recovery: "Select an empty destination directory".into(),
                    next_command: None,
                });
            }
            if fs::symlink_metadata(&dst).is_ok() {
                conflicts.push(rel.clone());
            }
            files.push(rel.clone());
        }

        Ok(ApplyReport {
            ws_id: ws.ws_id.clone(),
            mode: "directory".to_string(),
            dry_run: true,
            applied: false,
            branch: None,
            commit_oid: None,
            ahead_commits: 0,
            changed_files: files.len(),
            files,
            conflicts,
            patch_path: None,
            event_id: None,
            summary: format!(
                "Dry-run: would deliver {} file(s) to {}",
                collected.len(),
                target_dir.display()
            ),
            repo_results: Vec::new(),
        })
    }
}

fn validate_branch_name(branch: &str) -> Result<(), WorkspaceError> {
    if branch.is_empty()
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.contains("..")
        || branch.contains(' ')
        || branch.contains('~')
        || branch.contains('^')
        || branch.contains(':')
    {
        return Err(WorkspaceError::UsageError(format!(
            "invalid git branch name `{branch}`"
        )));
    }
    Ok(())
}

impl WorkspaceManager {
    fn apply_multirepo_git(
        &self,
        ws: &WorkspaceRecord,
        req: &ApplyRequest,
        origin: &Path,
        bound: &[aetherfs_cas::WorkspaceRepoRecord],
        repos: &[DetectedGitRepo],
    ) -> Result<ApplyReport, WorkspaceError> {
        let paths = self.workspace_paths(&ws.ws_id)?;
        let branch = req
            .branch
            .clone()
            .unwrap_or_else(|| format!("aetherfs/{}", ws.ws_id));
        validate_branch_name(&branch)?;
        let target_ref = format!("refs/heads/{branch}");

        let candidates: Vec<&DetectedGitRepo> =
            repos.iter().filter(|r| r.has_origin_counterpart).collect();

        let mut dirty_names = Vec::new();
        for r in &candidates {
            let work_sub = if r.rel_path == "." {
                paths.work.clone()
            } else {
                paths.work.join(&r.rel_path)
            };
            let status = run_git(&work_sub, &["status", "--porcelain"])?;
            if !status.trim().is_empty() {
                dirty_names.push(r.rel_path.clone());
            }
        }

        if !dirty_names.is_empty()
            && req.commit_message.is_none()
            && !req.allow_dirty
            && !req.dry_run
        {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKTREE_DIRTY",
                message: format!(
                    "sub-repositories have uncommitted changes: {}",
                    dirty_names.join(", ")
                ),
                recovery: "Pass --commit-message <msg> to commit inside sub-repos, commit manually, or use --allow-dirty".into(),
                next_command: Some(format!(
                    "afs apply --ws {} --commit-message \"multi-repo update\"",
                    ws.ws_id
                )),
            });
        }

        let stage = tempfile::Builder::new().prefix("batch-").tempdir_in(self.home().tmp_dir())?;
        let mut summaries: Vec<RepoApplySummary> = Vec::new();
        let mut conflicts: Vec<String> = Vec::new();

        for r in &candidates {
            let work_sub = if r.rel_path == "." {
                paths.work.clone()
            } else {
                paths.work.join(&r.rel_path)
            };
            let origin_sub = if r.rel_path == "." {
                bound
                    .iter()
                    .find(|b| b.rel_path == ".")
                    .map(|b| PathBuf::from(&b.origin_path))
                    .unwrap_or_else(|| origin.to_path_buf())
            } else {
                bound
                    .iter()
                    .find(|b| b.rel_path == r.rel_path)
                    .map(|b| PathBuf::from(&b.origin_path))
                    .unwrap_or_else(|| origin.join(&r.rel_path))
            };

            let is_dirty = !run_git(&work_sub, &["status", "--porcelain"])?
                .trim()
                .is_empty();
            let work_sub = if is_dirty && req.commit_message.is_some() {
                candidate(&work_sub, stage.path(), req.commit_message.as_deref())?
            } else {
                work_sub
            };
            let dirty_after = !run_git(&work_sub, &["status", "--porcelain"])?.trim().is_empty();

            let origin_head = run_git(&origin_sub, &["rev-parse", "HEAD"])?
                .trim()
                .to_string();
            let range = format!("{origin_head}..HEAD");
            let commits_ahead: usize = run_git(&work_sub, &["rev-list", "--count", &range])?
                .trim()
                .parse()
                .unwrap_or(0);
            let branch_exists =
                git_success(&origin_sub, &["show-ref", "--verify", "--quiet", &target_ref]);

            if commits_ahead == 0 {
                summaries.push(RepoApplySummary {
                    rel_path: r.rel_path.clone(),
                    target_branch: branch.clone(),
                    commits_ahead: 0,
                    dirty: dirty_after,
                    branch_exists,
                    applied: false,
                    skipped_reason: Some("no new commits".to_string()),
                });
                continue;
            }

            if branch_exists && !req.force {
                conflicts.push(format!("{}: branch {} exists", r.rel_path, branch));
            }
            summaries.push(RepoApplySummary {
                rel_path: r.rel_path.clone(),
                target_branch: branch.clone(),
                commits_ahead,
                dirty: dirty_after,
                branch_exists,
                applied: false,
                skipped_reason: (branch_exists && !req.force).then(|| "branch exists (force required)".into()),
            });
        }

        let ahead_total: usize = summaries.iter().map(|s| s.commits_ahead).sum();
        let active_repos: Vec<String> = summaries
            .iter()
            .filter(|s| s.skipped_reason.is_none())
            .map(|s| s.rel_path.clone())
            .collect();
        let summary_text = format!(
            "Multi-repo dry-run: {} sub-repo(s) with new commits, {} skipped (total {} commits ahead)",
            active_repos.len(), summaries.len() - active_repos.len(), ahead_total
        );
        Ok(ApplyReport {
            ws_id: ws.ws_id.clone(),
            mode: "git".to_string(),
            dry_run: true,
            applied: false,
            branch: Some(branch),
            commit_oid: None,
            ahead_commits: ahead_total,
            changed_files: active_repos.len(),
            files: active_repos,
            conflicts,
            patch_path: None,
            event_id: None,
            summary: summary_text,
            repo_results: summaries,
        })
    }
}
