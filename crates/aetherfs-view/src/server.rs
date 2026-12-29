use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::process::{Command, Stdio};

use aetherfs_cas::AetherHome;
use axum::Router;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use rand::RngCore;

use crate::ViewError;
use crate::auth::{AuthGuardState, guard_api, guard_host, inject_ui_token};
use crate::handlers;

pub(crate) const INDEX_HTML: &str = include_str!(concat!(env!("OUT_DIR"), "/index.html"));

/// Configuration for binding and running the local AetherFS UI server.
#[derive(Debug, Clone)]
pub struct UiConfig {
    pub home: AetherHome,
    pub port: u16,
    pub token: Option<String>,
    pub open_browser: bool,
}

/// A bound local HTTP server that can be served until a shutdown signal resolves.
pub struct BoundUiServer {
    listener: tokio::net::TcpListener,
    addr: SocketAddr,
    token: String,
    home: AetherHome,
}

impl BoundUiServer {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/?token={}", self.addr.port(), self.token)
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.addr.port())
    }

    pub async fn serve_until<F>(self, shutdown: F) -> Result<(), ViewError>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let app = build_router(self.home, self.token);
        axum::serve(self.listener, app)
            .with_graceful_shutdown(shutdown)
            .await
            .map_err(|e| ViewError::Serve(e.to_string()))
    }
}

/// Generates a cryptographically random 32-character lowercase hex token (16 bytes).
pub(crate) fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub async fn bind_server(cfg: UiConfig) -> Result<BoundUiServer, ViewError> {
    let token = match cfg.token {
        Some(t) if !t.is_empty() => t,
        _ => generate_token(),
    };
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((
        Ipv4Addr::LOCALHOST,
        cfg.port,
    )))
    .await?;
    let addr = listener.local_addr()?;
    Ok(BoundUiServer {
        listener,
        addr,
        token,
        home: cfg.home,
    })
}

pub async fn serve(cfg: UiConfig) -> Result<(), ViewError> {
    let open_browser = cfg.open_browser;
    let bound = bind_server(cfg).await?;
    if open_browser {
        let url = bound.url();
        tokio::task::spawn_blocking(move || {
            let _ = Command::new("open")
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        });
    }
    bound
        .serve_until(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
}

fn build_router(home: AetherHome, token: String) -> Router {
    let api = Router::new()
        .route("/status", get(handlers::status))
        .route("/workspaces/{id}/storage-review", get(crate::storage::review))
        .route("/workspaces/{id}/history/preview", post(crate::storage::preview))
        .route("/workspaces/{id}/history/apply", post(crate::storage::apply))
        .route("/scratch", get(crate::scratch::usage))
        .route("/scratch/preview", post(crate::scratch::preview))
        .route("/scratch/clean", post(crate::scratch::clean))
        .route("/activity", get(handlers::activity))
        .route("/config", get(handlers::get_config).post(handlers::update_config))
        .route("/workspaces", get(handlers::list_workspaces))
        .route("/workspaces/spawn", post(handlers::spawn_workspace))
        .route(
            "/workspaces/{id}",
            get(handlers::workspace_detail).delete(handlers::delete_workspace),
        )
        .route(
            "/workspaces/{id}/delete-preflight",
            get(handlers::workspace_delete_preflight),
        )
        .route(
            "/workspaces/{id}/launch-agent",
            post(handlers::launch_agent),
        )
        .route("/agents", get(handlers::list_agents))
        .route(
            "/workspaces/{id}/sessions",
            get(handlers::workspace_sessions),
        )
        .route(
            "/workspaces/{id}/files/tree",
            get(handlers::workspace_folder_tree),
        )
        .route(
            "/workspaces/{id}/files/content",
            get(handlers::workspace_folder_file),
        )
        .route(
            "/workspaces/{id}/files/raw",
            get(handlers::workspace_folder_raw),
        )
        .route(
            "/workspaces/{id}/files/promote-to-docs",
            post(handlers::workspace_promote_to_docs),
        )
        .route(
            "/workspaces/{id}/inputs/import",
            post(handlers::workspace_import_inputs),
        )
        .route(
            "/workspaces/{id}/inputs/delete",
            post(handlers::workspace_delete_input),
        )
        .route("/projects/{id}/assets",get(crate::assets::library).post(crate::assets::import))
        .route("/projects/{id}/assets/{asset}",axum::routing::delete(crate::assets::remove))
        .route("/projects/{id}/assets/{asset}/verify",post(crate::assets::verify))
        .route("/projects/{id}/assets/{asset}/display-name", post(crate::assets::set_display_name))
        .route("/workspaces/{id}/assets",get(crate::assets::mounts))
        .route("/workspaces/{id}/identity-repair", post(crate::assets::workspace_identities))
        .route("/projects/{id}/identity-repair", post(crate::assets::library_identities))
        .route("/workspaces/{id}/assets/{asset}/mount",post(crate::assets::mount))
        .route("/workspaces/{id}/assets/{asset}/unmount",post(crate::assets::unmount))
        .route("/workspaces/{id}/assets/{asset}/reveal",post(crate::assets::reveal))
        .route("/workspaces/{id}/context", get(handlers::workspace_context))
        .route("/workspaces/{id}/overlaps", get(handlers::overlaps))
        .route("/projects", get(handlers::list_projects).post(handlers::create_project))
        .route(
            "/projects/{id}",
            get(handlers::project_detail).delete(handlers::delete_project),
        )
        .route("/project-deletions", get(handlers::project_deletions))
        .route(
            "/projects/{id}/delete-preflight",
            get(handlers::project_delete_preflight),
        )
        .route(
            "/projects/{id}/repos",
            post(handlers::project_add_repo)
                .patch(handlers::project_change_repo)
                .delete(handlers::project_change_repo),
        )
        .route("/workspaces/{id}/repos", post(handlers::workspace_add_repo))
        .route("/workspaces/{id}/move", post(handlers::move_workspace))
        .route(
            "/workspaces/{id}/artifact-content",
            get(handlers::artifact_content),
        )
        .route("/workspaces/{id}/diff", get(handlers::diff))
        .route("/workspaces/{id}/code-view/tree", get(handlers::code_view_tree))
        .route("/workspaces/{id}/code-view/file", get(handlers::code_view_file))
        .route(
            "/workspaces/{id}/code-view/materialize",
            post(handlers::code_view_materialize),
        )
        .route(
            "/workspaces/{id}/snapshots/{snap_id}/materialize",
            post(handlers::materialize_snapshot),
        )
        .route(
            "/workspaces/{id}/rollbacks",
            get(handlers::rollback_history),
        )
        .route(
            "/workspaces/{id}/snapshots/{snap_id}/rollback",
            get(handlers::rollback_preview).post(handlers::rollback_confirm),
        )
        .route(
            "/workspaces/{id}/apply/preview",
            post(handlers::apply_preview),
        )
        .route(
            "/workspaces/{id}/apply/confirm",
            post(handlers::apply_confirm),
        )
        .route(
            "/workspaces/{id}/artifact-versions",
            get(handlers::artifact_versions),
        )
        .route(
            "/workspaces/{id}/artifact-versions/{version_id}/content",
            get(handlers::artifact_version_content),
        )
        .route(
            "/workspaces/{id}/checkpoint",
            post(handlers::create_checkpoint),
        )
        .route(
            "/workspaces/{id}/deliveries",
            get(handlers::list_workspace_deliveries).post(handlers::create_workspace_delivery),
        )
        .route("/deliveries/{delivery_id}", get(handlers::get_delivery_detail))
        .route("/deliveries/{delivery_id}/revoke", post(handlers::revoke_delivery))
        .route(
            "/deliveries/{delivery_id}/apply/preview",
            post(handlers::delivery_apply_preview),
        )
        .route(
            "/deliveries/{delivery_id}/apply/confirm",
            post(handlers::delivery_apply_confirm),
        )
        .route(
            "/deliveries/{delivery_id}/code-view/tree",
            get(handlers::delivery_code_view_tree),
        )
        .route(
            "/deliveries/{delivery_id}/code-view/file",
            get(handlers::delivery_code_view_file),
        )
        .route(
            "/deliveries/{delivery_id}/code-view/materialize",
            post(handlers::delivery_code_view_materialize),
        )
        .route("/open", post(handlers::open_path))
        .route("/pick-directory", post(handlers::pick_directory))
        .route("/pick-files", post(handlers::pick_files))
        .route("/auth/password", post(handlers::auth_password))
        .layer(middleware::from_fn_with_state(
            AuthGuardState {
                home: home.clone(),
                token: token.clone(),
            },
            guard_api,
        ))
        .with_state(home.clone());

    let public_auth = Router::new()
        .route("/auth/status", get(handlers::auth_status))
        .route("/auth/setup", post(handlers::auth_setup))
        .route("/auth/login", post(handlers::auth_login))
        .route("/auth/logout", post(handlers::auth_logout))
        .layer(middleware::from_fn(guard_host))
        .layer(middleware::from_fn_with_state(
            token,
            inject_ui_token,
        ))
        .with_state(home);

    Router::new()
        .route("/", get(index_handler))
        .nest("/api", public_auth)
        .nest("/api", api)
}

async fn index_handler() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"))],
        INDEX_HTML,
    )
}
