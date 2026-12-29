use crate::scratch::run;
use aetherfs_cas::AetherHome;
use aetherfs_workspace::{HistoryPlan, HistoryPolicy, StorageReview};
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Apply {
    policy: HistoryPolicy,
    confirm: String,
}
pub(crate) async fn review(
    State(home): State<AetherHome>,
    Path(id): Path<String>,
) -> Result<Json<StorageReview>, Response> {
    run(home, move |m| m.storage_review(&id)).await
}
pub(crate) async fn preview(
    State(home): State<AetherHome>,
    Path(id): Path<String>,
    Json(policy): Json<HistoryPolicy>,
) -> Result<Json<HistoryPlan>, Response> {
    run(home, move |m| m.history_retention(&id, policy, None)).await
}
pub(crate) async fn apply(
    State(home): State<AetherHome>,
    Path(id): Path<String>,
    Json(q): Json<Apply>,
) -> Result<Json<HistoryPlan>, Response> {
    run(home, move |m| {
        m.history_retention(&id, q.policy, Some(&q.confirm))
    })
    .await
}
