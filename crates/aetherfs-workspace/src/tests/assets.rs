use super::*;
use std::os::unix::fs::MetadataExt;

fn project(m: &WorkspaceManager, name: &str) -> String {
    m.project_create(CreateProjectRequest {
        name: name.into(),
        root_path: None,
        description: None,
        create_default_workspace: false,
    })
    .unwrap()
    .project
    .project_id
}
fn task(m: &WorkspaceManager, p: &str) -> SpawnResult {
    m.spawn(SpawnRequest {
        project_id: Some(p.into()),
        ..Default::default()
    })
    .unwrap()
}
fn game(dir: &Path) -> PathBuf {
    let path = dir.join("测试游戏 01");
    fs::create_dir_all(path.join("Data")).unwrap();
    fs::write(
        path.join("Data/package.dat"),
        b"only in the source and asset library",
    )
    .unwrap();
    symlink("Data/package.dat", path.join("asset-link")).unwrap();
    path
}

#[test]
fn asset_is_one_read_only_copy_with_independent_mounts_and_no_snapshot_payload() {
    let (tmp, _, mgr) = setup();
    let pid = project(&mgr, "Library");
    let src = game(tmp.path());
    let (a, reused) = mgr.import_project_asset(&pid, &src, None).unwrap();
    assert!(!reused);
    let (again, duplicate) = mgr
        .import_project_asset(&pid, &src, Some("Other name"))
        .unwrap();
    assert!(duplicate);
    assert_eq!(a.asset_id, again.asset_id);
    let first = task(&mgr, &pid);
    let second = task(&mgr, &pid);
    let id = &a.asset_id;
    let ws = &first.workspace.ws_id;
    let sibling = &second.workspace.ws_id;
    let link = first.paths.work.join("inputs").join(&a.name);
    let other = second.paths.work.join("inputs").join(&a.name);
    mgr.mount_asset(ws, id).unwrap();
    mgr.mount_asset(ws, id).unwrap();
    assert!(link.is_symlink());
    assert!(!other.exists());
    mgr.mount_asset(sibling, id).unwrap();
    assert_eq!(link.canonicalize().unwrap(), other.canonicalize().unwrap());
    let file = link.join("Data/package.dat");
    let src_file = src.join("Data/package.dat");
    assert_ne!(
        file.metadata().unwrap().ino(),
        src_file.metadata().unwrap().ino()
    );
    assert_eq!(file.metadata().unwrap().mode() & 0o222, 0);
    assert!(fs::write(&file, "no").is_err());
    assert!(fs::write(link.join("no.txt"), "no").is_err());
    fs::write(src_file, "updated original").unwrap();
    assert_eq!(
        mgr.import_project_asset(&pid, &src, None)
            .unwrap_err()
            .error_code(),
        "ASSET_NAME_TAKEN"
    );
    assert_eq!(
        fs::read(link.join("asset-link")).unwrap(),
        b"only in the source and asset library"
    );
    mgr.verify_project_asset(&pid, id).unwrap();
    // If any content scan follows this link, an unprivileged test process
    // will fail on the first unreadable directory.
    let sub = link.join("Data");
    fs::set_permissions(&sub, fs::Permissions::from_mode(0)).unwrap();
    assert!(fs::read_dir(&sub).is_err());
    fs::write(first.paths.work.join("inputs/local.md"), "ordinary input").unwrap();
    let ck = mgr.checkpoint(ws, None).unwrap();
    let repeated = mgr.checkpoint(ws, None).unwrap();
    assert!(repeated.shared_manifest);
    assert_eq!(ck.asset_ids, vec![id.clone()]);
    let db = mgr.store().db();
    for cp in [&ck, &repeated] {
        let sid = &cp.snapshot.snap_id;
        let entries = db.list_snapshot_entries(sid, None).unwrap();
        let mount: Vec<_> = entries
            .iter()
            .filter(|e| e.rel_path.starts_with("inputs/测试游戏"))
            .collect();
        assert_eq!(mount.len(), 1);
        assert_eq!(mount[0].kind, "symlink");
        assert!(mount[0].blob_hash.is_none());
        assert_eq!(db.snapshot_assets(sid).unwrap()[0].asset_id, *id);
        assert!(
            db.get_snapshot_entry(sid, "work", "inputs/local.md")
                .unwrap()
                .unwrap()
                .blob_hash
                .is_some()
        );
        assert!(
            mgr.diff(ws, Some(sid), Some("live"))
                .unwrap()
                .files
                .is_empty()
        );
    }
    assert!(
        db.get_blob(&aetherfs_cas::hash_bytes(
            b"only in the source and asset library"
        ))
        .unwrap()
        .is_none()
    );
    let stats = mgr.store().storage_stats().unwrap();
    assert_eq!(
        (
            stats.asset_count,
            stats.asset_mount_count,
            stats.assets_logical_bytes
        ),
        (1, 2, a.logical_bytes)
    );
    assert_eq!(mgr.workspace_detail(ws).unwrap().mounted_assets.len(), 1);
    assert!(
        mgr.workspace_folder_tree(ws, "inputs")
            .unwrap()
            .files
            .iter()
            .all(|f| f.rel_path == "local.md")
    );
    fs::set_permissions(sub, fs::Permissions::from_mode(0o500)).unwrap();
    mgr.unmount_asset(ws, id).unwrap();
    assert!(!link.exists() && other.exists());
    mgr.unmount_asset(sibling, id).unwrap();
    assert_eq!(
        mgr.delete_project_asset(&pid, id).unwrap_err().error_code(),
        "ASSET_IN_USE"
    );
    mgr.store().gc(true, true).unwrap();
    mgr.rollback(ws, &ck.snapshot.snap_id).unwrap();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "only in the source and asset library"
    );
    mgr.workspace_delete(ws, true).unwrap();
    mgr.delete_project_asset(&pid, id).unwrap();
    assert!(mgr.list_project_assets(&pid).unwrap().is_empty());
}

#[test]
fn asset_references_follow_history_across_forks_and_cold_restore() {
    let (tmp, _, mgr) = setup();
    let p = project(&mgr, "One");
    let foreign = project(&mgr, "Other");
    let task = task(&mgr, &p);
    let ws = &task.workspace.ws_id;
    let a = mgr
        .import_project_asset(&p, &game(tmp.path()), None)
        .unwrap()
        .0;
    let before = mgr.checkpoint(ws, None).unwrap().snapshot.snap_id;
    mgr.mount_asset(ws, &a.asset_id).unwrap();
    let after = mgr.checkpoint(ws, None).unwrap().snapshot.snap_id;
    let link = task.paths.work.join("inputs").join(&a.name);
    mgr.unmount_asset(ws, &a.asset_id).unwrap();
    assert_eq!(
        mgr.project_delete(&p, true, true).unwrap_err().error_code(),
        "PROJECT_HAS_ASSETS"
    );
    assert!(
        mgr.spawn(SpawnRequest {
            project_id: Some(foreign),
            source: SpawnSource::Snapshot {
                snap_id: after.clone()
            },
            ..Default::default()
        })
        .is_err()
    );
    for (sid, expected) in [(&after, true), (&before, false)] {
        mgr.rollback(ws, sid).unwrap();
        assert_eq!(link.exists(), expected);
        assert_eq!(mgr.workspace_assets(ws).unwrap().len(), expected as usize);
        let fork = mgr.fork(sid, None, Default::default()).unwrap();
        let spawned = mgr
            .spawn(SpawnRequest {
                source: SpawnSource::Snapshot {
                    snap_id: sid.clone(),
                },
                ..Default::default()
            })
            .unwrap();
        for dest in [fork, spawned] {
            let id = &dest.workspace.ws_id;
            assert_eq!(mgr.workspace_assets(id).unwrap().len(), expected as usize);
            assert_eq!(
                mgr.store()
                    .db()
                    .snapshot_assets(dest.workspace.head_snapshot_id.as_deref().unwrap())
                    .unwrap()
                    .len(),
                expected as usize
            );
            mgr.dehydrate(id).unwrap();
            mgr.store().gc(true, true).unwrap();
            mgr.rehydrate(id).unwrap();
            assert_eq!(
                dest.paths.work.join("inputs").join(&a.name).exists(),
                expected
            );
            assert_eq!(mgr.workspace_assets(id).unwrap().len(), expected as usize);
            mgr.workspace_delete(id, true).unwrap();
        }
    }
    mgr.workspace_delete(ws, true).unwrap();
    mgr.delete_project_asset(&p, &a.asset_id).unwrap();
}

#[test]
fn asset_mount_conflicts_preserve_local_data_and_cross_project_boundaries() {
    let (tmp, _, mgr) = setup();
    let p = project(&mgr, "One");
    let t = task(&mgr, &p);
    let ws = &t.workspace.ws_id;
    let other = task(&mgr, &project(&mgr, "Other"));
    let src = game(tmp.path());
    let (a, _) = mgr.import_project_asset(&p, &src, None).unwrap();
    let id = &a.asset_id;
    let path = t.paths.work.join("inputs").join(&a.name);
    assert!(mgr.mount_asset(&other.workspace.ws_id, id).is_err());
    assert!(
        mgr.mount_asset(&mgr.spawn(Default::default()).unwrap().workspace.ws_id, id)
            .is_err()
    );
    fs::write(&path, "user").unwrap();
    assert_eq!(
        mgr.mount_asset(ws, id).unwrap_err().error_code(),
        "ASSET_MOUNT_CONFLICT"
    );
    assert_eq!(fs::read(&path).unwrap(), b"user");
    fs::remove_file(&path).unwrap();
    let _busy = mgr.workspace_guard(ws, false).unwrap();
    assert_eq!(
        mgr.mount_asset(ws, id).unwrap_err().error_code(),
        "WORKSPACE_BUSY"
    );
    drop(_busy);
    mgr.mount_asset(ws, id).unwrap();
    assert_eq!(
        mgr.delete_from_inputs(ws, &a.name)
            .unwrap_err()
            .error_code(),
        "ASSET_READ_ONLY"
    );
    assert!(
        mgr.delete_from_inputs(ws, &format!("{}/asset-link", a.name))
            .is_err()
    );
    assert!(
        mgr.import_to_inputs(ws, &[src.clone()], Some(&a.name))
            .is_err()
    );
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("mine"), "keep").unwrap();
    assert_eq!(
        mgr.checkpoint(ws, None).unwrap_err().error_code(),
        "ASSET_MOUNT_CHANGED"
    );
    assert!(mgr.unmount_asset(ws, id).is_err());
    assert_eq!(fs::read(path.join("mine")).unwrap(), b"keep");
    fs::rename(&path, t.paths.work.join("saved")).unwrap();
    mgr.mount_asset(ws, id).unwrap();
    mgr.unmount_asset(ws, id).unwrap();
    assert!(mgr.workspace_delete_preflight(ws).unwrap().requires_force);
    mgr.delete_project_asset(&p, id).unwrap();
    symlink(tmp.path().join("external"), src.join("escape")).unwrap();
    assert_eq!(
        mgr.import_project_asset(&p, &src, None)
            .unwrap_err()
            .error_code(),
        "ASSET_UNSAFE_LINK"
    );
    assert!(mgr.list_project_assets(&p).unwrap().is_empty());
}

#[test]
fn asset_links_never_enter_root_git_candidates() {
    let (tmp, _, mgr) = setup();
    let src = tmp.path().join("src");
    init_git_repo(&src);
    let p = mgr
        .project_create(CreateProjectRequest {
            name: "Git".into(),
            root_path: Some(src.clone()),
            description: None,
            create_default_workspace: true,
        })
        .unwrap();
    let ws = p.project.default_ws_id.unwrap();
    let work = mgr.workspace_paths(&ws).unwrap().work;
    let file = tmp.path().join("game [a] ?.dat");
    fs::write(&file, "test binary").unwrap();
    let a = mgr
        .import_project_asset(&p.project.project_id, &file, None)
        .unwrap()
        .0;
    mgr.mount_asset(&ws, &a.asset_id).unwrap();
    assert_eq!(git(&work, &["status", "--porcelain"]), "");
    assert_eq!(git(&src, &["status", "--porcelain"]), "");
    fs::write(work.join("tracked.txt"), "edited").unwrap();
    let d = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: ws.clone(),
            title: "review".into(),
            branch: None,
            summary: None,
            evidence: vec![],
            commit_message: None,
        })
        .unwrap();
    assert_eq!(d.repos[0].changed_files_json, r#"["tracked.txt"]"#);
    let link = work.join("inputs").join(&a.name);
    fs::write(work.join(".gitignore"), "!/inputs/*\n").unwrap();
    let deliver = || {
        mgr.delivery_create(DeliveryCreateRequest {
            ws_id: ws.clone(),
            title: "with a negated .gitignore".into(),
            branch: None,
            summary: None,
            evidence: vec![],
            commit_message: None,
        })
    };
    let negated = deliver().unwrap();
    assert!(!negated.repos[0].changed_files_json.contains("inputs/"));
    assert!(link.is_symlink());
    let spec = format!(":(literal)inputs/{}", a.name);
    git(&work, &["add", "-f", "--", &spec]);
    assert_eq!(deliver().unwrap_err().error_code(), "ASSET_GIT_TRACKED");
    assert_eq!(
        mgr.unmount_asset(&ws, &a.asset_id)
            .unwrap_err()
            .error_code(),
        "ASSET_GIT_TRACKED"
    );
    assert!(link.is_symlink());
    git(&work, &["reset", "HEAD", "--", &spec]);
    mgr.unmount_asset(&ws, &a.asset_id).unwrap();
    assert!(
        !fs::read_to_string(work.join(".git/info/exclude"))
            .unwrap()
            .contains(&a.asset_id)
    );
    mgr.workspace_delete(&ws, true).unwrap();
    mgr.delete_project_asset(&p.project.project_id, &a.asset_id)
        .unwrap();
}

#[test]
fn interrupted_asset_import_and_removal_follow_the_database_commit() {
    use aetherfs_cas::{JournalEntry, JournalOp};
    for operation in [JournalOp::AssetImport, JournalOp::AssetRemove] {
        for keep in [true, false] {
            let (tmp, _, m) = setup();
            let p = project(&m, "Repair");
            let (a, _) = m.import_project_asset(&p, &game(tmp.path()), None).unwrap();
            let id = &a.asset_id;
            let root = m.asset_path(&a).unwrap().parent().unwrap().to_owned();
            let saved = root.with_file_name(format!(".removing-{id}"));
            let mut entry = JournalEntry::new(operation, "test-asset-recovery");
            entry.target_path = Some(root.clone());
            entry.db_row_id = Some(id.clone());
            if operation == JournalOp::AssetRemove {
                entry.quarantine_path = Some(saved.clone());
                fs::rename(&root, &saved).unwrap();
            }
            m.store().journals().unwrap().write(&mut entry).unwrap();
            if !keep {
                assert!(m.store().db().remove_asset(&p, id).unwrap());
            }
            for _ in 0..2 {
                let report = m.store().repair().unwrap();
                assert!(report.errors.is_empty(), "{:?}", report.errors);
                assert!(!saved.exists());
                assert_eq!(root.exists(), keep);
                assert_eq!(m.list_project_assets(&p).unwrap().len(), usize::from(keep));
                if keep {
                    m.verify_project_asset(&p, id).unwrap();
                }
            }
            if keep {
                m.delete_project_asset(&p, id).unwrap();
            }
        }
    }
}

#[test]
fn asset_verify_checks_deep_content_while_checkpoints_only_check_the_mount() {
    let (tmp, _, m) = setup();
    let p = project(&m, "Verification");
    let (a, _) = m.import_project_asset(&p, &game(tmp.path()), None).unwrap();
    let t = task(&m, &p);
    let ws = &t.workspace.ws_id;
    m.mount_asset(ws, &a.asset_id).unwrap();
    let file = m.asset_path(&a).unwrap().join("Data/package.dat");
    // Simulate damage from outside the managed session, including restoration
    // of original mode bits. A checkpoint must not claim deep verification.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&file, b"unexpected content").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(
        m.checkpoint(ws, None).unwrap().asset_ids,
        vec![a.asset_id.clone()]
    );
    assert_eq!(
        m.verify_project_asset(&p, &a.asset_id)
            .unwrap_err()
            .error_code(),
        "ASSET_CHANGED"
    );
    m.workspace_delete(ws, true).unwrap();
    m.delete_project_asset(&p, &a.asset_id).unwrap();
}

#[test]
fn cloned_backup_requires_explicit_verified_rebind_and_preserves_snapshots() {
    let (tmp, _, m) = setup();
    let p = project(&m, "Restored asset");
    let a = m
        .import_project_asset(&p, &game(tmp.path()), None)
        .unwrap()
        .0;
    let task = task(&m, &p);
    let ws = &task.workspace.ws_id;
    m.mount_asset(ws, &a.asset_id).unwrap();
    let snap = m.checkpoint(ws, None).unwrap().snapshot.snap_id;
    let data = m.asset_path(&a).unwrap();
    let root = data.parent().unwrap();
    let saved = root.with_file_name("offline-backup");
    fs::rename(root, &saved).unwrap();
    aetherfs_apfs::clone_path(&saved, root).unwrap();
    assert_eq!(
        m.checkpoint(ws, None).unwrap_err().error_code(),
        "ASSET_UNAVAILABLE"
    );
    let file = data.join("Data/package.dat");
    let original = fs::read(&file).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&file, b"different game").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
    assert_eq!(
        m.rebind_restored_asset(&p, &a.asset_id)
            .unwrap_err()
            .error_code(),
        "ASSET_CHANGED"
    );
    assert!(m.check_live_assets(ws).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&file, &original).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
    m.rebind_restored_asset(&p, &a.asset_id).unwrap();
    m.check_live_assets(ws).unwrap();
    m.rollback(ws, &snap).unwrap();
    assert_eq!(
        fs::read(
            task.paths
                .work
                .join("inputs")
                .join(&a.name)
                .join("asset-link")
        )
        .unwrap(),
        original
    );
    aetherfs_apfs::remove_tree_force(&saved).unwrap();
    m.workspace_delete(ws, true).unwrap();
    m.delete_project_asset(&p, &a.asset_id).unwrap();
}

#[test]
fn catalog_title_survives_reopen_without_touching_mounts_or_checkpoints() {
    let (tmp, home, mgr) = setup();
    let pid = project(&mgr, "Collection");
    let t = task(&mgr, &pid);
    let w = &t.workspace.ws_id;
    let original = "sample-05";
    let source = game(tmp.path());
    let (a, _) = mgr
        .import_project_asset(&pid, &source, Some(original))
        .unwrap();
    let id = &a.asset_id;
    let path = mgr.asset_path(&a).unwrap();
    let root_inode = path.symlink_metadata().unwrap().ino();
    let link = t.paths.work.join("inputs").join(original);
    assert_eq!(a.display_name, original);
    mgr.mount_asset(w, id).unwrap();
    let link_inode = link.symlink_metadata().unwrap().ino();
    let child = path.join("Data");
    let file = child.join("package.dat");
    let inode = file.metadata().unwrap().ino();
    let checkpoints: Vec<_> = (0..7)
        .map(|_| mgr.checkpoint(w, None).unwrap().snapshot)
        .collect();
    let history = mgr.store().db().asset_history(w).unwrap();
    let info = mgr.get_workspace(w).unwrap();
    let mut expected = mgr.list_project_assets(&pid).unwrap().remove(0);
    let title = "日本語 / 示例：『星の旅』 & <五>";
    expected.display_name = title.to_owned();
    // Renaming must not inventory the asset, even on the first edit of a v5 library.
    fs::set_permissions(&child, fs::Permissions::from_mode(0)).unwrap();
    assert!(fs::read_dir(&child).is_err());
    assert_eq!(
        mgr.set_asset_display_name(&pid, id, Some(title), Some(original))
            .unwrap(),
        expected
    );
    assert_eq!(
        mgr.set_asset_display_name(&pid, id, Some(title), Some(title))
            .unwrap(),
        expected
    );
    drop(mgr);

    let mgr = WorkspaceManager::open(home).unwrap();
    let db = mgr.store().db();
    assert_eq!(mgr.workspace_assets(w).unwrap(), vec![expected.clone()]);
    assert_eq!(
        mgr.project_show(&pid).unwrap().assets,
        vec![expected.clone()]
    );
    assert_eq!(mgr.get_workspace(w).unwrap(), info);
    assert_eq!(db.list_snapshots_for_workspace(w).unwrap(), checkpoints);
    assert_eq!(db.asset_history(w).unwrap(), history);
    for snap in &checkpoints {
        let mounted = db.snapshot_assets(&snap.snap_id).unwrap();
        assert_eq!(mounted, vec![expected.clone()]);
        let entry = db
            .get_snapshot_entry(&snap.snap_id, "work", "inputs/sample-05")
            .unwrap()
            .unwrap();
        assert_eq!(entry.symlink_target.as_deref(), path.to_str());
    }
    assert_eq!(link.symlink_metadata().unwrap().ino(), link_inode);
    assert_eq!(link.read_link().unwrap(), path);
    assert_eq!(path.symlink_metadata().unwrap().ino(), root_inode);
    assert_eq!(expected.snapshot_count, 7);
    fs::set_permissions(&child, fs::Permissions::from_mode(0o500)).unwrap();
    assert_eq!(file.metadata().unwrap().ino(), inode);
    assert_eq!(mgr.verify_project_asset(&pid, id).unwrap().digest, a.digest);

    let fork = mgr
        .fork(&checkpoints[2].snap_id, None, BTreeMap::new())
        .unwrap();
    assert_eq!(
        fork.paths
            .work
            .join("inputs/sample-05")
            .read_link()
            .unwrap(),
        path
    );
    mgr.unmount_asset(w, id).unwrap();
    mgr.rollback(w, &checkpoints[0].snap_id).unwrap();
    assert_eq!(link.read_link().unwrap(), path);
    assert_eq!(mgr.workspace_assets(w).unwrap()[0].display_name, title);
    let (_, reused) = mgr
        .import_project_asset(&pid, &source, Some("alias"))
        .unwrap();
    assert!(reused);
    assert_eq!(mgr.list_project_assets(&pid).unwrap().len(), 1);
    assert_eq!(
        mgr.list_project_assets(&pid).unwrap()[0].display_name,
        title
    );
    mgr.set_asset_display_name(&pid, id, None, Some(title))
        .unwrap();
    assert_eq!(
        mgr.workspace_assets(&fork.workspace.ws_id).unwrap()[0].display_name,
        original
    );
    assert_eq!(link.read_link().unwrap(), path);
}

#[test]
fn display_name_is_scoped_by_asset_id_and_never_becomes_a_path() {
    let (tmp, _, mgr) = setup();
    let p = project(&mgr, "Files");
    let other = project(&mgr, "Other");
    let src = tmp.path().join("file");
    fs::write(&src, "1").unwrap();
    let (a, _) = mgr.import_project_asset(&p, &src, Some("One")).unwrap();
    fs::write(&src, "2").unwrap();
    let (b, _) = mgr.import_project_asset(&p, &src, Some("Two")).unwrap();
    let name = "../two / file: <html> 'quoted' 一";
    let id = &a.asset_id;
    let set = |title: &str| mgr.set_asset_display_name(&p, id, Some(title), None);
    assert_eq!(
        mgr.set_asset_display_name(&other, id, Some(name), None)
            .unwrap_err()
            .error_code(),
        "NOT_FOUND"
    );
    for title in [
        "",
        "   ",
        "bad\nname",
        "bad\0name",
        "bad\u{2028}name",
        &"猫".repeat(257),
    ] {
        assert_eq!(set(title).unwrap_err().error_code(), "USAGE_ERROR");
    }
    assert_eq!(set(&format!(" {name} ")).unwrap().display_name, name);
    assert_eq!(
        mgr.set_asset_display_name(&p, id, Some("Replacement"), Some("One"))
            .unwrap_err()
            .error_code(),
        "ASSET_DISPLAY_NAME_CHANGED"
    );
    assert_eq!(
        mgr.set_asset_display_name(&p, &b.asset_id, Some(name), None)
            .unwrap()
            .display_name,
        name
    );
    let t = task(&mgr, &p);
    for asset in [&a, &b] {
        assert_eq!(
            mgr.mount_asset(&t.workspace.ws_id, &asset.asset_id)
                .unwrap()
                .display_name,
            name
        );
        assert!(t.paths.work.join("inputs").join(&asset.name).is_symlink());
    }
    assert_eq!(
        fs::read_dir(t.paths.work.join("inputs")).unwrap().count(),
        2
    );
    mgr.unmount_asset(&t.workspace.ws_id, id).unwrap();
    mgr.delete_project_asset(&p, id).unwrap();
    let count: i64 = mgr
        .store()
        .db()
        .connection()
        .query_row("SELECT count(*) FROM asset_display_names", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    let kept = mgr.list_project_assets(&p).unwrap();
    assert_eq!(kept[0].name, "Two");
    assert_eq!(kept[0].display_name, name);
}
