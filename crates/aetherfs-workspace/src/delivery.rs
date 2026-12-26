use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use aetherfs_apfs::{fsync_dir, sync_object};
use aetherfs_cas::{
    DeliveryArtifactRecord, DeliveryRecord, DeliveryRepoRecord,
};
use serde::{Deserialize, Serialize};

use crate::WorkspaceError;
use crate::WorkspaceManager;
use crate::git_util::{
    discover_git_repos, now_rfc3339, random_hex, run_git, run_git_commit, validate_component,
};
use crate::project::normalize_repo_rel_path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryCreateRequest {
    pub ws_id: String,
    pub title: String,
    pub summary: Option<String>,
    pub evidence: Vec<String>,
    pub commit_message: Option<String>,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryDetail {
    pub delivery: DeliveryRecord,
    pub repos: Vec<DeliveryRepoRecord>,
    pub artifacts: Vec<DeliveryArtifactRecord>,
    pub plans: Vec<aetherfs_cas::ApplyPlanRecord>,
}

struct RepoCandidateSpec {
    rel_path: String,
    origin_path: String,
    base_commit: String,
}

pub(crate) fn validate_branch_name(branch: &str) -> Result<(), WorkspaceError> {
    if branch.is_empty()
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.starts_with('-')
        || branch.contains("..")
        || branch.contains("//")
        || branch.contains(' ')
        || branch.contains('~')
        || branch.contains('^')
        || branch.contains(':')
        || branch.contains('?')
        || branch.contains('*')
        || branch.contains('[')
        || branch.contains('\\')
        || branch.contains("@{")
        || branch.ends_with(".lock")
    {
        return Err(WorkspaceError::UsageError(format!(
            "invalid git branch name `{branch}`"
        )));
    }
    Ok(())
}

pub(crate) fn safe_repo_slug(rel_path: &str) -> String {
    if rel_path == "." {
        return format!("root-{}", random_hex(2));
    }
    let mut slug: String = rel_path
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    slug.truncate(60);
    format!("{}-{}", slug, random_hex(2))
}

pub(crate) fn changed_files_between(
    repo_dir: &Path,
    base_commit: &str,
    candidate_commit: &str,
) -> Result<Vec<String>, WorkspaceError> {
    let names = if base_commit.is_empty() {
        crate::git_util::git_paths(repo_dir, &["ls-tree", "-r", "--name-only", "-z", candidate_commit])?
    } else {
        crate::git_util::git_paths(repo_dir, &["diff", "--no-renames", "--name-only", "-z", base_commit, candidate_commit])?
    };
    let mut out = names;
    out.sort();
    out.dedup();
    Ok(out)
}

pub(crate) fn commits_ahead_count(
    repo_dir: &Path,
    base_commit: &str,
    candidate_commit: &str,
) -> Result<usize, WorkspaceError> {
    if base_commit.is_empty() {
        let out = run_git(repo_dir, &["rev-list", "--count", candidate_commit])?;
        return Ok(out.trim().parse().unwrap_or(0));
    }
    if !crate::git_util::git_success(
        repo_dir,
        &["cat-file", "-e", &format!("{base_commit}^{{commit}}")],
    ) {
        return Ok(0);
    }
    let range = format!("{base_commit}..{candidate_commit}");
    let out = run_git(repo_dir, &["rev-list", "--count", &range])?;
    Ok(out.trim().parse().unwrap_or(0))
}

fn create_frozen_bundle(
    source_repo: &Path,
    base_commit: &str,
    candidate_commit: &str,
    bundle_path: &Path,
) -> Result<(), WorkspaceError> {
    if bundle_path.exists() {
        fs::remove_file(bundle_path)?;
    }
    let range = format!("{base_commit}..{candidate_commit}");
    let can_use_range = !base_commit.is_empty()
        && crate::git_util::git_success(
            source_repo,
            &["merge-base", "--is-ancestor", base_commit, candidate_commit],
        );
    if can_use_range {
        let exclude_base = format!("^{base_commit}");
        let attempt = run_git(
            source_repo,
            &["bundle", "create", &bundle_path.to_string_lossy(), "HEAD", &exclude_base],
        );
        if attempt.is_err() || !bundle_path.is_file() {
            if bundle_path.exists() {
                fs::remove_file(bundle_path)?;
            }
            run_git(
                source_repo,
                &["bundle", "create", &bundle_path.to_string_lossy(), &range],
            )?;
        }
    } else {
        run_git(
            source_repo,
            &["bundle", "create", &bundle_path.to_string_lossy(), "HEAD"],
        )?;
    }

    if !bundle_path.is_file() {
        return Err(WorkspaceError::GitFailed(format!(
            "bundle was not created at {}",
            bundle_path.display()
        )));
    }
    let file = fs::File::open(bundle_path)?;
    sync_object(&file, bundle_path)?;
    if let Some(parent) = bundle_path.parent() {
        fsync_dir(parent)?;
    }
    Ok(())
}

impl WorkspaceManager {
    /// Freezes an immutable delivery checkpoint, candidate repo commits/bundles, and published artifact versions.
    pub fn delivery_create(
        &self,
        req: DeliveryCreateRequest,
    ) -> Result<DeliveryDetail, WorkspaceError> {
        validate_component(&req.ws_id, "ws_id")?;
        if req.title.trim().is_empty() {
            return Err(WorkspaceError::UsageError("delivery title must not be empty".into()));
        }
        let _guard = self.workspace_guard(&req.ws_id, false)?;
        let ws = self.get_workspace(&req.ws_id)?;
        if ws.state != "active" {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_DEHYDRATED",
                message: format!("cannot create delivery from workspace in `{}` state", ws.state),
                recovery: format!("Run `afs rehydrate {}` first", ws.ws_id),
                next_command: Some(format!("afs rehydrate {}", ws.ws_id)),
            });
        }
        self.ensure_work_dir_present(&req.ws_id)?;

        let branch_default = match req.branch.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(b) => {
                validate_branch_name(b)?;
                b.to_string()
            }
            None => String::new(),
        };

        let versions = self.store.db().list_artifact_versions(&req.ws_id, None)?;
        let checkpoint = self.checkpoint_inner(&req.ws_id, Some(format!("delivery: {}", req.title)))?;
        self.freeze_checkpoint(req, &ws, checkpoint.snapshot, branch_default, versions)
    }

    pub(crate) fn freeze_checkpoint(
        &self,
        req: DeliveryCreateRequest,
        ws: &aetherfs_cas::WorkspaceRecord,
        snapshot: aetherfs_cas::SnapshotRecord,
        branch_default: String,
        versions: Vec<aetherfs_cas::ArtifactVersionRecord>,
    ) -> Result<DeliveryDetail, WorkspaceError> {
        if snapshot.ws_id != ws.ws_id || ws.ws_id != req.ws_id {
            return Err(WorkspaceError::UsageError("snapshot belongs to a different workspace".into()));
        }
        let snapshot_id = snapshot.snap_id;
        let delivery_id = self.allocate_delivery_id()?;
        let target_branch = if branch_default.is_empty() {
            format!("aetherfs/{delivery_id}")
        } else {
            branch_default
        };
        validate_branch_name(&target_branch)?;

        let delivery_dir = self.home().delivery_dir(&delivery_id);
        let repos_dir = delivery_dir.join("repos");
        fs::create_dir_all(&repos_dir)?;

        let tmp = tempfile::Builder::new()
            .prefix(&format!("delivery-{delivery_id}-"))
            .tempdir_in(self.home().tmp_dir())?;
        let candidate_msg = req
            .commit_message
            .clone()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| format!("AetherFS delivery {}: {}", delivery_id, req.title.trim()));

        let result = (|| -> Result<DeliveryDetail, WorkspaceError> {
            let frozen = tmp.path().join("work");
            self.materialize_snapshot_entries(&snapshot_id, &frozen, &tmp.path().join("outputs"))?;
            let specs = self.collect_delivery_repo_specs(ws, &frozen)?;
            let mut delivery_repos = Vec::new();

            for spec in specs {
                let repo_dir = crate::git_util::safe_join_rel(&frozen, &spec.rel_path)?;
                if !repo_dir.join(".git").is_dir() {
                    return Err(WorkspaceError::NotFound(format!(
                        "repository {} missing from frozen checkpoint", spec.rel_path
                    )));
                }
                let head_commit = run_git(&repo_dir, &["rev-parse", "HEAD"])?.trim().to_string();
                let dirty = !run_git(&repo_dir, &["status", "--porcelain"])?.trim().is_empty();

                let candidate_commit = if dirty {
                    run_git_commit(&repo_dir, &candidate_msg)?;
                    run_git(&repo_dir, &["rev-parse", "HEAD"])?
                } else {
                    head_commit.clone()
                };

                let base_commit = spec.base_commit.trim().to_string();
                if !base_commit.is_empty()
                    && !crate::git_util::git_success(
                        &repo_dir,
                        &["cat-file", "-e", &format!("{base_commit}^{{commit}}")],
                    )
                {
                    return Err(WorkspaceError::GitFailed(format!(
                        "frozen repository {} has no base commit {base_commit}", spec.rel_path
                    )));
                }

                let source_dir = &repo_dir;
                let untouched = !base_commit.is_empty() && candidate_commit == base_commit;
                let (commits_ahead, changed_files, bundle_str) = if untouched {
                    (0i64, Vec::new(), String::new())
                } else {
                    let ahead = commits_ahead_count(source_dir, &base_commit, &candidate_commit)?;
                    let files = changed_files_between(source_dir, &base_commit, &candidate_commit)?;
                    let bundle_file =
                        repos_dir.join(format!("{}.bundle", safe_repo_slug(&spec.rel_path)));
                    create_frozen_bundle(source_dir, &base_commit, &candidate_commit, &bundle_file)?;
                    (ahead as i64, files, bundle_file.to_string_lossy().into_owned())
                };

                delivery_repos.push(DeliveryRepoRecord {
                    delivery_id: delivery_id.clone(),
                    rel_path: spec.rel_path,
                    origin_path: spec.origin_path,
                    base_commit,
                    head_commit,
                    candidate_commit,
                    candidate_bundle_path: bundle_str,
                    had_uncommitted: dirty,
                    commits_ahead,
                    changed_files_json: serde_json::to_string(&changed_files)?,
                    target_branch: target_branch.clone(),
                });
            }

            let mut latest_by_path: BTreeMap<String, aetherfs_cas::ArtifactVersionRecord> =
                BTreeMap::new();
            for ver in versions {
                let replace = latest_by_path
                    .get(&ver.rel_path)
                    .map(|cur| ver.version_num > cur.version_num)
                    .unwrap_or(true);
                if replace {
                    latest_by_path.insert(ver.rel_path.clone(), ver);
                }
            }
            let mut delivery_artifacts = Vec::new();
            for (_, ver) in latest_by_path {
                let _ = self.published_version_file(&req.ws_id, &ver.version_id)?;
                delivery_artifacts.push(DeliveryArtifactRecord {
                    delivery_id: delivery_id.clone(),
                    version_id: ver.version_id,
                    rel_path: ver.rel_path,
                    blob_hash: ver.blob_hash,
                    title: ver.title,
                    kind: ver.kind,
                    summary: ver.summary,
                    size_bytes: ver.size_bytes,
                });
            }

            let record = DeliveryRecord {
                delivery_id: delivery_id.clone(),
                ws_id: req.ws_id.clone(),
                snapshot_id,
                title: req.title.trim().to_string(),
                summary: req.summary.unwrap_or_default(),
                evidence_json: serde_json::to_string(&req.evidence)?,
                status: "frozen".to_string(),
                created_at: now_rfc3339(),
            };
            self.store
                .db()
                .insert_delivery_tx(&record, &delivery_repos, &delivery_artifacts)?;
            // The immutable delivery owns the bundle as soon as the transaction succeeds.
            // A later index refresh must never delete committed delivery data.
            Ok(DeliveryDetail {
                delivery: record,
                repos: delivery_repos,
                artifacts: delivery_artifacts,
                plans: Vec::new(),
            })
        })();

        match result {
            Err(err) => {
                if self.store.db().get_delivery(&delivery_id)?.is_none() {
                    let _ = aetherfs_apfs::remove_tree_force(&delivery_dir);
                }
                Err(err)
            }
            Ok(detail) => {
                self.refresh_index_md(&req.ws_id)?;
                Ok(detail)
            }
        }
    }

    pub fn delivery_list(
        &self,
        ws_id: Option<&str>,
    ) -> Result<Vec<DeliveryRecord>, WorkspaceError> {
        if let Some(ws) = ws_id {
            self.get_workspace(ws)?;
        }
        Ok(self.store.db().list_deliveries(ws_id)?)
    }

    pub fn delivery_show(&self, delivery_id: &str) -> Result<DeliveryDetail, WorkspaceError> {
        validate_component(delivery_id, "delivery_id")?;
        let delivery = self
            .store
            .db()
            .get_delivery(delivery_id)?
            .ok_or_else(|| WorkspaceError::NotFound(format!("delivery `{delivery_id}` not found")))?;
        let repos = self.store.db().list_delivery_repos(delivery_id)?;
        let artifacts = self.store.db().list_delivery_artifacts(delivery_id)?;
        let plans = self.store.db().list_apply_plans(Some(delivery_id), None)?;
        Ok(DeliveryDetail {
            delivery,
            repos,
            artifacts,
            plans,
        })
    }

    fn allocate_delivery_id(&self) -> Result<String, WorkspaceError> {
        for _ in 0..32 {
            let id = format!("del-{}", random_hex(4));
            if self.store.db().get_delivery(&id)?.is_none() {
                return Ok(id);
            }
        }
        Err(WorkspaceError::UsageError(
            "exhausted delivery_id allocation attempts".into(),
        ))
    }

    fn collect_delivery_repo_specs(
        &self,
        ws: &aetherfs_cas::WorkspaceRecord,
        frozen: &Path,
    ) -> Result<Vec<RepoCandidateSpec>, WorkspaceError> {

        let bound = self.store.db().list_workspace_repos(&ws.ws_id)?;
        let origin_hint = if ws.origin_path.is_empty() {
            None
        } else {
            Some(Path::new(&ws.origin_path))
        };
        let mut by_rel: BTreeMap<String, RepoCandidateSpec> = BTreeMap::new();
        for b in &bound {
            by_rel.insert(
                b.rel_path.clone(),
                RepoCandidateSpec {
                    rel_path: b.rel_path.clone(),
                    origin_path: b.origin_path.clone(),
                    base_commit: b.base_commit.clone(),
                },
            );
        }

        if frozen.join(".git").exists() {
            by_rel.entry(".".to_string()).or_insert_with(|| RepoCandidateSpec {
                rel_path: ".".to_string(),
                origin_path: ws.origin_path.clone(),
                base_commit: ws.base_commit.clone().unwrap_or_default(),
            });
        }

        for d in discover_git_repos(frozen, origin_hint) {
            let rel = normalize_repo_rel_path(&d.rel_path, true)?;
            if by_rel.contains_key(&rel) {
                continue;
            }
            // Repos discovered inside work/ that were never bound in workspace_repos are treated as
            // brand-new repositories unless they are the root repo with an explicit workspace base_commit.
            let base_commit = if rel == "." {
                ws.base_commit.clone().unwrap_or_default()
            } else {
                String::new()
            };
            by_rel.insert(
                rel.clone(),
                RepoCandidateSpec {
                    rel_path: rel,
                    // An unbound repository requires an explicit origin assignment before apply.
                    origin_path: String::new(),
                    base_commit,
                },
            );
        }

        Ok(by_rel.into_values().collect())
    }
}
