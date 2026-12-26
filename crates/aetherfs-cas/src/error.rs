use std::io;
use std::path::PathBuf;

use thiserror::Error;

/// Errors produced by AetherFS CAS, metadata, journal, and GC operations.
#[derive(Debug, Error)]
pub enum CasError {
    /// Root or target directory is not on an APFS volume.
    #[error("unsupported filesystem (APFS required) at {0}")]
    UnsupportedFilesystem(PathBuf),

    /// Blob hash or object does not exist.
    #[error("not found: {0}")]
    NotFound(String),

    /// Blob hash is malformed (must be 64 lowercase hex characters).
    #[error("invalid blob hash `{0}`")]
    InvalidHash(String),

    /// Cross-volume operation without explicit permission to fall back to copying.
    #[error("cross-volume operation rejected: {src} -> {dst}")]
    CrossVolume { src: PathBuf, dst: PathBuf },

    /// Invalid argument or conflicting state.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Durable journal error.
    #[error("journal error: {0}")]
    Journal(String),

    /// Underlying APFS primitive failure.
    #[error(transparent)]
    Apfs(#[from] aetherfs_apfs::ApfsError),

    /// SQLite metadata store failure.
    #[error(transparent)]
    Db(#[from] rusqlite::Error),

    /// JSON serialization/deserialization failure.
    #[error(transparent)]
    Json(#[from] serde_json::Error),

    /// Filesystem I/O failure with path context.
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl CasError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        CasError::Io {
            path: path.into(),
            source,
        }
    }
}
