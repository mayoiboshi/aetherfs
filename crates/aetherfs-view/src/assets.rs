//! Authenticated project library and workspace mount operations.
use super::handlers::{error_response, expand_tilde, workspace_error_response};
use aetherfs_cas::AetherHome;
use aetherfs_workspace::{IdentityScope, WorkspaceError, WorkspaceManager};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};

type ResultJson = Result<Json<Value>, Response>;
type Pair = Path<(String, String)>;

async fn run(
    home: AetherHome,
    f: impl FnOnce(WorkspaceManager) -> Result<Value, WorkspaceError> + Send + 'static,
) -> ResultJson {
    tokio::task::spawn_blocking(move || WorkspaceManager::open(home).and_then(f))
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdentityRequest {
    confirm: Option<String>,
}

pub(crate) async fn workspace_identities(
    State(home): State<AetherHome>,
    Path(id): Path<String>,
    Json(body): Json<IdentityRequest>,
) -> ResultJson {
    run(home, move |mgr| {
        let review =
            mgr.repair_identities(IdentityScope::Workspace(&id), body.confirm.as_deref())?;
        Ok(json!(review))
    })
    .await
}

pub(crate) async fn library_identities(
    State(home): State<AetherHome>,
    Path(id): Path<String>,
    Json(body): Json<IdentityRequest>,
) -> ResultJson {
    run(home, move |mgr| {
        let review =
            mgr.repair_identities(IdentityScope::ProjectAssets(&id), body.confirm.as_deref())?;
        Ok(json!(review))
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct Import {
    source_path: String,
    name: Option<String>,
}

pub(crate) async fn library(
    State(home): State<AetherHome>,
    Path(project): Path<String>,
) -> ResultJson {
    run(home, move |mgr| {
        let assets = mgr.list_project_assets(&project)?;
        Ok(json!({"project_id":project,"count":assets.len(),"assets":assets}))
    })
    .await
}

pub(crate) async fn import(
    State(home): State<AetherHome>,
    Path(project): Path<String>,
    Json(body): Json<Import>,
) -> ResultJson {
    run(home, move |mgr| {
        let path = expand_tilde(&body.source_path);
        if !path.is_absolute() {
            return Err(WorkspaceError::UsageError(
                "Choose an absolute asset path".into(),
            ));
        }
        let (asset, reused) = mgr.import_project_asset(&project, &path, body.name.as_deref())?;
        Ok(json!({"asset_id":asset.asset_id,"asset":asset,"reused":reused,"project_id":project}))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DisplayName {
    display_name: Option<String>,
    #[serde(default)]
    reset: bool,
    expected_display_name: Option<String>,
}

pub(crate) async fn set_display_name(
    State(home): State<AetherHome>,
    Path((project, id)): Pair,
    Json(body): Json<DisplayName>,
) -> ResultJson {
    if body.reset == body.display_name.is_some() {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "INVALID_DISPLAY_NAME",
            "Supply a display_name or explicitly request reset.",
        ));
    }
    run(home, move |mgr| {
        let asset = mgr.set_asset_display_name(
            &project, &id, body.display_name.as_deref(), body.expected_display_name.as_deref(),
        )?;
        Ok(json!({"asset_id":id,"project_id":project,"mount_path":format!("inputs/{}",asset.name),"asset":asset}))
    }).await
}

pub(crate) async fn verify(
    State(home): State<AetherHome>,
    Path((project, id)): Pair,
) -> ResultJson {
    run(home, move |mgr| {
        Ok(json!({"verified":true,"asset":mgr.verify_project_asset(&project,&id)?}))
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct Confirm {
    confirm: String,
}

pub(crate) async fn remove(
    State(home): State<AetherHome>,
    Path((project, id)): Pair,
    Json(body): Json<Confirm>,
) -> ResultJson {
    if body.confirm != id {
        return Err(error_response(
            StatusCode::CONFLICT,
            "ASSET_CONFIRM_REQUIRED",
            "Confirmation must match the asset ID",
        ));
    }
    run(home, move |mgr| {
        mgr.delete_project_asset(&project, &id)?;
        Ok(json!({"removed":true,"asset_id":id}))
    })
    .await
}

pub(crate) async fn mounts(State(home): State<AetherHome>, Path(ws): Path<String>) -> ResultJson {
    run(home, move |mgr| {
        let assets = mgr.workspace_assets(&ws)?;
        Ok(json!({"ws_id":ws,"count":assets.len(),"assets":assets}))
    })
    .await
}

pub(crate) async fn mount(State(home): State<AetherHome>, Path((ws, id)): Pair) -> ResultJson {
    run(home, move |mgr| {
        let a = mgr.mount_asset(&ws, &id)?;
        Ok(json!({"ws_id":ws,"asset":a,"mounted":true,"mount_path":format!("inputs/{}",a.name)}))
    })
    .await
}
pub(crate) async fn unmount(State(home): State<AetherHome>, Path((ws, id)): Pair) -> ResultJson {
    run(home, move |mgr| {
        let a = mgr.unmount_asset(&ws, &id)?;
        Ok(json!({"ws_id":ws,"asset":a,"mounted":false}))
    })
    .await
}
pub(crate) async fn reveal(State(home): State<AetherHome>, Path((ws, id)): Pair) -> ResultJson {
    run(home, move |mgr| {
        let _guard = mgr.workspace_guard(&ws, false)?;
        let path = mgr.mounted_asset_link(&ws, &id)?;
        let status = std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(&path)
            .status()?;
        if !status.success() {
            return Err(std::io::Error::other("Finder failed to reveal mount").into());
        }
        Ok(json!({"ws_id":ws,"asset_id":id,"ok":true}))
    })
    .await
}
