use super::*;
use aetherfs_cas::{JournalEntry, JournalOp, JournalPhase};

fn spawn_git_ws(mgr: &WorkspaceManager, origin: &Path, project_id: Option<String>) -> SpawnResult {
    mgr.spawn(SpawnRequest {
        source: SpawnSource::Git {
            repo_path: origin.to_path_buf(),
            rev: None,
        },
        project_id,
        ..Default::default()
    })
    .unwrap()
}

fn assert_origin_untouched(origin: &Path, head: &str) {
    assert!(origin.join(".git").is_dir(), "origin .git must remain");
    assert_eq!(git(origin, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(origin, &["status", "--porcelain"]), "");
    assert_eq!(
        fs::read(origin.join("tracked.txt")).unwrap(),
        b"line1\nline2\nline3\n"
    );
}

#[test]
fn workspace_delete_clean_removes_owned_copy_and_preserves_origin() {
    let (tmp, home, mgr) = setup();
    let origin = tmp.path().join("origin-clean");
    let base_commit = init_git_repo(&origin);

    let ws = spawn_git_ws(&mgr, &origin, None);
    let ws_id = ws.workspace.ws_id.clone();

    // The local delivery will disappear on removal. Only an independently retained commit survives.
    fs::write(
        ws.paths.work.join("tracked.txt"),
        b"line1\nline2 changed in ws\nline3\n",
    )
    .unwrap();
    git(&ws.paths.work, &["add", "-A"]);
    git(&ws.paths.work, &["commit", "-m", "ws change"]);

    let unfrozen_err = mgr.workspace_delete(&ws_id, false).unwrap_err();
    assert_eq!(unfrozen_err.error_code(), "WORKSPACE_HAS_UNSAVED_CHANGES");
    assert!(ws.paths.root.exists());

    let frozen = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: ws_id.clone(),
            title: "freeze before delete".into(),
            summary: None,
            evidence: vec![],
            commit_message: None,
            branch: None,
        })
        .unwrap();
    let delivery_id = frozen.delivery.delivery_id.clone();
    assert!(home.delivery_dir(&delivery_id).is_dir());
    assert!(
        mgr.workspace_delete_preflight(&ws_id)
            .unwrap()
            .requires_force
    );
    let preview = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: delivery_id.clone(),
            branch: Some("review-independent".into()),
            target_dir: None,
        })
        .unwrap();
    assert!(
        mgr.workspace_delete_preflight(&ws_id)
            .unwrap()
            .requires_force
    );
    mgr.apply_delivery_confirm(&delivery_id, preview.plan_id.as_deref().unwrap())
        .unwrap();
    let retained = mgr.workspace_delete_preflight(&ws_id).unwrap();
    assert!(retained.can_delete_directly, "{retained:?}");
    assert!(retained.will_delete_deliveries && retained.will_delete_snapshots);

    let view_live = mgr.materialize_code_view_readonly(&ws_id).unwrap();
    let view_snap = home
        .views_dir()
        .join(format!("{ws_id}-snap-manualtest01"));
    fs::create_dir_all(&view_snap).unwrap();
    fs::write(view_snap.join("readonly.txt"), b"snapshot view").unwrap();
    fs::set_permissions(view_snap.join("readonly.txt"), fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(&view_snap, fs::Permissions::from_mode(0o555)).unwrap();
    assert!(view_live.path.is_dir());

    let res = mgr.workspace_delete(&ws_id, false).unwrap();
    assert_eq!(res.ws_id, ws_id);
    assert!(res.removed_dir);
    assert!(res.removed_views >= 2, "expected both views removed: {res:?}");
    assert_eq!(res.removed_deliveries, 1);

    assert!(!ws.paths.root.exists(), "workspace root removed");
    assert!(!home.delivery_dir(&delivery_id).exists(), "delivery dir removed");
    assert!(!view_live.path.exists(), "code view dir removed");
    assert!(!view_snap.exists(), "snapshot view dir removed");
    assert!(
        !home.workspaces_dir().join(format!(".{ws_id}.lock")).exists(),
        "lock file cleaned"
    );

    let db = mgr.store().db();
    assert!(db.get_workspace(&ws_id).unwrap().is_none());
    assert!(db.list_workspace_repos(&ws_id).unwrap().is_empty());
    assert!(db.list_deliveries(Some(&ws_id)).unwrap().is_empty());
    assert!(db.list_artifact_versions(&ws_id, None).unwrap().is_empty());
    assert!(db.list_apply_events(Some(&ws_id), None).unwrap().is_empty());

    assert_origin_untouched(&origin, &base_commit);
    assert!(home.bases_dir().exists(), "bases dir untouched");

    let clean_untracked = spawn_git_ws(&mgr, &origin, None);
    let clean_id = clean_untracked.workspace.ws_id.clone();
    let res2 = mgr.workspace_delete(&clean_id, false).unwrap();
    assert!(res2.removed_dir);
    assert_origin_untouched(&origin, &base_commit);
}

#[test]
fn workspace_delete_updates_project_default_and_next_remaining() {
    let (tmp, _home, mgr) = setup();
    let root = tmp.path().join("proj-root");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("README.md"), b"project root").unwrap();
    let origin = root.join("repo-a");
    let origin_head = init_git_repo(&origin);

    let detail = mgr
        .project_create(CreateProjectRequest {
            name: "Default WS Project".into(),
            root_path: Some(root.clone()),
            description: None,
            create_default_workspace: true,
        })
        .unwrap();
    let pid = detail.project.project_id.clone();
    let def_ws = detail.project.default_ws_id.clone().unwrap();
    let extra = spawn_git_ws(&mgr, &origin, Some(pid.clone()));
    let extra_id = extra.workspace.ws_id;

    let res = mgr.workspace_delete(&def_ws, false).unwrap();
    assert!(res.removed_dir);
    let proj_after = mgr.store().db().get_project(&pid).unwrap().unwrap();
    assert_eq!(
        proj_after.default_ws_id.as_deref(),
        Some(extra_id.as_str()),
        "default_ws_id moves to remaining ws"
    );

    // Deleting the remaining workspace clears default_ws_id to NULL and never touches root_path.
    mgr.workspace_delete(&extra_id, false).unwrap();
    let proj_final = mgr.store().db().get_project(&pid).unwrap().unwrap();
    assert_eq!(proj_final.default_ws_id, None);
    assert!(root.join("README.md").is_file(), "project root_path untouched");
    assert_origin_untouched(&origin, &origin_head);
}

#[test]
fn workspace_delete_busy_and_unsaved_guards_block_without_force() {
    let (tmp, _home, mgr) = setup();
    let origin = tmp.path().join("origin-guard");
    let base_commit = init_git_repo(&origin);
    let ws = spawn_git_ws(&mgr, &origin, None);
    let id = ws.workspace.ws_id.clone();

    // 1. Busy lock held by a running session blocks even force=true.
    let holder = mgr.workspace_guard(&id, false).unwrap();
    let other = WorkspaceManager::open(mgr.home().clone()).unwrap();
    let busy_err = other.workspace_delete(&id, true).unwrap_err();
    assert_eq!(busy_err.error_code(), "WORKSPACE_BUSY");
    assert_eq!(busy_err.exit_code(), 3);
    assert!(ws.paths.root.exists());
    drop(holder);

    // 2. Dirty working tree is blocked without force, removed with force; origin untouched.
    fs::write(ws.paths.work.join("tracked.txt"), b"dirty local edit\n").unwrap();
    let dirty_err = mgr.workspace_delete(&id, false).unwrap_err();
    assert_eq!(dirty_err.error_code(), "WORKSPACE_HAS_UNSAVED_CHANGES");
    assert_eq!(dirty_err.exit_code(), 3);
    assert_eq!(
        dirty_err.next_command(),
        Some(format!("afs status --ws {id}").as_str())
    );
    assert!(ws.paths.work.join("tracked.txt").exists());
    assert_origin_untouched(&origin, &base_commit);

    let forced = mgr.workspace_delete(&id, true).unwrap();
    assert!(forced.removed_dir);
    assert_origin_untouched(&origin, &base_commit);

    // 3. Neither an output nor its local publication survives deletion. Verify an actual export.
    let ws2 = spawn_git_ws(&mgr, &origin, None);
    let id2 = ws2.workspace.ws_id.clone();
    fs::write(ws2.paths.outputs.join("report.md"), b"# draft report\n").unwrap();
    let out_err = mgr.workspace_delete(&id2, false).unwrap_err();
    assert_eq!(out_err.error_code(), "WORKSPACE_HAS_UNSAVED_CHANGES");
    mgr.publish(PublishRequest {
        ws_id: id2.clone(),
        rel_path: "report.md".into(),
        title: Some("Report".into()),
        kind: Some("doc".into()),
        summary: None,
    })
    .unwrap();
    let check = mgr.workspace_delete_preflight(&id2).unwrap();
    assert!(check.risks.iter().any(|r| r.kind == "local_publication"));
    assert_eq!(
        mgr.workspace_delete(&id2, false).unwrap_err().exit_code(),
        3
    );
    let release = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: id2.clone(),
            title: "Output".into(),
            summary: None,
            evidence: vec![],
            commit_message: None,
            branch: None,
        })
        .unwrap();
    let plan = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: release.delivery.delivery_id.clone(),
            branch: None,
            target_dir: Some(tmp.path().join("outside")),
        })
        .unwrap();
    mgr.apply_delivery_confirm(&release.delivery.delivery_id, &plan.plan_id.unwrap())
        .unwrap();
    let res = mgr.workspace_delete(&id2, false).unwrap();
    assert!(res.removed_dir);
    assert_origin_untouched(&origin, &base_commit);
}

#[test]
fn project_delete_detach_vs_cascade_and_origin_safety() {
    let (tmp, _home, mgr) = setup();
    let root = tmp.path().join("cascade-root");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("keep.txt"), b"keep in root").unwrap();
    let origin = root.join("repo");
    let base_commit = init_git_repo(&origin);

    // Mode 1: detach keeps child workspaces as standalone.
    let p1 = mgr
        .project_create(CreateProjectRequest {
            name: "Detach Me".into(),
            root_path: Some(root.clone()),
            description: None,
            create_default_workspace: false,
        })
        .unwrap();
    let w1 = spawn_git_ws(&mgr, &origin, Some(p1.project.project_id.clone()));
    let w2 = spawn_git_ws(&mgr, &origin, Some(p1.project.project_id.clone()));
    let det = mgr.project_delete(&p1.project.project_id, false, false).unwrap();
    assert_eq!(det.detached_workspaces.len(), 2);
    assert!(det.deleted_workspaces.is_empty());
    assert!(
        mgr.store()
            .db()
            .get_project(&p1.project.project_id)
            .unwrap()
            .is_none()
    );
    for w in [&w1, &w2] {
        assert!(w.paths.root.is_dir(), "detached workspace dir kept");
        assert_eq!(mgr.get_workspace(&w.workspace.ws_id).unwrap().project_id, None);
    }

    // Mode 2: cascade precheck fails atomically when any child is dirty without force.
    let p2 = mgr
        .project_create(CreateProjectRequest {
            name: "Cascade Me".into(),
            root_path: Some(root.clone()),
            description: None,
            create_default_workspace: false,
        })
        .unwrap();
    let w3 = spawn_git_ws(&mgr, &origin, Some(p2.project.project_id.clone()));
    let w4 = spawn_git_ws(&mgr, &origin, Some(p2.project.project_id.clone()));
    fs::write(w4.paths.work.join("tracked.txt"), b"dirty child\n").unwrap();

    let err = mgr.project_delete(&p2.project.project_id, true, false).unwrap_err();
    assert_eq!(err.error_code(), "WORKSPACE_HAS_UNSAVED_CHANGES");
    assert!(
        mgr.store()
            .db()
            .get_project(&p2.project.project_id)
            .unwrap()
            .is_some(),
        "project kept on failed precheck"
    );
    assert!(w3.paths.root.is_dir(), "sibling workspace not partially deleted");
    assert!(w4.paths.root.is_dir());

    // Busy child also blocks cascade cleanly.
    let lease = mgr.workspace_guard(&w3.workspace.ws_id, false).unwrap();
    let other = WorkspaceManager::open(mgr.home().clone()).unwrap();
    let busy_err = other.project_delete(&p2.project.project_id, true, true).unwrap_err();
    assert_eq!(busy_err.error_code(), "WORKSPACE_BUSY");
    drop(lease);
    assert!(
        mgr.store()
            .db()
            .get_project(&p2.project.project_id)
            .unwrap()
            .is_some()
    );

    let casc = mgr.project_delete(&p2.project.project_id, true, true).unwrap();
    assert_eq!(casc.deleted_workspaces.len(), 2);
    assert!(!w3.paths.root.exists());
    assert!(!w4.paths.root.exists());
    assert!(
        mgr.store()
            .db()
            .get_project(&p2.project.project_id)
            .unwrap()
            .is_none()
    );

    assert_eq!(fs::read(root.join("keep.txt")).unwrap(), b"keep in root");
    assert_origin_untouched(&origin, &base_commit);
}

#[test]
fn delete_workspace_journal_crash_recovery_via_repair() {
    let (_tmp, home, mgr) = setup();
    let journals = mgr.store().journals().unwrap();

    // Case A: crashed after quarantine rename at Prepared (before DB commit) -> restore directory.
    let ws_a = mgr.spawn(Default::default()).unwrap();
    let id_a = ws_a.workspace.ws_id.clone();
    fs::write(ws_a.paths.work.join("important.txt"), b"recover me").unwrap();
    let q_a = home.quarantine_dir().join("del-ws-crash-a");
    fs::rename(&ws_a.paths.root, &q_a).unwrap();

    let mut ja = JournalEntry::new(JournalOp::DeleteWorkspace, "del-ws-crash-a");
    ja.phase = JournalPhase::Prepared;
    ja.target_path = Some(ws_a.paths.root.clone());
    ja.quarantine_path = Some(q_a.clone());
    ja.db_table = Some("workspaces".into());
    ja.db_row_id = Some(id_a.clone());
    journals.write(&mut ja).unwrap();

    let report = mgr.store().repair().unwrap();
    assert!(report.errors.is_empty(), "repair errors: {:?}", report.errors);
    assert!(report.restored >= 1);
    assert!(ws_a.paths.root.is_dir());
    assert_eq!(
        fs::read_to_string(ws_a.paths.work.join("important.txt")).unwrap(),
        "recover me"
    );
    assert!(!q_a.exists());
    assert_eq!(
        journals.read("del-ws-crash-a").unwrap().unwrap().phase,
        JournalPhase::RolledBack
    );
    assert!(mgr.get_workspace(&id_a).is_ok());

    // Case B: Started phase before any rename -> simply marks RolledBack, keeps directory.
    let mut jb = JournalEntry::new(JournalOp::DeleteWorkspace, "del-ws-crash-b");
    jb.target_path = Some(ws_a.paths.root.clone());
    jb.db_row_id = Some(id_a.clone());
    journals.write(&mut jb).unwrap();
    let report_b = mgr.store().repair().unwrap();
    assert!(report_b.errors.is_empty());
    assert!(ws_a.paths.root.is_dir());
    assert_eq!(
        journals.read("del-ws-crash-b").unwrap().unwrap().phase,
        JournalPhase::RolledBack
    );

    // Case C: committed deletion crashed before sidecar cleanup -> finishes removal of quarantine, deliveries, views.
    let ws_c = mgr.spawn(Default::default()).unwrap();
    let id_c = ws_c.workspace.ws_id.clone();
    let q_c = home.quarantine_dir().join("del-ws-crash-c");
    fs::rename(&ws_c.paths.root, &q_c).unwrap();
    let delivery_dir = home.delivery_dir("del-crash-c");
    fs::create_dir_all(&delivery_dir).unwrap();
    fs::write(delivery_dir.join("bundle"), b"data").unwrap();
    let view_c = home.views_dir().join(format!("{id_c}-code"));
    fs::create_dir_all(&view_c).unwrap();

    let mut jc = JournalEntry::new(JournalOp::DeleteWorkspace, "del-ws-crash-c");
    jc.phase = JournalPhase::Committed;
    jc.target_path = Some(ws_c.paths.root.clone());
    jc.quarantine_path = Some(q_c.clone());
    jc.db_table = Some("workspaces".into());
    jc.db_row_id = Some(id_c.clone());
    jc.detail = Some(serde_json::to_string(&vec!["del-crash-c".to_string()]).unwrap());
    journals.write(&mut jc).unwrap();

    let report_c = mgr.store().repair().unwrap();
    assert!(report_c.errors.is_empty(), "repair errors: {:?}", report_c.errors);
    assert!(report_c.completed >= 1);
    assert!(!q_c.exists());
    assert!(!delivery_dir.exists());
    assert!(!view_c.exists());
    assert_eq!(
        journals.read("del-ws-crash-c").unwrap().unwrap().phase,
        JournalPhase::Completed
    );
    assert!(mgr.get_workspace(&id_c).is_err(), "DB row removed after committed recovery");

    assert_eq!(
        serde_json::to_string(&JournalOp::DeleteWorkspace).unwrap(),
        "\"delete_workspace\""
    );
}

#[test]
fn ordinary_content_and_imported_scratch_survive_unforced_deletion() {
    let (tmp, _, mgr) = setup();
    let plain = tmp.path().join("plain");
    fs::create_dir_all(plain.join("scratch")).unwrap();
    fs::write(plain.join("scratch/original"), "keep").unwrap();
    fs::write(plain.join("remove.txt"), "original").unwrap();
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: plain },
            ..Default::default()
        })
        .unwrap();
    let id = &ws.workspace.ws_id;
    assert!(
        mgr.workspace_delete_preflight(id)
            .unwrap()
            .can_delete_directly
    );
    fs::write(ws.paths.work.join("scratch/original"), "edit").unwrap();
    fs::write(ws.paths.work.join("docs/design.md"), "unique").unwrap();
    fs::remove_file(ws.paths.work.join("remove.txt")).unwrap();
    mgr.checkpoint(id, None).unwrap();
    let check = mgr.workspace_delete_preflight(id).unwrap();
    assert!(check.requires_force);
    for path in ["scratch/original", "docs/design.md", "remove.txt"] {
        assert!(check.unsaved_files.contains(&path.to_string()));
    }
    assert_eq!(
        mgr.workspace_delete(id, false).unwrap_err().error_code(),
        "WORKSPACE_HAS_UNSAVED_CHANGES"
    );
    assert!(ws.paths.work.join("docs/design.md").is_file());
    mgr.dehydrate(id).unwrap();
    assert!(mgr.workspace_delete_preflight(id).unwrap().requires_force);
    assert!(mgr.workspace_delete(id, false).is_err());
}

#[test]
fn project_cascade_checks_ordinary_files_and_skips_only_owned_scratch() {
    let (_tmp, _, mgr) = setup();
    let p = mgr
        .project_create(CreateProjectRequest {
            name: "docs".into(),
            root_path: None,
            description: None,
            create_default_workspace: true,
        })
        .unwrap();
    let pid = p.project.project_id;
    let ws = mgr
        .spawn(SpawnRequest {
            project_id: Some(pid.clone()),
            ..Default::default()
        })
        .unwrap();
    let id = &ws.workspace.ws_id;
    fs::write(ws.paths.work.join("scratch/temp"), "disposable").unwrap();
    assert!(
        mgr.workspace_delete_preflight(id)
            .unwrap()
            .can_delete_directly
    );
    fs::write(ws.paths.work.join("docs/design.md"), "important").unwrap();
    assert_eq!(
        mgr.project_delete(&pid, true, false)
            .unwrap_err()
            .error_code(),
        "WORKSPACE_HAS_UNSAVED_CHANGES"
    );
    assert_eq!(mgr.project_show(&pid).unwrap().workspaces.len(), 2);
    assert!(ws.paths.work.join("docs/design.md").exists());
}

#[test]
fn delete_repair_uses_rename_intent_and_transaction_marker() {
    let (_tmp, home, mgr) = setup();
    for committed in [false, true] {
        let ws = mgr.spawn(Default::default()).unwrap();
        let id = &ws.workspace.ws_id;
        let op = format!("del-ws-{id}-test");
        let q = home.quarantine_dir().join(&op);
        let mut j = JournalEntry::new(JournalOp::DeleteWorkspace, &op);
        j.db_row_id = Some(id.clone());
        j.target_path = Some(ws.paths.root.clone());
        j.quarantine_path = Some(q.clone());
        if committed {
            j.phase = JournalPhase::Prepared;
        }
        mgr.store().journals().unwrap().write(&mut j).unwrap();
        fs::rename(&ws.paths.root, &q).unwrap();
        if committed {
            mgr.store()
                .db()
                .delete_workspace_recorded(id, Some(&op))
                .unwrap();
        }
        for _ in 0..2 {
            assert!(mgr.store().repair().unwrap().errors.is_empty());
            assert!(!q.exists());
            assert_eq!(ws.paths.root.exists(), !committed);
            assert_eq!(mgr.get_workspace(id).is_ok(), !committed);
        }
    }
}

#[test]
fn identical_imports_share_a_baseline_and_report_modified_dependencies() {
    let (tmp, _, mgr) = setup();
    let origin = tmp.path().join("generic");
    let dep = tmp.path().join("dependencies");
    fs::create_dir(&origin).unwrap();
    fs::create_dir(&dep).unwrap();
    fs::write(origin.join("package-lock.json"), "{}").unwrap();
    fs::write(dep.join("x"), "lib").unwrap();
    let env = mgr
        .store()
        .build_env_base(
            "npm",
            &origin.join("package-lock.json"),
            &dep,
            Path::new("node_modules"),
            None,
        )
        .unwrap();
    let create = || {
        mgr.spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: origin.clone(),
            },
            env: EnvMountSpec::EnvId(env.env_id.clone()),
            no_scaffold: true,
            ..Default::default()
        })
        .unwrap()
    };
    let a = create();
    let b = create();
    let count = || {
        mgr.store()
            .db()
            .connection()
            .query_row("SELECT COUNT(*) FROM import_manifests", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(count(), 1);
    mgr.workspace_delete(&a.workspace.ws_id, false).unwrap();
    assert_eq!(count(), 1);
    fs::write(b.paths.work.join("node_modules/x"), "mod").unwrap();
    let check = mgr.workspace_delete_preflight(&b.workspace.ws_id).unwrap();
    assert!(check.requires_force);
    assert_eq!(check.unsaved_files, vec!["node_modules/x"]);
    mgr.workspace_delete(&b.workspace.ws_id, true).unwrap();
    assert_eq!(count(), 0);
}

#[test]
fn inspect_all_stashes_aliases_and_unresolved_refs_without_mutating_git() {
    let (tmp, _, mgr) = setup();
    let origin = tmp.path().join("origin");
    init_git_repo(&origin);
    git(&origin, &["branch", "inherited"]);
    let w = spawn_git_ws(&mgr, &origin, None);
    let id = &w.workspace.ws_id;
    let work = &w.paths.work;
    git(work, &["branch", "alias"]);
    assert!(
        mgr.workspace_delete_preflight(id)
            .unwrap()
            .can_delete_directly
    );
    for item in ["first", "second"] {
        fs::write(work.join("tracked.txt"), item).unwrap();
        git(work, &["stash", "push", "-m", item]);
    }
    let stashes = git(work, &["stash", "list", "--format=%H"]);
    let check = mgr.workspace_delete_preflight(id).unwrap();
    assert_eq!(
        check.risks.iter().filter(|r| r.kind == "stash").count(),
        2,
        "{check:?}"
    );
    assert_eq!(mgr.workspace_delete(id, false).unwrap_err().exit_code(), 3);
    assert_eq!(stashes, git(work, &["stash", "list", "--format=%H"]));
    git(work, &["stash", "clear"]);
    fs::write(work.join(".git/refs/heads/unreadable"), b"incomplete").unwrap();
    let check = mgr.workspace_delete_preflight(id).unwrap();
    assert!(check.requires_force);
    assert!(check.risks.iter().any(|r| r.kind == "unverifiable_git"));
}

#[test]
fn ignored_entries_require_evidence_even_next_to_rebuildable_dependencies() {
    let (tmp, _, mgr) = setup();
    let origin = tmp.path().join("origin");
    init_git_repo(&origin);
    fs::write(origin.join(".gitignore"), "node_modules/\n").unwrap();
    fs::write(origin.join("package-lock.json"), "{}").unwrap();
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-m", "ignore dependencies"]);
    let dep = tmp.path().join("base");
    fs::create_dir(&dep).unwrap();
    fs::write(dep.join("vendor.js"), b"code").unwrap();
    let env = mgr
        .store()
        .build_env_base(
            "npm",
            &origin.join("package-lock.json"),
            &dep,
            Path::new("node_modules"),
            None,
        )
        .unwrap();
    let w = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin,
                rev: None,
            },
            env: EnvMountSpec::EnvId(env.env_id),
            ..Default::default()
        })
        .unwrap();
    let id = &w.workspace.ws_id;
    let modules = w.paths.work.join("node_modules");
    let before = mgr.workspace_delete_preflight(id).unwrap();
    assert!(before.can_delete_directly, "{before:?}");
    for i in 0..53 {
        fs::write(modules.join(format!("{i:02}.md")), b"note").unwrap();
    }
    let local = mgr.workspace_delete_preflight(id).unwrap();
    assert_eq!(local.ignored_files.len(), 50);
    assert_eq!(local.ignored_file_total, 53);
    assert_eq!(local.ignored_bytes, 53 * 4);
    fs::write(modules.join("vendor.js"), b"edit").unwrap();
    assert_eq!(
        mgr.workspace_delete_preflight(id)
            .unwrap()
            .ignored_file_total,
        54
    );
    fs::set_permissions(&modules, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = mgr.workspace_delete_preflight(id);
    fs::set_permissions(&modules, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!denied.unwrap().verification_complete);
}

#[test]
fn a_checkpoint_can_be_the_only_remaining_copy_of_a_draft_or_staged_change() {
    for staged in [false, true] {
        let (tmp, _, mgr) = setup();
        let origin = tmp.path().join("history");
        init_git_repo(&origin);
        let w = spawn_git_ws(&mgr, &origin, None);
        let id = &w.workspace.ws_id;
        let file = w.paths.work.join("tracked.txt");
        let old = fs::read(&file).unwrap();
        fs::write(&file, b"draft").unwrap();
        if staged {
            git(&w.paths.work, &["add", "tracked.txt"]);
            fs::write(&file, &old).unwrap();
        }
        let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
        fs::write(&file, &old).unwrap();
        git(&w.paths.work, &["reset", "-q", "HEAD", "--", "tracked.txt"]);
        let check = mgr.workspace_delete_preflight(id).unwrap();
        assert!(
            check
                .risks
                .iter()
                .any(|r| r.kind == "history_only" && r.path.contains(&snap)),
            "{check:?}"
        );
        assert!(mgr.workspace_delete(id, false).is_err());
        assert!(mgr.store.db().get_snapshot(&snap).unwrap().is_some());
    }
}

#[test]
fn stale_removal_previews_never_authorize_new_bytes_or_members() {
    let (tmp, _, mgr) = setup();
    let origin = tmp.path().join("origin");
    init_git_repo(&origin);
    let project = mgr
        .project_create(CreateProjectRequest {
            name: "scope".into(),
            root_path: None,
            description: None,
            create_default_workspace: false,
        })
        .unwrap()
        .project
        .project_id;
    let w = spawn_git_ws(&mgr, &origin, Some(project.clone()));
    let id = &w.workspace.ws_id;
    let file = w.paths.work.join("tracked.txt");
    fs::write(&file, b"draft").unwrap();
    let token = mgr.workspace_delete_preflight(id).unwrap().confirmation;
    fs::write(&file, b"other").unwrap();
    assert_eq!(
        mgr.workspace_delete_checked(id, true, Some(&token))
            .unwrap_err()
            .error_code(),
        "DELETE_PREFLIGHT_STALE"
    );
    let batch = mgr.project_delete_preflight(&project).unwrap();
    assert!(batch.requires_force && batch.workspaces.len() == 1);
    let other = spawn_git_ws(&mgr, &origin, Some(project.clone()));
    assert_eq!(
        mgr.project_delete_checked(&project, true, true, Some(&batch.confirmation))
            .unwrap_err()
            .error_code(),
        "DELETE_PREFLIGHT_STALE"
    );
    assert_eq!(fs::read(file).unwrap(), b"other");
    assert!(other.paths.root.exists());
    let token = mgr.workspace_delete_preflight(id).unwrap().confirmation;
    mgr.workspace_delete_checked(id, true, Some(&token))
        .unwrap();
    assert!(other.paths.root.exists());
}

#[test]
fn review_imported_refs_and_stash_must_still_have_an_independent_copy() {
    for kind in ["branch", "stash", "origin"] {
        let (tmp, _, mgr) = setup();
        let origin = tmp.path().join("origin");
        init_git_repo(&origin);
        if kind == "branch" {
            git(&origin, &["checkout", "-b", "unique"]);
            git(&origin, &["commit", "--allow-empty", "-m", "private"]);
            git(&origin, &["checkout", "main"]);
        } else if kind == "stash" {
            for value in ["one", "two"] {
                fs::write(origin.join("tracked.txt"), value).unwrap();
                git(&origin, &["stash", "push", "-m", value]);
            }
        }
        let w = mgr
            .spawn(SpawnRequest {
                source: SpawnSource::Git {
                    repo_path: origin.clone(),
                    rev: None,
                },
                include_local: true,
                ..Default::default()
            })
            .unwrap();
        let id = &w.workspace.ws_id;
        assert!(
            mgr.workspace_delete_preflight(id)
                .unwrap()
                .can_delete_directly,
            "{kind}"
        );
        match kind {
            "branch" => {
                git(&origin, &["branch", "-D", "unique"]);
            }
            "stash" => {
                git(&origin, &["stash", "drop", "stash@{1}"]);
            }
            _ => fs::rename(&origin, tmp.path().join("offline")).unwrap(),
        }
        assert!(
            mgr.workspace_delete_preflight(id).unwrap().requires_force,
            "{kind}"
        );
    }
}

#[test]
fn review_incomplete_scans_and_external_archive_writes_stop_confirmation() {
    let (_tmp, _, mgr) = setup();
    let w = mgr.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let work = &w.paths.work;
    let file = work.join("note");
    fs::write(&file, "first").unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(work.join("pipe"))
            .status()
            .unwrap()
            .success()
    );
    let check = mgr.workspace_delete_preflight(id).unwrap();
    fs::write(&file, "other").unwrap();
    assert!(
        mgr.workspace_delete_checked(id, true, Some(&check.confirmation))
            .is_err()
    );
    assert!(check.confirmation.is_empty());
    fs::remove_file(work.join("pipe")).unwrap();
    mgr.dehydrate(id).unwrap();
    let pre = mgr.workspace_delete_preflight(id).unwrap();
    fs::create_dir_all(work).unwrap();
    fs::write(&file, "late").unwrap();
    assert!(
        mgr.workspace_delete_checked(id, true, Some(&pre.confirmation))
            .is_err()
    );
    assert_eq!(fs::read(file).unwrap(), b"late");
}

#[test]
fn review_deletion_only_history_survives_in_plain_and_git_snapshots() {
    for plain in [true, false] {
        let (tmp, _, mgr) = setup();
        let w = if plain {
            mgr.spawn(Default::default()).unwrap()
        } else {
            let origin = tmp.path().join("origin");
            init_git_repo(&origin);
            spawn_git_ws(&mgr, &origin, None)
        };
        let id = &w.workspace.ws_id;
        let target = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
        fs::remove_file(
            w.paths
                .work
                .join(if plain { "STATUS.md" } else { "tracked.txt" }),
        )
        .unwrap();
        let safe = mgr
            .rollback(id, &target)
            .unwrap()
            .safety_snapshot_id
            .unwrap();
        let check = mgr.workspace_delete_preflight(id).unwrap();
        assert!(
            check
                .risks
                .iter()
                .any(|r| r.kind == "history_only" && r.path.contains(&safe)),
            "plain={plain} {check:?}"
        );
    }
}

#[test]
fn review_nested_export_does_not_block_removal_unless_it_has_a_local_sibling() {
    let (tmp, _, mgr) = setup();
    let w = mgr.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let reports = w.paths.artifacts_dir.join("reports");
    fs::create_dir_all(&reports).unwrap();
    fs::write(reports.join("note"), "done").unwrap();
    mgr.publish(PublishRequest {
        ws_id: id.to_owned(),
        rel_path: "reports/note".into(),
        title: Some("Note".into()),
        kind: None,
        summary: None,
    })
    .unwrap();
    let d = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: id.clone(),
            title: "release".into(),
            branch: None,
            summary: None,
            commit_message: None,
            evidence: Vec::new(),
        })
        .unwrap();
    let did = &d.delivery.delivery_id;
    let plan = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: did.clone(),
            branch: None,
            target_dir: Some(tmp.path().join("export")),
        })
        .unwrap();
    mgr.apply_delivery_confirm(did, &plan.plan_id.unwrap())
        .unwrap();
    let check = mgr.workspace_delete_preflight(id).unwrap();
    assert!(check.can_delete_directly, "{check:?}");
    fs::write(reports.join("new"), "another").unwrap();
    assert!(mgr.workspace_delete_preflight(id).unwrap().requires_force);
}

#[test]
fn review_only_exact_independent_dirty_delivery_covers_a_historical_draft() {
    for extra_index in [false, true] {
        let (tmp, _, mgr) = setup();
        let origin = tmp.path().join("external");
        init_git_repo(&origin);
        let w = spawn_git_ws(&mgr, &origin, None);
        let id = &w.workspace.ws_id;
        let work = &w.paths.work;
        let file = work.join("tracked.txt");
        if extra_index {
            fs::write(&file, b"intermediate").unwrap();
            git(work, &["add", "tracked.txt"]);
        }
        fs::write(&file, b"frozen draft").unwrap();
        let d = mgr
            .delivery_create(DeliveryCreateRequest {
                ws_id: id.clone(),
                title: "verified".into(),
                summary: None,
                branch: None,
                evidence: vec![],
                commit_message: None,
            })
            .unwrap();
        let did = &d.delivery.delivery_id;
        let plan = mgr
            .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
                delivery_id: did.clone(),
                branch: Some("independent".into()),
                target_dir: None,
            })
            .unwrap();
        mgr.apply_delivery_confirm(did, &plan.plan_id.unwrap())
            .unwrap();
        git(
            work,
            &[
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "tracked.txt",
            ],
        );
        let check = mgr.workspace_delete_preflight(id).unwrap();
        assert_eq!(check.can_delete_directly, !extra_index, "{check:?}");
        git(&origin, &["branch", "-D", "independent"]);
        assert!(mgr.workspace_delete_preflight(id).unwrap().requires_force);
    }
}

#[test]
fn second_review_plain_sources_remain_real_including_original_scaffold_names() {
    for file in ["STATUS.md", "draft"] {
        let (tmp, _, mgr) = setup();
        let source = tmp.path().join("input");
        fs::create_dir(&source).unwrap();
        let path = source.join(file);
        fs::write(&path, "only").unwrap();
        let w = mgr
            .spawn(SpawnRequest {
                source: SpawnSource::Dir { source_dir: source },
                ..Default::default()
            })
            .unwrap();
        let id = &w.workspace.ws_id;
        let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
        let child = mgr.fork(&snap, None, Default::default()).unwrap();
        let ok = mgr.workspace_delete_preflight(id).unwrap();
        assert!(ok.can_delete_directly, "{ok:?}");
        fs::write(path, "lost").unwrap();
        let check = mgr.workspace_delete_preflight(id).unwrap();
        assert!(
            check
                .risks
                .iter()
                .any(|r| r.kind == "source_changed" && r.path == file)
        );
        assert_eq!(
            mgr.workspace_delete_checked(id, true, Some(&ok.confirmation))
                .unwrap_err()
                .error_code(),
            "DELETE_PREFLIGHT_STALE"
        );
        assert!(mgr.workspace_delete(&child.workspace.ws_id, false).is_err());
        assert_eq!(fs::read(w.paths.work.join(file)).unwrap(), b"only");
    }
}

#[test]
fn second_review_pending_single_delete_blocks_another_attempt_and_preserves_both_trees() {
    let (_tmp, home, mgr) = setup();
    let w = mgr.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let op = format!("del-ws-{id}-old");
    let q = home.quarantine_dir().join(&op);
    let mut intent = JournalEntry::new(JournalOp::DeleteWorkspace, &op);
    intent.db_row_id = Some(id.clone());
    intent.target_path = Some(w.paths.root.clone());
    intent.quarantine_path = Some(q.clone());
    intent.original_tree = mgr.workspace_delete_preflight(id).unwrap().seal;
    intent.phase = JournalPhase::Prepared;
    mgr.store.journals().unwrap().write(&mut intent).unwrap();
    fs::rename(&w.paths.root, &q).unwrap();
    fs::write(q.join("work/late"), b"late").unwrap();
    fs::create_dir_all(&w.paths.work).unwrap();
    fs::write(w.paths.work.join("replacement"), b"future").unwrap();
    drop(mgr);
    let mgr = WorkspaceManager::open(home.clone()).unwrap();
    assert_eq!(
        mgr.workspace_delete_preflight(id).unwrap_err().error_code(),
        "WORKSPACE_DELETE_PENDING"
    );
    assert_eq!(
        mgr.workspace_delete(id, true).unwrap_err().error_code(),
        "WORKSPACE_DELETE_PENDING"
    );
    assert_eq!(
        mgr.checkpoint(id, None).unwrap_err().error_code(),
        "WORKSPACE_DELETE_PENDING"
    );
    for _ in 0..2 {
        assert!(!mgr.store.repair().unwrap().errors.is_empty());
        assert_eq!(fs::read(q.join("work/late")).unwrap(), b"late");
        assert_eq!(
            fs::read(w.paths.work.join("replacement")).unwrap(),
            b"future"
        );
    }
    fs::rename(w.paths.root, home.root().join("retained")).unwrap();
    assert_eq!(mgr.store.repair().unwrap().restored, 1);
    assert_eq!(fs::read(w.paths.work.join("late")).unwrap(), b"late");
}

#[test]
fn second_review_external_export_and_branch_must_survive_staging() {
    for export in [false, true] {
        let (tmp, _, mgr) = setup();
        let p = mgr
            .project_create(CreateProjectRequest {
                name: "Evidence".into(),
                root_path: None,
                description: None,
                create_default_workspace: false,
            })
            .unwrap()
            .project
            .project_id;
        let origin = tmp.path().join("repo");
        init_git_repo(&origin);
        let w = spawn_git_ws(&mgr, &origin, Some(p.clone()));
        let id = &w.workspace.ws_id;
        let target = tmp.path().join("out");
        if export {
            fs::write(w.paths.outputs.join("report"), "data").unwrap();
            mgr.publish(PublishRequest {
                ws_id: id.clone(),
                rel_path: "report".into(),
                title: Some("Title".into()),
                kind: None,
                summary: None,
            })
            .unwrap();
        } else {
            git(&w.paths.work, &["commit", "--allow-empty", "-m", "private"]);
            fs::write(w.paths.work.join("tracked.txt"), b"new").unwrap();
            git(&w.paths.work, &["commit", "-am", "new"]);
        }
        let d = mgr
            .delivery_create(DeliveryCreateRequest {
                ws_id: id.clone(),
                title: "release".into(),
                branch: None,
                summary: None,
                commit_message: None,
                evidence: Vec::new(),
            })
            .unwrap();
        let did = &d.delivery.delivery_id;
        let plan = mgr
            .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
                delivery_id: did.clone(),
                branch: (!export).then(|| "outside".into()),
                target_dir: export.then(|| target.clone()),
            })
            .unwrap();
        mgr.apply_delivery_confirm(did, &plan.plan_id.unwrap())
            .unwrap();
        let preview = mgr.project_delete_preflight(&p).unwrap();
        assert!(preview.can_delete_directly, "{preview:?}");
        let result = mgr.execute_project_deletion(
            &p,
            true,
            false,
            Some(&preview.confirmation),
            |phase, _| {
                if phase == "before-commit" {
                    if export {
                        fs::rename(&target, tmp.path().join("moved")).unwrap();
                    } else {
                        git(&origin, &["branch", "-D", "outside"]);
                    }
                }
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().error_code(), "PROJECT_DELETE_RESTORED");
        assert!(w.paths.work.is_dir());
        assert!(mgr.project_delete_preflight(&p).unwrap().requires_force);
    }
}

#[test]
fn second_review_local_git_notes_in_a_protection_point_are_preserved() {
    let (tmp, _, mgr) = setup();
    let origin = tmp.path().join("git");
    init_git_repo(&origin);
    let w = spawn_git_ws(&mgr, &origin, None);
    let id = &w.workspace.ws_id;
    let before = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    let script = w.paths.work.join(".git/hooks/local-notes.txt");
    fs::write(&script, b"only here").unwrap();
    let pre = mgr.workspace_delete_preflight(id).unwrap();
    assert!(
        pre.risks
            .iter()
            .any(|r| r.kind == "git_local_file" && r.path.ends_with("local-notes.txt"))
    );
    let safety = mgr
        .rollback(id, &before)
        .unwrap()
        .safety_snapshot_id
        .unwrap();
    let check = mgr.workspace_delete_preflight(id).unwrap();
    assert!(
        check
            .risks
            .iter()
            .any(|r| r.kind == "history_only" && r.path.contains(&safety))
    );
    assert!(mgr.workspace_delete(id, false).is_err());
}

#[test]
fn local_git_configuration_and_description_do_not_disappear_with_a_clean_checkout() {
    let (tmp, _, mgr) = setup();
    let origin = tmp.path().join("source");
    init_git_repo(&origin);
    let w = spawn_git_ws(&mgr, &origin, None);
    let id = &w.workspace.ws_id;
    let target = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    git(
        &w.paths.work,
        &[
            "config",
            "--local",
            "branch.main.description",
            "local design notes",
        ],
    );
    let check = mgr.workspace_delete_preflight(id).unwrap();
    assert!(check.risks.iter().any(|r| r.path == ".git/config"));
    assert!(
        !serde_json::to_string(&check)
            .unwrap()
            .contains("local design notes")
    );
    let safety = mgr
        .rollback(id, &target)
        .unwrap()
        .safety_snapshot_id
        .unwrap();
    assert!(
        mgr.workspace_delete_preflight(id)
            .unwrap()
            .risks
            .iter()
            .any(|r| r.kind == "history_only" && r.path.contains(&safety))
    );
}

#[test]
fn temporarily_inaccessible_quarantine_keeps_a_pending_delete_recoverable() {
    let (_tmp, home, mgr) = setup();
    let w = mgr.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let q = home.quarantine_dir().join("del-ws-moved");
    let mut j = JournalEntry::new(JournalOp::DeleteWorkspace, "del-ws-moved");
    j.phase = JournalPhase::Prepared;
    j.db_row_id = Some(id.clone());
    j.target_path = Some(w.paths.root.clone());
    j.quarantine_path = Some(q.clone());
    j.pin_original(&w.paths.root).unwrap();
    let store = mgr.store.journals().unwrap();
    store.write(&mut j).unwrap();
    fs::rename(&w.paths.root, &q).unwrap();
    fs::set_permissions(home.quarantine_dir(), fs::Permissions::from_mode(0o000)).unwrap();
    let result = mgr.store.repair();
    fs::set_permissions(home.quarantine_dir(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!result.unwrap().errors.is_empty());
    assert_eq!(
        store.read(&j.op_id).unwrap().unwrap().phase,
        JournalPhase::Prepared
    );
    assert_eq!(mgr.store.repair().unwrap().restored, 1);
    assert!(w.paths.work.is_dir());
    assert_eq!(mgr.store.repair().unwrap().restored, 0);
}

#[test]
fn sidecar_cleanup_does_not_claim_success_on_permission_failures() {
    let (_tmp, home, mgr) = setup();
    let w = mgr.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let view = home.views_dir().join(format!("{id}-code"));
    fs::create_dir(&view).unwrap();
    fs::set_permissions(home.views_dir(), fs::Permissions::from_mode(0o500)).unwrap();
    let removed = mgr.workspace_delete(id, false);
    let attempted = mgr.store.repair();
    fs::set_permissions(home.views_dir(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        removed.unwrap_err().error_code(),
        "WORKSPACE_DELETE_COMMITTED"
    );
    assert!(!attempted.unwrap().errors.is_empty());
    assert!(view.exists());
    assert_eq!(mgr.store.repair().unwrap().completed, 1);
    assert!(!view.exists());
    assert_eq!(mgr.store.repair().unwrap().completed, 0);
}
