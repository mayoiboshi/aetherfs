use std::fs;
use std::collections::HashMap;
use aetherfs_cas::BlobRecord;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aetherfs_apfs::clone_path;
use aetherfs_cas::{SnapshotEntry, hash_file, parse_env_blob_ref};
use walkdir::WalkDir;

use crate::{WorkspaceError, WorkspaceManager};
use crate::git_util::check_git_layout;

fn refuse(code: &'static str, path: &Path) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code,
        message: format!("Cannot safely capture {}", path.display()),
        recovery: "Stop concurrent writers and check for unsupported files before retrying".into(),
        next_command: None,
    }
}

fn exact_path(path: &Path) -> Result<String, WorkspaceError> {
    path.to_str().map(str::to_owned).ok_or_else(|| refuse("UNSUPPORTED_PATH", path))
}

struct EnvMount {
    prefix: String,
    env_id: String,
}

fn env_subpath_for<'a>(rel: &'a str, mount: &EnvMount) -> Option<&'a str> {
    let rest = rel.strip_prefix(mount.prefix.as_str())?;
    let sub = rest.strip_prefix('/')?;
    if sub.is_empty() {
        return None;
    }
    Some(sub)
}

impl WorkspaceManager {
    /// Active `env_base` mount prefixes inside `work/` -> `env_id`.
    fn env_mounts_for_workspace(
        &self,
        ws_id: &str,
    ) -> Result<Vec<EnvMount>, WorkspaceError> {
        let ws = self.get_workspace(ws_id)?;
        let mut mounts: Vec<EnvMount> = Vec::new();
        let push_mount = |mounts: &mut Vec<EnvMount>, prefix: String, env_id: String| {
            let clean = prefix.trim_matches('/');
            if clean.is_empty() {
                return;
            }
            if !mounts.iter().any(|m| m.prefix == clean) {
                mounts.push(EnvMount { prefix: clean.to_string(), env_id });
            }
        };

        if let Some(env_id) = ws.env_id.as_deref() {
            if let Some(rec) = self.store.db().get_env_base(env_id)? {
                if self.home().env_base_tree(env_id).is_dir() {
                    push_mount(&mut mounts, rec.mount_relpath.clone(), rec.env_id.clone());
                }
            }
        }

        for wr in self.store.db().list_workspace_repos(ws_id)? {
            if let Some(env_id) = wr.env_id.as_deref() {
                if let Some(rec) = self.store.db().get_env_base(env_id)? {
                    if !self.home().env_base_tree(env_id).is_dir() {
                        continue;
                    }
                    let prefix = if wr.rel_path == "." || wr.rel_path.trim().is_empty() {
                        rec.mount_relpath.clone()
                    } else {
                        format!("{}/{}", wr.rel_path.trim_matches('/'), rec.mount_relpath)
                    };
                    push_mount(&mut mounts, prefix, rec.env_id.clone());
                }
            }
        }

        mounts.sort_by(|a, b| b.prefix.len().cmp(&a.prefix.len()));
        Ok(mounts)
    }

    /// Freeze both scopes before hashing. Re-read live contents to detect concurrent writers.
    pub(crate) fn capture(
        &self, ws_id: &str, work: &Path, outputs: &Path, skip_scratch: bool,
        pending: &mut HashMap<String, BlobRecord>,
    ) -> Result<Vec<SnapshotEntry>, WorkspaceError> {
        let env_mounts = self.env_mounts_for_workspace(ws_id)?;
        let stage = tempfile::Builder::new().prefix("capture-").tempdir_in(self.home().tmp_dir())?;
        let frozen = stage.path().join("work");
        let out = stage.path().join("outputs");
        for (src, dst) in [(work, &frozen), (outputs, &out)] {
            if src.symlink_metadata()?.file_type().is_dir() {
                clone_path(src, dst)?;
            } else {
                return Err(refuse("INVALID_WORKSPACE_ROOT", src));
            }
        }
        check_git_layout(&frozen)?;
        let entries = self.scan_entries(&frozen, &out, Some(pending), &env_mounts, skip_scratch)?;
        aetherfs_apfs::fsync_dir(&self.home().cas_dir())?;
        if let Some(hash) = entries
            .iter()
            .filter_map(|e| e.blob_hash.as_deref())
            .find(|h| !h.starts_with("env:"))
        {
            fs::File::open(self.store.blob_path(hash))?.sync_all()?;
        }
        self.verify_entries(work, outputs, &entries, skip_scratch)?;
        if skip_scratch && !self.managed_scratch(ws_id, work)? {
            return Err(refuse("WORKSPACE_CHANGED", work));
        }
        Ok(entries)
    }

    pub(crate) fn snapshot_blob_available(&self, hash: &str) -> bool {
        if hash.starts_with("env:") {
            return match parse_env_blob_ref(hash) {
                Some((env_id, subpath)) => {
                    let p = self.store.env_blob_source_path(&env_id, &subpath);
                    fs::symlink_metadata(&p).map(|m| m.is_file() && !m.file_type().is_symlink()).unwrap_or(false)
                }
                None => false,
            };
        }
        self.store.blob_path(hash).is_file()
    }

    pub(crate) fn expected_content_hash(&self, blob_hash: &str) -> Result<String, WorkspaceError> {
        if blob_hash.starts_with("env:") {
            let (env_id, subpath) = parse_env_blob_ref(blob_hash).ok_or_else(|| {
                WorkspaceError::UsageError(format!("malformed env blob reference `{blob_hash}`"))
            })?;
            let p = self.store.env_blob_source_path(&env_id, &subpath);
            let meta = fs::symlink_metadata(&p).map_err(|_| WorkspaceError::PolicyRefusal {
                code: "ENV_BASE_MISSING",
                message: format!("env_base file for `{blob_hash}` is missing at {}", p.display()),
                recovery: "Rebuild or restore the referenced env_base before restoring this snapshot".into(),
                next_command: None,
            })?;
            if !meta.is_file() || meta.file_type().is_symlink() {
                return Err(WorkspaceError::PolicyRefusal {
                    code: "ENV_BASE_MISSING",
                    message: format!("env_base source for `{blob_hash}` is not a regular file"),
                    recovery: "Rebuild or restore the referenced env_base before restoring this snapshot".into(),
                    next_command: None,
                });
            }
            return Ok(self.store.verify_env_file(&env_id, &subpath)?);
        }
        Ok(blob_hash.to_string())
    }

    pub(crate) fn live_entries(&self, ws_id: &str) -> Result<Vec<SnapshotEntry>, WorkspaceError> {
        let paths = self.workspace_paths(ws_id)?;
        let skip = self.managed_scratch(ws_id, &paths.work)?;
        self.scan_entries(&paths.work, &paths.outputs, None, &[], skip)
    }

    pub(crate) fn verify_entries(
        &self, work: &Path, outputs: &Path, expected: &[SnapshotEntry], skip_scratch: bool,
    ) -> Result<(), WorkspaceError> {
        let live = self.scan_entries(work, outputs, None, &[], skip_scratch)?;
        self.compare_manifest(&live, expected, false)
    }

    pub(crate) fn verify_restored_entries(
        &self, work: &Path, outputs: &Path, expected: &[SnapshotEntry],
    ) -> Result<(), WorkspaceError> {
        let restored = self.scan_entries(work, outputs, None, &[], false)?;
        self.compare_manifest(&restored, expected, true)
    }

    fn compare_manifest(
        &self, live: &[SnapshotEntry], expected: &[SnapshotEntry], restored: bool,
    ) -> Result<(), WorkspaceError> {
        // Report the first differing entry, not the random staging directory.
        // Never expose file contents, hashes or symlink targets in the message.
        let mismatch = |entry: &SnapshotEntry, reason: &str| WorkspaceError::PolicyRefusal {
            code: if restored { "SNAPSHOT_RESTORE_MISMATCH" } else { "WORKSPACE_CHANGED" },
            message: format!("{}/{}: {reason}", entry.scope, entry.rel_path),
            recovery: if restored {
                "The restored copy differs from its checkpoint. Keep the checkpoint and inspect the indicated entry.".into()
            } else {
                "Wait for writers to finish and retry the checkpoint.".into()
            },
            next_command: None,
        };
        for (a, b) in live.iter().zip(expected.iter()) {
            if a.scope != b.scope || a.rel_path != b.rel_path {
                return Err(if (&a.scope, &a.rel_path) < (&b.scope, &b.rel_path) {
                    mismatch(a, "unexpected entry")
                } else {
                    mismatch(b, "missing entry")
                });
            }
            if a.kind != b.kind {
                return Err(mismatch(b, "file type differs"));
            }
            let expected_hash = match b.blob_hash.as_deref() {
                Some(h) => Some(self.expected_content_hash(h)
                    .map_err(|_| mismatch(b, "cannot verify stored content"))?),
                None => None,
            };
            if a.blob_hash != expected_hash {
                return Err(mismatch(b, "file contents differ"));
            }
            if a.symlink_target != b.symlink_target {
                return Err(mismatch(b, "symlink target differs"));
            }
            // Live library mounts may be created by another caller. A restored
            // tree, including its mount links, must match the saved modes.
            let live_mount = !restored && a.kind == "symlink" && a.symlink_target.as_ref()
                .is_some_and(|t| Path::new(t).starts_with(self.home().assets_dir()));
            if a.mode != b.mode && !live_mount {
                return Err(mismatch(b, &format!("{} mode differs (expected {:04o}, found {:04o})",
                    b.kind, b.mode, a.mode)));
            }
            if a.kind == "file"
                && (a.mtime_secs, a.mtime_nanos) != (b.mtime_secs, b.mtime_nanos)
            {
                return Err(mismatch(b, "modification time differs"));
            }
        }
        if let Some(e) = expected.get(live.len()) {
            return Err(mismatch(e, "missing entry"));
        }
        if let Some(e) = live.get(expected.len()) {
            return Err(mismatch(e, "unexpected entry"));
        }
        Ok(())
    }

    fn scan_entries(
        &self, work: &Path, outputs: &Path, mut pending: Option<&mut HashMap<String, BlobRecord>>, env_mounts: &[EnvMount], skip_scratch: bool,
    ) -> Result<Vec<SnapshotEntry>, WorkspaceError> {
        let mut entries = Vec::new();
        for (scope, root) in [("work", work), ("outputs", outputs)] {
            if !root.symlink_metadata()?.is_dir() {
                return Err(refuse("INVALID_WORKSPACE_ROOT", root));
            }
            let files = WalkDir::new(root).min_depth(1).follow_links(false).into_iter()
                .filter_entry(|e| !skip_scratch || scope != "work" || e.depth() != 1 || e.file_name() != "scratch");
            for item in files {
                let item = item.map_err(std::io::Error::other)?;
                let full = item.path();
                let rel = full.strip_prefix(root).map_err(std::io::Error::other)?;
                let meta = full.symlink_metadata()?;
                let git = scope == "work" && rel.iter().any(|part| part == ".git");
                if git && item.file_name().as_encoded_bytes().ends_with(b".lock") {
                    return Err(refuse("GIT_BUSY", full));
                }
                let mut e = SnapshotEntry {
                    snap_id: String::new(), scope: scope.to_owned(), rel_path: exact_path(rel)?,
                    kind: String::new(), blob_hash: None, symlink_target: None,
                    mode: (meta.permissions().mode() & 0o7777) as i64, size_bytes: 0,
                    mtime_secs: meta.mtime(), mtime_nanos: meta.mtime_nsec(),
                };
                if meta.is_symlink() {
                    e.kind = "symlink".into();
                    e.symlink_target = Some(exact_path(&fs::read_link(full)?)?);
                    e.size_bytes = meta.len() as i64;
                } else if meta.is_dir() {
                    e.kind = "dir".into();
                } else if meta.is_file() {
                    e.kind = "file".into();
                    e.size_bytes = meta.len() as i64;
                    e.blob_hash = Some(if let Some(rows) = pending.as_deref_mut() {
                        let env_ref = if scope == "work" && !git {
                            self.match_env_ref(full, &e.rel_path, e.mode, e.size_bytes, env_mounts)?
                        } else {
                            None
                        };
                        match env_ref {
                            Some(r) => r,
                            None => self.store.stage_snapshot_file(full, rows)?,
                        }
                    } else {
                        hash_file(full)?
                    });
                } else {
                    return Err(refuse("UNSUPPORTED_FILE", full));
                }
                entries.push(e);
            }
        }
        entries.sort_by(|a,b| (&a.scope, &a.rel_path).cmp(&(&b.scope, &b.rel_path)));
        Ok(entries)
    }

    /// Returns `Some("env:<env_id>:<subpath>")` only when size, mode, and BLAKE3 all match the immutable env base.
    fn match_env_ref(
        &self,
        full: &Path,
        rel: &str,
        mode: i64,
        size: i64,
        env_mounts: &[EnvMount],
    ) -> Result<Option<String>, WorkspaceError> {
        let Some(mount) = env_mounts.iter().find(|m| env_subpath_for(rel, m).is_some()) else {
            return Ok(None);
        };
        let Some(subpath) = env_subpath_for(rel, mount) else {
            return Ok(None);
        };
        let env_file: PathBuf = self.store.env_blob_source_path(&mount.env_id, subpath);
        let Ok(env_meta) = fs::symlink_metadata(&env_file) else {
            return Ok(None);
        };
        if !env_meta.is_file()
            || env_meta.file_type().is_symlink()
            || env_meta.len() as i64 != size
            || (env_meta.permissions().mode() & 0o7777) as i64 != mode
        {
            return Ok(None);
        }
        // Compare against the immutable digest now. The final, independent
        // verification reads the actual backing bytes before committing.
        let env_hash = self.store.env_content_hash(&mount.env_id, subpath)?;
        let live_hash = hash_file(full)?;
        if env_hash != live_hash {
            return Ok(None);
        }
        Ok(Some(format!("env:{}:{}", mount.env_id, subpath)))
    }

    pub(crate) fn git_entries(&self, snap_id: &str) -> Result<Vec<SnapshotEntry>, WorkspaceError> {
        self.store.db().git_manifest(snap_id)?.ok_or_else(|| WorkspaceError::PolicyRefusal {
            code: "LEGACY_FILE_SNAPSHOT",
            message: format!("{snap_id} has no Git recovery manifest"),
            recovery: "Use the read-only snapshot view to retrieve files, or checkpoint the active workspace".into(),
            next_command: None,
        })
    }

    pub(crate) fn complete_entries(&self, snap_id: &str) -> Result<Vec<SnapshotEntry>, WorkspaceError> {
        let mut entries = self.store.db().list_snapshot_entries(snap_id, None)?;
        entries.extend(self.git_entries(snap_id)?);
        entries.sort_by(|a,b| (&a.scope, &a.rel_path).cmp(&(&b.scope, &b.rel_path)));
        Ok(entries)
    }
}
