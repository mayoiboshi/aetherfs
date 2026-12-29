//! Content-addressed storage, metadata database, environment base pool, journals, and GC for AetherFS.

mod assets;
mod build_info;
pub use build_info::BuildInfo;
mod cas;
pub use assets::ProjectAsset;
mod db;
mod env_base;
mod error;
mod gc;
mod home;
mod history;
pub use history::{HistoryContent, HistoryUsage};
mod journal;
mod project_deletion;
mod tree;
pub use tree::{scan_tree,scratch_identity,scratch_object,TreeSeal};
pub use project_deletion::{BatchReceipt, BatchStatus, DeletionBatch, DeletionMember};

pub use cas::{CasStore, hash_bytes, hash_file, parse_env_blob_ref, validate_hash};
pub use db::{
    ApplyEventRecord, ApplyPlanRecord, ArtifactRecord, ArtifactVersionRecord, BlobRecord,
    CURRENT_SCHEMA_VERSION, DeliveryArtifactRecord, DeliveryRecord, DeliveryRepoRecord,
    EnvBaseRecord, GitBaseRecord, MetaDb, ProjectRecord, ProjectRepoRecord, SchemaMigrationRecord,
    SnapshotEntry, SnapshotRecord, WorkspaceRecord, WorkspaceRepoRecord,
};
pub use env_base::{DetectedLockfile, detect_lockfile};
pub use error::CasError;
pub use gc::{GcReport, StorageStats};
pub use home::AetherHome;
pub use journal::{finish_saved_tree, DeliveryFileIdentity, compensate_delivery, JournalEntry, JournalOp, JournalPhase, JournalStore, RepairReport};

#[cfg(test)]
mod tests;
