use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::{
    ApfsBackend, ApfsError, StorageBackend, atomic_write_file, clone_dir_writable, clone_path,
    compress_file_to_readonly, fsync_dir, is_apfs, is_compressed, measure_tree_usage, private_size,
    remove_tree_force, same_volume, volume_id, write_metadata_never_index,
};

fn apfs_tempdir() -> TempDir {
    // Prefer TMPDIR on the data volume; macOS /tmp is a firmlink to /private/var (same APFS).
    let dir = tempfile::tempdir().expect("create temp dir");
    assert!(
        is_apfs(dir.path()).expect("statfs is_apfs"),
        "temp dir {} must reside on APFS",
        dir.path().display()
    );
    dir
}

fn write_patterned_file(path: &Path, seed_byte: u8, len: usize) {
    let mut file = fs::File::create(path).expect("create file");
    let mut block = vec![0u8; 64 * 1024];
    let mut offset = 0usize;
    while offset < len {
        for (i, b) in block.iter_mut().enumerate() {
            *b = seed_byte.wrapping_add(((offset + i) / 64) as u8);
        }
        let n = (len - offset).min(block.len());
        file.write_all(&block[..n]).expect("write block");
        offset += n;
    }
    file.sync_all().expect("fsync file");
}

#[test]
fn volume_and_apfs_detection_work() {
    let tmp = apfs_tempdir();
    let a = tmp.path().join("a");
    let b = tmp.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();

    assert!(is_apfs(tmp.path()).unwrap());
    assert!(is_apfs(&a).unwrap());
    assert!(same_volume(&a, &b).unwrap());
    assert_eq!(volume_id(&a).unwrap(), volume_id(&b).unwrap());

    // Non-existent target path resolves volume via nearest existing ancestor.
    let not_yet_created = a.join("nested/does/not/exist/blob.bin");
    assert!(same_volume(&a, &not_yet_created).unwrap());
    assert_eq!(volume_id(&a).unwrap(), volume_id(&not_yet_created).unwrap());

    let data_root = Path::new("/System/Volumes/Data");
    if data_root.exists() {
        assert!(same_volume(tmp.path(), data_root).unwrap());
    }
}

#[test]
fn cross_volume_clone_returns_cross_volume_error() {
    let tmp = apfs_tempdir();
    let src = tmp.path().join("cross_src.bin");
    fs::write(&src, b"cross volume payload").unwrap();

    // /System/Volumes/VM is a distinct APFS volume from /System/Volumes/Data on macOS.
    let vm_root = Path::new("/System/Volumes/VM");
    if vm_root.is_dir() && !same_volume(tmp.path(), vm_root).unwrap() {
        assert!(is_apfs(vm_root).unwrap());
        let dst_on_vm = vm_root.join(format!("afs-cross-test-{}", std::process::id()));
        assert!(!dst_on_vm.exists());
        let err = clone_path(&src, &dst_on_vm).expect_err("cross-volume clone must fail");
        assert!(
            matches!(err, ApfsError::CrossVolume { src: ref err_src, dst: ref err_dst } if err_src == &src && err_dst == &dst_on_vm),
            "expected CrossVolume, got {err:?}"
        );
        assert!(!dst_on_vm.exists());
    }
}

#[test]
fn clone_file_and_directory_are_cow_isolated() {
    let tmp = apfs_tempdir();
    let src_file = tmp.path().join("source.txt");
    fs::write(&src_file, b"original contents\n").unwrap();

    let clone_file = tmp.path().join("clone.txt");
    clone_path(&src_file, &clone_file).unwrap();
    assert_eq!(fs::read(&clone_file).unwrap(), b"original contents\n".to_vec());

    fs::write(&clone_file, b"mutated clone!\n").unwrap();
    assert_eq!(fs::read(&src_file).unwrap(), b"original contents\n");
    assert_eq!(fs::read(&clone_file).unwrap(), b"mutated clone!\n");

    let err = clone_path(&src_file, &clone_file).expect_err("dst already exists");
    assert!(matches!(err, ApfsError::InvalidPath(_, _)), "got {err:?}");

    let src_dir = tmp.path().join("tree");
    fs::create_dir_all(src_dir.join("sub")).unwrap();
    fs::write(src_dir.join("sub/hello.txt"), b"hello tree").unwrap();
    symlink("sub/hello.txt", src_dir.join("link")).unwrap();

    let cloned_dir = tmp.path().join("tree-clone");
    clone_path(&src_dir, &cloned_dir).unwrap();
    assert_eq!(
        fs::read(cloned_dir.join("sub/hello.txt")).unwrap(),
        b"hello tree".to_vec()
    );
    assert_eq!(
        fs::read_link(cloned_dir.join("link")).unwrap(),
        PathBuf::from("sub/hello.txt")
    );

    fs::write(cloned_dir.join("sub/hello.txt"), b"changed in clone").unwrap();
    assert_eq!(fs::read(src_dir.join("sub/hello.txt")).unwrap(), b"hello tree");
    assert_eq!(
        fs::read(cloned_dir.join("sub/hello.txt")).unwrap(),
        b"changed in clone"
    );

    let err = clone_path(&tmp.path().join("missing"), &tmp.path().join("out"))
        .expect_err("missing src must fail");
    assert!(matches!(err, ApfsError::InvalidPath(_, _)));
}

#[test]
fn private_size_tracks_cow_extent_sharing_empirically() {
    let tmp = apfs_tempdir();
    let original = tmp.path().join("original.bin");
    let one_mib = 1024 * 1024;
    write_patterned_file(&original, 0x11, one_mib);

    let before_clone = private_size(&original).unwrap().expect("private_size supported");
    println!("[private_size] fresh unshared 1 MiB file private_size = {before_clone}");
    assert!(
        before_clone >= 1_000_000,
        "expected >= 1_000_000 private bytes for unshared 1 MiB file, got {before_clone}"
    );

    let clone = tmp.path().join("clone.bin");
    clone_path(&original, &clone).unwrap();

    let orig_after_clone = private_size(&original).unwrap().unwrap();
    let clone_after_clone = private_size(&clone).unwrap().unwrap();
    println!(
        "[private_size] after clone_path: original private_size = {orig_after_clone}, clone private_size = {clone_after_clone}"
    );
    assert_eq!(orig_after_clone, 0, "source shares all extents with clone");
    assert_eq!(clone_after_clone, 0, "clone shares all extents with source");

    {
        let mut f = fs::OpenOptions::new().write(true).open(&clone).unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        let chunk = vec![0xEEu8; 256 * 1024];
        for _ in 0..4 {
            f.write_all(&chunk).unwrap();
        }
        f.sync_all().unwrap();
    }

    let orig_after_write = private_size(&original).unwrap().unwrap();
    let clone_after_write = private_size(&clone).unwrap().unwrap();
    println!(
        "[private_size] after overwriting clone: original private_size = {orig_after_write}, clone private_size = {clone_after_write}"
    );
    assert!(
        clone_after_write >= 1_000_000,
        "overwritten clone must own >= 1,000,000 private bytes, got {clone_after_write}"
    );
    assert!(
        orig_after_write >= 1_000_000,
        "once COW separates extents, original is also exclusive of them: {orig_after_write}"
    );

    let mut orig_bytes = Vec::new();
    fs::File::open(&original)
        .unwrap()
        .read_to_end(&mut orig_bytes)
        .unwrap();
    assert_eq!(orig_bytes.len(), one_mib);
    assert_ne!(orig_bytes[0], 0xEE);

    // Buffer parser unit checks: exact 12-byte 4-byte-aligned layout (no 8-byte padding).
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&12u32.to_ne_bytes());
    buf[4..12].copy_from_slice(&1048576u64.to_ne_bytes());
    assert_eq!(
        crate::attrs::parse_private_size_buffer(&buf, Path::new("test")).unwrap(),
        Some(1048576)
    );
    buf[0..4].copy_from_slice(&8u32.to_ne_bytes());
    assert!(crate::attrs::parse_private_size_buffer(&buf, Path::new("test")).is_err());
}

#[test]
fn compress_file_to_readonly_and_clone_decompress_cow() {
    let tmp = apfs_tempdir();
    let src = tmp.path().join("compressible.txt");
    let mut text = Vec::with_capacity(4 * 1024 * 1024);
    let line = b"The quick brown fox jumps over the lazy dog. APFS compressed blob payload line.\n";
    while text.len() < 4 * 1024 * 1024 {
        text.extend_from_slice(line);
    }
    text.truncate(4 * 1024 * 1024);
    fs::write(&src, &text).unwrap();

    let dst = tmp.path().join("blobs").join("compressed.blob");
    fs::create_dir_all(dst.parent().unwrap()).unwrap();

    let stats = compress_file_to_readonly(&src, &dst).unwrap();
    println!(
        "[compress] logical_bytes={} allocated_bytes={} compressed={} private_size={:?}",
        stats.logical_bytes,
        stats.allocated_bytes,
        stats.compressed,
        private_size(&dst).unwrap()
    );
    assert_eq!(stats.logical_bytes, text.len() as u64);
    assert!(stats.compressed, "expected UF_COMPRESSED on compressed blob");
    assert!(is_compressed(&dst).unwrap());
    assert!(
        stats.allocated_bytes < stats.logical_bytes / 4,
        "expected allocated_bytes {} < logical_bytes/4 {}",
        stats.allocated_bytes,
        stats.logical_bytes / 4
    );

    let mode = fs::metadata(&dst).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o444, "blob must be chmod 0o444");

    let blob_private = private_size(&dst).unwrap().unwrap();
    println!("[compress] UF_COMPRESSED blob private_size = {blob_private} (uncompressed fork private extents)");

    let entries: Vec<_> = fs::read_dir(dst.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["compressed.blob".to_string()]);

    let stats_again = compress_file_to_readonly(&src, &dst).unwrap();
    assert_eq!(stats_again, stats);

    let cloned_blob = tmp.path().join("blobs/compressed.blob.clone");
    clone_path(&dst, &cloned_blob).unwrap();
    assert!(is_compressed(&cloned_blob).unwrap(), "clone preserves UF_COMPRESSED");
    // clonefile preserves mode bits (0o444); owner grants write permission on the clone only.
    assert_eq!(
        fs::metadata(&cloned_blob).unwrap().permissions().mode() & 0o777,
        0o444
    );
    assert_eq!(fs::read(&cloned_blob).unwrap(), text);
    assert_eq!(fs::read(&dst).unwrap(), text);

    let cloned_private_before = private_size(&cloned_blob).unwrap().unwrap();
    fs::set_permissions(&cloned_blob, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&cloned_blob, b"REPLACED BY COW WRITE ON CLONED COMPRESSED BLOB\n").unwrap();
    assert_eq!(
        fs::read(&cloned_blob).unwrap(),
        b"REPLACED BY COW WRITE ON CLONED COMPRESSED BLOB\n"
    );
    assert_eq!(fs::read(&dst).unwrap(), text, "source blob unchanged");
    assert!(is_compressed(&dst).unwrap(), "source blob still compressed");
    assert_eq!(
        fs::metadata(&dst).unwrap().permissions().mode() & 0o777,
        0o444
    );
    let cloned_private_after = private_size(&cloned_blob).unwrap().unwrap();
    println!(
        "[compress] cloned compressed blob private_size before COW write = {cloned_private_before}, after = {cloned_private_after}"
    );

    let empty_src = tmp.path().join("empty.bin");
    fs::write(&empty_src, b"").unwrap();
    let empty_dst = tmp.path().join("empty.blob");
    let empty_stats = compress_file_to_readonly(&empty_src, &empty_dst).unwrap();
    assert_eq!(empty_stats.logical_bytes, 0);
    assert_eq!(empty_stats.allocated_bytes, 0);
    assert!(!empty_stats.compressed);
    assert_eq!(
        fs::metadata(&empty_dst).unwrap().permissions().mode() & 0o777,
        0o444
    );

    assert_eq!(fs::read(&src).unwrap(), text);
    assert!(!is_compressed(&src).unwrap());
}

#[test]
fn tree_usage_counts_private_and_shared_bytes_without_following_symlinks() {
    let tmp = apfs_tempdir();
    let root = tmp.path().join("usage-root");
    fs::create_dir_all(root.join("sub")).unwrap();

    let one_mib = 1024 * 1024;
    write_patterned_file(&root.join("sub/a.bin"), 0x22, one_mib);

    let before = measure_tree_usage(&root).unwrap();
    println!("[usage] unshared tree = {before:?}");
    assert_eq!(before.file_count, 1);
    assert_eq!(before.dir_count, 2);
    assert_eq!(before.symlink_count, 0);
    assert_eq!(before.logical_bytes, one_mib as u64);
    assert!(before.private_bytes.unwrap() >= 1_000_000);
    assert!(before.saved_bytes.unwrap() < 1024 * 1024);

    clone_path(&root.join("sub/a.bin"), &root.join("sub/a.clone.bin")).unwrap();
    symlink(root.join("sub/a.bin"), root.join("link_to_a")).unwrap();

    let after = measure_tree_usage(&root).unwrap();
    println!("[usage] shared tree with clone+symlink = {after:?}");
    assert_eq!(after.file_count, 2);
    assert_eq!(after.symlink_count, 1);
    assert_eq!(after.logical_bytes, 2 * one_mib as u64);
    assert_eq!(after.private_bytes.unwrap(), 0);
    assert_eq!(after.saved_bytes.unwrap(), 2 * one_mib as u64);

    fs::set_permissions(root.join("sub"), fs::Permissions::from_mode(0o555)).unwrap();
    remove_tree_force(&root).unwrap();
    assert!(!root.exists());
    remove_tree_force(&root).unwrap();
}

#[test]
fn metadata_never_index_atomic_write_and_clone_dir_writable_work() {
    let tmp = apfs_tempdir();
    write_metadata_never_index(tmp.path()).unwrap();
    let marker = tmp.path().join(".metadata_never_index");
    assert!(marker.exists());
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);

    let target = tmp.path().join("manifest.json");
    atomic_write_file(&target, b"{\"version\":1}").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"{\"version\":1}");

    atomic_write_file(&target, b"{\"version\":2,\"ok\":true}").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"{\"version\":2,\"ok\":true}");
    fsync_dir(tmp.path()).unwrap();
    let count = fs::read_dir(tmp.path()).unwrap().count();
    assert_eq!(count, 2, "only manifest.json and .metadata_never_index expected");

    let ro_src = tmp.path().join("ro-src");
    fs::create_dir(&ro_src).unwrap();
    fs::write(ro_src.join("inner"), b"data").unwrap();
    fs::set_permissions(&ro_src, fs::Permissions::from_mode(0o555)).unwrap();
    let ro_clone = tmp.path().join("ro-clone");
    clone_dir_writable(&ro_src, &ro_clone).unwrap();
    let clone_mode = fs::metadata(&ro_clone).unwrap().permissions().mode() & 0o700;
    assert_eq!(clone_mode, 0o700);
    assert_eq!(fs::read(ro_clone.join("inner")).unwrap(), b"data");
    fs::set_permissions(&ro_src, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn storage_backend_trait_dispatches_to_apfs_backend() {
    let tmp = apfs_tempdir();
    let backend = ApfsBackend;
    let src = tmp.path().join("s.bin");
    fs::write(&src, b"backend").unwrap();
    let dst = tmp.path().join("d.bin");
    backend.clone_path(&src, &dst).unwrap();
    assert!(backend.same_volume(&src, &dst).unwrap());
    assert_eq!(backend.volume_id(&src).unwrap(), volume_id(&dst).unwrap());
    let usage = backend.measure_tree_usage(tmp.path()).unwrap();
    assert_eq!(usage.file_count, 2);

    let blob_dst = tmp.path().join("backend.blob");
    let stats = backend.compress_to_readonly_blob(&src, &blob_dst).unwrap();
    assert_eq!(stats.logical_bytes, 7);
}
