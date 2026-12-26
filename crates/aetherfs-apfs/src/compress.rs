use std::fs;
use std::os::macos::fs::MetadataExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{ApfsError, fsync_dir, is_compressed};

/// Result of atomically materializing a read-only compressed blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressedBlobStats {
    /// Logical (uncompressed) byte length of the file (`st_size`).
    pub logical_bytes: u64,
    /// On-disk allocated bytes (`st_blocks * 512`) after compression.
    pub allocated_bytes: u64,
    /// Whether the resulting blob carries `UF_COMPRESSED`.
    ///
    /// Highly compressible non-empty files report `true`. Empty files (0 bytes) have
    /// no data blocks on APFS and report `false` with `allocated_bytes == 0`.
    pub compressed: bool,
}

/// Compresses a single file into `dst` using `ditto --hfsCompression --noclone`, marks it
/// read-only (`0o444`), fsyncs file and parent directory, and atomically renames into place.
///
/// The temporary file is created in the same parent directory as `dst` so `rename` is
/// guaranteed to be atomic on the same volume. If `dst` already exists as a regular file
/// (for example a blob being re-materialized in a content-addressed store), `rename`
/// atomically replaces it; any pre-existing readers holding open handles keep reading
/// their old inode undisturbed. If `dst` is a directory, `InvalidPath` is returned.
pub fn compress_file_to_readonly(
    src: &Path,
    dst: &Path,
) -> Result<CompressedBlobStats, ApfsError> {
    let src_meta = fs::metadata(src)
        .map_err(|err| ApfsError::io_with_context(src, "stat source file", err))?;
    if !src_meta.is_file() {
        return Err(ApfsError::InvalidPath(
            src.to_path_buf(),
            "compression source must be a regular file".into(),
        ));
    }

    if let Ok(dst_meta) = fs::symlink_metadata(dst) {
        if dst_meta.is_dir() {
            return Err(ApfsError::InvalidPath(
                dst.to_path_buf(),
                "destination is an existing directory".into(),
            ));
        }
    }

    let parent = match dst.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    if !parent.is_dir() {
        return Err(ApfsError::InvalidPath(
            parent.clone(),
            "destination parent directory does not exist".into(),
        ));
    }

    let file_name = dst
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "blob".to_string());

    let mut tmp_path = None;
    for attempt in 0..16u32 {
        let nonce = random_u64();
        let candidate = parent.join(format!(
            ".{file_name}.ditto-tmp-{}-{nonce:016x}-{attempt}",
            std::process::id()
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(file) => {
                drop(file);
                tmp_path = Some(candidate);
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(ApfsError::io(&candidate, err)),
        }
    }
    let tmp = tmp_path.ok_or_else(|| {
        ApfsError::InvalidPath(dst.to_path_buf(), "unable to allocate unique temp file".into())
    })?;

    let guard = TempPathGuard::new(tmp.clone());

    // `ditto` overwrites an existing regular destination file cleanly (verified on macOS).
    let output = Command::new("/usr/bin/ditto")
        .arg("--hfsCompression")
        .arg("--noclone")
        .arg(src)
        .arg(&tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| {
            ApfsError::io_with_context(&tmp, "spawn /usr/bin/ditto --hfsCompression", err)
        })?;

    if !output.status.success() {
        return Err(ApfsError::CommandFailed {
            program: format!("/usr/bin/ditto --hfsCompression --noclone {}", src.display()),
            status: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }

    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o444))
        .map_err(|err| ApfsError::io(&tmp, err))?;
    fsync_file(&tmp)?;

    fs::rename(&tmp, dst).map_err(|err| {
        ApfsError::io_with_context(
            dst,
            &format!("atomic rename from {}", tmp.display()),
            err,
        )
    })?;
    guard.defuse();

    fsync_dir(&parent)?;

    let meta = fs::metadata(dst).map_err(|err| ApfsError::io(dst, err))?;
    let compressed = is_compressed(dst)?;
    Ok(CompressedBlobStats {
        logical_bytes: meta.len(),
        allocated_bytes: meta.st_blocks().saturating_mul(512),
        compressed,
    })
}

fn fsync_file(path: &Path) -> Result<(), ApfsError> {
    let file = fs::File::open(path).map_err(|err| ApfsError::io(path, err))?;
    file.sync_all().map_err(|err| ApfsError::io(path, err))
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
    );
    hasher.finish()
}

struct TempPathGuard {
    path: std::cell::RefCell<Option<PathBuf>>,
}

impl TempPathGuard {
    fn new(path: PathBuf) -> Self {
        Self {
            path: std::cell::RefCell::new(Some(path)),
        }
    }

    fn defuse(self) {
        self.path.borrow_mut().take();
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.borrow_mut().take() {
            let _ = fs::remove_file(path);
        }
    }
}
