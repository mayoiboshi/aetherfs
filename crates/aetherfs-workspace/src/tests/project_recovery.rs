use super::*;
use aetherfs_cas::{BatchStatus, CasError};
use std::panic::{AssertUnwindSafe, catch_unwind};

fn project(mgr: &WorkspaceManager) -> (String, Vec<SpawnResult>) {
    let p = mgr
        .project_create(CreateProjectRequest {
            name: "Three".into(),
            root_path: None,
            description: None,
            create_default_workspace: false,
        })
        .unwrap()
        .project
        .project_id;
    let mut children = Vec::new();
    for index in 0..3 {
        let w = mgr
            .spawn(SpawnRequest {
                name: Some(format!("task-{index}")),
                project_id: Some(p.clone()),
                ..Default::default()
            })
            .unwrap();
        mgr.checkpoint(&w.workspace.ws_id, None).unwrap();
        children.push(w);
    }
    children.sort_by(|a, b| a.workspace.ws_id.cmp(&b.workspace.ws_id));
    (p, children)
}

fn intact(mgr: &WorkspaceManager, p: &str, children: &[SpawnResult]) {
    assert_eq!(mgr.project_show(p).unwrap().workspaces.len(), 3);
    for w in children {
        assert!(w.paths.work.join("STATUS.md").is_file());
        assert_eq!(
            mgr.store
                .db()
                .list_snapshots_for_workspace(&w.workspace.ws_id)
                .unwrap()
                .len(),
            1
        );
    }
}

#[test]
fn every_batch_boundary_is_idempotently_recoverable_after_restart() {
    for (stage, index, committed) in [
        ("before-move", 1, false),
        ("moved", 1, false),
        ("before-commit", 3, false),
        ("committed", 3, true),
        ("cleanup", 1, true),
    ] {
        let (_tmp, home, mgr) = setup();
        let (p, children) = project(&mgr);
        let pre = mgr.project_delete_preflight(&p).unwrap();
        assert!(pre.can_delete_directly, "{pre:?}");
        let crash = catch_unwind(AssertUnwindSafe(|| {
            mgr.execute_project_deletion(&p, true, false, Some(&pre.confirmation), |now, i| {
                assert_ne!((now, i), (stage, index), "simulate process exit");
                Ok(())
            })
        }));
        assert!(crash.is_err(), "{stage}: {crash:?}");
        drop(mgr);
        let mgr = WorkspaceManager::open(home).unwrap();
        let receipt = mgr
            .store
            .db()
            .project_deletions(None, true)
            .unwrap()
            .remove(0);
        assert_eq!(receipt.committed, committed);
        let id = &receipt.batch_id;
        assert_eq!(receipt.items.len(), 3);
        let new = children[0].paths.root.join("later");
        if committed {
            assert!(mgr.project_show(&p).is_err());
            fs::create_dir_all(&children[0].paths.root).unwrap();
            fs::write(&new, b"future").unwrap();
        } else {
            assert_eq!(
                mgr.project_delete(&p, true, true).unwrap_err().error_code(),
                "PROJECT_DELETE_PENDING"
            );
        }
        let gc = mgr.store.gc(true, false).unwrap();
        assert!(
            !gc.orphaned_quarantine
                .iter()
                .any(|p| p.to_string_lossy().contains(id))
        );
        let report = mgr.store.repair().unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        if committed {
            assert_eq!(fs::read(&new).unwrap(), b"future");
            assert!(mgr.store.db().get_project(&p).unwrap().is_none());
            for w in &children {
                assert!(mgr.get_workspace(&w.workspace.ws_id).is_err());
            }
        } else {
            intact(&mgr, &p, &children);
        }
        let after = mgr
            .store
            .db()
            .project_deletions(Some(id), false)
            .unwrap()
            .remove(0);
        assert_eq!(
            after.status,
            if committed {
                BatchStatus::Completed
            } else {
                BatchStatus::Restored
            }
        );
        let twice = mgr.store.repair().unwrap();
        assert_eq!(twice.restored + twice.completed, 0);
        assert!(twice.errors.is_empty());
        assert_eq!(
            mgr.store.db().project_deletions(Some(id), false).unwrap()[0],
            after
        );
    }
}

#[test]
fn failed_stage_or_second_child_sql_keeps_all_metadata_and_files() {
    for step in ["before-move", "moved", "before-commit", "sqlite"] {
        let (_tmp, _, mgr) = setup();
        let (p, children) = project(&mgr);
        if step == "sqlite" {
            mgr.store
                .db()
                .connection()
                .execute_batch(&format!(
                    "CREATE TEMP TRIGGER injected BEFORE DELETE ON workspaces WHEN OLD.ws_id='{}'
                 BEGIN SELECT RAISE(ABORT,'test failure'); END;",
                    children[1].workspace.ws_id
                ))
                .unwrap();
        }
        let err = mgr
            .execute_project_deletion(&p, true, false, None, |now, i| {
                if now == step && (i == 1 || now == "before-commit") {
                    return Err(CasError::Journal("test".into()));
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(err.error_code(), "PROJECT_DELETE_RESTORED", "{err:?}");
        intact(&mgr, &p, &children);
        assert_eq!(
            mgr.store.db().project_deletions(None, false).unwrap()[0].status,
            BatchStatus::Restored
        );
        assert!(
            mgr.store
                .db()
                .project_deletions(None, true)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn committed_failure_resumes_only_the_remembered_identity() {
    let (_tmp, home, mgr) = setup();
    let (p, children) = project(&mgr);
    let result = mgr
        .execute_project_deletion(&p, true, false, None, |stage, i| {
            if stage == "cleanup" && i == 1 {
                return Err(CasError::InvalidInput("busy".into()));
            }
            Ok(())
        })
        .unwrap();
    let receipt = result.batch.unwrap();
    assert_eq!(receipt.status, BatchStatus::CommittedPendingCleanup);
    assert!(receipt.committed);
    assert!(!children.iter().any(|w| w.paths.root.exists()));
    assert_eq!(receipt.items[1].progress, "pending_cleanup");
    let path = home
        .quarantine_dir()
        .join(format!("{}-1-0", receipt.batch_id));
    let original = home.root().join("preserved");
    fs::rename(&path, &original).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("later"), "unrelated").unwrap();
    assert!(!mgr.store.repair().unwrap().errors.is_empty());
    assert_eq!(
        mgr.store.db().project_deletions(None, true).unwrap()[0].status,
        BatchStatus::NeedsReview
    );
    assert_eq!(fs::read(path.join("later")).unwrap(), b"unrelated");
    fs::rename(&path, home.root().join("later")).unwrap();
    fs::rename(&original, &path).unwrap();
    assert_eq!(mgr.store.repair().unwrap().completed, 1);
    assert!(!path.exists());
    assert_eq!(mgr.store.repair().unwrap().completed, 0);
}

#[test]
fn precommit_recovery_preserves_a_replacement_and_the_original() {
    let (_tmp, home, mgr) = setup();
    let (p, children) = project(&mgr);
    let root = &children[0].paths.root;
    let err = mgr
        .execute_project_deletion(&p, true, false, None, |stage, i| {
            if stage == "moved" && i == 1 {
                fs::create_dir(root).unwrap();
                fs::write(root.join("other"), "other").unwrap();
                return Err(CasError::Journal("test".into()));
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(err.error_code(), "PROJECT_DELETE_NEEDS_REVIEW");
    assert_eq!(fs::read(root.join("other")).unwrap(), b"other");
    assert!(children[1].paths.work.join("STATUS.md").exists());
    assert!(children[2].paths.work.join("STATUS.md").exists());
    fs::rename(root, home.root().join("replacement")).unwrap();
    assert_eq!(mgr.store.repair().unwrap().restored, 1);
    intact(&mgr, &p, &children);
}

#[test]
fn review_batch_detects_late_writes_in_staged_or_live_children() {
    use std::io::Write;
    for moment in ["before-move", "before-commit"] {
        let (_tmp, _, mgr) = setup();
        let (project, children) = project(&mgr);
        let path = children[0].paths.work.join("STATUS.md");
        let writer = fs::OpenOptions::new().append(true).open(&path).unwrap();
        let preview = mgr.project_delete_preflight(&project).unwrap();
        let result = mgr.execute_project_deletion(
            &project,
            true,
            false,
            Some(&preview.confirmation),
            |point, i| {
                if point == moment && (i == 0 || i == 3) {
                    (&writer).write_all(b"late edit").unwrap();
                    writer.sync_all().unwrap();
                }
                Ok(())
            },
        );
        assert!(result.is_err(), "{moment}");
        intact(&mgr, &project, &children);
        assert!(fs::read(path).unwrap().ends_with(b"late edit"));
    }
}

#[test]
fn review_restore_all_even_if_progress_cannot_be_saved() {
    let (_tmp, _, mgr) = setup();
    let (p, children) = project(&mgr);
    let err=mgr.execute_project_deletion(&p,true,false,None,|phase,i|{
        if phase=="moved" && i==1 {
            mgr.store.db().connection().execute_batch(
                "CREATE TEMP TRIGGER blocked BEFORE UPDATE ON project_deletions BEGIN SELECT RAISE(ABORT,'test'); END;"
            ).unwrap();
            return Err(CasError::Journal("simulated".into()));
        }
        Ok(())
    }).unwrap_err();
    intact(&mgr, &p, &children);
    assert!(err.to_string().contains("del-project-"));
    assert_eq!(
        mgr.project_delete_preflight(&p).unwrap_err().error_code(),
        "PROJECT_DELETE_PENDING"
    );
    assert_eq!(
        mgr.grouping_preflight(&p).unwrap_err().error_code(),
        "PROJECT_DELETE_PENDING"
    );
    assert_eq!(
        mgr.workspace_delete_preflight(&children[0].workspace.ws_id)
            .unwrap_err()
            .error_code(),
        "PROJECT_DELETE_PENDING"
    );
    mgr.store
        .db()
        .connection()
        .execute_batch("DROP TRIGGER blocked")
        .unwrap();
    assert_eq!(mgr.store.repair().unwrap().restored, 1);
    assert_eq!(mgr.store.repair().unwrap().restored, 0);
}

#[test]
fn review_project_template_change_invalidates_cascade_even_during_staging() {
    let (tmp, _, mgr) = setup();
    let (p, children) = project(&mgr);
    let origin = tmp.path().join("external");
    init_git_repo(&origin);
    let initial = mgr.project_delete_preflight(&p).unwrap();
    mgr.project_add_repo(AddProjectRepoRequest {
        project_id: p.clone(),
        rel_path: "repos/add".into(),
        origin_path: origin,
        default_ref: None,
        origin_url: None,
    })
    .unwrap();
    assert_eq!(
        mgr.project_delete_checked(&p, true, true, Some(&initial.confirmation))
            .unwrap_err()
            .error_code(),
        "DELETE_PREFLIGHT_STALE"
    );
    let new = mgr.project_delete_preflight(&p).unwrap();
    assert_eq!(new.repositories.len(), 1);
    let result =
        mgr.execute_project_deletion(&p, true, true, Some(&new.confirmation), |phase, _| {
            if phase == "before-commit" {
                let mut r = new.repositories[0].clone();
                r.rel_path = "other".into();
                mgr.store.db().insert_project_repo(&r)?;
            }
            Ok(())
        });
    assert_eq!(result.unwrap_err().error_code(), "PROJECT_DELETE_RESTORED");
    assert_eq!(mgr.project_show(&p).unwrap().repos.len(), 2);
    intact(&mgr, &p, &children);
}

#[test]
fn second_review_earlier_schema_six_receipts_do_not_break_repair() {
    for phase in ["moved", "committed", "done"] {
        let (_tmp, home, mgr) = setup();
        let (p, children) = project(&mgr);
        let _ = catch_unwind(AssertUnwindSafe(|| {
            mgr.execute_project_deletion(&p, true, false, None, |now, i| {
                if now == phase && (i == 1 || i == 3) {
                    panic!("simulate restart");
                }
                Ok(())
            })
        }));
        let conn = mgr.store.db().connection();
        let record: String = conn
            .query_row("SELECT record FROM project_deletions", [], |row| row.get(0))
            .unwrap();
        let mut record: serde_json::Value = serde_json::from_str(&record).unwrap();
        record.as_object_mut().unwrap().remove("repositories");
        for m in record["members"].as_array_mut().unwrap() {
            let m = m.as_object_mut().unwrap();
            m.remove("seal");
            m.remove("cleanup_started");
        }
        conn.execute(
            "UPDATE project_deletions SET record=?1",
            [record.to_string()],
        )
        .unwrap();
        drop(mgr);
        let mgr = WorkspaceManager::open(home.clone()).unwrap();
        let before = mgr.store.db().project_deletions(None, false).unwrap();
        let report = mgr.store.repair().unwrap();
        let receipt = mgr
            .store
            .db()
            .project_deletions(None, false)
            .unwrap()
            .remove(0);
        if phase == "moved" {
            assert_eq!(receipt.status, BatchStatus::Restored);
            intact(&mgr, &p, &children);
        } else if phase == "committed" {
            assert_eq!(receipt.status, BatchStatus::NeedsReview);
            assert!(!report.errors.is_empty());
            let issue = receipt.items[0].issue.as_ref().unwrap();
            assert_eq!(issue.reason, "legacy_unverified");
            assert_eq!(issue.stage, "cleanup");
            assert!(
                home.root()
                    .join(issue.quarantine.as_ref().unwrap())
                    .join("work/STATUS.md")
                    .is_file()
            );
        } else {
            assert_eq!(receipt, before[0]);
            assert_eq!(receipt.status, BatchStatus::Completed);
        }
    }
}
