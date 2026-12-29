use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use aetherfs_cas::AetherHome;
use aetherfs_workspace::{
    AddProjectRepoRequest, AddWorkspaceRepoRequest, ApplyMode, ApplyRequest, CreateProjectRequest,
    DeliveryApplyDryRunRequest, DeliveryCreateRequest, DetectedGitRepo, EnvMountSpec, InheritedChange,
    ProjectRepoAction, ProjectRepoChange, SpawnRequest, SpawnSource, TreeUsageSummary,
    WorkspaceDetail, WorkspaceError, WorkspaceManager,
    config_path, default_external_shortcuts_dir, external_shortcuts_dir, is_git_url, read_config,
    set_shortcuts_dir,
};
use axum::body::to_bytes;
use axum::extract::{Path as AxumPath, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ViewError;

const MAX_PREVIEW_BYTES: usize = 1024 * 1024;

/// Enriched workspace summary used by overview and workspace list views.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    #[serde(flatten)]
    pub workspace: aetherfs_cas::WorkspaceRecord,
    pub paths: aetherfs_workspace::WorkspacePaths,
    pub live_usage: Option<TreeUsageSummary>,
    pub work_usage: Option<TreeUsageSummary>,
    pub outputs_usage: Option<TreeUsageSummary>,
    pub snapshot_count: usize,
    pub artifact_count: usize,
    pub git_repos: Vec<DetectedGitRepo>,
    pub inherited_changes: Vec<InheritedChange>,
    pub workspace_repos: Vec<aetherfs_cas::WorkspaceRepoRecord>,
    pub managed: bool,
    pub active_session: Option<aetherfs_host::SessionMarker>,
    pub health: aetherfs_workspace::WorkspaceHealth,
    pub space_accounting: aetherfs_workspace::WorkspaceSpaceAccounting,
    #[serde(default)]
    pub shortcut_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectSummary {
    #[serde(flatten)]
    pub project: aetherfs_cas::ProjectRecord,
    pub repos_count: usize,
    pub repos: Vec<aetherfs_cas::ProjectRepoRecord>,
    pub workspace_count: usize,
}

#[derive(Debug, Deserialize)]
pub struct CheckpointBody {
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ArtifactVersionContentQuery {
    #[serde(default)]
    pub raw: Option<String>,
}

/// Metadata for a file discovered under `<ws>/outputs/` (published or unpublished).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputFileInfo {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub source_dir: String,
    pub query_path: String,
    pub size_bytes: u64,
    pub mime: String,
    pub kind: String,
    pub published: bool,
    pub title: Option<String>,
    pub artifact_kind: Option<String>,
    pub summary: Option<String>,
    pub artifact_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ArtifactQuery {
    pub path: String,
    #[serde(default)]
    pub raw: Option<String>,
    #[serde(default)]
    pub published: bool,
}

#[derive(Debug, Deserialize)]
pub struct CodeTreeQuery {
    #[serde(default)]
    pub compare: aetherfs_workspace::CodeComparison,
    #[serde(default)]
    pub changed_only: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CodeFileQuery {
    #[serde(default)]
    pub compare: aetherfs_workspace::CodeComparison,
    pub path: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct CodeMaterializeBody {
    #[serde(default)]
    pub open_in_finder: bool,
}

#[derive(Debug, Deserialize)]
pub struct DiffQuery {
    pub from: Option<String>,
    pub to: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct MaterializeBody {
    #[serde(default)]
    pub open_in_finder: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ApplyBody {
    #[serde(default)]
    pub mode: Option<String>,
    pub branch: Option<String>,
    pub target_dir: Option<PathBuf>,
    pub commit_message: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub allow_dirty: bool,
    #[serde(default)]
    pub delivery_id: Option<String>,
    #[serde(default)]
    pub plan_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ArtifactVersionQuery {
    pub path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DeliveryCreateBody {
    pub title: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub commit_message: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DeliveryApplyPreviewBody {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub target_dir: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
pub struct DeliveryApplyConfirmBody {
    pub plan_id: String,
}

#[derive(Debug, Deserialize)]
pub struct OpenBody {
    pub path: String,
    pub action: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct PickDirectoryBody {
    pub prompt: Option<String>,
    pub default_path: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PickFilesBody {
    pub prompt: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ImportInputsBody {
    pub source_paths: Vec<String>,
    #[serde(default)]
    pub target_dir: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteInputBody {
    pub rel_path: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct LaunchAgentBody {
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub binary_path: Option<String>,
    #[serde(default)]
    pub session_action: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub isolated_home: Option<bool>,
    pub build_cache: Option<bool>,
    #[serde(default)]
    pub allow_write: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FolderRootQuery {
    #[serde(default)]
    pub root: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct FolderFileQuery {
    #[serde(default)]
    pub root: Option<String>,
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct PromoteToDocsBody {
    pub rel_path: String,
    #[serde(default)]
    pub move_source: bool,
    #[serde(default, alias = "move")]
    pub move_alias: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct SpawnWorkspaceBody {
    #[serde(default)]
    pub mode: Option<String>,
    pub source_path: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub source_urls: Option<Vec<String>>,
    pub name: Option<String>,
    pub env: Option<String>,
    pub rev: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub include_local: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct CreateProjectBody {
    pub name: String,
    #[serde(default)]
    pub root_path: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub create_default_workspace: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ProjectRepoBody {
    #[serde(default)]
    pub rel_path: Option<String>,
    #[serde(default)]
    pub origin_path: Option<String>,
    #[serde(default)]
    pub origin_url: Option<String>,
    #[serde(default)]
    pub default_ref: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectRepoEditBody {
    rel_path: String,
    new_rel_path: Option<String>,
    default_ref: Option<String>,
    expected: Option<aetherfs_cas::ProjectRepoRecord>,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Debug, Deserialize)]
pub struct WorkspaceRepoBody {
    #[serde(default)]
    pub rel_path: Option<String>,
    #[serde(default)]
    pub origin_path: Option<String>,
    #[serde(default)]
    pub origin_url: Option<String>,
    #[serde(default)]
    pub rev: Option<String>,
    #[serde(default)]
    pub include_local: Option<bool>,
}

fn split_git_urls(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn urls_to_spawn_source(urls: Vec<String>, rev: Option<String>) -> Option<SpawnSource> {
    if urls.is_empty() {
        return None;
    }
    if urls.len() == 1 {
        let mut it = urls.into_iter();
        let url = it.next()?;
        return Some(SpawnSource::GitUrl { url, rev });
    }
    Some(SpawnSource::GitUrls { urls, rev })
}

pub(crate) fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" || trimmed.starts_with("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            let rest = trimmed.strip_prefix("~/").unwrap_or("");
            return if rest.is_empty() {
                PathBuf::from(home)
            } else {
                PathBuf::from(home).join(rest)
            };
        }
    }
    PathBuf::from(trimmed)
}

const PICK_FOLDER_SCRIPT: &str = "on run argv\n  set p to item 1 of argv\n  set d to item 2 of argv\n  try\n    activate\n  end try\n  POSIX path of (choose folder with prompt p default location (POSIX file d))\nend run";

pub(crate) async fn pick_directory(
    req: Request,
) -> Result<Json<Value>, Response> {
    let body = parse_optional_body::<PickDirectoryBody>(req).await?.unwrap_or_default();
    tokio::task::spawn_blocking(move || -> Result<Json<Value>, Response> {
        if let Ok(test_result) = std::env::var("AETHERFS_TEST_PICK_DIR_RESULT") {
            if test_result == "__CANCEL__" {
                return Ok(Json(json!({ "cancelled": true, "path": Value::Null })));
            }
            let cleaned = clean_picked_path(&test_result);
            return Ok(Json(json!({ "cancelled": false, "path": cleaned })));
        }

        let home_dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let default_dir = body
            .default_path
            .as_deref()
            .map(expand_tilde)
            .filter(|p| p.is_dir())
            .unwrap_or(home_dir);
        let default_str = default_dir.to_string_lossy().into_owned();
        let prompt_str = body
            .prompt
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| "选择工作区目录".to_string());

        let output = Command::new("/usr/bin/osascript")
            .arg("-e")
            .arg(PICK_FOLDER_SCRIPT)
            .arg("--")
            .arg(&prompt_str)
            .arg(&default_str)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| {
                error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "PICK_DIR_FAILED",
                    format!("无法启动系统目录选择器：{e}"),
                )
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("-128") || stderr.contains("User canceled") {
                return Ok(Json(json!({ "cancelled": true, "path": Value::Null })));
            }
            return Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "PICK_DIR_FAILED",
                stderr.trim().to_string(),
            ));
        }

        let raw = String::from_utf8_lossy(&output.stdout);
        let cleaned = clean_picked_path(&raw);
        Ok(Json(json!({ "cancelled": false, "path": cleaned })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

fn clean_picked_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) async fn spawn_workspace(
    State(home): State<AetherHome>,
    req: Request,
) -> Result<Json<Value>, Response> {
    let body = parse_optional_body::<SpawnWorkspaceBody>(req).await?.ok_or_else(|| {
        error_response(StatusCode::BAD_REQUEST, "INVALID_BODY", "请求体不能为空")
    })?;
    tokio::task::spawn_blocking(move || -> Result<Json<Value>, Response> {
        let rev = body
            .rev
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let is_git_mode = body.mode.as_deref() == Some("git");
        let project_id = body
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let include_local = body.include_local.unwrap_or(false);

        let urls_from_body: Vec<String> = if let Some(list) = &body.source_urls {
            list.iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        } else if let Some(raw) = body.source_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            split_git_urls(raw)
        } else {
            Vec::new()
        };

        let source_path_raw = body
            .source_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let source_from_urls = if !urls_from_body.is_empty() {
            urls_to_spawn_source(urls_from_body, rev.clone())
        } else if let Some(raw_path) = source_path_raw {
            let lines = split_git_urls(raw_path);
            if !lines.is_empty() && lines.iter().all(|l| is_git_url(l)) {
                urls_to_spawn_source(lines, rev.clone())
            } else {
                None
            }
        } else {
            None
        };

        let is_empty_source = source_from_urls.is_none() && source_path_raw.is_none();
        let source = if let Some(src) = source_from_urls {
            src
        } else if let Some(snap) = source_path_raw.filter(|s| s.starts_with("snap-") && !s.contains('/') && !Path::new(s).exists()) {
            if rev.is_some() || include_local {
                return Err(error_response(StatusCode::BAD_REQUEST, "INVALID_SNAPSHOT_SOURCE",
                    "A snapshot already specifies its contents".to_string()));
            }
            SpawnSource::Snapshot { snap_id: snap.to_owned() }
        } else if let Some(raw_path) = source_path_raw {
            let path = expand_tilde(raw_path);
            match fs::metadata(&path) {
                Ok(m) if m.is_dir() => (),
                Ok(_) => return Err(error_response(StatusCode::BAD_REQUEST,
                    "SOURCE_NOT_DIRECTORY", "Select a folder")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(error_response(
                    StatusCode::BAD_REQUEST, "SOURCE_NOT_FOUND", "Source folder does not exist")),
                Err(_) => return Err(error_response(StatusCode::BAD_REQUEST,
                    "SOURCE_UNREADABLE", "Unable to read source folder")),
            }
            if rev.is_some() || is_git_mode {
                SpawnSource::Git { repo_path: path, rev }
            } else {
                SpawnSource::Dir { source_dir: path }
            }
        } else {
            SpawnSource::Empty
        };

        let env = match body.env.as_deref().map(str::trim) {
            Some("none") => EnvMountSpec::None,
            None | Some("") => {
                if is_empty_source && project_id.is_none() { EnvMountSpec::None } else { EnvMountSpec::Auto }
            }
            Some("auto") => EnvMountSpec::Auto,
            Some(id) => EnvMountSpec::EnvId(id.to_string()),
        };

        let name = body.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let result = mgr
            .spawn(SpawnRequest {
                source,
                name,
                env,
                labels: Default::default(),
                ttl_days: None,
                no_scaffold: false,
                include_local,
                project_id,
            })
            .map_err(workspace_error_response)?;
        Ok(Json(json!({ "spawn": result })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) fn error_response(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> Response {
    let body = json!({
        "error": code,
        "message": message.into(),
    });
    (status, Json(body)).into_response()
}

pub(crate) fn workspace_error_response(err: WorkspaceError) -> Response {
    let status = match &err {
        WorkspaceError::NotFound(_) => StatusCode::NOT_FOUND,
        WorkspaceError::UsageError(_) | WorkspaceError::InvalidTemplateRef => StatusCode::BAD_REQUEST,
        WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. } => StatusCode::FORBIDDEN,
        WorkspaceError::PolicyRefusal { code: "WORKSPACE_DEHYDRATED" | "WORKSPACE_BUSY", .. } => {
            StatusCode::CONFLICT
        }
        WorkspaceError::PolicyRefusal { .. } => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let code = err.error_code();
    let message = match &err {
        WorkspaceError::PolicyRefusal { message, .. } => message.clone(),
        _ => err.to_string(),
    };
    let recovery = err.recovery();
    let next_command = err.next_command();
    let mut body = json!({
        "error": code,
        "code": code,
        "category": err.category(),
        "message": message,
    });
    if let Some(rec) = recovery {
        body["recovery"] = json!(rec);
    }
    if let Some(cmd) = next_command {
        body["next_command"] = json!(cmd);
    }
    (status, Json(body)).into_response()
}

fn view_error_response(err: ViewError) -> Response {
    match err {
        ViewError::Workspace(ws_err) => workspace_error_response(ws_err),
        ViewError::Cas(cas_err) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "CAS_ERROR",
            cas_err.to_string(),
        ),
        other => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            other.to_string(),
        ),
    }
}

fn summarize_detail(detail: &WorkspaceDetail) -> WorkspaceSummary {
    let active_session = aetherfs_host::read_live_session(&detail.paths.root)
        .filter(|s| s.ws_id == detail.workspace.ws_id);
    let managed = active_session.is_some();
    WorkspaceSummary {
        workspace: detail.workspace.clone(),
        paths: detail.paths.clone(),
        live_usage: detail.live_usage.clone(),
        work_usage: detail.work_usage.clone(),
        outputs_usage: detail.outputs_usage.clone(),
        snapshot_count: detail.snapshots.len(),
        artifact_count: detail.artifacts.len(),
        git_repos: detail.git_repos.clone(),
        inherited_changes: detail.inherited_changes.clone(),
        workspace_repos: detail.workspace_repos.clone(),
        managed,
        active_session,
        health: detail.health.clone(),
        space_accounting: detail.space_accounting.clone(),
        shortcut_path: detail.shortcut_path.clone(),
    }
}

fn build_project_summaries(
    mgr: &WorkspaceManager,
) -> Result<Vec<ProjectSummary>, WorkspaceError> {
    let projects = mgr.project_list()?;
    let all_ws = mgr.list_workspaces()?;
    let mut out = Vec::with_capacity(projects.len());
    for project in projects {
        let repos = mgr.store().db().list_project_repos(&project.project_id)?;
        let workspace_count = all_ws
            .iter()
            .filter(|w| {
                w.project_id.as_deref() == Some(project.project_id.as_str()) && w.state != "removed"
            })
            .count();
        out.push(ProjectSummary {
            project,
            repos_count: repos.len(),
            repos,
            workspace_count,
        });
    }
    Ok(out)
}

/// Bounded sidebar refresh: metadata and fixed paths only. Never walk the
/// work tree or run Git just because an idle browser tab is visible.
pub(crate) async fn activity(State(home): State<AetherHome>) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        use std::os::unix::fs::MetadataExt;
        let mgr = WorkspaceManager::open(home).map_err(workspace_error_response)?;
        let mut asset_revisions = std::collections::BTreeMap::new();
        let mut workspaces = Vec::new();
        for ws in mgr
            .list_active_workspaces()
            .map_err(workspace_error_response)?
        {
            let id = &ws.ws_id;
            let paths = mgr.workspace_paths(id).map_err(workspace_error_response)?;
            let session = aetherfs_host::read_live_session(&paths.root).filter(|s| &s.ws_id == id);
            let mut version = blake3::Hasher::new();
            version.update(ws.updated_at.as_bytes());
            if let Some(project) = &ws.project_id {
                if !asset_revisions.contains_key(project) {
                    let assets = mgr.list_project_assets(project).map_err(workspace_error_response)?;
                    let revision = blake3::hash(json!(assets).to_string().as_bytes());
                    asset_revisions.insert(project.clone(), revision);
                }
                version.update(asset_revisions[project].as_bytes());
            }
            for path in [
                "INDEX.md",
                "outputs",
                "work",
                "work/STATUS.md",
                "work/docs",
                "work/artifacts",
                "work/inputs",
                "work/.git/HEAD",
                "work/.git/index",
            ] {
                if let Ok(m) = paths.root.join(path).symlink_metadata() {
                    version.update(
                        format!("{path}:{}:{}:{}", m.ino(), m.mtime(), m.mtime_nsec()).as_bytes(),
                    );
                }
            }
            let mut value = json!(ws);
            value["revision"] = json!(version.finalize().to_hex().to_string());
            value["managed"] = json!(session.is_some());
            value["active_session"] = json!(session);
            value["health"] = json!({"dir_missing": ws.state=="active" && !paths.work.is_dir()});
            value["paths"] = json!(paths);
            workspaces.push(value);
        }
        Ok(Json(json!({
            "pending_deletions": mgr.store().db().project_deletions(None,true)
                .map_err(|e| view_error_response(ViewError::Cas(e)))?,
            "build": aetherfs_cas::BuildInfo::new(cfg!(feature = "dev-instance"),
                Some(mgr.store().db().schema_version().map_err(|e| view_error_response(ViewError::Cas(e)))?)),
            "workspaces": workspaces,
            "projects": build_project_summaries(&mgr).map_err(workspace_error_response)?,
            "shortcuts_dir": read_config(mgr.home()).shortcuts_dir,
            "effective_shortcuts_dir": external_shortcuts_dir(mgr.home())
        })))
    })
    .await
    .map_err(|e| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JOIN_ERROR",
            e.to_string(),
        )
    })?
}

pub(crate) async fn status(
    State(home): State<AetherHome>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || -> Result<Json<Value>, Response> {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let storage_stats = mgr.store().storage_stats().map_err(|e| {
            view_error_response(ViewError::Cas(e))
        })?;

        let mut workspaces = Vec::new();
        for ws in mgr.list_workspaces().map_err(workspace_error_response)? {
            let detail = mgr
                .workspace_detail(&ws.ws_id)
                .map_err(workspace_error_response)?;
            workspaces.push(summarize_detail(&detail));
        }
        let space_accounting = WorkspaceManager::summarize_space(&storage_stats,
            workspaces.iter().filter(|w| w.workspace.state != "removed").map(|w| &w.space_accounting));
        let env_bases = mgr.store().list_env_bases().map_err(|e| {
            view_error_response(ViewError::Cas(e))
        })?;
        let projects = build_project_summaries(&mgr).map_err(workspace_error_response)?;
        let shortcuts_dir = read_config(mgr.home()).shortcuts_dir;
        let effective_shortcuts_dir = external_shortcuts_dir(mgr.home());
        Ok(Json(json!({
            "storage_stats": storage_stats,
            "space_accounting": space_accounting,
            "workspaces": workspaces,
            "env_bases": env_bases,
            "projects": projects,
            "shortcuts_dir": shortcuts_dir,
            "effective_shortcuts_dir": effective_shortcuts_dir,
        })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

#[derive(Debug, Deserialize)]
pub struct ConfigUpdateBody {
    #[serde(default)]
    pub shortcuts_dir: Option<String>,
}

pub(crate) async fn get_config(
    State(home): State<AetherHome>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        let cfg = read_config(&home);
        let env_override = std::env::var_os("AETHERFS_SHORTCUTS_DIR")
            .is_some_and(|v| !v.is_empty());
        Ok::<Json<Value>, Response>(Json(json!({
            "home": home.root(),
            "config_path": config_path(&home),
            "shortcuts_dir": cfg.shortcuts_dir,
            "effective_shortcuts_dir": external_shortcuts_dir(&home),
            "default_shortcuts_dir": default_external_shortcuts_dir(&home),
            "env_override": env_override,
        })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn update_config(
    State(home): State<AetherHome>,
    body: axum::extract::Json<ConfigUpdateBody>,
) -> Result<Json<Value>, Response> {
    let body = body.0;
    tokio::task::spawn_blocking(move || {
        let new_dir = body
            .shortcuts_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let workspaces = mgr.list_workspaces().map_err(workspace_error_response)?;
        let upd = set_shortcuts_dir(mgr.home(), new_dir, &workspaces)
            .map_err(workspace_error_response)?;
        let env_override = std::env::var_os("AETHERFS_SHORTCUTS_DIR")
            .is_some_and(|v| !v.is_empty());
        let mut payload = serde_json::to_value(&upd).map_err(|e| {
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "JSON_ERROR", e.to_string())
        })?;
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "home".into(),
                json!(mgr.home().root()),
            );
            obj.insert(
                "default_shortcuts_dir".into(),
                json!(default_external_shortcuts_dir(mgr.home())),
            );
            obj.insert("env_override".into(), json!(env_override));
        }
        Ok(Json(payload))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn list_projects(
    State(home): State<AetherHome>,
) -> Result<Json<Vec<aetherfs_cas::ProjectRecord>>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.project_list().map_err(workspace_error_response).map(Json)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn create_project(
    State(home): State<AetherHome>,
    body: axum::extract::Json<CreateProjectBody>,
) -> Result<Json<aetherfs_workspace::ProjectDetail>, Response> {
    let body = body.0;
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let root_path = body
            .root_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(expand_tilde);
        mgr.project_create(CreateProjectRequest {
            name: body.name,
            root_path,
            description: body.description,
            create_default_workspace: body.create_default_workspace.unwrap_or(true),
        })
        .map(Json)
        .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn project_detail(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<aetherfs_workspace::ProjectDetail>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.project_show(&id)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

#[derive(Debug, Default, Deserialize)]
pub struct DeleteWorkspaceQuery {
    #[serde(default)]
    pub confirm: Option<String>,
    #[serde(default)]
    pub force: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DeleteProjectQuery {
    #[serde(default)]
    pub confirm: Option<String>,
    #[serde(default)]
    pub delete_workspaces: Option<String>,
    #[serde(default)]
    pub force: Option<String>,
}

fn query_flag_enabled(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes")
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MoveWorkspaceBody {
    to_project_id: String,
    from_project_id: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

pub(crate) async fn move_workspace(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<MoveWorkspaceBody>,
) -> Result<Json<aetherfs_workspace::WorkspaceMove>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(workspace_error_response)?;
        // A null source explicitly means "ungrouped", never unconditional.
        let source = body.from_project_id.as_deref().unwrap_or("");
        mgr.move_workspace(&id, &body.to_project_id, Some(source), body.dry_run)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn delete_workspace(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<DeleteWorkspaceQuery>,
) -> Result<Json<aetherfs_workspace::DeleteWorkspaceResult>, Response> {
    let force = query_flag_enabled(query.force.as_deref());
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.workspace_delete_checked(&id, force, query.confirm.as_deref())
            .map(Json)
            .map_err(|error| {
                if error.error_code() != "WORKSPACE_DELETE_COMMITTED" {
                    return workspace_error_response(error);
                }
                // A confirmed removal can still have pending physical cleanup.
                // The removed ID no longer has a valid preflight endpoint.
                let receipt = mgr.store().journals().and_then(|s| s.list()).ok()
                    .and_then(|entries| entries.into_iter()
                        .filter(|j| j.op == aetherfs_cas::JournalOp::DeleteWorkspace
                            && j.db_row_id.as_deref() == Some(&id))
                        .max_by(|a,b|a.updated_at.cmp(&b.updated_at)));
                let code = error.error_code();
                (StatusCode::CONFLICT, Json(json!({
                    "error": code, "code": code, "category":error.category(),
                    "message":error.to_string(), "next_command":"afs repair --json",
                    "ws_id":id, "operation_id": receipt.map(|entry|entry.op_id), "committed":true,
                }))).into_response()
            })
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn workspace_delete_preflight(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || -> Result<Json<Value>, Response> {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let mut preflight = mgr
            .workspace_delete_preflight(&id)
            .map_err(workspace_error_response)?;
        let paths = mgr.workspace_paths(&id).map_err(workspace_error_response)?;
        let running_session = if paths.root.is_dir() {
            aetherfs_host::read_live_session(&paths.root).filter(|s| s.ws_id == id)
        } else {
            None
        };
        if running_session.is_some() {
            preflight.busy = true;
            preflight.can_delete_directly = false;
            preflight.requires_force = false;
            preflight.blocked_reason = Some("WORKSPACE_BUSY".to_string());
        }

        let mut value = serde_json::to_value(&preflight)
            .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "SERIALIZE_ERROR", e.to_string()))?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert("running_session".to_string(), json!(running_session));
        }
        Ok(Json(value))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

#[derive(Deserialize)]
pub(crate) struct BatchesQuery {
    id: Option<String>,
    #[serde(default)]
    pending: bool,
}

pub(crate) async fn project_deletions(
    State(home): State<AetherHome>,
    Query(q): Query<BatchesQuery>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(workspace_error_response)?;
        let batches = mgr
            .store()
            .db()
            .project_deletions(q.id.as_deref(), q.pending)
            .map_err(|e| view_error_response(ViewError::Cas(e)))?;
        Ok(Json(json!({"batches":batches})))
    })
    .await
    .map_err(|e| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JOIN_ERROR",
            e.to_string(),
        )
    })?
}

pub(crate) async fn project_delete_preflight(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<DeleteProjectQuery>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(workspace_error_response)?;
        if query.delete_workspaces.is_some()
            && !query_flag_enabled(query.delete_workspaces.as_deref())
        {
            let detail = mgr
                .grouping_preflight(&id)
                .map_err(workspace_error_response)?;
            let children: Vec<_> = detail
                .workspaces
                .iter()
                .map(|w| json!({"ws_id":w.ws_id,"name":w.name}))
                .collect();
            return Ok(Json(json!({
                "delete_workspaces":false,"project_id":id,"name":detail.project.name,
                "workspaces":children,"repositories":detail.repos,"asset_count":detail.assets.len(),
                "can_delete_directly":detail.assets.is_empty(),"requires_force":false,"busy":false
            })));
        }
        let preflight = mgr
            .project_delete_preflight(&id)
            .map_err(workspace_error_response)?;
        Ok(Json(json!(preflight)))
    })
    .await
    .map_err(|e| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JOIN_ERROR",
            e.to_string(),
        )
    })?
}

pub(crate) async fn delete_project(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<DeleteProjectQuery>,
) -> Result<Json<aetherfs_workspace::DeleteProjectResult>, Response> {
    let delete_workspaces = query_flag_enabled(query.delete_workspaces.as_deref());
    let force = query_flag_enabled(query.force.as_deref());
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.project_delete_checked(&id, delete_workspaces, force, query.confirm.as_deref())
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn project_add_repo(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    body: axum::extract::Json<ProjectRepoBody>,
) -> Result<Json<aetherfs_workspace::ProjectDetail>, Response> {
    let body = body.0;
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let origin_url = body
            .origin_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                body.origin_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| is_git_url(s))
                    .map(str::to_string)
            });
        let origin = if origin_url.is_some() {
            PathBuf::new()
        } else {
            body.origin_path
                .as_deref()
                .map(expand_tilde)
                .unwrap_or_default()
        };
        mgr.project_add_repo(AddProjectRepoRequest {
            project_id: id.clone(),
            rel_path: body.rel_path.unwrap_or_default(),
            origin_path: origin,
            default_ref: body.default_ref,
            origin_url,
        })
        .map_err(workspace_error_response)?;
        mgr.project_show(&id)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn project_change_repo(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    method: axum::http::Method,
    Json(body): Json<ProjectRepoEditBody>,
) -> Result<Json<ProjectRepoChange>, Response> {
    let action = if method == axum::http::Method::DELETE {
        if body.new_rel_path.is_some() || body.default_ref.is_some() {
            return Err(workspace_error_response(WorkspaceError::UsageError(
                "Template removal does not accept a new path or ref.".into(),
            )));
        }
        ProjectRepoAction::Remove
    } else {
        ProjectRepoAction::Update {
            new_rel_path: body.new_rel_path,
            default_ref: body.default_ref,
        }
    };
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.project_change_repo(
            &id,
            &body.rel_path,
            action,
            body.expected.as_ref(),
            body.dry_run,
        )
        .map(Json)
        .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JOIN_ERROR",
            e.to_string(),
        )
    })?
}

pub(crate) async fn workspace_add_repo(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    body: axum::extract::Json<WorkspaceRepoBody>,
) -> Result<Json<aetherfs_cas::WorkspaceRepoRecord>, Response> {
    let body = body.0;
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let origin_url = body
            .origin_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                body.origin_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| is_git_url(s))
                    .map(str::to_string)
            });
        let origin = if origin_url.is_some() {
            PathBuf::new()
        } else {
            body.origin_path
                .as_deref()
                .map(expand_tilde)
                .unwrap_or_default()
        };
        mgr.workspace_add_repo(AddWorkspaceRepoRequest {
            ws_id: id,
            rel_path: body.rel_path.unwrap_or_default(),
            origin_path: origin,
            rev: body.rev,
            include_local: body.include_local.unwrap_or(false),
            origin_url,
        })
        .map(Json)
        .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn list_workspaces(
    State(home): State<AetherHome>,
) -> Result<Json<Vec<WorkspaceSummary>>, Response> {
    tokio::task::spawn_blocking(move || -> Result<Json<Vec<WorkspaceSummary>>, Response> {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let mut out = Vec::new();
        for ws in mgr.list_workspaces().map_err(workspace_error_response)? {
            let detail = mgr
                .workspace_detail(&ws.ws_id)
                .map_err(workspace_error_response)?;
            out.push(summarize_detail(&detail));
        }
        Ok(Json(out))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn workspace_detail(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || -> Result<Json<Value>, Response> {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.get_workspace(&id).map_err(workspace_error_response)?;
        let detail = mgr
            .workspace_detail(&id)
            .map_err(workspace_error_response)?;
        let index_md = mgr.index_from_detail(&detail, None);
        let project_assets = detail.workspace.project_id.as_deref()
            .map(|id| mgr.list_project_assets(id)).transpose().map_err(workspace_error_response)?
            .unwrap_or_default();
        let deliverables = mgr
            .list_deliverable_files(&id)
            .map_err(workspace_error_response)?;
        let outputs_files = build_deliverable_infos(&deliverables, &detail);
        let repo_changes = build_repo_changes(&mgr, &detail);

        let work_dir = &detail.paths.work;
        let status_md = read_capped_text(&work_dir.join("STATUS.md"), 256 * 1024);
        let agents_md_exists = work_dir.join("AGENTS.md").is_file();
        let active_session = aetherfs_host::read_live_session(&detail.paths.root)
            .filter(|s| s.ws_id == id);
        let managed = active_session.is_some();

        Ok(Json(json!({
            "detail": detail,
            "index_md": index_md,
            "project_assets": project_assets,
            "outputs_files": outputs_files,
            "deliverables_files": outputs_files,
            "artifact_review": mgr.artifact_review_for_files(&id, deliverables).map_err(workspace_error_response)?,
            "status_md": status_md,
            "agents_md_exists": agents_md_exists,
            "managed": managed,
            "active_session": active_session,
            "repo_changes": repo_changes,
        })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

fn build_repo_changes(mgr: &WorkspaceManager, detail: &WorkspaceDetail) -> Vec<Value> {
    if detail.workspace.state != "active" || !detail.paths.work.is_dir() {
        return Vec::new();
    }
    let mut repos = std::collections::BTreeMap::new();
    for binding in &detail.workspace_repos {
        repos.insert(binding.rel_path.as_str(), Some(binding));
    }
    for repo in &detail.git_repos {
        repos.entry(repo.rel_path.as_str()).or_insert(None);
    }
    if repos.is_empty() && detail.paths.work.join(".git").is_dir() {
        repos.insert(".", None);
    }
    let latest = mgr.latest_code_delivery(&detail.workspace.ws_id);
    let delivery = latest.as_ref().ok().and_then(|d| d.as_ref());
    // Only completed Git plans prove the destination. A preview, an export
    // or a matching branch name is not evidence of a merge.
    let mut destinations = std::collections::HashMap::new();
    if let Some(d) = delivery {
        let mut applied: Vec<_> = d.plans.iter().filter(|p| p.mode=="git" && matches!(p.status.as_str(), "applied" | "completed")).collect();
        applied.sort_by(|a,b| b.updated_at.cmp(&a.updated_at).then_with(||b.plan_id.cmp(&a.plan_id)));
        for plan in applied {
            for dest in d.git_destinations(plan) {
                destinations.entry(dest.rel_path.clone()).or_insert(dest);
            }
        }
    }
    repos.into_iter().map(|(rel_path, binding)| {
            let base_commit = binding.map(|b| &b.base_commit)
                .or_else(|| detail.workspace.base_commit.as_ref().filter(|_| rel_path == "."));
            let origin_path = binding.map(|b| b.origin_path.as_str()).unwrap_or_else(|| {
                if rel_path == "." { &detail.workspace.origin_path } else { "" }
            });
            let base_ref = binding.and_then(|b| b.base_ref.as_deref());
            let env_id = binding.and_then(|b| b.env_id.as_deref());
            let dir = if rel_path == "." {
                detail.paths.work.clone()
            } else {
                detail.paths.work.join(rel_path)
            };
            let is_git = dir.join(".git").exists();
            let mut head_commit: Option<String> = None;
            let mut commits_ahead: i64 = 0;
            let mut changes = Vec::new();
            let mut dirty_count = 0;
            if is_git {
                let git = |args: &[&str]| {
                    let out = Command::new("git").current_dir(&dir)
                        .args(["-c","core.hooksPath=/dev/null","-c","core.fsmonitor=false"])
                        .args(args).env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_OPTIONAL_LOCKS","0")
                        .env_remove("GIT_DIR").env_remove("GIT_WORK_TREE").env_remove("GIT_INDEX_FILE")
                        .output().ok()?;
                    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
                };
                head_commit = git(&["rev-parse", "HEAD"]);
                if let Some(base) = base_commit.map(String::as_str).filter(|s| !s.is_empty()) {
                    commits_ahead = git(&["rev-list", "--count", &format!("{base}..HEAD")])
                        .and_then(|v| v.parse().ok()).unwrap_or(0);
                }
                let dirty = aetherfs_workspace::git_change_status_map(&dir, None);
                dirty_count = dirty.len();
                let map = aetherfs_workspace::git_change_status_map(&dir, base_commit.map(String::as_str));
                let mut files: Vec<_> = map.into_iter().collect();
                files.sort_by(|a, b| a.0.cmp(&b.0));
                for (path, status) in files {
                    let work_path = if rel_path == "." { path.clone() } else { format!("{rel_path}/{path}") };
                    changes.push(json!({"path":work_path, "status":status, "uncommitted":dirty.contains_key(&path)}));
                }
            }
            let changed_files = changes.len();
            let frozen = delivery.and_then(|d| d.repos.iter().find(|r| r.rel_path == rel_path));
            let (since_delivery_files, comparison_unavailable) = match (delivery, frozen) {
                // A clean checkout at the exact frozen commit needs no second Git diff.
                (_, Some(r)) if is_git && dirty_count == 0 && head_commit.as_ref() == Some(&r.candidate_commit) => (Some(0), false),
                (Some(d), Some(_)) if is_git => match mgr.count_changes_since_delivery(&dir, rel_path, d) {
                    Ok(Some(count)) => (Some(count), false),
                    _ => (None, true),
                },
                _ => (None, latest.is_err() || frozen.is_some()),
            };
            let destination = destinations.get(rel_path)
                .filter(|dest| dest.origin_path == origin_path);
            json!({
                "rel_path": rel_path,
                "origin_path": origin_path,
                "base_commit": base_commit,
                "base_ref": base_ref,
                "env_id": env_id,
                "head_commit": head_commit,
                "commits_ahead": commits_ahead,
                "changed_files": changed_files,
                "uncommitted_files": dirty_count,
                "since_delivery_files": since_delivery_files,
                "delivery_id": frozen.map(|r| &r.delivery_id),
                "delivery_commit": frozen.map(|r| &r.candidate_commit),
                "main_status": destination.map(|d| d.main_status),
                "tree_status": destination.map(|d| d.tree_status),
                "branch_status": destination.map(|d| d.branch_status),
                "target_branch": destination.map(|d| &d.target_branch),
                "checked_at": destination.and_then(|d| d.checked_at.as_ref()),
                "comparison_unavailable": comparison_unavailable,
                "changes": changes,
                "inherited_local": repos_inherited_local(detail, rel_path),
                "is_git": is_git,
            })
        })
        .collect()
}

/// Match only repository identity AND baseline. A shared path is a review
/// hint, never a merge verdict. Called on demand, outside the idle poll.
pub(crate) async fn overlaps(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(workspace_error_response)?;
        let current = mgr.get_workspace(&id).map_err(workspace_error_response)?;
        let bindings = |ws: &str| {
            mgr.store()
                .db()
                .list_workspace_repos(ws)
                .map_err(|err| workspace_error_response(err.into()))
        };
        let own = bindings(&id)?;
        let mut rows = vec![];
        for other in mgr
            .list_active_workspaces()
            .map_err(workspace_error_response)?
        {
            if other.ws_id == id
                || other.state != "active"
                || other.project_id != current.project_id
            {
                continue;
            }
            for repo in bindings(&other.ws_id)? {
                if repo.origin_path.is_empty() || repo.base_commit.is_empty() {
                    continue;
                }
                let Some(here) = own.iter().find(|r| {
                    r.origin_path == repo.origin_path && r.base_commit == repo.base_commit
                }) else {
                    continue;
                };
                let work = mgr
                    .workspace_paths(&other.ws_id)
                    .map_err(workspace_error_response)?
                    .work;
                // The home itself may use a volume alias (/var, /tmp or a
                // user shortcut). Resolve both sides, keeping work/ a real root.
                if !work.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    continue;
                }
                let Ok(root) = work.canonicalize() else {
                    continue;
                };
                let dir = root.join(&repo.rel_path);
                if !dir
                    .join(".git")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
                    || !dir.canonicalize().is_ok_and(|p| p.starts_with(&root))
                {
                    continue;
                }
                let changes =
                    aetherfs_workspace::git_change_status_map(&dir, Some(&repo.base_commit));
                for name in changes.keys() {
                    let path = |rel: &str| {
                        if rel == "." {
                            name.clone()
                        } else {
                            format!("{rel}/{name}")
                        }
                    };
                    rows.push(
                        json!({"path":path(&here.rel_path), "other_path":path(&repo.rel_path),
                        "ws_id":other.ws_id,"name":other.name,"base_commit":repo.base_commit}),
                    );
                }
            }
        }
        Ok(Json(json!({"ws_id":id, "peers":rows})))
    })
    .await
    .map_err(|e| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JOIN_ERROR",
            e.to_string(),
        )
    })?
}

fn repos_inherited_local(detail: &WorkspaceDetail, rel_path: &str) -> bool {
    detail
        .workspace_repos
        .iter()
        .find(|b| b.rel_path == rel_path)
        .map(|b| b.inherited_local)
        .unwrap_or(detail.workspace.include_local)
}

pub(crate) async fn workspace_context(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<aetherfs_host::WorkspaceContext>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| {
            workspace_error_response(WorkspaceError::from(e))
        })?;
        let ctx = aetherfs_host::build_workspace_context(&mgr, &id, None).map_err(|e| match e {
            aetherfs_host::HostError::Workspace(ws_err) => workspace_error_response(ws_err),
            aetherfs_host::HostError::Cas(cas_err) => view_error_response(ViewError::Cas(cas_err)),
            other => error_response(StatusCode::INTERNAL_SERVER_ERROR, &other.code(), other.to_string()),
        })?;
        Ok(Json(ctx))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

fn read_capped_text(path: &Path, cap: u64) -> Option<String> {
    use std::io::Read;
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut buf = Vec::with_capacity(meta.len().min(cap) as usize);
    let f = fs::File::open(path).ok()?;
    f.take(cap).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn build_deliverable_infos(
    files: &[aetherfs_workspace::DeliverableFileInfo],
    detail: &WorkspaceDetail,
) -> Vec<OutputFileInfo> {
    files
        .iter()
        .map(|f| {
            let art = detail.artifacts.iter().find(|a| a.rel_path == f.rel_path);
            let mime = mime_for_path(Path::new(&f.rel_path));
            let kind = kind_for_path(Path::new(&f.rel_path), mime).to_string();
            let query_path = if f.source_dir == "artifacts" {
                format!("artifacts/{}", f.rel_path)
            } else {
                format!("outputs/{}", f.rel_path)
            };
            OutputFileInfo {
                rel_path: f.rel_path.clone(),
                abs_path: f.abs_path.clone(),
                source_dir: f.source_dir.clone(),
                query_path,
                size_bytes: f.size_bytes,
                mime: mime.to_string(),
                kind,
                published: f.published,
                title: art.and_then(|a| a.title.clone()),
                artifact_kind: art.map(|a| a.kind.clone()),
                summary: art.and_then(|a| a.summary.clone()),
                artifact_id: art.map(|a| a.artifact_id.clone()),
            }
        })
        .collect()
}

fn mime_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "md" | "markdown" => "text/markdown",
        "json" | "jsonl" => "application/json",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "ts" | "tsx" => "text/typescript",
        "rs" => "text/x-rust",
        "py" => "text/x-python",
        "sh" | "zsh" => "text/x-shellscript",
        "toml" => "text/x-toml",
        "yaml" | "yml" => "text/yaml",
        "csv" => "text/csv",
        "txt" | "log" => "text/plain",
        _ => "application/octet-stream",
    }
}

fn kind_for_path(path: &Path, mime: &str) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "md" | "markdown" => "markdown",
        "json" | "jsonl" => "json",
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" => "image",
        "rs" | "py" | "js" | "mjs" | "ts" | "tsx" | "c" | "h" | "cpp" | "hpp" | "go" | "java"
        | "rb" | "sh" | "zsh" | "bash" | "css" | "html" | "htm" | "toml" | "yaml" | "yml"
        | "xml" | "sql" | "swift" | "kt" | "lua" | "vue" | "jsx" => "code",
        _ if mime.starts_with("text/") => "code",
        _ => "binary",
    }
}

pub(crate) async fn artifact_content(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ArtifactQuery>,
) -> Result<Response, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.get_workspace(&id).map_err(workspace_error_response)?;
        let canonical_file = if query.published {
            mgr.published_file(&id, &query.path).map_err(workspace_error_response)?
                .ok_or_else(|| error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "No published version".to_string()))?
        } else {
            mgr.resolve_deliverable_path(&id, &query.path).map_err(workspace_error_response)?
        };
        let meta = fs::metadata(&canonical_file).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                error_response(StatusCode::NOT_FOUND, "NOT_FOUND", e.to_string())
            } else {
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string())
            }
        })?;
        if !meta.is_file() {
            return Err(error_response(
                StatusCode::BAD_REQUEST,
                "NOT_A_FILE",
                "requested path is not a regular file",
            ));
        }

        let is_raw = matches!(query.raw.as_deref(), Some("1") | Some("true"));
        if is_raw {
            let bytes = fs::read(&canonical_file).map_err(|e| {
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string())
            })?;
            let mime = mime_for_path(Path::new(&query.path));
            let hv = HeaderValue::from_str(mime)
                .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
            return Ok((StatusCode::OK, [(header::CONTENT_TYPE, hv)], bytes).into_response());
        }

        let mime = mime_for_path(Path::new(&query.path));
        let mut kind = kind_for_path(Path::new(&query.path), mime);
        let size_bytes = meta.len();
        let truncated = size_bytes > MAX_PREVIEW_BYTES as u64;
        let content = if kind == "binary" || kind == "image" {
            None
        } else {
            let bytes = fs::read(&canonical_file).map_err(|e| {
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string())
            })?;
            if bytes.iter().take(8192).any(|&b| b == 0) {
                kind = "binary";
                None
            } else {
                let slice = &bytes[..bytes.len().min(MAX_PREVIEW_BYTES)];
                Some(String::from_utf8_lossy(slice).into_owned())
            }
        };
        let body = serde_json::to_vec(&json!({
            "rel_path": query.path,
            "mime": mime,
            "kind": kind,
            "size_bytes": size_bytes,
            "content": content,
            "truncated": truncated,
        }))
        .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JSON_ERROR", e.to_string()))?;
        let hv = HeaderValue::from_static("application/json");
        Ok((StatusCode::OK, [(header::CONTENT_TYPE, hv)], body).into_response())
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn diff(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<DiffQuery>,
) -> Result<Json<aetherfs_workspace::DiffReport>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.diff(&id, query.from.as_deref(), query.to.as_deref())
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}


async fn parse_optional_body<T: serde::de::DeserializeOwned>(req: Request) -> Result<Option<T>, Response> {
    let bytes = to_bytes(req.into_body(), 1024 * 1024)
        .await
        .map_err(|e| error_response(StatusCode::BAD_REQUEST, "INVALID_BODY", e.to_string()))?;
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(None);
    }
    serde_json::from_slice::<T>(&bytes)
        .map(Some)
        .map_err(|e| error_response(StatusCode::BAD_REQUEST, "INVALID_JSON", e.to_string()))
}

pub(crate) async fn rollback_history(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(e.into()))?;
        let entries = mgr
            .rollback_history(&id)
            .map_err(workspace_error_response)?;
        Ok(Json(json!({"ws_id":id,"rollbacks":entries})))
    })
    .await
    .map_err(|e| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JOIN_ERROR",
            e.to_string(),
        )
    })?
}

pub(crate) async fn rollback_preview(
    State(home): State<AetherHome>,
    AxumPath((id, snap)): AxumPath<(String, String)>,
) -> Result<Json<aetherfs_workspace::RollbackPreview>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(e.into()))?;
        mgr.rollback_preview(&id, &snap)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JOIN_ERROR",
            e.to_string(),
        )
    })?
}

#[derive(Deserialize)]
pub(crate) struct RollbackBody {
    confirmation: String,
}

pub(crate) async fn rollback_confirm(
    State(home): State<AetherHome>,
    AxumPath((id, snap)): AxumPath<(String, String)>,
    Json(body): Json<RollbackBody>,
) -> Result<Json<aetherfs_workspace::RollbackResult>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(e.into()))?;
        mgr.rollback_checked(&id, &snap, Some(&body.confirmation))
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| {
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "JOIN_ERROR",
            e.to_string(),
        )
    })?
}

pub(crate) async fn materialize_snapshot(
    State(home): State<AetherHome>,
    AxumPath((id, snap_id)): AxumPath<(String, String)>,
    req: Request,
) -> Result<Json<Value>, Response> {
    let body = parse_optional_body::<MaterializeBody>(req).await?;
    let open_in_finder = body.map(|b| b.open_in_finder).unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let path = mgr
            .materialize_snapshot_readonly(&id, &snap_id)
            .map_err(workspace_error_response)?;
        if open_in_finder {
            spawn_detached("open", &[path.as_os_str()])?;
        }
        Ok(Json(json!({
            "path": path,
            "ws_id": id,
            "snap_id": snap_id,
        })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn code_view_tree(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<CodeTreeQuery>,
) -> Result<Json<aetherfs_workspace::CodeViewTree>, Response> {
    let changed_only = matches!(query.changed_only.as_deref(), Some("1") | Some("true"));
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.code_view_tree_compared(&id, changed_only, query.compare)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn code_view_file(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<CodeFileQuery>,
) -> Result<Json<aetherfs_workspace::CodeViewFile>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.code_view_file_compared(&id, &query.path, query.compare)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn code_view_materialize(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Result<Json<Value>, Response> {
    let body = parse_optional_body::<CodeMaterializeBody>(req).await?;
    let open_in_finder = body.map(|b| b.open_in_finder).unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let result = mgr
            .materialize_code_view_readonly(&id)
            .map_err(workspace_error_response)?;
        if open_in_finder {
            spawn_detached("open", &[result.path.as_os_str()])?;
        }
        Ok(Json(json!({
            "ws_id": result.ws_id,
            "path": result.path,
            "file_count": result.file_count,
        })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

fn build_apply_request(id: String, body: ApplyBody, dry_run: bool) -> ApplyRequest {
    let mode = match body.mode.as_deref() {
        Some("git") => ApplyMode::Git,
        Some("directory") => ApplyMode::Directory,
        _ => ApplyMode::Auto,
    };
    ApplyRequest {
        ws_id: id,
        mode,
        target_dir: body.target_dir,
        branch: body.branch,
        commit_message: body.commit_message,
        patch_out: None,
        dry_run,
        force: body.force,
        allow_dirty: body.allow_dirty,
    }
}

pub(crate) async fn apply_preview(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Result<Json<aetherfs_workspace::ApplyReport>, Response> {
    let body = parse_optional_body::<ApplyBody>(req).await?.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let req = build_apply_request(id, body, true);
        mgr.apply(req).map(Json).map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn apply_confirm(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Result<Response, Response> {
    let body = parse_optional_body::<ApplyBody>(req).await?.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        if let (Some(delivery_id), Some(plan_id)) = (body.delivery_id.as_deref(), body.plan_id.as_deref()) {
            let res = mgr
                .apply_delivery_confirm(delivery_id, plan_id)
                .map_err(workspace_error_response)?;
            return Ok(Json(serde_json::to_value(res).unwrap_or(Value::Null)).into_response());
        }
        let req = build_apply_request(id, body, false);
        mgr.apply(req)
            .map(|r| Json(r).into_response())
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn artifact_versions(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<ArtifactVersionQuery>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let versions = mgr
            .list_artifact_versions(&id, query.path.as_deref())
            .map_err(workspace_error_response)?;
        Ok(Json(json!({ "count": versions.len(), "versions": versions })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn create_checkpoint(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Result<Json<aetherfs_workspace::CheckpointResult>, Response> {
    let body = parse_optional_body::<CheckpointBody>(req).await?.unwrap_or(CheckpointBody { message: None });
    let message = body
        .message
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.checkpoint(&id, message)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn artifact_version_content(
    State(home): State<AetherHome>,
    AxumPath((id, version_id)): AxumPath<(String, String)>,
    Query(query): Query<ArtifactVersionContentQuery>,
) -> Result<Response, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let canonical_file = mgr
            .published_version_file(&id, &version_id)
            .map_err(workspace_error_response)?;
        let versions = mgr
            .list_artifact_versions(&id, None)
            .map_err(workspace_error_response)?;
        let rec = versions
            .into_iter()
            .find(|v| v.version_id == version_id)
            .ok_or_else(|| error_response(StatusCode::NOT_FOUND, "NOT_FOUND", "artifact version metadata missing"))?;

        let is_raw = matches!(query.raw.as_deref(), Some("1") | Some("true"));
        let mime = mime_for_path(Path::new(&rec.rel_path));
        if is_raw {
            let bytes = fs::read(&canonical_file).map_err(|e| {
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string())
            })?;
            let hv = HeaderValue::from_str(mime)
                .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
            return Ok((
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, hv),
                    (header::CACHE_CONTROL, HeaderValue::from_static("private, immutable, max-age=31536000")),
                    (header::HeaderName::from_static("x-artifact-version-id"), HeaderValue::from_str(&version_id).unwrap_or_else(|_| HeaderValue::from_static("unknown"))),
                    (header::HeaderName::from_static("x-artifact-published"), HeaderValue::from_static("true")),
                ],
                bytes,
            )
                .into_response());
        }

        let meta = fs::metadata(&canonical_file).map_err(|e| {
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string())
        })?;
        let mut kind = kind_for_path(Path::new(&rec.rel_path), mime);
        let size_bytes = meta.len();
        let truncated = size_bytes > MAX_PREVIEW_BYTES as u64;
        let content = if kind == "binary" || kind == "image" {
            None
        } else {
            let bytes = fs::read(&canonical_file).map_err(|e| {
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string())
            })?;
            if bytes.iter().take(8192).any(|&b| b == 0) {
                kind = "binary";
                None
            } else {
                let slice = &bytes[..bytes.len().min(MAX_PREVIEW_BYTES)];
                Some(String::from_utf8_lossy(slice).into_owned())
            }
        };
        Ok((
            StatusCode::OK,
            [(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))],
            serde_json::to_vec(&json!({
                "version_id": rec.version_id,
                "version_num": rec.version_num,
                "ws_id": rec.ws_id,
                "rel_path": rec.rel_path,
                "title": rec.title,
                "kind_label": rec.kind,
                "blob_hash": rec.blob_hash,
                "created_at": rec.created_at,
                "mime": mime,
                "kind": kind,
                "size_bytes": size_bytes,
                "content": content,
                "truncated": truncated,
                "published": true,
            }))
            .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JSON_ERROR", e.to_string()))?,
        )
            .into_response())
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn list_workspace_deliveries(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let deliveries = mgr.delivery_list(Some(&id)).map_err(workspace_error_response)?;
        crate::delivery_status::list(mgr.store().db(), &id, &deliveries)
            .map(Json).map_err(|e| workspace_error_response(e.into()))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn create_workspace_delivery(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Result<Json<Value>, Response> {
    let body = parse_optional_body::<DeliveryCreateBody>(req)
        .await?
        .ok_or_else(|| error_response(StatusCode::BAD_REQUEST, "INVALID_BODY", "request body required"))?;
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.delivery_create(DeliveryCreateRequest {
            ws_id: id,
            title: body.title,
            summary: body.summary,
            evidence: body.evidence,
            commit_message: body.commit_message,
            branch: body.branch,
        })
        .map(crate::delivery_status::detail).map(Json)
        .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RevokeDeliveryBody {
    ws_id: String,
}

pub(crate) async fn revoke_delivery(
    State(home): State<AetherHome>,
    AxumPath(delivery_id): AxumPath<String>,
    Json(body): Json<RevokeDeliveryBody>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(workspace_error_response)?;
        let record = mgr.delivery_revoke(&delivery_id, Some(&body.ws_id))
            .map_err(workspace_error_response)?;
        Ok(Json(json!({"delivery": record, "revoked": true})))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn get_delivery_detail(
    State(home): State<AetherHome>,
    AxumPath(delivery_id): AxumPath<String>,
) -> Result<Json<Value>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.delivery_show(&delivery_id).map(crate::delivery_status::detail).map(Json).map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn delivery_apply_preview(
    State(home): State<AetherHome>,
    AxumPath(delivery_id): AxumPath<String>,
    req: Request,
) -> Result<Json<aetherfs_workspace::DeliveryApplyPlanReport>, Response> {
    let body = parse_optional_body::<DeliveryApplyPreviewBody>(req).await?.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id,
            branch: body.branch,
            target_dir: body.target_dir,
        })
        .map(Json)
        .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn delivery_apply_confirm(
    State(home): State<AetherHome>,
    AxumPath(delivery_id): AxumPath<String>,
    req: Request,
) -> Result<Json<aetherfs_workspace::DeliveryApplyResult>, Response> {
    let body = parse_optional_body::<DeliveryApplyConfirmBody>(req)
        .await?
        .ok_or_else(|| error_response(StatusCode::BAD_REQUEST, "INVALID_BODY", "plan_id required"))?;
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.apply_delivery_confirm(&delivery_id, &body.plan_id)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn delivery_code_view_tree(
    State(home): State<AetherHome>,
    AxumPath(delivery_id): AxumPath<String>,
    Query(query): Query<CodeTreeQuery>,
) -> Result<Json<aetherfs_workspace::CodeViewTree>, Response> {
    let changed_only = matches!(query.changed_only.as_deref(), Some("1") | Some("true"));
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.code_view_tree_for_delivery(&delivery_id, changed_only)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn delivery_code_view_file(
    State(home): State<AetherHome>,
    AxumPath(delivery_id): AxumPath<String>,
    Query(query): Query<CodeFileQuery>,
) -> Result<Json<aetherfs_workspace::CodeViewFile>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.code_view_file_for_delivery(&delivery_id, &query.path)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn delivery_code_view_materialize(
    State(home): State<AetherHome>,
    AxumPath(delivery_id): AxumPath<String>,
    req: Request,
) -> Result<Json<Value>, Response> {
    let body = parse_optional_body::<CodeMaterializeBody>(req).await?;
    let open_in_finder = body.map(|b| b.open_in_finder).unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let result = mgr
            .materialize_code_view_for_delivery(&delivery_id)
            .map_err(workspace_error_response)?;
        if open_in_finder {
            spawn_detached("open", &[result.path.as_os_str()])?;
        }
        Ok(Json(json!({
            "ws_id": result.ws_id,
            "delivery_id": delivery_id,
            "path": result.path,
            "file_count": result.file_count,
        })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

fn canonical_allowed_roots(home: &AetherHome) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut dirs = vec![home.workspaces_dir(), home.views_dir(), home.root().join("links")];
    if let Some(ext) = aetherfs_workspace::links::external_shortcuts_dir(home) {
        if ext.exists() {
            dirs.push(ext);
        }
    }
    for dir in dirs {
        if let Ok(canon) = fs::canonicalize(&dir) {
            roots.push(canon);
        } else {
            roots.push(dir);
        }
    }
    roots
}

fn spawn_detached(program: &str, args: &[&std::ffi::OsStr]) -> Result<(), Response> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "OPEN_FAILED", e.to_string()))
}

pub(crate) async fn open_path(
    State(home): State<AetherHome>,
    body: axum::extract::Json<OpenBody>,
) -> Result<Json<Value>, Response> {
    let body = body.0;
    tokio::task::spawn_blocking(move || open_path_sync(home, body))
        .await
        .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

fn open_path_sync(home: AetherHome, body: OpenBody) -> Result<Json<Value>, Response> {
    if !matches!(body.action.as_str(), "finder" | "quicklook" | "open") {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_ACTION",
            "action must be one of finder, quicklook, open",
        ));
    }
    if body.path.trim().is_empty() || body.path.contains('\0') {
        return Err(error_response(StatusCode::BAD_REQUEST, "INVALID_PATH", "path must not be empty"));
    }
    let roots = canonical_allowed_roots(&home);
    let raw = PathBuf::from(&body.path);
    if !raw.is_absolute()
        || raw.components().any(|c| matches!(c, Component::ParentDir))
        || !roots.iter().any(|root| raw.starts_with(root))
    {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "PATH_ESCAPE",
            "path must be inside <home>/workspaces/ or <home>/views/",
        ));
    }
    let canonical = fs::canonicalize(&raw).map_err(|e| {
        error_response(
            StatusCode::FORBIDDEN,
            "PATH_ESCAPE",
            format!("path cannot be resolved inside allowed roots: {e}"),
        )
    })?;
    let allowed = roots.iter().any(|root| canonical.starts_with(root));
    if !allowed {
        return Err(error_response(
            StatusCode::FORBIDDEN,
            "PATH_ESCAPE",
            "path must resolve inside <home>/workspaces/ or <home>/views/",
        ));
    }

    match body.action.as_str() {
        "finder" => {
            if canonical.is_dir() {
                spawn_detached("open", &[canonical.as_os_str()])?;
            } else {
                spawn_detached("open", &[std::ffi::OsStr::new("-R"), canonical.as_os_str()])?;
            }
        }
        "quicklook" => {
            spawn_detached(
                "qlmanage",
                &[
                    std::ffi::OsStr::new("-p"),
                    canonical.as_os_str(),
                ],
            )?;
        }
        _ => {
            spawn_detached("open", &[canonical.as_os_str()])?;
        }
    }

    Ok(Json(json!({
        "ok": true,
        "path": canonical,
        "action": body.action,
    })))
}

pub(crate) async fn launch_agent(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Result<Json<Value>, Response> {
    let body = parse_optional_body::<LaunchAgentBody>(req)
        .await?
        .unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        let params = crate::agents::LaunchAgentParams {
            agent: body.agent,
            mode: body.mode,
            binary_path: body.binary_path,
            session_action: body.session_action,
            session_id: body.session_id,
            isolated_home: body.isolated_home,
            build_cache: body.build_cache,
            allow_write: body.allow_write,
        };
        crate::agents::launch_agent_for_workspace(home, &id, params).map(Json).map_err(|(status, body)| {
            let code = body.get("error").and_then(Value::as_str).unwrap_or("INTERNAL_ERROR").to_string();
            let msg = body.get("message").and_then(Value::as_str).unwrap_or("request failed").to_string();
            let status_code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            if let Some(mut map) = body.as_object().cloned() {
                map.entry("code".to_string()).or_insert_with(|| Value::String(code.clone()));
                return (status_code, Json(Value::Object(map))).into_response();
            }
            error_response(status_code, &code, msg)
        })
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn list_agents() -> Json<crate::agents::AgentsDiscovery> {
    tokio::task::spawn_blocking(|| crate::agents::detect_installed_agents())
        .await
        .map(Json)
        .unwrap_or_else(|_| Json(crate::agents::AgentsDiscovery { agents: Vec::new() }))
}

pub(crate) async fn workspace_sessions(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<crate::agents::WorkspaceSessionsResponse>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.get_workspace(&id).map_err(workspace_error_response)?;
        let work_dir = mgr.ensure_work_dir_present(&id).map_err(workspace_error_response)?;
        Ok(Json(crate::agents::discover_sessions_for_work_dir(&id, &work_dir)))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

fn folder_root_or_default(root: Option<String>) -> String {
    root.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("docs")
        .to_string()
}

pub(crate) async fn workspace_folder_tree(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<FolderRootQuery>,
) -> Result<Json<aetherfs_workspace::WorkspaceFileTree>, Response> {
    let root = folder_root_or_default(query.root);
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.workspace_folder_tree(&id, &root)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn workspace_folder_file(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<FolderFileQuery>,
) -> Result<Json<aetherfs_workspace::WorkspaceFileContent>, Response> {
    let root = folder_root_or_default(query.root);
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.workspace_folder_file(&id, &root, &query.path)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn workspace_folder_raw(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<FolderFileQuery>,
) -> Result<Response, Response> {
    let root = folder_root_or_default(query.root);
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let (path, mime) = mgr
            .resolve_workspace_folder_raw_path(&id, &root, &query.path)
            .map_err(workspace_error_response)?;
        let bytes = fs::read(&path).map_err(|e| {
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string())
        })?;
        let hv = HeaderValue::from_str(&mime)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, hv);
        headers.insert(
            header::HeaderName::from_static("x-content-type-options"),
            HeaderValue::from_static("nosniff"),
        );
        if mime.starts_with("image/svg+xml") {
            headers.insert(
                header::HeaderName::from_static("content-security-policy"),
                HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
            );
        }
        Ok((StatusCode::OK, headers, bytes).into_response())
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn workspace_promote_to_docs(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PromoteToDocsBody>,
) -> Result<Json<aetherfs_workspace::PromoteToDocsResult>, Response> {
    let should_move = body.move_alias.unwrap_or(body.move_source);
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home).map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.promote_artifact_to_docs(&id, &body.rel_path, should_move)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

const PICK_FILES_SCRIPT: &str = "on run argv\n  set promptText to item 1 of argv\n  set chosen to choose file with prompt promptText with multiple selections allowed\n  set out to \"\"\n  repeat with f in chosen\n    set out to out & (POSIX path of f) & linefeed\n  end repeat\n  return out\nend run";

pub(crate) async fn pick_files(
    req: Request,
) -> Result<Json<Value>, Response> {
    let body = parse_optional_body::<PickFilesBody>(req).await?.unwrap_or_default();
    tokio::task::spawn_blocking(move || -> Result<Json<Value>, Response> {
        if let Ok(test_result) = std::env::var("AETHERFS_TEST_PICK_FILES_RESULT") {
            if test_result == "__CANCEL__" {
                return Ok(Json(json!({ "cancelled": true, "paths": [] })));
            }
            let paths: Vec<String> = if test_result.trim_start().starts_with('[') {
                serde_json::from_str(&test_result).map_err(|e| {
                    error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "PICK_FILES_FAILED",
                        format!("invalid AETHERFS_TEST_PICK_FILES_RESULT JSON: {e}"),
                    )
                })?
            } else {
                test_result
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| clean_picked_path(s))
                    .collect()
            };
            return Ok(Json(json!({ "cancelled": false, "paths": paths })));
        }

        let prompt_str = body
            .prompt
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| "选择要添加到 inputs 的文件".to_string());

        let output = Command::new("/usr/bin/osascript")
            .arg("-e")
            .arg(PICK_FILES_SCRIPT)
            .arg("--")
            .arg(&prompt_str)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| {
                error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "PICK_FILES_FAILED",
                    format!("无法启动系统文件选择器：{e}"),
                )
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("-128") || stderr.contains("User canceled") {
                return Ok(Json(json!({ "cancelled": true, "paths": [] })));
            }
            return Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "PICK_FILES_FAILED",
                stderr.trim().to_string(),
            ));
        }

        let raw = String::from_utf8_lossy(&output.stdout);
        let paths: Vec<String> = raw
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(clean_picked_path)
            .collect();
        Ok(Json(json!({ "cancelled": paths.is_empty(), "paths": paths })))
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn workspace_import_inputs(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ImportInputsBody>,
) -> Result<Json<aetherfs_workspace::ImportInputsResult>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        let paths: Vec<PathBuf> = body
            .source_paths
            .iter()
            .map(|s| expand_tilde(s))
            .collect();
        mgr.import_to_inputs(&id, &paths, body.target_dir.as_deref())
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

pub(crate) async fn workspace_delete_input(
    State(home): State<AetherHome>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<DeleteInputBody>,
) -> Result<Json<aetherfs_workspace::DeleteInputResult>, Response> {
    tokio::task::spawn_blocking(move || {
        let mgr = WorkspaceManager::open(home)
            .map_err(|e| workspace_error_response(WorkspaceError::from(e)))?;
        mgr.delete_from_inputs(&id, &body.rel_path)
            .map(Json)
            .map_err(workspace_error_response)
    })
    .await
    .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))?
}

#[derive(Debug, Deserialize)]
pub(crate) struct AuthSetupBody {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct AuthLoginBody {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct AuthPasswordBody {
    #[serde(default)]
    pub current_password: Option<String>,
    #[serde(default)]
    pub new_username: Option<String>,
    pub new_password: String,
}

fn cookie_response<T: Serialize>(status: StatusCode, body: &T, cookie: &str) -> Response {
    (
        status,
        [(header::SET_COOKIE, cookie.to_string())],
        Json(body),
    )
        .into_response()
}

pub(crate) async fn auth_status(
    State(home): State<AetherHome>,
    req: Request,
) -> Response {
    let cookie_valid = crate::auth::is_session_cookie_valid(&home, req.headers());
    let token_valid = match req.extensions().get::<crate::auth::UiTokenExtension>() {
        Some(ext) => {
            let expected = &ext.0;
            crate::auth::is_token_valid(req.headers(), req.uri().query(), expected)
        }
        None => false,
    };
    let (authenticated, auth_method) = if cookie_valid {
        (true, Some("cookie"))
    } else if token_valid {
        (true, Some("token"))
    } else {
        (false, None)
    };
    let summary = tokio::task::spawn_blocking(move || crate::auth::read_ui_auth_summary(&home))
        .await
        .map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()))
        .and_then(|res| {
            res.map_err(|e| error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string()))
        });
    match summary {
        Ok(s) => Json(json!({
            "configured": s.configured,
            "authenticated": authenticated,
            "auth_method": auth_method,
            "username": s.username,
        }))
        .into_response(),
        Err(resp) => resp,
    }
}

pub(crate) async fn auth_setup(
    State(home): State<AetherHome>,
    req: Request,
) -> Response {
    let body = match parse_optional_body::<AuthSetupBody>(req).await {
        Ok(Some(body)) => body,
        Ok(None) => return error_response(StatusCode::BAD_REQUEST, "INVALID_BODY", "request body required"),
        Err(resp) => return resp,
    };
    let result = tokio::task::spawn_blocking(move || {
        crate::auth::setup_ui_credentials(&home, &body.username, &body.password)
    })
    .await;
    match result {
        Ok(Ok((username, token))) => {
            let cookie = crate::auth::session_cookie_header(&token);
            cookie_response(
                StatusCode::OK,
                &json!({
                    "ok": true,
                    "configured": true,
                    "authenticated": true,
                    "username": username,
                }),
                &cookie,
            )
        }
        Ok(Err("ALREADY_CONFIGURED")) => {
            error_response(StatusCode::CONFLICT, "AUTH_ALREADY_CONFIGURED", "local UI account is already configured")
        }
        Ok(Err("INVALID_CREDENTIALS")) => {
            error_response(StatusCode::BAD_REQUEST, "INVALID_CREDENTIALS", "username must be 1..=64 characters and password must be at least 4 characters")
        }
        Ok(Err(other)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, other, "failed to save UI credentials"),
        Err(e) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()),
    }
}

pub(crate) async fn auth_login(
    State(home): State<AetherHome>,
    req: Request,
) -> Response {
    let body = match parse_optional_body::<AuthLoginBody>(req).await {
        Ok(Some(body)) => body,
        Ok(None) => return error_response(StatusCode::BAD_REQUEST, "INVALID_BODY", "request body required"),
        Err(resp) => return resp,
    };
    let result = tokio::task::spawn_blocking(move || {
        crate::auth::login_with_password(&home, &body.username, &body.password)
    })
    .await;
    match result {
        Ok(Ok(crate::auth::LoginOutcome::Success { username, token })) => {
            let cookie = crate::auth::session_cookie_header(&token);
            cookie_response(
                StatusCode::OK,
                &json!({
                    "ok": true,
                    "authenticated": true,
                    "username": username,
                }),
                &cookie,
            )
        }
        Ok(Ok(crate::auth::LoginOutcome::InvalidCredentials)) => {
            error_response(StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS", "invalid username or password")
        }
        Ok(Ok(crate::auth::LoginOutcome::NotConfigured)) => {
            error_response(StatusCode::BAD_REQUEST, "AUTH_NOT_CONFIGURED", "local UI account is not configured")
        }
        Ok(Err(e)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string()),
        Err(e) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()),
    }
}

pub(crate) async fn auth_logout(
    State(home): State<AetherHome>,
    req: Request,
) -> Response {
    let cookie = crate::auth::extract_cookie(req.headers(), crate::auth::SESSION_COOKIE_NAME);
    let result = tokio::task::spawn_blocking(move || {
        if let Some(token) = cookie {
            crate::auth::revoke_session_token(&home, &token)
        } else {
            Ok(())
        }
    })
    .await;
    match result {
        Ok(Ok(())) => cookie_response(
            StatusCode::OK,
            &json!({ "ok": true }),
            &crate::auth::clear_session_cookie_header(),
        ),
        Ok(Err(e)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string()),
        Err(e) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()),
    }
}

pub(crate) async fn auth_password(
    State(home): State<AetherHome>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let uri_query = req.uri().query().map(str::to_string);
    let token = req
        .extensions()
        .get::<crate::auth::UiTokenExtension>()
        .map(|ext| ext.0.clone())
        .unwrap_or_default();
    let body = match parse_optional_body::<AuthPasswordBody>(req).await {
        Ok(Some(body)) => body,
        Ok(None) => return error_response(StatusCode::BAD_REQUEST, "INVALID_BODY", "request body required"),
        Err(resp) => return resp,
    };

    let via_cookie = crate::auth::is_session_cookie_valid(&home, &headers);
    let via_token = crate::auth::is_token_valid(&headers, uri_query.as_deref(), &token);
    if !via_cookie && !via_token {
        return error_response(StatusCode::UNAUTHORIZED, "unauthorized", "missing or invalid credentials");
    }
    let require_current = via_cookie;

    let result = tokio::task::spawn_blocking(move || {
        crate::auth::change_password(
            &home,
            body.current_password.as_deref(),
            require_current,
            body.new_username.as_deref(),
            &body.new_password,
        )
    })
    .await;
    match result {
        Ok(Ok(crate::auth::ChangePasswordOutcome::Updated { username, token })) => {
            let cookie = crate::auth::session_cookie_header(&token);
            cookie_response(
                StatusCode::OK,
                &json!({ "ok": true, "username": username }),
                &cookie,
            )
        }
        Ok(Ok(crate::auth::ChangePasswordOutcome::InvalidCurrentCredentials)) => {
            error_response(StatusCode::UNAUTHORIZED, "INVALID_CREDENTIALS", "current password is incorrect")
        }
        Ok(Ok(crate::auth::ChangePasswordOutcome::InvalidNewCredentials)) => {
            error_response(StatusCode::BAD_REQUEST, "INVALID_CREDENTIALS", "username must be 1..=64 characters and new_password must be at least 4 characters")
        }
        Ok(Err(e)) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "IO_ERROR", e.to_string()),
        Err(e) => error_response(StatusCode::INTERNAL_SERVER_ERROR, "JOIN_ERROR", e.to_string()),
    }
}
