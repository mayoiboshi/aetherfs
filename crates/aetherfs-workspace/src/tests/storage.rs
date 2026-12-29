use super::*;
use std::collections::BTreeSet;

#[test]
fn review_reports_cache_paths_and_code_locations_without_reading_shared_inputs() {
    let (tmp, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let work = &w.paths.work;
    fs::create_dir_all(work.join("repos/app/target")).unwrap();
    fs::write(
        work.join("repos/app/target/ignored.py"),
        "bad='scratch/never-read'",
    )
    .unwrap();
    fs::write(
        work.join("repos/app/build.py"),
        "#!/bin/python\nPRODUCT = SCRATCH / 'experiment/debug.app'\n",
    )
    .unwrap();
    fs::write(work.join("scratch/run.py"), "bad='scratch/test'").unwrap();
    fs::write(work.join("inputs/game.py"), "bad='scratch/test'").unwrap();
    let foreign = tmp.path().join("elsewhere");
    fs::create_dir(&foreign).unwrap();
    fs::write(foreign.join("xyz.py"), "bad='scratch/test'").unwrap();
    symlink(&foreign, work.join("repos/linked")).unwrap();
    symlink("../scratch/file", work.join("repos/ref")).unwrap();
    fs::File::create(work.join("big"))
        .unwrap()
        .set_len(150 * 1024 * 1024)
        .unwrap();
    let r = m.storage_review(id).unwrap();
    assert_eq!(r.scratch, "managed");
    assert_eq!(
        (r.temporary_references, r.cache_paths, r.large_files),
        (2, 1, 1)
    );
    assert!(
        r.findings
            .iter()
            .any(|f| f.path == "repos/app/build.py" && f.line == Some(2))
    );
    fs::remove_file(work.join("big")).unwrap();
    let ck = m.checkpoint(id, None).unwrap();
    assert!(ck.storage_warnings.iter().any(|f| f.kind == "temp_link"));
    let delivery = m
        .delivery_create(DeliveryCreateRequest {
            ws_id: id.clone(),
            title: "release".into(),
            summary: None,
            evidence: vec![],
            branch: None,
            commit_message: None,
        })
        .unwrap();
    assert_eq!(delivery.storage_review.unwrap().temporary_references, 2);
}

#[test]
fn changed_dependencies_invalidate_scratch_cleanup() {
    let (_t, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let ids = [w.workspace.ws_id.clone()];
    let work = &w.paths.work;
    fs::write(work.join("scratch/signature"), "required").unwrap();
    let p = m.preview_scratch(&ids).unwrap();
    fs::write(work.join("start.sh"), "run scratch/signature").unwrap();
    let err = m
        .clean_scratch(&ids, p.confirmation.as_deref().unwrap())
        .unwrap_err();
    assert_eq!(err.error_code(), "SCRATCH_REVIEW_CHANGED");
    let next = m.preview_scratch(&ids).unwrap();
    assert_eq!(next.reviews[0].temporary_references, 1);
    assert!(work.join("scratch/signature").exists());
}

#[test]
fn offline_exclusions_are_scoped_and_backups_keep_unverified_data() {
    let (tmp, home, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let unowned = m
        .spawn(SpawnRequest {
            no_scaffold: true,
            ..Default::default()
        })
        .unwrap();
    let id = &w.workspace.ws_id;
    let other = &unowned.workspace.ws_id;
    fs::create_dir_all(unowned.paths.work.join("scratch")).unwrap();
    fs::write(unowned.paths.work.join("scratch/real"), "keep").unwrap();
    fs::write(w.paths.work.join("scratch/transient"), "temp").unwrap();
    fs::create_dir_all(w.paths.tmp.join("build-cache")).unwrap();
    fs::write(w.paths.tmp.join("build-cache/old"), "cache").unwrap();
    fs::write(w.paths.work.join("durable"), "rebuild me").unwrap();
    fs::create_dir(w.paths.work.join("state")).unwrap();
    fs::write(w.paths.work.join("state/resume"), "progress").unwrap();
    symlink("gone", w.paths.work.join("dangling")).unwrap();
    let snap = m.checkpoint(id, None).unwrap().snapshot.snap_id;
    drop(m);
    let backup = tmp.path().join("备份 #1");
    let root = home.root();
    let preview = || offline_backup(root, &backup, false, BTreeSet::new(), None).unwrap();
    let initial = preview();
    assert!(!backup.exists());
    assert_eq!(initial.excluded_bytes, 9);
    fs::write(w.paths.work.join("scratch/transient"), "different").unwrap();
    assert_eq!(
        offline_backup(
            root,
            &backup,
            false,
            BTreeSet::new(),
            initial.confirmation.as_deref()
        )
        .unwrap_err()
        .error_code(),
        "BACKUP_PREVIEW_CHANGED"
    );
    assert!(!backup.exists());
    let keep = offline_backup(root, &backup, false, [id.clone()].into(), None).unwrap();
    assert_eq!(keep.excluded_bytes, 0);
    fs::write(w.paths.work.join("scratch/.afs-keep"), "reason").unwrap();
    assert_eq!(preview().excluded_bytes, 0);
    fs::remove_file(w.paths.work.join("scratch/.afs-keep")).unwrap();
    fs::write(w.paths.work.join("app.py"), "read('scratch/transient')").unwrap();
    assert_eq!(preview().excluded_bytes, 0);
    fs::remove_file(w.paths.work.join("app.py")).unwrap();
    let plan = preview();
    let applied = offline_backup(
        root,
        &backup,
        false,
        BTreeSet::new(),
        plan.confirmation.as_deref(),
    )
    .unwrap();
    assert!(applied.applied && backup.join("backup.json").is_file());
    assert!(offline_backup(root, &backup, false, BTreeSet::new(), None).is_err());
    let restored = backup.join("home/workspaces").join(id);
    assert_eq!(
        fs::read(restored.join("work/state/resume")).unwrap(),
        b"progress"
    );
    assert_eq!(
        fs::read_dir(restored.join("work/scratch")).unwrap().count(),
        0
    );
    assert_eq!(
        fs::read_dir(restored.join("tmp/build-cache"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(
        fs::read_link(restored.join("work/dangling")).unwrap(),
        Path::new("gone")
    );
    assert!(
        backup
            .join("home/workspaces")
            .join(other)
            .join("work/scratch/real")
            .is_file()
    );
    assert!(w.paths.work.join("scratch/transient").is_file());
    let full = tmp.path().join("complete");
    let preview = offline_backup(root, &full, true, BTreeSet::new(), None).unwrap();
    offline_backup(
        root,
        &full,
        true,
        BTreeSet::new(),
        preview.confirmation.as_deref(),
    )
    .unwrap();
    assert!(
        full.join("home/workspaces")
            .join(id)
            .join("work/scratch/transient")
            .exists()
    );
    assert!(offline_backup(root, &root.join("inside"), false, BTreeSet::new(), None).is_err());
    let old = tmp.path().join("before");
    fs::rename(root, &old).unwrap();
    fs::rename(backup.join("home"), root).unwrap();
    let restored = WorkspaceManager::open(home).unwrap();
    assert_eq!(
        restored.get_workspace(id).unwrap().head_snapshot_id,
        Some(snap.clone())
    );
    let fork = restored.fork(&snap, None, Default::default()).unwrap();
    assert_eq!(
        fs::read(fork.paths.work.join("durable")).unwrap(),
        b"rebuild me"
    );
}

#[test]
fn offline_backup_refuses_wal_but_never_migrates_a_legacy_home() {
    let (tmp, home, m) = setup();
    m.spawn(Default::default()).unwrap();
    m.store()
        .db()
        .connection()
        .execute_batch("PRAGMA user_version=5")
        .unwrap();
    drop(m);
    let root = home.root();
    let output = tmp.path().join("legacy");
    let p = offline_backup(root, &output, false, BTreeSet::new(), None).unwrap();
    assert_eq!(p.schema, 5);
    let digest = aetherfs_cas::hash_file(&root.join("meta.db")).unwrap();
    fs::write(root.join("meta.db-wal"), b"busy").unwrap();
    assert!(
        offline_backup(
            root,
            &output,
            false,
            BTreeSet::new(),
            p.confirmation.as_deref()
        )
        .is_err()
    );
    assert_eq!(
        aetherfs_cas::hash_file(&root.join("meta.db")).unwrap(),
        digest
    );
    assert!(!output.exists());
}

#[test]
fn empty_registration_requires_owned_head_and_rechecks_changes() {
    let (_t, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let root = w.paths.work.join("scratch");
    m.checkpoint(id, None).unwrap();
    assert!(m.register_restored_scratch(id, None).is_err());
    fs::rename(&root, w.paths.work.join("original")).unwrap();
    fs::create_dir(&root).unwrap();
    let plan = m.register_restored_scratch(id, None).unwrap();
    fs::write(root.join("user-data"), "important").unwrap();
    assert!(
        m.register_restored_scratch(id, plan.confirmation.as_deref())
            .is_err()
    );
    assert!(root.join("user-data").is_file());
    m.checkpoint(id, None).unwrap();
    fs::rename(root.join("user-data"), w.paths.work.join("kept")).unwrap();
    assert!(m.register_restored_scratch(id, None).is_err());
    assert_eq!(m.storage_review(id).unwrap().scratch, "preserve_as_data");
}
#[test]
fn marker_prevents_clean_even_for_ordinary_builds() {
    let (_t, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    fs::create_dir(w.paths.work.join("scratch/output")).unwrap();
    fs::write(w.paths.work.join("scratch/output/.afs-keep"), "required").unwrap();
    let p = m.preview_scratch(&[w.workspace.ws_id]).unwrap();
    assert!(p.confirmation.is_none());
    assert_eq!(p.items[0].status, "keep_marker");
}
