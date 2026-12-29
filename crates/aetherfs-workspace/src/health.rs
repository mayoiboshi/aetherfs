use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use aetherfs_cas::WorkspaceRecord;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::types::{InheritedChange, WorkspacePaths};
use crate::{WorkspaceError, WorkspaceManager};

/// Health and integrity status of a workspace's on-disk and DB metadata state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceHealth {
    pub status: String,
    #[serde(default)]
    pub identity_review: bool,
    pub degraded: bool,
    pub external_writes_detected: bool,
    pub external_files_while_dehydrated: bool,
    pub dir_missing: bool,
    pub corrupt_metadata: bool,
    pub legacy_snapshot_count: usize,
    pub warnings: Vec<String>,
}

impl Default for WorkspaceHealth {
    fn default() -> Self {
        Self {
            status: "healthy".into(),
            identity_review: false,
            degraded: false,
            external_writes_detected: false,
            external_files_while_dehydrated: false,
            dir_missing: false,
            corrupt_metadata: false,
            legacy_snapshot_count: 0,
            warnings: Vec::new(),
        }
    }
}

pub(crate) fn is_ignored_fs_noise(name: &std::ffi::OsStr) -> bool {
    name == ".metadata_never_index" || name == ".DS_Store"
}

/// Returns true when `dir` contains any entry other than Spotlight/Finder metadata files.
pub(crate) fn dir_has_external_entries(dir: &Path) -> bool {
    match dir.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return true,
        Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
    }
    for item in WalkDir::new(dir).min_depth(1).max_depth(1).follow_links(false) {
        match item {
            Ok(entry) if entry.file_type().is_file() && is_ignored_fs_noise(entry.file_name()) => continue,
            Ok(_) => return true,
            Err(_) => return true,
        }
    }
    false
}

fn metadata_is_corrupt(labels_json: &str, inherited_json: &str) -> (bool, Vec<String>) {
    let mut corrupt = false;
    let mut warnings = Vec::new();
    if serde_json::from_str::<BTreeMap<String, String>>(labels_json).is_err() {
        corrupt = true;
        warnings.push("labels_json is invalid or corrupt; falling back to empty labels".to_string());
    }
    if serde_json::from_str::<Vec<InheritedChange>>(inherited_json).is_err() {
        corrupt = true;
        warnings.push(
            "inherited_changes_json is invalid or corrupt; falling back to empty inherited changes"
                .to_string(),
        );
    }
    (corrupt, warnings)
}

impl WorkspaceManager {
    /// Inspects workspace health without mutating on-disk state or failing on missing directories.
    pub fn inspect_workspace_health(
        &self,
        ws: &WorkspaceRecord,
        paths: &WorkspacePaths,
        managed_live: bool,
    ) -> WorkspaceHealth {
        let mut health = WorkspaceHealth::default();

        let (corrupt, corrupt_warnings) =
            metadata_is_corrupt(&ws.labels_json, &ws.inherited_changes_json);
        health.corrupt_metadata = corrupt;
        health.warnings.extend(corrupt_warnings);
        if corrupt {
            health.degraded = true;
        }

        let root_missing = !paths.root.is_dir();
        let work_missing = !paths.work.is_dir();
        if root_missing {
            health.dir_missing = true;
            health.warnings
                .push(format!("workspace root directory is missing: {}", paths.root.display()));
        }
        if ws.state == "active" {
            if root_missing || work_missing {
                health.dir_missing = true;
                health.degraded = true;
                if !root_missing && work_missing {
                    health.warnings.push(format!(
                        "active workspace work/ directory is missing: {}",
                        paths.work.display()
                    ));
                }
            }
        }

        if ws.state == "dehydrated"
            && (dir_has_external_entries(&paths.work) || dir_has_external_entries(&paths.outputs))
        {
            health.external_files_while_dehydrated = true;
            health.warnings.push(
                "external files detected inside work/ or outputs/ while workspace is dehydrated; rehydrate will refuse to overwrite them"
                    .to_string(),
            );
        }

        if ws.state == "active" && !managed_live && paths.work.is_dir() {
            match self.detect_unmanaged_live_writes(ws, paths) {
                Ok(true) => {
                    health.external_writes_detected = true;
                    health.warnings.push(
                        "unmanaged live modifications detected in work/ since latest checkpoint (workspace opened outside afs run)"
                            .to_string(),
                    );
                }
                Ok(false) => {}
                Err(e) => {
                    if e.error_code() == "SCRATCH_DEVICE_CHANGED" {
                        health.degraded = true;
                        health.identity_review = true;
                    }
                    health.warnings
                        .push(format!("could not verify live modifications: {e}"));
                }
            }
        }

        match self.store.db().list_legacy_snapshot_ids(&ws.ws_id) {
            Ok(legacy) => {
                health.legacy_snapshot_count = legacy.len();
                if !legacy.is_empty() {
                    health.warnings.push(format!(
                        "{} legacy snapshot(s) lack a complete v2 Git manifest (run `afs repair --migrate-legacy` to evaluate safe migration)",
                        legacy.len()
                    ));
                }
            }
            Err(e) => {
                health.warnings
                    .push(format!("could not inspect legacy snapshots: {e}"));
            }
        }

        health.status = if health.degraded {
            "degraded".to_string()
        } else if !health.warnings.is_empty()
            || health.external_writes_detected
            || health.external_files_while_dehydrated
        {
            "warning".to_string()
        } else {
            "healthy".to_string()
        };
        health
    }

    fn detect_unmanaged_live_writes(
        &self,
        ws: &WorkspaceRecord,
        paths: &WorkspacePaths,
    ) -> Result<bool, WorkspaceError> {
        let head_id = match ws.head_snapshot_id.as_deref() {
            Some(id) => id,
            None => return Ok(false),
        };
        let snap = match self.store.db().get_snapshot(head_id)? {
            Some(s) => s,
            None => return Ok(false),
        };
        let snap_entries = self.store.db().list_snapshot_entries(&snap.snap_id, Some("work"))?;
        let git_entries = self.store.db().git_manifest(&snap.snap_id)?.unwrap_or_default();

        #[derive(PartialEq, Eq)]
        struct Sig {
            kind: String,
            target: Option<String>,
            size: i64,
            mode: i64,
            mtime_secs: i64,
            mtime_nanos: i64,
        }

        let mut expected: HashMap<String, Sig> = HashMap::new();
        for e in snap_entries.iter().chain(git_entries.iter()) {
            if e.scope != "work" {
                continue;
            }
            expected.insert(
                e.rel_path.clone(),
                Sig {
                    kind: e.kind.clone(),
                    target: e.symlink_target.clone(),
                    size: e.size_bytes,
                    mode: e.mode,
                    mtime_secs: e.mtime_secs,
                    mtime_nanos: e.mtime_nanos,
                },
            );
        }

        let mut seen = std::collections::HashSet::new();
        let skip_scratch = self.managed_scratch(&ws.ws_id, &paths.work)?;
        for item in WalkDir::new(&paths.work).min_depth(1).follow_links(false).into_iter()
            .filter_entry(|e| !skip_scratch || e.depth() != 1 || e.file_name() != "scratch")
        {
            let item = match item {
                Ok(i) => i,
                Err(_) => return Ok(true),
            };
            let rel = match item.path().strip_prefix(&paths.work) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            if is_ignored_fs_noise(item.file_name()) {
                continue;
            }
            seen.insert(rel.clone());
            let Ok(meta) = item.path().symlink_metadata() else {
                return Ok(true);
            };
            let kind = if meta.file_type().is_symlink() {
                "symlink"
            } else if meta.is_dir() {
                "dir"
            } else if meta.is_file() {
                "file"
            } else {
                "other"
            };
            let mode = meta.mode() & 0o7777;
            let sig = Sig {
                kind: kind.to_string(),
                target: if kind == "symlink" {
                    Some(std::fs::read_link(item.path())?.to_string_lossy().into_owned())
                } else { None },
                size: meta.len() as i64,
                mode: mode as i64,
                mtime_secs: meta.mtime(),
                mtime_nanos: meta.mtime_nsec(),
            };
            let is_git_internal = rel.split('/').any(|p| p == ".git");
            match expected.get(&rel) {
                None => return Ok(true),
                Some(exp) => {
                    let mount = exp.target.as_deref().is_some_and(|t| Path::new(t).starts_with(self.home().assets_dir()));
                    if exp.kind != sig.kind || exp.target != sig.target || (!mount && exp.mode != sig.mode) {
                        return Ok(true);
                    }
                    if sig.kind == "file" {
                        if exp.size != sig.size {
                            return Ok(true);
                        }
                        if !is_git_internal
                            && (exp.mtime_secs != sig.mtime_secs || exp.mtime_nanos != sig.mtime_nanos)
                        {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        for (rel, sig) in &expected {
            if sig.kind == "dir" {
                continue;
            }
            if !seen.contains(rel) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
