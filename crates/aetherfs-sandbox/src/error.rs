use thiserror::Error;

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("sandbox policy violation: {0}")]
    PolicyViolation(String),

    #[error("/usr/bin/sandbox-exec was not found on this system")]
    SandboxExecNotFound,

    #[error("invalid sandbox path: {0}")]
    InvalidPath(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("sandboxed process failed: {0}")]
    ProcessFailed(String),
}
