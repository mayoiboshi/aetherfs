use std::path::{Path, PathBuf};

use aetherfs_apfs::TreeUsage;
use aetherfs_cas::{AetherHome, CasStore, WorkspaceRecord};

use crate::WorkspaceError;
use crate::git_util::validate_component;
use crate::accounting::build_workspace_space_accounting;
use crate::types::{SnapshotMeta, TreeUsageSummary, WorkspaceDetail, WorkspacePaths};

/// High-level manager for AetherFS workspaces backed by `CasStore` and APFS.
#[derive(Debug)]
pub struct WorkspaceManager {
    pub(crate) store: CasStore,
}

impl WorkspaceManager {
    /// Opens a manager with the default `AetherHome` (`$AETHERFS_HOME` or `$HOME/.aetherfs`).
    pub fn open_default() -> Result<Self, WorkspaceError> {
        let home = AetherHome::open_default()?;
        Self::open(home)
    }

    /// Opens a manager for a given `AetherHome` (creating `meta.db` if absent).
    pub fn open(home: AetherHome) -> Result<Self, WorkspaceError> {
        Ok(Self {
            store: CasStore::open(home)?,
        })
    }

    /// Wraps an existing `CasStore`.
    pub fn from_store(store: CasStore) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &CasStore {
        &self.store
    }

    pub fn home(&self) -> &AetherHome {
        self.store.home()
    }

    pub(crate) fn check_unfinished(&self, id: &str) -> Result<(), WorkspaceError> {
        if let Some(op) = self.store.journals()?.pending_workspace_op(id)? {
            let rollback = op == aetherfs_cas::JournalOp::Rollback;
            return Err(WorkspaceError::PolicyRefusal {
                code: if rollback {
                    "ROLLBACK_PENDING"
                } else {
                    "WORKSPACE_DELETE_PENDING"
                },
                message: format!("Interrupted {op:?} on {id}"),
                recovery: "Review the retained directories and run afs repair before writing"
                    .into(),
                next_command: Some(if rollback {
                    format!("afs rollback --ws {id} --history --json")
                } else {
                    "afs repair --json".into()
                }),
            });
        }
        Ok(())
    }

    pub(crate) fn check_pending_deletion(&self, project: &str) -> Result<(), WorkspaceError> {
        if self.store.db().unfinished_project_deletion(project)? {
            return Err(WorkspaceError::PolicyRefusal {
                code: "PROJECT_DELETE_PENDING",
                message: "A project removal still needs recovery".into(),
                recovery: "Review pending batches, then run afs repair".into(),
                next_command: Some("afs project deletions --pending".into()),
            });
        }
        Ok(())
    }

    pub fn workspace_guard(
        &self, ws_id: &str, exclusive: bool,
    ) -> Result<(aetherfs_apfs::OperationLock, aetherfs_apfs::OperationLock), WorkspaceError> {
        let maintenance = self.home().maintenance_guard(false)?;
        if let Some(ws) = self.store.db().get_workspace(ws_id)?
            && let Some(pid) = ws.project_id
        {
            self.check_pending_deletion(&pid)?;
        }
        let paths = self.workspace_paths(ws_id)?;
        let path = self.home().workspaces_dir().join(format!(".{ws_id}.lock"));
        let lease = aetherfs_apfs::try_operation_lock(&path, exclusive).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                WorkspaceError::PolicyRefusal {
                    code: "WORKSPACE_BUSY",
                    message: format!("{ws_id} is in use"),
                    recovery: "Wait until the running command or workspace operation finishes".into(),
                    next_command: None,
                }
            } else {
                WorkspaceError::Io(e)
            }
        })?;
        self.check_unfinished(ws_id)?;
        if !paths.root.is_dir() {
            return Err(WorkspaceError::NotFound(format!("workspace {ws_id}")));
        }
        Ok((maintenance, lease))
    }

    /// A single managed writer, independent of the shared lifecycle lease.
    pub fn writer_guard(&self, id: &str) -> Result<aetherfs_apfs::OperationLock, WorkspaceError> {
        let paths = self.workspace_paths(id)?;
        let path = paths.meta.join("writer.lock");
        aetherfs_apfs::try_operation_lock(&path, true).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                WorkspaceError::PolicyRefusal {
                    code: "WORKSPACE_BUSY",
                    message: format!("{id} already has a managed writer"),
                    recovery: "Wait for the current writer or use a separate workspace from a verified checkpoint".into(),
                    next_command: Some(format!("afs context --ws {id} --json")),
                }
            } else { WorkspaceError::Io(e) }
        })
    }

    /// Canonical path layout for `ws_id`.
    pub fn workspace_paths(&self, ws_id: &str) -> Result<WorkspacePaths, WorkspaceError> {
        validate_component(ws_id, "ws_id")?;
        let root = self.store.home().workspaces_dir().join(ws_id);
        Ok(WorkspacePaths {
            work: root.join("work"),
            outputs: root.join("outputs"),
            tmp: root.join("tmp"),
            meta: root.join(".aetherfs"),
            agent_home: root.join(".agent-home"),
            index_md: root.join("INDEX.md"),
            artifacts_dir: root.join("work").join("artifacts"),
            outputs_dir: root.join("outputs"),
            root,
        })
    }

    /// Fetches a workspace record by ID or returns `WorkspaceError::NotFound`.
    pub fn get_workspace(&self, ws_id: &str) -> Result<WorkspaceRecord, WorkspaceError> {
        validate_component(ws_id, "ws_id")?;
        self.store
            .db()
            .get_workspace(ws_id)?
            .ok_or_else(|| WorkspaceError::NotFound(format!("workspace `{ws_id}` not found")))
    }

    /// Lists all workspace records known to the metadata DB (ordered by creation time).
    pub fn list_workspaces(&self) -> Result<Vec<WorkspaceRecord>, WorkspaceError> {
        Ok(self.store.db().list_workspaces()?)
    }

    /// Lists workspaces that are not in `removed` state.
    pub fn list_active_workspaces(&self) -> Result<Vec<WorkspaceRecord>, WorkspaceError> {
        Ok(self
            .list_workspaces()?
            .into_iter()
            .filter(|w| w.state != "removed")
            .collect())
    }

    /// Returns full workspace detail including live APFS tree usage and metadata collections.
    pub fn workspace_detail(&self, ws_id: &str) -> Result<WorkspaceDetail, WorkspaceError> {
        let workspace = self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;

        let managed_live = aetherfs_host_session_live(&paths.root, ws_id);
        let mut health = self.inspect_workspace_health(&workspace, &paths, managed_live);
        if workspace.state == "active" && let Err(err) = self.check_live_assets(ws_id) {
            health.status = "degraded".to_string();
            health.degraded = true;
            health.identity_review |= err.error_code() == "ASSET_DEVICE_CHANGED";
            health.warnings.push(err.to_string());
        }

        let mut work_usage = measure_optional_tree(&paths.work).map(TreeUsageSummary::from);
        let outputs_usage = measure_optional_tree(&paths.outputs).map(TreeUsageSummary::from);
        if workspace.state == "active" && work_usage.is_none() {
            work_usage = Some(TreeUsageSummary::default());
        }
        let mut live_usage = combine_usage(&work_usage, &outputs_usage);
        if workspace.state == "active" && live_usage.is_none() {
            live_usage = Some(TreeUsageSummary::default());
        }
        let mut space_accounting = build_workspace_space_accounting(&work_usage, &outputs_usage);
        if workspace.state == "active" && (health.dir_missing || outputs_usage.is_none()
            || work_usage.as_ref().is_none_or(|u| u.dir_count == 0)) {
            space_accounting.private_bytes = None;
            space_accounting.cow_shared_bytes = None;
            space_accounting.reclaimable_on_dehydrate_bytes = None;
        }

        let snapshots = self.store.db().list_snapshots_for_workspace(ws_id)?;
        let mut snapshot_meta = Vec::with_capacity(snapshots.len());
        let legacy: std::collections::HashSet<_> = if health.legacy_snapshot_count == 0 {
            Default::default()
        } else { self.store.db().list_legacy_snapshot_ids(ws_id)?.into_iter().collect() };
        let mut asset_history = self.store.db().asset_history(ws_id)?;
        for s in &snapshots {
            let complete = !legacy.contains(&s.snap_id);
            snapshot_meta.push(SnapshotMeta {
                asset_ids: asset_history.remove(&s.snap_id).unwrap_or_default(),
                snap_id: s.snap_id.clone(),
                complete,
                legacy: !complete,
            });
        }
        let artifacts = self.store.db().list_artifacts(Some(ws_id))?;
        let apply_events = self.store.db().list_apply_events(Some(ws_id), Some(100))?;
        let env_base = match workspace.env_id.as_deref() {
            Some(env_id) => self.store.db().get_env_base(env_id)?,
            None => None,
        };

        let git_repos = if workspace.state == "active" && paths.work.is_dir() {
            let origin_ref = if workspace.origin_path.is_empty() {
                None
            } else {
                Some(Path::new(&workspace.origin_path))
            };
            let mut repos = crate::git_util::discover_git_repos(&paths.work, origin_ref);
            let bound = self.store.db().list_workspace_repos(ws_id)?;
            for repo in &mut repos {
                if !repo.has_origin_counterpart
                    && let Some(b) = bound.iter().find(|b| b.rel_path == repo.rel_path)
                    && Path::new(&b.origin_path).join(".git").exists()
                {
                    repo.has_origin_counterpart = true;
                }
            }
            repos
        } else {
            Vec::new()
        };

        let workspace_repos = self.store.db().list_workspace_repos(ws_id)?;
        let inherited_changes = serde_json::from_str(&workspace.inherited_changes_json)
            .unwrap_or_default();
        let shortcut_path = crate::links::find_workspace_shortcut(self.home(), &workspace);

        Ok(WorkspaceDetail {
            mounted_assets: self.store.db().workspace_assets(ws_id)?,
            operation_origins: self.store.db().operation_origins(ws_id)?,
            workspace,
            paths,
            live_usage,
            work_usage,
            outputs_usage,
            snapshots,
            artifacts,
            apply_events,
            env_base,
            git_repos,
            workspace_repos,
            inherited_changes,
            snapshot_meta,
            health,
            space_accounting,
            shortcut_path,
        })
    }

    /// Ensures `ws_id` is active and has a present `work/` directory, returning its path.
    pub fn ensure_work_dir_present(&self, ws_id: &str) -> Result<PathBuf, WorkspaceError> {
        let ws = self.get_workspace(ws_id)?;
        if ws.state == "dehydrated" || ws.state == "removed" {
            return Err(WorkspaceError::PolicyRefusal {
                code: "WORKSPACE_DEHYDRATED",
                message: format!("workspace {ws_id} is in `{}` state", ws.state),
                recovery: format!("Rehydrate the workspace first with `afs rehydrate --ws {ws_id}`"),
                next_command: Some(format!("afs rehydrate --ws {ws_id}")),
            });
        }
        let work = self.workspace_paths(ws_id)?.work;
        if !work.is_dir() {
            return Err(WorkspaceError::NotFound(format!(
                "work directory missing for workspace {ws_id}: {}",
                work.display()
            )));
        }
        Ok(work)
    }
}

fn aetherfs_host_session_live(root: &Path, ws_id: &str) -> bool {
    let Ok(bytes) = std::fs::read(root.join(".aetherfs").join("session.json")) else {
        return false;
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    let pid = v.get("pid").and_then(|p| p.as_u64()).unwrap_or(0);
    let writer = root.join(".aetherfs/writer.lock");
    v.get("ws_id").and_then(|w| w.as_str()) == Some(ws_id)
        && pid > 0
        && writer.is_file()
        && aetherfs_apfs::try_operation_lock(&writer, false)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
}

pub(crate) fn measure_optional_tree(path: &Path) -> Option<TreeUsage> {
    if !path.exists() {
        return None;
    }
    aetherfs_apfs::measure_tree_usage(path).ok()
}

pub(crate) fn combine_usage(
    a: &Option<TreeUsageSummary>,
    b: &Option<TreeUsageSummary>,
) -> Option<TreeUsageSummary> {
    match (a, b) {
        (None, None) => None,
        (Some(u), None) | (None, Some(u)) => Some(u.clone()),
        (Some(x), Some(y)) => {
            let private = match (x.private_bytes, y.private_bytes) {
                (Some(px), Some(py)) => Some(px.saturating_add(py)),
                _ => None,
            };
            let saved = private.map(|p| {
                let logical = x.logical_bytes.saturating_add(y.logical_bytes);
                if p <= logical { logical - p } else { 0 }
            });
            Some(TreeUsageSummary {
                logical_bytes: x.logical_bytes.saturating_add(y.logical_bytes),
                allocated_bytes: x.allocated_bytes.saturating_add(y.allocated_bytes),
                private_bytes: private,
                saved_bytes: saved,
                file_count: x.file_count.saturating_add(y.file_count),
                dir_count: x.dir_count.saturating_add(y.dir_count),
                symlink_count: x.symlink_count.saturating_add(y.symlink_count),
            })
        }
    }
}
