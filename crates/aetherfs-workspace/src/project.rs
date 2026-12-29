use std::fs;
use std::path::{Component, Path, PathBuf};

use aetherfs_apfs::{clone_path, remove_tree_force};
use aetherfs_cas::{ProjectRecord, ProjectRepoRecord, WorkspaceRecord, WorkspaceRepoRecord, detect_lockfile};
use serde::{Deserialize, Serialize};

use crate::WorkspaceError;
use crate::WorkspaceManager;
use crate::git_util::{
    canonicalize_existing, check_git_layout, discover_git_repos, now_rfc3339, random_hex,
    run_git, switch_branch_ref_no_worktree, validate_component,
};
use crate::remote::{ensure_remote_mirror, is_git_url, repo_name_from_git_url};
use crate::spawn::ensure_same_volume;
use crate::types::{EnvMountSpec, InheritedChange, SpawnRequest, SpawnSource};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDetail {
    #[serde(default)]
    pub assets: Vec<aetherfs_cas::ProjectAsset>,
    pub project: ProjectRecord,
    pub repos: Vec<ProjectRepoRecord>,
    pub workspaces: Vec<WorkspaceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    pub root_path: Option<PathBuf>,
    pub description: Option<String>,
    pub create_default_workspace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddProjectRepoRequest {
    pub project_id: String,
    pub rel_path: String,
    pub origin_path: PathBuf,
    pub default_ref: Option<String>,
    #[serde(default)]
    pub origin_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddWorkspaceRepoRequest {
    pub ws_id: String,
    pub rel_path: String,
    pub origin_path: PathBuf,
    pub rev: Option<String>,
    pub include_local: bool,
    #[serde(default)]
    pub origin_url: Option<String>,
}

/// Normalizes a user-supplied repo relative path (`no` absolute root, no `..`).
pub(crate) fn normalize_repo_rel_path(rel: &str, allow_dot: bool) -> Result<String, WorkspaceError> {
    let trimmed = rel.trim().replace('\\', "/");
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.chars().any(char::is_control) {
        return Err(WorkspaceError::UsageError(
            "expected a non-empty relative repository path".into(),
        ));
    }
    let trimmed = trimmed.trim_start_matches("./").trim_end_matches('/');
    let trimmed = if trimmed.is_empty() { "." } else { trimmed };
    if trimmed == "." {
        if allow_dot {
            return Ok(".".to_string());
        }
        return Err(WorkspaceError::UsageError(
            "rel_path `.` is not allowed here; specify a subdirectory".into(),
        ));
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return Err(WorkspaceError::UsageError(format!(
            "rel_path must be relative, got `{rel}`"
        )));
    }
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.eq_ignore_ascii_case(".git") || s.eq_ignore_ascii_case(".aetherfs") {
                    return Err(WorkspaceError::UsageError(format!(
                        "rel_path `{rel}` contains reserved component `{s}`"
                    )));
                }
            }
            Component::CurDir => {}
            _ => {
                return Err(WorkspaceError::UsageError(format!(
                    "rel_path `{rel}` must not contain `..` or escape segments"
                )));
            }
        }
    }
    Ok(p.components().collect::<PathBuf>().to_string_lossy().into_owned())
}

pub(crate) fn validate_repo_origin(
    origin: &Path,
    home_root: &Path,
) -> Result<PathBuf, WorkspaceError> {
    let canon = canonicalize_existing(origin)?;
    if !canon.is_dir() || !canon.join(".git").is_dir() {
        return Err(WorkspaceError::UsageError(format!(
            "origin_path is not a standalone Git repository: {}",
            origin.display()
        )));
    }
    check_git_layout(&canon)?;
    ensure_same_volume(&canon, home_root, "repo origin")?;
    Ok(canon)
}

pub(crate) fn git_dir_of(repo_root: &Path) -> Option<String> {
    run_git(repo_root, &["rev-parse", "--absolute-git-dir"])
        .ok()
        .and_then(|s| canonicalize_existing(Path::new(s.trim())).ok())
        .map(|p| p.to_string_lossy().into_owned())
}

pub(crate) fn resolve_commit(repo_root: &Path, rev: Option<&str>) -> Result<String, WorkspaceError> {
    let rev_arg = rev.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("HEAD");
    let spec = format!("{rev_arg}^{{commit}}");
    Ok(run_git(repo_root, &["rev-parse", "--verify", "--end-of-options", &spec])?
        .trim()
        .to_string())
}

pub(crate) fn porcelain_files(repo_root: &Path) -> Vec<String> {
    let out = run_git(repo_root, &["status", "--porcelain"]).unwrap_or_default();
    let mut files = Vec::new();
    for line in out.lines() {
        if line.len() < 4 {
            continue;
        }
        let raw = &line[3..];
        let path_part = raw.rsplit_once(" -> ").map(|(_, dst)| dst).unwrap_or(raw);
        let cleaned = path_part.trim().trim_matches('"').to_string();
        if !cleaned.is_empty() {
            files.push(cleaned);
        }
    }
    files.sort();
    files.dedup();
    files
}

pub(crate) fn merge_inherited_changes(
    existing: &[InheritedChange],
    repo_rel: &str,
    files: Vec<String>,
) -> Vec<InheritedChange> {
    let mut out = existing.to_vec();
    if files.is_empty() {
        out.retain(|c| c.repo_rel != repo_rel);
        return out;
    }
    if let Some(entry) = out.iter_mut().find(|c| c.repo_rel == repo_rel) {
        entry.files = files;
    } else {
        out.push(InheritedChange {
            repo_rel: repo_rel.to_string(),
            files,
        });
    }
    out.sort_by(|a, b| a.repo_rel.cmp(&b.repo_rel));
    out
}

/// Clones a repository into `dest`, either from clean cached `git_base` or live COW copy.
/// Returns `(base_commit, base_ref_label)`.
pub(crate) fn populate_repo_at_path(
    mgr: &WorkspaceManager,
    origin: &Path,
    rev: Option<&str>,
    include_local: bool,
    ws_id: &str,
    dest: &Path,
) -> Result<(String, Option<String>), WorkspaceError> {
    if fs::symlink_metadata(dest).is_ok() {
        return Err(WorkspaceError::UsageError(format!(
            "target repository path already exists: {}",
            dest.display()
        )));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }

    if include_local {
        clone_path(origin, dest)?;
        check_git_layout(dest)?;
        let head = resolve_commit(dest, Some("HEAD"))?;
        return Ok((head, rev.map(str::to_string)));
    }

    let commit_oid = resolve_commit(origin, rev)?;
    let (base_repo, _) = mgr.ensure_git_base(origin, &commit_oid, true)?;
    clone_path(&base_repo, dest)?;
    check_git_layout(dest)?;

    let explicit_rev = rev.map(str::trim).filter(|s| !s.is_empty() && *s != "HEAD");
    if let Some(r) = explicit_rev {
        let branch = format!("aetherfs/{ws_id}");
        run_git(dest, &["checkout", "-B", &branch, &commit_oid])?;
        return Ok((commit_oid, Some(r.to_string())));
    }

    let origin_branch = run_git(origin, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "HEAD");
    if let Some(b) = origin_branch {
        switch_branch_ref_no_worktree(dest, &b)?;
    } else {
        let b = format!("aetherfs/{ws_id}");
        run_git(dest, &["checkout", "-B", &b, &commit_oid])?;
    }
    run_git(dest, &["reset", "--hard", &commit_oid])?;
    run_git(dest, &["clean", "-fdx"])?;
    Ok((commit_oid, Some("HEAD".into())))
}

pub(crate) fn mount_repo_auto_env(
    mgr: &WorkspaceManager,
    repo_work: &Path,
) -> Result<Option<String>, WorkspaceError> {
    let Some(detected) = detect_lockfile(repo_work) else {
        return Ok(None);
    };
    if repo_work.join(&detected.mount_relpath).exists() {
        return Ok(None);
    }
    if let Some(rec) = mgr.store().find_env_base_for_dir(repo_work)? {
        mgr.ensure_env_mount_dir(repo_work, &rec)?;
        return Ok(Some(rec.env_id));
    }
    Ok(None)
}

impl WorkspaceManager {
    pub fn project_create(&self, req: CreateProjectRequest) -> Result<ProjectDetail, WorkspaceError> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(WorkspaceError::UsageError("project name must not be empty".into()));
        }

        let mut discovered: Vec<(String, PathBuf)> = Vec::new();
        let root_canon = match req.root_path.as_deref() {
            Some(root) if root.exists() => {
                let canon = canonicalize_existing(root)?;
                if !canon.is_dir() {
                    return Err(WorkspaceError::UsageError(format!(
                        "project root_path is not a directory: {}",
                        root.display()
                    )));
                }
                check_git_layout(&canon)?;
                ensure_same_volume(&canon, self.home().root(), "project root")?;
                for repo in discover_git_repos(&canon, Some(&canon)) {
                    let origin = if repo.rel_path == "." {
                        canon.clone()
                    } else {
                        canon.join(&repo.rel_path)
                    };
                    let origin = validate_repo_origin(&origin, self.home().root())?;
                    discovered.push((repo.rel_path, origin));
                }
                Some(canon)
            }
            Some(_) | None => None,
        };

        let project_id = self.allocate_project_id()?;
        let now = now_rfc3339();
        let record = ProjectRecord {
            project_id: project_id.clone(),
            name: name.to_string(),
            root_path: root_canon.as_ref().map(|p| p.to_string_lossy().into_owned()),
            description: req.description.unwrap_or_default(),
            default_ws_id: None,
            created_at: now.clone(),
            updated_at: now,
        };
        self.store.db().insert_project(&record)?;

        for (rel_path, origin) in discovered {
            let prepo = ProjectRepoRecord {
                project_id: project_id.clone(),
                rel_path,
                origin_path: origin.to_string_lossy().into_owned(),
                default_ref: "HEAD".to_string(),
                created_at: now_rfc3339(),
            };
            self.store.db().insert_project_repo(&prepo)?;
        }

        if req.create_default_workspace {
            let spawned = self.spawn(SpawnRequest {
                source: SpawnSource::Empty,
                name: Some(name.to_string()),
                env: EnvMountSpec::Auto,
                project_id: Some(project_id.clone()),
                ..Default::default()
            })?;
            let mut proj = self
                .store()
                .db()
                .get_project(&project_id)?
                .ok_or_else(|| WorkspaceError::NotFound(format!("project `{project_id}`")))?;
            if proj.default_ws_id.is_none() {
                proj.default_ws_id = Some(spawned.workspace.ws_id);
                proj.updated_at = now_rfc3339();
                self.store.db().update_project(&proj)?;
            }
        }

        self.project_show(&project_id)
    }

    pub fn project_list(&self) -> Result<Vec<ProjectRecord>, WorkspaceError> {
        Ok(self.store.db().list_projects()?)
    }

    pub fn project_show(&self, project_id: &str) -> Result<ProjectDetail, WorkspaceError> {
        validate_component(project_id, "project_id")?;
        let project = self
            .store
            .db()
            .get_project(project_id)?
            .ok_or_else(|| WorkspaceError::NotFound(format!("project `{project_id}` not found")))?;
        let repos = self.store.db().list_project_repos(project_id)?;
        let workspaces = self
            .store
            .db()
            .list_workspaces()?
            .into_iter()
            .filter(|w| w.project_id.as_deref() == Some(project_id))
            .collect();
        Ok(ProjectDetail {
            assets: self.store.db().project_assets(project_id)?,
            project,
            repos,
            workspaces,
        })
    }

    pub fn project_add_repo(
        &self,
        req: AddProjectRepoRequest,
    ) -> Result<ProjectRepoRecord, WorkspaceError> {
        let detail = self.project_show(&req.project_id)?;
        let raw_url = req
            .origin_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                let s = req.origin_path.to_string_lossy();
                let t = s.trim();
                if is_git_url(t) {
                    Some(t.to_string())
                } else {
                    None
                }
            });
        let req_default_ref = req
            .default_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let (rel_path, origin, default_ref) = if let Some(url) = raw_url {
            let mirror_rev = req_default_ref.as_deref();
            let rel_raw = if req.rel_path.trim().is_empty() {
                format!("repos/{}", repo_name_from_git_url(&url))
            } else {
                req.rel_path.clone()
            };
            let rel = normalize_repo_rel_path(&rel_raw, false)?;
            // A mirror refresh can move its checkout. Never do that for a
            // rejected registration or a retry of the same template.
            if let Some(prior) = detail.repos.iter().find(|r| r.rel_path == rel) {
                let mirror = self
                    .home()
                    .bases_dir()
                    .join("git-remotes")
                    .join(crate::remote::remote_key(&url))
                    .join("repo");
                let rev = mirror_rev.unwrap_or("HEAD");
                if Path::new(&prior.origin_path) == mirror
                    && (prior.default_ref == rev
                        || self.template_baseline(prior, rev)
                            .is_ok_and(|(label, _)| label == prior.default_ref))
                {
                    return Ok(prior.clone());
                }
            }
            crate::project_repo::check_destination(&detail.repos, None, &rel)?;
            let (mirror_path, commit_oid) =
                ensure_remote_mirror(self.home(), &url, mirror_rev)?;
            let stored_ref = match mirror_rev {
                None | Some("HEAD") => "HEAD".to_string(),
                Some(_) => commit_oid,
            };
            (rel, mirror_path, stored_ref)
        } else {
            if req.rel_path.trim().is_empty() {
                return Err(WorkspaceError::UsageError(
                    "rel_path is required when adding a local origin repository".into(),
                ));
            }
            let rel = normalize_repo_rel_path(&req.rel_path, true)?;
            let origin = validate_repo_origin(&req.origin_path, self.home().root())?;
            let default_ref = req_default_ref.unwrap_or_else(|| "HEAD".to_string());
            resolve_commit(&origin, Some(&default_ref))
                .map_err(|_| WorkspaceError::InvalidTemplateRef)?;
            (rel, origin, default_ref)
        };

        let record = ProjectRepoRecord {
            project_id: detail.project.project_id,
            rel_path,
            origin_path: origin.to_string_lossy().into_owned(),
            default_ref,
            created_at: now_rfc3339(),
        };
        self.register_project_repo(record)
    }

    pub fn workspace_add_repo(
        &self,
        req: AddWorkspaceRepoRequest,
    ) -> Result<WorkspaceRepoRecord, WorkspaceError> {
        let _guard = self.workspace_guard(&req.ws_id, true)?;
        let mut ws = self.get_workspace(&req.ws_id)?;
        if ws.state != "active" {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_DEHYDRATED",
                message: format!("workspace {} is in `{}` state", ws.ws_id, ws.state),
                recovery: format!("Run `afs rehydrate --ws {}` first", ws.ws_id),
                next_command: Some(format!("afs rehydrate --ws {}", ws.ws_id)),
            });
        }
        let paths = self.workspace_paths(&req.ws_id)?;
        let raw_url = req
            .origin_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                let s = req.origin_path.to_string_lossy();
                let t = s.trim();
                if is_git_url(t) {
                    Some(t.to_string())
                } else {
                    None
                }
            });

        if raw_url.is_some() && req.include_local {
            return Err(WorkspaceError::UsageError(
                "--include-local cannot be used with a remote Git URL".into(),
            ));
        }

        let (rel_path, origin, resolved_remote_commit) = if let Some(url) = raw_url {
            let (mirror_path, commit_oid) =
                ensure_remote_mirror(self.home(), &url, req.rev.as_deref())?;
            let rel_raw = if req.rel_path.trim().is_empty() {
                format!("repos/{}", repo_name_from_git_url(&url))
            } else {
                req.rel_path.clone()
            };
            (
                normalize_repo_rel_path(&rel_raw, false)?,
                mirror_path,
                Some(commit_oid),
            )
        } else {
            if req.rel_path.trim().is_empty() {
                return Err(WorkspaceError::UsageError(
                    "rel_path is required when adding a local origin repository".into(),
                ));
            }
            (
                normalize_repo_rel_path(&req.rel_path, true)?,
                validate_repo_origin(&req.origin_path, self.home().root())?,
                None,
            )
        };

        let dest = if rel_path == "." {
            paths.work.clone()
        } else {
            paths.work.join(&rel_path)
        };
        if rel_path == "." {
            fs::create_dir_all(&paths.work)?;
            let mut entries = fs::read_dir(&paths.work)?;
            if entries.next().transpose()?.is_some() {
                return Err(WorkspaceError::UsageError(
                    "cannot bind a root repository into a non-empty work/ directory".into(),
                ));
            }
            remove_tree_force(&dest)?;
        }

        let (base_commit, base_ref) = if let Some(rc) = resolved_remote_commit.as_deref() {
            let (bc, _) = populate_repo_at_path(
                self,
                &origin,
                Some(rc),
                false,
                &req.ws_id,
                &dest,
            )?;
            (bc, Some(req.rev.clone().unwrap_or_else(|| "HEAD".to_string())))
        } else {
            populate_repo_at_path(
                self,
                &origin,
                req.rev.as_deref(),
                req.include_local,
                &req.ws_id,
                &dest,
            )?
        };

        let env_id = mount_repo_auto_env(self, &dest)?;
        let now = now_rfc3339();
        let record = WorkspaceRepoRecord {
            ws_id: req.ws_id.clone(),
            rel_path: rel_path.clone(),
            origin_path: origin.to_string_lossy().into_owned(),
            origin_git_dir: git_dir_of(&origin),
            base_commit,
            base_ref,
            inherited_local: req.include_local,
            env_id: env_id.clone(),
            created_at: now.clone(),
            updated_at: now,
        };
        self.store.db().insert_workspace_repo(&record)?;
        self.record_added_repo(&record, &dest)?;

        if rel_path == "." {
            ws.mode = "git".to_string();
            ws.origin_path = origin.to_string_lossy().into_owned();
            ws.origin_git_dir = record.origin_git_dir.clone();
            ws.base_commit = Some(record.base_commit.clone());
            ws.current_branch = run_git(&dest, &["rev-parse", "--abbrev-ref", "HEAD"])
                .ok()
                .map(|s| s.trim().to_string());
        }
        if env_id.is_some() && ws.env_id.is_none() {
            ws.env_id = env_id;
        }
        if req.include_local {
            let prev: Vec<InheritedChange> = serde_json::from_str(&ws.inherited_changes_json)
                .unwrap_or_default();
            let merged = merge_inherited_changes(&prev, &rel_path, porcelain_files(&dest));
            ws.inherited_changes_json = serde_json::to_string(&merged)?;
        }
        ws.include_local = ws.include_local || req.include_local;
        ws.updated_at = now_rfc3339();
        self.store.db().update_workspace(&ws)?;
        let _ = self.refresh_index_md(&req.ws_id);
        Ok(record)
    }

    fn allocate_project_id(&self) -> Result<String, WorkspaceError> {
        for _ in 0..32 {
            let candidate = format!("proj-{}", random_hex(4));
            if self.store.db().get_project(&candidate)?.is_none() {
                return Ok(candidate);
            }
        }
        Err(WorkspaceError::UsageError(
            "exhausted project_id allocation attempts".into(),
        ))
    }
}
