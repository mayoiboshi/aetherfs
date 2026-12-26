# aetherfs-apfs

Native macOS APFS primitives and a `StorageBackend` abstraction (`ApfsBackend`).

## Capabilities

- `clone_path`: wraps `libc::clonefile` for files and directories (atomic, `dst` must not exist, `EXDEV` mapped to `ApfsError::CrossVolume`).
- `volume_id` / `same_volume` / `is_apfs`: `statfs` `f_fsid` (`f_fsid.val`) and `f_fstypename == "apfs"`. Non-existent paths resolve via their nearest existing ancestor.
- `private_size`: `getattrlist` with `FSOPT_ATTR_CMN_EXTENDED` (`0x20`) and `ATTR_CMNEXT_PRIVATESIZE` (`0x08`) in `forkattr`, plus `FSOPT_NOFOLLOW`.
  - Return buffer ABI (4-byte aligned): `[0..4]` `u32` length (`12`), `[4..12]` `u64` private bytes with **no** extra padding.
- `is_compressed`: `st_flags & UF_COMPRESSED` (`0x20`).
- `compress_file_to_readonly`: `ditto --hfsCompression --noclone` into a same-directory temp file, `chmod 0o444`, `fsync`, atomic `rename`, and parent-dir `fsync`.
- `measure_tree_usage`: walks without following symlinks and reports logical, allocated, private, and saved bytes plus entry counts.
- `write_metadata_never_index`, `atomic_write_file`, `fsync_dir`, `clone_dir_writable`, `remove_tree_force`.

## Empirically verified APFS behaviors (macOS arm64)

1. **Private extents & COW**
   - Fresh unshared 1 MiB file: `private_size == 1_048_576`.
   - Immediately after `clone_path`: both source and clone report `private_size == 0` (all extents shared).
   - After overwriting the 1 MiB clone: clone reports `private_size == 1_048_576` (and source also becomes exclusive of its extents once COW detaches the clone).
2. **Compressed blobs (`UF_COMPRESSED`)**
   - A 4 MiB text file compresses to `allocated_bytes` around 40 KiB (far below `logical_bytes / 4`) with `UF_COMPRESSED` set.
   - `ATTR_CMNEXT_PRIVATESIZE` reports `0` for `UF_COMPRESSED` blobs even when unshared, because it measures uncompressed data-fork private extents. Use `allocated_bytes` (`st_blocks * 512`) for physical disk usage of compressed blobs; consequently `saved_bytes` (`logical_bytes.saturating_sub(private_bytes)`) is an upper-bound estimate for trees containing compressed blobs.
   - `clonefile` preserves `UF_COMPRESSED` and inherits mode `0o444`. Cloning is still readable normally; to write to a clone of a read-only blob, grant write permission on the clone (e.g. `chmod 0o644`) — APFS then transparently decompresses and performs COW without touching the source blob.
   - Empty files (`0` bytes) compress to `allocated_bytes == 0` with `compressed == false` (no data blocks exist to compress).
