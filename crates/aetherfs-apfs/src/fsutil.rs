use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::Path;

use crate::ApfsError;

/// Move exactly one directory entry between two already opened directories.
/// RENAME_EXCL also prevents a rollback from replacing a newly created file.
pub fn move_child_exclusive(
    from: &fs::File,
    to: &fs::File,
    name: &std::ffi::OsStr,
) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    if Path::new(name).file_name() != Some(name) {
        return Err(std::io::Error::other("expected a single child name"));
    }
    let name = std::ffi::CString::new(name.as_bytes())?;
    // SAFETY: both descriptors and the nul-terminated name outlive the call.
    let rc = unsafe {
        libc::renameatx_np(
            from.as_raw_fd(),
            name.as_ptr(),
            to.as_raw_fd(),
            name.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Darwin applies the process umask to newly created symlinks. Restore the
/// link inode's saved mode without following the target or changing umask.
pub fn symlink_with_mode(target: &Path, link: &Path, mode: u32) -> std::io::Result<()> {
    symlink(target, link)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_SYMLINK | libc::O_NONBLOCK)
        .open(link)?;
    let meta = file.metadata()?;
    if !meta.is_symlink() {
        return Err(std::io::Error::other("expected a symbolic link"));
    }
    let saved = mode & 0o7777;
    if meta.permissions().mode() & 0o7777 != saved {
        // A path-based set_permissions would chmod the target.
        file.set_permissions(fs::Permissions::from_mode(saved))?;
    }
    Ok(())
}

/// Creates the Spotlight exclusion marker `.metadata_never_index` inside `dir`.
pub fn write_metadata_never_index(dir: &Path) -> Result<(), ApfsError> {
    if !dir.is_dir() {
        return Err(ApfsError::InvalidPath(
            dir.to_path_buf(),
            "directory does not exist or is not a directory".into(),
        ));
    }
    let marker = dir.join(".metadata_never_index");
    atomic_write_file(&marker, b"")?;
    fsync_dir(dir)?;
    Ok(())
}

/// Atomically writes `bytes` to `path` via a temporary file in the same directory,
/// `sync_all()`, `rename()`, and `fsync_dir(parent)`.
pub fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), ApfsError> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    if !parent.is_dir() {
        return Err(ApfsError::InvalidPath(
            parent,
            "parent directory does not exist".into(),
        ));
    }

    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());

    let tmp = parent.join(format!(
        ".{file_name}.atomic-{}-{:016x}",
        std::process::id(),
        monotonic_nonce()
    ));

    let result = (|| -> Result<(), ApfsError> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&tmp)
            .map_err(|err| ApfsError::io(&tmp, err))?;
        file.write_all(bytes)
            .map_err(|err| ApfsError::io(&tmp, err))?;
        file.sync_all().map_err(|err| ApfsError::io(&tmp, err))?;
        drop(file);

        fs::rename(&tmp, path).map_err(|err| {
            ApfsError::io_with_context(path, &format!("rename from {}", tmp.display()), err)
        })?;
        fsync_dir(&parent)?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Flush a COW object without repeating the device-wide cache barrier for every file.
/// The caller completes the batch with sync_all before publishing its manifest.
pub fn sync_object(file: &fs::File, path: &Path) -> Result<(), ApfsError> {
    use std::os::fd::AsRawFd;
    // The borrowed file keeps this descriptor open for the duration of fsync.
    if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
        return Err(ApfsError::io(path, std::io::Error::last_os_error()));
    }
    Ok(())
}

/// Flushes filesystem metadata for `dir` to stable storage via `fsync(2)`.
pub fn fsync_dir(dir: &Path) -> Result<(), ApfsError> {
    let c_dir = std::ffi::CString::new(dir.as_os_str().as_bytes()).map_err(|_| {
        ApfsError::InvalidPath(dir.to_path_buf(), "directory path contains NUL byte".into())
    })?;
    let fd = unsafe { libc::open(c_dir.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY) };
    if fd < 0 {
        return Err(ApfsError::io(
            dir,
            std::io::Error::last_os_error(),
        ));
    }
    let rc = unsafe { libc::fsync(fd) };
    let saved = std::io::Error::last_os_error();
    unsafe { libc::close(fd) };
    if rc != 0 {
        return Err(ApfsError::io_with_context(dir, "fsync directory", saved));
    }
    Ok(())
}

#[derive(Debug)]
pub struct OperationLock(fs::File);

impl Drop for OperationLock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        // Explicitly release even if a concurrent fork still holds a duplicate until exec.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN); }
    }
}

pub fn try_operation_lock(path: &Path, exclusive: bool) -> std::io::Result<OperationLock> {
    use std::os::fd::AsRawFd;
    let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)?;
    let mode = if exclusive { libc::LOCK_EX } else { libc::LOCK_SH };
    // file owns the descriptor until the end of the caller's critical section.
    if unsafe { libc::flock(file.as_raw_fd(), mode | libc::LOCK_NB) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(OperationLock(file))
}

fn monotonic_nonce() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(counter);
    hasher.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
    );
    hasher.finish()
}
