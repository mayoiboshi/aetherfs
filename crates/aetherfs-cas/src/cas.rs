use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use aetherfs_apfs::{ApfsError, clone_path, compress_file_to_readonly, remove_tree_force};
use rand::RngCore;

use crate::db::{BlobRecord, MetaDb, now_rfc3339};
use crate::home::AetherHome;
use crate::journal::{JournalStore, RepairReport, repair_with_db};
use crate::CasError;

/// Computes the BLAKE3 hex digest of `bytes`.
pub fn hash_bytes(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Streams `src` through BLAKE3 and returns its hex digest.
pub fn hash_file(src: &Path) -> Result<String, CasError> {
    let mut file = fs::File::open(src).map_err(|e| CasError::io(src, e))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| CasError::io(src, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Validates a canonical 64-character lowercase hex BLAKE3 hash.
pub fn validate_hash(hash: &str) -> Result<(), CasError> {
    if hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err(CasError::InvalidHash(hash.to_string()))
    }
}

/// Parses an immutable `env:<env_id>:<subpath>` reference to a file inside an `env_base` tree.
/// Returns `None` if `hash` is not an `env:` reference or is malformed/unsafe.
pub fn parse_env_blob_ref(hash: &str) -> Option<(String, String)> {
    let rest = hash.strip_prefix("env:")?;
    let (env_id, subpath) = rest.split_once(':')?;
    if env_id.is_empty()
        || env_id.contains('/')
        || env_id.contains('\\')
        || env_id.contains("..")
        || subpath.is_empty()
        || subpath.starts_with('/')
        || subpath.contains('\\')
        || subpath.contains('\0')
        || subpath.split('/').any(|seg| seg.is_empty() || seg == ".." || seg == ".")
    {
        return None;
    }
    Some((env_id.to_string(), subpath.to_string()))
}

pub(crate) fn random_hex_suffix(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// Content-addressed blob store backed by compressed read-only APFS blobs + SQLite metadata.
#[derive(Debug)]
pub struct CasStore {
    pub(crate) home: AetherHome,
    pub(crate) db: MetaDb,
}

impl CasStore {
    /// Opens a CAS store under `home` using `home.meta_db_path()`.
    pub fn open(home: AetherHome) -> Result<Self, CasError> {
        let db = MetaDb::open(&home.meta_db_path())?;
        Ok(Self { home, db })
    }

    /// Creates a CAS store with an explicitly provided `MetaDb` (useful for tests or custom DB paths).
    pub fn with_db(home: AetherHome, db: MetaDb) -> Self {
        Self { home, db }
    }

    pub fn for_managed_request(mut self, session_id: &str) -> Self {
        self.db.set_request_session(session_id);
        self
    }

    pub fn home(&self) -> &AetherHome {
        &self.home
    }

    pub fn db(&self) -> &MetaDb {
        &self.db
    }

    pub fn journals(&self) -> Result<JournalStore, CasError> {
        JournalStore::for_home(&self.home)
    }

    /// Path of a blob in the CAS tree (`cas/<first 2 hex>/<full hash>`).
    pub fn blob_path(&self, hash: &str) -> PathBuf {
        if hash.len() >= 2 {
            self.home.cas_dir().join(&hash[..2]).join(hash)
        } else {
            self.home.cas_dir().join(hash)
        }
    }

    /// Stores `src` as a compressed read-only blob, deduplicating by BLAKE3 hash.
    pub fn put_file(&self, src: &Path) -> Result<BlobRecord, CasError> {
        self.store_file(src, true, None)
    }

    /// Hot checkpoints already have a stable COW source, so keep its extents shared.
    pub fn put_snapshot_file(&self, src: &Path) -> Result<BlobRecord, CasError> {
        self.store_file(src, false, None)
    }

    /// The caller keeps a shared maintenance lease until committing the
    /// returned rows. Interrupted captures leave only unreferenced CAS files.
    pub fn stage_snapshot_file(
        &self,
        path: &Path,
        pending: &mut std::collections::HashMap<String, BlobRecord>,
    ) -> Result<String, CasError> {
        Ok(self.store_file(path, false, Some(pending))?.hash)
    }

    fn store_file(
        &self,
        src: &Path,
        compress: bool,
        pending: Option<&mut std::collections::HashMap<String, BlobRecord>>,
    ) -> Result<BlobRecord, CasError> {
        let meta = fs::metadata(src).map_err(|e| CasError::io(src, e))?;
        if !meta.is_file() {
            return Err(CasError::InvalidInput(format!(
                "put_file expects a regular file, got {}",
                src.display()
            )));
        }

        let hash = hash_file(src)?;
        if let Some(record) = pending.as_ref().and_then(|m| m.get(&hash)) {
            return Ok(record.clone());
        }
        let record_blob = |record: &BlobRecord| -> Result<(), CasError> {
            if let Some(rows) = pending {
                rows.insert(record.hash.clone(), record.clone());
                Ok(())
            } else {
                self.db.insert_blob(record)
            }
        };
        let final_path = self.blob_path(&hash);

        let existing_db = self.db.get_blob(&hash)?;
        if final_path.is_file() {
            if let Some(rec) = existing_db {
                return Ok(rec);
            }
            if hash_file(&final_path)? != hash {
                return Err(CasError::InvalidInput(format!(
                    "corrupt unindexed blob {hash}"
                )));
            }
            // File exists on disk but DB row is missing (e.g. interrupted earlier write): refresh stats & record.
            let st = fs::metadata(&final_path).map_err(|e| CasError::io(&final_path, e))?;
            use std::os::macos::fs::MetadataExt;
            let compressed = aetherfs_apfs::is_compressed(&final_path)?;
            let rec = BlobRecord {
                hash: hash.clone(),
                logical_bytes: st.len() as i64,
                allocated_bytes: (st.st_blocks() * 512) as i64,
                compressed,
                created_at: now_rfc3339(),
            };
            record_blob(&rec)?;
            return Ok(rec);
        }

        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent).map_err(|e| CasError::io(parent, e))?;
        }

        let (logical_bytes, allocated_bytes, compressed) = if compress {
            let stats = compress_file_to_readonly(src, &final_path)?;
            (stats.logical_bytes, stats.allocated_bytes, stats.compressed)
        } else {
            use std::os::macos::fs::MetadataExt;
            let tmp = final_path.with_extension(random_hex_suffix(8));
            clone_path(src, &tmp)?;
            let result = (|| {
                fs::set_permissions(&tmp, fs::Permissions::from_mode(0o444))
                    .map_err(|e| CasError::io(&tmp, e))?;
                let file = fs::File::open(&tmp).map_err(|e| CasError::io(&tmp, e))?;
                aetherfs_apfs::sync_object(&file, &tmp)?;
                let meta = file.metadata().map_err(|e| CasError::io(&tmp, e))?;
                let compressed = aetherfs_apfs::is_compressed(&tmp)?;
                fs::rename(&tmp, &final_path).map_err(|e| CasError::io(&final_path, e))?;
                aetherfs_apfs::fsync_dir(final_path.parent().unwrap())?;
                Ok::<_, CasError>((meta.len(), meta.st_blocks() * 512, compressed))
            })();
            if result.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            result?
        };
        let rec = BlobRecord {
            hash: hash.clone(),
            logical_bytes: logical_bytes as i64,
            allocated_bytes: allocated_bytes as i64,
            compressed,
            created_at: existing_db
                .map(|r| r.created_at)
                .unwrap_or_else(now_rfc3339),
        };
        record_blob(&rec)?;
        Ok(rec)
    }

    /// Stores an in-memory byte slice as a compressed blob.
    pub fn put_bytes(&self, bytes: &[u8]) -> Result<BlobRecord, CasError> {
        let hash = hash_bytes(bytes);
        let final_path = self.blob_path(&hash);
        if final_path.is_file() {
            if let Some(rec) = self.db.get_blob(&hash)? {
                return Ok(rec);
            }
        }

        let tmp_path = self
            .home
            .tmp_dir()
            .join(format!("put-bytes-{}.tmp", random_hex_suffix(8)));
        fs::write(&tmp_path, bytes).map_err(|e| CasError::io(&tmp_path, e))?;
        let result = self.put_file(&tmp_path);
        let _ = fs::remove_file(&tmp_path);
        result
    }

    /// Materializes a CAS blob to `dst` via APFS `clonefile(2)` and sets `mode` on `dst`.
    ///
    /// Cross-volume requests are rejected (`CasError::CrossVolume` / `Apfs(CrossVolume)`);
    /// use [`Self::materialize_blob_with_options`] with `allow_cross_volume_copy = true` to opt
    /// into a regular file copy fallback.
    pub fn materialize_blob(&self, hash: &str, dst: &Path, mode: u32) -> Result<(), CasError> {
        self.materialize_blob_with_options(hash, dst, mode, false)
    }

    /// Same as [`Self::materialize_blob`], with explicit opt-in to cross-volume copy fallback.
    pub fn materialize_blob_with_options(
        &self,
        hash: &str,
        dst: &Path,
        mode: u32,
        allow_cross_volume_copy: bool,
    ) -> Result<(), CasError> {
        validate_hash(hash)?;
        let src = self.blob_path(hash);
        if !src.is_file() {
            return Err(CasError::NotFound(format!("blob {hash} not found in CAS")));
        }
        if fs::symlink_metadata(dst).is_ok() {
            return Err(CasError::InvalidInput(format!(
                "destination already exists: {}",
                dst.display()
            )));
        }
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| CasError::io(parent, e))?;
            }
        }

        match clone_path(&src, dst) {
            Ok(()) => {}
            Err(ApfsError::CrossVolume { .. }) if allow_cross_volume_copy => {
                fs::copy(&src, dst).map_err(|e| CasError::io(dst, e))?;
            }
            Err(ApfsError::CrossVolume { src, dst }) => {
                return Err(CasError::CrossVolume { src, dst });
            }
            Err(err) => return Err(CasError::Apfs(err)),
        }

        fs::set_permissions(dst, fs::Permissions::from_mode(mode & 0o7777))
            .map_err(|e| CasError::io(dst, e))?;
        Ok(())
    }

    /// Reads a blob's uncompressed bytes back (APFS transparently decompresses `UF_COMPRESSED`).
    /// Also supports immutable `env:<env_id>:<subpath>` references into `env/<env_id>/tree/`.
    pub fn read_blob_bytes(&self, hash: &str) -> Result<Vec<u8>, CasError> {
        if hash.starts_with("env:") {
            let (env_id, subpath) =
                parse_env_blob_ref(hash).ok_or_else(|| CasError::InvalidHash(hash.to_string()))?;
            let path = self.env_blob_source_path(&env_id, &subpath);
            let bytes = fs::read(&path).map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    CasError::NotFound(format!(
                        "env base file {} not found at {}",
                        hash,
                        path.display()
                    ))
                } else {
                    CasError::io(&path, e)
                }
            })?;
            if hash_bytes(&bytes) != self.env_content_hash(&env_id, &subpath)? {
                return Err(CasError::InvalidInput(format!(
                    "dependency content changed: {hash}"
                )));
            }
            return Ok(bytes);
        }
        validate_hash(hash)?;
        let path = self.blob_path(hash);
        fs::read(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                CasError::NotFound(format!("blob {hash} not found at {}", path.display()))
            } else {
                CasError::io(&path, e)
            }
        })
    }

    /// Canonical path inside `env/<env_id>/tree/<subpath>` for a parsed `env:` reference.
    pub fn env_blob_source_path(&self, env_id: &str, subpath: &str) -> PathBuf {
        self.home.env_base_tree(env_id).join(subpath)
    }

    /// Runs crash recovery over all unfinished journals, cleaning partial DB rows,
    /// restoring quarantined targets, and removing stale `tmp/` entries.
    pub fn repair(&self) -> Result<RepairReport, CasError> {
        let store = self.journals()?;
        repair_with_db(&self.home, Some(&self.db), &store)
    }

    pub(crate) fn remove_path_force(path: &Path) -> Result<(), CasError> {
        match fs::symlink_metadata(path) {
            Ok(_) => remove_tree_force(path).map_err(CasError::from),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(CasError::io(path, e)),
        }
    }
}
