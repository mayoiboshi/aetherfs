use super::*;

fn finalize(m: &WorkspaceManager, id: &str, title: &str) -> Result<DeliveryDetail, WorkspaceError> {
    m.delivery_create(DeliveryCreateRequest {
        ws_id: id.into(),
        title: title.into(),
        summary: Some(format!("Notes for {title}")),
        commit_message: None,
        evidence: vec![format!("Test {title}")],
        branch: None,
    })
}

fn publish(m: &WorkspaceManager, ws: &SpawnResult, title: &str) {
    m.publish(PublishRequest {
        ws_id: ws.workspace.ws_id.clone(),
        rel_path: "note".into(),
        title: Some(title.into()),
        kind: None,
        summary: None,
    })
    .unwrap();
}

fn preview(
    m: &WorkspaceManager,
    id: &str,
    target: &Path,
) -> Result<DeliveryApplyPlanReport, WorkspaceError> {
    m.apply_delivery_dry_run(DeliveryApplyDryRunRequest {
        delivery_id: id.into(),
        branch: None,
        target_dir: Some(target.into()),
    })
}

#[test]
fn unchanged_content_skips_even_after_touch_intermediate_checkpoint_and_revert() {
    let (_tmp, _, m) = setup();
    let ws = m.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let path = ws.paths.work.join("draft");
    fs::write(&path, b"same").unwrap();
    let original = finalize(&m, id, "First").unwrap();
    let first = &original.delivery.delivery_id;
    fs::write(&path, b"changed").unwrap();
    m.checkpoint(id, None).unwrap();
    fs::write(&path, b"same").unwrap();
    let before = m.get_workspace(id).unwrap();
    let db = m.store().db();
    let snaps = db.list_snapshots_for_workspace(id).unwrap();
    for title in ["New title", "Retry"] {
        let err = finalize(&m, id, title).unwrap_err();
        assert_eq!(err.error_code(), "DELIVERY_UNCHANGED");
        assert_eq!(
            err.next_command(),
            Some(format!("afs delivery show {first}").as_str())
        );
    }
    assert_eq!(m.get_workspace(id).unwrap(), before);
    assert_eq!(db.list_snapshots_for_workspace(id).unwrap(), snaps);
    assert_eq!(m.delivery_list(Some(id)).unwrap(), vec![original.delivery]);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    finalize(&m, id, "Mode changed").unwrap();
    fs::remove_file(&path).unwrap();
    finalize(&m, id, "Removed").unwrap();
    symlink("a", &path).unwrap();
    finalize(&m, id, "Link").unwrap();
    fs::remove_file(&path).unwrap();
    symlink("b", &path).unwrap();
    finalize(&m, id, "Retargeted").unwrap();
    fs::write(ws.paths.outputs.join("old.bin"), [0, 1, 2]).unwrap();
    finalize(&m, id, "Output").unwrap();
    fs::write(ws.paths.outputs.join("old.bin"), [0, 2, 1]).unwrap();
    finalize(&m, id, "Binary changed").unwrap();
}

#[test]
fn publishing_different_bytes_matters_even_when_draft_is_identical() {
    let (_tmp, _, m) = setup();
    let ws = m.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let file = ws.paths.artifacts_dir.join("note");
    fs::write(&file, "working draft").unwrap();
    finalize(&m, id, "Unpublished").unwrap();
    publish(&m, &ws, "First");
    let first = finalize(&m, id, "Published").unwrap();
    publish(&m, &ws, "Only a new title");
    assert_eq!(
        finalize(&m, id, "Duplicate").unwrap_err().error_code(),
        "DELIVERY_UNCHANGED"
    );
    fs::write(&file, "export these bytes").unwrap();
    publish(&m, &ws, "Next publication");
    fs::write(&file, "working draft").unwrap();
    let second = finalize(&m, id, "Export changed").unwrap();
    assert_ne!(first.artifacts[0].blob_hash, second.artifacts[0].blob_hash);
    let did = &second.delivery.delivery_id;
    m.delivery_revoke(did, Some(id)).unwrap();
    let next = finalize(&m, id, "New active version").unwrap();
    assert_eq!(next.artifacts[0].blob_hash, second.artifacts[0].blob_hash);
}

#[test]
fn revocation_retains_history_invalidates_every_plan_and_falls_back() {
    let (tmp, _, m) = setup();
    let ws = m.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let note = ws.paths.artifacts_dir.join("note");
    fs::write(&note, "initial").unwrap();
    publish(&m, &ws, "Note");
    let first = finalize(&m, id, "First").unwrap();
    let original = m.get_workspace(id).unwrap();
    fs::write(&note, "later draft").unwrap();
    let second = finalize(&m, id, "Second").unwrap();
    let did = &second.delivery.delivery_id;
    let db = m.store().db();
    let snaps = db.list_snapshots_for_workspace(id).unwrap();
    let t = tmp.path().join("target");
    let plans = [
        preview(&m, did, &t).unwrap().plan_id.unwrap(),
        preview(&m, did, &t).unwrap().plan_id.unwrap(),
    ];
    let old = m.delivery_show(did).unwrap();
    assert_eq!(
        m.delivery_revoke(did, Some("ws-other"))
            .unwrap_err()
            .error_code(),
        "USAGE_ERROR"
    );
    let lease = m.workspace_guard(id, false).unwrap();
    assert_eq!(
        m.delivery_revoke(did, None).unwrap_err().error_code(),
        "WORKSPACE_BUSY"
    );
    drop(lease);
    let retired = m.delivery_revoke(did, Some(id)).unwrap();
    assert!(retired.is_revoked());
    assert_eq!(retired, m.delivery_revoke(did, Some(id)).unwrap());
    assert_eq!(db.latest_active_delivery(id).unwrap(), Some(first.delivery));
    let after = m.delivery_show(did).unwrap();
    assert_eq!(old.plans, after.plans);
    assert_eq!(old.artifacts, after.artifacts);
    assert_eq!(m.delivery_list(Some(id)).unwrap().len(), 2);
    assert_eq!(db.list_snapshots_for_workspace(id).unwrap(), snaps);
    assert_eq!(
        m.get_workspace(id).unwrap().head_snapshot_id,
        Some(retired.snapshot_id)
    );
    assert_eq!(
        preview(&m, did, &t).unwrap_err().error_code(),
        "DELIVERY_REVOKED"
    );
    for plan in plans {
        assert_eq!(
            m.apply_delivery_confirm(did, &plan)
                .unwrap_err()
                .error_code(),
            "DELIVERY_REVOKED"
        );
    }
    assert!(!t.exists());
    assert_eq!(fs::read(&note).unwrap(), b"later draft");
    m.rollback(id, &original.head_snapshot_id.unwrap()).unwrap();
    assert_eq!(
        finalize(&m, id, "Same as first").unwrap_err().error_code(),
        "DELIVERY_UNCHANGED"
    );
    assert!(m.delivery_show(did).unwrap().delivery.is_revoked());
}

#[test]
fn applying_and_delivered_versions_cannot_be_revoked_even_after_later_preview() {
    let (tmp, _, m) = setup();
    let ws = m.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    fs::write(ws.paths.artifacts_dir.join("note"), "immutable").unwrap();
    publish(&m, &ws, "Note");
    let d = finalize(&m, id, "First").unwrap();
    let did = &d.delivery.delivery_id;
    let target = tmp.path().join("dir");
    let plan = preview(&m, did, &target).unwrap().plan_id.unwrap();
    let db = m.store().db();
    db.update_apply_plan_status(&plan, "applying").unwrap();
    assert_eq!(
        m.delivery_revoke(did, None).unwrap_err().error_code(),
        "DELIVERY_NOT_REVOCABLE"
    );
    db.update_apply_plan_status(&plan, "planned").unwrap();
    m.apply_delivery_confirm(did, &plan).unwrap();
    preview(&m, did, &tmp.path().join("other")).unwrap();
    assert_eq!(
        m.delivery_revoke(did, Some(id)).unwrap_err().error_code(),
        "DELIVERY_NOT_REVOCABLE"
    );
    assert_eq!(m.delivery_show(did).unwrap().delivery.status, "applied");
    assert_eq!(fs::read(target.join("note")).unwrap(), b"immutable");
    assert_eq!(
        finalize(&m, id, "Same as delivered")
            .unwrap_err()
            .error_code(),
        "DELIVERY_UNCHANGED"
    );
}

#[test]
fn git_housekeeping_is_ignored_and_revoked_git_preview_cannot_write_refs() {
    let (tmp, _, m) = setup();
    let repo = tmp.path().join("git");
    init_git_repo(&repo);
    let ws = m
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: repo.clone(),
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    let id = &ws.workspace.ws_id;
    fs::write(ws.paths.work.join("tracked.txt"), "candidate").unwrap();
    let lock = m.finalization_guard(id).unwrap();
    assert_eq!(
        finalize(&m, id, "Concurrent").unwrap_err().error_code(),
        "WORKSPACE_BUSY"
    );
    drop(lock);
    let d = finalize(&m, id, "Initial").unwrap();
    let did = &d.delivery.delivery_id;
    git(&ws.paths.work, &["add", "tracked.txt"]);
    assert_eq!(
        finalize(&m, id, "Staging only").unwrap_err().error_code(),
        "DELIVERY_UNCHANGED"
    );
    let plan = m
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: did.clone(),
            branch: Some("review/old".into()),
            target_dir: None,
        })
        .unwrap()
        .plan_id
        .unwrap();
    m.delivery_revoke(did, None).unwrap();
    assert_eq!(
        m.apply_delivery_confirm(did, &plan)
            .unwrap_err()
            .error_code(),
        "DELIVERY_REVOKED"
    );
    assert_eq!(git(&repo, &["branch", "--list", "review/old"]), "");
    assert_eq!(m.store().db().latest_active_delivery(id).unwrap(), None);
    let second = finalize(&m, id, "Re-finalize").unwrap();
    assert_ne!(second.delivery.delivery_id, *did);
    assert_eq!(second.repos.len(), 1);
    assert_eq!(m.delivery_show(did).unwrap().repos, d.repos);
}

#[test]
fn unchanged_shared_mounts_need_no_asset_scan_and_reference_changes_count() {
    let (tmp, _, m) = setup();
    let p = m
        .project_create(CreateProjectRequest {
            name: "Shared".into(),
            root_path: None,
            description: None,
            create_default_workspace: true,
        })
        .unwrap();
    let id = p.project.default_ws_id.unwrap();
    let game = tmp.path().join("package");
    fs::create_dir_all(game.join("private")).unwrap();
    fs::write(game.join("private/large.bin"), [0, 1, 2, 3]).unwrap();
    let asset = m
        .import_project_asset(&p.project.project_id, &game, None)
        .unwrap()
        .0;
    finalize(&m, &id, "Before mount").unwrap();
    m.mount_asset(&id, &asset.asset_id).unwrap();
    let blocked = m
        .workspace_paths(&id)
        .unwrap()
        .work
        .join("inputs")
        .join(&asset.name)
        .join("private");
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0)).unwrap();
    assert!(fs::read_dir(&blocked).is_err());
    let d = finalize(&m, &id, "Mounted").unwrap();
    let ck = m.checkpoint(&id, None).unwrap();
    assert!(ck.shared_manifest);
    assert_eq!(
        finalize(&m, &id, "No diff").unwrap_err().error_code(),
        "DELIVERY_UNCHANGED"
    );
    assert_eq!(
        m.get_workspace(&id).unwrap().head_snapshot_id,
        Some(ck.snapshot.snap_id)
    );
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o500)).unwrap();
    m.unmount_asset(&id, &asset.asset_id).unwrap();
    assert_ne!(
        finalize(&m, &id, "Unmounted").unwrap().delivery.delivery_id,
        d.delivery.delivery_id
    );
}

#[test]
fn code_comparison_keeps_dirty_freeze_out_of_live_git() {
    use CodeComparison::*;
    let (tmp, _, m) = setup();
    let repo = tmp.path().join("original");
    init_git_repo(&repo);
    let ws = m
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: repo,
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    let id = &ws.workspace.ws_id;
    let p = &ws.paths.work;
    let list = |scope| m.code_view_tree_compared(id, true, scope).unwrap().entries;
    let file = |path, scope| m.code_view_file_compared(id, path, scope).unwrap();
    fs::write(p.join("tracked.txt"), "frozen\n").unwrap();
    fs::write(p.join("新增 file.txt"), "added at freeze\n").unwrap();
    fs::remove_file(p.join("README.md")).unwrap();
    assert!(list(SinceDelivery).is_empty());
    let frozen = finalize(&m, id, "first").unwrap();
    let before = git(p, &["status", "--porcelain=v1"]);
    let candidate = &frozen.repos[0].candidate_commit;
    assert_ne!(candidate, &git(p, &["rev-parse", "HEAD"]));
    assert_eq!(list(Uncommitted).len(), 3);
    assert_eq!(list(Cumulative).len(), 3);
    assert!(list(SinceDelivery).is_empty());
    assert!(file("新增 file.txt", SinceDelivery).change_status.is_none());
    fs::write(p.join("新增 file.txt"), "changed after\n").unwrap();
    fs::write(p.join("README.md"), "# Test Repo\n").unwrap();
    let changes = list(SinceDelivery);
    assert_eq!(changes.len(), 2);
    assert!(
        changes
            .iter()
            .any(|r| r.path == "README.md" && r.change_status.as_deref() == Some("A"))
    );
    let f = file("新增 file.txt", SinceDelivery);
    assert_eq!(f.change_status.as_deref(), Some("M"));
    assert_eq!((f.added_lines, f.removed_lines), (1, 1));
    assert!(
        f.diff_hunks.unwrap()[0]
            .lines
            .iter()
            .any(|s| s.contains("added at freeze"))
    );
    fs::write(p.join("新增 file.txt"), "added at freeze\n").unwrap();
    fs::remove_file(p.join("README.md")).unwrap();
    assert_eq!(git(p, &["status", "--porcelain=v1"]), before);
    assert!(!crate::git_util::git_success(
        p,
        &["cat-file", "-e", candidate]
    ));
    fs::remove_file(p.join("新增 file.txt")).unwrap();
    assert_eq!(list(SinceDelivery)[0].change_status.as_deref(), Some("D"));
    assert_eq!(file("新增 file.txt", SinceDelivery).removed_lines, 1);
}

#[test]
fn code_comparison_uses_last_active_delivery_even_after_revert_or_checkpoint() {
    use CodeComparison::*;
    let (tmp, _, m) = setup();
    let repo = tmp.path().join("original");
    init_git_repo(&repo);
    let ws = m
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: repo,
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    let id = &ws.workspace.ws_id;
    let p = &ws.paths.work;
    let n = |scope| {
        m.code_view_tree_compared(id, true, scope)
            .unwrap()
            .changed_files
    };
    fs::write(p.join("tracked.txt"), "version one\n").unwrap();
    git(p, &["commit", "-am", "one"]);
    let first = finalize(&m, id, "first").unwrap();
    assert_eq!((n(Cumulative), n(Uncommitted), n(SinceDelivery)), (1, 0, 0));
    fs::write(p.join("tracked.txt"), "line1\nline2\nline3\n").unwrap();
    assert_eq!((n(Cumulative), n(Uncommitted), n(SinceDelivery)), (0, 1, 1));
    git(p, &["commit", "-am", "revert"]);
    m.checkpoint(id, Some("later checkpoint".into())).unwrap();
    assert_eq!((n(Cumulative), n(Uncommitted), n(SinceDelivery)), (0, 0, 1));
    let second = finalize(&m, id, "second").unwrap();
    assert_eq!(n(SinceDelivery), 0);
    m.delivery_revoke(&second.delivery.delivery_id, None)
        .unwrap();
    assert_eq!(n(SinceDelivery), 1);
    m.delivery_revoke(&first.delivery.delivery_id, None)
        .unwrap();
    assert!(m.latest_code_delivery(id).unwrap().is_none());
}
