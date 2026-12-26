use std::ffi::CStr;
use std::fs;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::ApfsError;

/// Returns the `(f_fsid.val[0], f_fsid.val[1])` pair of the volume containing `path`.
///
/// When `path` does not exist yet (e.g. a target path about to be created), the nearest
/// existing ancestor is inspected.
pub fn volume_id(path: &Path) -> Result<(i32, i32), ApfsError> {
    let existing = nearest_existing_ancestor(path)?;
    let c_path = std::ffi::CString::new(existing.as_os_str().as_bytes())
        .map_err(|_| ApfsError::InvalidPath(existing.clone(), "path contains NUL byte".into()))?;

    let mut statfs_buf = MaybeUninit::<libc::statfs>::uninit();
    let rc = unsafe { libc::statfs(c_path.as_ptr(), statfs_buf.as_mut_ptr()) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(ApfsError::io(&existing, err));
    }
    // SAFETY: `statfs` succeeded and initialized the buffer.
    let info = unsafe { statfs_buf.assume_init() };
    Ok(fsid_val(&info))
}

/// Returns `true` when `a` and `b` reside on the same mounted volume.
pub fn same_volume(a: &Path, b: &Path) -> Result<bool, ApfsError> {
    Ok(volume_id(a)? == volume_id(b)?)
}

/// Returns `true` when `path` resides on an APFS filesystem (`f_fstypename == "apfs"`).
pub fn is_apfs(path: &Path) -> Result<bool, ApfsError> {
    let existing = nearest_existing_ancestor(path)?;
    let c_path = std::ffi::CString::new(existing.as_os_str().as_bytes())
        .map_err(|_| ApfsError::InvalidPath(existing.clone(), "path contains NUL byte".into()))?;

    let mut statfs_buf = MaybeUninit::<libc::statfs>::uninit();
    let rc = unsafe { libc::statfs(c_path.as_ptr(), statfs_buf.as_mut_ptr()) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(ApfsError::io(&existing, err));
    }
    // SAFETY: `statfs` succeeded and initialized the buffer.
    let info = unsafe { statfs_buf.assume_init() };
    // SAFETY: `f_fstypename` is a NUL-terminated C string filled by `statfs`.
    let fs_type = unsafe { CStr::from_ptr(info.f_fstypename.as_ptr()) };
    Ok(fs_type.to_bytes() == b"apfs")
}

pub(crate) fn nearest_existing_ancestor(path: &Path) -> Result<PathBuf, ApfsError> {
    if path.as_os_str().is_empty() {
        return Err(ApfsError::InvalidPath(
            path.to_path_buf(),
            "empty path".into(),
        ));
    }

    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|err| ApfsError::io(".", err))?
            .join(path)
    };

    let mut current: &Path = &absolute;
    loop {
        match fs::symlink_metadata(current) {
            Ok(_) => return Ok(current.to_path_buf()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => match current.parent() {
                Some(parent) => current = parent,
                None => {
                    return Err(ApfsError::io(
                        &absolute,
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "no existing ancestor found",
                        ),
                    ));
                }
            },
            Err(err) => return Err(ApfsError::io(current, err)),
        }
    }
}

/// Reads `f_fsid.val` (`int32_t[2]` per `<sys/_types/_fsid_t.h>`).
///
/// Recent `libc` releases privatized the `fsid_t` field (`__fsid_val`), while the Darwin
/// ABI remains `#[repr(C)] struct { int32_t val[2]; }` (8 bytes, align 4).
fn fsid_val(info: &libc::statfs) -> (i32, i32) {
    debug_assert_eq!(std::mem::size_of::<libc::fsid_t>(), 8);
    debug_assert_eq!(std::mem::align_of::<libc::fsid_t>(), 4);
    // SAFETY: `fsid_t` is a `repr(C)` wrapper of `[i32; 2]` with identical size and alignment.
    let val: [i32; 2] = unsafe { std::ptr::read((&raw const info.f_fsid).cast::<[i32; 2]>()) };
    (val[0], val[1])
}
