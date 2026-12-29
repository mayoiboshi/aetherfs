use super::*;

fn save(m: &WorkspaceManager, w: &SpawnResult, s: &str) -> String {
    fs::write(w.paths.work.join("test"), s).unwrap();
    m.checkpoint(&w.workspace.ws_id, Some(s.into()))
        .unwrap()
        .snapshot
        .snap_id
}
fn policy() -> HistoryPolicy {
    HistoryPolicy {
        keep_last: Some(1),
        ..Default::default()
    }
}

#[test]
fn thinning_skips_head_forks_and_deliveries_and_detects_stale_preview() {
    let (_t, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let first = save(&m, &w, "fork here");
    let child = m.fork(&first, None, Default::default()).unwrap();
    let ordinary = save(&m, &w, "old and unique");
    let _parent = save(&m, &w, "before delivery");
    fs::write(w.paths.work.join("test"), "freeze me").unwrap();
    let d = m
        .delivery_create(DeliveryCreateRequest {
            ws_id: id.clone(),
            title: "v1".into(),
            summary: None,
            evidence: vec![],
            commit_message: None,
            branch: None,
        })
        .unwrap();
    let head = save(&m, &w, "new");
    let history = m.history_retention(id, Default::default(), None).unwrap();
    assert_eq!(history.selected, 0);
    assert!(history.confirmation.is_none());
    let plan = m.history_retention(id, policy(), None).unwrap();
    let item = |k: &str| {
        plan.snapshots
            .iter()
            .find(|r| r.snapshot.snap_id == k)
            .unwrap()
    };
    assert!(item(&ordinary).selected);
    assert!(
        !item(&head).selected && !item(&first).selected && !item(&d.delivery.snapshot_id).selected
    );
    let changed = save(&m, &w, "another");
    assert_eq!(
        m.history_retention(id, policy(), plan.confirmation.as_deref())
            .unwrap_err()
            .error_code(),
        "HISTORY_PREVIEW_CHANGED"
    );
    let approved = m.history_retention(id, policy(), None).unwrap();
    let got = m
        .history_retention(id, policy(), approved.confirmation.as_deref())
        .unwrap();
    assert!(got.applied && got.selected > 0);
    assert_eq!(got.orphan_blobs, got.collected_blobs);
    let db = m.store().db();
    assert!(db.get_snapshot(&ordinary).unwrap().is_none());
    for k in [&first, &d.delivery.snapshot_id, &changed] {
        assert!(db.get_snapshot(k).unwrap().is_some());
    }
    assert_eq!(
        fs::read_to_string(child.paths.work.join("test")).unwrap(),
        "fork here"
    );
    let kept = m
        .fork(&d.delivery.snapshot_id, None, Default::default())
        .unwrap();
    assert_eq!(
        fs::read_to_string(kept.paths.work.join("test")).unwrap(),
        "freeze me"
    );
    for s in db.list_snapshots_for_workspace(id).unwrap() {
        if let Some(parent) = s.parent_snap_id {
            assert!(db.get_snapshot(&parent).unwrap().is_some())
        }
    }
}

#[test]
fn alias_survives_retiring_owner_and_gc_does_not_sweep_unrelated_blobs() {
    let (_t, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let orphan = m.store().put_bytes(b"unrelated").unwrap();
    let owner = save(&m, &w, "same");
    let copy = m.checkpoint(id, None).unwrap();
    assert!(copy.shared_manifest);
    let plan = m.history_retention(id, policy(), None).unwrap();
    assert!(
        plan.snapshots
            .iter()
            .any(|r| r.snapshot.snap_id == owner && r.selected)
    );
    let applied = m
        .history_retention(id, policy(), plan.confirmation.as_deref())
        .unwrap();
    assert!(applied.applied);
    assert!(m.store().blob_path(&orphan.hash).exists());
    let restored = m
        .fork(&copy.snapshot.snap_id, None, Default::default())
        .unwrap();
    assert_eq!(
        fs::read_to_string(restored.paths.work.join("test")).unwrap(),
        "same"
    );
}
#[test]
fn history_budget_pins_age_and_referenced_content() {
    let (_t, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let w2 = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let pin = save(&m, &w, "keep");
    let h = save(&m, &w, "common");
    save(&m, &w2, "common");
    fs::write(w.paths.work.join("artifacts/note"), "publish this").unwrap();
    m.publish(PublishRequest {
        ws_id: id.clone(),
        rel_path: "note".into(),
        title: None,
        kind: None,
        summary: None,
    })
    .unwrap();
    save(&m, &w, "b");
    fs::remove_file(w.paths.work.join("artifacts/note")).unwrap();
    save(&m, &w, "newest");
    let plan = m
        .history_retention(
            id,
            HistoryPolicy {
                keep_days: Some(1),
                ..policy()
            },
            None,
        )
        .unwrap();
    assert_eq!(plan.selected, 0);
    let high = m
        .history_retention(
            id,
            HistoryPolicy {
                max_bytes: Some(plan.cas_bytes),
                ..policy()
            },
            None,
        )
        .unwrap();
    assert!(high.budget_reached && high.selected == 0);
    let low = HistoryPolicy {
        max_bytes: Some(1),
        keep: [pin.clone()].into(),
        ..policy()
    };
    let p = m.history_retention(id, low.clone(), None).unwrap();
    assert!(!p.budget_reached && p.published_bytes > 0 && p.other_workspace_bytes > 0);
    assert!(
        p.snapshots
            .iter()
            .any(|x| x.snapshot.snap_id == h && x.selected)
    );
    assert!(
        !p.snapshots
            .iter()
            .any(|x| x.snapshot.snap_id == pin && x.selected)
    );
    m.history_retention(id, low, p.confirmation.as_deref())
        .unwrap();
    for data in ["common", "publish this", "keep", "newest"] {
        assert!(
            m.store()
                .blob_path(&aetherfs_cas::hash_bytes(data.as_bytes()))
                .exists()
        );
    }
}
#[test]
fn history_busy_workspace_and_wrong_limit_are_refused() {
    let (_t, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    save(&m, &w, "a");
    save(&m, &w, "b");
    let p = m.history_retention(id, policy(), None).unwrap();
    assert!(
        m.history_retention(
            id,
            HistoryPolicy {
                keep_last: Some(0),
                ..policy()
            },
            None
        )
        .is_err()
    );
    let _other = m.writer_guard(id).unwrap();
    assert_eq!(
        m.history_retention(id, policy(), p.confirmation.as_deref())
            .unwrap_err()
            .error_code(),
        "WORKSPACE_BUSY"
    );
}

#[test]
fn rollback_safety_is_retained_and_can_restore_after_history_cleanup() {
    let (_t, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let initial = save(&m, &w, "initial");
    save(&m, &w, "between");
    let previous = save(&m, &w, "previous");
    fs::write(w.paths.work.join("test"), "not checkpointed").unwrap();
    let safety = m
        .rollback(id, &initial)
        .unwrap()
        .safety_snapshot_id
        .unwrap();
    save(&m, &w, "after");
    let p = m.history_retention(id, policy(), None).unwrap();
    for key in [&safety, &previous, &initial] {
        assert!(
            p.snapshots
                .iter()
                .any(|s| s.snapshot.snap_id == *key && !s.selected)
        )
    }
    assert!(p.selected > 0);
    m.history_retention(id, policy(), p.confirmation.as_deref())
        .unwrap();
    m.rollback(id, &safety).unwrap();
    assert_eq!(
        fs::read(w.paths.work.join("test")).unwrap(),
        b"not checkpointed"
    );
}
#[test]
fn concurrent_gc_lease_does_not_undo_applied_history_or_drop_live_blobs() {
    let (_t, home, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    save(&m, &w, "old");
    save(&m, &w, "current");
    let p = m.history_retention(id, policy(), None).unwrap();
    assert!(p.orphan_blobs > 0);
    let lease = home.maintenance_guard(false).unwrap();
    let r = m
        .history_retention(id, policy(), p.confirmation.as_deref())
        .unwrap();
    assert!(r.applied && r.warnings.iter().any(|r| r == "gc_pending"));
    assert_eq!(r.collected_blobs, 0);
    drop(lease);
    assert!(
        m.history_retention(id, policy(), p.confirmation.as_deref())
            .is_err()
    );
    assert!(
        m.store()
            .gc(false, false)
            .unwrap()
            .unreferenced_blobs
            .contains(&aetherfs_cas::hash_bytes(b"old"))
    );
    assert!(
        m.store()
            .blob_path(&aetherfs_cas::hash_bytes(b"current"))
            .exists()
    );
}
#[test]
fn mid_batch_sql_failure_rolls_back_all_history_and_keeps_content() {
    let (_t, _, m) = setup();
    let w = m.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    save(&m, &w, "one");
    let two = save(&m, &w, "two");
    save(&m, &w, "three");
    let db = m.store().db();
    let old = db.list_snapshots_for_workspace(id).unwrap();
    let p = m.history_retention(id, policy(), None).unwrap();
    let sql = format!(
        "CREATE TEMP TRIGGER break_prune BEFORE DELETE ON snapshots WHEN OLD.snap_id='{two}' BEGIN SELECT RAISE(ABORT,'test');END;"
    );
    db.connection().execute_batch(&sql).unwrap();
    assert!(
        m.history_retention(id, policy(), p.confirmation.as_deref())
            .is_err()
    );
    assert_eq!(old, db.list_snapshots_for_workspace(id).unwrap());
    for content in ["one", "two", "three"] {
        assert!(
            m.store()
                .blob_path(&aetherfs_cas::hash_bytes(content.as_bytes()))
                .is_file()
        );
    }
}
