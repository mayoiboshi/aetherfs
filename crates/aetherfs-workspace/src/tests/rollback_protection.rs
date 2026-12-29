use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn protects_plain_bytes_mode_outputs_and_reuses_saved_head() {
    let (_tmp, home, mgr) = setup();
    let w = mgr.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let p = w.paths.work.join("script");
    let report = w.paths.outputs.join("answer");
    fs::write(&p, b"one").unwrap();
    let initial = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    fs::write(&p, b"two").unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(&report, b"draft").unwrap();
    fs::write(w.paths.work.join("scratch/temp"), b"excluded").unwrap();
    let pre = mgr.rollback_preview(id, &initial).unwrap();
    assert_eq!(pre.files_total, 2);
    assert!(pre.needs_safety_snapshot);
    assert!(pre.excluded.contains(&"work/scratch/".into()));
    assert_eq!(
        mgr.store
            .db()
            .list_snapshots_for_workspace(id)
            .unwrap()
            .len(),
        1
    );
    let action = mgr
        .rollback_checked(id, &initial, Some(&pre.confirmation))
        .unwrap();
    assert!(action.safety_created);
    assert_eq!(action.previous_head_snapshot_id.as_ref(), Some(&initial));
    let safe = action.safety_snapshot_id.unwrap();
    assert_ne!(safe, initial);
    assert_eq!(fs::read(&p).unwrap(), b"one");
    assert!(!report.exists());
    drop(mgr);
    let mgr = WorkspaceManager::open(home).unwrap();
    let receipts = mgr.rollback_history(id).unwrap();
    assert_eq!(receipts[0].safety_snapshot_id.as_ref(), Some(&safe));
    mgr.store.gc(true, false).unwrap();
    let unchanged = mgr.rollback(id, &initial).unwrap();
    assert!(!unchanged.safety_created && unchanged.safety_snapshot_id.is_none());
    let restored = mgr.rollback(id, &safe).unwrap();
    assert_eq!(restored.safety_snapshot_id, Some(initial.clone()));
    assert!(!restored.safety_created);
    assert_eq!(
        mgr.store
            .db()
            .list_snapshots_for_workspace(id)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(fs::read(&p).unwrap(), b"two");
    assert_eq!(fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(fs::read(report).unwrap(), b"draft");
    assert!(!w.paths.work.join("scratch/temp").exists());
}

#[test]
fn protect_git_index_or_refs_even_when_every_working_file_matches() {
    for change in ["index", "branch", "stash"] {
        let (tmp, _, mgr) = setup();
        let origin = tmp.path().join("git");
        init_git_repo(&origin);
        let w = mgr
            .spawn(SpawnRequest {
                source: SpawnSource::Git {
                    repo_path: origin,
                    rev: None,
                },
                ..Default::default()
            })
            .unwrap();
        let id = &w.workspace.ws_id;
        let dir = &w.paths.work;
        let initial = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
        let path = dir.join("tracked.txt");
        let original = fs::read(&path).unwrap();
        match change {
            "branch" => {
                git(dir, &["branch", "topic"]);
            }
            "index" => {
                fs::write(&path, b"staged").unwrap();
                git(dir, &["add", "tracked.txt"]);
                fs::write(&path, &original).unwrap();
            }
            _ => {
                for name in ["first", "second"] {
                    fs::write(&path, name).unwrap();
                    git(dir, &["stash", "push", "-m", name]);
                }
            }
        }
        let index = git(dir, &["ls-files", "--stage"]);
        let refs = git(dir, &["show-ref"]);
        let stash = git(dir, &["stash", "list", "--format=%H"]);
        let preview = mgr.rollback_preview(id, &initial).unwrap();
        assert_eq!(preview.files_total, 0, "{change}: {preview:?}");
        assert!(preview.needs_safety_snapshot && !preview.git_changes.is_empty());
        if change == "index" {
            assert_eq!(preview.staged, ["tracked.txt"]);
        }
        let action = mgr.rollback(id, &initial).unwrap();
        assert!(action.safety_created);
        mgr.rollback(id, &action.safety_snapshot_id.unwrap())
            .unwrap();
        assert_eq!(fs::read(path).unwrap(), original);
        assert_eq!(git(dir, &["ls-files", "--stage"]), index);
        assert_eq!(git(dir, &["show-ref"]), refs);
        assert_eq!(git(dir, &["stash", "list", "--format=%H"]), stash);
    }
}

#[test]
fn interrupted_protection_and_swap_are_repaired_twice_without_losing_a_side() {
    for stage in [
        "protected",
        "before-swap",
        "quarantined",
        "swapped",
        "before-commit",
        "committed",
    ] {
        let (_tmp, home, mgr) = setup();
        let w = mgr.spawn(Default::default()).unwrap();
        let id = &w.workspace.ws_id;
        let file = w.paths.work.join("note");
        fs::write(&file, b"target").unwrap();
        let target = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
        fs::write(&file, b"head").unwrap();
        let head = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
        fs::write(&file, b"unsaved").unwrap();
        let interrupted = catch_unwind(AssertUnwindSafe(|| {
            mgr.execute_rollback(id, &target, None, |now| {
                assert_ne!(stage, now, "synthetic interruption");
                Ok(())
            })
        }));
        assert!(interrupted.is_err(), "{stage}: {interrupted:?}");
        drop(mgr);
        let mgr = WorkspaceManager::open(home).unwrap();
        let prior = mgr.rollback_history(id).unwrap().remove(0);
        let safe = prior.safety_snapshot_id.unwrap();
        assert!(!prior.phase.is_terminal());
        let report = mgr.store.repair().unwrap();
        assert!(report.errors.is_empty(), "{stage}: {report:?}");
        let after = mgr.get_workspace(id).unwrap();
        if stage == "committed" {
            assert_eq!(after.head_snapshot_id.as_ref(), Some(&target));
            assert_eq!(fs::read(&file).unwrap(), b"target");
        } else {
            assert_eq!(after.head_snapshot_id.as_ref(), Some(&head));
            assert_eq!(fs::read(&file).unwrap(), b"unsaved");
        }
        let twice = mgr.store.repair().unwrap();
        assert_eq!(twice.completed + twice.restored, 0);
        assert!(twice.errors.is_empty());
        let recovered = mgr.fork(&safe, None, Default::default()).unwrap();
        assert_eq!(
            fs::read(recovered.paths.work.join("note")).unwrap(),
            b"unsaved"
        );
    }
}

#[test]
fn preview_contention_failed_writes_and_bad_destination_preserve_the_original() {
    let (_tmp, _, mgr) = setup();
    let w = mgr.spawn(Default::default()).unwrap();
    let id = &w.workspace.ws_id;
    let file = w.paths.work.join("note");
    fs::write(&file, b"target").unwrap();
    let target = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    fs::write(&file, b"before").unwrap();
    let preview = mgr.rollback_preview(id, &target).unwrap();
    fs::write(&file, b"newest").unwrap();
    assert_eq!(
        mgr.rollback_checked(id, &target, Some(&preview.confirmation))
            .unwrap_err()
            .error_code(),
        "ROLLBACK_PREVIEW_STALE"
    );
    for step in [
        "before-protection",
        "quarantined",
        "swapped",
        "before-commit",
    ] {
        let result = mgr.execute_rollback(id, &target, None, |now| {
            if step == now {
                return Err(std::io::Error::from_raw_os_error(28).into());
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&file).unwrap(), b"newest");
        assert_eq!(
            mgr.get_workspace(id).unwrap().head_snapshot_id.as_ref(),
            Some(&target)
        );
    }
    let result = mgr.execute_rollback(id, &target, None, |now| {
        if now == "before-swap" {
            fs::write(&file, b"external")?;
        }
        Ok(())
    });
    assert_eq!(result.unwrap_err().error_code(), "WORKSPACE_CHANGED");
    let blob = mgr.store.blob_path(&aetherfs_cas::hash_bytes(b"target"));
    fs::remove_file(blob).unwrap();
    assert!(mgr.rollback(id, &target).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"external");
}

#[test]
fn restores_multiple_repos_staging_ignore_stashes_and_outputs_after_restart() {
    let (tmp, home, mgr) = setup();
    let src = tmp.path().join("suite");
    for name in ["one", "two"] {
        init_git_repo(&src.join(name));
    }
    let w = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: src },
            ..Default::default()
        })
        .unwrap();
    let id = &w.workspace.ws_id;
    let target = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    let work = &w.paths.work;
    let one = work.join("one");
    let two = work.join("two");
    git(&one, &["switch", "-c", "draft"]);
    git(&one, &["commit", "--allow-empty", "-m", "new commit"]);
    let first = git(&one, &["rev-parse", "HEAD"]);
    for text in ["first", "second"] {
        fs::write(two.join("tracked.txt"), text).unwrap();
        git(&two, &["stash", "push", "-m", text]);
    }
    let stash = git(&two, &["stash", "list", "--format=%H"]);
    fs::write(two.join("tracked.txt"), "staged").unwrap();
    git(&two, &["add", "tracked.txt"]);
    fs::write(two.join("tracked.txt"), "unstaged").unwrap();
    fs::write(two.join(".gitignore"), "local/\n").unwrap();
    fs::create_dir(two.join("local")).unwrap();
    fs::write(two.join("local/note"), "ignored").unwrap();
    fs::write(one.join("tool"), "untracked").unwrap();
    fs::set_permissions(one.join("tool"), fs::Permissions::from_mode(0o751)).unwrap();
    fs::write(w.paths.outputs.join("result"), b"report").unwrap();
    let preview = mgr.rollback_preview(id, &target).unwrap();
    assert!(preview.staged.contains(&"two/tracked.txt".into()));
    assert!(preview.ignored.contains(&"two/local/note".into()));
    assert!(preview.untracked.contains(&"one/tool".into()));
    let safe = mgr
        .rollback_checked(id, &target, Some(&preview.confirmation))
        .unwrap()
        .safety_snapshot_id
        .unwrap();
    drop(mgr);
    let mgr = WorkspaceManager::open(home).unwrap();
    assert!(!two.join("local/note").exists());
    mgr.rollback(id, &safe).unwrap();
    assert_eq!(git(&one, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&one, &["branch", "--show-current"]), "draft");
    assert_eq!(git(&two, &["stash", "list", "--format=%H"]), stash);
    assert_eq!(git(&two, &["show", ":tracked.txt"]), "staged");
    assert_eq!(fs::read(two.join("tracked.txt")).unwrap(), b"unstaged");
    assert_eq!(fs::read(two.join("local/note")).unwrap(), b"ignored");
    assert_eq!(fs::read(one.join("tool")).unwrap(), b"untracked");
    assert_eq!(
        fs::metadata(one.join("tool")).unwrap().permissions().mode() & 0o777,
        0o751
    );
    assert_eq!(fs::read(w.paths.outputs.join("result")).unwrap(), b"report");
    assert_eq!(mgr.store.db().list_workspace_repos(id).unwrap().len(), 2);
}
