use std::collections::BTreeMap;
use std::path::PathBuf;

use aetherfs_cas::{
    ApplyEventRecord, ArtifactRecord, EnvBaseRecord, SnapshotRecord, WorkspaceRecord,
    WorkspaceRepoRecord,
};
use serde::{Deserialize, Serialize};

/// Source from which a workspace `work/` tree is initialized.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpawnSource {
    #[default]
    Empty,
    Git {
        repo_path: PathBuf,
        rev: Option<String>,
    },
    GitUrl {
        url: String,
        rev: Option<String>,
    },
    GitUrls {
        urls: Vec<String>,
        rev: Option<String>,
    },
    Dir {
        source_dir: PathBuf,
    },
    Snapshot {
        snap_id: String,
    },
}

/// Dependency environment mount policy at spawn time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvMountSpec {
    #[default]
    None,
    Auto,
    EnvId(String),
}

/// Request to create a new workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnRequest {
    #[serde(default)]
    pub source: SpawnSource,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub env: EnvMountSpec,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub ttl_days: Option<i64>,
    #[serde(default)]
    pub no_scaffold: bool,
    #[serde(default)]
    pub include_local: bool,
    #[serde(default)]
    pub project_id: Option<String>,
}

/// Uncommitted/untracked file paths inherited from a local repository when `include_local` is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedChange {
    pub repo_rel: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteWorkspaceResult {
    #[serde(default)]
    pub preserved: Option<PathBuf>,
    pub ws_id: String,
    pub name: String,
    pub removed_dir: bool,
    pub removed_views: usize,
    pub removed_deliveries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetentionRisk {
    pub kind: String,
    pub repo: Option<String>,
    pub path: String,
    pub bytes: Option<u64>,
    pub independent_copy: bool,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteWorkspacePreflight {
    #[serde(skip)]
    pub(crate) seal: Option<aetherfs_cas::TreeSeal>,
    #[serde(skip)]
    pub(crate) copies: crate::delete::Copies,
    #[serde(default)]
    pub verification_complete: bool,
    #[serde(default)]
    pub confirmation: String,
    #[serde(default)]
    pub removes_scratch: bool,
    #[serde(default)]
    pub risks: Vec<RetentionRisk>,
    #[serde(default)]
    pub ignored_file_total: usize,
    #[serde(default)]
    pub ignored_bytes: u64,
    #[serde(default)]
    pub ignored_files: Vec<String>,
    pub ws_id: String,
    pub name: String,
    pub state: String,
    pub origin_path: Option<String>,
    pub can_delete_directly: bool,
    pub requires_force: bool,
    pub busy: bool,
    pub blocked_reason: Option<String>,
    pub dirty_repos: Vec<String>,
    pub unsaved_files: Vec<String>,
    pub unsaved_file_total: usize,
    pub unfrozen_commits: Vec<String>,
    pub unpublished_files: Vec<String>,
    pub snapshot_count: usize,
    pub delivery_count: usize,
    pub will_delete_snapshots: bool,
    pub will_delete_deliveries: bool,
    pub source_untouched: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteProjectPreflight {
    pub repositories: Vec<aetherfs_cas::ProjectRepoRecord>,
    pub delete_workspaces: bool,
    pub project_id: String,
    pub name: String,
    pub workspaces: Vec<DeleteWorkspacePreflight>,
    pub asset_count: usize,
    pub busy: bool,
    pub requires_force: bool,
    pub can_delete_directly: bool,
    pub confirmation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteProjectResult {
    #[serde(default)]
    pub batch: Option<aetherfs_cas::BatchReceipt>,
    pub project_id: String,
    pub name: String,
    pub detached_workspaces: Vec<String>,
    pub deleted_workspaces: Vec<String>,
}

/// Standard filesystem layout for a single workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspacePaths {
    pub root: PathBuf,
    pub work: PathBuf,
    pub outputs: PathBuf,
    pub tmp: PathBuf,
    pub meta: PathBuf,
    pub agent_home: PathBuf,
    pub index_md: PathBuf,
    pub artifacts_dir: PathBuf,
    pub outputs_dir: PathBuf,
}

/// A deliverable file discovered inside `work/artifacts/` or legacy `<ws>/outputs/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliverableFileInfo {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub source_dir: String,
    pub size_bytes: u64,
    pub published: bool,
    #[serde(skip)]
    pub(crate) checked_hash: Option<String>,
}
/// Result of spawning (or forking) a workspace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnResult {
    pub workspace: WorkspaceRecord,
    pub paths: WorkspacePaths,
    pub git_base_key: Option<String>,
}

/// Rich view of a workspace including live APFS usage, snapshots, artifacts, and events.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceDetail {
    #[serde(default)]
    pub mounted_assets: Vec<aetherfs_cas::ProjectAsset>,
    #[serde(default)]
    pub operation_origins: std::collections::BTreeMap<String, Option<String>>,
    pub workspace: WorkspaceRecord,
    pub paths: WorkspacePaths,
    pub live_usage: Option<TreeUsageSummary>,
    pub work_usage: Option<TreeUsageSummary>,
    pub outputs_usage: Option<TreeUsageSummary>,
    pub snapshots: Vec<SnapshotRecord>,
    pub artifacts: Vec<ArtifactRecord>,
    pub apply_events: Vec<ApplyEventRecord>,
    pub env_base: Option<EnvBaseRecord>,
    #[serde(default)]
    pub git_repos: Vec<DetectedGitRepo>,
    #[serde(default)]
    pub workspace_repos: Vec<WorkspaceRepoRecord>,
    #[serde(default)]
    pub inherited_changes: Vec<InheritedChange>,
    #[serde(default)]
    pub snapshot_meta: Vec<SnapshotMeta>,
    #[serde(default)]
    pub health: crate::health::WorkspaceHealth,
    #[serde(default)]
    pub space_accounting: crate::accounting::WorkspaceSpaceAccounting,
    #[serde(default)]
    pub shortcut_path: Option<PathBuf>,
}

/// Completeness classification of a snapshot manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotMeta {
    #[serde(default)]
    pub asset_ids: Vec<String>,
    pub snap_id: String,
    pub complete: bool,
    pub legacy: bool,
}

/// A Git repository discovered in a workspace `work/` tree (root or nested).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedGitRepo {
    pub rel_path: String,
    pub branch: Option<String>,
    pub head_short: Option<String>,
    pub dirty: bool,
    pub has_origin_counterpart: bool,
}

/// Per-repository summary in a multi-repository Git `apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoApplySummary {
    pub rel_path: String,
    pub target_branch: String,
    pub commits_ahead: usize,
    pub dirty: bool,
    pub branch_exists: bool,
    pub applied: bool,
    pub skipped_reason: Option<String>,
}

/// Serializable mirror of APFS `TreeUsage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeUsageSummary {
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub private_bytes: Option<u64>,
    pub saved_bytes: Option<u64>,
    pub file_count: u64,
    pub dir_count: u64,
    pub symlink_count: u64,
}

impl Default for TreeUsageSummary {
    fn default() -> Self {
        Self {
            logical_bytes: 0,
            allocated_bytes: 0,
            private_bytes: Some(0),
            saved_bytes: Some(0),
            file_count: 0,
            dir_count: 0,
            symlink_count: 0,
        }
    }
}

impl From<aetherfs_apfs::TreeUsage> for TreeUsageSummary {
    fn from(u: aetherfs_apfs::TreeUsage) -> Self {
        Self {
            logical_bytes: u.logical_bytes,
            allocated_bytes: u.allocated_bytes,
            private_bytes: u.private_bytes,
            saved_bytes: u.saved_bytes,
            file_count: u.file_count,
            dir_count: u.dir_count,
            symlink_count: u.symlink_count,
        }
    }
}

/// Result of a `checkpoint` operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointResult {
    #[serde(default, skip_serializing_if="Vec::is_empty")]
    pub storage_warnings: Vec<crate::StorageFinding>,
    pub snapshot: SnapshotRecord,
    pub entries_count: usize,
    pub reused_blobs: usize,
    pub new_blobs: usize,
    #[serde(default)]
    pub shared_manifest: bool,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub write_lock_us: u64,
}

/// Result of a `rollback` operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackResult {
    /// A verified checkpoint of the pre-rollback state, distinct from the previous head.
    #[serde(default)]
    pub safety_snapshot_id: Option<String>,
    #[serde(default)]
    pub safety_created: bool,
    #[serde(default)]
    pub preserved: Option<PathBuf>,
    pub ws_id: String,
    pub restored_snapshot_id: String,
    pub previous_head_snapshot_id: Option<String>,
    pub entries_restored: usize,
}

/// Result of a `dehydrate` operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DehydrateResult {
    pub ws_id: String,
    pub final_snapshot_id: String,
    pub reclaimed_logical_bytes: u64,
    pub state: String,
}

/// Classification of a changed path between two snapshots (or live tree).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Added,
    Removed,
    Modified,
    TypeChanged,
}

/// One unified-diff hunk for a text file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunk {
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<String>,
}

/// Per-path change entry in a `DiffReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFileChange {
    pub scope: String,
    pub rel_path: String,
    pub kind: DiffKind,
    pub added_lines: usize,
    pub removed_lines: usize,
    pub binary: bool,
    pub old_size: Option<u64>,
    pub new_size: Option<u64>,
    pub old_hash: Option<String>,
    pub new_hash: Option<String>,
    pub hunks: Vec<DiffHunk>,
}

/// Aggregated diff between snapshots, snapshot..live, or git base..live.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffReport {
    pub ws_id: String,
    pub from: String,
    pub to: String,
    pub files: Vec<DiffFileChange>,
    pub added_files: usize,
    pub removed_files: usize,
    pub modified_files: usize,
    pub total_added_lines: usize,
    pub total_removed_lines: usize,
    pub patch: String,
}

/// Request to publish a deliverable from `<ws>/outputs/` into CAS and artifacts metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishRequest {
    pub ws_id: String,
    pub rel_path: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

/// Mode selection for `apply`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyMode {
    /// Git fetch when workspace is git and no `target_dir` given; otherwise directory delivery.
    #[default]
    Auto,
    /// Publish HEAD branch into origin via `git fetch` (never touches origin worktree).
    Git,
    /// Deliver files from `outputs/` into `target_dir`.
    Directory,
}

/// Request to apply workspace results back to origin or a target directory.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApplyRequest {
    pub ws_id: String,
    #[serde(default)]
    pub mode: ApplyMode,
    #[serde(default)]
    pub target_dir: Option<PathBuf>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub commit_message: Option<String>,
    #[serde(default)]
    pub patch_out: Option<PathBuf>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub allow_dirty: bool,
}

/// Result of an `apply` preview or execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyReport {
    pub ws_id: String,
    pub mode: String,
    pub dry_run: bool,
    pub applied: bool,
    pub branch: Option<String>,
    pub commit_oid: Option<String>,
    pub ahead_commits: usize,
    pub changed_files: usize,
    pub files: Vec<String>,
    pub conflicts: Vec<String>,
    pub patch_path: Option<PathBuf>,
    pub event_id: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub repo_results: Vec<RepoApplySummary>,
}

#[allow(unused_imports)]
pub use crate::docs_view::{
    DeleteInputResult, ImportInputsResult, PromoteToDocsResult, WorkspaceFileContent,
    WorkspaceFileEntry, WorkspaceFileTree, WorkspaceFolderCounts,
};
