use super::*;

fn bits(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn set_link_mode(link: &Path, mode: u32) {
    // A separate process sets fixture permissions without changing the test
    // runner's umask or depending on the implementation under test.
    assert!(
        Command::new("/bin/chmod")
            .args(["-h", &format!("{mode:o}")])
            .arg(link)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(bits(link), mode);
}

#[test]
fn mixed_link_modes_survive_frozen_delivery_fork_rollback_and_cold_restore() {
    let (tmp, _, mgr) = setup();
    let task = mgr.spawn(Default::default()).unwrap();
    let id = &task.workspace.ws_id;
    let target = tmp.path().join("outside");
    fs::write(&target, b"unchanged").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();

    let cases = [
        ("docs/private", target.as_path(), 0o700),
        ("docs/公共", target.as_path(), 0o755),
        ("dangling", Path::new("missing"), 0o711),
        ("loop", Path::new("loop"), 0o700),
        ("directory", Path::new("docs"), 0o755),
    ];
    for (rel, dest, mode) in cases {
        let link = task.paths.work.join(rel);
        symlink(dest, &link).unwrap();
        set_link_mode(&link, mode);
    }
    symlink("missing", task.paths.outputs.join("legacy")).unwrap();
    set_link_mode(&task.paths.outputs.join("legacy"), 0o701);
    let verify = |paths: &WorkspacePaths| {
        for (rel, dest, mode) in cases {
            let link = paths.work.join(rel);
            assert_eq!(bits(&link), mode);
            assert_eq!(fs::read_link(link).unwrap(), dest);
        }
        assert_eq!(bits(&paths.outputs.join("legacy")), 0o701);
        assert_eq!(bits(&target), 0o640);
        assert_eq!(fs::read(&target).unwrap(), b"unchanged");
    };
    let ck = mgr.checkpoint(id, None).unwrap().snapshot;
    let version = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: id.clone(),
            title: "Verify archived links".into(),
            summary: None,
            evidence: vec![],
            commit_message: None,
            branch: None,
        })
        .unwrap();
    let snapshot = &version.delivery.snapshot_id;
    assert_eq!(
        mgr.store().db().manifest_owner(snapshot).unwrap(),
        ck.snap_id
    );
    verify(&task.paths);
    let fork = mgr.fork(snapshot, None, BTreeMap::new()).unwrap();
    verify(&fork.paths);
    set_link_mode(&task.paths.work.join("docs/private"), 0o751);
    mgr.rollback(id, snapshot).unwrap();
    verify(&task.paths);
    mgr.dehydrate(id).unwrap();
    mgr.rehydrate(id).unwrap();
    verify(&task.paths);
}

#[test]
fn restore_diagnostics_distinguish_live_changes_and_never_print_link_targets() {
    let (_tmp, _, mgr) = setup();
    let task = mgr
        .spawn(SpawnRequest {
            no_scaffold: true,
            ..Default::default()
        })
        .unwrap();
    let w = &task.paths.work;
    let out = &task.paths.outputs;
    let path = w.join("mismatch");
    symlink("private-destination", &path).unwrap();
    set_link_mode(&path, 0o700);
    let ck = mgr
        .checkpoint(&task.workspace.ws_id, None)
        .unwrap()
        .snapshot;
    let entries = mgr.complete_entries(&ck.snap_id).unwrap();
    mgr.verify_restored_entries(w, out, &entries).unwrap();
    set_link_mode(&path, 0o755);
    let err = mgr.verify_restored_entries(w, out, &entries).unwrap_err();
    assert_eq!(err.error_code(), "SNAPSHOT_RESTORE_MISMATCH");
    let msg = err.to_string();
    assert!(msg.contains("work/mismatch") && msg.contains("0700") && msg.contains("0755"));
    assert!(
        !msg.contains("private-destination") && !msg.contains(&w.to_string_lossy().to_string())
    );
    assert_eq!(
        mgr.verify_entries(w, out, &entries, false)
            .unwrap_err()
            .error_code(),
        "WORKSPACE_CHANGED"
    );
    fs::remove_file(&path).unwrap();
    symlink("different-destination", &path).unwrap();
    let msg = mgr
        .verify_restored_entries(w, out, &entries)
        .unwrap_err()
        .to_string();
    assert!(msg.contains("symlink target differs") && !msg.contains("destination"));
    fs::remove_file(&path).unwrap();
    assert!(
        mgr.verify_restored_entries(w, out, &entries)
            .unwrap_err()
            .to_string()
            .contains("missing entry")
    );
}
