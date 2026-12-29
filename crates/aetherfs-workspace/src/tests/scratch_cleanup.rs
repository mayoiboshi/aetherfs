use super::*;
use std::os::unix::fs::MetadataExt;

fn fixture(m: &WorkspaceManager) -> (String, PathBuf) {
    let w = m.spawn(SpawnRequest::default()).unwrap();
    let root = w.paths.work.join("scratch");
    fs::create_dir_all(root.join("build/files")).unwrap();
    fs::write(root.join("build/files/bytes"), b"artifact").unwrap();
    fs::write(root.join(".hidden"), b"test").unwrap();
    (w.workspace.ws_id, root)
}

#[test]
fn scratch_cleanup_single_and_batch_only_remove_reviewed_contents_preserving_identity() {
    let (tmp, home, m) = setup();
    let (id, root) = fixture(&m);
    let (other, dir) = fixture(&m);
    let protected = tmp.path().join("outside");
    fs::write(&protected, b"original").unwrap();
    symlink(&protected, root.join("pointer")).unwrap();
    symlink("missing", root.join("dangling")).unwrap();
    let work = root.parent().unwrap();
    for name in ["artifacts/keep", "docs/keep", "inputs/keep", "repos/keep"] {
        fs::write(work.join(name), "keep").unwrap();
    }
    let head = m.checkpoint(&id, None).unwrap().snapshot.snap_id;
    let db = m.store().db();
    let identity = db.scratch_identity(&id).unwrap();
    let inode = root.metadata().unwrap().ino();
    let ids = vec![id.clone()];
    let p = m.preview_scratch(&ids).unwrap();
    let s = p.items[0].usage.as_ref().unwrap();
    assert_eq!(
        (s.file_count, s.symlink_count, s.logical_bytes, s.dir_count),
        (2, 2, 12, 2)
    );
    assert_eq!(p.items[0].status, "ready");
    assert!(root.join(".hidden").exists());
    let token = p.confirmation.unwrap();
    let r = m.clean_scratch(&ids, &token).unwrap();
    assert_eq!(r.cleaned, ids);
    assert_eq!(r.removed_logical_bytes, 12);
    assert!(r.retained.is_empty());
    assert_eq!(root.metadata().unwrap().ino(), inode);
    assert_eq!(db.scratch_identity(&id).unwrap(), identity);
    assert_eq!(m.get_workspace(&id).unwrap().head_snapshot_id, Some(head));
    assert_eq!(fs::read_to_string(protected).unwrap(), "original");
    for name in ["artifacts/keep", "docs/keep", "inputs/keep", "repos/keep"] {
        assert_eq!(fs::read_to_string(work.join(name)).unwrap(), "keep");
    }
    assert_eq!(m.scratch_usage(Some(&id)).unwrap()[0].status, "empty");
    assert!(m.clean_scratch(&ids, &token).is_err());
    assert!(dir.join(".hidden").exists());
    fs::write(root.join("new"), "123").unwrap();
    let pair = [id.clone(), other.clone()];
    let plan = m.preview_scratch(&pair).unwrap();
    assert!(
        m.clean_scratch(&ids, plan.confirmation.as_deref().unwrap())
            .is_err()
    );
    let r = m
        .clean_scratch(&[other, id], plan.confirmation.as_deref().unwrap())
        .unwrap();
    assert_eq!(r.cleaned.len(), 2);
    assert_eq!(r.removed_logical_bytes, 15);
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    assert_eq!(fs::read_dir(home.quarantine_dir()).unwrap().count(), 0);
}

#[test]
fn scratch_cleanup_rejects_busy_changed_or_unregistered_targets_before_moving_any() {
    let (_tmp, _, m) = setup();
    let (a, one) = fixture(&m);
    let (b, two) = fixture(&m);
    let ids = [a.clone(), b.clone()];
    assert!(m.preview_scratch(&[]).is_err());
    assert!(m.preview_scratch(&[a.clone(), a.clone()]).is_err());
    let token = m.preview_scratch(&ids).unwrap().confirmation.unwrap();
    let lease = m.workspace_guard(&a, false).unwrap();
    assert!(m.preview_scratch(&ids).unwrap().confirmation.is_none());
    assert!(m.clean_scratch(&ids, &token).is_err());
    drop(lease);
    let writer = m.writer_guard(&a).unwrap();
    assert!(m.clean_scratch(&ids, &token).is_err());
    drop(writer);
    let handle = fs::File::open(two.join(".hidden")).unwrap();
    assert_eq!(m.scratch_usage(Some(&b)).unwrap()[0].status, "busy");
    assert!(m.clean_scratch(&ids, &token).is_err());
    drop(handle);
    fs::write(two.join("build/files/bytes"), "modified").unwrap();
    assert!(m.clean_scratch(&ids, &token).is_err());
    assert!(one.join(".hidden").exists());
    let plan = m.preview_scratch(&ids).unwrap();
    fs::rename(&two, two.with_file_name("other")).unwrap();
    fs::create_dir(&two).unwrap();
    fs::write(two.join("important"), "keep").unwrap();
    assert!(
        m.clean_scratch(&ids, plan.confirmation.as_deref().unwrap())
            .is_err()
    );
    assert_eq!(m.scratch_usage(Some(&b)).unwrap()[0].status, "unmanaged");
    assert!(one.join(".hidden").exists());
    assert!(two.join("important").exists());
}

#[test]
fn scratch_cleanup_protects_git_symlinks_unmanaged_and_archived_directories() {
    let (tmp, _, m) = setup();
    let (id, root) = fixture(&m);
    let src = tmp.path().join("original");
    init_git_repo(&src);
    m.workspace_add_repo(AddWorkspaceRepoRequest {
        ws_id: id.clone(),
        rel_path: "scratch/prototype".into(),
        origin_path: src.clone(),
        origin_url: None,
        rev: None,
        include_local: false,
    })
    .unwrap();
    assert_eq!(m.scratch_usage(Some(&id)).unwrap()[0].status, "repository");
    assert!(m.preview_scratch(&[id]).unwrap().confirmation.is_none());
    assert!(root.join("prototype/.git").exists());
    let (id, dir) = fixture(&m);
    init_git_repo(&dir.join("build/experiment"));
    assert_eq!(m.scratch_usage(Some(&id)).unwrap()[0].status, "repository");
    fs::rename(&dir, dir.with_file_name("replaced")).unwrap();
    symlink(&src, &dir).unwrap();
    assert!(m.preview_scratch(&[id]).unwrap().confirmation.is_none());
    assert!(src.join(".git").is_dir());
    let (id, _) = fixture(&m);
    m.dehydrate(&id).unwrap();
    assert_eq!(m.scratch_usage(Some(&id)).unwrap()[0].status, "archived");
    let existing = tmp.path().join("user");
    fs::create_dir_all(existing.join("scratch")).unwrap();
    fs::write(existing.join("scratch/user.txt"), "keep").unwrap();
    let imported = m
        .spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: existing,
            },
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        m.scratch_usage(Some(&imported.workspace.ws_id)).unwrap()[0].status,
        "unmanaged"
    );
}

#[test]
fn scratch_cleanup_late_writes_restore_batch_without_overwriting_new_files() {
    let (_tmp, home, m) = setup();
    let (a, one) = fixture(&m);
    let (b, two) = fixture(&m);
    let ids = [a, b];
    let token = m.preview_scratch(&ids).unwrap().confirmation.unwrap();
    let err = m
        .clean_scratch_checked(&ids, &token, || {
            fs::write(two.join("late"), "new")?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(err.error_code(), "SCRATCH_REVIEW_CHANGED");
    assert!(one.join(".hidden").exists());
    assert!(two.join(".hidden").exists());
    assert!(two.join("late").exists());
    let token = m.preview_scratch(&ids).unwrap().confirmation.unwrap();
    let err = m
        .clean_scratch_checked(&ids, &token, || {
            fs::write(two.join(".hidden"), "replacement")?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(err.error_code(), "SCRATCH_RECOVERY_REQUIRED");
    assert_eq!(
        fs::read_to_string(two.join(".hidden")).unwrap(),
        "replacement"
    );
    assert!(one.join(".hidden").exists());
    assert!(two.join("build/files/bytes").exists());
    let retained = fs::read_dir(home.quarantine_dir())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(retained.to_string_lossy().ends_with(".uncommitted"));
    assert_eq!(
        fs::read_to_string(retained.join(".hidden")).unwrap(),
        "test"
    );
    let reopened = WorkspaceManager::open(home).unwrap();
    let report = reopened.scratch_usage(Some(&ids[1])).unwrap();
    assert_eq!(report[0].status, "recovery");
    assert_eq!(report[0].recovery, [retained.clone()]);
    assert!(
        !reopened
            .store()
            .gc(false, false)
            .unwrap()
            .orphaned_quarantine
            .contains(&retained)
    );
}

#[test]
fn scratch_cleanup_treats_legacy_drift_as_blocked_until_review() {
    let (_tmp, _, m) = setup();
    let (id, root) = fixture(&m);
    m.checkpoint(&id, None).unwrap();
    let meta = root.metadata().unwrap();
    let created = meta
        .created()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let key = format!("{}:{}:{}", meta.dev() + 3, meta.ino(), created.as_nanos());
    m.store()
        .db()
        .set_scratch_identity(&id, Some(&key))
        .unwrap();
    let preview = m.preview_scratch(std::slice::from_ref(&id)).unwrap();
    assert_eq!(preview.items[0].status, "identity_review");
    assert!(preview.confirmation.is_none());
    assert!(root.join(".hidden").exists());
    assert_eq!(m.store().db().scratch_identity(&id).unwrap().unwrap(), key);
    let scope = IdentityScope::Workspace(&id);
    let repair = m.repair_identities(scope, None).unwrap();
    m.repair_identities(scope, repair.confirmation.as_deref())
        .unwrap();
    assert_eq!(m.scratch_usage(Some(&id)).unwrap()[0].status, "ready");
}

#[test]
fn scratch_cleanup_keeps_symlink_targets_and_read_only_hardlinks_untouched() {
    let (tmp, _, m) = setup();
    let (id, dir) = fixture(&m);
    let source = tmp.path().join("valuable");
    fs::write(&source, "origin").unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o400)).unwrap();
    fs::hard_link(&source, dir.join("cache-link")).unwrap();
    symlink(tmp.path(), dir.join("build/link-to-parent")).unwrap();
    let ids = [id];
    let p = m.preview_scratch(&ids).unwrap();
    assert!(p.items[0].usage.as_ref().unwrap().private_bytes.is_none());
    let result = m
        .clean_scratch(&ids, p.confirmation.as_deref().unwrap())
        .unwrap();
    assert_eq!(result.cleaned, ids);
    assert_eq!(source.metadata().unwrap().mode() & 0o777, 0o400);
    assert_eq!(fs::read_to_string(source).unwrap(), "origin");
}
