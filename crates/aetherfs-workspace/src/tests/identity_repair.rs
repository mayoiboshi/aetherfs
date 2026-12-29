use super::*;
use crate::IdentityScope::{ProjectAssets, Workspace};
use std::os::unix::fs::MetadataExt;

fn legacy(path: &Path, drift: bool) -> String {
    let m = path.symlink_metadata().unwrap();
    let birth = m
        .created()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    format!(
        "{}:{}:{}",
        m.dev() + u64::from(drift) * 3,
        m.ino(),
        birth.as_nanos()
    )
}

fn old_asset(m: &WorkspaceManager, a: &ProjectAsset, drift: bool) -> String {
    let old = legacy(&m.asset_path(a).unwrap(), drift);
    m.store()
        .db()
        .connection()
        .execute(
            "UPDATE project_assets SET identity=?1 WHERE asset_id=?2",
            [&old, &a.asset_id],
        )
        .unwrap();
    old
}

fn fixture(tmp: &Path, m: &WorkspaceManager) -> (String, SpawnResult, ProjectAsset) {
    let p = m
        .project_create(CreateProjectRequest {
            name: "Volume".into(),
            root_path: None,
            description: None,
            create_default_workspace: false,
        })
        .unwrap()
        .project
        .project_id;
    let w = m
        .spawn(SpawnRequest {
            project_id: Some(p.clone()),
            ..Default::default()
        })
        .unwrap();
    let src = tmp.join("asset");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("payload"), "original").unwrap();
    let a = m.import_project_asset(&p, &src, None).unwrap().0;
    m.mount_asset(&w.workspace.ws_id, &a.asset_id).unwrap();
    m.checkpoint(&w.workspace.ws_id, None).unwrap();
    (p, w, a)
}

#[test]
fn identity_repair_previews_then_preserves_references_and_history_after_reopen() {
    let (tmp, home, m) = setup();
    let (p, w, a) = fixture(tmp.path(), &m);
    let id = &w.workspace.ws_id;
    let db = m.store().db();
    let scratch = w.paths.work.join("scratch");
    let aid = &a.asset_id;
    let file = m.asset_path(&a).unwrap().join("payload");
    let inode = file.metadata().unwrap().ino();
    assert!(a.identity.starts_with("apfs1:"));
    assert!(
        db.scratch_identity(id)
            .unwrap()
            .unwrap()
            .starts_with("apfs1:")
    );
    fs::write(scratch.join("large-cache"), "cache").unwrap();
    m.set_asset_display_name(&p, aid, Some("显示名"), None)
        .unwrap();
    let snap = m.checkpoint(id, None).unwrap().snapshot;
    let history = db.list_snapshots_for_workspace(id).unwrap();
    let link = w.paths.work.join("inputs/asset");
    let old_link = link.symlink_metadata().unwrap().ino();
    let old_mount = old_asset(&m, &a, true);
    let old_scratch = legacy(&scratch, true);
    db.set_scratch_identity(id, Some(&old_scratch)).unwrap();
    let h = m.workspace_detail(id).unwrap().health;
    assert!(h.identity_review && h.degraded && !h.corrupt_metadata);
    assert_eq!(
        m.checkpoint(id, None).unwrap_err().error_code(),
        "ASSET_DEVICE_CHANGED"
    );
    let plan = m.repair_identities(Workspace(id), None).unwrap();
    assert!(!plan.applied);
    assert_eq!(plan.assets.len(), 1);
    assert!(plan.assets[0].device_changed);
    assert_eq!(plan.assets[0].display_name, "显示名");
    assert_eq!(plan.scratch, "device_changed");
    assert_eq!(
        db.scratch_identity(id).unwrap().as_ref(),
        Some(&old_scratch)
    );
    assert_eq!(db.get_asset(aid).unwrap().unwrap().identity, old_mount);
    assert!(
        m.repair_identities(Workspace(id), plan.confirmation.as_deref())
            .unwrap()
            .applied
    );
    assert_eq!(db.list_snapshots_for_workspace(id).unwrap(), history);
    assert_eq!(db.get_asset(aid).unwrap().unwrap().identity, a.identity);
    assert_eq!(
        db.scratch_identity(id).unwrap(),
        aetherfs_cas::scratch_identity(&w.paths.work)
    );
    assert_eq!(
        m.repair_identities(Workspace(id), plan.confirmation.as_deref())
            .unwrap_err()
            .error_code(),
        "IDENTITY_REVIEW_CHANGED"
    );
    drop(m);
    let m = WorkspaceManager::open(home).unwrap();
    let verified = m.verify_project_asset(&p, aid).unwrap();
    assert_eq!(
        (verified.digest, verified.display_name),
        (a.digest, "显示名".into())
    );
    assert_eq!(file.metadata().unwrap().ino(), inode);
    assert_eq!(link.symlink_metadata().unwrap().ino(), old_link);
    assert_eq!(fs::read(scratch.join("large-cache")).unwrap(), b"cache");
    assert!(
        m.diff(id, Some(&snap.snap_id), None)
            .unwrap()
            .files
            .is_empty()
    );
    let next = m.checkpoint(id, None).unwrap();
    assert_eq!(next.asset_ids, [aid.clone()]);
    assert_eq!(next.snapshot.parent_snap_id, Some(snap.snap_id.clone()));
    assert!(
        m.store()
            .db()
            .snapshot_has_scratch(&next.snapshot.snap_id)
            .unwrap()
    );
    assert!(!m.workspace_detail(id).unwrap().health.degraded);
    let clone = m.fork(&snap.snap_id, None, Default::default()).unwrap();
    assert_eq!(
        fs::read(clone.paths.work.join("inputs/asset/payload")).unwrap(),
        b"original"
    );
    assert!(!clone.paths.work.join("scratch/large-cache").exists());
}

#[test]
fn identity_repair_checks_all_bytes_only_on_confirm_and_rolls_back_both_updates() {
    let (tmp, _, m) = setup();
    let (_, w, a) = fixture(tmp.path(), &m);
    let id = &w.workspace.ws_id;
    let db = m.store().db();
    let scratch = legacy(&w.paths.work.join("scratch"), true);
    db.set_scratch_identity(id, Some(&scratch)).unwrap();
    let prior = old_asset(&m, &a, true);
    let f = m.asset_path(&a).unwrap().join("payload");
    fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&f, b"modified").unwrap();
    let unchanged = || {
        assert_eq!(db.get_asset(&a.asset_id).unwrap().unwrap().identity, prior);
        assert_eq!(db.scratch_identity(id).unwrap().unwrap(), scratch);
    };
    let plan = m.repair_identities(Workspace(id), None).unwrap();
    let apply = || m.repair_identities(Workspace(id), plan.confirmation.as_deref());
    assert_eq!(apply().unwrap_err().error_code(), "ASSET_WRITABLE");
    unchanged();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(apply().unwrap_err().error_code(), "ASSET_CHANGED");
    unchanged();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&f, b"original").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o400)).unwrap();
    db.connection().execute_batch("CREATE TEMP TRIGGER refuse_scratch BEFORE INSERT ON workspace_scratch BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(apply().is_err());
    unchanged();
    db.connection()
        .execute_batch("DROP TRIGGER refuse_scratch")
        .unwrap();
    let _writer = m.writer_guard(id).unwrap();
    assert_eq!(apply().unwrap_err().error_code(), "WORKSPACE_BUSY");
    unchanged();
}

#[test]
fn identity_repair_project_only_never_rebinds_scratch_or_adopts_unverified_directories() {
    let (tmp, _, m) = setup();
    let (p, w, a) = fixture(tmp.path(), &m);
    let id = &w.workspace.ws_id;
    let db = m.store().db();
    let dir = w.paths.work.join("scratch");
    let old = legacy(&dir, true);
    db.set_scratch_identity(id, Some(&old)).unwrap();
    old_asset(&m, &a, true);
    let b = tmp.path().join("unmounted");
    fs::write(&b, "other").unwrap();
    let extra = m.import_project_asset(&p, &b, None).unwrap().0;
    old_asset(&m, &extra, false);
    let all = m.repair_identities(ProjectAssets(&p), None).unwrap();
    assert_eq!(all.assets.len(), 2);
    assert_eq!(all.scratch, "not_in_scope");
    m.repair_identities(ProjectAssets(&p), all.confirmation.as_deref())
        .unwrap();
    assert_eq!(db.scratch_identity(id).unwrap().unwrap(), old);
    assert_eq!(
        m.checkpoint(id, None).unwrap_err().error_code(),
        "SCRATCH_DEVICE_CHANGED"
    );
    assert_eq!(
        m.diff(id, None, None).unwrap_err().error_code(),
        "SCRATCH_DEVICE_CHANGED"
    );
    let plan = m.repair_identities(Workspace(id), None).unwrap();
    assert!(plan.assets.is_empty());
    assert_eq!(plan.verification_bytes, 0);
    fs::rename(&dir, w.paths.work.join("previous")).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("draft"), "keep").unwrap();
    assert_eq!(
        m.repair_identities(Workspace(id), plan.confirmation.as_deref())
            .unwrap_err()
            .error_code(),
        "IDENTITY_REVIEW_CHANGED"
    );
    let fresh = m.repair_identities(Workspace(id), None).unwrap();
    assert_eq!(fresh.scratch, "preserve_as_data");
    assert!(fresh.confirmation.is_none());
    let h = m.checkpoint(id, None).unwrap().snapshot;
    assert!(!db.snapshot_has_scratch(&h.snap_id).unwrap());
    assert!(
        db.list_snapshot_entries(&h.snap_id, Some("work"))
            .unwrap()
            .iter()
            .any(|e| e.rel_path == "scratch/draft")
    );
    // A legacy number alone, even matching inode and birth, cannot overrule
    // the current checkpoint explicitly preserving this directory as data.
    db.set_scratch_identity(id, Some(&legacy(&dir, true)))
        .unwrap();
    assert!(
        m.repair_identities(Workspace(id), None)
            .unwrap()
            .confirmation
            .is_none()
    );
    assert!(!m.managed_scratch(id, &w.paths.work).unwrap());
}

#[test]
fn identity_repair_distinguishes_missing_replaced_volume_and_mount_mismatches() {
    let (tmp, _, m) = setup();
    let (_, w, a) = fixture(tmp.path(), &m);
    let id = &w.workspace.ws_id;
    let d = m.asset_path(&a).unwrap();
    let old = old_asset(&m, &a, true);
    let error = || {
        m.repair_identities(Workspace(id), None)
            .unwrap_err()
            .error_code()
    };
    let link = w.paths.work.join("inputs/asset");
    fs::remove_file(&link).unwrap();
    symlink(tmp.path(), &link).unwrap();
    assert_eq!(error(), "ASSET_MOUNT_CHANGED");
    fs::remove_file(&link).unwrap();
    symlink(&d, &link).unwrap();
    fs::set_permissions(&d, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(error(), "ASSET_WRITABLE");
    fs::set_permissions(&d, fs::Permissions::from_mode(0o500)).unwrap();
    let mut other = a.identity.clone();
    other.replace_range(6..7, if &other[6..7] == "0" { "1" } else { "0" });
    let db = m.store().db();
    db.connection()
        .execute("UPDATE project_assets SET identity=?1", [&other])
        .unwrap();
    assert_eq!(error(), "ASSET_VOLUME_CHANGED");
    db.connection()
        .execute("UPDATE project_assets SET identity=?1", [&old])
        .unwrap();
    let parent = d.parent().unwrap();
    let moved = parent.with_file_name("original");
    fs::rename(parent, &moved).unwrap();
    assert_eq!(error(), "ASSET_MISSING");
    symlink(&moved, parent).unwrap();
    assert_eq!(error(), "ASSET_PATH_CHANGED");
    fs::remove_file(parent).unwrap();
    aetherfs_apfs::clone_path(&moved, parent).unwrap();
    assert_eq!(error(), "ASSET_UNAVAILABLE");
    assert_eq!(db.get_asset(&a.asset_id).unwrap().unwrap().identity, old);
}

#[test]
fn identity_repair_cannot_expand_scope_or_reclassify_unproven_scratch() {
    let (tmp, _, m) = setup();
    let (pid, w, a) = fixture(tmp.path(), &m);
    let id = &w.workspace.ws_id;
    let db = m.store().db();
    let old = old_asset(&m, &a, true);
    let review = m.repair_identities(Workspace(id), None).unwrap();
    let token = review.confirmation.as_deref();
    assert_eq!(
        m.repair_identities(ProjectAssets(&pid), token)
            .unwrap_err()
            .error_code(),
        "IDENTITY_REVIEW_CHANGED"
    );
    assert_eq!(db.get_asset(&a.asset_id).unwrap().unwrap().identity, old);
    let no_head = m.spawn(Default::default()).unwrap();
    let unverified = &no_head.workspace.ws_id;
    let folder = no_head.paths.work.join("scratch");
    let data = folder.join("keep");
    fs::write(&data, b"user data").unwrap();
    db.set_scratch_identity(unverified, Some(&legacy(&folder, true)))
        .unwrap();
    let inspect = || m.repair_identities(Workspace(unverified), None).unwrap();
    assert_eq!(inspect().scratch, "preserve_as_data");
    assert!(inspect().confirmation.is_none());
    assert!(!m.managed_scratch(unverified, &no_head.paths.work).unwrap());
    let old_dir = no_head.paths.work.join("original");
    fs::rename(&folder, &old_dir).unwrap();
    symlink("original", &folder).unwrap();
    assert_eq!(inspect().scratch, "preserve_as_data");
    fs::remove_file(&folder).unwrap();
    fs::rename(&old_dir, &folder).unwrap();
    fs::create_dir(folder.join(".git")).unwrap();
    assert!(inspect().confirmation.is_none());
    assert_eq!(fs::read(data).unwrap(), b"user data");
}

#[test]
fn identity_repair_one_damaged_asset_prevents_partial_project_updates() {
    let (tmp, _, m) = setup();
    let (pid, _, first) = fixture(tmp.path(), &m);
    let source = tmp.path().join("second");
    fs::write(&source, "other").unwrap();
    let second = m.import_project_asset(&pid, &source, None).unwrap().0;
    old_asset(&m, &first, true);
    old_asset(&m, &second, true);
    let original = m.list_project_assets(&pid).unwrap();
    let preview = m.repair_identities(ProjectAssets(&pid), None).unwrap();
    let f = m.asset_path(&second).unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&f, "wrong").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(
        m.repair_identities(ProjectAssets(&pid), preview.confirmation.as_deref())
            .unwrap_err()
            .error_code(),
        "ASSET_CHANGED"
    );
    assert_eq!(m.list_project_assets(&pid).unwrap(), original);
}
