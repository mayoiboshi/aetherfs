use super::*;

fn create_three_repo_workspace(
    tmp: &Path,
    mgr: &WorkspaceManager,
) -> (PathBuf, crate::SpawnResult, String, String, String) {
    let parent = tmp.join("abc-parent");
    for name in ["repo-a", "repo-b", "repo-c"] {
        init_subrepo(&parent.join(name), name);
    }
    let base_a = git(&parent.join("repo-a"), &["rev-parse", "HEAD"]);
    let base_b = git(&parent.join("repo-b"), &["rev-parse", "HEAD"]);
    let base_c = git(&parent.join("repo-c"), &["rev-parse", "HEAD"]);

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: parent.clone(),
            },
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws.workspace.mode, "generic");
    let work = ws.paths.work.clone();

    // A: committed changes (two separate agent commits, both must be preserved).
    fs::write(work.join("repo-a/code.txt"), b"A committed v2\n").unwrap();
    git(&work.join("repo-a"), &["add", "-A"]);
    git(&work.join("repo-a"), &["commit", "-m", "agent commit A1"]);
    let a_commit_1 = git(&work.join("repo-a"), &["rev-parse", "HEAD"]);
    fs::write(work.join("repo-a/extra_a.txt"), b"extra A\n").unwrap();
    git(&work.join("repo-a"), &["add", "-A"]);
    git(&work.join("repo-a"), &["commit", "-m", "agent commit A2"]);
    let a_head = git(&work.join("repo-a"), &["rev-parse", "HEAD"]);
    assert_ne!(a_commit_1, a_head);

    // B: only uncommitted file modifications + an untracked file.
    fs::write(work.join("repo-b/code.txt"), b"B uncommitted v2\n").unwrap();
    fs::write(work.join("repo-b/new_b.txt"), b"B new file\n").unwrap();

    // C: completely untouched.
    (parent, ws, base_a, base_b, base_c)
}

#[test]
fn stage2_three_repo_abc_single_source_of_truth_end_to_end() {
    let (tmp, home, mgr) = setup();
    let (parent, ws, base_a, base_b, base_c) =
        create_three_repo_workspace(tmp.path(), &mgr);
    let ws_id = &ws.workspace.ws_id;
    let work = &ws.paths.work;

    // 1. Code View (live, changed_only=true) shows A + B, and 0 changes in C.
    let tree_changed = mgr.code_view_tree(ws_id, true).unwrap();
    assert_eq!(tree_changed.changed_files, 4, "A(2 files)+B(2 files): {tree_changed:?}");
    let changed_paths: Vec<&str> = tree_changed.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(changed_paths.contains(&"repo-a/code.txt"), "missing A code: {changed_paths:?}");
    assert!(changed_paths.contains(&"repo-a/extra_a.txt"));
    assert!(changed_paths.contains(&"repo-b/code.txt"), "missing B uncommitted code: {changed_paths:?}");
    assert!(changed_paths.contains(&"repo-b/new_b.txt"));
    assert!(!changed_paths.iter().any(|p| p.starts_with("repo-c/")), "C must have 0 changes: {changed_paths:?}");

    let sum_c = tree_changed.repos.iter().find(|r| r.rel_path == "repo-c").unwrap();
    assert_eq!(sum_c.changed_count, 0);
    assert!(!sum_c.dirty);
    let sum_b = tree_changed.repos.iter().find(|r| r.rel_path == "repo-b").unwrap();
    assert!(sum_b.changed_count >= 2);

    // code_view_file compares against base_commit (not HEAD).
    let fa = mgr.code_view_file(ws_id, "repo-a/code.txt").unwrap();
    assert_eq!(fa.change_status.as_deref(), Some("M"));
    assert!(fa.added_lines >= 1, "expected diff against base_commit for A: {fa:?}");
    let fa_new = mgr.code_view_file(ws_id, "repo-a/extra_a.txt").unwrap();
    assert_eq!(fa_new.change_status.as_deref(), Some("A"));
    let fb = mgr.code_view_file(ws_id, "repo-b/code.txt").unwrap();
    assert_eq!(fb.change_status.as_deref(), Some("M"));
    assert!(fb.diff_hunks.as_ref().unwrap().iter().flat_map(|h| &h.lines).any(|l| l.contains("B uncommitted v2")));

    // 2. Live diff with from=None compares against fixed base_commit across all repos.
    let live_diff = mgr.diff(ws_id, None, None).unwrap();
    assert!(live_diff.from.starts_with("git:"), "expected git baseline, got {}", live_diff.from);
    let mut diff_rels: Vec<&str> = live_diff
        .files
        .iter()
        .filter(|f| f.scope == "work")
        .map(|f| f.rel_path.as_str())
        .filter(|p| p.starts_with("repo-"))
        .collect();
    diff_rels.sort();
    assert_eq!(
        diff_rels,
        vec!["repo-a/code.txt", "repo-a/extra_a.txt", "repo-b/code.txt", "repo-b/new_b.txt"],
        "diff must include A and B against fixed base_commit and skip C"
    );

    // 3. Freeze immutable delivery.
    let d = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: ws_id.clone(),
            title: "ABC delivery".into(),
            summary: Some("A committed, B uncommitted, C untouched".into()),
            evidence: vec!["cargo test".into()],
            commit_message: Some("freeze B candidate".into()),
            branch: None,
        })
        .unwrap();
    assert_eq!(d.delivery.status, "frozen");
    assert_eq!(d.repos.len(), 3);

    let da = d.repos.iter().find(|r| r.rel_path == "repo-a").unwrap();
    let db = d.repos.iter().find(|r| r.rel_path == "repo-b").unwrap();
    let dc = d.repos.iter().find(|r| r.rel_path == "repo-c").unwrap();

    assert_eq!(da.candidate_commit, git(&work.join("repo-a"), &["rev-parse", "HEAD"]));
    assert_eq!(da.base_commit, base_a);
    assert_eq!(da.commits_ahead, 2);
    assert!(!da.had_uncommitted);
    assert!(Path::new(&da.candidate_bundle_path).is_file());

    assert_ne!(db.candidate_commit, db.base_commit);
    assert_eq!(db.base_commit, base_b);
    assert_eq!(db.commits_ahead, 1);
    assert!(db.had_uncommitted);
    assert_eq!(git(&work.join("repo-b"), &["rev-parse", "HEAD"]), base_b, "delivery_create must not commit inside live work/");
    assert!(Path::new(&db.candidate_bundle_path).is_file());
    let db_files: Vec<String> = serde_json::from_str(&db.changed_files_json).unwrap();
    assert_eq!(db_files, vec!["code.txt", "new_b.txt"]);

    assert_eq!(dc.base_commit, base_c);
    assert_eq!(dc.candidate_commit, base_c);
    assert_eq!(dc.commits_ahead, 0);
    assert!(dc.candidate_bundle_path.is_empty());
    assert_eq!(dc.changed_files_json, "[]");

    // Freeze-once: subsequent live edits do NOT change frozen delivery candidates or views.
    fs::write(work.join("repo-a/after_delivery.txt"), b"later edit\n").unwrap();
    fs::write(work.join("repo-b/later_b.txt"), b"later B edit\n").unwrap();

    let dtree_changed = mgr.code_view_tree_for_delivery(&d.delivery.delivery_id, true).unwrap();
    assert_eq!(dtree_changed.changed_files, 4, "delivery tree must match live changed set: {dtree_changed:?}");
    let mut dchanged: Vec<&str> = dtree_changed.entries.iter().map(|e| e.path.as_str()).collect();
    dchanged.sort();
    assert_eq!(dchanged, changed_paths, "delivery frozen tree paths must match live tree paths");
    assert!(!dchanged.iter().any(|p| p.contains("after_delivery") || p.contains("later_b")));

    let dfile_a = mgr.code_view_file_for_delivery(&d.delivery.delivery_id, "repo-a/code.txt").unwrap();
    assert_eq!(dfile_a.change_status.as_deref(), Some("M"));
    assert!(dfile_a.content.as_deref().unwrap().contains("A committed v2"));
    assert!(dfile_a.diff_hunks.as_ref().unwrap().iter().flat_map(|h| &h.lines).any(|l| l.contains("A committed v2")));

    let dfile_b_new = mgr.code_view_file_for_delivery(&d.delivery.delivery_id, "repo-b/new_b.txt").unwrap();
    assert_eq!(dfile_b_new.change_status.as_deref(), Some("A"));
    assert_eq!(dfile_b_new.content.as_deref(), Some("B new file\n"));
    assert_eq!(dfile_b_new.added_lines, 1);

    let mat = mgr.materialize_code_view_for_delivery(&d.delivery.delivery_id).unwrap();
    assert_eq!(mat.path, home.views_dir().join(format!("{}-delivery-{}-code", ws_id, d.delivery.delivery_id)));
    assert!(mat.path.join("repo-a/code.txt").is_file());
    assert!(mat.path.join("repo-b/new_b.txt").is_file());
    assert!(!mat.path.join("repo-a/after_delivery.txt").exists());
    assert!(mat.path.join("repo-c/code.txt").is_file(), "unchanged C files present in full materialized view");
    let mode = fs::metadata(mat.path.join("repo-a/code.txt")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o444);
    assert!(fs::write(mat.path.join("repo-a/code.txt"), b"tamper").is_err());

    // 5. Dry-run + confirm: applies A + B, skips C, uses exact frozen candidate_commit SHAs.
    let plan = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: d.delivery.delivery_id.clone(),
            branch: None,
            target_dir: None,
        })
        .unwrap();
    assert!(plan.confirmable, "plan conflicts: {:?}", plan.conflicts);
    assert_eq!(plan.repo_results.len(), 2, "only A and B are active: {plan:?}");
    let plan_id = plan.plan_id.clone().unwrap();

    fs::write(work.join("repo-b/code.txt"), b"DIRTY AFTER PREVIEW\n").unwrap();

    let result = mgr
        .apply_delivery_confirm(&d.delivery.delivery_id, &plan_id)
        .unwrap();
    assert!(result.applied);
    assert!(!result.already_applied);
    assert_eq!(result.repo_results.len(), 2);

    for (rel, cand) in [("repo-a", &da.candidate_commit), ("repo-b", &db.candidate_commit)] {
        let origin_dir = parent.join(rel);
        let target_ref = format!("refs/heads/{}", d.repos.iter().find(|r| r.rel_path == rel).unwrap().target_branch);
        let got = git(&origin_dir, &["rev-parse", &target_ref]);
        assert_eq!(&got, cand, "origin {rel} branch must equal exact frozen candidate SHA");
        let base = if rel == "repo-a" { &base_a } else { &base_b };
        let count = git(&origin_dir, &["rev-list", "--count", &format!("{base}..{target_ref}")]);
        assert_eq!(count, if rel == "repo-a" { "2" } else { "1" });
    }
    let c_target_ref = format!("refs/heads/{}", dc.target_branch);
    assert!(!crate::git_util::git_success(&parent.join("repo-c"), &["show-ref", "--verify", "--quiet", &c_target_ref]));
    assert_eq!(fs::read_to_string(parent.join("repo-b/code.txt")).unwrap(), "initial content for repo-b\n");

    let events_before = mgr.store().db().list_apply_events(Some(ws_id), None).unwrap().len();
    let again = mgr
        .apply_delivery_confirm(&d.delivery.delivery_id, &plan_id)
        .unwrap();
    assert!(again.already_applied);
    assert!(again.applied);
    let events_after = mgr.store().db().list_apply_events(Some(ws_id), None).unwrap().len();
    assert_eq!(events_before, events_after);
}

#[test]
fn stage2_artifact_version_history_prefix_gc_and_tamper() {
    let (_tmp, _home, mgr) = setup();
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;
    let report_path = ws.paths.artifacts_dir.join("report.md");
    fs::write(&report_path, b"version 1 content\n").unwrap();

    let v1 = mgr
        .publish(PublishRequest {
            ws_id: ws_id.clone(),
            rel_path: "artifacts/report.md".into(),
            title: Some("Report v1".into()),
            kind: None,
            summary: Some("first".into()),
        })
        .unwrap();
    assert_eq!(v1.rel_path, "report.md");

    fs::write(&report_path, b"version 2 content\n").unwrap();
    mgr.publish(PublishRequest {
        ws_id: ws_id.clone(),
        rel_path: "report.md".into(),
        title: Some("Report v2".into()),
        kind: None,
        summary: Some("second".into()),
    })
    .unwrap();

    let versions = mgr.list_artifact_versions(ws_id, Some("report.md")).unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].version_num, 1);
    assert_eq!(versions[1].version_num, 2);
    let versions_prefixed = mgr.list_artifact_versions(ws_id, Some("artifacts/report.md")).unwrap();
    assert_eq!(versions_prefixed.len(), 2);
    assert_eq!(versions_prefixed[0].version_id, versions[0].version_id);

    let pf_prefixed = mgr.published_file(ws_id, "artifacts/report.md").unwrap().unwrap();
    assert_eq!(fs::read(&pf_prefixed).unwrap(), b"version 2 content\n");
    assert_eq!(mgr.published_file(ws_id, "outputs/report.md").unwrap(), Some(pf_prefixed.clone()));
    assert_eq!(mgr.published_file(ws_id, "report.md").unwrap(), Some(pf_prefixed));

    let v1_file = mgr.published_version_file(ws_id, &versions[0].version_id).unwrap();
    assert_eq!(fs::read(&v1_file).unwrap(), b"version 1 content\n");
    let v2_file = mgr.published_version_file(ws_id, &versions[1].version_id).unwrap();
    assert_eq!(fs::read(&v2_file).unwrap(), b"version 2 content\n");

    let unref = mgr.store().put_bytes(b"unreferenced temp blob").unwrap();
    assert!(mgr.store().blob_path(&unref.hash).is_file());
    let gc_report = mgr.store().gc(true, false).unwrap();
    assert!(gc_report.unreferenced_blobs.contains(&unref.hash));
    assert!(!mgr.store().blob_path(&unref.hash).exists());
    assert!(mgr.store().blob_path(&versions[0].blob_hash).is_file(), "v1 blob survived GC");
    assert!(mgr.store().blob_path(&versions[1].blob_hash).is_file(), "v2 blob survived GC");
    assert_eq!(fs::read(mgr.published_version_file(ws_id, &versions[0].version_id).unwrap()).unwrap(), b"version 1 content\n");

    let cas_file = mgr.store().blob_path(&versions[0].blob_hash);
    fs::set_permissions(&cas_file, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&cas_file, b"tampered bytes\n").unwrap();
    let tamper_err = mgr.published_version_file(ws_id, &versions[0].version_id).unwrap_err();
    assert_eq!(tamper_err.error_code(), "ARTIFACT_CORRUPT");
    assert_eq!(tamper_err.exit_code(), 3);
    fs::write(&cas_file, b"version 1 content\n").unwrap();
    assert_eq!(fs::read(mgr.published_version_file(ws_id, &versions[0].version_id).unwrap()).unwrap(), b"version 1 content\n");

    fs::write(&report_path, b"draft v3 unpublished\n").unwrap();
    let d = mgr.delivery_create(DeliveryCreateRequest {
        ws_id: ws_id.clone(),
        title: "artifact freeze".into(),
        summary: None,
        evidence: Vec::new(),
        commit_message: None,
        branch: None,
    }).unwrap();
    assert_eq!(d.artifacts.len(), 1);
    assert_eq!(d.artifacts[0].version_id, versions[1].version_id);
    assert_eq!(d.artifacts[0].blob_hash, versions[1].blob_hash);
}

#[test]
fn stage2_dehydrated_rejection_target_state_change_and_directory_compensation() {
    static ENV_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _env_guard = ENV_MUTEX.lock().unwrap();

    let (tmp, _home, mgr) = setup();
    let origin = tmp.path().join("origin-dehyd");
    init_git_repo(&origin);
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin.clone(),
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    let ws_id = ws.workspace.ws_id.clone();
    fs::write(ws.paths.work.join("tracked.txt"), b"updated by agent\n").unwrap();

    mgr.dehydrate(&ws_id).unwrap();
    let err = mgr.delivery_create(DeliveryCreateRequest {
        ws_id: ws_id.clone(),
        title: "should fail".into(),
        summary: None,
        evidence: Vec::new(),
        commit_message: Some("c".into()),
        branch: None,
    }).unwrap_err();
    assert_eq!(err.error_code(), "WORKSPACE_DEHYDRATED");
    mgr.rehydrate(&ws_id).unwrap();

    fs::write(ws.paths.work.join("tracked.txt"), b"updated by agent after rehydrate\n").unwrap();
    let d = mgr.delivery_create(DeliveryCreateRequest {
        ws_id: ws_id.clone(),
        title: "after rehydrate".into(),
        summary: None,
        evidence: Vec::new(),
        commit_message: Some("candidate commit".into()),
        branch: Some("review/dehyd".into()),
    }).unwrap();

    let plan = mgr.apply_delivery_dry_run(DeliveryApplyDryRunRequest {
        delivery_id: d.delivery.delivery_id.clone(),
        branch: Some("review/dehyd".into()),
        target_dir: None,
    }).unwrap();
    assert!(plan.confirmable);
    git(&origin, &["branch", "review/dehyd", "HEAD"]);
    let confirm_err = mgr
        .apply_delivery_confirm(&d.delivery.delivery_id, plan.plan_id.as_deref().unwrap())
        .unwrap_err();
    assert_eq!(confirm_err.error_code(), "TARGET_STATE_CHANGED");
    assert_eq!(
        git(&origin, &["rev-parse", "refs/heads/review/dehyd"]),
        ws.workspace.base_commit.clone().unwrap()
    );
    let re_err = mgr
        .apply_delivery_confirm(&d.delivery.delivery_id, plan.plan_id.as_deref().unwrap())
        .unwrap_err();
    assert_eq!(re_err.error_code(), "PLAN_NOT_EXECUTABLE");

    let ews = mgr.spawn(SpawnRequest { source: SpawnSource::Empty, ..Default::default() }).unwrap();
    fs::write(ews.paths.artifacts_dir.join("a.txt"), b"frozen A\n").unwrap();
    fs::write(ews.paths.artifacts_dir.join("b.txt"), b"frozen B\n").unwrap();
    for name in ["a.txt", "b.txt"] {
        mgr.publish(PublishRequest {
            ws_id: ews.workspace.ws_id.clone(),
            rel_path: name.into(),
            title: None,
            kind: None,
            summary: None,
        }).unwrap();
    }

    let dd = mgr.delivery_create(DeliveryCreateRequest {
        ws_id: ews.workspace.ws_id.clone(),
        title: "dir apply comp".into(),
        summary: None,
        evidence: Vec::new(),
        commit_message: None,
        branch: None,
    }).unwrap();
    let target_dir = tmp.path().join("dir-comp-target");
    let dplan = mgr.apply_delivery_dry_run(DeliveryApplyDryRunRequest {
        delivery_id: dd.delivery.delivery_id.clone(),
        branch: None,
        target_dir: Some(target_dir.clone()),
    }).unwrap();
    assert!(dplan.confirmable);
    assert!(dplan.plan_id.is_some());

    unsafe { std::env::set_var("AETHERFS_TEST_FAIL_APPLY_REPO", "b.txt") };
    let fail_res = mgr.apply_delivery_confirm(&dd.delivery.delivery_id, dplan.plan_id.as_deref().unwrap());
    unsafe { std::env::remove_var("AETHERFS_TEST_FAIL_APPLY_REPO") };
    assert!(fail_res.is_err());
    assert!(!target_dir.join("a.txt").exists(), "created a.txt compensated");
    assert!(!target_dir.join("b.txt").exists());
    let failed_plan = mgr.store().db().get_apply_plan(dplan.plan_id.as_deref().unwrap()).unwrap().unwrap();
    assert_eq!(failed_plan.status, "compensated");

    let target_ok = tmp.path().join("dir-ok-target");
    let ok_plan = mgr.apply_delivery_dry_run(DeliveryApplyDryRunRequest {
        delivery_id: dd.delivery.delivery_id.clone(),
        branch: None,
        target_dir: Some(target_ok.clone()),
    }).unwrap();
    let ok_res = mgr.apply_delivery_confirm(&dd.delivery.delivery_id, ok_plan.plan_id.as_deref().unwrap()).unwrap();
    assert!(ok_res.applied);
    assert_eq!(fs::read_to_string(target_ok.join("a.txt")).unwrap(), "frozen A\n");
    assert_eq!(fs::read_to_string(target_ok.join("b.txt")).unwrap(), "frozen B\n");
}

#[test]
fn code_comparison_tracks_each_repo_and_only_includes_frozen_paths() {
    use CodeComparison::*;
    let (tmp, _, m) = setup();
    let (_, ws, _, _, _) = create_three_repo_workspace(tmp.path(), &m);
    let id = &ws.workspace.ws_id;
    let work = &ws.paths.work;
    m.delivery_create(DeliveryCreateRequest {
        ws_id: id.clone(),
        title: "ABC".into(),
        summary: None,
        commit_message: None,
        evidence: vec![],
        branch: None,
    })
    .unwrap();
    let list = |scope| m.code_view_tree_compared(id, true, scope).unwrap();
    assert!(list(SinceDelivery).entries.is_empty());
    assert_eq!(list(Uncommitted).changed_files, 2);
    assert_eq!(list(Cumulative).changed_files, 4);
    assert!(
        !list(Cumulative)
            .repos
            .iter()
            .find(|r| r.rel_path == "repo-a")
            .unwrap()
            .dirty
    );
    fs::write(work.join("repo-a/code.txt"), "next commit\n").unwrap();
    git(&work.join("repo-a"), &["commit", "-am", "next"]);
    fs::remove_file(work.join("repo-b/new_b.txt")).unwrap();
    fs::write(work.join("repo-c/新 文档"), "new\n").unwrap();
    let tree = list(SinceDelivery);
    assert_eq!(tree.changed_files, 3);
    assert!(tree.repos.iter().all(|r| r.changed_count == 1));
    assert_eq!(
        tree.entries
            .iter()
            .find(|r| r.path == "repo-b/new_b.txt")
            .unwrap()
            .change_status
            .as_deref(),
        Some("D")
    );
    assert_eq!(
        m.code_view_file_compared(id, "repo-b/new_b.txt", SinceDelivery)
            .unwrap()
            .removed_lines,
        1
    );
    let f = m
        .code_view_file_compared(id, "repo-a/code.txt", SinceDelivery)
        .unwrap();
    assert!(
        f.diff_hunks.unwrap()[0]
            .lines
            .iter()
            .any(|l| l.contains("committed v2"))
    );
    assert!(
        m.code_view_file_compared(id, "repo-a/code.txt", Uncommitted)
            .unwrap()
            .change_status
            .is_none()
    );
    assert_eq!(list(Uncommitted).changed_files, 2);
}
