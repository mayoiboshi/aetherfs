use std::path::Path;

use crate::{
    ApfsError, CompressedBlobStats, TreeUsage, clone_path, compress_file_to_readonly,
    measure_tree_usage, same_volume, volume_id,
};

/// Storage abstraction over filesystem-level clone, compression, and usage primitives.
///
/// `StorageBackend` is the extension point for alternate storage backends
/// (e.g. v2 Linux `FICLONE`/btrfs, Windows ReFS block cloning, or VM overlay volumes).
pub trait StorageBackend {
    /// Clones a file or directory tree from `src` to `dst` without mutating `src` on COW writes.
    fn clone_path(&self, src: &Path, dst: &Path) -> Result<(), ApfsError>;

    /// Returns whether `a` and `b` reside on the same mounted volume.
    fn same_volume(&self, a: &Path, b: &Path) -> Result<bool, ApfsError>;

    /// Identifies the mounted volume hosting `path` as `(f_fsid.val[0], f_fsid.val[1])`.
    fn volume_id(&self, path: &Path) -> Result<(i32, i32), ApfsError>;

    /// Measures logical, allocated, and private storage usage for a tree rooted at `root`.
    fn measure_tree_usage(&self, root: &Path) -> Result<TreeUsage, ApfsError>;

    /// Compresses a file into an immutable (`0o444`) read-only blob at `dst`.
    fn compress_to_readonly_blob(
        &self,
        src: &Path,
        dst: &Path,
    ) -> Result<CompressedBlobStats, ApfsError>;
}

/// macOS APFS implementation of [`StorageBackend`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ApfsBackend;

impl StorageBackend for ApfsBackend {
    fn clone_path(&self, src: &Path, dst: &Path) -> Result<(), ApfsError> {
        clone_path(src, dst)
    }

    fn same_volume(&self, a: &Path, b: &Path) -> Result<bool, ApfsError> {
        same_volume(a, b)
    }

    fn volume_id(&self, path: &Path) -> Result<(i32, i32), ApfsError> {
        volume_id(path)
    }

    fn measure_tree_usage(&self, root: &Path) -> Result<TreeUsage, ApfsError> {
        measure_tree_usage(root)
    }

    fn compress_to_readonly_blob(
        &self,
        src: &Path,
        dst: &Path,
    ) -> Result<CompressedBlobStats, ApfsError> {
        compress_file_to_readonly(src, dst)
    }
}
