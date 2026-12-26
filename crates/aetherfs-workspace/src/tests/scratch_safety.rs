use super::*;

#[test]
fn cold_workspace_refuses_file_symlink_or_noise_directory_in_place_of_roots() {
    for variant in 0..3 {
        let (_tmp, _, mgr) = setup();
        let ws = mgr.spawn(Default::default()).unwrap();
        let id = &ws.workspace.ws_id;
        mgr.dehydrate(id).unwrap();
        let p = &ws.paths.work;
        match variant {
            0 => fs::write(p, b"keep").unwrap(),
            1 => symlink("missing", p).unwrap(),
            _ => fs::create_dir_all(p.join(".DS_Store/user-data")).unwrap(),
        }
        assert_eq!(mgr.rehydrate(id).unwrap_err().error_code(), "EXTERNAL_FILES_DETECTED");
        match variant {
            0 => assert_eq!(fs::read(p).unwrap(), b"keep"),
            1 => assert_eq!(fs::read_link(p).unwrap(), Path::new("missing")),
            _ => assert!(p.join(".DS_Store/user-data").exists()),
        }
    }
}

#[test]
fn old_snapshot_cannot_clobber_unsaved_scratch() {
    let (_tmp, _, mgr) = setup();
    let ws = mgr.spawn(SpawnRequest { no_scaffold: true, ..Default::default() }).unwrap();
    let id = &ws.workspace.ws_id;
    let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    mgr.store().db().connection().execute("DELETE FROM snapshot_scratch WHERE snap_id=?1", [&snap]).unwrap();
    let p = ws.paths.work.join("scratch");
    fs::write(&p, b"unsaved").unwrap();
    assert_eq!(mgr.rollback(id, &snap).unwrap_err().error_code(), "LEGACY_SCRATCH_UNKNOWN");
    assert_eq!(fs::read(p).unwrap(), b"unsaved");
}

#[test]
fn cold_retries_and_external_files_never_replace_user_data() {
    let (_tmp, _, mgr) = setup();
    let ws = mgr.spawn(SpawnRequest::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let a = mgr.dehydrate(id).unwrap();
    let b = mgr.dehydrate(id).unwrap();
    assert_eq!(b.reclaimed_logical_bytes, 0);
    assert_eq!(a.final_snapshot_id, b.final_snapshot_id);
    fs::create_dir_all(&ws.paths.work).unwrap();
    let p = ws.paths.work.join("external");
    fs::write(&p, b"keep").unwrap();
    assert_eq!(mgr.dehydrate(id).unwrap_err().error_code(), "EXTERNAL_FILES_DETECTED");
    assert_eq!(mgr.rollback(id, &a.final_snapshot_id).unwrap_err().error_code(), "EXTERNAL_FILES_DETECTED");
    assert_eq!(mgr.rehydrate(id).unwrap_err().error_code(), "EXTERNAL_FILES_DETECTED");
    assert_eq!(fs::read(p).unwrap(), b"keep");
}

#[test]
fn git_scratch_tracks_changes_and_survives_restore() {
    let (tmp, _, mgr) = setup();
    let origin = tmp.path().join("origin");
    init_git_repo(&origin);
    fs::create_dir(origin.join("scratch")).unwrap();
    fs::write(origin.join("scratch/spec.md"), b"original").unwrap();
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-m", "tracked scratch"]);
    let ws = mgr.spawn(SpawnRequest {
        source: SpawnSource::Git { repo_path: origin.clone(), rev: None },
        ..Default::default()
    }).unwrap();
    let id = &ws.workspace.ws_id;
    let spec = ws.paths.work.join("scratch/spec.md");
    let head = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    assert!(mgr.store().db().list_snapshot_entries(&head, None).unwrap()
        .iter().any(|e| e.rel_path == "scratch/spec.md"));
    fs::write(&spec, b"uncommitted").unwrap();
    assert!(mgr.diff(id, None, None).unwrap().files.iter().any(|f| f.rel_path == "scratch/spec.md"));
    mgr.dehydrate(id).unwrap();
    mgr.rehydrate(id).unwrap();
    assert_eq!(fs::read(&spec).unwrap(), b"uncommitted");
    assert_eq!(git(&ws.paths.work, &["show", "HEAD:scratch/spec.md"]), "original");
    assert_eq!(git(&ws.paths.work, &["status", "--porcelain"]), "M scratch/spec.md");
    mgr.rollback(id, &head).unwrap();
    assert_eq!(fs::read(&spec).unwrap(), b"original");
    assert_eq!(fs::read(origin.join("scratch/spec.md")).unwrap(), b"original");
    assert!(git(&origin, &["status", "--porcelain"]).is_empty());
}

#[test]
fn imported_scaffold_names_are_data_including_nested_names() {
    let (tmp, _, mgr) = setup();
    let source = tmp.path().join("source");
    let files = ["scratch/spec", "inputs/spec", "artifacts/spec", "docs/scratch/spec"];
    for rel in files {
        let p = source.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"source").unwrap();
    }
    let ws = mgr.spawn(SpawnRequest {
        source: SpawnSource::Dir { source_dir: source },
        ..Default::default()
    }).unwrap();
    let id = &ws.workspace.ws_id;
    let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    let view = mgr.code_view_tree(id, false).unwrap();
    for rel in files {
        assert!(view.entries.iter().any(|e| e.path == rel), "missing {rel}");
    }
    fs::write(ws.paths.work.join("scratch/spec"), b"local change").unwrap();
    assert!(mgr.inspect_workspace_health(&mgr.get_workspace(id).unwrap(), &ws.paths, false)
        .external_writes_detected);
    assert!(mgr.diff(id, Some(&snap), None).unwrap().files.iter().any(|f| f.rel_path == "scratch/spec"));
    let fork = mgr.fork(&snap, None, BTreeMap::new()).unwrap();
    assert_eq!(fs::read(fork.paths.work.join("scratch/spec")).unwrap(), b"source");
    mgr.dehydrate(id).unwrap();
    mgr.rehydrate(id).unwrap();
    assert_eq!(fs::read(ws.paths.work.join("scratch/spec")).unwrap(), b"local change");
}

#[test]
fn files_and_dangling_symlinks_named_scratch_are_preserved() {
    for link in [false, true] {
        let (tmp, _, mgr) = setup();
        let source = tmp.path().join("source");
        fs::create_dir(&source).unwrap();
        if link {
            symlink("missing", source.join("scratch")).unwrap();
        } else {
            fs::write(source.join("scratch"), b"plain file").unwrap();
        }
        let ws = mgr.spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: source },
            ..Default::default()
        }).unwrap();
        let id = &ws.workspace.ws_id;
        mgr.dehydrate(id).unwrap();
        mgr.rehydrate(id).unwrap();
        let p = ws.paths.work.join("scratch");
        if link {
            assert_eq!(fs::read_link(p).unwrap(), Path::new("missing"));
        } else {
            assert_eq!(fs::read(p).unwrap(), b"plain file");
        }
    }
}

#[test]
fn replacing_an_owned_scratch_never_inherits_exclusion() {
    let (_tmp, _, mgr) = setup();
    let ws = mgr.spawn(SpawnRequest::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let scratch = ws.paths.work.join("scratch");
    fs::write(scratch.join("draft"), b"draft").unwrap();
    let a = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    fs::rename(&scratch, ws.paths.work.join("former")).unwrap();
    fs::create_dir(&scratch).unwrap();
    fs::write(scratch.join("owned-by-user"), b"keep").unwrap();
    mgr.dehydrate(id).unwrap();
    mgr.rehydrate(id).unwrap();
    assert_eq!(fs::read(scratch.join("owned-by-user")).unwrap(), b"keep");
    assert_eq!(fs::read(ws.paths.work.join("former/draft")).unwrap(), b"draft");
    mgr.rollback(id, &a).unwrap();
    assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
    fs::write(scratch.join("temporary"), b"draft").unwrap();
    assert!(mgr.diff(id, Some(&a), None).unwrap().files.is_empty());
}

#[test]
fn managed_scratch_is_fresh_on_fork_and_spawn_but_bare_stays_bare() {
    let (_tmp, _, mgr) = setup();
    for bare in [false, true] {
        let ws = mgr.spawn(SpawnRequest { no_scaffold: bare, ..Default::default() }).unwrap();
        let snap = mgr.checkpoint(&ws.workspace.ws_id, None).unwrap().snapshot.snap_id;
        let fork = mgr.fork(&snap, None, BTreeMap::new()).unwrap();
        let spawn = mgr.spawn(SpawnRequest {
            source: SpawnSource::Snapshot { snap_id: snap },
            ..Default::default()
        }).unwrap();
        for child in [fork, spawn] {
            let scratch = child.paths.work.join("scratch");
            assert_eq!(scratch.is_dir(), !bare);
            if !bare {
                fs::write(scratch.join("draft"), b"ignore").unwrap();
                mgr.dehydrate(&child.workspace.ws_id).unwrap();
                mgr.rehydrate(&child.workspace.ws_id).unwrap();
                assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);
            }
        }
    }
}
