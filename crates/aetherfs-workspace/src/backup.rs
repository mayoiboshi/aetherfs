//! Offline upgrade copy. Never initialize a store or migrate the source.
use crate::{WorkspaceError, git_util::validate_component, storage_review::review_tree};
use aetherfs_apfs::{clone_path, fsync_dir, move_child_exclusive, try_operation_lock};
use aetherfs_cas::{MetaDb, hash_file, scratch_object};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Serialize)]
pub struct BackupWorkspace {
    pub ws_id: String,
    pub decision: String,
    pub excluded: Vec<PathBuf>,
    pub excluded_bytes: u64,
}
#[derive(Debug, Serialize)]
pub struct BackupPlan {
    pub destination: PathBuf,
    pub schema: i32,
    pub full: bool,
    pub database_hash: String,
    pub workspaces: Vec<BackupWorkspace>,
    pub logical_bytes: u64,
    pub excluded_bytes: u64,
    pub confirmation: Option<String>,
    pub applied: bool,
}

fn invalid(msg: &str) -> WorkspaceError {
    WorkspaceError::UsageError(msg.into())
}
fn changed() -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code: "BACKUP_PREVIEW_CHANGED",
        message: "Offline backup inputs or exclusions changed".into(),
        recovery: "Stop all writers, check the destination and review a new preview.".into(),
        next_command: None,
    }
}

fn policy(
    root: &Path,
    db: &MetaDb,
    full: bool,
    mut keep: BTreeSet<String>,
) -> Result<Vec<BackupWorkspace>, WorkspaceError> {
    let mut plans = vec![];
    for w in db.list_workspaces()? {
        let id = w.ws_id;
        validate_component(&id, "ws_id")?;
        let base = root.join("workspaces").join(&id);
        let work = base.join("work");
        let mut row = BackupWorkspace {
            ws_id: id.clone(),
            decision: "keep".into(),
            excluded: vec![],
            excluded_bytes: 0,
        };
        let pinned = keep.remove(&id);
        row.decision = if full || pinned {
            "keep_requested"
        } else if w.state != "active" || work.canonicalize().ok().as_ref() != Some(&work) {
            "keep_inactive"
        } else if !matches!((scratch_object(&work),db.scratch_identity(&id)?),
            (Some(obj),Some(saved)) if obj.compare(&saved).trusted())
            || (w.head_snapshot_id.is_some() && !db.confirms_scratch_owner(&id)?)
        {
            "keep_unverified"
        } else {
            let scan = review_tree(&id, &work, "managed")?;
            if scan.temporary_references != 0 || scan.incomplete {
                "keep_dependencies"
            } else {
                let mut roots = vec![work.join("scratch")];
                let builds = base.join("tmp/build-cache");
                if builds.symlink_metadata().is_ok_and(|s| s.is_dir())
                    && builds.canonicalize()? == builds
                {
                    roots.push(builds)
                }
                let mut safe = true;
                for d in &roots {
                    for f in WalkDir::new(d)
                        .follow_root_links(false)
                        .follow_links(false)
                        .min_depth(1)
                    {
                        let f = f.map_err(|_| changed())?;
                        if f.file_name() == ".git" || f.file_name() == ".afs-keep" {
                            safe = false;
                            break;
                        }
                        if f.file_type().is_file() {
                            row.excluded_bytes += f.metadata().map_err(|_| changed())?.len();
                        }
                    }
                    if !safe {
                        break;
                    }
                }
                if safe {
                    row.excluded = roots
                        .into_iter()
                        .map(|r| r.strip_prefix(root).expect("local root").into())
                        .collect();
                    "review_exclusion"
                } else {
                    row.excluded_bytes = 0;
                    "keep_repository_or_marker"
                }
            }
        }
        .into();
        plans.push(row)
    }
    if !keep.is_empty() {
        return Err(invalid("Unknown workspace in --keep-temporary"));
    }
    plans.sort_by(|a, b| a.ws_id.cmp(&b.ws_id));
    Ok(plans)
}

/// Source seal covers all paths, including excluded files. The second digest
/// covers the portable metadata of retained entries, compared with the clone.
fn scan(
    root: &Path,
    excluded: &BTreeSet<PathBuf>,
    copy: bool,
) -> Result<(String, String, u64), WorkspaceError> {
    let mut all = blake3::Hasher::new();
    let mut kept = blake3::Hasher::new();
    let mut size = 0;
    let dev = root.symlink_metadata()?.dev();
    let mut it = WalkDir::new(root)
        .sort_by_file_name()
        .follow_root_links(false)
        .follow_links(false)
        .into_iter();
    let mut skip = None::<PathBuf>;
    while let Some(next) = it.next() {
        let f = next.map_err(|_| changed())?;
        let p = f.path();
        let rel = p.strip_prefix(root).map_err(|_| changed())?;
        let m = p.symlink_metadata()?;
        if m.dev() != dev || !(m.is_dir() || m.is_file() || m.is_symlink()) {
            return Err(invalid(
                "Unmount nested volumes and remove special files before backup",
            ));
        }
        let name = rel.as_os_str().as_encoded_bytes();
        all.update(name);
        all.update(b"\0");
        all.update(&m.ino().to_le_bytes());
        all.update(&m.ctime().to_le_bytes());
        all.update(&m.ctime_nsec().to_le_bytes());
        all.update(&m.mode().to_le_bytes());
        all.update(&m.len().to_le_bytes());
        all.update(&m.mtime().to_le_bytes());
        all.update(&m.mtime_nsec().to_le_bytes());
        if skip.as_ref().is_some_and(|s| rel.starts_with(s)) {
            continue;
        }
        skip = None;
        if excluded.contains(rel) {
            if !m.is_dir() || (copy && fs::read_dir(p)?.next().is_some()) {
                return Err(changed());
            }
            skip = Some(rel.into());
        }
        kept.update(name);
        kept.update(b"\0");
        kept.update(&m.mode().to_le_bytes());
        if m.is_file() {
            size += m.len();
            kept.update(&m.len().to_le_bytes());
            kept.update(&m.mtime().to_le_bytes());
            kept.update(&m.mtime_nsec().to_le_bytes());
        } else if m.is_symlink() {
            kept.update(fs::read_link(p)?.as_os_str().as_encoded_bytes());
            kept.update(b"\0");
        }
    }
    Ok((
        all.finalize().to_hex().to_string(),
        kept.finalize().to_hex().to_string(),
        size,
    ))
}

/// Clone each unaffected subtree directly. Do not clone then delete scratch:
/// even a short-lived extra owner can pin millions of temporary files.
fn copy_tree(
    src: &Path,
    dst: &Path,
    rel: &Path,
    split: &BTreeSet<PathBuf>,
    excluded: &BTreeSet<PathBuf>,
) -> Result<(), WorkspaceError> {
    let m = src.symlink_metadata()?;
    if m.is_symlink() {
        symlink(fs::read_link(src)?, dst)?;
        return Ok(());
    }
    if !split.contains(rel) {
        return Ok(clone_path(src, dst)?);
    }
    if !m.is_dir() {
        return Err(changed());
    }
    fs::create_dir(dst)?;
    if !excluded.contains(rel) {
        for item in fs::read_dir(src)? {
            let item = item?;
            copy_tree(
                &item.path(),
                &dst.join(item.file_name()),
                &rel.join(item.file_name()),
                split,
                excluded,
            )?;
        }
    }
    fs::set_permissions(dst, m.permissions())?;
    fsync_dir(dst)?;
    Ok(())
}

/// Accept a *new* sibling destination on the same APFS volume. Publish by
/// exclusive rename only after both registry integrity and the tree check pass.
pub fn offline_backup(
    source: &Path,
    destination: &Path,
    full: bool,
    keep: BTreeSet<String>,
    confirmation: Option<&str>,
) -> Result<BackupPlan, WorkspaceError> {
    let root = source.canonicalize()?;
    let parent = destination
        .parent()
        .filter(|s| !s.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let name = destination
        .file_name()
        .ok_or_else(|| invalid("Specify a new backup directory"))?;
    let dest = parent.join(name);
    if root.starts_with(&dest)
        || parent.starts_with(&root)
        || dest.symlink_metadata().is_ok()
        || parent.metadata()?.dev() != root.metadata()?.dev()
        || !aetherfs_apfs::is_apfs(&root)?
    {
        return Err(invalid(
            "Use a new location outside the AFS home on the same APFS volume",
        ));
    }
    for d in ["workspaces", "cas"] {
        if !root.join(d).symlink_metadata()?.is_dir() {
            return Err(invalid("Expected an existing AFS home"));
        }
    }
    let lock = root.join(".maintenance.lock");
    if !lock.symlink_metadata()?.is_file() {
        return Err(invalid("Expected an existing maintenance lock"));
    }
    let _guard = try_operation_lock(&lock, true)?;
    let path = root.join("meta.db");
    let db = MetaDb::offline_registry(&path)?;
    let workspaces = policy(&root, &db, full, keep)?;
    let excluded_bytes = workspaces.iter().map(|w| w.excluded_bytes).sum();
    let excluded = workspaces
        .iter()
        .flat_map(|w| w.excluded.iter().cloned())
        .collect::<BTreeSet<_>>();
    let (seal, kept, logical_bytes) = scan(&root, &excluded, false)?;
    let mut plan = BackupPlan {
        destination: dest.clone(),
        schema: db.schema_version()?,
        full,
        workspaces,
        database_hash: hash_file(&path)?,
        logical_bytes,
        excluded_bytes,
        confirmation: None,
        applied: false,
    };
    let token = aetherfs_cas::hash_bytes(&serde_json::to_vec(&(
        "afs-backup-v1",
        &root,
        seal.as_str(),
        &plan,
    ))?);
    if let Some(key) = confirmation {
        if token != key {
            return Err(changed());
        }
    } else {
        plan.confirmation = Some(token);
        return Ok(plan);
    }
    let stage = tempfile::Builder::new()
        .prefix(".afs-offline-")
        .tempdir_in(&parent)?;
    let bundle = stage.path().join(name);
    fs::create_dir(&bundle)?;
    fs::set_permissions(&bundle, stage.path().metadata()?.permissions())?;
    let out = bundle.join("home");
    let split = excluded
        .iter()
        .flat_map(|p| p.ancestors().map(PathBuf::from))
        .collect::<BTreeSet<_>>();
    copy_tree(&root, &out, Path::new(""), &split, &excluded)?;
    if scan(&out, &excluded, true)?.1 != kept
        || hash_file(&out.join("meta.db"))? != plan.database_hash
        || MetaDb::offline_registry(&out.join("meta.db"))?.schema_version()? != plan.schema
        || scan(&root, &excluded, false)?.0 != seal
        || hash_file(&path)? != plan.database_hash
    {
        return Err(changed());
    }
    plan.applied = true;
    let receipt = bundle.join("backup.json");
    fs::write(&receipt, serde_json::to_vec_pretty(&plan)?)?;
    File::open(&receipt)?.sync_all()?;
    fsync_dir(&bundle)?;
    move_child_exclusive(&File::open(stage.path())?, &File::open(&parent)?, name)?;
    fsync_dir(&parent)?;
    Ok(plan)
}
