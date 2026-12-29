use aetherfs_apfs::ApfsError;
use aetherfs_cas::CasError;
use aetherfs_sandbox::SandboxError;
use thiserror::Error;

/// Errors produced by workspace lifecycle, snapshot, diff, publish, and apply operations.
#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("not found: {0}")]
    NotFound(String),

    #[error("policy refusal [{code}]: {message} (recovery: {recovery})")]
    PolicyRefusal {
        code: &'static str,
        message: String,
        recovery: String,
        next_command: Option<String>,
    },

    #[error("usage error: {0}")]
    UsageError(String),

    #[error("Choose HEAD, a branch, tag or commit available in the template source repository.")]
    InvalidTemplateRef,

    #[error("git command failed: {0}")]
    GitFailed(String),

    #[error(transparent)]
    Cas(#[from] CasError),

    #[error(transparent)]
    Apfs(#[from] ApfsError),

    #[error(transparent)]
    Sandbox(#[from] SandboxError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl WorkspaceError {
    /// Process exit code convention: `3` for policy refusal, `2` for usage error, `1` otherwise.
    pub fn exit_code(&self) -> i32 {
        match self {
            WorkspaceError::PolicyRefusal { .. } => 3,
            WorkspaceError::UsageError(_) | WorkspaceError::InvalidTemplateRef => 2,
            _ => 1,
        }
    }

    /// Stable machine-readable error code.
    pub fn error_code(&self) -> &'static str {
        match self {
            WorkspaceError::PolicyRefusal { code, .. } => code,
            WorkspaceError::NotFound(_) => "NOT_FOUND",
            WorkspaceError::UsageError(_) => "USAGE_ERROR",
            WorkspaceError::InvalidTemplateRef => "PROJECT_REPO_INVALID_REF",
            WorkspaceError::GitFailed(_) => "GIT_FAILED",
            WorkspaceError::Cas(_) => "CAS_ERROR",
            WorkspaceError::Apfs(_) => "APFS_ERROR",
            WorkspaceError::Sandbox(_) => "SANDBOX_ERROR",
            WorkspaceError::Io(_) => "IO_ERROR",
            WorkspaceError::Json(_) => "JSON_ERROR",
        }
    }

    /// High-level error category for structured output.
    pub fn category(&self) -> &'static str {
        match self {
            WorkspaceError::PolicyRefusal { .. } => "policy_refusal",
            WorkspaceError::UsageError(_) | WorkspaceError::InvalidTemplateRef => "usage",
            WorkspaceError::NotFound(_) => "not_found",
            WorkspaceError::GitFailed(_) => "git",
            WorkspaceError::Cas(_) => "cas",
            WorkspaceError::Apfs(_) => "apfs",
            WorkspaceError::Sandbox(_) => "sandbox",
            WorkspaceError::Io(_) => "io",
            WorkspaceError::Json(_) => "serialization",
        }
    }

    /// Human-oriented recovery guidance when applicable.
    pub fn recovery(&self) -> Option<&str> {
        match self {
            WorkspaceError::PolicyRefusal { recovery, .. } => Some(recovery.as_str()),
            _ => None,
        }
    }

    /// Suggested next CLI command when applicable.
    pub fn next_command(&self) -> Option<&str> {
        match self {
            WorkspaceError::PolicyRefusal {
                next_command: Some(cmd),
                ..
            } => Some(cmd.as_str()),
            _ => None,
        }
    }
}
