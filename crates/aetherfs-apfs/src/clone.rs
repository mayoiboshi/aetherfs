use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::ApfsError;

/// Clones a regular file or an entire directory tree from `src` to `dst` using `clonefile(2)`.
///
/// `clonefile` is atomic and fails if `dst` already exists. Cross-volume requests
/// (`EXDEV`) are surfaced as [`ApfsError::CrossVolume`].
pub fn clone_path(src: &Path, dst: &Path) -> Result<(), ApfsError> {
    let src_meta = fs::metadata(src).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ApfsError::InvalidPath(src.to_path_buf(), "source does not exist".into())
        } else {
            ApfsError::io(src, err)
        }
    })?;
    if !src_meta.is_file() && !src_meta.is_dir() {
        return Err(ApfsError::InvalidPath(
            src.to_path_buf(),
            "source must be a regular file or directory".into(),
        ));
    }

    match fs::symlink_metadata(dst) {
        Ok(_) => {
            return Err(ApfsError::InvalidPath(
                dst.to_path_buf(),
                "destination already exists (clonefile requires a non-existent destination)".into(),
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(ApfsError::io(dst, err)),
    }

    let c_src = std::ffi::CString::new(src.as_os_str().as_bytes())
        .map_err(|_| ApfsError::InvalidPath(src.to_path_buf(), "source path contains NUL byte".into()))?;
    let c_dst = std::ffi::CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| ApfsError::InvalidPath(dst.to_path_buf(), "destination path contains NUL byte".into()))?;

    // SAFETY: both pointers are valid NUL-terminated C strings; flags = 0 requests standard clone.
    let rc = unsafe { libc::clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) };
    if rc == 0 {
        return Ok(());
    }

    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(code) if code == libc::EXDEV => Err(ApfsError::CrossVolume {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
        }),
        Some(code) if code == libc::EEXIST => Err(ApfsError::InvalidPath(
            dst.to_path_buf(),
            "destination already exists (clonefile race)".into(),
        )),
        Some(code) if code == libc::ENOTSUP || code == libc::EOPNOTSUPP => Err(ApfsError::NotSupported(
            format!(
                "clonefile not supported from {} to {}: {err}",
                src.display(),
                dst.display()
            ),
        )),
        _ => Err(ApfsError::io_with_context(
            dst,
            &format!("clonefile from {}", src.display()),
            err,
        )),
    }
}

/// Clones `src` into `dst` via `clonefile(2)` and ensures `dst` (and its immediate root)
/// is writable so callers can modify the cloned tree root or replace entries inside it.
///
/// Subtree entries remain copy-on-write clones; files with restrictive modes are not
/// blanket-chmodded recursively (use [`remove_tree_force`] when deleting quarantines).
pub fn clone_dir_writable(src: &Path, dst: &Path) -> Result<(), ApfsError> {
    let meta = fs::metadata(src)
        .map_err(|err| ApfsError::io_with_context(src, "stat source directory", err))?;
    if !meta.is_dir() {
        return Err(ApfsError::InvalidPath(
            src.to_path_buf(),
            "source is not a directory".into(),
        ));
    }

    clone_path(src, dst)?;

    let dst_meta = fs::metadata(dst).map_err(|err| ApfsError::io(dst, err))?;
    let mut mode = dst_meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        mode |= 0o700;
        fs::set_permissions(dst, fs::Permissions::from_mode(mode))
            .map_err(|err| ApfsError::io(dst, err))?;
    }
    Ok(())
}

/// Recursively removes files and directories, restoring owner write/search permissions
/// on read-only directories first so quarantine/temp trees (`0o444` blobs, `0o555` dirs)
/// can be deleted. Symbolic links are unlinked and never followed.
pub fn remove_tree_force(path: &Path) -> Result<(), ApfsError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(ApfsError::io(path, err)),
    };

    if meta.file_type().is_symlink() || !meta.is_dir() {
        if !meta.is_symlink() && meta.permissions().readonly() {
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o200);
            let _ = fs::set_permissions(path, perms);
        }
        return fs::remove_file(path).map_err(|err| ApfsError::io(path, err));
    }

    // Ensure the directory itself is searchable and writable before enumerating children.
    let mode = meta.permissions().mode() | 0o700;
    if meta.permissions().mode() & 0o700 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|err| ApfsError::io(path, err))?;
    }

    let entries = fs::read_dir(path).map_err(|err| ApfsError::io(path, err))?;
    for entry in entries {
        let entry = entry.map_err(|err| ApfsError::io(path, err))?;
        remove_tree_force(&entry.path())?;
    }

    fs::remove_dir(path).map_err(|err| ApfsError::io(path, err))
}
