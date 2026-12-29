use super::*;
use aetherfs_cas::{JournalEntry, JournalOp, JournalPhase};

#[test]
fn changed_bundle_body_invalidates_the_entire_preview() {
    let (tmp, _, m) = setup();
    let repo = tmp.path().join("origin");
    init_git_repo(&repo);
    let ws = m.spawn(SpawnRequest {
        source: SpawnSource::Git { repo_path: repo.clone(), rev: None },
        ..Default::default()
    }).unwrap();
    fs::write(ws.paths.work.join("change"), b"frozen").unwrap();
    let delivery = freeze(&m, &ws);
    let plan = preview(&m, &delivery, None).plan_id.unwrap();
    let bundle = Path::new(&delivery.repos[0].candidate_bundle_path);
    let original = fs::read(bundle).unwrap();
    let mut changed = original.clone();
    *changed.last_mut().unwrap() ^= 1;
    fs::set_permissions(bundle, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(bundle, changed).unwrap();
    let did = &delivery.delivery.delivery_id;
    assert_eq!(m.apply_delivery_confirm(did, &plan).unwrap_err().error_code(), "TARGET_STATE_CHANGED");
    assert!(git(&repo, &["branch", "--list", "review"]).is_empty());
    fs::write(bundle, original).unwrap();
    assert_eq!(m.apply_delivery_confirm(did, &plan).unwrap_err().error_code(), "PLAN_NOT_EXECUTABLE");
    let new_plan = preview(&m, &delivery, None).plan_id.unwrap();
    m.apply_delivery_confirm(did, &new_plan).unwrap();
    assert_eq!(git(&repo, &["show", "review:change"]), "frozen");
}

fn freeze(m: &WorkspaceManager, ws: &SpawnResult) -> DeliveryDetail {
    m.delivery_create(DeliveryCreateRequest {
        ws_id: ws.workspace.ws_id.clone(),
        title: "review".into(),
        branch: Some("review".into()),
        summary: None,
        evidence: Vec::new(),
        commit_message: None,
    })
    .unwrap()
}

fn preview(
    m: &WorkspaceManager,
    d: &DeliveryDetail,
    target_dir: Option<PathBuf>,
) -> DeliveryApplyPlanReport {
    m.apply_delivery_dry_run(DeliveryApplyDryRunRequest {
        delivery_id: d.delivery.delivery_id.clone(),
        branch: None,
        target_dir,
    })
    .unwrap()
}

fn with_artifact(m: &WorkspaceManager) -> DeliveryDetail {
    let ws = m.spawn(Default::default()).unwrap();
    fs::write(ws.paths.artifacts_dir.join("note"), b"frozen").unwrap();
    m.publish(PublishRequest {
        ws_id: ws.workspace.ws_id.clone(),
        rel_path: "note".into(),
        title: None,
        kind: None,
        summary: None,
    })
    .unwrap();
    freeze(m, &ws)
}

fn replay(m: &WorkspaceManager, pid: &str, phase: JournalPhase) -> JournalEntry {
    let j = m.store().journals().unwrap();
    let mut rec = j
        .list()
        .unwrap()
        .into_iter()
        .find(|item| item.op == JournalOp::DeliveryApply && item.db_row_id.as_deref() == Some(pid))
        .unwrap();
    assert_eq!(rec.phase, JournalPhase::Completed);
    rec.phase = phase;
    j.write(&mut rec).unwrap();
    rec
}

#[test]
fn committed_directory_repair_rolls_forward_once() {
    let (tmp, _, m) = setup();
    let d = with_artifact(&m);
    let dir = tmp.path().join("out");
    let pid = preview(&m, &d, Some(dir.clone())).plan_id.unwrap();
    m.apply_delivery_confirm(&d.delivery.delivery_id, &pid)
        .unwrap();
    replay(&m, &pid, JournalPhase::Committed);
    let path = dir.join("note");
    fs::rename(&path, dir.join("prior")).unwrap();
    fs::write(&path, "edited by a human").unwrap();
    for _ in 0..2 {
        assert!(m.store().repair().unwrap().errors.is_empty());
        assert_eq!(fs::read(&path).unwrap(), b"edited by a human");
        assert!(
            m.apply_delivery_confirm(&d.delivery.delivery_id, &pid)
                .unwrap()
                .already_applied
        );
    }
    assert_eq!(
        m.workspace_detail(&d.delivery.ws_id)
            .unwrap()
            .apply_events
            .len(),
        1
    );
}

#[test]
fn committed_git_repair_finishes_before_database_commit() {
    let (tmp, _, m) = setup();
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let ws = m
        .spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: repo.clone(),
            },
            ..Default::default()
        })
        .unwrap();
    fs::write(ws.paths.work.join("new"), "work").unwrap();
    let d = freeze(&m, &ws);
    let did = &d.delivery.delivery_id;
    let pid = preview(&m, &d, None).plan_id.unwrap();
    m.apply_delivery_confirm(did, &pid).unwrap();
    replay(&m, &pid, JournalPhase::Committed);
    let db = m.store().db();
    db.update_apply_plan_status(&pid, "applying").unwrap();
    db.update_delivery_status(did, "frozen").unwrap();
    db.connection()
        .execute("DELETE FROM apply_events", [])
        .unwrap();
    for _ in 0..2 {
        assert!(m.store().repair().unwrap().errors.is_empty());
        assert_eq!(git(&repo, &["show", "review:new"]), "work");
        assert_eq!(db.get_apply_plan(&pid).unwrap().unwrap().status, "applied");
        assert_eq!(m.delivery_show(did).unwrap().delivery.status, "applied");
        assert_eq!(
            m.workspace_detail(&d.delivery.ws_id)
                .unwrap()
                .apply_events
                .len(),
            1
        );
    }
}

#[test]
fn prepared_directory_repair_protects_substitutions_and_edits() {
    for scenario in ["replace", "edit", "untouched"] {
        let (tmp, _, m) = setup();
        let d = with_artifact(&m);
        let dir = tmp.path().join("out");
        let pid = preview(&m, &d, Some(dir.clone())).plan_id.unwrap();
        m.apply_delivery_confirm(&d.delivery.delivery_id, &pid)
            .unwrap();
        replay(&m, &pid, JournalPhase::Prepared);
        m.store()
            .db()
            .update_apply_plan_status(&pid, "applying")
            .unwrap();
        let path = dir.join("note");
        if scenario == "replace" {
            fs::rename(&path, dir.join("mine")).unwrap();
            fs::write(&path, b"frozen").unwrap();
        } else if scenario == "edit" {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            fs::write(&path, b"edited").unwrap();
        }
        let _ = m.store().repair().unwrap();
        assert_eq!(path.exists(), scenario != "untouched", "{scenario}");
    }
}

#[test]
fn unbound_and_unchanged_repos_do_not_make_empty_confirmable_plans() {
    let (tmp, _, m) = setup();
    let src = tmp.path().join("src");
    init_git_repo(&src.join("bound"));
    let ws = m
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: src },
            ..Default::default()
        })
        .unwrap();
    let plain = preview(&m, &freeze(&m, &ws), None);
    assert!(!plain.confirmable && plain.plan_id.is_none());
    init_git_repo(&ws.paths.work.join("repos/later"));
    fs::write(ws.paths.work.join("bound/new.txt"), "also changed").unwrap();
    let plan = preview(&m, &freeze(&m, &ws), None);
    assert!(!plan.confirmable && plan.plan_id.is_none());
    assert!(plan.conflicts.iter().any(|c| c.contains("repos/later")));
}

#[test]
fn patch_can_never_dispatch_to_mutating_multi_repo_apply() {
    let (tmp, _, m) = setup();
    let root = tmp.path().join("project");
    init_git_repo(&root.join("a"));
    init_git_repo(&root.join("b"));
    let ws = m
        .spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: root.clone(),
            },
            ..Default::default()
        })
        .unwrap();
    git(
        &ws.paths.work.join("a"),
        &["commit", "-q", "--allow-empty", "-m", "ready"],
    );
    let result = m.apply(ApplyRequest {
        ws_id: ws.workspace.ws_id.clone(),
        branch: Some("review".into()),
        patch_out: Some(tmp.path().join("file.patch")),
        ..Default::default()
    });
    assert!(git(&root.join("a"), &["branch", "--list", "review"]).is_empty());
    assert_eq!(result.unwrap_err().error_code(), "PATCH_UNSUPPORTED");
}

#[test]
fn replacing_target_after_preview_invalidates_plan() {
    let (tmp, _, m) = setup();
    let d = with_artifact(&m);
    let out = tmp.path().join("target");
    fs::create_dir(&out).unwrap();
    let plan = preview(&m, &d, Some(out.clone()));
    fs::rename(&out, tmp.path().join("previous")).unwrap();
    fs::create_dir(&out).unwrap();
    let err = m
        .apply_delivery_confirm(&d.delivery.delivery_id, &plan.plan_id.unwrap())
        .unwrap_err();
    assert_eq!(err.error_code(), "TARGET_STATE_CHANGED");
    assert!(!out.join("note").exists());
}

#[test]
fn relative_target_is_frozen_absolute_and_anchored() {
    let (_tmp, _, m) = setup();
    let d = with_artifact(&m);
    let rel = format!("missing-{}", d.delivery.delivery_id);
    let plan = preview(&m, &d, Some(rel.clone().into()));
    assert_eq!(
        plan.target_dir.unwrap(),
        std::env::current_dir()
            .unwrap()
            .canonicalize()
            .unwrap()
            .join(rel)
    );
}

#[test]
fn legacy_snapshot_without_provenance_stays_read_only_after_repo_removal() {
    let (tmp, _, m) = setup();
    let ws = m.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let repo = ws.paths.work.join("repos/local");
    init_git_repo(&repo);
    let sid = m.checkpoint(id, None).unwrap().snapshot.snap_id;
    m.store()
        .db()
        .connection()
        .execute("DELETE FROM snapshot_git WHERE snap_id=?1", [&sid])
        .unwrap();
    fs::rename(&repo, tmp.path().join("away")).unwrap();
    let report = m.migrate_legacy_snapshots(id).unwrap();
    assert!(report.remaining_legacy_snapshots.contains(&sid));
    assert!(!m.store().db().has_snapshot_git(&sid).unwrap());
    assert_eq!(
        m.rollback(id, &sid).unwrap_err().error_code(),
        "LEGACY_FILE_SNAPSHOT"
    );
}

#[test]
fn save_between_snapshot_and_candidate_cannot_enter_the_delivery() {
    let (tmp, _, m) = setup();
    let dir = tmp.path().join("origin");
    for r in ["a", "b", "c"] {
        init_git_repo(&dir.join(r));
    }
    let ws = m
        .spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: dir.clone(),
            },
            ..Default::default()
        })
        .unwrap();
    let w = &ws.paths.work;
    let id = &ws.workspace.ws_id;
    fs::write(w.join("a/tracked.txt"), "committed").unwrap();
    git(&w.join("a"), &["commit", "-am", "agent commit"]);
    fs::write(w.join("b/tracked.txt"), "reviewed").unwrap();
    let checkpoint = m.checkpoint(id, None).unwrap().snapshot;
    fs::write(w.join("b/tracked.txt"), "too late").unwrap();
    fs::write(w.join("c/new"), "too late").unwrap();
    let d = m
        .freeze_checkpoint(
            DeliveryCreateRequest {
                ws_id: id.clone(),
                title: "review".into(),
                branch: None,
                summary: None,
                evidence: vec![],
                commit_message: None,
            },
            &ws.workspace,
            checkpoint,
            "review".into(),
            vec![],
        )
        .unwrap();
    let plan = preview(&m, &d, None);
    assert_eq!(plan.files, ["a/tracked.txt", "b/tracked.txt"]);
    let did = &d.delivery.delivery_id;
    let code = m.code_view_file_for_delivery(did, "b/tracked.txt").unwrap();
    assert_eq!(code.content.as_deref(), Some("reviewed"));
    m.apply_delivery_confirm(did, &plan.plan_id.unwrap())
        .unwrap();
    assert_eq!(
        git(&dir.join("b"), &["show", "review:tracked.txt"]),
        "reviewed"
    );
    assert!(git(&dir.join("c"), &["branch", "--list", "review"]).is_empty());
    assert_eq!(fs::read(w.join("b/tracked.txt")).unwrap(), b"too late");
}

#[test]
fn git_candidates_are_the_exact_frozen_code_view_including_utf8() {
    let (tmp, _, m) = setup();
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    fs::write(repo.join(".gitignore"), b"local.cache\n").unwrap();
    fs::create_dir(repo.join("build")).unwrap();
    fs::write(repo.join("build/owned.rs"), b"first\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "tracked"]);
    let ws = m
        .spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: repo.clone(),
            },
            ..Default::default()
        })
        .unwrap();
    let work = &ws.paths.work;
    fs::write(work.join("build/owned.rs"), b"second\n").unwrap();
    fs::write(work.join("local.cache"), b"private draft\n").unwrap();
    fs::write(work.join("交付.md"), b"final\n").unwrap();
    fs::write(work.join(" with space "), b"exact\n").unwrap();
    fs::remove_file(work.join("README.md")).unwrap();
    let d = freeze(&m, &ws);
    let did = &d.delivery.delivery_id;
    let plan = preview(&m, &d, None);
    assert!(
        plan.files.contains(&"交付.md".to_string()),
        "{:?}",
        plan.files
    );
    assert!(plan.files.contains(&" with space ".to_string()));
    fs::rename(&repo, tmp.path().join("offline")).unwrap();
    m.dehydrate(&ws.workspace.ws_id).unwrap();
    let tree = m.code_view_tree_for_delivery(did, true).unwrap();
    let all = m.code_view_tree_for_delivery(did, false).unwrap();
    assert_eq!(tree.unfiltered_files, all.total_files);
    assert!(tree.unfiltered_files > tree.total_files);
    let names: Vec<_> = tree.entries.iter().map(|e| e.path.clone()).collect();
    assert_eq!(names, plan.files);
    assert!(m.code_view_file_for_delivery(did, "local.cache").is_err());
    let f = m
        .code_view_file_for_delivery(did, "build/owned.rs")
        .unwrap();
    assert_eq!(f.content.as_deref(), Some("second\n"));
    assert_eq!((f.added_lines, f.removed_lines), (1, 1));
    let view = m.materialize_code_view_for_delivery(did).unwrap();
    assert_eq!(
        fs::read(view.path.join("build/owned.rs")).unwrap(),
        b"second\n"
    );
    assert!(!view.path.join("local.cache").exists());
}

#[test]
fn published_and_git_versions_are_distinct_and_frozen() {
    let (tmp, _, mgr) = setup();
    for existing in [false, true] {
        let repo = tmp.path().join(format!("original-{existing}"));
        init_git_repo(&repo);
        if existing {
            fs::create_dir(repo.join("artifacts")).unwrap();
            fs::write(repo.join("artifacts/report.md"), "original").unwrap();
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-m", "project artifact"]);
        }
        let ws = mgr
            .spawn(SpawnRequest {
                source: SpawnSource::Git {
                    repo_path: repo.clone(),
                    rev: None,
                },
                ..Default::default()
            })
            .unwrap();
        let id = &ws.workspace.ws_id;
        fs::create_dir_all(&ws.paths.artifacts_dir).unwrap();
        fs::write(ws.paths.work.join("code.txt"), "code").unwrap();
        let report = ws.paths.artifacts_dir.join("report.md");
        fs::write(&report, "published").unwrap();
        mgr.publish(PublishRequest {
            ws_id: id.clone(),
            rel_path: "report.md".into(),
            title: Some("report".into()),
            kind: None,
            summary: None,
        })
        .unwrap();
        fs::write(&report, "draft").unwrap();
        let live = mgr.artifact_review(id).unwrap();
        let detail = freeze(&mgr, &ws);
        assert_eq!(live, detail.artifact_review);
        assert_eq!(live[0].in_git, existing);
        assert_eq!(live[0].version_num, Some(1));
        assert_ne!(live[0].draft_hash, live[0].export_hash);
        assert_eq!(fs::read_to_string(&report).unwrap(), "draft");
        fs::write(&report, "later").unwrap();
        let did = &detail.delivery.delivery_id;
        let pr = preview(&mgr, &detail, None);
        assert_eq!(pr.artifact_review, live);
        mgr.apply_delivery_confirm(did, &pr.plan_id.unwrap())
            .unwrap();
        let names = git(&repo, &["ls-tree", "-r", "--name-only", "review"]);
        assert_eq!(names.contains("artifacts/report.md"), existing);
        if existing {
            assert_eq!(git(&repo, &["show", "review:artifacts/report.md"]), "draft");
        }
        let target = tmp.path().join(format!("export-{existing}"));
        let dir = preview(&mgr, &detail, Some(target.clone()));
        assert_eq!(dir.artifact_review, live);
        mgr.apply_delivery_confirm(did, &dir.plan_id.unwrap())
            .unwrap();
        assert_eq!(
            fs::read_to_string(target.join("report.md")).unwrap(),
            "published"
        );
        if !existing {
            fs::write(&report, "draft").unwrap();
            git(&ws.paths.work, &["add", "artifacts/report.md"]);
            let staged = freeze(&mgr, &ws);
            assert!(staged.artifact_review[0].in_git);
            assert_eq!(staged.artifacts[0].blob_hash, detail.artifacts[0].blob_hash);
        }
    }
}

#[test]
fn delivery_status_uses_applied_repos_and_frozen_candidate_not_branch_tip() {
    let (tmp, _, m) = setup();
    let root = tmp.path().join("suite");
    let a = root.join("first");
    let b = root.join("second");
    let base = init_git_repo(&a);
    init_git_repo(&b);
    init_git_repo(&root.join("unchanged"));
    let ws = m
        .spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: root.clone(),
            },
            ..Default::default()
        })
        .unwrap();
    for rel in ["first", "second"] {
        fs::write(ws.paths.work.join(rel).join("patch"), b"new").unwrap();
    }
    let d = freeze(&m, &ws);
    let did = &d.delivery.delivery_id;
    let plan = preview(&m, &d, None).plan_id.unwrap();
    m.apply_delivery_confirm(did, &plan).unwrap();
    let detail = m.delivery_show(did).unwrap();
    let check = || detail.git_destinations(&detail.plans[0]);
    assert_eq!(check().len(), 2);
    assert!(check().iter().all(|r| r.main_status == "not_merged"));
    // Moving the branch back to main does not merge the frozen changes.
    git(&a, &["branch", "--force", "review", &base]);
    let first = check().into_iter().find(|r| r.rel_path == "first").unwrap();
    assert_eq!(first.main_status, "not_merged");
    assert_eq!(first.branch_status, "moved");
    git(
        &a,
        &[
            "merge",
            "--no-ff",
            "-m",
            "reviewed",
            &first.candidate_commit,
        ],
    );
    git(&b, &["branch", "-m", "main", "trunk"]);
    let results = check();
    assert_eq!(
        results
            .iter()
            .find(|r| r.rel_path == "first")
            .unwrap()
            .main_status,
        "merged"
    );
    assert_eq!(
        results
            .iter()
            .find(|r| r.rel_path == "second")
            .unwrap()
            .main_status,
        "no_main"
    );
    fs::rename(&b, root.join("old-repo")).unwrap();
    init_git_repo(&b);
    assert_eq!(
        check()
            .into_iter()
            .find(|r| r.rel_path == "second")
            .unwrap()
            .main_status,
        "unknown"
    );
}

#[test]
fn original_commit_and_current_tree_are_independent_local_evidence() {
    for strategy in [
        "merge",
        "squash",
        "rebase",
        "cherry-pick",
        "partial",
        "other",
        "no-main",
        "later",
    ] {
        let (tmp, _, m) = setup();
        let origin = tmp.path().join("original");
        init_git_repo(&origin);
        let w = m
            .spawn(SpawnRequest {
                source: SpawnSource::Git {
                    repo_path: origin.clone(),
                    rev: None,
                },
                ..Default::default()
            })
            .unwrap();
        let work = &w.paths.work;
        fs::write(work.join("change"), "a").unwrap();
        fs::write(work.join("another"), "b").unwrap();
        git(work, &["add", "-A"]);
        git(work, &["commit", "-m", "candidate"]);
        let d = freeze(&m, &w);
        let plan = preview(&m, &d, None).plan_id.unwrap();
        let did = &d.delivery.delivery_id;
        let before = m.delivery_show(did).unwrap();
        let pending = &before.git_destinations(&before.plans[0])[0];
        assert!(pending.checked_at.is_none());
        assert_eq!(pending.tree_status, "unknown");
        m.apply_delivery_confirm(did, &plan).unwrap();
        let after = m.delivery_show(did).unwrap();
        let check = || after.git_destinations(&after.plans[0]).remove(0);
        assert_eq!(check().tree_status, "different");
        let (ancestry, tree) = match strategy {
            "merge" | "later" => {
                git(&origin, &["merge", "--no-ff", "review", "-m", "merge"]);
                git(&origin, &["branch", "-d", "review"]);
                if strategy == "later" {
                    fs::write(origin.join("another"), "later").unwrap();
                    git(&origin, &["commit", "-am", "another edit"]);
                    ("merged", "different")
                } else {
                    ("merged", "identical")
                }
            }
            "squash" => {
                git(&origin, &["merge", "--squash", "review"]);
                git(&origin, &["commit", "-m", "squashed"]);
                git(&origin, &["branch", "-D", "review"]);
                ("not_merged", "identical")
            }
            "rebase" => {
                git(&origin, &["commit", "--allow-empty", "-m", "metadata"]);
                git(&origin, &["switch", "review"]);
                git(&origin, &["rebase", "main"]);
                git(&origin, &["switch", "main"]);
                git(&origin, &["merge", "--ff-only", "review"]);
                ("not_merged", "identical")
            }
            "cherry-pick" => {
                git(&origin, &["commit", "--allow-empty", "-m", "metadata"]);
                git(&origin, &["cherry-pick", "review"]);
                ("not_merged", "identical")
            }
            "partial" => {
                git(&origin, &["checkout", "review", "--", "change"]);
                git(&origin, &["commit", "-m", "partial"]);
                ("not_merged", "different")
            }
            "other" => {
                git(&origin, &["checkout", "-b", "integration"]);
                git(&origin, &["merge", "--ff-only", "review"]);
                ("not_merged", "different")
            }
            _ => {
                git(&origin, &["branch", "-m", "main", "trunk"]);
                ("no_main", "unknown")
            }
        };
        let facts = check();
        assert_eq!(
            (facts.main_status, facts.tree_status),
            (ancestry, tree),
            "{strategy}: {facts:?}"
        );
        assert!(facts.checked_at.is_some());
        if strategy == "squash" {
            assert_eq!(facts.branch_status, "missing");
            assert!(
                m.workspace_delete_preflight(&w.workspace.ws_id)
                    .unwrap()
                    .requires_force,
                "an equal tree without the original commit cannot protect history"
            );
        }
        if strategy == "rebase" {
            assert_eq!(facts.branch_status, "moved");
        }
        if tree == "identical" {
            assert_eq!(facts.candidate_tree, facts.main_tree);
        }
    }
}
