//! APFS storage primitives for AetherFS.
//!
//! This crate wraps native macOS filesystem facilities:
//! - `clonefile(2)` for instant, copy-on-write file and directory clones;
//! - `statfs(2)` for filesystem identity and APFS detection;
//! - `getattrlist(2)` (`ATTR_CMNEXT_PRIVATESIZE`) for private (non-shared) bytes;
//! - `ditto --hfsCompression --noclone` for read-only HFS/APFS compressed blobs;
//! - durable atomic metadata writes and `.metadata_never_index` markers.
//!
//! All operations in this crate are implemented for macOS and require APFS for
//! copy-on-write cloning and private-size accounting.

mod attrs;
mod backend;
mod clone;
mod compress;
mod error;
mod fsutil;
mod identity;
mod usage;
mod volume;

pub use attrs::{is_compressed, private_size};
pub use backend::{ApfsBackend, StorageBackend};
pub use clone::{clone_dir_writable, clone_path, remove_tree_force};
pub use compress::{CompressedBlobStats, compress_file_to_readonly};
pub use error::ApfsError;
pub use fsutil::move_child_exclusive;
pub use identity::{FileIdentity, IdentityMatch};
pub use fsutil::{OperationLock, atomic_write_file, fsync_dir, symlink_with_mode, sync_object, try_operation_lock, write_metadata_never_index};
pub use usage::{TreeUsage, measure_tree_usage};
pub use volume::{is_apfs, same_volume, volume_id};

#[cfg(test)]
mod tests;
