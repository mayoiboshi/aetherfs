use super::*;

#[test]
fn interrupted_rollback_recovers_the_committed_side_exactly_once() {
    use aetherfs_cas::{JournalEntry, JournalOp, JournalPhase};
    for committed in [false, true] {
        let (_tmp, home, mgr) = setup();
        let ws = mgr.spawn(Default::default()).unwrap();
        let id = &ws.workspace.ws_id;
        let p = &ws.paths;
        let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
        fs::write(p.work.join("bytes"), b"original").unwrap();
        let q = home.quarantine_dir().join("rollback-test");
        let mut entry = JournalEntry::new(JournalOp::Rollback, "rb-rc");
        entry.target_path = Some(p.root.clone());
        entry.quarantine_path = Some(q.clone());
        entry.db_table = Some("workspaces".into());
        entry.db_row_id = Some(id.clone());
        entry.detail = Some(snap);
        entry.phase = JournalPhase::Prepared;
        mgr.store().journals().unwrap().write(&mut entry).unwrap();
        fs::rename(&p.root, &q).unwrap();
        fs::create_dir_all(&p.work).unwrap();
        fs::write(p.work.join("bytes"), b"replacement").unwrap();
        if committed {
            mgr.store().db().save_restored_workspace(
                &mgr.get_workspace(id).unwrap(), None, Some(&entry.op_id)
            ).unwrap();
        }
        drop(mgr);
        let mgr = WorkspaceManager::open(home).unwrap();
        let report = mgr.store().repair().unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.restored, usize::from(!committed));
        assert_eq!(report.completed, usize::from(committed));
        let expected = if committed { "replacement" } else { "original" };
        assert_eq!(fs::read_to_string(p.work.join("bytes")).unwrap(), expected);
        if !committed {
            let other = q.with_extension("uncommitted").join("work/bytes");
            mgr.store().gc(true, false).unwrap();
            assert_eq!(fs::read(other).unwrap(), b"replacement");
        }
        let second = mgr.store().repair().unwrap();
        assert!(second.errors.is_empty());
        assert_eq!(second.restored + second.completed + second.rolled_back, 0);
        assert_eq!(fs::read_to_string(p.work.join("bytes")).unwrap(), expected);
    }
}

#[test]
fn scratch_without_a_trusted_record_survives_cold_cycles() {
    let (_tmp, _, mgr) = setup();
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    mgr.store().db().set_scratch_identity(id, None).unwrap();
    let file = ws.paths.work.join("scratch/legacy");
    fs::write(&file, b"keep").unwrap();
    for _ in 0..3 {
        mgr.dehydrate(id).unwrap();
        mgr.rehydrate(id).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        assert!(!mgr.managed_scratch(id, &ws.paths.work).unwrap());
    }
}

#[test]
fn live_command_blocks_swaps_and_gc_but_allows_checkpoints() {
    let (_tmp, _, mgr) = setup();
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let other = WorkspaceManager::open(mgr.home().clone()).unwrap();
    let lease = mgr.workspace_guard(id, false).unwrap();
    let snap = other.checkpoint(id, None).unwrap().snapshot.snap_id;
    assert_eq!(other.dehydrate(id).unwrap_err().error_code(), "WORKSPACE_BUSY");
    assert_eq!(other.rollback(id, &snap).unwrap_err().error_code(), "WORKSPACE_BUSY");
    assert!(other.store().gc(true, false).is_err());
    assert!(other.store().repair().is_err());
    drop(lease);
    other.dehydrate(id).unwrap();
}

#[test]
fn interrupted_dehydrate_restores_all_moved_directories() {
    use aetherfs_cas::{JournalEntry, JournalOp};
    let (_tmp, home, mgr) = setup();
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let p = &ws.paths;
    fs::write(p.outputs.join("answer"), "report").unwrap();
    fs::write(p.tmp.join("state"), "temp").unwrap();
    let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    let q = home.quarantine_dir().join("interrupted");
    let mut entry = JournalEntry::new(JournalOp::Dehydrate, "dehydrating");
    entry.target_path = Some(p.root.clone());
    entry.quarantine_path = Some(q.clone());
    entry.db_table = Some("workspaces".into());
    entry.db_row_id = Some(id.clone());
    entry.detail = Some(snap);
    mgr.store().journals().unwrap().write(&mut entry).unwrap();
    fs::create_dir(&q).unwrap();
    for name in ["work", "outputs", "tmp"] {
        fs::rename(p.root.join(name), q.join(name)).unwrap();
    }
    fs::create_dir(&p.tmp).unwrap();
    mgr.store().gc(true, false).unwrap();
    let report = mgr.store().repair().unwrap();
    assert!(report.errors.is_empty(), "{report:?}");
    assert_eq!(report.restored, 1);
    assert!(p.work.is_dir());
    assert_eq!(fs::read(p.outputs.join("answer")).unwrap(), b"report");
    assert_eq!(fs::read(p.tmp.join("state")).unwrap(), b"temp");
    assert_eq!(mgr.store().repair().unwrap().restored, 0);
}

#[test]
fn corrupt_blob_and_legacy_snapshot_never_replace_live_data() {
    let (_tmp, _, mgr) = setup();
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let file = ws.paths.work.join("important");
    fs::write(&file, b"survive").unwrap();
    let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    let db = mgr.store().db();
    db.connection().execute("DELETE FROM snapshot_git WHERE snap_id=?1", [&snap]).unwrap();
    assert_eq!(mgr.rollback(id, &snap).unwrap_err().error_code(), "LEGACY_FILE_SNAPSHOT");
    assert_eq!(fs::read(&file).unwrap(), b"survive");
    let bad = mgr.store().blob_path(&aetherfs_cas::hash_bytes(b"survive"));
    fs::set_permissions(&bad, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(bad, b"damaged").unwrap();
    assert!(mgr.dehydrate(id).is_err());
    assert_eq!(mgr.get_workspace(id).unwrap().state, "active");
    assert_eq!(fs::read(file).unwrap(), b"survive");
}

#[test]
fn changed_dependency_survives_fork_and_cold_restore() {
    let (tmp, _, mgr) = setup();
    let (_, env) = make_pnpm_env_base(&mgr, tmp.path());
    let ws = mgr.spawn(SpawnRequest {
        env: EnvMountSpec::EnvId(env.env_id), ..Default::default()
    }).unwrap();
    let id = &ws.workspace.ws_id;
    let path = "node_modules/pkg/index.js";
    fs::write(ws.paths.work.join(path), b"local override").unwrap();
    let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    assert!(mgr.diff(id, Some(&snap), Some("live")).unwrap().files.is_empty());
    let other = mgr.fork(&snap, None, BTreeMap::new()).unwrap();
    assert_eq!(fs::read(other.paths.work.join(path)).unwrap(), b"local override");
    mgr.dehydrate(id).unwrap();
    mgr.rehydrate(id).unwrap();
    assert_eq!(fs::read(ws.paths.work.join(path)).unwrap(), b"local override");
}

fn import(mgr: &WorkspaceManager, dir: &Path) -> SpawnResult {
    mgr.spawn(SpawnRequest {
        source: SpawnSource::Dir { source_dir: dir.into() },
        ..Default::default()
    }).unwrap()
}

#[test]
fn linked_checkout_is_rejected_before_any_checkout() {
    let (tmp, _, mgr) = setup();
    let main = tmp.path().join("main");
    let base = init_git_repo(&main);
    git(&main, &["commit", "--allow-empty", "-m", "second"]);
    let wt = tmp.path().join("group/linked");
    git(&main, &["worktree", "add", "-b", "task", wt.to_str().unwrap()]);
    let before = git(&wt, &["rev-parse", "HEAD"]);
    for source in [
        SpawnSource::Git { repo_path: wt.clone(), rev: Some(base) },
        SpawnSource::Dir { source_dir: wt.parent().unwrap().to_owned() },
    ] {
        let result = mgr.spawn(SpawnRequest { source, ..Default::default() });
        assert_eq!(git(&wt, &["branch", "--show-current"]), "task");
        assert_eq!(git(&wt, &["rev-parse", "HEAD"]), before);
        assert_eq!(result.unwrap_err().exit_code(), 3);
    }
}

#[test]
fn cold_restore_does_not_depend_on_origin_or_live_git() {
    let (tmp, _, mgr) = setup();
    let src = tmp.path().join("src");
    init_git_repo(&src);
    let ws = import(&mgr, &src);
    let id = &ws.workspace.ws_id;
    let dir = &ws.paths.work;
    git(dir, &["switch", "-c", "my-topic"]);
    git(dir, &["commit", "--allow-empty", "-m", "unique local commit"]);
    let head = git(dir, &["rev-parse", "HEAD"]);
    fs::write(dir.join("tracked.txt"), "stash").unwrap();
    git(dir, &["stash", "push", "-m", "in progress"]);
    let stash = git(dir, &["rev-parse", "stash"]);
    fs::write(dir.join("tracked.txt"), "staged").unwrap();
    git(dir, &["add", "tracked.txt"]);
    fs::write(dir.join("tracked.txt"), "unstaged").unwrap();
    fs::write(dir.join(".gitignore"), "ignored\n").unwrap();
    fs::write(dir.join("ignored"), "keep me").unwrap();
    let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    git(dir, &["commit", "-m", "newer"]);
    let child = mgr.fork(&snap, None, BTreeMap::new()).unwrap();
    assert_eq!(git(&child.paths.work, &["rev-parse", "HEAD"]), head);
    mgr.rollback(id, &snap).unwrap();
    mgr.dehydrate(id).unwrap();
    fs::rename(&src, tmp.path().join("offline")).unwrap();
    mgr.store().gc(true, false).unwrap();
    mgr.rehydrate(id).unwrap();
    assert_eq!(git(dir, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(dir, &["branch", "--show-current"]), "my-topic");
    assert_eq!(git(dir, &["rev-parse", "stash"]), stash);
    assert_eq!(git(dir, &["show", ":tracked.txt"]), "staged");
    assert_eq!(fs::read(dir.join("tracked.txt")).unwrap(), b"unstaged");
    assert_eq!(fs::read(dir.join("ignored")).unwrap(), b"keep me");
}

#[test]
fn empty_workspace_runs_and_keeps_repos_created_inside() {
    let (_tmp, _, mgr) = setup();
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let cfg = mgr.build_sandbox_config(id, AgentProfile::Generic, false, true).unwrap();
    aetherfs_sandbox::generate_sbpl(&cfg).unwrap();
    let repo = ws.paths.work.join("repos/a");
    let head = init_git_repo(&repo);
    mgr.dehydrate(id).unwrap();
    mgr.rehydrate(id).unwrap();
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
}

#[test]
fn same_mtime_and_size_cannot_reuse_stale_bytes() {
    let (_tmp, _, mgr) = setup();
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let file = ws.paths.work.join("doc");
    fs::write(&file, "AAAA").unwrap();
    let ts = fs::metadata(&file).unwrap().modified().unwrap();
    mgr.checkpoint(id, None).unwrap();
    fs::write(&file, "BBBB").unwrap();
    fs::File::open(&file).unwrap().set_modified(ts).unwrap();
    mgr.dehydrate(id).unwrap();
    mgr.rehydrate(id).unwrap();
    assert_eq!(fs::read(file).unwrap(), b"BBBB");
}

#[test]
fn exporting_a_patch_does_not_touch_the_real_index() {
    let (tmp, _, mgr) = setup();
    let src = tmp.path().join("src");
    init_git_repo(&src);
    let ws = import(&mgr, &src);
    let out = tmp.path().join("new/out.patch");
    let index = ws.paths.work.join(".git/index");
    fs::write(ws.paths.work.join("new.txt"), "new content\n").unwrap();
    let before = fs::read(&index).unwrap();
    for dry_run in [true, false] {
        let report = mgr.apply(ApplyRequest {
            ws_id: ws.workspace.ws_id.clone(),
            patch_out: Some(out.clone()), dry_run, ..Default::default()
        }).unwrap();
        assert_eq!(report.applied, !dry_run);
        assert_eq!(out.parent().unwrap().exists(), !dry_run);
        assert!(report.files.contains(&"new.txt".to_string()));
        assert_eq!(fs::read(&index).unwrap(), before);
    }
    git(&src, &["apply", "--check", out.to_str().unwrap()]);
}

#[test]
fn multi_preview_includes_pending_commit_and_late_conflict_blocks_all() {
    let (tmp, _, mgr) = setup();
    let src = tmp.path().join("project");
    for name in ["a", "b", "c"] { init_git_repo(&src.join(name)); }
    let ws = import(&mgr, &src);
    git(&ws.paths.work.join("a"), &["commit", "--allow-empty", "-m", "ahead"]);
    fs::write(ws.paths.work.join("b/one"), "pending").unwrap();
    git(&src.join("b"), &["branch", "review"]);
    let req = || ApplyRequest {
        ws_id: ws.workspace.ws_id.clone(), commit_message: Some("ready".into()),
        branch: Some("review".into()), ..Default::default()
    };
    let preview = mgr.apply(ApplyRequest { dry_run: true, ..req() }).unwrap();
    let err = mgr.apply(req()).unwrap_err();
    assert_eq!(err.error_code(), "DELIVERY_CONFIRM_REQUIRED");
    assert_eq!(err.exit_code(), 3);
    assert_eq!(git(&src.join("a"), &["branch", "--list", "review"]), "");
    assert_eq!(git(&ws.paths.work.join("b"), &["status", "--porcelain"]), "?? one");
    assert_eq!(preview.conflicts.len(), 1);
    assert_eq!(preview.repo_results[1].commits_ahead, 1);
    assert!(preview.repo_results[2].skipped_reason.is_some());

    // Immutable delivery flow reports branch conflicts at preview time without creating branches.
    let delivery = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: ws.workspace.ws_id.clone(),
            title: "safety preview".into(),
            summary: None,
            evidence: Vec::new(),
            commit_message: Some("ready".into()),
            branch: Some("review".into()),
        })
        .unwrap();
    let dpreview = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: delivery.delivery.delivery_id.clone(),
            branch: Some("review".into()),
            target_dir: None,
        })
        .unwrap();
    assert!(!dpreview.confirmable);
    assert!(dpreview.plan_id.is_none());
    assert!(dpreview.conflicts.iter().any(|c| c.contains("branch review already exists")));
    assert_eq!(git(&src.join("a"), &["branch", "--list", "review"]), "");
}

#[test]
fn repeated_snapshots_share_entries_and_git_without_sharing_lifetime() {
    let (tmp, _, mgr) = setup();
    let origin = tmp.path().join("repo");
    init_git_repo(&origin);
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin,
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    let id = &ws.workspace.ws_id;
    let db = mgr.store().db();
    let first = mgr.checkpoint(id, None).unwrap();
    let mut head = first.snapshot.snap_id.clone();
    for _ in 0..4 {
        let next = mgr.checkpoint(id, Some("same bytes".into())).unwrap();
        assert!(next.shared_manifest);
        assert_eq!(next.snapshot.parent_snap_id, Some(head));
        head = next.snapshot.snap_id;
        assert_eq!(db.manifest_owner(&head).unwrap(), first.snapshot.snap_id);
        assert_eq!(
            db.get_snapshot_entry(&head, "work", "tracked.txt")
                .unwrap()
                .unwrap()
                .snap_id,
            head
        );
        assert!(
            db.git_manifest(&head)
                .unwrap()
                .unwrap()
                .iter()
                .all(|e| e.snap_id == head)
        );
    }
    let rows: i64 = db
        .connection()
        .query_row("SELECT COUNT(*) FROM snapshot_git", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    assert!(db.delete_snapshot_entries(&head).is_err());
    assert!(
        db.replace_snapshot_entries(&first.snapshot.snap_id, &[])
            .is_err()
    );
    assert!(db.delete_snapshot(&first.snapshot.snap_id).unwrap());
    assert!(db.has_snapshot_git(&head).unwrap());
    assert!(db.list_legacy_snapshot_ids(id).unwrap().is_empty());
    let fork = mgr.fork(&head, None, Default::default()).unwrap();
    mgr.workspace_delete(id, true).unwrap();
    mgr.store().gc(true, true).unwrap();
    mgr.dehydrate(&fork.workspace.ws_id).unwrap();
    mgr.rehydrate(&fork.workspace.ws_id).unwrap();
    assert_eq!(
        fs::read(fork.paths.work.join("tracked.txt")).unwrap(),
        b"line1\nline2\nline3\n"
    );
}
