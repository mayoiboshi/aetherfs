//! Explicit, reviewed cleanup of AFS-created temporary directories. The caller
//! supplies workspace IDs only. Never recreate scratch or change its binding.
use crate::{TreeUsageSummary, WorkspaceError, WorkspaceManager};
use aetherfs_apfs::{FileIdentity, fsync_dir, move_child_exclusive, private_size};
use aetherfs_cas::WorkspaceRecord;
use serde::Serialize;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

#[derive(Debug, Serialize)]
pub struct ScratchUsage {
    pub ws_id: String,
    pub name: String,
    pub project_id: Option<String>,
    pub status: &'static str,
    pub usage: Option<TreeUsageSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recovery: Vec<PathBuf>,
}

#[derive(Debug, Serialize)]
pub struct ScratchPreview {
    pub reviews: Vec<crate::StorageReview>,
    pub items: Vec<ScratchUsage>,
    pub confirmation: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ScratchCleanup {
    pub cleaned: Vec<String>,
    pub removed_logical_bytes: u64,
    /// If the filesystem refused final disposal, preserve the remaining
    /// files in a GC-protected directory and do not report success for it.
    pub retained: Vec<(String, PathBuf)>,
}

#[derive(Default)]
struct Inventory {
    usage: TreeUsageSummary,
    children: Vec<OsString>,
    contents: blake3::Hasher,
    changes: blake3::Hasher,
    protected: Option<&'static str>,
}

struct Selection {
    row: ScratchUsage,
    root: PathBuf,
    key: String,
    inventory: Inventory,
}

fn refuse(code: &'static str, message: &str, recovery: &str) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code,
        message: message.into(),
        recovery: recovery.into(),
        next_command: None,
    }
}

fn changed() -> WorkspaceError {
    refuse(
        "SCRATCH_REVIEW_CHANGED",
        "Scratch contents, ownership or availability changed.",
        "Close active writers, refresh usage and review the selection again.",
    )
}

fn identity(path: &Path) -> Result<String, WorkspaceError> {
    let m = path.symlink_metadata()?;
    if !m.is_dir() || path.canonicalize()? != path {
        return Err(changed());
    }
    Ok(FileIdentity::read(path, &m)?.key())
}

fn open_directory(path: &Path, key: &str) -> Result<File, WorkspaceError> {
    let file = File::open(path)?;
    let m = file.metadata()?;
    if !m.is_dir() || FileIdentity::read(path, &m)?.key() != key {
        return Err(changed());
    }
    Ok(file)
}

// The review seals names, object identities and timestamps without reading
// file bodies. Only the top-level ctimes change when staging the children.
fn inventory(root: &Path, measure: bool) -> Result<Inventory, WorkspaceError> {
    let mut out = Inventory::default();
    let parent = root.symlink_metadata()?;
    if !parent.is_dir() {
        return Err(changed());
    }
    let mut iter = WalkDir::new(root)
        .follow_links(false)
        .follow_root_links(false)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter();
    while let Some(item) = iter.next() {
        let entry = item.map_err(std::io::Error::other)?;
        let path = entry.path();
        let m = path.symlink_metadata()?;
        if m.dev() != parent.dev() {
            return Err(changed());
        }
        if entry.depth() == 1 {
            out.children.push(entry.file_name().to_owned());
        }
        if entry.file_name() == ".afs-keep" {
            out.protected = Some("keep_marker");
        }
        if entry.file_name().eq_ignore_ascii_case(".git")
            || (entry.file_name() == "HEAD"
                && path.parent().is_some_and(|dir| {
                    ["objects", "refs"]
                        .iter()
                        .all(|p| dir.join(p).symlink_metadata().is_ok_and(|m| m.is_dir()))
                }))
        {
            out.protected = Some("repository");
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|_| changed())?
            .as_os_str()
            .as_bytes();
        out.contents.update(rel).update(&[0]);
        for n in [
            m.dev(),
            m.ino(),
            m.mode() as u64,
            m.len(),
            m.mtime() as u64,
            m.mtime_nsec() as u64,
        ] {
            out.contents.update(&n.to_le_bytes());
        }
        let stamp = if entry.depth() == 1 {
            &mut out.changes
        } else {
            &mut out.contents
        };
        stamp
            .update(&m.ctime().to_le_bytes())
            .update(&m.ctime_nsec().to_le_bytes());
        let usage = &mut out.usage;
        usage.allocated_bytes = usage
            .allocated_bytes
            .saturating_add(m.blocks().saturating_mul(512));
        if m.is_dir() {
            usage.dir_count += 1;
            if m.mode() & 0o300 != 0o300 {
                out.protected.get_or_insert("read_only");
            }
        } else if m.is_symlink() {
            usage.symlink_count += 1;
            out.contents
                .update(fs::read_link(path)?.as_os_str().as_bytes())
                .update(&[0]);
        } else if m.is_file() {
            usage.file_count += 1;
            usage.logical_bytes = usage.logical_bytes.saturating_add(m.len());
            if measure && let Some(sum) = usage.private_bytes {
                usage.private_bytes = if m.nlink() > 1 {
                    None
                } else {
                    private_size(path)
                        .ok()
                        .flatten()
                        .map(|n| sum.saturating_add(n))
                };
            }
        } else {
            out.protected.get_or_insert("special");
        }
    }
    out.usage.saved_bytes = None;
    for stamp in [
        parent.mtime(),
        parent.mtime_nsec(),
        parent.ctime(),
        parent.ctime_nsec(),
    ] {
        out.changes.update(&stamp.to_le_bytes());
    }
    Ok(out)
}

/// One invocation per selection, restricted to the verified roots. This
/// catches editors, compilers and working directories outside AFS sessions.
fn open_roots(roots: &[&Path]) -> Result<BTreeSet<usize>, WorkspaceError> {
    let mut open = BTreeSet::new();
    if roots.is_empty() {
        return Ok(open);
    }
    let mut cmd = Command::new("/usr/sbin/lsof");
    cmd.args(["-nP", "-F0n"]);
    for root in roots {
        cmd.arg("+D").arg(root);
    }
    let result = cmd.output()?;
    if !matches!(result.status.code(), Some(0 | 1)) || !result.stderr.is_empty() {
        return Err(refuse(
            "SCRATCH_BUSY_UNKNOWN",
            "Cannot check for open scratch files.",
            "Close tools using scratch and retry the review.",
        ));
    }
    for field in result.stdout.split(|b| *b == 0) {
        if let Some(name) = field.strip_prefix(b"n") {
            let path = Path::new(OsStr::from_bytes(name));
            let Some(index) = roots.iter().position(|p| path.starts_with(p)) else {
                return Err(changed());
            };
            open.insert(index);
        }
    }
    if !result.stdout.is_empty() && open.is_empty() {
        return Err(changed());
    }
    Ok(open)
}

impl WorkspaceManager {
    fn inspect_scratch(&self, ws: &WorkspaceRecord, locked: bool) -> Selection {
        let mut item = Selection {
            row: ScratchUsage {
                ws_id: ws.ws_id.clone(),
                name: ws.name.clone(),
                project_id: ws.project_id.clone(),
                status: "unavailable",
                usage: None,
                recovery: vec![],
            },
            root: PathBuf::new(),
            key: String::new(),
            inventory: Inventory::default(),
        };
        let inspect = || -> Result<(&'static str, PathBuf, String, Inventory), WorkspaceError> {
            let id = &ws.ws_id;
            let work = self.workspace_paths(id)?.work;
            let root = work.join("scratch");
            let _lease = if !locked {
                Some(self.workspace_guard(id, true)?)
            } else {
                None
            };
            if !work.symlink_metadata()?.is_dir()
                || work.canonicalize()? != work
                || work.metadata()?.dev() != self.home().root().metadata()?.dev()
            {
                return Err(changed());
            }
            let key = identity(&root)?;
            if root.metadata()?.dev() != work.metadata()?.dev() {
                return Err(changed());
            }
            let state = match self.managed_scratch(id, &work) {
                Ok(true) => "ready",
                Err(e) if e.error_code() == "SCRATCH_DEVICE_CHANGED" => "identity_review",
                Ok(false) => "unmanaged",
                Err(e) => return Err(e),
            };
            let data = inventory(&root, true)?;
            if identity(&root)? != key {
                return Err(changed());
            }
            let bound = self
                .store
                .db()
                .list_workspace_repos(id)?
                .iter()
                .any(|r| Path::new(&r.rel_path.to_lowercase()).starts_with("scratch"));
            let status = if state != "ready" {
                state
            } else if bound {
                "repository"
            } else if let Some(reason) = data.protected {
                reason
            } else if data.children.is_empty() {
                "empty"
            } else if root.metadata()?.mode() & 0o300 != 0o300 {
                "read_only"
            } else {
                "ready"
            };
            Ok((status, root, key, data))
        };
        if ws.state != "active" {
            item.row.status = "archived";
            item.row.usage = Some(TreeUsageSummary::default());
        } else {
            match inspect() {
                Ok((status, root, key, data)) => {
                    item.row.status = status;
                    item.row.usage = Some(data.usage.clone());
                    item.root = root;
                    item.key = key;
                    item.inventory = data;
                }
                Err(e) if e.error_code() == "WORKSPACE_BUSY" => item.row.status = "busy",
                Err(WorkspaceError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                    item.row.status = "missing"
                }
                Err(_) => {}
            }
        }
        item
    }

    fn scratch_selection(&self, rows: &[WorkspaceRecord], locked: bool) -> Vec<Selection> {
        let mut items: Vec<_> = rows
            .iter()
            .map(|w| self.inspect_scratch(w, locked))
            .collect();
        // Keep interrupted and conflicting batches visible across restarts.
        // A later cleanup must never silently absorb their retained data.
        let quarantine = self.home().quarantine_dir();
        if quarantine.canonicalize().ok().as_ref() != Some(&quarantine) {
            for item in &mut items {
                item.row.status = "unavailable";
            }
            return items;
        }
        let pending =
            fs::read_dir(&quarantine).and_then(|dir| dir.collect::<std::io::Result<Vec<_>>>());
        let Ok(pending) = pending else {
            for item in &mut items {
                item.row.status = "unavailable";
            }
            return items;
        };
        for file in pending {
            let name = file.file_name();
            let Some(name) = name
                .to_str()
                .and_then(|s| s.strip_prefix("scratch-"))
                .and_then(|s| s.strip_suffix(".uncommitted"))
            else {
                continue;
            };
            if let Some((id, _)) = name.rsplit_once('-')
                && let Some(item) = items.iter_mut().find(|s| s.row.ws_id == id)
            {
                item.row.status = "recovery";
                item.row.recovery.push(file.path());
            }
        }
        let ready: Vec<_> = items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.row.status == "ready")
            .map(|(n, _)| n)
            .collect();
        let roots: Vec<_> = ready.iter().map(|i| items[*i].root.as_path()).collect();
        match open_roots(&roots) {
            Ok(open) => {
                for n in open {
                    items[ready[n]].row.status = "busy";
                }
            }
            Err(_) => {
                for n in ready {
                    items[n].row.status = "busy_unknown";
                }
            }
        }
        items
    }

    pub fn scratch_usage(&self, only: Option<&str>) -> Result<Vec<ScratchUsage>, WorkspaceError> {
        let records = match only {
            Some(id) => vec![self.get_workspace(id)?],
            None => self.list_active_workspaces()?,
        };
        Ok(self
            .scratch_selection(&records, false)
            .into_iter()
            .map(|s| s.row)
            .collect())
    }

    fn selected_records(&self, ids: &[String]) -> Result<Vec<WorkspaceRecord>, WorkspaceError> {
        let keys: BTreeSet<_> = ids.iter().collect();
        if keys.is_empty() || keys.len() != ids.len() {
            return Err(WorkspaceError::UsageError(
                "Select one or more distinct workspaces.".into(),
            ));
        }
        keys.into_iter().map(|id| self.get_workspace(id)).collect()
    }

    fn scratch_dependencies(
        &self,
        items: &[Selection],
    ) -> Result<Vec<crate::StorageReview>, WorkspaceError> {
        let mut reviews = Vec::new();
        for item in items.iter().filter(|i| i.row.status == "ready") {
            let r = self.inspect_storage(&item.row.ws_id)?;
            if r.temporary_references > 0 || r.incomplete {
                reviews.push(r);
            }
        }
        Ok(reviews)
    }

    pub fn preview_scratch(&self, ids: &[String]) -> Result<ScratchPreview, WorkspaceError> {
        let rows = self.selected_records(ids)?;
        let items = self.scratch_selection(&rows, false);
        let reviews = self.scratch_dependencies(&items)?;
        let confirmation = confirmation(&items, &reviews)?;
        Ok(ScratchPreview {
            reviews,
            items: items.into_iter().map(|s| s.row).collect(),
            confirmation,
        })
    }

    pub fn clean_scratch(
        &self,
        ids: &[String],
        token: &str,
    ) -> Result<ScratchCleanup, WorkspaceError> {
        self.clean_scratch_checked(ids, token, || Ok(()))
    }

    pub(crate) fn clean_scratch_checked(
        &self,
        ids: &[String],
        token: &str,
        after_stage: impl FnOnce() -> Result<(), WorkspaceError>,
    ) -> Result<ScratchCleanup, WorkspaceError> {
        let rows = self.selected_records(ids)?;
        // Lock in stable order and keep the entire selection leased until
        // disposal finishes. No files move if a single reviewed row changed.
        let mut locks = Vec::new();
        for row in &rows {
            locks.push((
                self.workspace_guard(&row.ws_id, true)?,
                self.writer_guard(&row.ws_id)?,
            ));
        }
        let items = self.scratch_selection(&self.selected_records(ids)?, true);
        let reviews = self.scratch_dependencies(&items)?;
        if confirmation(&items, &reviews)?.as_deref() != Some(token) {
            return Err(changed());
        }
        let mut staged = Vec::new();
        let prepare = (|| {
            for item in &items {
                let batch = Staged::create(self.home().quarantine_dir(), item)?;
                staged.push(batch);
                staged.last_mut().unwrap().take()?;
            }
            after_stage()?;
            if self.scratch_dependencies(&items)? != reviews {
                return Err(changed());
            }
            let roots: Vec<_> = staged.iter().map(|s| s.path.as_path()).collect();
            if !open_roots(&roots)?.is_empty() {
                return Err(changed());
            }
            for s in &staged {
                let work = self.workspace_paths(&s.item.row.ws_id)?.work;
                if !self.managed_scratch(&s.item.row.ws_id, &work)? || !s.matches()? {
                    return Err(changed());
                }
            }
            Ok(())
        })();
        if let Err(e) = prepare {
            let mut recovery = Vec::new();
            for s in staged.iter().rev() {
                if s.restore().is_err() {
                    recovery.push(s.path.display().to_string());
                }
            }
            if !recovery.is_empty() {
                return Err(refuse(
                    "SCRATCH_RECOVERY_REQUIRED",
                    "Some entries could not be restored without overwriting new files.",
                    &recovery.join("\n"),
                ));
            }
            return Err(e);
        }
        let mut result = ScratchCleanup {
            cleaned: vec![],
            removed_logical_bytes: 0,
            retained: vec![],
        };
        for s in staged {
            let id = s.item.row.ws_id.clone();
            if identity(&s.path).ok().as_ref() != Some(&s.key)
                || fs::remove_dir_all(&s.path).is_err()
            {
                result.retained.push((id, s.path));
            } else {
                result.cleaned.push(id);
                result.removed_logical_bytes = result
                    .removed_logical_bytes
                    .saturating_add(s.item.inventory.usage.logical_bytes);
            }
        }
        Ok(result)
    }
}

fn confirmation(
    items: &[Selection],
    reviews: &[crate::StorageReview],
) -> Result<Option<String>, WorkspaceError> {
    let mut h = blake3::Hasher::new();
    h.update(b"afs-scratch-clean-v2\0");
    h.update(&serde_json::to_vec(reviews)?);
    for item in items {
        if item.row.status != "ready" {
            return Ok(None);
        }
        h.update(&serde_json::to_vec(&(
            &item.row.ws_id,
            &item.row.project_id,
            &item.row.name,
            &item.key,
        ))?);
        h.update(item.inventory.contents.finalize().as_bytes());
        h.update(item.inventory.changes.finalize().as_bytes());
    }
    Ok(Some(h.finalize().to_hex().to_string()))
}

/// This is intentionally not a TempDir. Interrupted operations must retain
/// the moved entries, including on process exit. GC excludes .uncommitted.
struct Staged<'a> {
    item: &'a Selection,
    path: PathBuf,
    key: String,
    moved: usize,
}
impl<'a> Staged<'a> {
    fn create(parent: PathBuf, item: &'a Selection) -> Result<Self, WorkspaceError> {
        if parent.canonicalize()? != parent {
            return Err(changed());
        }
        let dir = tempfile::Builder::new()
            .prefix(&format!("scratch-{}-", item.row.ws_id))
            .suffix(".uncommitted")
            .tempdir_in(&parent)?;
        let key = identity(dir.path())?;
        fsync_dir(&parent)?;
        Ok(Self {
            item,
            path: dir.keep(),
            key,
            moved: 0,
        })
    }
    fn take(&mut self) -> Result<(), WorkspaceError> {
        let from = open_directory(&self.item.root, &self.item.key)?;
        let to = open_directory(&self.path, &self.key)?;
        for name in &self.item.inventory.children {
            move_child_exclusive(&from, &to, name)?;
            self.moved += 1;
        }
        from.sync_all()?;
        to.sync_all()?;
        Ok(())
    }
    fn matches(&self) -> Result<bool, WorkspaceError> {
        Ok(identity(&self.path)? == self.key
            && identity(&self.item.root)? == self.item.key
            && fs::read_dir(&self.item.root)?.next().is_none()
            && inventory(&self.path, false)?.contents.finalize()
                == self.item.inventory.contents.finalize())
    }
    fn restore(&self) -> Result<(), WorkspaceError> {
        let from = open_directory(&self.path, &self.key)?;
        if self.moved == 0 {
            fs::remove_dir(&self.path)?;
            return Ok(());
        }
        let to = open_directory(&self.item.root, &self.item.key)?;
        for name in self.item.inventory.children[..self.moved].iter().rev() {
            // Continue restoring other entries if a new file now occupies one name.
            let _ = move_child_exclusive(&from, &to, name);
        }
        to.sync_all()?;
        fs::remove_dir(&self.path)?;
        Ok(())
    }
}
