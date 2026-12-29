//! Local, token-authenticated HTTP and single-page UI for AetherFS workspaces.

pub mod auth;
mod agents;
mod assets;
mod delivery_status;
mod handlers;
mod scratch;
mod storage;
mod server;

use aetherfs_cas::CasError;
use aetherfs_workspace::WorkspaceError;
use thiserror::Error;

pub use agents::launch_deepseek_desktop;
pub use server::{BoundUiServer, UiConfig, bind_server, serve};

/// Errors produced while binding or serving the AetherFS view server.
#[derive(Debug, Error)]
pub enum ViewError {
    #[error(transparent)]
    Cas(#[from] CasError),

    #[error(transparent)]
    Workspace(#[from] WorkspaceError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("server error: {0}")]
    Serve(String),
}
