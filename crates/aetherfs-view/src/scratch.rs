//! On-demand scratch accounting is separate from activity polling.
use crate::handlers::{error_response, workspace_error_response};
use aetherfs_cas::AetherHome;
use aetherfs_workspace::{
    ScratchCleanup, ScratchPreview, ScratchUsage, WorkspaceError, WorkspaceManager,
};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
    response::Response,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scope {
    ws: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    ws_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Confirm {
    ws_ids: Vec<String>,
    confirm: String,
}

pub(crate) async fn run<T: Send + 'static>(
    home: AetherHome,
    action: impl FnOnce(WorkspaceManager) -> Result<T, WorkspaceError> + Send + 'static,
) -> Result<Json<T>, Response> {
    tokio::task::spawn_blocking(move || WorkspaceManager::open(home).and_then(action))
        .await
        .map_err(|e| {
            error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "JOIN_ERROR",
                e.to_string(),
            )
        })?
        .map(Json)
        .map_err(workspace_error_response)
}

pub(crate) async fn usage(
    State(home): State<AetherHome>,
    Query(q): Query<Scope>,
) -> Result<Json<Vec<ScratchUsage>>, Response> {
    run(home, move |mgr| mgr.scratch_usage(q.ws.as_deref())).await
}

pub(crate) async fn preview(
    State(home): State<AetherHome>,
    Json(q): Json<Selection>,
) -> Result<Json<ScratchPreview>, Response> {
    run(home, move |mgr| mgr.preview_scratch(&q.ws_ids)).await
}

pub(crate) async fn clean(
    State(home): State<AetherHome>,
    Json(q): Json<Confirm>,
) -> Result<Json<ScratchCleanup>, Response> {
    run(home, move |mgr| mgr.clean_scratch(&q.ws_ids, &q.confirm)).await
}
