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

fn task(m: &WorkspaceManager, project: &str) -> SpawnResult {
    m.spawn(SpawnRequest {
        project_id: Some(project.into()),
        ..Default::default()
    })
    .unwrap()
}

#[test]
fn move_preserves_git_drafts_history_and_frozen_delivery_even_after_rollback() {
    let (tmp, home, m) = setup();
    let src = project(&m, "Source");
    let dst = project(&m, "Destination");
    let first = task(&m, &src);
    let id = &first.workspace.ws_id;
    let sibling = task(&m, &src);
    let existing = task(&m, &dst);
    let origin = tmp.path().join("origin");
    init_git_repo(&origin);
    m.workspace_add_repo(AddWorkspaceRepoRequest {
        ws_id: id.clone(),
        rel_path: "repos/app".into(),
        origin_path: origin.clone(),
        origin_url: None,
        rev: None,
        include_local: false,
    })
    .unwrap();
    let file = first.paths.work.join("repos/app/tracked.txt");
    fs::write(&file, "saved").unwrap();
    let snap = m.checkpoint(id, None).unwrap().snapshot;
    fs::write(&file, "frozen").unwrap();
    let frozen = m
        .delivery_create(DeliveryCreateRequest {
            ws_id: id.clone(),
            title: "review".into(),
            summary: None,
            evidence: vec![],
            commit_message: None,
            branch: None,
        })
        .unwrap();
    fs::write(&file, "unsaved").unwrap();
    let inode = fs::metadata(&file).unwrap().ino();
    let before = m.get_workspace(id).unwrap();
    let shortcut = crate::links::find_workspace_shortcut(&home, &before);
    let repos = m.store().db().list_workspace_repos(id).unwrap();
    let history = m.store().db().list_snapshots_for_workspace(id).unwrap();

    let mut preview = m.move_workspace(id, &dst, Some(&src), true).unwrap();
    assert_eq!(preview.source_default_ws_id, Some(sibling.workspace.ws_id));
    assert_eq!(preview.target_default_ws_id, Some(existing.workspace.ws_id));
    assert_eq!(m.get_workspace(id).unwrap(), before);
    assert_eq!(
        m.project_show(&src).unwrap().project.default_ws_id.as_ref(),
        Some(id)
    );
    preview.dry_run = false;
    assert_eq!(
        m.move_workspace(id, &dst, Some(&src), false).unwrap(),
        preview
    );
    let after = m.get_workspace(id).unwrap();
    assert_eq!(after.head_snapshot_id, before.head_snapshot_id);
    assert_eq!(after.origin_path, before.origin_path);
    assert_eq!(after.project_id.as_ref(), Some(&dst));
    assert_eq!(fs::metadata(&file).unwrap().ino(), inode);
    assert_eq!(fs::read_to_string(&file).unwrap(), "unsaved");
    assert_eq!(
        crate::links::find_workspace_shortcut(&home, &after),
        shortcut
    );
    assert_eq!(m.store().db().list_workspace_repos(id).unwrap(), repos);
    assert_eq!(
        m.store().db().list_snapshots_for_workspace(id).unwrap(),
        history
    );
    assert_eq!(
        m.delivery_show(&frozen.delivery.delivery_id).unwrap(),
        frozen
    );
    assert_eq!(
        m.project_show(&src).unwrap().project.default_ws_id,
        preview.source_default_ws_id
    );
    assert_eq!(
        m.project_show(&dst).unwrap().project.default_ws_id,
        preview.target_default_ws_id
    );
    assert!(!m.move_workspace(id, &dst, None, false).unwrap().changed);
    assert_eq!(m.get_workspace(id).unwrap(), after);
    m.rollback(id, &snap.snap_id).unwrap();
    assert_eq!(m.get_workspace(id).unwrap().project_id, Some(dst));
    assert_eq!(fs::read_to_string(file).unwrap(), "saved");
    assert_eq!(
        fs::read_to_string(origin.join("tracked.txt")).unwrap(),
        "line1\nline2\nline3\n"
    );
}

#[test]
fn move_rejects_busy_missing_and_stale_targets_and_rolls_back_write_failure() {
    let (_tmp, _, m) = setup();
    let src = project(&m, "Source");
    let dst = project(&m, "Target");
    let id = task(&m, &src).workspace.ws_id;
    let before = m.project_show(&src).unwrap();
    let empty = m.project_show(&dst).unwrap();
    let err = |to: &str, from: &str| {
        m.move_workspace(&id, to, Some(from), false)
            .unwrap_err()
            .error_code()
    };
    assert_eq!(err("proj-missing", &src), "NOT_FOUND");
    assert_eq!(err("../invalid", &src), "USAGE_ERROR");
    assert_eq!(err(&dst, ""), "WORKSPACE_PROJECT_CHANGED");
    let lease = m.workspace_guard(&id, false).unwrap();
    assert_eq!(err(&dst, &src), "WORKSPACE_BUSY");
    drop(lease);
    let lock = m.asset_lock(&src).unwrap();
    assert_eq!(err(&dst, &src), "ASSET_BUSY");
    drop(lock);
    let db = m.store().db().connection();
    db.execute_batch(
        "CREATE TEMP TRIGGER fail_move BEFORE UPDATE ON projects
        WHEN NEW.name='Target' BEGIN SELECT RAISE(ABORT,'forced failure'); END;",
    )
    .unwrap();
    assert_eq!(err(&dst, &src), "CAS_ERROR");
    assert_eq!(m.project_show(&src).unwrap(), before);
    assert_eq!(m.project_show(&dst).unwrap(), empty);
    db.execute_batch("DROP TRIGGER fail_move").unwrap();
    let moved = m.move_workspace(&id, &dst, Some(&src), false).unwrap();
    assert_eq!(moved.source_default_ws_id, None);
    assert_eq!(moved.target_default_ws_id.as_ref(), Some(&id));
    assert_eq!(err(&src, &src), "WORKSPACE_PROJECT_CHANGED");
    assert_eq!(m.get_workspace(&id).unwrap().project_id, Some(dst.clone()));
    m.move_workspace(&id, &src, Some(&dst), false).unwrap();
    assert_eq!(
        m.project_show(&src).unwrap().project.default_ws_id,
        Some(id)
    );
    assert_eq!(m.project_show(&dst).unwrap().project.default_ws_id, None);
}

#[test]
fn move_rejects_live_and_historical_shared_assets_even_if_head_is_clean() {
    let (tmp, _, m) = setup();
    let src = project(&m, "Source");
    let dst = project(&m, "Target");
    let input = tmp.path().join("source.txt");
    fs::write(&input, "read-only").unwrap();
    let asset = m.import_project_asset(&src, &input, None).unwrap().0;
    let id = task(&m, &src).workspace.ws_id;
    m.mount_asset(&id, &asset.asset_id).unwrap();
    let err = |dry| {
        m.move_workspace(&id, &dst, Some(&src), dry)
            .unwrap_err()
            .error_code()
    };
    assert_eq!(err(true), "WORKSPACE_ASSETS_MOUNTED");
    assert_eq!(err(false), "WORKSPACE_ASSETS_MOUNTED");
    let snap = m.checkpoint(&id, None).unwrap().snapshot;
    m.unmount_asset(&id, &asset.asset_id).unwrap();
    m.checkpoint(&id, None).unwrap();
    assert_eq!(err(true), "WORKSPACE_ASSET_HISTORY");
    assert_eq!(err(false), "WORKSPACE_ASSET_HISTORY");
    assert_eq!(m.get_workspace(&id).unwrap().project_id, Some(src));
    m.rollback(&id, &snap.snap_id).unwrap();
    assert_eq!(m.workspace_assets(&id).unwrap()[0].asset_id, asset.asset_id);
}

#[test]
fn move_ungrouped_archived_workspace_without_materializing_files() {
    let (_tmp, _, m) = setup();
    let dst = project(&m, "Target");
    let w = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    fs::write(w.paths.work.join("saved.txt"), "value").unwrap();
    m.dehydrate(id).unwrap();
    let result = m.move_workspace(id, &dst, Some(""), false).unwrap();
    assert_eq!(result.from_project_id, None);
    assert!(!w.paths.work.join("saved.txt").exists());
    assert_eq!(m.rehydrate(id).unwrap().project_id, Some(dst));
    assert_eq!(
        fs::read_to_string(w.paths.work.join("saved.txt")).unwrap(),
        "value"
    );
}
