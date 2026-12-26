use std::os::unix::ffi::OsStrExt;
use std::os::macos::fs::MetadataExt;
use std::path::Path;

use crate::{ApfsError, is_apfs};

const FSOPT_NOFOLLOW: u32 = 0x0000_0001;
const FSOPT_ATTR_CMN_EXTENDED: u32 = 0x0000_0020;
const ATTR_CMNEXT_PRIVATESIZE: u32 = 0x0000_0008;

/// Returns the private (non-shared) data size in bytes for `path` via `getattrlist(2)`.
///
/// Uses `FSOPT_ATTR_CMN_EXTENDED` with `ATTR_CMNEXT_PRIVATESIZE` in `forkattr` and
/// `FSOPT_NOFOLLOW` so symlinks are inspected rather than followed.
///
/// ABI layout (`sys/attr.h`, `getattrlist(2)`):
/// attribute values are aligned to 4-byte boundaries, so with only
/// `ATTR_CMNEXT_PRIVATESIZE` requested the buffer is:
/// `[0..4]` `u32` total byte length (including the length field itself), followed
/// immediately at `[4..12]` by the 8-byte `off_t` (`u64`) private size with no extra padding.
///
/// Observed on macOS APFS (see crate tests):
/// - A freshly written unshared file reports its full data size (1 MiB -> ~1,048,576).
/// - Immediately after `clone_path`, both the source and clone share extents and report
///   `private_size == 0` (they share every extent; private bytes count non-shared blocks).
/// - Overwriting the clone breaks sharing (COW): the clone allocates private blocks
///   (`private_size >= 1_000_000` for a 1 MiB overwrite), and once those extents are no
///   longer shared with the clone, the source's extents are exclusive to it as well.
/// - Compressed files (`UF_COMPRESSED`) report `private_size == 0` on APFS because
///   `ATTR_CMNEXT_PRIVATESIZE` accounts uncompressed data-fork extents rather than the
///   compressed physical blocks; use `allocated_bytes` (`st_blocks * 512`) for the true
///   on-disk footprint of compressed blobs.
pub fn private_size(path: &Path) -> Result<Option<u64>, ApfsError> {
    if !is_apfs(path)? {
        return Ok(None);
    }

    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        ApfsError::InvalidPath(path.to_path_buf(), "path contains NUL byte".into())
    })?;

    let mut attr_list = libc::attrlist {
        bitmapcount: 5, // ATTR_BIT_MAP_COUNT
        reserved: 0,
        commonattr: 0,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: ATTR_CMNEXT_PRIVATESIZE,
    };

    // 12 bytes is the exact payload; pass a larger 4-byte-aligned buffer to be defensive.
    let mut buf = [0u8; 64];
    let options = FSOPT_ATTR_CMN_EXTENDED | FSOPT_NOFOLLOW;
    let rc = unsafe {
        libc::getattrlist(
            c_path.as_ptr(),
            (&raw mut attr_list).cast(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            options,
        )
    };

    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(code) if code == libc::ENOTSUP || code == libc::EOPNOTSUPP => {
                Ok(None)
            }
            _ => Err(ApfsError::io_with_context(
                path,
                "getattrlist(ATTR_CMNEXT_PRIVATESIZE)",
                err,
            )),
        };
    }

    parse_private_size_buffer(&buf, path)
}

pub(crate) fn parse_private_size_buffer(buf: &[u8], path: &Path) -> Result<Option<u64>, ApfsError> {
    if buf.len() < 12 {
        return Err(ApfsError::InvalidPath(
            path.to_path_buf(),
            "getattrlist buffer smaller than 12-byte header + private_size".into(),
        ));
    }

    // CRITICAL: no padding between u32 length and u64 private_size (4-byte alignment only).
    let length = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if length < 12 || length > buf.len() {
        return Err(ApfsError::InvalidPath(
            path.to_path_buf(),
            format!("unexpected getattrlist length {length} (expected 12..={})", buf.len()),
        ));
    }

    let private = u64::from_ne_bytes([
        buf[4], buf[5], buf[6], buf[7], buf[8], buf[9], buf[10], buf[11],
    ]);
    Ok(Some(private))
}

/// Returns whether `path` has the `UF_COMPRESSED` flag (`st_flags & UF_COMPRESSED != 0`).
pub fn is_compressed(path: &Path) -> Result<bool, ApfsError> {
    let meta = std::fs::symlink_metadata(path).map_err(|err| ApfsError::io(path, err))?;
    Ok(meta.st_flags() & libc::UF_COMPRESSED != 0)
}
