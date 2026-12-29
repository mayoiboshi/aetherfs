//! A project owns one sealed copy of each asset. An input mount is one
//! registered symlink, never a clone of the asset inside the workspace.
use crate::git_util::{git_paths, now_rfc3339, random_hex, validate_component};
use crate::{WorkspaceError, WorkspaceManager};
use aetherfs_apfs::{
    FileIdentity, IdentityMatch, OperationLock, atomic_write_file, clone_path, fsync_dir,
    remove_tree_force, try_operation_lock,
};
use aetherfs_cas::{JournalEntry, JournalOp, JournalPhase, ProjectAsset, SnapshotEntry, hash_file};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

fn refusal(code: &'static str, message: impl Into<String>, recovery: &str) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code,
        message: message.into(),
        recovery: recovery.into(),
        next_command: None,
    }
}
fn damaged(a: &ProjectAsset) -> WorkspaceError {
    refusal(
        "ASSET_UNAVAILABLE",
        format!(
            "Shared asset {} ({}) is unavailable or has a different file identity",
            a.name, a.asset_id
        ),
        "Restore the original library from backup. Do not substitute a different asset.",
    )
}
fn collision(path: &Path) -> WorkspaceError {
    refusal(
        "ASSET_MOUNT_CONFLICT",
        format!(
            "Cannot replace an existing or changed path: {}",
            path.display()
        ),
        "Preserve the existing file. Choose a different asset name or restore the registered link.",
    )
}
fn valid_name(name: &str) -> Result<(), WorkspaceError> {
    validate_component(name, "asset name")?;
    if name.starts_with('.')
        || name.trim() != name
        || name.contains(':')
        || name.len() > 240
        || name.chars().any(char::is_control)
    {
        return Err(WorkspaceError::UsageError(
            "Use a visible, single-component asset name (up to 240 bytes)".into(),
        ));
    }
    Ok(())
}

// Optional cross-volume import: copy regular files and preserve relative
// links without traversing them. Link containment is verified on the copy.
fn stage(src: &Path, dst: &Path) -> Result<(), WorkspaceError> {
    match clone_path(src, dst) {
        Ok(()) => return Ok(()),
        Err(aetherfs_apfs::ApfsError::CrossVolume { .. }) => {}
        Err(e) => return Err(e.into()),
    }
    for entry in WalkDir::new(src)
        .follow_root_links(false)
        .follow_links(false)
    {
        let entry = entry.map_err(std::io::Error::other)?;
        let from = entry.path();
        let to = if entry.depth() == 0 {
            dst.to_owned()
        } else {
            dst.join(from.strip_prefix(src).unwrap())
        };
        let ft = entry.file_type();
        if ft.is_dir() {
            fs::create_dir(&to)?;
        } else if ft.is_symlink() {
            symlink(fs::read_link(from)?, to)?;
        } else if ft.is_file() {
            fs::copy(from, &to)?;
        } else {
            return Err(WorkspaceError::UsageError(
                "Unsupported special file in asset".into(),
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
struct Inventory {
    digest: String,
    file_count: u64,
    logical_bytes: u64,
    allocated_bytes: u64,
}

/// The only full-tree walk is import or explicit verification. Hash framed
/// relative paths and type-specific payloads, independent of absolute location.
fn inventory(root: &Path, seal: bool) -> Result<Inventory, WorkspaceError> {
    use std::os::unix::ffi::OsStrExt;
    let mut sum = Inventory::default();
    let mut h = blake3::Hasher::new();
    let mut directories = Vec::new();
    let mut field = |bytes: &[u8]| {
        h.update(&(bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    };
    for item in WalkDir::new(root)
        .follow_links(false)
        .follow_root_links(false)
        .sort_by_file_name()
    {
        let item = item.map_err(std::io::Error::other)?;
        let path = item.path();
        let m = path.symlink_metadata()?;
        field(path.strip_prefix(root).unwrap().as_os_str().as_bytes());
        sum.allocated_bytes += m.blocks() * 512;
        if m.is_symlink() {
            let link = fs::read_link(path)?;
            if link.is_absolute() || !path.canonicalize().is_ok_and(|p| p.starts_with(root)) {
                return Err(refusal(
                    "ASSET_UNSAFE_LINK",
                    "Asset contains a broken, absolute or escaping link",
                    "Import a self-contained folder with internal relative links only.",
                ));
            }
            field(b"link");
            field(link.as_os_str().as_bytes());
            continue;
        }
        if !seal && m.mode() & 0o222 != 0 {
            return Err(refusal(
                "ASSET_WRITABLE",
                "Asset has writable files",
                "Restore the original read-only files.",
            ));
        }
        if m.is_dir() {
            field(b"directory");
            if seal {
                directories.push(path.to_owned());
            }
        } else if m.is_file() {
            let executable = m.mode() & 0o111 != 0;
            field(if executable { b"exec" } else { b"file" });
            field(hash_file(path)?.as_bytes());
            sum.logical_bytes += m.len();
            sum.file_count += 1;
            if seal {
                fs::set_permissions(
                    path,
                    fs::Permissions::from_mode(if executable { 0o500 } else { 0o400 }),
                )?;
                aetherfs_apfs::sync_object(&fs::File::open(path)?, path)?;
            }
        } else {
            return Err(WorkspaceError::UsageError(
                "Unsupported special file in asset".into(),
            ));
        }
    }
    for dir in directories.iter().rev() {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o500))?;
        fsync_dir(dir)?;
    }
    sum.digest = h.finalize().to_hex().to_string();
    Ok(sum)
}

impl WorkspaceManager {
    pub(crate) fn asset_lock(&self, project: &str) -> Result<OperationLock, WorkspaceError> {
        validate_component(project, "project ID")?;
        let path = self.home().assets_dir().join(format!(".{project}.lock"));
        try_operation_lock(&path, true).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                refusal(
                    "ASSET_BUSY",
                    "Another operation is updating this project library",
                    "Retry after it finishes.",
                )
            } else {
                e.into()
            }
        })
    }

    pub fn list_project_assets(&self, project: &str) -> Result<Vec<ProjectAsset>, WorkspaceError> {
        if self.store.db().get_project(project)?.is_none() {
            return Err(WorkspaceError::NotFound(format!("project {project}")));
        }
        Ok(self.store.db().project_assets(project)?)
    }

    /// Edit only the catalog. Display names are not filesystem components:
    /// punctuation and repeated titles are valid, and no mount is touched.
    pub fn set_asset_display_name(
        &self,
        project: &str,
        id: &str,
        display_name: Option<&str>,
        expected: Option<&str>,
    ) -> Result<ProjectAsset, WorkspaceError> {
        let _maintenance = self.home().maintenance_guard(false)?;
        let _guard = self.asset_lock(project)?;
        let current = self.asset(project, id)?;
        let title = match display_name {
            None => current.name.as_str(),
            Some(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() || trimmed.chars().count() > 256
                    || value.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                {
                    return Err(WorkspaceError::UsageError(
                        "Use a non-empty, single-line display name of at most 256 characters".into(),
                    ));
                }
                trimmed
            }
        };
        if current.display_name == title {
            return Ok(current);
        }
        if expected.is_some_and(|old| old != current.display_name) {
            return Err(refusal(
                "ASSET_DISPLAY_NAME_CHANGED",
                "Another editor changed this asset's display name",
                "Refresh the project library and review its current title before saving.",
            ));
        }
        let custom = (title != current.name).then_some(title);
        self.store.db().set_asset_display_name(project, id, custom)?;
        self.asset(project, id)
    }

    fn asset(&self, project: &str, id: &str) -> Result<ProjectAsset, WorkspaceError> {
        self.store
            .db()
            .get_asset(id)?
            .filter(|a| a.project_id == project)
            .ok_or_else(|| WorkspaceError::NotFound(format!("asset {id} in project {project}")))
    }

    pub(crate) fn asset_path(&self, a: &ProjectAsset) -> Result<PathBuf, WorkspaceError> {
        validate_component(&a.project_id, "project ID")?;
        validate_component(&a.asset_id, "asset ID")?;
        valid_name(&a.name)?;
        Ok(self
            .home()
            .assets_dir()
            .join(&a.project_id)
            .join(&a.asset_id)
            .join("data"))
    }

    // O(1) per mount. Never read children or hash the backing tree here.
    pub(crate) fn asset_identity(&self, a: &ProjectAsset) -> Result<FileIdentity, WorkspaceError> {
        let path = self.asset_path(a)?;
        let m = path.symlink_metadata().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                refusal(
                    "ASSET_MISSING",
                    format!("Missing shared asset {}", a.asset_id),
                    "Restore the original library at its registered location.",
                )
            } else {
                damaged(a)
            }
        })?;
        if !(m.is_dir() && a.kind == "directory" || m.is_file() && a.kind == "file")
            || path.canonicalize().ok().as_ref() != Some(&path)
            || m.dev() != self.home().root().metadata()?.dev()
        {
            return Err(refusal(
                "ASSET_PATH_CHANGED",
                format!("Invalid asset path for {}", a.asset_id),
                "Restore the registered object at its original path on this volume.",
            ));
        }
        if m.mode() & 0o222 != 0 {
            return Err(refusal(
                "ASSET_WRITABLE",
                format!("Shared asset {} is writable", a.asset_id),
                "Restore the read-only library from a trusted backup.",
            ));
        }
        FileIdentity::read(&path, &m).map_err(|_| {
            refusal(
                "ASSET_IDENTITY_UNAVAILABLE",
                format!("Cannot read the volume identity of {}", a.asset_id),
                "Check APFS access before retrying. No file identity was changed.",
            )
        })
    }

    pub(crate) fn match_asset(
        &self,
        a: &ProjectAsset,
    ) -> Result<(FileIdentity, IdentityMatch), WorkspaceError> {
        let identity = self.asset_identity(a)?;
        let state = identity.compare(&a.identity);
        match state {
            IdentityMatch::VolumeChanged => Err(refusal(
                "ASSET_VOLUME_CHANGED",
                format!("Volume UUID changed for {}", a.asset_id),
                "Check the original volume. Only use verified rebind for a trusted restore.",
            )),
            IdentityMatch::Replaced => Err(damaged(a)),
            _ => Ok((identity, state)),
        }
    }

    pub(crate) fn checked_asset_path(&self, a: &ProjectAsset) -> Result<PathBuf, WorkspaceError> {
        let (_, state) = self.match_asset(a)?;
        if state == IdentityMatch::DeviceChanged {
            return Err(WorkspaceError::PolicyRefusal {
                code: "ASSET_DEVICE_CHANGED",
                message: format!("Legacy device number changed for shared asset {} ({})", a.name, a.asset_id),
                recovery: "Preview identity migration, then verify the original digest before changing any records.".into(),
                next_command: Some(format!("afs repair --identities --project {} --json", a.project_id)),
            });
        }
        self.asset_path(a)
    }

    pub fn verify_project_asset(
        &self,
        project: &str,
        id: &str,
    ) -> Result<ProjectAsset, WorkspaceError> {
        self.verify_asset_contents(project, id, false)
    }

    /// A clone of an offline backup has a new inode. Rebind only on an
    /// explicit host request and only after matching the saved content.
    pub fn rebind_restored_asset(
        &self,
        project: &str,
        id: &str,
    ) -> Result<ProjectAsset, WorkspaceError> {
        self.verify_asset_contents(project, id, true)
    }

    fn verify_asset_contents(
        &self,
        project: &str,
        id: &str,
        rebind: bool,
    ) -> Result<ProjectAsset, WorkspaceError> {
        let _maintenance = self.home().maintenance_guard(rebind)?;
        let _guard = self.asset_lock(project)?;
        let mut a = self.asset(project, id)?;
        let previous = a.identity.clone();
        if rebind {
            a.identity = self.asset_identity(&a)?.key();
        }
        let verified = self.verify_sealed_asset(&a)?;
        if rebind {
            a.allocated_bytes = verified;
            if !self.store.db().rebind_verified_asset(&a, &previous)? {
                return Err(damaged(&a));
            }
        }
        Ok(a)
    }

    pub(crate) fn verify_sealed_asset(&self, a: &ProjectAsset) -> Result<u64, WorkspaceError> {
        let sum = inventory(&self.checked_asset_path(a)?, false)?;
        if sum.digest != a.digest
            || sum.file_count != a.file_count
            || sum.logical_bytes != a.logical_bytes
        {
            return Err(refusal(
                "ASSET_CHANGED",
                format!(
                    "Shared asset {} ({}) no longer matches its import digest",
                    a.name, a.asset_id
                ),
                "Restore from a trusted backup.",
            ));
        }
        self.checked_asset_path(a)?;
        Ok(sum.allocated_bytes)
    }

    pub fn import_project_asset(
        &self,
        project: &str,
        source: &Path,
        name: Option<&str>,
    ) -> Result<(ProjectAsset, bool), WorkspaceError> {
        let _maintenance = self.home().maintenance_guard(false)?;
        self.list_project_assets(project)?;
        let meta = source.symlink_metadata()?;
        if !meta.is_dir() && !meta.is_file() {
            return Err(WorkspaceError::UsageError(
                "Choose a real file or directory, not a link".into(),
            ));
        }
        let src = source.canonicalize()?;
        let name = name
            .or_else(|| src.file_name().and_then(|s| s.to_str()))
            .unwrap_or("");
        valid_name(name)?;
        let home = self.home().root();
        if home.starts_with(&src)
            || (src.starts_with(home) && !src.starts_with(self.home().workspaces_dir()))
        {
            return Err(refusal(
                "PATH_ESCAPE",
                "Cannot import AetherFS storage into itself",
                "Choose a game folder or an existing local input.",
            ));
        }
        if src.starts_with(home) {
            let input = self.store.db().list_workspaces()?.into_iter().any(|w| {
                w.project_id.as_deref() == Some(project)
                    && w.state == "active"
                    && src.starts_with(
                        self.home()
                            .workspaces_dir()
                            .join(&w.ws_id)
                            .join("work/inputs"),
                    )
            });
            if !input {
                return Err(refusal(
                    "PATH_ESCAPE",
                    "Only local inputs from this project can be imported from storage",
                    "Choose an external source.",
                ));
            }
        }

        let temp = tempfile::Builder::new()
            .prefix("asset-")
            .tempdir_in(self.home().tmp_dir())?;
        let staged = temp.path().join("data");
        stage(&src, &staged)?;
        let result = (|| {
            let inv = inventory(&staged, true)?;
            let _guard = self.asset_lock(project)?;
            let existing = self.list_project_assets(project)?;
            if let Some(a) = existing.iter().find(|a| a.digest == inv.digest) {
                self.checked_asset_path(a)?;
                return Ok((a.clone(), true));
            }
            if existing
                .iter()
                .any(|a| a.name.to_lowercase() == name.to_lowercase())
            {
                return Err(refusal(
                    "ASSET_NAME_TAKEN",
                    "This asset name already refers to different content",
                    "Choose another name. Existing versions are immutable.",
                ));
            }
            let a = ProjectAsset {
                project_id: project.into(),
                asset_id: format!("asset-{}", random_hex(12)),
                name: name.into(),
                display_name: name.into(),
                kind: if meta.is_dir() {
                    "directory".into()
                } else {
                    "file".into()
                },
                identity: FileIdentity::read(&staged, &staged.symlink_metadata()?)?.key(),
                digest: inv.digest,
                file_count: inv.file_count,
                logical_bytes: inv.logical_bytes,
                allocated_bytes: inv.allocated_bytes,
                created_at: now_rfc3339(),
                workspace_count: 0,
                snapshot_count: 0,
            };
            let data = self.asset_path(&a)?;
            let target = data.parent().unwrap();
            let parent = target.parent().unwrap();
            fs::create_dir_all(parent)?;
            if parent.canonicalize()? != parent || target.symlink_metadata().is_ok() {
                return Err(collision(target));
            }
            let journals = self.store.journals()?;
            let mut j = JournalEntry::new(JournalOp::AssetImport, format!("import-{}", a.asset_id));
            j.target_path = Some(target.to_owned());
            j.db_row_id = Some(a.asset_id.clone());
            j.temp_paths.push(temp.path().to_owned());
            journals.write(&mut j)?;
            fsync_dir(temp.path())?;
            fs::rename(temp.path(), target)?;
            fs::set_permissions(target, fs::Permissions::from_mode(0o500))?;
            fsync_dir(parent)?;
            self.checked_asset_path(&a)?;
            self.store.db().insert_asset(&a)?;
            j.phase = JournalPhase::Completed;
            journals.write(&mut j)?;
            Ok((a, false))
        })();
        // tempfile alone cannot remove a sealed directory tree.
        if staged.symlink_metadata().is_ok() {
            remove_tree_force(&staged)?;
        }
        result
    }

    pub fn delete_project_asset(&self, project: &str, id: &str) -> Result<(), WorkspaceError> {
        let _maintenance = self.home().maintenance_guard(false)?;
        let _guard = self.asset_lock(project)?;
        let a = self.asset(project, id)?;
        if a.workspace_count > 0 || a.snapshot_count > 0 {
            return Err(refusal(
                "ASSET_IN_USE",
                format!(
                    "{} workspace(s) and {} snapshot(s) still refer to {}",
                    a.workspace_count, a.snapshot_count, a.name
                ),
                "Keep the asset while any live workspace or historical checkpoint needs it.",
            ));
        }
        let data = self.checked_asset_path(&a)?;
        let root = data.parent().unwrap();
        // A sealed directory can be renamed within its parent without
        // temporarily granting write permission to the shared tree.
        let quarantine = root.with_file_name(format!(".removing-{id}"));
        if quarantine.symlink_metadata().is_ok() {
            return Err(collision(&quarantine));
        }
        let journals = self.store.journals()?;
        let mut j = JournalEntry::new(JournalOp::AssetRemove, format!("remove-{id}"));
        j.target_path = Some(root.to_owned());
        j.db_row_id = Some(id.into());
        j.quarantine_path = Some(quarantine.clone());
        journals.write(&mut j)?;
        fs::rename(root, &quarantine)?;
        fsync_dir(root.parent().unwrap())?;

        if let Err(e) = self.store.db().remove_asset(project, id) {
            if self.store.db().get_asset(id)?.is_some() {
                fs::rename(&quarantine, root)?;
            }
            return Err(e.into());
        }
        j.phase = JournalPhase::Committed;
        journals.write(&mut j)?;
        remove_tree_force(&quarantine)?;
        fsync_dir(root.parent().unwrap())?;
        j.phase = JournalPhase::Completed;
        journals.write(&mut j)?;
        Ok(())
    }

    pub fn workspace_assets(&self, ws: &str) -> Result<Vec<ProjectAsset>, WorkspaceError> {
        self.get_workspace(ws)?;
        Ok(self.store.db().workspace_assets(ws)?)
    }

    pub(crate) fn binding_path(&self, ws: &str, a: &ProjectAsset) -> Result<PathBuf, WorkspaceError> {
        let work = self.ensure_work_dir_present(ws)?;
        if !work.symlink_metadata()?.is_dir() || work.canonicalize()? != work {
            return Err(collision(&work));
        }
        let inputs = work.join("inputs");
        if !inputs.symlink_metadata().is_ok_and(|m| m.is_dir()) || inputs.canonicalize()? != inputs
        {
            return Err(collision(&inputs));
        }
        Ok(inputs.join(&a.name))
    }

    pub fn mounted_asset_link(&self, ws: &str, id: &str) -> Result<PathBuf, WorkspaceError> {
        let a = self
            .workspace_assets(ws)?
            .into_iter()
            .find(|a| a.asset_id == id)
            .ok_or_else(|| WorkspaceError::NotFound(format!("mount {id} in {ws}")))?;
        let path = self.binding_path(ws, &a)?;
        if fs::read_link(&path).ok().as_ref() != Some(&self.checked_asset_path(&a)?) {
            return Err(collision(&path));
        }
        Ok(path)
    }

    pub fn mount_asset(&self, ws: &str, id: &str) -> Result<ProjectAsset, WorkspaceError> {
        let _lease = self.workspace_guard(ws, true)?;
        let w = self.get_workspace(ws)?;
        let project = w.project_id.ok_or_else(|| {
            refusal(
                "PROJECT_REQUIRED",
                "Shared assets require a project workspace",
                "Use a workspace in the asset's project.",
            )
        })?;
        let _lock = self.asset_lock(&project)?;
        let asset = self.asset(&project, id)?;
        let src = self.checked_asset_path(&asset)?;
        let work = self.ensure_work_dir_present(ws)?;
        let inputs = work.join("inputs");
        if !work.symlink_metadata()?.is_dir() || work.canonicalize()? != work {
            return Err(collision(&work));
        }
        if inputs.symlink_metadata().is_err() {
            fs::create_dir(&inputs)?;
        }
        let dst = self.binding_path(ws, &asset)?;
        let registered = self.workspace_assets(ws)?.iter().any(|a| a.asset_id == id);
        if dst.symlink_metadata().is_ok() {
            if registered && fs::read_link(&dst).ok().as_ref() == Some(&src) {
                return Ok(asset);
            }
            return Err(collision(&dst));
        }
        if inputs.join(".git").symlink_metadata().is_ok() {
            return Err(collision(&inputs));
        }
        check_untracked(&work, &asset)?;
        // Reserve first. If the process exits before creating the link, the
        // asset stays protected and a second mount can finish the operation.
        self.store.db().set_asset_mounted(ws, id, true)?;
        let mut linked = false;
        let result = (|| {
            update_exclude(&work, &asset, true)?;
            symlink(&src, &dst)?;
            linked = true;
            fsync_dir(&inputs)?;
            Ok::<_, WorkspaceError>(())
        })();
        if let Err(e) = result {
            if linked && fs::read_link(&dst).ok().as_ref() == Some(&src) {
                fs::remove_file(&dst)?;
            }
            if !registered {
                let _ = update_exclude(&work, &asset, false);
                self.store.db().set_asset_mounted(ws, id, false)?;
            }
            return Err(e);
        }
        self.refresh_index_md(ws)?;
        self.asset(&project, id)
    }

    pub fn unmount_asset(&self, ws: &str, id: &str) -> Result<ProjectAsset, WorkspaceError> {
        let _lease = self.workspace_guard(ws, true)?;
        let a = self
            .workspace_assets(ws)?
            .into_iter()
            .find(|a| a.asset_id == id)
            .ok_or_else(|| WorkspaceError::NotFound(format!("mount {id} in {ws}")))?;
        let _guard = self.asset_lock(&a.project_id)?;
        let work = self.ensure_work_dir_present(ws)?;
        let dst = work.join("inputs").join(&a.name);
        let source = self.asset_path(&a)?;
        check_untracked(&work, &a)?;
        if work.join("inputs").symlink_metadata().is_ok() {
            let link = self.binding_path(ws, &a)?;
            if link.symlink_metadata().is_ok() {
                if fs::read_link(&link).ok().as_ref() != Some(&source) {
                    return Err(collision(&link));
                }
                fs::remove_file(&link)?;
                fsync_dir(dst.parent().unwrap())?;
            }
        }
        update_exclude(&work, &a, false)?;
        self.store.db().set_asset_mounted(ws, id, false)?;
        self.refresh_index_md(ws)?;
        self.asset(&a.project_id, id)
    }

    // Even a negated pattern in the project's .gitignore must not package a
    // machine-local link. Only touch the private frozen copy used for Git.
    pub(crate) fn strip_delivery_mounts(
        &self,
        snap: &str,
        frozen: &Path,
    ) -> Result<(), WorkspaceError> {
        for a in self.store.db().snapshot_assets(snap)? {
            let path = frozen.join("inputs").join(&a.name);
            if fs::read_link(&path)? != self.checked_asset_path(&a)? {
                return Err(collision(&path));
            }
            check_untracked(frozen, &a)?;
            fs::remove_file(&path)?;
        }
        Ok(())
    }

    pub(crate) fn check_live_assets(&self, ws: &str) -> Result<Vec<ProjectAsset>, WorkspaceError> {
        let mounts = self.store.db().workspace_assets(ws)?;
        for a in &mounts {
            let path = self.binding_path(ws, a)?;
            let target = self.checked_asset_path(a).map_err(|mut err| {
                if let WorkspaceError::PolicyRefusal {
                    code: "ASSET_DEVICE_CHANGED",
                    next_command,
                    ..
                } = &mut err
                {
                    *next_command = Some(format!("afs repair --identities --ws {ws} --json"));
                }
                err
            })?;
            if fs::read_link(&path).ok().as_ref() != Some(&target) {
                return Err(refusal(
                    "ASSET_MOUNT_CHANGED",
                    format!("Registered input {} is missing or replaced", a.name),
                    "Preserve any replacement, then remount or unmount the asset.",
                ));
            }
        }
        Ok(mounts)
    }

    /// Bind only registered mount points. A stray link cannot create a new
    /// reference (or smuggle a different project's input into a fork).
    pub(crate) fn validate_asset_entries(
        &self,
        assets: &[ProjectAsset],
        entries: &[SnapshotEntry],
    ) -> Result<(), WorkspaceError> {
        let mut expected = std::collections::BTreeMap::new();
        for a in assets {
            let target = self.checked_asset_path(a)?;
            expected.insert(format!("inputs/{}", a.name), target);
        }
        for e in entries {
            if e.kind != "symlink" {
                continue;
            }
            let Some(link) = &e.symlink_target else {
                continue;
            };
            if e.scope == "work"
                && expected
                    .get(&e.rel_path)
                    .is_some_and(|p| p == Path::new(link))
            {
                expected.remove(&e.rel_path);
            } else if Path::new(link).starts_with(self.home().assets_dir()) {
                return Err(refusal(
                    "ASSET_MOUNT_CHANGED",
                    "Unregistered link into the shared library",
                    "Use afs asset mount to register the input.",
                ));
            }
        }
        if !expected.is_empty() {
            return Err(refusal(
                "ASSET_MOUNT_CHANGED",
                "Snapshot and registered inputs disagree",
                "Check the mount list and retry.",
            ));
        }
        Ok(())
    }

    pub(crate) fn check_asset_destination(
        &self,
        snap: &str,
        project: Option<&str>,
    ) -> Result<(), WorkspaceError> {
        if self
            .store
            .db()
            .snapshot_assets(snap)?
            .iter()
            .any(|a| Some(a.project_id.as_str()) != project)
        {
            return Err(refusal(
                "ASSET_PROJECT_MISMATCH",
                "Shared input references cannot cross projects",
                "Fork in the original project or import the asset into the destination project separately.",
            ));
        }
        Ok(())
    }

    pub(crate) fn guard_input_change(&self, ws: &str, path: &Path) -> Result<(), WorkspaceError> {
        let inputs = self.workspace_paths(ws)?.work.join("inputs");
        let dest = inputs.join(path);
        for a in self.store.db().workspace_assets(ws)? {
            let link = inputs.join(&a.name);
            if dest.starts_with(&link)
                || link.starts_with(&dest)
                || dest
                    .canonicalize()
                    .is_ok_and(|p| p.starts_with(self.home().assets_dir()))
            {
                return Err(refusal(
                    "ASSET_READ_ONLY",
                    "This input is a shared read-only mount",
                    "Unmount the asset instead of modifying or deleting its files.",
                ));
            }
        }
        Ok(())
    }
}

// A staged or committed link needs a human decision. Never rewrite the index.
pub(crate) fn check_untracked(work: &Path, a: &ProjectAsset) -> Result<(), WorkspaceError> {
    if !work.join(".git").exists() {
        return Ok(());
    }
    let spec = format!(":(literal)inputs/{}", a.name);
    if !git_paths(work, &["ls-files", "-z", "--", &spec])?.is_empty()
        || !git_paths(work, &["ls-tree", "-z", "--name-only", "HEAD", "--", &spec])?.is_empty()
    {
        return Err(refusal(
            "ASSET_GIT_TRACKED",
            format!("A Git index or commit tracks inputs/{}", a.name),
            "Review this path in Git. A library mount must stay untracked.",
        ));
    }
    Ok(())
}

// Keep workspace-only links out of root Git status, patches and commits.
// Local excludes live in the workspace's own .git, never in the origin.
fn update_exclude(work: &Path, a: &ProjectAsset, add: bool) -> Result<(), WorkspaceError> {
    let git = work.join(".git");
    if !git.exists() {
        return Ok(());
    }
    if !git.symlink_metadata()?.is_dir() {
        return Err(collision(&git));
    }
    let info = git.join("info");
    if info.symlink_metadata().is_err() {
        fs::create_dir(&info)?;
    }
    if !info.symlink_metadata()?.is_dir() {
        return Err(collision(&info));
    }
    let file = info.join("exclude");
    let mut bytes = match file.symlink_metadata() {
        Ok(m) if m.is_file() => fs::read(&file)?,
        Ok(_) => return Err(collision(&file)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let mut escaped = String::new();
    for c in a.name.chars() {
        if "*?[]".contains(c) {
            escaped.push('\u{5c}');
        }
        escaped.push(c);
    }
    let block = format!("\n# AetherFS {}\n/inputs/{}\n", a.asset_id, escaped);
    let found = bytes
        .windows(block.len())
        .position(|part| part == block.as_bytes());
    match (add, found) {
        (true, None) => bytes.extend_from_slice(block.as_bytes()),
        (false, Some(i)) => {
            bytes.drain(i..i + block.len());
        }
        _ => return Ok(()),
    }
    atomic_write_file(&file, &bytes)?;
    Ok(())
}
