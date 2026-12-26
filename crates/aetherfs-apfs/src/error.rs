use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

/// Errors produced by APFS storage operations.
#[derive(Debug, Error)]
pub enum ApfsError {
    /// Source and destination reside on different volumes (`EXDEV`).
    #[error("cross-volume clone is not supported: {src} -> {dst} (EXDEV)")]
    CrossVolume {
        /// Source path supplied to the operation.
        src: PathBuf,
        /// Destination path supplied to the operation.
        dst: PathBuf,
    },

    /// The filesystem or platform does not support the requested capability.
    #[error("operation not supported: {0}")]
    NotSupported(String),

    /// An underlying syscall or filesystem operation failed.
    #[error("I/O error at {path}: {message}")]
    Io {
        /// Path being operated on.
        path: PathBuf,
        /// Contextual description including the OS error message.
        message: String,
        /// Original I/O error.
        #[source]
        source: io::Error,
    },

    /// An external command (`ditto`) exited unsuccessfully.
    #[error("command `{program}` failed (status {status:?}): {stderr}")]
    CommandFailed {
        /// Program that was executed.
        program: String,
        /// Exit code, or `None` if terminated by signal.
        status: Option<i32>,
        /// Captured standard error.
        stderr: String,
    },

    /// The path is invalid (missing, non-UTF-8, wrong kind, or destination exists).
    #[error("invalid path `{0}`: {1}")]
    InvalidPath(PathBuf, String),
}

impl ApfsError {
    pub(crate) fn io(path: impl AsRef<Path>, source: io::Error) -> Self {
        Self::io_with_context(path, "", source)
    }

    pub(crate) fn io_with_context(
        path: impl AsRef<Path>,
        context: &str,
        source: io::Error,
    ) -> Self {
        let os_msg = source.to_string();
        let message = if context.is_empty() {
            os_msg
        } else {
            format!("{context}: {os_msg}")
        };
        Self::Io {
            path: path.as_ref().to_path_buf(),
            message,
            source,
        }
    }
}

impl From<io::Error> for ApfsError {
    fn from(source: io::Error) -> Self {
        ApfsError::io("<unknown>", source)
    }
}
