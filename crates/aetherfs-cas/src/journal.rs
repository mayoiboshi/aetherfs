use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use aetherfs_apfs::{atomic_write_file, fsync_dir, remove_tree_force};
use serde::{Deserialize, Serialize};

use crate::CasError;
use crate::db::{MetaDb, now_rfc3339};
use crate::home::AetherHome;
use crate::project_deletion::{identity, Identity};

/// Operation type tracked by a crash-recovery journal.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JournalOp {
    Spawn,
    Rollback,
    Dehydrate,
    Gc,
    EnvBuild,
    Rehydrate,
    DeliveryApply,
    DeleteWorkspace,
    AssetImport,
    AssetRemove,
}

/// Lifecycle phase of a journaled operation.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum JournalPhase {
    Started = 0,
    Prepared = 1,
    Committed = 2,
    Completed = 3,
    RolledBack = 4,
}

impl JournalPhase {
    /// Terminal phases that need no recovery on restart.
    pub fn is_terminal(self) -> bool {
        matches!(self, JournalPhase::Completed | JournalPhase::RolledBack)
    }

    /// Whether the operation has committed its durable state transitions.
    pub fn is_committed(self) -> bool {
        matches!(self, JournalPhase::Committed | JournalPhase::Completed)
    }
}

/// A durable journal record persisted at `journals/<op_id>.json`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct JournalEntry {
    pub op_id: String,
    pub op: JournalOp,
    pub phase: JournalPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_pin: Option<Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sidecars: Option<Vec<(PathBuf, Identity)>>,
    #[serde(default)]
    pub target_path: Option<PathBuf>,
    #[serde(default)]
    pub quarantine_path: Option<PathBuf>,
    #[serde(default)]
    pub temp_paths: Vec<PathBuf>,
    #[serde(default)]
    pub db_table: Option<String>,
    #[serde(default)]
    pub db_row_id: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_tree: Option<crate::TreeSeal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preserved: Option<PathBuf>,
    pub created_at: String,
    pub updated_at: String,
}

impl JournalEntry {
    pub fn pin_original(&mut self, path: &Path) -> Result<(), CasError> {
        self.original_pin = Some(
            identity(path)?
                .ok_or_else(|| CasError::Journal("Original workspace is missing".into()))?,
        );
        Ok(())
    }

    /// Missing and inaccessible are different. A later replacement must
    /// never satisfy the recovery condition for the original workspace.
    pub fn original_at(&self, path: &Path) -> Result<bool, CasError> {
        let Some(observed) = identity(path)? else {
            return Ok(false);
        };
        if self.original_pin.as_ref().is_some_and(|id| *id != observed)
            || !path
                .symlink_metadata()
                .map_err(|e| CasError::io(path, e))?
                .is_dir()
        {
            return Err(CasError::Journal(
                "Unexpected workspace identity. Review the retained paths.".into(),
            ));
        }
        Ok(true)
    }

    pub fn pin_sidecars(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<(), CasError> {
        let mut pins = Vec::new();
        for path in paths {
            if let Some(id) = identity(&path)? {
                pins.push((path, id));
            }
        }
        self.sidecars = Some(pins);
        Ok(())
    }

    pub fn cleanup_sidecars(&self, home: &AetherHome) -> Result<usize, CasError> {
        let Some(paths) = &self.sidecars else {
            return cleanup_legacy_sidecars(home, self);
        };
        let mut views = 0;
        for (path, expected) in paths {
            let Some(found) = identity(path)? else {
                continue;
            };
            let view = path.parent() == Some(home.views_dir().as_path());
            if (!view && path.parent() != Some(home.deliveries_dir().as_path()))
                || expected != &found
            {
                return Err(CasError::Journal(
                    "Retained sidecar changed identity. Inspect the original receipt.".into(),
                ));
            }
            remove_any(path)?;
            if view {
                views += 1;
            }
        }
        fsync_dir(&home.views_dir())?;
        fsync_dir(&home.deliveries_dir())?;
        Ok(views)
    }

    pub fn new(op: JournalOp, op_id: impl Into<String>) -> Self {
        let now = now_rfc3339();
        Self {
            op_id: op_id.into(),
            op,
            phase: JournalPhase::Started,
            original_pin: None,
            sidecars: None,
            target_path: None,
            quarantine_path: None,
            temp_paths: Vec::new(),
            db_table: None,
            db_row_id: None,
            detail: None,
            original_tree: None,
            preserved: None,
            created_at: now.clone(),
            updated_at: now,
        }
    }
}

/// Atomic file-backed store for journals (`journals/<op_id>.json`).
#[derive(Debug, Clone)]
pub struct JournalStore {
    dir: PathBuf,
}

impl JournalStore {
    pub fn new(dir: PathBuf) -> Result<Self, CasError> {
        fs::create_dir_all(&dir).map_err(|e| CasError::io(&dir, e))?;
        Ok(Self { dir })
    }

    pub fn for_home(home: &AetherHome) -> Result<Self, CasError> {
        Self::new(home.journals_dir())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path_for(&self, op_id: &str) -> PathBuf {
        self.dir.join(format!("{op_id}.json"))
    }

    fn pending_marker(&self, id: &str) -> PathBuf {
        self.dir.join(format!(
            ".workspace-{}.pending",
            crate::hash_bytes(id.as_bytes())
        ))
    }

    /// Markers share the lifecycle lease. Index older unfinished journal
    /// records once, without scanning the full log on each checkpoint.
    pub fn pending_workspace_op(&self, id: &str) -> Result<Option<JournalOp>, CasError> {
        let initialized = self.dir.join(".workspace-index-v6");
        if !initialized
            .try_exists()
            .map_err(|e| CasError::io(&initialized, e))?
        {
            for entry in self.list_for_gc()? {
                if matches!(entry.op, JournalOp::Rollback | JournalOp::DeleteWorkspace)
                    && !entry.phase.is_terminal()
                    && let Some(ws) = entry.db_row_id.as_deref()
                {
                    atomic_write_file(&self.pending_marker(ws), entry.op_id.as_bytes())?;
                }
            }
            atomic_write_file(&initialized, b"6\n")?;
        }
        let marker = self.pending_marker(id);
        let op = match fs::read_to_string(&marker) {
            Ok(op) => op,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(CasError::io(marker, e)),
        };
        if op.is_empty() || op.contains('/') || op.contains("..") {
            return Err(CasError::Journal(
                "Invalid workspace operation marker".into(),
            ));
        }
        let journal = self
            .read(&op)?
            .ok_or_else(|| CasError::Journal("Missing workspace operation record".into()))?;
        Ok((!journal.phase.is_terminal()).then_some(journal.op))
    }

    /// Persists the recovery decision before a directory can be swapped.
    pub fn write(&self, entry: &mut JournalEntry) -> Result<(), CasError> {
        if entry.op_id.is_empty()
            || entry.op_id.contains('/')
            || entry.op_id.contains('\\')
            || entry.op_id.contains("..")
        {
            return Err(CasError::InvalidInput(format!(
                "invalid journal op_id `{}`",
                entry.op_id
            )));
        }
        entry.updated_at = now_rfc3339();
        let bytes = serde_json::to_vec_pretty(entry)?;
        atomic_write_file(&self.path_for(&entry.op_id), &bytes)?;
        if matches!(entry.op, JournalOp::Rollback | JournalOp::DeleteWorkspace)
            && let Some(id) = entry.db_row_id.as_deref()
        {
            let marker = self.pending_marker(id);
            if !entry.phase.is_terminal() {
                atomic_write_file(&marker, entry.op_id.as_bytes())?;
            } else if fs::read_to_string(&marker).ok().as_deref() == Some(entry.op_id.as_str()) {
                fs::remove_file(&marker).map_err(|e| CasError::io(marker, e))?;
            }
        }
        fsync_dir(&self.dir)?;
        Ok(())
    }

    pub fn read(&self, op_id: &str) -> Result<Option<JournalEntry>, CasError> {
        let path = self.path_for(op_id);
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CasError::io(path, e)),
        }
    }

    /// Lists all parseable journal entries sorted by `op_id`.
    pub fn list(&self) -> Result<Vec<JournalEntry>, CasError> {
        self.read_entries(false)
    }

    pub(crate) fn list_for_gc(&self) -> Result<Vec<JournalEntry>, CasError> {
        self.read_entries(true)
    }

    fn read_entries(&self, strict: bool) -> Result<Vec<JournalEntry>, CasError> {
        let mut out = Vec::new();
        let entries = fs::read_dir(&self.dir).map_err(|e| CasError::io(&self.dir, e))?;
        for item in entries {
            let item = item.map_err(|e| CasError::io(&self.dir, e))?;
            let path = item.path();
            let is_json_file = path.extension().map(|s| s == "json").unwrap_or(false)
                && item.file_type().map(|t| t.is_file()).unwrap_or(false);
            if is_json_file {
                let bytes = fs::read(&path).map_err(|e| CasError::io(&path, e))?;
                if let Ok(entry) = serde_json::from_slice::<JournalEntry>(&bytes) {
                    out.push(entry);
                } else if strict {
                    return Err(CasError::Journal(format!(
                        "corrupt journal {}; inspect and repair before GC", path.display()
                    )));
                }
            }
        }
        out.sort_by(|a, b| a.op_id.cmp(&b.op_id));
        Ok(out)
    }

    /// Runs crash recovery over filesystem paths and `tmp/` entries without DB row cleanup.
    /// Use `CasStore::repair` when partial DB row cleanup is also required.
    pub fn repair(&self, home: &AetherHome) -> Result<RepairReport, CasError> {
        repair_with_db(home, None, self)
    }
}

/// Outcome summary of running crash recovery (`repair`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct RepairReport {
    pub scanned: usize,
    pub skipped_terminal: usize,
    #[serde(default)]
    pub restored_rollback_ids: Vec<String>,
    pub restored: usize,
    pub rolled_back: usize,
    pub completed: usize,
    pub orphaned_tmp_removed: usize,
    pub errors: Vec<String>,
    #[serde(default)]
    pub legacy_snapshots: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn remove_any(path: &Path) -> Result<(), CasError> {
    match fs::symlink_metadata(path) {
        Ok(_) => remove_tree_force(path).map_err(CasError::from),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(CasError::io(path, e)),
    }
}

fn restore_rename(from: &Path, to: &Path) -> Result<(), CasError> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|e| CasError::io(parent, e))?;
        fsync_dir(parent)?;
    }
    fs::rename(from, to).map_err(|e| CasError::io(to, e))?;
    if let Some(parent) = from.parent() {
        if parent.exists() {
            fsync_dir(parent)?;
        }
    }
    Ok(())
}

fn is_safe_single_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn cleanup_legacy_sidecars(home: &AetherHome, entry: &JournalEntry) -> Result<usize, CasError> {
    if let Some(raw) = &entry.detail {
        for id in serde_json::from_str::<Vec<String>>(raw)? {
            if !is_safe_single_component(&id) {
                return Err(CasError::Journal("Invalid delivery id in deletion".into()));
            }
            remove_any(&home.delivery_dir(&id))?;
        }
    }
    let mut views = 0;
    if let Some(id) = entry
        .db_row_id
        .as_deref()
        .filter(|id| is_safe_single_component(id))
    {
        let folder = home.views_dir();
        for item in fs::read_dir(&folder).map_err(|e| CasError::io(&folder, e))? {
            let item = item.map_err(|e| CasError::io(&folder, e))?;
            if item
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("{id}-"))
            {
                remove_any(&item.path())?;
                views += 1;
            }
        }
    }
    Ok(views)
}

/// Retain edits made through a file handle that outlived a directory swap.
pub fn finish_saved_tree(
    saved: &Path,
    original: Option<&crate::TreeSeal>,
) -> Result<Option<PathBuf>, CasError> {
    let displaced = saved.with_extension("uncommitted");
    if saved
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(displaced.symlink_metadata().is_ok().then_some(displaced));
    }
    if original.is_some_and(|seal| !seal.matches(saved).unwrap_or(false)) {
        if displaced.symlink_metadata().is_ok() {
            return Err(CasError::Journal(
                "Recovery conflict already preserved".into(),
            ));
        }
        restore_rename(saved, &displaced)?;
        Ok(Some(displaced))
    } else {
        remove_any(saved)?;
        Ok(None)
    }
}

fn preserve_replacement(root: &Path, saved: &Path, report: &mut RepairReport) -> Result<(), CasError> {
    if identity(root)?.is_some() {
        let displaced = saved.with_extension("uncommitted");
        if identity(&displaced)?.is_some() {
            return Err(CasError::Journal(format!("refusing to replace {}", displaced.display())));
        }
        restore_rename(root, &displaced)?;
        report.warnings.push(format!("saved interrupted replacement at {}", displaced.display()));
    }
    restore_rename(saved, root)
}

/// Executes crash recovery over all unfinished journals and cleans unreferenced `tmp/` entries.
pub(crate) fn repair_with_db(
    home: &AetherHome,
    db: Option<&MetaDb>,
    store: &JournalStore,
) -> Result<RepairReport, CasError> {
    let _guard = home.maintenance_guard(true)?;
    let mut report = RepairReport::default();
    if let Some(db) = db {
        db.repair_project_deletions(home, &mut report)?;
    }
    let entries = store.list()?;

    // Surface unreadable/corrupt `.json` journal files explicitly in `report.errors`.
    if let Ok(rd) = fs::read_dir(store.dir()) {
        for item in rd.flatten() {
            let path = item.path();
            if path.extension().map(|s| s == "json").unwrap_or(false) && path.is_file() {
                let parse_ok = fs::read(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<JournalEntry>(&b).ok())
                    .is_some();
                if !parse_ok {
                    report.errors.push(format!(
                        "unreadable or corrupt journal file {} (cannot safely replay; manual inspection required)",
                        path.display()
                    ));
                }
            }
        }
    }
    let mut still_active_refs: HashSet<PathBuf> = HashSet::new();

    let normalize = |p: &Path| -> PathBuf {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            home.root().join(p)
        }
    };

    for mut entry in entries {
        report.scanned += 1;
        if entry.phase.is_terminal() {
            report.skipped_terminal += 1;
            continue;
        }

        let result: Result<&'static str, CasError> = (|| match entry.op {
            JournalOp::Rollback if entry.db_table.as_deref() == Some("workspaces") => {
                let missing = || CasError::Journal(format!("incomplete rollback record {}", entry.op_id));
                let id = entry.db_row_id.as_deref().ok_or_else(missing)?;
                let root = entry.target_path.as_deref().ok_or_else(missing)?;
                let saved = entry.quarantine_path.as_deref().ok_or_else(missing)?;
                let db = db.ok_or_else(missing)?;
                if db.get_workspace(id)?.is_none() {
                    return Err(missing());
                }
                let committed = entry.phase == JournalPhase::Committed
                    || db.rollback_committed(id, &entry.op_id)?;
                if committed {
                    if !root.join("work").is_dir() {
                        return Err(missing());
                    }
                    if let Some(path) = finish_saved_tree(saved, entry.original_tree.as_ref())? {
                        report.warnings.push(format!(
                            "Retained changed pre-rollback files at {}",
                            path.display()
                        ));
                        entry.preserved = Some(path);
                    }
                    report.restored_rollback_ids.push(id.to_owned());
                    entry.phase = JournalPhase::Completed;
                } else {
                    if entry.original_at(saved)? {
                        preserve_replacement(root, saved, &mut report)?;
                    }
                    if !entry.original_at(root)? {
                        return Err(missing());
                    }
                    let conflict = saved.with_extension("uncommitted");
                    if identity(&conflict)?.is_some() {
                        entry.preserved = Some(conflict);
                    }
                    entry.phase = JournalPhase::RolledBack;
                }
                for temp in &entry.temp_paths {
                    remove_any(temp)?;
                }
                fsync_dir(&home.workspaces_dir())?;
                store.write(&mut entry)?;
                Ok(if committed { "completed" } else { "restored" })
            }
            JournalOp::Rollback => {
                let q_exists = entry
                    .quarantine_path
                    .as_ref()
                    .map(|p| p.exists())
                    .unwrap_or(false);
                let t_exists = entry
                    .target_path
                    .as_ref()
                    .map(|p| p.exists())
                    .unwrap_or(false);

                if q_exists && !t_exists {
                    let q = entry.quarantine_path.as_ref().unwrap();
                    let t = entry.target_path.as_ref().ok_or_else(|| {
                        CasError::Journal(format!(
                            "journal {} has quarantine_path but no target_path",
                            entry.op_id
                        ))
                    })?;
                    restore_rename(q, t)?;
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    entry.phase = JournalPhase::RolledBack;
                    store.write(&mut entry)?;
                    Ok("restored")
                } else if t_exists && q_exists && entry.phase == JournalPhase::Committed {
                    let q = entry.quarantine_path.as_ref().unwrap();
                    remove_any(q)?;
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    if home.quarantine_dir().exists() {
                        fsync_dir(&home.quarantine_dir())?;
                    }
                    entry.phase = JournalPhase::Completed;
                    store.write(&mut entry)?;
                    Ok("completed")
                } else if t_exists && !q_exists {
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    entry.phase = JournalPhase::RolledBack;
                    store.write(&mut entry)?;
                    Ok("rolled_back")
                } else {
                    Ok("none")
                }
            }
            JournalOp::EnvBuild if entry.detail.as_deref() == Some("sealed-env") => {
                let db = db.ok_or_else(|| CasError::Journal("env recovery needs metadata".into()))?;
                let id = entry.db_row_id.as_deref()
                    .ok_or_else(|| CasError::Journal("env recovery missing id".into()))?;
                let sealed = db.env_signature(id, "")?.is_some();
                for temp in &entry.temp_paths { remove_any(temp)?; }
                if sealed {
                    if !home.env_base_tree(id).is_dir() {
                        return Err(CasError::Journal(format!("missing committed env {id}")));
                    }
                    entry.phase = JournalPhase::Completed;
                } else {
                    if db.get_env_base(id)?.is_none()
                        && entry.phase == JournalPhase::Prepared
                        && entry.target_path.as_ref() == Some(&home.env_base_dir(id)) {
                        remove_any(&home.env_base_dir(id))?;
                    }
                    entry.phase = JournalPhase::RolledBack;
                }
                store.write(&mut entry)?;
                Ok(if sealed { "completed" } else { "rolled_back" })
            }
            JournalOp::Spawn | JournalOp::EnvBuild => {
                if entry.phase < JournalPhase::Committed {
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    if let Some(target) = &entry.target_path {
                        remove_any(target)?;
                    }
                    if let (Some(table), Some(row_id), Some(db)) =
                        (entry.db_table.as_deref(), entry.db_row_id.as_deref(), db)
                    {
                        db.delete_partial_row(table, row_id)?;
                    }
                    entry.phase = JournalPhase::RolledBack;
                    store.write(&mut entry)?;
                    Ok("rolled_back")
                } else {
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    entry.phase = JournalPhase::Completed;
                    store.write(&mut entry)?;
                    Ok("completed")
                }
            }
            JournalOp::Dehydrate if entry.db_table.as_deref() == Some("workspaces") => {
                let missing = || CasError::Journal(format!("incomplete dehydrate record {}", entry.op_id));
                let id = entry.db_row_id.as_deref().ok_or_else(missing)?;
                let root = entry.target_path.as_deref().ok_or_else(missing)?;
                let saved = entry.quarantine_path.as_deref().ok_or_else(missing)?;
                let ws = db.ok_or_else(missing)?.get_workspace(id)?.ok_or_else(missing)?;
                if ws.state == "dehydrated" && ws.head_snapshot_id == entry.detail {
                    remove_any(saved)?;
                    entry.phase = JournalPhase::Completed;
                    store.write(&mut entry)?;
                    Ok("completed")
                } else {
                    for name in ["work", "outputs", "tmp"] {
                        let source = saved.join(name);
                        let target = root.join(name);
                        if !source.exists() { continue; }
                        if name == "tmp" && target.is_dir() {
                            fs::remove_dir(&target).map_err(|e| CasError::io(&target, e))?;
                        }
                        if target.symlink_metadata().is_ok() {
                            return Err(CasError::Journal(format!("refusing to replace {}", target.display())));
                        }
                        restore_rename(&source, &target)?;
                    }
                    if saved.exists() {
                        fs::remove_dir(saved).map_err(|e| CasError::io(saved, e))?;
                    }
                    entry.phase = JournalPhase::RolledBack;
                    store.write(&mut entry)?;
                    Ok("restored")
                }
            }
            JournalOp::Rehydrate => {
                let missing = || CasError::Journal(format!("incomplete rehydrate record {}", entry.op_id));
                let root = entry.target_path.as_deref().ok_or_else(missing)?;
                let q = entry.quarantine_path.as_deref().ok_or_else(missing)?;
                let db_state = match (db, entry.db_row_id.as_deref()) {
                    (Some(db), Some(ws_id)) => db.get_workspace(ws_id)?.map(|w| w.state),
                    _ => None,
                };
                if entry.db_row_id.is_some() && db_state.is_none() {
                    return Err(missing());
                }
                if entry.phase == JournalPhase::Committed
                    || (db_state.as_deref() == Some("active") && root.join("work").is_dir())
                {
                    remove_any(q)?;
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    if home.quarantine_dir().exists() {
                        fsync_dir(&home.quarantine_dir())?;
                    }
                    entry.phase = JournalPhase::Completed;
                    store.write(&mut entry)?;
                    Ok("completed")
                } else if q.exists() {
                    preserve_replacement(root, q, &mut report)?;
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    entry.phase = JournalPhase::RolledBack;
                    store.write(&mut entry)?;
                    Ok("restored")
                } else {
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    entry.phase = JournalPhase::RolledBack;
                    store.write(&mut entry)?;
                    Ok("rolled_back")
                }
            }
            JournalOp::Gc | JournalOp::Dehydrate => {
                if entry.phase == JournalPhase::Committed {
                    if let Some(q) = &entry.quarantine_path {
                        if q.exists() {
                            remove_any(q)?;
                            if let Some(parent) = q.parent() {
                                if parent.exists() {
                                    fsync_dir(parent)?;
                                }
                            }
                        }
                    }
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    entry.phase = JournalPhase::Completed;
                    store.write(&mut entry)?;
                    Ok("completed")
                } else {
                    let q_exists = entry
                        .quarantine_path
                        .as_ref()
                        .map(|p| p.exists())
                        .unwrap_or(false);
                    let t_exists = entry
                        .target_path
                        .as_ref()
                        .map(|p| p.exists())
                        .unwrap_or(false);
                    if q_exists && !t_exists {
                        let q = entry.quarantine_path.as_ref().unwrap();
                        let t = entry.target_path.as_ref().unwrap();
                        restore_rename(q, t)?;
                    }
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    entry.phase = JournalPhase::RolledBack;
                    store.write(&mut entry)?;
                    if q_exists && !t_exists {
                        Ok("restored")
                    } else {
                        Ok("rolled_back")
                    }
                }
            }
            JournalOp::AssetImport | JournalOp::AssetRemove => {
                let invalid = || CasError::Journal(format!("invalid asset operation {}",entry.op_id));
                let db = db.ok_or_else(invalid)?;
                let id = entry.db_row_id.as_deref().ok_or_else(invalid)?;
                let target = entry.target_path.as_ref().ok_or_else(invalid)?;
                let parent = target.parent().ok_or_else(invalid)?;
                if !is_safe_single_component(id) || !id.starts_with("asset-")
                    || target != &parent.join(id) || parent.parent()!=Some(&home.assets_dir())
                    || !parent.file_name().and_then(|n| n.to_str()).is_some_and(is_safe_single_component)
                    || parent.canonicalize().ok().as_ref()!=Some(&parent.to_path_buf()) {
                    return Err(invalid());
                }
                let exists = db.get_asset(id)?.is_some();
                let imported = entry.op == JournalOp::AssetImport;
                if imported {
                    if !exists {remove_any(target)?;}
                } else {
                    let q=entry.quarantine_path.as_ref().ok_or_else(invalid)?;
                    if q != &parent.join(format!(".removing-{id}")) {return Err(invalid());}
                    if exists && q.exists(){
                        if target.symlink_metadata().is_ok(){return Err(invalid());}
                        restore_rename(q,target)?;
                    } else if !exists {remove_any(q)?;}
                }
                if exists && !target.join("data").exists(){return Err(invalid());}
                let done=imported==exists;
                entry.phase=if done {JournalPhase::Completed} else {JournalPhase::RolledBack};
                store.write(&mut entry)?;
                Ok(if done {"completed"} else {"rolled_back"})
            }
            JournalOp::DeliveryApply => {
                let db = db.ok_or_else(|| CasError::Journal("delivery recovery requires metadata".into()))?;
                let plan_id = entry.db_row_id.as_deref()
                    .ok_or_else(|| CasError::Journal("delivery journal has no plan id".into()))?;
                let applied = db.get_apply_plan(plan_id)?.is_some_and(|p| p.status == "applied");
                let finish = entry.phase.is_committed() || applied;
                if finish {
                    db.finish_delivery_plan(plan_id)?;
                } else {
                    report.warnings.extend(compensate_delivery(db, &entry)?);
                }
                for temp in &entry.temp_paths {
                    remove_any(temp)?;
                }
                entry.phase = if finish { JournalPhase::Completed } else { JournalPhase::RolledBack };
                store.write(&mut entry)?;
                Ok(if finish { "completed" } else { "rolled_back" })
            }
            JournalOp::DeleteWorkspace => {
                let committed = match (db, entry.db_row_id.as_deref()) {
                    (Some(db), Some(id)) => db.deletion_committed(id, &entry.op_id)?,
                    _ => false,
                };
                if entry.phase < JournalPhase::Committed && !committed {
                    if let (Some(db), Some(id)) = (db, entry.db_row_id.as_deref())
                        && db.get_workspace(id)?.is_none()
                    {
                        return Err(CasError::Journal("Missing workspace without a matching deletion decision. Inspect the quarantine.".into()));
                    }
                    // Older journals could miss the rename destination. Never discard an
                    // ambiguous quarantine or silently close a missing workspace.
                    if entry.quarantine_path.is_none()
                        && entry.target_path.as_ref().is_some_and(|p| !p.exists())
                        && let Some(id) = entry.db_row_id.as_deref()
                    {
                        let prefix = format!("del-ws-{id}-");
                        let matches: Vec<_> = fs::read_dir(home.quarantine_dir())
                            .map_err(|e| CasError::io(home.quarantine_dir(), e))?
                            .flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                            .map(|e| e.path()).collect();
                        if matches.len() != 1 {
                            return Err(CasError::Journal(format!("ambiguous deletion for {id}, inspect quarantine")));
                        }
                        entry.quarantine_path = matches.into_iter().next();
                        store.write(&mut entry)?;
                    }
                    let q_exists = entry
                        .quarantine_path
                        .as_deref()
                        .map(|p| entry.original_at(p))
                        .transpose()?
                        .unwrap_or(false);
                    let target = entry
                        .target_path
                        .as_deref()
                        .ok_or_else(|| CasError::Journal("Missing workspace path".into()))?;
                    let t_exists = identity(target)?.is_some();
                    if !q_exists && !entry.original_at(target)? {
                        return Err(CasError::Journal(
                            "Neither original nor quarantined workspace could be verified".into(),
                        ));
                    }
                    if q_exists && !t_exists {
                        let q = entry.quarantine_path.as_ref().unwrap();
                        let t = entry.target_path.as_ref().ok_or_else(|| {
                            CasError::Journal(format!(
                                "journal {} has quarantine_path but no target_path",
                                entry.op_id
                            ))
                        })?;
                        restore_rename(q, t)?;
                        for temp in &entry.temp_paths {
                            remove_any(temp)?;
                        }
                        entry.phase = JournalPhase::RolledBack;
                        store.write(&mut entry)?;
                        Ok("restored")
                    } else {
                        if q_exists {
                            return Err(CasError::Journal("both workspace and quarantine exist, inspect both before repair".into()));
                        }
                        for temp in &entry.temp_paths {
                            remove_any(temp)?;
                        }
                        entry.phase = JournalPhase::RolledBack;
                        store.write(&mut entry)?;
                        Ok("rolled_back")
                    }
                } else {
                    if let (Some(db), Some(ws_id)) = (db, entry.db_row_id.as_deref())
                        && entry.original_tree.is_some()
                        && db.get_workspace(ws_id)?.is_some()
                    {
                        return Err(CasError::Journal(
                            "A later workspace has this ID. Check the original deletion receipt."
                                .into(),
                        ));
                    }
                    if let Some(q) = &entry.quarantine_path
                        && let Some(conflict) = finish_saved_tree(q, entry.original_tree.as_ref())?
                    {
                        report.warnings.push(format!(
                            "Retained changed workspace at {}",
                            conflict.display()
                        ));
                        entry.preserved = Some(conflict);
                    }
                    for temp in &entry.temp_paths {
                        remove_any(temp)?;
                    }
                    if let (Some(db), Some(ws_id)) = (db, entry.db_row_id.as_deref())
                        && entry.original_tree.is_none()
                    {
                        db.delete_workspace(ws_id)?;
                    }
                    entry.cleanup_sidecars(home)?;
                    if let Some(db) = db {
                        // Persist the fact before retiring the transaction marker.
                        entry.phase = JournalPhase::Committed;
                        store.write(&mut entry)?;
                        db.finish_deletion(&entry.op_id)?;
                    }
                    if home.quarantine_dir().exists() {
                        fsync_dir(&home.quarantine_dir())?;
                    }
                    entry.phase = JournalPhase::Completed;
                    store.write(&mut entry)?;
                    Ok("completed")
                }
            }
        })();

        match result {
            Ok("restored") => report.restored += 1,
            Ok("rolled_back") => report.rolled_back += 1,
            Ok("completed") => report.completed += 1,
            Ok(_) => {}
            Err(err) => {
                report.errors.push(format!("journal {}: {err}", entry.op_id));
            }
        }
    }

    for entry in store.list()? {
        if !entry.phase.is_terminal() {
            for t in &entry.temp_paths {
                still_active_refs.insert(normalize(t));
            }
            if let Some(t) = &entry.target_path {
                still_active_refs.insert(normalize(t));
            }
        }
    }

    // A damaged or incomplete record may be the only reference to staged data.
    if !report.errors.is_empty() {
        return Ok(report);
    }
    let tmp_dir = home.tmp_dir();
    if tmp_dir.is_dir() {
        let read = fs::read_dir(&tmp_dir).map_err(|e| CasError::io(&tmp_dir, e))?;
        for item in read {
            let item = item.map_err(|e| CasError::io(&tmp_dir, e))?;
            let path = item.path();
            if still_active_refs.contains(&path) {
                continue;
            }
            remove_any(&path)?;
            report.orphaned_tmp_removed += 1;
        }
        fsync_dir(&tmp_dir)?;
    }

    Ok(report)
}

/// File identity is recorded on the staging inode before link(2). Thus a crash
/// between publishing the name and recording progress is recoverable too.
#[derive(Debug, Serialize, Deserialize)]
pub struct DeliveryFileIdentity {
    rel: String,
    dev: u64,
    ino: u64,
    born_ns: u128,
    hash: String,
}

impl DeliveryFileIdentity {
    pub fn capture(path: &Path, rel: &str, hash: &str) -> Result<Self, CasError> {
        use std::os::unix::fs::MetadataExt;
        let m = fs::symlink_metadata(path).map_err(|e| CasError::io(path, e))?;
        let born_ns = m.created().map_err(|e| CasError::io(path, e))?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| CasError::InvalidInput("invalid file creation time".into()))?
            .as_nanos();
        Ok(Self { rel: rel.into(), dev: m.dev(), ino: m.ino(), born_ns, hash: hash.into() })
    }

    fn remove_if_owned(&self, root: &Path) -> Result<bool, CasError> {
        use std::path::Component;
        if !root.is_absolute() || root.canonicalize().ok().as_deref() != Some(root)
            || self.rel.is_empty()
            || Path::new(&self.rel).components().any(|c| !matches!(c, Component::Normal(_))) {
            return Ok(false);
        }
        let target = root.join(&self.rel);
        let metadata = match target.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(CasError::io(&target, e)),
        };
        if !metadata.is_file() || target.canonicalize().ok().as_ref() != Some(&target) {
            return Ok(false);
        }
        let same = || -> Result<bool, CasError> {
            let current = Self::capture(&target, &self.rel, &self.hash)?;
            Ok((self.dev, self.ino, self.born_ns) == (current.dev, current.ino, current.born_ns))
        };
        if !same()? || crate::hash_file(&target)? != self.hash || !same()? {
            return Ok(false);
        }
        fs::remove_file(&target).map_err(|e| CasError::io(&target, e))?;
        fsync_dir(target.parent().unwrap())?;
        Ok(true)
    }
}

#[derive(Debug, Deserialize)]
struct RepoCompensationRecord {
    origin_path: String,
    target_ref: String,
    new_oid: String,
    #[serde(default)]
    updated: bool,
    #[serde(default)]
    intent: bool,
}

fn recovery_git(repo: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.current_dir(repo)
        .args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"])
        .env("GIT_TERMINAL_PROMPT", "0");
    for key in ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"] {
        cmd.env_remove(key);
    }
    cmd
}

fn compensate_repo(rec: RepoCompensationRecord, plan_id: &str) -> Result<bool, CasError> {
    if !rec.updated && !rec.intent { return Ok(true); }
    let repo = Path::new(&rec.origin_path);
    if !repo.is_absolute() || !rec.target_ref.starts_with("refs/heads/") || rec.new_oid.is_empty() {
        return Err(CasError::Journal("invalid target in compensation record".into()));
    }
    let run = |args: &[&str]| recovery_git(repo).args(args).output().map_err(|e| CasError::io(repo, e));
    let head = run(&["rev-parse", "--verify", "--quiet", &rec.target_ref])?;
    if head.status.code() == Some(1) { return Ok(true); }
    if !head.status.success() {
        return Err(CasError::Journal(format!("cannot verify repository {}", repo.display())));
    }
    if String::from_utf8_lossy(&head.stdout).trim() != rec.new_oid { return Ok(false); }
    if rec.intent {
        let log = run(&["reflog", "show", "-1", "--format=%gs", &rec.target_ref])?;
        if !log.status.success() || String::from_utf8_lossy(&log.stdout).trim() != format!("AetherFS {plan_id}") {
            return Ok(false);
        }
    }
    let output = run(&["update-ref", "--no-deref", "-d", &rec.target_ref, &rec.new_oid])?;
    if !output.status.success() {
        return Err(CasError::Journal(format!("conditional removal failed for {}", rec.target_ref)));
    }
    Ok(true)
}

/// Both the immediate failure path and repair use the same ownership checks.
pub fn compensate_delivery(db: &MetaDb, entry: &JournalEntry) -> Result<Vec<String>, CasError> {
    let mut warnings = Vec::new();
    let pid = entry.db_row_id.as_deref().ok_or_else(|| CasError::Journal("missing plan id".into()))?;
    let detail: serde_json::Value = serde_json::from_str(entry.detail.as_deref().unwrap_or(""))?;
    if entry.phase.is_committed() || detail["plan_id"].as_str() != Some(pid)
        || db.get_apply_plan(pid)?.is_none_or(|p| p.status == "applied") {
        return Err(CasError::Journal(format!("unsafe compensation request for {pid}")));
    }
    match detail["mode"].as_str() {
        Some("git") => {
            let records: Vec<RepoCompensationRecord> = serde_json::from_value(detail["repos"].clone())?;
            for record in records.into_iter().rev() {
                let name = format!("{} {}", record.origin_path, record.target_ref);
                if !compensate_repo(record, pid)? {
                    warnings.push(format!("Preserved externally changed or unverified branch {name}"));
                }
            }
        }
        Some("directory") => {
            let raw = detail["target_dir"].as_str().ok_or_else(|| CasError::Journal("missing target".into()))?;
            let root = Path::new(raw);
            let files = detail["created_files"].as_array()
                .ok_or_else(|| CasError::Journal("invalid file manifest".into()))?;
            for item in files.iter().rev() {
                if item.is_string() {
                    warnings.push(format!("Preserved legacy file without identity proof: {item}"));
                    continue;
                }
                let file: DeliveryFileIdentity = serde_json::from_value(item.clone())?;
                if !file.remove_if_owned(root)? {
                    warnings.push(format!("Preserved changed or unverified file {}", file.rel));
                }
            }
        }
        _ => return Err(CasError::Journal("unknown compensation mode".into())),
    }
    db.update_apply_plan_status(pid, "compensated")?;
    Ok(warnings)
}
