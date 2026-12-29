//! Workspace lifecycle, snapshot/rollback/fork, diff, publish, and apply management for AetherFS.

mod apply;
mod assets;
pub use aetherfs_cas::ProjectAsset;
mod accounting;
mod backup;
pub use backup::{BackupPlan, BackupWorkspace, offline_backup};
mod capture;
mod code_compare;
mod code_view;
mod diff;
mod delivery;
mod delivery_lifecycle;
mod delivery_apply;
mod delivery_code_view;
mod delete;
mod retention;
mod storage_review;
pub use storage_review::{RestoredScratch, StorageFinding, StorageReview};
mod docs_view;
mod frozen_git;
mod error;
pub mod git_util;
mod health;
mod history;
pub use history::{ContentUsage, HistoryItem, HistoryPlan, HistoryPolicy};
mod identity_repair;
mod index;
pub mod links;
mod manager;
mod migrate;
mod project;
mod project_move;
mod project_repo;
mod publish;
pub mod remote;
mod sandbox;
mod scaffold;
mod scratch_cleanup;
pub use scratch_cleanup::{ScratchCleanup, ScratchPreview, ScratchUsage};
mod snapshot;
mod rollback;
pub use rollback::{RollbackPreview, RollbackReceipt};
mod spawn;
mod types;

pub use aetherfs_sandbox::{AgentProfile, SandboxConfig};
pub use accounting::{GlobalSpaceAccounting, WorkspaceSpaceAccounting};
pub use code_compare::CodeComparison;
pub use code_view::{
    git_change_status_map, CodeViewEntry, CodeViewFile, CodeViewRepoSummary, CodeViewTree, MaterializedCodeView,
};
pub use docs_view::{
    DeleteInputResult, ImportInputsResult, PromoteToDocsResult, WorkspaceFileContent,
    WorkspaceFileEntry, WorkspaceFileTree, WorkspaceFolderCounts,
};
pub use delivery::{ArtifactReview, DeliveryCreateRequest, DeliveryDetail};
pub use delivery_apply::{
    DeliveryApplyDryRunRequest, DeliveryApplyPlanReport, DeliveryApplyResult, GitDestination,
};
pub use error::WorkspaceError;
pub use git_util::discover_git_repos;
pub use health::WorkspaceHealth;
pub use links::{
    AetherConfig, ShortcutsDirUpdate, config_path, default_external_shortcuts_dir, expand_tilde,
    external_shortcuts_dir, read_config, set_shortcuts_dir, write_config,
};
pub use manager::WorkspaceManager;
pub use identity_repair::{IdentityRepair, IdentityScope, IdentityAsset};
pub use project_move::WorkspaceMove;
pub use project_repo::{ProjectRepoAction, ProjectRepoChange};
pub use migrate::LegacyMigrationReport;
pub use project::{
    AddProjectRepoRequest, AddWorkspaceRepoRequest, CreateProjectRequest, ProjectDetail,
};
pub use remote::{ensure_remote_mirror, is_git_url, repo_name_from_git_url, validate_git_url};
pub use scaffold::ensure_standard_workspace_layout;
pub use types::{
    ApplyMode, ApplyReport, ApplyRequest, CheckpointResult, DeliverableFileInfo, DehydrateResult,
    DiffFileChange, DiffHunk, DiffKind, DiffReport, DetectedGitRepo, EnvMountSpec, InheritedChange,
    PublishRequest, RepoApplySummary, RollbackResult, SpawnRequest, SpawnResult, SpawnSource,
    SnapshotMeta, TreeUsageSummary, WorkspaceDetail, WorkspacePaths,
    DeleteProjectPreflight, DeleteWorkspacePreflight, DeleteWorkspaceResult, DeleteProjectResult, RetentionRisk,
};

#[cfg(test)]
mod tests;
