use std::fs;
use std::os::macos::fs::MetadataExt;
use std::path::Path;

use crate::{ApfsError, private_size};

/// Aggregate storage usage for a filesystem tree.
///
/// Accounting conventions:
/// - `logical_bytes`: sum of `len()` over regular files (symlinks and directory metadata excluded).
/// - `allocated_bytes`: sum of `st_blocks * 512` over all visited entries.
/// - `private_bytes`: sum of `ATTR_CMNEXT_PRIVATESIZE` over regular files (`None` if unsupported).
/// - `saved_bytes`: `logical_bytes.saturating_sub(private_bytes)` when `private_bytes <= logical_bytes`,
///   otherwise `0`.
///
/// Note on APFS private size vs compressed blobs: on macOS APFS, `ATTR_CMNEXT_PRIVATESIZE`
/// reports unshared *uncompressed data fork extent* bytes. Cloned files that share all
/// extents report `0`; compressed (`UF_COMPRESSED`) blobs also report `0` for `private_size`
/// even when they occupy their own physical blocks — `allocated_bytes` is the authoritative
/// physical on-disk footprint for compressed blobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeUsage {
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub private_bytes: Option<u64>,
    pub saved_bytes: Option<u64>,
    pub file_count: u64,
    pub dir_count: u64,
    pub symlink_count: u64,
}

/// Walks `root` without following symbolic links and measures storage usage.
///
/// `dir_count` includes `root` itself when `root` is a directory.
pub fn measure_tree_usage(root: &Path) -> Result<TreeUsage, ApfsError> {
    fs::symlink_metadata(root).map_err(|err| ApfsError::io(root, err))?;

    let mut usage = TreeUsage {
        logical_bytes: 0,
        allocated_bytes: 0,
        private_bytes: Some(0),
        saved_bytes: None,
        file_count: 0,
        dir_count: 0,
        symlink_count: 0,
    };

    let mut private_sum: u64 = 0;
    let mut private_complete = true;

    let walker = walkdir::WalkDir::new(root)
        .follow_links(false)
        .follow_root_links(false)
        .into_iter();

    for entry in walker {
        let entry = entry.map_err(|err| {
            let path = err
                .path()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| root.to_path_buf());
            ApfsError::io(path, err.into_io_error().unwrap_or_else(|| {
                std::io::Error::other("walkdir error")
            }))
        })?;
        let meta = entry
            .path()
            .symlink_metadata()
            .map_err(|err| ApfsError::io(entry.path(), err))?;
        let ft = meta.file_type();

        usage.allocated_bytes = usage
            .allocated_bytes
            .saturating_add(meta.st_blocks().saturating_mul(512));

        if ft.is_symlink() {
            usage.symlink_count = usage.symlink_count.saturating_add(1);
            continue;
        }

        if ft.is_dir() {
            usage.dir_count = usage.dir_count.saturating_add(1);
            continue;
        }

        if ft.is_file() {
            usage.file_count = usage.file_count.saturating_add(1);
            usage.logical_bytes = usage.logical_bytes.saturating_add(meta.len());
            match private_size(entry.path())? {
                Some(p) => private_sum = private_sum.saturating_add(p),
                None => private_complete = false,
            }
        }
    }

    usage.private_bytes = if private_complete {
        Some(private_sum)
    } else {
        None
    };
    usage.saved_bytes = usage.private_bytes.map(|private| {
        if private <= usage.logical_bytes {
            usage.logical_bytes - private
        } else {
            0
        }
    });

    Ok(usage)
}
