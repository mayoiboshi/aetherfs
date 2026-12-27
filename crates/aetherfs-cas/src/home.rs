use std::fs;
use std::path::{Path, PathBuf};

use aetherfs_apfs::{is_apfs, write_metadata_never_index};

use crate::CasError;

/// Directory layout and path helpers for an AetherFS state home on APFS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AetherHome {
    root: PathBuf,
}

impl AetherHome {
    /// Opens (creating if needed) the default home:
    /// `$AETHERFS_HOME` if non-empty, otherwise `$HOME/.aetherfs`.
    pub fn open_default() -> Result<Self, CasError> {
        Self::open(Self::default_path()?)
    }

    /// Resolve the configured path without initializing an AetherFS home.
    pub fn default_path() -> Result<PathBuf, CasError> {
        if let Some(env_home) = std::env::var_os("AETHERFS_HOME") {
            if !env_home.is_empty() {
                return Ok(PathBuf::from(env_home));
            }
        }
        let home = std::env::var_os("HOME").ok_or_else(|| {
            CasError::InvalidInput("neither AETHERFS_HOME nor HOME environment variable is set".into())
        })?;
        Ok(PathBuf::from(home).join(".aetherfs"))
    }

    /// Creates the directory skeleton under `root` and verifies `root` resides on APFS.
    pub fn open(root: PathBuf) -> Result<Self, CasError> {
        let check_target = if root.is_absolute() {
            root.clone()
        } else {
            std::env::current_dir()
                .map_err(|e| CasError::io(".", e))?
                .join(&root)
        };

        let mut probe = check_target.as_path();
        while !probe.exists() {
            match probe.parent() {
                Some(parent) => probe = parent,
                None => return Err(CasError::UnsupportedFilesystem(root)),
            }
        }
        if !is_apfs(probe).map_err(CasError::from)? {
            return Err(CasError::UnsupportedFilesystem(probe.to_path_buf()));
        }

        for sub in [
            "",
            "cas",
            "assets",
            "env",
            "bases/git",
            "workspaces",
            "views",
            "journals",
            "quarantine",
            "tmp",
            "deliveries",
            "backups",
        ] {
            let dir = if sub.is_empty() {
                check_target.clone()
            } else {
                check_target.join(sub)
            };
            fs::create_dir_all(&dir).map_err(|e| CasError::io(&dir, e))?;
        }

        if !check_target.join(".metadata_never_index").symlink_metadata().is_ok_and(|m| m.is_file()) {
            write_metadata_never_index(&check_target).map_err(CasError::from)?;
        }
        // Resolve the configured home once, after creation. All generated paths
        // must use the same canonical prefix as the UI's strict open allowlist.
        let root = fs::canonicalize(&check_target).map_err(|e| CasError::io(&check_target, e))?;
        Ok(Self { root })
    }

    pub fn maintenance_guard(&self, exclusive: bool) -> Result<aetherfs_apfs::OperationLock, CasError> {
        let path = self.root().join(".maintenance.lock");
        aetherfs_apfs::try_operation_lock(&path, exclusive).map_err(|e| CasError::io(&path, e))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn assets_dir(&self) -> PathBuf {
        self.root.join("assets")
    }

    pub fn cas_dir(&self) -> PathBuf {
        self.root.join("cas")
    }

    pub fn env_dir(&self) -> PathBuf {
        self.root.join("env")
    }

    pub fn bases_dir(&self) -> PathBuf {
        self.root.join("bases")
    }

    pub fn git_bases_dir(&self) -> PathBuf {
        self.root.join("bases/git")
    }

    pub fn workspaces_dir(&self) -> PathBuf {
        self.root.join("workspaces")
    }

    pub fn views_dir(&self) -> PathBuf {
        self.root.join("views")
    }

    pub fn journals_dir(&self) -> PathBuf {
        self.root.join("journals")
    }

    pub fn quarantine_dir(&self) -> PathBuf {
        self.root.join("quarantine")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn deliveries_dir(&self) -> PathBuf {
        self.root.join("deliveries")
    }

    pub fn backups_dir(&self) -> PathBuf {
        self.root.join("backups")
    }

    pub fn delivery_dir(&self, delivery_id: &str) -> PathBuf {
        self.deliveries_dir().join(delivery_id)
    }

    pub fn meta_db_path(&self) -> PathBuf {
        self.root.join("meta.db")
    }

    pub fn env_base_dir(&self, env_id: &str) -> PathBuf {
        self.env_dir().join(env_id)
    }

    pub fn env_base_tree(&self, env_id: &str) -> PathBuf {
        self.env_base_dir(env_id).join("tree")
    }

    pub fn git_base_dir(&self, base_key: &str) -> PathBuf {
        self.git_bases_dir().join(base_key)
    }
}
