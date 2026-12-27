use std::fs;

use aetherfs_sandbox::{AgentProfile, SandboxConfig};

use crate::WorkspaceError;
use crate::WorkspaceManager;

impl WorkspaceManager {
    /// Builds a Seatbelt `SandboxConfig` for `ws_id` denying writes to the origin repo,
    /// git dir, and shared AetherFS storage internals.
    pub fn build_sandbox_config(
        &self,
        ws_id: &str,
        profile: AgentProfile,
        isolated_home: bool,
        allow_write: bool,
    ) -> Result<SandboxConfig, WorkspaceError> {
        let ws = self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;

        if !paths.root.exists() {
            return Err(WorkspaceError::NotFound(format!(
                "workspace directory does not exist: {}",
                paths.root.display()
            )));
        }

        let mut cfg = SandboxConfig::new(ws_id, &paths.root);
        cfg.profile = profile;
        cfg.isolated_home = isolated_home;

        if isolated_home {
            fs::create_dir_all(&cfg.agent_home()).map_err(WorkspaceError::Io)?;
        }

        if allow_write {
            cfg.allow_write = vec![
                paths.work.clone(),
                paths.outputs.clone(),
                paths.tmp.clone(),
            ];
            if !paths.meta.exists() {
                fs::create_dir_all(&paths.meta).map_err(WorkspaceError::Io)?;
            }
        }

        let home = self.store.home();
        let mut deny = vec![
            home.cas_dir(),
            home.assets_dir(),
            home.env_dir(),
            home.bases_dir(),
            home.journals_dir(),
            home.meta_db_path(),
            paths.meta.clone(),
        ];
        if !ws.origin_path.is_empty() {
            deny.push(std::path::PathBuf::from(&ws.origin_path));
        }
        if let Some(git_dir) = ws.origin_git_dir.as_deref().filter(|s| !s.is_empty()) {
            deny.push(std::path::PathBuf::from(git_dir));
        }
        for repo in self.store.db().list_workspace_repos(ws_id)? {
            if !repo.origin_path.is_empty() {
                deny.push(std::path::PathBuf::from(&repo.origin_path));
            }
            if let Some(gd) = repo.origin_git_dir.as_deref().filter(|s| !s.is_empty()) {
                deny.push(std::path::PathBuf::from(gd));
            }
        }
        deny.sort();
        deny.dedup();
        cfg.deny_write = deny;

        if paths.work.is_dir() {
            let _ = fs::create_dir_all(&paths.artifacts_dir);
        }
        cfg.extra_env.insert(
            "AETHERFS_ARTIFACTS".to_string(),
            paths.artifacts_dir.to_string_lossy().into_owned(),
        );

        Ok(cfg)
    }
}
