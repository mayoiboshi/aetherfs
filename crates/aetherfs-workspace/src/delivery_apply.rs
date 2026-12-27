mod status;
pub use status::GitDestination;

use std::fs;
use std::path::{Path, PathBuf};

use aetherfs_apfs::fsync_dir;
use aetherfs_cas::{
    ApplyPlanRecord, DeliveryFileIdentity, JournalEntry, JournalOp, JournalPhase, compensate_delivery,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::delivery::validate_branch_name;
use crate::git_util::{
    git_command, git_success, now_rfc3339, random_hex, run_git, safe_join_rel, validate_component,
};
use crate::types::RepoApplySummary;
use crate::{DeliveryDetail, WorkspaceError, WorkspaceManager};


#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryApplyDryRunRequest {
    pub delivery_id: String,
    pub branch: Option<String>,
    pub target_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryApplyPlanReport {
    pub delivery_id: String,
    pub ws_id: String,
    pub mode: String,
    pub dry_run: bool,
    #[serde(default)]
    pub artifact_review: Vec<crate::ArtifactReview>,
    pub plan_id: Option<String>,
    pub confirmable: bool,
    pub branch: Option<String>,
    pub target_branch: Option<String>,
    pub target_dir: Option<PathBuf>,
    pub ahead_commits: usize,
    pub commits_ahead: usize,
    pub changed_files: usize,
    pub files: Vec<String>,
    pub conflicts: Vec<String>,
    pub repo_results: Vec<RepoApplySummary>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryApplyResult {
    pub delivery_id: String,
    pub plan_id: String,
    pub ws_id: String,
    pub mode: String,
    pub applied: bool,
    pub already_applied: bool,
    pub branch: Option<String>,
    pub target_branch: Option<String>,
    pub target_dir: Option<PathBuf>,
    pub commit_oid: Option<String>,
    pub ahead_commits: usize,
    pub changed_files: usize,
    pub files: Vec<String>,
    pub conflicts: Vec<String>,
    pub repo_results: Vec<RepoApplySummary>,
    pub event_id: Option<String>,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct TargetAnchor {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl TargetAnchor {
    fn resolve(target: &Path) -> Result<Self, WorkspaceError> {
        use std::os::unix::fs::MetadataExt;
        let mut current = target;
        while !current.try_exists()? {
            current = current.parent().ok_or_else(|| WorkspaceError::UsageError(
                format!("No destination parent for {}", target.display()),
            ))?;
        }
        let info = current.symlink_metadata()?;
        if !info.is_dir() {
            return Err(WorkspaceError::UsageError(format!("Expected a real directory at {}", current.display())));
        }
        Ok(Self { path: current.canonicalize()?, device: info.dev(), inode: info.ino() })
    }

    fn matches(saved: &Option<Self>, path: &Path) -> bool {
        saved.as_ref().is_some_and(|expected| Self::resolve(path).as_ref().ok() == Some(expected))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlanGitRepoItem {
    rel_path: String,
    #[serde(default)]
    git_anchor: Option<TargetAnchor>,
    origin_path: String,
    target_ref: String,
    expected_old_oid: String,
    candidate_commit: String,
    candidate_bundle_path: String,
    #[serde(default)]
    bundle_hash: String,
    commits_ahead: i64,
    changed_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PlanDirectoryFileItem {
    rel_path: String,
    blob_hash: String,
    version_id: String,
    size_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FrozenPlanBody {
    mode: String,
    #[serde(default)]
    directory_anchor: Option<TargetAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_dir: Option<String>,
    #[serde(default)]
    repos: Vec<PlanGitRepoItem>,
    #[serde(default)]
    files: Vec<PlanDirectoryFileItem>,
}

fn policy_err(
    code: &'static str,
    message: impl Into<String>,
    recovery: impl Into<String>,
    next_command: Option<String>,
) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code,
        message: message.into(),
        recovery: recovery.into(),
        next_command,
    }
}

fn is_git_repo(path: &Path) -> bool {
    path.is_dir()
        && git_command(path)
            .args(["rev-parse", "--git-dir"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
}

fn ref_exists(repo: &Path, target_ref: &str) -> bool {
    git_success(repo, &["show-ref", "--verify", "--quiet", target_ref])
}

fn bundle_head_oid(bundle_path: &Path) -> Option<String> {
    let dir = bundle_path.parent().unwrap_or_else(|| Path::new("."));
    let out = git_command(dir)
        .args(["bundle", "list-heads"])
        .arg(bundle_path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let mut it = line.split_whitespace();
        if let (Some(oid), Some(name)) = (it.next(), it.next()) {
            if name == "HEAD" {
                return Some(oid.to_string());
            }
        }
    }
    None
}

/// Resolve the existing parent now. Never reinterpret a relative path during confirm/repair.
fn absolute_destination(raw: &Path) -> Result<PathBuf, WorkspaceError> {
    if raw.as_os_str().is_empty() || raw.is_symlink() {
        return Err(policy_err("APPLY_CONFLICT", "Invalid or linked destination", "Choose a real directory", None));
    }
    let mut existing = std::path::absolute(raw)?;
    let mut missing = Vec::new();
    while !existing.try_exists()? {
        let name = existing.file_name().ok_or_else(|| WorkspaceError::UsageError(
            "Choose a destination without unresolved parent components".into(),
        ))?;
        missing.push(name.to_owned());
        existing.pop();
    }
    let mut resolved = existing.canonicalize()?;
    for part in missing.into_iter().rev() {
        resolved.push(part);
    }
    if resolved.to_str().is_none() {
        return Err(WorkspaceError::UsageError("Destination must be UTF-8".into()));
    }
    Ok(resolved)
}

fn check_directory_targets(target_dir: &Path, files: &[PlanDirectoryFileItem]) -> Vec<String> {
    let mut conflicts = Vec::new();
    for f in files {
        let dst = match safe_join_rel(target_dir, &f.rel_path) {
            Ok(p) => p,
            Err(_) => {
                conflicts.push(format!("unsafe path {}", f.rel_path));
                continue;
            }
        };
        let bad_parent = dst
            .parent()
            .into_iter()
            .flat_map(Path::ancestors)
            .take_while(|p| p.starts_with(target_dir))
            .any(|p| {
                p.symlink_metadata()
                    .map(|m| m.file_type().is_symlink() || !m.is_dir())
                    .unwrap_or(false)
            });
        if bad_parent {
            conflicts.push(format!("{} (symlink/non-directory parent)", f.rel_path));
        } else if fs::symlink_metadata(&dst).is_ok() {
            conflicts.push(f.rel_path.clone());
        }
    }
    conflicts
}

impl WorkspaceManager {
    /// Previews and freezes an immutable apply plan for a delivery without mutating any origin repo or target file.
    pub fn apply_delivery_dry_run(
        &self,
        req: DeliveryApplyDryRunRequest,
    ) -> Result<DeliveryApplyPlanReport, WorkspaceError> {
        validate_component(&req.delivery_id, "delivery_id")?;
        let record = self.delivery_record(&req.delivery_id)?;
        let _lease = self.workspace_guard(&record.ws_id, false)?;
        // Re-read under the lease. Revocation may have won the race.
        let detail = self.delivery_show(&req.delivery_id)?;
        self.require_active_delivery(&detail.delivery)?;

        if let Some(target_dir) = req.target_dir {
            self.preview_directory_delivery(&detail, absolute_destination(&target_dir)?)
        } else {
            self.preview_git_delivery(&detail, req.branch)
        }
    }

    fn preview_git_delivery(
        &self,
        detail: &DeliveryDetail,
        branch_override: Option<String>,
    ) -> Result<DeliveryApplyPlanReport, WorkspaceError> {
        let mut branch_to_use: Option<String> = branch_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let active: Vec<_> = detail.repos.iter()
            .filter(|r| r.candidate_commit != r.base_commit)
            .collect();

        let mut repo_items = Vec::new();
        let mut repo_results = Vec::new();
        let mut conflicts = Vec::new();
        if active.is_empty() {
            conflicts.push("No Git changes to apply. Choose an artifact target for a file delivery.".into());
        }
        let mut all_files = Vec::new();
        let mut total_ahead = 0usize;

        for r in &active {
            let branch = branch_to_use
                .clone()
                .unwrap_or_else(|| r.target_branch.clone());
            validate_branch_name(&branch)?;
            if branch_to_use.is_none() {
                branch_to_use = Some(branch.clone());
            }
            let target_ref = format!("refs/heads/{branch}");
            let origin = PathBuf::from(&r.origin_path);
            let mut branch_exists = false;
            let mut skipped_reason: Option<String> = None;

            if r.origin_path.is_empty() {
                skipped_reason = Some("unbound repository".into());
                conflicts.push(format!("{}: unbound repository; bind an origin and refreeze", r.rel_path));
            } else if !is_git_repo(&origin) {
                skipped_reason = Some(format!("origin repository missing or invalid: {}", r.origin_path));
                conflicts.push(format!("{}: origin not a git repository ({})", r.rel_path, r.origin_path));
            } else {
                branch_exists = ref_exists(&origin, &target_ref);
                if branch_exists {
                    skipped_reason = Some(format!("branch {} already exists", branch));
                    conflicts.push(format!("{}: branch {} already exists", r.rel_path, branch));
                }
            }

            if r.candidate_bundle_path.is_empty() ||
                !Path::new(&r.candidate_bundle_path).symlink_metadata().is_ok_and(|m| m.is_file()) {
                skipped_reason = Some("frozen candidate bundle missing".to_string());
                conflicts.push(format!("{}: candidate bundle missing", r.rel_path));
            } else if let Some(head_oid) = bundle_head_oid(Path::new(&r.candidate_bundle_path)) {
                if head_oid != r.candidate_commit {
                    skipped_reason = Some("bundle HEAD does not match frozen candidate_commit".to_string());
                    conflicts.push(format!(
                        "{}: bundle HEAD {} != candidate {}",
                        r.rel_path, head_oid, r.candidate_commit
                    ));
                }
            } else {
                skipped_reason = Some("invalid candidate bundle".into());
                conflicts.push(format!("{}: cannot verify bundle HEAD", r.rel_path));
            }

            let changed: Vec<String> =
                serde_json::from_str(&r.changed_files_json)?;
            total_ahead += r.commits_ahead.max(0) as usize;
            for f in &changed {
                let full = if r.rel_path == "." {
                    f.clone()
                } else {
                    format!("{}/{}", r.rel_path, f)
                };
                if !all_files.contains(&full) {
                    all_files.push(full);
                }
            }

            if skipped_reason.is_none() {
                repo_items.push(PlanGitRepoItem {
                    git_anchor: Some(TargetAnchor::resolve(&origin.join(".git"))?),
                    rel_path: r.rel_path.clone(),
                    origin_path: r.origin_path.clone(),
                    target_ref,
                    expected_old_oid: "0".repeat(r.candidate_commit.len()),
                    candidate_commit: r.candidate_commit.clone(),
                    candidate_bundle_path: r.candidate_bundle_path.clone(),
                    bundle_hash: aetherfs_cas::hash_file(Path::new(&r.candidate_bundle_path))?,
                    commits_ahead: r.commits_ahead,
                    changed_files: changed,
                });
            }
            repo_results.push(RepoApplySummary {
                rel_path: r.rel_path.clone(),
                target_branch: branch,
                commits_ahead: r.commits_ahead.max(0) as usize,
                dirty: r.had_uncommitted,
                branch_exists,
                applied: false,
                skipped_reason,
            });
        }

        all_files.sort();
        repo_results.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let confirmable = conflicts.is_empty();
        let repo_count = repo_items.len();
        let summary = if confirmable {
            format!(
                "Delivery {} preview: {} repo(s) to create review branch(es) ({}), {} commit(s) ahead; origin worktrees untouched",
                detail.delivery.delivery_id,
                repo_count,
                branch_to_use.as_deref().unwrap_or("-"),
                total_ahead
            )
        } else {
            format!(
                "Delivery {} preview blocked by {} conflict(s): {}",
                detail.delivery.delivery_id,
                conflicts.len(),
                conflicts.join("; ")
            )
        };

        let now = now_rfc3339();
        let plan_id = if confirmable {
            let id = self.allocate_plan_id()?;
            let body = FrozenPlanBody {
                mode: "git".to_string(),
                directory_anchor: None,
                target_branch: branch_to_use.clone(),
                target_dir: None,
                repos: repo_items,
                files: Vec::new(),
            };
            self.store.db().insert_apply_plan(&ApplyPlanRecord {
                plan_id: id.clone(),
                delivery_id: detail.delivery.delivery_id.clone(),
                ws_id: detail.delivery.ws_id.clone(),
                mode: "git".to_string(),
                target_branch: branch_to_use.clone(),
                target_dir: None,
                plan_json: serde_json::to_string(&body)?,
                status: "planned".to_string(),
                idempotency_key: None,
                created_at: now.clone(),
                updated_at: now,
            })?;
            Some(id)
        } else {
            None
        };

        Ok(DeliveryApplyPlanReport {
            artifact_review: detail.artifact_review.clone(),
            delivery_id: detail.delivery.delivery_id.clone(),
            ws_id: detail.delivery.ws_id.clone(),
            mode: "git".to_string(),
            dry_run: true,
            plan_id,
            confirmable,
            branch: branch_to_use.clone(),
            target_branch: branch_to_use,
            target_dir: None,
            ahead_commits: total_ahead,
            commits_ahead: total_ahead,
            changed_files: all_files.len(),
            files: all_files,
            conflicts,
            repo_results,
            summary,
        })
    }

    fn preview_directory_delivery(
        &self,
        detail: &DeliveryDetail,
        target_dir: PathBuf,
    ) -> Result<DeliveryApplyPlanReport, WorkspaceError> {
        if detail.artifacts.is_empty() {
            return Err(policy_err(
                "NO_OUTPUTS",
                format!("delivery {} has no frozen published artifacts", detail.delivery.delivery_id),
                "Publish deliverables before creating a delivery, or apply Git changes",
                Some(format!("afs publish --ws {} <file>", detail.delivery.ws_id)),
            ));
        }

        let mut files = Vec::new();
        let mut rels = Vec::new();
        for art in &detail.artifacts {
            self.verify_published_blob(&art.blob_hash)?;
            files.push(PlanDirectoryFileItem {
                rel_path: art.rel_path.clone(),
                blob_hash: art.blob_hash.clone(),
                version_id: art.version_id.clone(),
                size_bytes: art.size_bytes,
            });
            rels.push(art.rel_path.clone());
        }
        files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        rels.sort();

        if target_dir.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            return Err(policy_err(
                "APPLY_CONFLICT",
                format!("target_dir is a symlink: {}", target_dir.display()),
                "Choose a real directory path",
                None,
            ));
        }
        let conflicts = check_directory_targets(&target_dir, &files);
        let confirmable = conflicts.is_empty();
        let now = now_rfc3339();
        let plan_id = if confirmable {
            let id = self.allocate_plan_id()?;
            let body = FrozenPlanBody {
                mode: "directory".to_string(),
                directory_anchor: Some(TargetAnchor::resolve(&target_dir)?),
                target_branch: None,
                target_dir: Some(target_dir.to_string_lossy().into_owned()),
                repos: Vec::new(),
                files,
            };
            self.store.db().insert_apply_plan(&ApplyPlanRecord {
                plan_id: id.clone(),
                delivery_id: detail.delivery.delivery_id.clone(),
                ws_id: detail.delivery.ws_id.clone(),
                mode: "directory".to_string(),
                target_branch: None,
                target_dir: Some(target_dir.to_string_lossy().into_owned()),
                plan_json: serde_json::to_string(&body)?,
                status: "planned".to_string(),
                idempotency_key: None,
                created_at: now.clone(),
                updated_at: now,
            })?;
            Some(id)
        } else {
            None
        };

        let summary = if confirmable {
            format!(
                "Delivery {} directory preview: {} frozen artifact(s) would be created in {} (none overwritten)",
                detail.delivery.delivery_id,
                rels.len(),
                target_dir.display()
            )
        } else {
            format!(
                "Delivery {} directory preview blocked by {} existing file conflict(s): {}",
                detail.delivery.delivery_id,
                conflicts.len(),
                conflicts.join(", ")
            )
        };

        Ok(DeliveryApplyPlanReport {
            artifact_review: detail.artifact_review.clone(),
            delivery_id: detail.delivery.delivery_id.clone(),
            ws_id: detail.delivery.ws_id.clone(),
            mode: "directory".to_string(),
            dry_run: true,
            plan_id,
            confirmable,
            branch: None,
            target_branch: None,
            target_dir: Some(target_dir),
            ahead_commits: 0,
            commits_ahead: 0,
            changed_files: rels.len(),
            files: rels,
            conflicts,
            repo_results: Vec::new(),
            summary,
        })
    }

    fn allocate_plan_id(&self) -> Result<String, WorkspaceError> {
        for _ in 0..32 {
            let id = format!("plan-{}", random_hex(4));
            if self.store.db().get_apply_plan(&id)?.is_none() {
                return Ok(id);
            }
        }
        Err(WorkspaceError::UsageError("exhausted plan_id attempts".into()))
    }

    fn lock_apply_targets(
        &self,
        plan: &ApplyPlanRecord,
    ) -> Result<Vec<aetherfs_apfs::OperationLock>, WorkspaceError> {
        let body: FrozenPlanBody = serde_json::from_str(&plan.plan_json)?;
        let mut keys = std::collections::BTreeMap::new();
        keys.insert(format!("plan:{}", plan.plan_id), true);
        for repo in body.repos {
            // Serialize imports into the same object database, even if refs differ.
            let key = match repo.git_anchor {
                Some(anchor) => format!("git:{}:{}", anchor.device, anchor.inode),
                None => format!("git:{}", repo.origin_path),
            };
            keys.insert(key, true);
        }
        if let Some(target) = &plan.target_dir {
            // Disjoint subtrees may proceed together, overlapping roots cannot.
            for (depth, path) in Path::new(target).ancestors().enumerate() {
                keys.insert(format!("dir:{}", path.display()).to_lowercase(), depth == 0);
            }
        }
        let dir = self.home().root().join("apply-locks");
        fs::create_dir_all(&dir)?;
        keys.into_iter().map(|(key, exclusive)| {
            let path = dir.join(blake3::hash(key.as_bytes()).to_hex().as_str());
            aetherfs_apfs::try_operation_lock(&path, exclusive).map_err(|err| {
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    policy_err("APPLY_BUSY", "Another confirmation is using this plan or destination",
                        "Wait for the other confirmation to finish, then retry the reviewed plan", None)
                } else { WorkspaceError::Io(err) }
            })
        }).collect()
    }

    /// Confirms and executes a previously frozen apply plan exactly once with conditional refs and compensation.
    pub fn apply_delivery_confirm(
        &self,
        delivery_id: &str,
        plan_id: &str,
    ) -> Result<DeliveryApplyResult, WorkspaceError> {
        validate_component(delivery_id, "delivery_id")?;
        validate_component(plan_id, "plan_id")?;
        let mut plan = self
            .store
            .db()
            .get_apply_plan(plan_id)?
            .ok_or_else(|| WorkspaceError::NotFound(format!("apply plan `{plan_id}` not found")))?;
        if plan.delivery_id != delivery_id {
            return Err(WorkspaceError::UsageError(format!(
                "plan `{plan_id}` belongs to delivery `{}`, not `{delivery_id}`",
                plan.delivery_id
            )));
        }
        let _lease = self.workspace_guard(&plan.ws_id, false)?;
        let detail = self.delivery_show(delivery_id)?;
        self.require_active_delivery(&detail.delivery)?;
        let _targets = self.lock_apply_targets(&plan)?;

        // Re-read under the plan lock for idempotent concurrent confirms.
        plan = self
            .store
            .db()
            .get_apply_plan(plan_id)?
            .ok_or_else(|| WorkspaceError::NotFound(format!("apply plan `{plan_id}` not found")))?;
        if plan.status == "applied" {
            return self.build_confirm_result(&detail, &plan, &serde_json::from_str(&plan.plan_json)?, true, None);
        }
        if plan.status != "planned" {
            let recovery = if plan.status == "applying" {
                "A previous apply attempt crashed or was interrupted; run `afs repair` to compensate, then preview a new plan"
            } else {
                "Create a fresh preview with `afs apply --delivery <id> --dry-run`"
            };
            return Err(policy_err(
                "PLAN_NOT_EXECUTABLE",
                format!("apply plan `{plan_id}` has status `{}` and cannot be confirmed", plan.status),
                recovery,
                Some(format!("afs apply --delivery {delivery_id} --dry-run")),
            ));
        }
        if plan.mode == "directory" {
            self.confirm_directory_plan(&detail, plan)
        } else {
            self.confirm_git_plan(&detail, plan)
        }
    }

    fn confirm_git_plan(
        &self,
        detail: &DeliveryDetail,
        mut plan: ApplyPlanRecord,
    ) -> Result<DeliveryApplyResult, WorkspaceError> {
        let body: FrozenPlanBody = serde_json::from_str(&plan.plan_json)?;
        let mut changed = Vec::new();
        let stage = tempfile::Builder::new().prefix("apply-bundles-").tempdir_in(self.home().tmp_dir())?;
        for (index, item) in body.repos.iter().enumerate() {
            let origin = PathBuf::from(&item.origin_path);
            let source = Path::new(&item.candidate_bundle_path);
            let bundle = stage.path().join(format!("{index}.bundle"));
            // Fetch only the copy whose complete contents were checked against the preview.
            if !is_git_repo(&origin)
                || !TargetAnchor::matches(&item.git_anchor, &origin.join(".git"))
                || ref_exists(&origin, &item.target_ref)
                || !source.symlink_metadata().is_ok_and(|m| m.is_file())
                || item.bundle_hash.is_empty()
                || aetherfs_apfs::clone_path(source, &bundle).is_err()
                || aetherfs_cas::hash_file(&bundle)? != item.bundle_hash
                || bundle_head_oid(&bundle).as_deref() != Some(&item.candidate_commit)
            {
                changed.push(item.rel_path.clone());
            }
        }
        if !changed.is_empty() {
            self.store.db().update_apply_plan_status(&plan.plan_id, "failed")?;
            return Err(policy_err(
                "TARGET_STATE_CHANGED",
                format!(
                    "Target state changed since dry-run for repo(s): {}; zero mutations performed",
                    changed.join(", ")
                ),
                "Review the target repositories and run a new `--dry-run` preview",
                Some(format!("afs apply --delivery {} --dry-run", detail.delivery.delivery_id)),
            ));
        }

        let journals = self.store.journals()?;
        let mut manifest = json!({
            "mode": "git",
            "plan_id": plan.plan_id,
            "delivery_id": detail.delivery.delivery_id,
            "ws_id": detail.delivery.ws_id,
            "repos": body.repos.iter().map(|r| json!({
                "rel_path": r.rel_path,
                "origin_path": r.origin_path,
                "target_ref": r.target_ref,
                "expected_old_oid": r.expected_old_oid,
                "new_oid": r.candidate_commit,
                "updated": false,
            })).collect::<Vec<_>>(),
            "created_files": [],
        });
        let mut journal = JournalEntry::new(JournalOp::DeliveryApply, format!("apply-{}", plan.plan_id));
        journal.db_table = Some("apply_plans".to_string());
        journal.db_row_id = Some(plan.plan_id.clone());
        journal.phase = JournalPhase::Started;
        journal.detail = Some(serde_json::to_string(&manifest)?);
        journals.write(&mut journal)?;

        self.store.db().update_apply_plan_status(&plan.plan_id, "applying")?;
        plan.status = "applying".to_string();
        journal.phase = JournalPhase::Prepared;
        journals.write(&mut journal)?;

        let apply_loop = (|| -> Result<(), WorkspaceError> {
            for (index, item) in body.repos.iter().enumerate() {
                let bundle = stage.path().join(format!("{index}.bundle"));
                import_and_verify_candidate(&item.origin_path, &bundle, &item.candidate_commit)?;
            }
            for (index, item) in body.repos.iter().enumerate() {
                if std::env::var("AETHERFS_TEST_FAIL_APPLY_REPO")
                    .ok()
                    .as_deref()
                    == Some(item.rel_path.as_str())
                {
                    return Err(WorkspaceError::GitFailed(format!(
                        "injected apply failure at repo `{}` (AETHERFS_TEST_FAIL_APPLY_REPO)",
                        item.rel_path
                    )));
                }

                manifest["repos"][index]["intent"] = json!(true);
                journal.detail = Some(serde_json::to_string(&manifest)?);
                journals.write(&mut journal)?;
                let status = git_command(Path::new(&item.origin_path))
                    .args([
                        "update-ref", "--no-deref", "--create-reflog", "-m",
                        &format!("AetherFS {}", plan.plan_id),
                        &item.target_ref,
                        &item.candidate_commit,
                        &item.expected_old_oid,
                    ])
                    .status()?;
                if !status.success() {
                    return Err(WorkspaceError::GitFailed(format!(
                        "conditional update-ref {} failed in {}",
                        item.target_ref, item.origin_path
                    )));
                }
                manifest["repos"][index]["updated"] = json!(true);
                journal.detail = Some(serde_json::to_string(&manifest)?);
                journals.write(&mut journal)?;

                // Test-only hard crash injection AFTER journal fsync to exercise `afs repair` recovery.
                if std::env::var("AETHERFS_TEST_ABORT_APPLY_AFTER_REPO")
                    .ok()
                    .as_deref()
                    == Some(item.rel_path.as_str())
                {
                    std::process::abort();
                }
            }
            Ok(())
        })();

        if let Err(err) = apply_loop {
            return Err(self.abort_delivery(&mut journal, &manifest, err));
        }

        journal.phase = JournalPhase::Committed;
        journals.write(&mut journal)?;
        self.finalize_plan_success(&plan)?;
        journal.phase = JournalPhase::Completed;
        journals.write(&mut journal)?;

        self.build_confirm_result(&detail, &plan, &body, false, None)
    }

    fn confirm_directory_plan(
        &self,
        detail: &DeliveryDetail,
        mut plan: ApplyPlanRecord,
    ) -> Result<DeliveryApplyResult, WorkspaceError> {
        let body: FrozenPlanBody = serde_json::from_str(&plan.plan_json)?;
        let target_dir = plan
            .target_dir
            .as_deref()
            .or(body.target_dir.as_deref())
            .map(PathBuf::from)
            .ok_or_else(|| WorkspaceError::UsageError("plan missing target_dir".into()))?;

        for f in &body.files {
            self.verify_published_blob(&f.blob_hash)?;
        }
        if !target_dir.is_absolute()
            || absolute_destination(&target_dir).ok().as_ref() != Some(&target_dir)
            || body.target_dir.as_deref() != target_dir.to_str()
            || !TargetAnchor::matches(&body.directory_anchor, &target_dir)
        {
            self.store.db().update_apply_plan_status(&plan.plan_id, "failed")?;
            return Err(policy_err(
                "TARGET_STATE_CHANGED",
                format!("Destination moved or is not pinned: {}", target_dir.display()),
                "Choose a real target directory and run a fresh preview",
                None,
            ));
        }
        let conflicts = check_directory_targets(&target_dir, &body.files);
        if !conflicts.is_empty() {
            self.store.db().update_apply_plan_status(&plan.plan_id, "failed")?;
            return Err(policy_err(
                "TARGET_STATE_CHANGED",
                format!("Target directory files now exist or conflict: {}", conflicts.join(", ")),
                "Choose a clean target directory and run a fresh preview",
                Some(format!("afs apply --delivery {} --target <new-dir> --dry-run", detail.delivery.delivery_id)),
            ));
        }

        let journals = self.store.journals()?;
        let mut manifest = json!({
            "mode": "directory",
            "plan_id": plan.plan_id,
            "delivery_id": detail.delivery.delivery_id,
            "ws_id": detail.delivery.ws_id,
            "target_dir": target_dir.to_string_lossy().into_owned(),
            "repos": [],
            "created_files": [],
        });
        let mut journal = JournalEntry::new(JournalOp::DeliveryApply, format!("apply-{}", plan.plan_id));
        journal.db_table = Some("apply_plans".to_string());
        journal.db_row_id = Some(plan.plan_id.clone());
        journal.phase = JournalPhase::Started;
        journal.detail = Some(serde_json::to_string(&manifest)?);
        journals.write(&mut journal)?;

        self.store.db().update_apply_plan_status(&plan.plan_id, "applying")?;
        plan.status = "applying".to_string();
        journal.phase = JournalPhase::Prepared;
        journals.write(&mut journal)?;

        let apply_loop = (|| -> Result<(), WorkspaceError> {
            fs::create_dir_all(&target_dir)?;
            fsync_dir(&target_dir)?;
            let tmp_stage = tempfile::Builder::new().prefix(".afs-delivery-").tempdir_in(&target_dir)?;
            for (idx, f) in body.files.iter().enumerate() {
                if std::env::var("AETHERFS_TEST_FAIL_APPLY_REPO")
                    .ok()
                    .as_deref()
                    == Some(f.rel_path.as_str())
                {
                    return Err(WorkspaceError::Io(std::io::Error::other(format!(
                        "injected directory apply failure at `{}`",
                        f.rel_path
                    ))));
                }
                let dst = safe_join_rel(&target_dir, &f.rel_path)?;
                let parent = dst.parent().ok_or_else(|| {
                    WorkspaceError::UsageError(format!("no parent for {}", dst.display()))
                })?;
                fs::create_dir_all(parent)?;
                let tmp_file = tmp_stage.path().join(format!("blob-{idx}.tmp"));
                self.store.materialize_blob_with_options(&f.blob_hash, &tmp_file, 0o444, true)?;
                fs::File::open(&tmp_file)?.sync_all()?;
                let file = DeliveryFileIdentity::capture(&tmp_file, &f.rel_path, &f.blob_hash)?;
                manifest["created_files"].as_array_mut().unwrap().push(json!(file));
                journal.detail = Some(serde_json::to_string(&manifest)?);
                journals.write(&mut journal)?;
                fs::hard_link(&tmp_file, &dst)?;
                fsync_dir(parent)?;
                fs::remove_file(&tmp_file)?;
            }
            Ok(())
        })();

        if let Err(err) = apply_loop {
            return Err(self.abort_delivery(&mut journal, &manifest, err));
        }

        journal.phase = JournalPhase::Committed;
        journals.write(&mut journal)?;
        self.finalize_plan_success(&plan)?;
        journal.phase = JournalPhase::Completed;
        journals.write(&mut journal)?;

        self.build_confirm_result(&detail, &plan, &body, false, None)
    }

    fn abort_delivery(
        &self, journal: &mut JournalEntry, manifest: &serde_json::Value, cause: WorkspaceError,
    ) -> WorkspaceError {
        journal.detail = Some(manifest.to_string());
        match compensate_delivery(self.store.db(), journal) {
            Ok(warnings) => {
                journal.phase = JournalPhase::RolledBack;
                if let Ok(log) = self.store.journals() {
                    let _ = log.write(journal);
                }
                if warnings.is_empty() {
                    cause
                } else {
                    policy_err("APPLY_COMPENSATION_PARTIAL", format!("{cause}: {}", warnings.join(", ")),
                        "Inspect the preserved destinations before retrying", None)
                }
            }
            Err(error) => policy_err(
                "APPLY_COMPENSATION_PARTIAL", format!("{cause}: {error}"),
                "Resolve the failure and retry repair", Some("afs repair".into()),
            ),
        }
    }

    fn finalize_plan_success(&self, plan: &ApplyPlanRecord) -> Result<(), WorkspaceError> {
        self.store.db().finish_delivery_plan(&plan.plan_id)?;
        self.refresh_index_md(&plan.ws_id)?;
        Ok(())
    }

    fn build_confirm_result(
        &self,
        detail: &DeliveryDetail,
        plan: &ApplyPlanRecord,
        body: &FrozenPlanBody,
        already_applied: bool,
        event_id: Option<String>,
    ) -> Result<DeliveryApplyResult, WorkspaceError> {
        let is_git = body.mode == "git";
        let mut repo_results = Vec::new();
        let mut files = Vec::new();
        let mut total_ahead = 0usize;
        if is_git {
            for item in &body.repos {
                total_ahead += item.commits_ahead.max(0) as usize;
                for f in &item.changed_files {
                    let full = if item.rel_path == "." {
                        f.clone()
                    } else {
                        format!("{}/{}", item.rel_path, f)
                    };
                    if !files.contains(&full) {
                        files.push(full);
                    }
                }
                repo_results.push(RepoApplySummary {
                    rel_path: item.rel_path.clone(),
                    target_branch: plan
                        .target_branch
                        .clone()
                        .or_else(|| body.target_branch.clone())
                        .unwrap_or_else(|| "-".into()),
                    commits_ahead: item.commits_ahead.max(0) as usize,
                    dirty: false,
                    branch_exists: true,
                    applied: true,
                    skipped_reason: None,
                });
            }
            repo_results.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        } else {
            for f in &body.files {
                files.push(f.rel_path.clone());
            }
            files.sort();
        }

        let branch = if is_git {
            plan.target_branch.clone().or_else(|| body.target_branch.clone())
        } else {
            None
        };
        let commit_oid = if is_git {
            body.repos.first().map(|r| r.candidate_commit.clone())
        } else {
            None
        };
        let summary = if already_applied {
            format!(
                "Plan {} was already applied; returning idempotent result without re-mutation",
                plan.plan_id
            )
        } else if is_git {
            format!(
                "Applied delivery {} plan {} to {} review branch(es) ({} commits ahead, {} files)",
                detail.delivery.delivery_id,
                plan.plan_id,
                repo_results.len(),
                total_ahead,
                files.len()
            )
        } else {
            format!(
                "Applied delivery {} plan {}: {} frozen file(s) to {}",
                detail.delivery.delivery_id,
                plan.plan_id,
                files.len(),
                body.target_dir.as_deref().unwrap_or("-")
            )
        };

        let file_count = files.len();
        Ok(DeliveryApplyResult {
            delivery_id: detail.delivery.delivery_id.clone(),
            plan_id: plan.plan_id.clone(),
            ws_id: detail.delivery.ws_id.clone(),
            mode: body.mode.clone(),
            applied: true,
            already_applied,
            branch: branch.clone(),
            target_branch: branch,
            target_dir: plan
                .target_dir
                .clone()
                .or_else(|| body.target_dir.clone())
                .map(PathBuf::from),
            commit_oid,
            ahead_commits: total_ahead,
            changed_files: file_count,
            files,
            conflicts: Vec::new(),
            repo_results,
            event_id,
            summary,
        })
    }
}

fn import_and_verify_candidate(
    origin_path: &str,
    bundle_path: &Path,
    candidate_commit: &str,
) -> Result<(), WorkspaceError> {
    let origin = Path::new(origin_path);
    if bundle_head_oid(bundle_path).as_deref() != Some(candidate_commit) {
        return Err(WorkspaceError::GitFailed(format!(
            "bundle does not match frozen candidate {candidate_commit}"
        )));
    }
    let fetch = git_command(origin)
        .args(["fetch", "--no-tags", "--no-write-fetch-head"])
        .arg(bundle_path)
        .arg("HEAD")
        .output()?;
    if !fetch.status.success() {
        return Err(WorkspaceError::GitFailed(format!(
            "git fetch from bundle {} failed in {}: {}",
            bundle_path.display(),
            origin_path,
            String::from_utf8_lossy(&fetch.stderr).trim()
        )));
    }
    let got = run_git(origin, &["rev-parse", "--verify", &format!("{candidate_commit}^{{commit}}")])?;
    if got.trim() != candidate_commit {
        return Err(WorkspaceError::GitFailed(format!(
            "imported commit mismatch: expected {candidate_commit}, got {got}"
        )));
    }
    Ok(())
}
