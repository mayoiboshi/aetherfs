//! Short-lived, workspace-scoped local host session for sandboxed agents.
//!
//! `afs run` starts a `ManagedHostSession` on a Unix socket inside `<ws>/tmp/`
//! and passes the socket path and per-session bearer token to the sandboxed child.
//! Only read-only whereami/context/status/diff and non-destructive checkpoint/publish/delivery
//! creation are exposed; destructive lifecycle and apply operations stay on the host.

pub mod client;
pub mod context;
pub mod protocol;
pub mod server;

use aetherfs_apfs::ApfsError;
use aetherfs_cas::CasError;
use aetherfs_sandbox::SandboxError;
use aetherfs_workspace::WorkspaceError;
use thiserror::Error;

pub use client::HostClient;
pub use context::{SessionMarker, WorkspaceContext, build_workspace_context, read_live_session};
pub use protocol::{
    ENV_HOST_SOCK, ENV_HOST_TOKEN, ENV_MANAGED, HostErrorPayload, HostRequest, HostResponse,
};
pub use server::ManagedHostSession;

/// Errors produced by the local managed host or its client.
#[derive(Debug, Error)]
pub enum HostError {
    #[error("host error [{code}] ({category}, exit {exit_code}): {message}")]
    Remote {
        code: String,
        category: String,
        message: String,
        exit_code: i32,
        recovery: Option<String>,
        next_command: Option<String>,
    },

    #[error("usage error: {0}")]
    Usage(String),

    #[error("unauthorized host session token")]
    Unauthorized,

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Json(#[from] serde_json::Error),

    #[error(transparent)]
    Workspace(#[from] WorkspaceError),

    #[error(transparent)]
    Cas(#[from] CasError),

    #[error(transparent)]
    Apfs(#[from] ApfsError),

    #[error(transparent)]
    Sandbox(#[from] SandboxError),
}

impl HostError {
    pub fn from_payload(exit_code: i32, payload: &HostErrorPayload) -> Self {
        Self::Remote {
            code: payload.code.clone(),
            category: payload.category.clone(),
            message: payload.message.clone(),
            exit_code,
            recovery: payload.recovery.clone(),
            next_command: payload.next_command.clone(),
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Remote { exit_code, .. } => *exit_code,
            Self::Usage(_) => 2,
            Self::Unauthorized => 3,
            Self::Workspace(err) => err.exit_code(),
            _ => 1,
        }
    }

    pub fn code(&self) -> String {
        match self {
            Self::Remote { code, .. } => code.clone(),
            Self::Usage(_) => "USAGE_ERROR".to_string(),
            Self::Unauthorized => "UNAUTHORIZED".to_string(),
            Self::Workspace(err) => err.error_code().to_string(),
            Self::Cas(_) => "CAS_ERROR".to_string(),
            Self::Apfs(_) => "APFS_ERROR".to_string(),
            Self::Sandbox(_) => "SANDBOX_ERROR".to_string(),
            Self::Io(_) => "IO_ERROR".to_string(),
            Self::Json(_) => "JSON_ERROR".to_string(),
        }
    }

    pub fn category(&self) -> &str {
        match self {
            Self::Remote { category, .. } => category.as_str(),
            Self::Usage(_) => "usage",
            Self::Unauthorized => "policy",
            Self::Workspace(err) => {
                if err.exit_code() == 3 {
                    "policy"
                } else {
                    "operational"
                }
            }
            _ => "operational",
        }
    }

    pub fn recovery(&self) -> Option<String> {
        match self {
            Self::Remote { recovery, .. } => recovery.clone(),
            Self::Workspace(err) => err.recovery().map(str::to_string),
            _ => None,
        }
    }

    pub fn next_command(&self) -> Option<String> {
        match self {
            Self::Remote { next_command, .. } => next_command.clone(),
            Self::Workspace(err) => err.next_command().map(str::to_string),
            _ => None,
        }
    }
}

impl From<HostError> for WorkspaceError {
    fn from(err: HostError) -> Self {
        match err {
            HostError::Workspace(ws) => ws,
            HostError::Usage(msg) => WorkspaceError::UsageError(msg),
            HostError::Io(io) => WorkspaceError::Io(io),
            HostError::Json(json) => WorkspaceError::Json(json),
            HostError::Cas(cas) => WorkspaceError::Cas(cas),
            HostError::Apfs(apfs) => WorkspaceError::Apfs(apfs),
            HostError::Sandbox(sb) => WorkspaceError::Sandbox(sb),
            other => {
                if other.category() == "policy" || other.exit_code() == 3 {
                    WorkspaceError::PolicyRefusal {
                        code: match other.code().as_str() {
                            "FORBIDDEN_OPERATION" => "FORBIDDEN_OPERATION",
                            "UNAUTHORIZED" => "UNAUTHORIZED",
                            "CROSS_WORKSPACE_FORBIDDEN" => "CROSS_WORKSPACE_FORBIDDEN",
                            "WORKSPACE_BUSY" => "WORKSPACE_BUSY",
                            _ => "HOST_POLICY_REFUSAL",
                        },
                        message: other.to_string(),
                        recovery: other.recovery().unwrap_or_else(|| {
                            "Run this operation on the host outside the managed sandbox".to_string()
                        }),
                        next_command: other.next_command(),
                    }
                } else if other.exit_code() == 2 {
                    WorkspaceError::UsageError(other.to_string())
                } else {
                    WorkspaceError::Io(std::io::Error::other(other.to_string()))
                }
            }
        }
    }
}

