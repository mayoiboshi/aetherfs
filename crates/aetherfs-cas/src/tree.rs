//! One path and hashing policy for capture, confirmation and crash recovery.
use crate::{CasError, SnapshotEntry, hash_file};
use aetherfs_apfs::FileIdentity;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::{fs, path::Path};
use walkdir::WalkDir;

pub fn scan_tree<E: From<CasError>>(
    work: &Path,
    outputs: &Path,
    skip_scratch: bool,
    refuse: impl Fn(&'static str, &Path) -> E,
    mut read: impl FnMut(&Path, &SnapshotEntry, bool) -> Result<String, E>,
) -> Result<Vec<SnapshotEntry>, E> {
    let exact_path = |p: &Path| {
        p.to_str()
            .map(str::to_owned)
            .ok_or_else(|| refuse("UNSUPPORTED_PATH", p))
    };
    let mut entries = Vec::new();
    for (scope, root) in [("work", work), ("outputs", outputs)] {
        if !root
            .symlink_metadata()
            .map_err(|e| CasError::io(root, e))?
            .is_dir()
        {
            return Err(refuse("INVALID_WORKSPACE_ROOT", root));
        }
        let files = WalkDir::new(root)
            .min_depth(1)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                !skip_scratch || scope != "work" || e.depth() != 1 || e.file_name() != "scratch"
            });
        for item in files {
            let item = item.map_err(|e| CasError::io(root, std::io::Error::other(e)))?;
            let full = item.path();
            let rel = full
                .strip_prefix(root)
                .map_err(|_| refuse("UNSUPPORTED_PATH", full))?;
            let meta = full.symlink_metadata().map_err(|e| CasError::io(full, e))?;
            let git = scope == "work" && rel.iter().any(|part| part == ".git");
            if git && item.file_name().as_encoded_bytes().ends_with(b".lock") {
                return Err(refuse("GIT_BUSY", full));
            }
            let mut e = SnapshotEntry {
                snap_id: String::new(),
                scope: scope.to_owned(),
                rel_path: exact_path(rel)?,
                kind: String::new(),
                blob_hash: None,
                symlink_target: None,
                mode: (meta.permissions().mode() & 0o7777) as i64,
                size_bytes: 0,
                mtime_secs: meta.mtime(),
                mtime_nanos: meta.mtime_nsec(),
            };
            if meta.is_symlink() {
                e.kind = "symlink".into();
                e.symlink_target = Some(exact_path(
                    &fs::read_link(full).map_err(|e| CasError::io(full, e))?,
                )?);
                e.size_bytes = meta.len() as i64;
            } else if meta.is_dir() {
                e.kind = "dir".into();
            } else if meta.is_file() {
                e.kind = "file".into();
                e.size_bytes = meta.len() as i64;
                e.blob_hash = Some(read(full, &e, git)?);
            } else {
                return Err(refuse("UNSUPPORTED_FILE", full));
            }
            entries.push(e);
        }
    }
    entries.sort_by(|a, b| (&a.scope, &a.rel_path).cmp(&(&b.scope, &b.rel_path)));
    Ok(entries)
}

/// Only a real, non-Git, same-volume child of the supplied work directory
/// can ever be treated as disposable. This alone does not prove ownership.
pub fn scratch_object(work: &Path) -> Option<FileIdentity> {
    let path = work.join("scratch");
    let parent = work.symlink_metadata().ok()?;
    let m = path.symlink_metadata().ok()?;
    if !parent.is_dir()
        || !m.is_dir()
        || parent.dev() != m.dev()
        || ![work, &path].iter().all(|p| {
            p.join(".git")
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
    {
        return None;
    }
    FileIdentity::read(&path, &m).ok()
}

pub fn scratch_identity(work: &Path) -> Option<String> {
    scratch_object(work).map(FileIdentity::key)
}

/// Only contains an observation of work/ and outputs/. It does not retain a
/// duplicate manifest or follow input symlinks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TreeSeal {
    hash: String,
    scratch: Option<String>,
    archived: bool,
}

impl TreeSeal {
    pub fn active(entries: &[SnapshotEntry], scratch: Option<String>) -> Result<Self, CasError> {
        let mut h = blake3::Hasher::new();
        for entry in entries {
            h.update(&serde_json::to_vec(entry)?);
        }
        Ok(Self {
            hash: h.finalize().to_hex().to_string(),
            scratch,
            archived: false,
        })
    }
    pub fn archived() -> Self {
        Self {
            hash: String::new(),
            scratch: None,
            archived: true,
        }
    }
    pub fn matches(&self, root: &Path) -> Result<bool, CasError> {
        let work = root.join("work");
        let outputs = root.join("outputs");
        if self.archived {
            for dir in [&work, &outputs] {
                match dir.symlink_metadata() {
                    Ok(m) if m.is_dir() => {
                        let mut it = fs::read_dir(dir).map_err(|e| CasError::io(dir, e))?;
                        if it.any(|e| {
                            e.map(|e| {
                                e.file_name() != ".DS_Store"
                                    && e.file_name() != ".metadata_never_index"
                            })
                            .unwrap_or(true)
                        }) {
                            return Ok(false);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    _ => return Ok(false),
                }
            }
            return Ok(true);
        }
        if let Some(saved) = &self.scratch
            && !scratch_object(&work).is_some_and(|object| object.compare(saved).trusted())
        {
            return Ok(false);
        }
        let entries = scan_tree(
            &work,
            &outputs,
            self.scratch.is_some(),
            |code, _| CasError::Journal(format!("Recheck failed: {code}")),
            |p, _, _| hash_file(p),
        )?;
        Ok(&Self::active(&entries, self.scratch.clone())? == self)
    }
}
