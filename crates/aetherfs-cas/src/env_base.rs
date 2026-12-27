use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use std::path::{Path, PathBuf};

use aetherfs_apfs::{clone_path, fsync_dir, measure_tree_usage};
use serde::{Deserialize, Serialize};

use crate::CasError;
use crate::cas::{CasStore, hash_file, random_hex_suffix};
use crate::db::{EnvBaseRecord, now_rfc3339};
use crate::journal::{JournalEntry, JournalOp, JournalPhase};

/// A lockfile recognized in a repository, with the dependency mount path it governs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedLockfile {
    pub kind: String,
    pub lockfile_path: PathBuf,
    pub mount_relpath: PathBuf,
}

const LOCKFILE_CANDIDATES: [(&str, &str, &str); 4] = [
    ("pnpm", "pnpm-lock.yaml", "node_modules"),
    ("npm", "package-lock.json", "node_modules"),
    ("uv", "uv.lock", ".venv"),
    ("poetry", "poetry.lock", ".venv"),
];

/// Detects a supported lockfile directly inside `repo_dir`.
/// Priority: `pnpm-lock.yaml`, `package-lock.json`, `uv.lock`, `poetry.lock`.
pub fn detect_lockfile(repo_dir: &Path) -> Option<DetectedLockfile> {
    for (kind, file_name, mount_rel) in LOCKFILE_CANDIDATES {
        let candidate = repo_dir.join(file_name);
        if candidate.is_file() {
            return Some(DetectedLockfile {
                kind: kind.to_string(),
                lockfile_path: candidate,
                mount_relpath: PathBuf::from(mount_rel),
            });
        }
    }
    None
}

/// Normalizes a relative mount path into a canonical string key (`node_modules`, `.venv`, etc.).
pub(crate) fn normalize_mount_relpath(rel: &Path) -> Result<String, CasError> {
    let s = rel.to_string_lossy().replace('\\', "/");
    let trimmed = s.trim_start_matches("./").trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.split('/').any(|seg| seg == "..")
    {
        return Err(CasError::InvalidInput(format!(
            "mount_relpath must be a non-empty relative path without `..`: {}",
            rel.display()
        )));
    }
    Ok(trimmed.to_string())
}

// A single seal protects the full tree on reuse. Per-file digests allow a
// snapshot to validate just the referenced files, even after an unmount.
fn manifest(root: &Path) -> Result<BTreeMap<String, String>, CasError> {
    if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(CasError::InvalidInput(format!(
            "invalid env tree {}",
            root.display()
        )));
    }
    let mut files = BTreeMap::new();
    for e in walkdir::WalkDir::new(root).min_depth(1).follow_links(false) {
        let e = e.map_err(|e| CasError::io(root, std::io::Error::other(e)))?;
        let p = e.path();
        let name = p
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .ok_or_else(|| CasError::InvalidInput("non-UTF8 env path".into()))?;
        let meta = p.symlink_metadata().map_err(|e| CasError::io(p, e))?;
        let mode = meta.permissions().mode() & 0o7777;
        let value = if meta.is_file() {
            format!("file:{mode}:{}", hash_file(p)?)
        } else if meta.is_dir() {
            format!("dir:{mode}")
        } else if meta.is_symlink() {
            let target = fs::read_link(p).map_err(|e| CasError::io(p, e))?;
            format!(
                "link:{}",
                blake3::hash(target.as_os_str().as_encoded_bytes())
            )
        } else {
            return Err(CasError::InvalidInput(format!(
                "unsupported env file {name}"
            )));
        };
        files.insert(name.to_owned(), value);
    }
    let seal = crate::hash_bytes(&serde_json::to_vec(&files)?);
    files.insert(String::new(), seal);
    Ok(files)
}

impl CasStore {
    pub fn env_content_hash(&self, id: &str, path: &str) -> Result<String, CasError> {
        self.db.env_signature(id, path)?
            .filter(|s| s.starts_with("file:"))
            .and_then(|s| s.rsplit_once(':').map(|(_, h)| h.to_owned()))
            .ok_or_else(|| CasError::InvalidInput(format!(
                "No verified digest for {id}/{path}. Verify a trusted original with afs env build first.")))
    }

    pub fn verify_env_file(&self, id: &str, path: &str) -> Result<String, CasError> {
        let p = self.env_blob_source_path(id, path);
        let expected = self.env_content_hash(id, path)?;
        if !p.symlink_metadata().is_ok_and(|m| m.is_file()) || hash_file(&p)? != expected {
            return Err(CasError::InvalidInput(format!(
                "dependency content changed: {id}/{path}"
            )));
        }
        Ok(expected)
    }

    fn verify_env_tree(&self, id: &str) -> Result<(), CasError> {
        let seal = self.db.env_signature(id, "")?;
        if seal.is_none() || manifest(&self.home.env_base_tree(id))?.get("") != seal.as_ref() {
            return Err(CasError::InvalidInput(format!(
                "unverified or changed env base {id}. Verify the original with afs env build"
            )));
        }
        Ok(())
    }

    /// Builds (or idempotently reuses) a lockfile dependency base.
    ///
    /// The dependency directory `source_tree_dir` is cloned into `env/<env_id>/tree/`
    /// via APFS `clonefile` (preserving normal modes), staged under `tmp/` and journaled
    /// for crash recovery before an atomic directory rename into `env/<env_id>`.
    pub fn build_env_base(
        &self,
        kind: &str,
        lockfile_path: &Path,
        source_tree_dir: &Path,
        mount_relpath: &Path,
        custom_key: Option<&str>,
    ) -> Result<EnvBaseRecord, CasError> {
        if kind.trim().is_empty() {
            return Err(CasError::InvalidInput("kind must not be empty".into()));
        }
        let mount_norm = normalize_mount_relpath(mount_relpath)?;
        let src_meta =
            fs::metadata(source_tree_dir).map_err(|e| CasError::io(source_tree_dir, e))?;
        if !src_meta.is_dir() {
            return Err(CasError::InvalidInput(format!(
                "source_tree_dir is not a directory: {}",
                source_tree_dir.display()
            )));
        }

        let lockfile_hash = match custom_key {
            Some(key) => blake3::hash(key.as_bytes()).to_hex().to_string(),
            None => hash_file(lockfile_path)?,
        };

        let _maintenance = self.home.maintenance_guard(false)?;
        let identity = format!("{kind}:{lockfile_hash}:{mount_norm}");
        let digest = blake3::hash(identity.as_bytes()).to_hex().to_string();
        let env_id = format!("env-{}", &digest[..16]);
        let base_dir = self.home.env_base_dir(&env_id);
        let final_tree = self.home.env_base_tree(&env_id);
        let lock = self.home.env_dir().join(format!(".{env_id}.lock"));
        let begin = Instant::now();
        let _publisher = loop {
            match aetherfs_apfs::try_operation_lock(&lock, true) {
                Ok(guard) => break guard,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && begin.elapsed() < Duration::from_secs(120) =>
                {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(e) => return Err(CasError::io(&lock, e)),
            }
        };
        if let Some(mut existing) =
            self.db
                .find_env_base_by_key(kind, &lockfile_hash, &mount_norm)?
        {
            if self.db.env_signature(&existing.env_id, "")?.is_none() {
                // Legacy bases have no historical digest. Only seal on an explicit
                // build with an independently supplied matching source tree.
                let stored = manifest(&final_tree)?;
                if source_tree_dir.canonicalize().ok() == final_tree.canonicalize().ok()
                    || stored != manifest(source_tree_dir)?
                {
                    return Err(CasError::InvalidInput(format!(
                        "cannot verify legacy base {env_id}"
                    )));
                }
                self.db.seal_env(&existing, false, &stored)?;
            } else {
                self.verify_env_tree(&existing.env_id)?;
            }
            existing.last_used_at = now_rfc3339();
            self.db
                .touch_env_base(&existing.env_id, &existing.last_used_at)?;
            return Ok(existing);
        }
        if base_dir.symlink_metadata().is_ok() {
            return Err(CasError::InvalidInput(format!(
                "unregistered {env_id}, inspect and run afs repair"
            )));
        }

        let staging = self
            .home
            .tmp_dir()
            .join(format!("env-stage-{env_id}-{}", random_hex_suffix(4)));
        let mut journal = JournalEntry::new(
            JournalOp::EnvBuild,
            format!("envbuild-{env_id}-{}", random_hex_suffix(4)),
        );
        journal.target_path = Some(base_dir.clone());
        journal.detail = Some("sealed-env".into());
        journal.temp_paths = vec![staging.clone()];
        journal.db_table = Some("env_bases".to_string());
        journal.db_row_id = Some(env_id.clone());
        let journals = self.journals()?;
        journals.write(&mut journal)?;

        let build_result = (|| -> Result<EnvBaseRecord, CasError> {
            fs::create_dir_all(&staging).map_err(|e| CasError::io(&staging, e))?;
            let staged_tree = staging.join("tree");
            clone_path(source_tree_dir, &staged_tree)?;
            let entries = manifest(&staged_tree)?;
            let usage = measure_tree_usage(&staged_tree)?;

            journal.phase = JournalPhase::Prepared;
            journals.write(&mut journal)?;

            fs::create_dir_all(self.home.env_dir())
                .map_err(|e| CasError::io(self.home.env_dir(), e))?;
            fs::rename(&staging, &base_dir).map_err(|e| CasError::io(&base_dir, e))?;
            fsync_dir(&self.home.env_dir())?;

            let now = now_rfc3339();
            let record = EnvBaseRecord {
                env_id: env_id.clone(),
                kind: kind.to_string(),
                lockfile_hash: lockfile_hash.clone(),
                mount_relpath: mount_norm.clone(),
                source_lockfile: if lockfile_path.exists() {
                    Some(lockfile_path.to_string_lossy().into_owned())
                } else {
                    None
                },
                logical_bytes: usage.logical_bytes as i64,
                allocated_bytes: usage.allocated_bytes as i64,
                file_count: usage.file_count as i64,
                created_at: now.clone(),
                last_used_at: now,
            };
            self.db.seal_env(&record, true, &entries)?;
            Ok(record)
        })();

        match build_result {
            Ok(record) => {
                journal.phase = JournalPhase::Committed;
                journals.write(&mut journal)?;
                journal.phase = JournalPhase::Completed;
                journals.write(&mut journal)?;
                Ok(record)
            }
            Err(err) => {
                let _ = Self::remove_path_force(&staging);
                // Never erase a final directory or a row on a failed build.
                // A rename may have succeeded. Repair can reconcile it against
                // the transactionally published seal while holding maintenance.
                if !base_dir.exists() {
                    journal.phase = JournalPhase::RolledBack;
                    let _ = journals.write(&mut journal);
                }
                Err(err)
            }
        }
    }

    /// Finds a matching env base for a repository directory based on its lockfile and mount path.
    pub fn find_env_base_for_dir(
        &self,
        repo_dir: &Path,
    ) -> Result<Option<EnvBaseRecord>, CasError> {
        let Some(detected) = detect_lockfile(repo_dir) else {
            return Ok(None);
        };
        let mount_norm = normalize_mount_relpath(&detected.mount_relpath)?;
        let lockfile_hash = hash_file(&detected.lockfile_path)?;
        let found = self
            .db
            .find_env_base_by_key(&detected.kind, &lockfile_hash, &mount_norm)?;
        if let Some(rec) = found {
            if self.home.env_base_tree(&rec.env_id).is_dir() {
                let now = now_rfc3339();
                self.db.touch_env_base(&rec.env_id, &now)?;
                return Ok(Some(EnvBaseRecord {
                    last_used_at: now,
                    ..rec
                }));
            }
        }
        Ok(None)
    }

    /// Mounts an env base into `work_dir.join(mount_relpath)` with a single APFS `clonefile(2)` syscall.
    pub fn mount_env_base(&self, env_id: &str, work_dir: &Path) -> Result<PathBuf, CasError> {
        let record = self
            .db
            .get_env_base(env_id)?
            .ok_or_else(|| CasError::NotFound(format!("env_base {env_id} not found in DB")))?;
        let env_tree = self.home.env_base_tree(env_id);
        if !env_tree.is_dir() {
            return Err(CasError::NotFound(format!(
                "env_base tree missing on disk: {}",
                env_tree.display()
            )));
        }

        self.verify_env_tree(env_id)?;
        let dest = work_dir.join(&record.mount_relpath);
        if dest.exists() || fs::symlink_metadata(&dest).is_ok() {
            return Err(CasError::InvalidInput(format!(
                "mount target already exists: {}",
                dest.display()
            )));
        }
        fs::create_dir_all(work_dir).map_err(|e| CasError::io(work_dir, e))?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| CasError::io(parent, e))?;
        }

        clone_path(&env_tree, &dest)?;
        self.db.touch_env_base(env_id, &now_rfc3339())?;
        Ok(dest)
    }

    pub fn list_env_bases(&self) -> Result<Vec<EnvBaseRecord>, CasError> {
        self.db.list_env_bases()
    }

    /// Reclaims unreferenced `env_bases` (not referenced by any non-removed workspace).
    /// Returns the list of env bases that were (or in dry-run would be) reclaimed.
    pub fn gc_env_bases(&self, apply: bool) -> Result<Vec<EnvBaseRecord>, CasError> {
        let _maint = self.home.maintenance_guard(apply)?;
        let candidates = self.env_gc_candidates()?;
        if !apply {
            return Ok(candidates);
        }
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let journals = self.journals()?;
        let q_root = self
            .home
            .quarantine_dir()
            .join(format!("env-gc-{}", random_hex_suffix(6)));
        let mut journal = JournalEntry::new(
            JournalOp::Gc,
            format!("gc-env-{}", random_hex_suffix(4)),
        );
        journal.target_path = Some(self.home.env_dir());
        journal.quarantine_path = Some(q_root.clone());
        journal.detail = Some("env_bases gc".into());
        journals.write(&mut journal)?;

        let result = (|| -> Result<(), CasError> {
            fs::create_dir_all(&q_root).map_err(|e| CasError::io(&q_root, e))?;
            journal.phase = JournalPhase::Prepared;
            journals.write(&mut journal)?;

            let tx = self.db.unchecked_transaction()?;
            for rec in &candidates {
                let base_dir = self.home.env_base_dir(&rec.env_id);
                if base_dir.exists() {
                    fs::rename(&base_dir, q_root.join(&rec.env_id))
                        .map_err(|e| CasError::io(&base_dir, e))?;
                }
                tx.execute(
                    "DELETE FROM env_bases WHERE env_id = ?1",
                    rusqlite::params![rec.env_id],
                )?;
            }
            tx.commit()?;

            journal.phase = JournalPhase::Committed;
            journals.write(&mut journal)?;
            Self::remove_path_force(&q_root)?;
            fsync_dir(&self.home.quarantine_dir())?;
            journal.phase = JournalPhase::Completed;
            journals.write(&mut journal)?;
            Ok(())
        })();

        if let Err(err) = result {
            if !journal.phase.is_committed() {
                if q_root.exists() {
                    if let Ok(moves) = fs::read_dir(&q_root) {
                        for m in moves.flatten() {
                            let back = self.home.env_dir().join(m.file_name());
                            if !back.exists() {
                                let _ = fs::rename(m.path(), back);
                            }
                        }
                    }
                }
            } else {
                let _ = Self::remove_path_force(&q_root);
            }
            return Err(err);
        }

        Ok(candidates)
    }

    pub(crate) fn env_gc_candidates(&self) -> Result<Vec<EnvBaseRecord>, CasError> {
        let referenced = self.db.referenced_env_ids()?;
        Ok(self
            .db
            .list_env_bases()?
            .into_iter()
            .filter(|r| !referenced.contains(&r.env_id))
            .collect())
    }
}
