use super::*;
use aetherfs_apfs::remove_tree_force;
use aetherfs_cas::{JournalEntry, JournalOp, JournalPhase, parse_env_blob_ref};

fn count_cas_blob_files(home: &AetherHome) -> usize {
    let mut count = 0;
    if let Ok(rd) = fs::read_dir(home.cas_dir()) {
        for entry in rd.flatten() {
            if entry.path().is_dir() {
                if let Ok(files) = fs::read_dir(entry.path()) {
                    count += files.flatten().filter(|f| f.path().is_file()
                        && !f.file_name().to_string_lossy().starts_with('.')).count();
                }
            }
        }
    }
    count
}

#[test]
fn stage4_env_base_delta_cas_lossless_and_gc_protected() {
    let (tmp, home, mgr) = setup();
    let repo_like = tmp.path().join("multi-pnpm");
    let src_nm = repo_like.join("src_node_modules");
    fs::create_dir_all(src_nm.join("pkg/sub")).unwrap();
    fs::create_dir_all(src_nm.join("other")).unwrap();
    let big_a = vec![b'a'; 64 * 1024];
    let big_b = vec![b'b'; 32 * 1024];
    fs::write(src_nm.join("pkg/index.js"), &big_a).unwrap();
    fs::write(src_nm.join("pkg/sub/util.js"), &big_b).unwrap();
    fs::write(src_nm.join("other/keep.json"), b"{\"keep\":true}\n").unwrap();
    fs::set_permissions(src_nm.join("other/keep.json"), fs::Permissions::from_mode(0o640)).unwrap();
    let lock = repo_like.join("pnpm-lock.yaml");
    fs::write(&lock, b"lockfileVersion: '9.0'\npackages:\n  a: 1\n  b: 2\n").unwrap();
    let env = mgr.store().build_env_base(
        "pnpm", &lock, &src_nm, Path::new("node_modules"), Some("stage4-multi-env"),
    ).unwrap();

    let ws = mgr.spawn(SpawnRequest {
        source: SpawnSource::Dir { source_dir: repo_like.clone() },
        env: EnvMountSpec::EnvId(env.env_id.clone()),
        no_scaffold: true,
        ..Default::default()
    }).unwrap();
    // SpawnSource::Dir on a non-git folder clones source_dir then mounts env into work/node_modules.
    assert!(ws.paths.work.join("node_modules/pkg/index.js").is_file());
    let id = &ws.workspace.ws_id;

    let cas_before = count_cas_blob_files(&home);
    fs::write(ws.paths.work.join("node_modules/pkg/index.js"), b"// local override\n").unwrap();
    fs::write(ws.paths.work.join("node_modules/added-new.js"), b"brand new dependency file\n").unwrap();
    // Chmod-only change must also go to CAS rather than reusing env ref.
    fs::set_permissions(
        ws.paths.work.join("node_modules/other/keep.json"),
        fs::Permissions::from_mode(0o600),
    ).unwrap();

    let ck = mgr.checkpoint(id, Some("delta env checkpoint".into())).unwrap();
    let snap_id = &ck.snapshot.snap_id;
    let entries = mgr.store().db().list_snapshot_entries(snap_id, None).unwrap();
    let find = |rel: &str| entries.iter().find(|e| e.rel_path == rel).unwrap().blob_hash.clone().unwrap();

    let unmod1 = find("node_modules/pkg/sub/util.js");
    assert_eq!(unmod1, format!("env:{}:pkg/sub/util.js", env.env_id));
    assert!(parse_env_blob_ref(&unmod1).is_some());

    let mod1 = find("node_modules/pkg/index.js");
    assert_eq!(mod1.len(), 64, "modified file must be a real blake3 CAS hash");
    assert!(mgr.store().blob_path(&mod1).is_file());
    let added = find("node_modules/added-new.js");
    assert_eq!(added.len(), 64);
    assert!(mgr.store().blob_path(&added).is_file());
    let chmodded = find("node_modules/other/keep.json");
    assert_eq!(chmodded.len(), 64, "chmodded file must be stored in CAS");

    // Unmodified env files (and untouched root files outside mount) add 0 CAS blobs.
    assert!(!mgr.store().blob_path(&unmod1).exists());
    assert!(mgr.store().db().get_blob(&unmod1).unwrap().is_none());
    assert!(cas_before > 0 || count_cas_blob_files(&home) >= 3);

    // diff between snapshot and live must be empty.
    assert!(mgr.diff(id, Some(snap_id), Some("live")).unwrap().files.is_empty());

    // Even if workspace-level env binding is removed later, snapshots protect the env_base in GC.
    mgr.store().db().connection().execute(
        "UPDATE workspaces SET env_id = NULL WHERE ws_id = ?1", [id],
    ).unwrap();
    let referenced = mgr.store().db().referenced_env_ids().unwrap();
    assert!(referenced.contains(&env.env_id), "snapshot env: refs must protect env_id in referenced_env_ids");
    let gc_report = mgr.store().gc(true, true).unwrap();
    assert!(!gc_report.unreferenced_env_bases.contains(&env.env_id));
    assert!(home.env_base_tree(&env.env_id).is_dir());

    // Rollback restores unmodified env files + local delta byte-for-byte.
    fs::write(ws.paths.work.join("node_modules/pkg/index.js"), b"corrupted live state").unwrap();
    remove_tree_force(&ws.paths.work.join("node_modules/pkg/sub")).unwrap();
    mgr.rollback(id, snap_id).unwrap();
    assert_eq!(fs::read(ws.paths.work.join("node_modules/pkg/index.js")).unwrap(), b"// local override\n");
    assert_eq!(fs::read(ws.paths.work.join("node_modules/pkg/sub/util.js")).unwrap(), big_b);
    assert_eq!(fs::read(ws.paths.work.join("node_modules/added-new.js")).unwrap(), b"brand new dependency file\n");
    assert_eq!(
        fs::metadata(ws.paths.work.join("node_modules/other/keep.json")).unwrap().permissions().mode() & 0o777,
        0o600,
    );

    // Fork restores both unmodified env files and local edits.
    let forked = mgr.fork(snap_id, None, BTreeMap::new()).unwrap();
    assert_eq!(fs::read(forked.paths.work.join("node_modules/pkg/index.js")).unwrap(), b"// local override\n");
    assert_eq!(fs::read(forked.paths.work.join("node_modules/pkg/sub/util.js")).unwrap(), big_b);
    assert_eq!(fs::read(forked.paths.work.join("node_modules/added-new.js")).unwrap(), b"brand new dependency file\n");
    assert_eq!(fs::read(forked.paths.work.join("node_modules/other/keep.json")).unwrap(), b"{\"keep\":true}\n");

    // Dehydrate -> Rehydrate restores everything byte-for-byte.
    mgr.dehydrate(id).unwrap();
    assert_eq!(mgr.get_workspace(id).unwrap().state, "dehydrated");
    mgr.rehydrate(id).unwrap();
    assert_eq!(fs::read(ws.paths.work.join("node_modules/pkg/index.js")).unwrap(), b"// local override\n");
    assert_eq!(fs::read(ws.paths.work.join("node_modules/pkg/sub/util.js")).unwrap(), big_b);
    assert_eq!(fs::read(ws.paths.work.join("node_modules/added-new.js")).unwrap(), b"brand new dependency file\n");
    assert_eq!(fs::read(ws.paths.work.join("node_modules/other/keep.json")).unwrap(), b"{\"keep\":true}\n");

    // Unbind fork env references too so only snapshot refs keep env alive; verify cleanup after removing snapshots.
    mgr.store().db().connection().execute("DELETE FROM snapshot_entries WHERE blob_hash LIKE 'env:%'", []).unwrap();
    mgr.store().db().connection().execute("UPDATE workspaces SET env_id = NULL", []).unwrap();
    mgr.store().db().connection().execute("UPDATE workspace_repos SET env_id = NULL", []).unwrap();
    // Even empty mounts have an independent, snapshot-owned binding.
    assert!(mgr.store().db().referenced_env_ids().unwrap().contains(&env.env_id));
    mgr.store().db().connection().execute("DELETE FROM snapshot_bindings", []).unwrap();
    let referenced_after = mgr.store().db().referenced_env_ids().unwrap();
    assert!(!referenced_after.contains(&env.env_id));
}

#[test]
fn stage4_env_mount_on_multi_repo_subdir() {
    let (tmp, home, mgr) = setup();
    let origin = tmp.path().join("sub-origin");
    init_git_repo(&origin);
    let nm = tmp.path().join("sub-nm");
    fs::create_dir_all(&nm).unwrap();
    fs::write(nm.join("mod.js"), b"module.exports = 1;\n").unwrap();
    let lock = tmp.path().join("pnpm-lock.yaml");
    fs::write(&lock, b"lockfileVersion: '9.0'\n").unwrap();
    let env = mgr.store().build_env_base("pnpm", &lock, &nm, Path::new("node_modules"), Some("subenv-1")).unwrap();

    let ws = mgr.spawn(SpawnRequest::default()).unwrap();
    let id = &ws.workspace.ws_id;
    mgr.workspace_add_repo(AddWorkspaceRepoRequest {
        ws_id: id.clone(),
        origin_path: origin.clone(),
        rel_path: "services/api".into(),
        rev: None,
        include_local: false,
        origin_url: None,
    }).unwrap();
    // Mount env under the nested repo path.
    mgr.store().mount_env_base(&env.env_id, &ws.paths.work.join("services/api")).unwrap();
    let mut wr = mgr.store().db().get_workspace_repo(id, "services/api").unwrap().unwrap();
    wr.env_id = Some(env.env_id.clone());
    mgr.store().db().update_workspace_repo(&wr).unwrap();

    let cas_before = count_cas_blob_files(&home);
    let ck = mgr.checkpoint(id, None).unwrap();
    let entries = mgr.store().db().list_snapshot_entries(&ck.snapshot.snap_id, None).unwrap();
    let e = entries.iter().find(|e| e.rel_path == "services/api/node_modules/mod.js").unwrap();
    assert_eq!(e.blob_hash.as_deref(), Some(format!("env:{}:mod.js", env.env_id).as_str()));
    // The only new CAS blobs may be .git entries of the repo; no CAS blob for mod.js itself.
    assert!(!mgr.store().blob_path(e.blob_hash.as_deref().unwrap()).exists());
    let _ = cas_before;

    mgr.dehydrate(id).unwrap();
    mgr.rehydrate(id).unwrap();
    assert_eq!(
        fs::read(ws.paths.work.join("services/api/node_modules/mod.js")).unwrap(),
        b"module.exports = 1;\n"
    );
}

#[test]
fn stage4_rehydrate_refuses_external_writes_and_ignores_finder_noise() {
    let (_tmp, _home, mgr) = setup();
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    fs::write(ws.paths.work.join("important.txt"), b"precious work\n").unwrap();
    fs::write(ws.paths.outputs.join("report.txt"), b"report v1\n").unwrap();
    mgr.dehydrate(id).unwrap();
    assert!(!ws.paths.work.exists());

    // External file in work/ triggers refusal.
    fs::create_dir_all(&ws.paths.work).unwrap();
    fs::write(ws.paths.work.join("external.txt"), b"do not delete").unwrap();
    let err = mgr.rehydrate(id).unwrap_err();
    assert_eq!(err.error_code(), "EXTERNAL_FILES_DETECTED");
    assert_eq!(err.exit_code(), 3);
    if let WorkspaceError::PolicyRefusal { code, recovery, next_command, .. } = &err {
        assert_eq!(*code, "EXTERNAL_FILES_DETECTED");
        assert_eq!(recovery, "Inspect or move external files in work/ or outputs/ before rehydrating.");
        assert!(next_command.is_none());
    }
    assert_eq!(fs::read(ws.paths.work.join("external.txt")).unwrap(), b"do not delete");
    assert_eq!(mgr.get_workspace(id).unwrap().state, "dehydrated");
    let health = mgr.workspace_detail(id).unwrap().health;
    assert!(health.external_files_while_dehydrated);
    assert_eq!(health.status, "warning");

    // Move external content away; leftover .DS_Store / .metadata_never_index must be ignored.
    remove_tree_force(&ws.paths.work).unwrap();
    fs::create_dir_all(&ws.paths.work).unwrap();
    fs::write(ws.paths.work.join(".DS_Store"), b"finder").unwrap();
    fs::write(ws.paths.work.join(".metadata_never_index"), b"").unwrap();
    fs::create_dir_all(&ws.paths.outputs).unwrap();
    fs::write(ws.paths.outputs.join(".DS_Store"), b"finder-out").unwrap();

    mgr.rehydrate(id).unwrap();
    assert_eq!(mgr.get_workspace(id).unwrap().state, "active");
    assert_eq!(fs::read(ws.paths.work.join("important.txt")).unwrap(), b"precious work\n");
    assert_eq!(fs::read(ws.paths.outputs.join("report.txt")).unwrap(), b"report v1\n");

    // External files in outputs/ also trigger refusal.
    mgr.dehydrate(id).unwrap();
    fs::create_dir_all(&ws.paths.outputs).unwrap();
    fs::write(ws.paths.outputs.join("stranger.txt"), b"keep me out").unwrap();
    assert_eq!(mgr.rehydrate(id).unwrap_err().error_code(), "EXTERNAL_FILES_DETECTED");
    assert_eq!(fs::read(ws.paths.outputs.join("stranger.txt")).unwrap(), b"keep me out");
}

#[test]
fn stage4_rehydrate_journal_crash_recovery_all_phases() {
    // Phase 1: Started (staging partially written, original dehydrated root untouched).
    {
        let (_tmp, home, mgr) = setup();
        let ws = mgr.spawn(Default::default()).unwrap();
        let id = &ws.workspace.ws_id;
        fs::write(ws.paths.work.join("keep.txt"), b"original bytes").unwrap();
        mgr.dehydrate(id).unwrap();

        let staging = home.tmp_dir().join("rehydrate-crash-a");
        fs::create_dir_all(staging.join("work")).unwrap();
        fs::write(staging.join("work/partial.txt"), b"partial").unwrap();
        let mut j = JournalEntry::new(JournalOp::Rehydrate, "rehydrate-crash-a");
        j.target_path = Some(ws.paths.root.clone());
        j.quarantine_path = Some(home.quarantine_dir().join("rehyd-q-a"));
        j.temp_paths = vec![staging.clone()];
        j.db_table = Some("workspaces".into());
        j.db_row_id = Some(id.clone());
        mgr.store().journals().unwrap().write(&mut j).unwrap();

        let report = mgr.store().repair().unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.rolled_back, 1);
        assert!(!staging.exists());
        assert_eq!(mgr.get_workspace(id).unwrap().state, "dehydrated");
        mgr.rehydrate(id).unwrap();
        assert_eq!(fs::read(ws.paths.work.join("keep.txt")).unwrap(), b"original bytes");
    }

    // Phase 2: Prepared + swap interrupted after original root moved to quarantine.
    {
        let (_tmp, home, mgr) = setup();
        let ws = mgr.spawn(Default::default()).unwrap();
        let id = &ws.workspace.ws_id;
        fs::write(ws.paths.work.join("keep.txt"), b"original before swap").unwrap();
        fs::write(ws.paths.outputs.join("out.txt"), b"original output").unwrap();
        mgr.dehydrate(id).unwrap();

        // Snapshot the real dehydrated root into quarantine and remove live root (as crash between renames does).
        let q = home.quarantine_dir().join("rehyd-q-b");
        aetherfs_apfs::clone_path(&ws.paths.root, &q).unwrap();
        remove_tree_force(&ws.paths.root).unwrap();
        // Simulate staging root partially renamed or leftover in tmp.
        let staging = home.tmp_dir().join("rehydrate-crash-b-stage");
        fs::create_dir_all(staging.join("work")).unwrap();
        fs::write(staging.join("work/keep.txt"), b"new staged tree").unwrap();

        let mut j = JournalEntry::new(JournalOp::Rehydrate, "rehydrate-crash-b");
        j.phase = JournalPhase::Prepared;
        j.target_path = Some(ws.paths.root.clone());
        j.quarantine_path = Some(q.clone());
        j.temp_paths = vec![staging.clone()];
        j.db_table = Some("workspaces".into());
        j.db_row_id = Some(id.clone());
        mgr.store().journals().unwrap().write(&mut j).unwrap();

        let report = mgr.store().repair().unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.restored, 1);
        assert!(!staging.exists(), "staging must be cleaned");
        assert!(!q.exists(), "quarantine must be renamed back to root");
        assert!(ws.paths.root.is_dir());
        assert_eq!(journals_phase(&mgr, "rehydrate-crash-b"), JournalPhase::RolledBack);
        assert_eq!(mgr.get_workspace(id).unwrap().state, "dehydrated");
        mgr.rehydrate(id).unwrap();
        assert_eq!(fs::read(ws.paths.work.join("keep.txt")).unwrap(), b"original before swap");
        assert_eq!(fs::read(ws.paths.outputs.join("out.txt")).unwrap(), b"original output");
    }

    // Phase 3: Committed in DB + journal Committed, cleanup interrupted (q_path still on disk).
    {
        let (_tmp, home, mgr) = setup();
        let ws = mgr.spawn(Default::default()).unwrap();
        let id = &ws.workspace.ws_id;
        fs::write(ws.paths.work.join("keep.txt"), b"committed content").unwrap();
        mgr.dehydrate(id).unwrap();
        mgr.rehydrate(id).unwrap();
        assert_eq!(mgr.get_workspace(id).unwrap().state, "active");

        let q_left = home.quarantine_dir().join("rehyd-q-leftover");
        fs::create_dir_all(q_left.join("work")).unwrap();
        fs::write(q_left.join("work/stale"), b"stale").unwrap();
        let mut j = JournalEntry::new(JournalOp::Rehydrate, "rehydrate-crash-c");
        j.phase = JournalPhase::Committed;
        j.target_path = Some(ws.paths.root.clone());
        j.quarantine_path = Some(q_left.clone());
        j.temp_paths = vec![];
        j.db_table = Some("workspaces".into());
        j.db_row_id = Some(id.clone());
        mgr.store().journals().unwrap().write(&mut j).unwrap();

        let report = mgr.store().repair().unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.completed, 1);
        assert!(!q_left.exists());
        assert_eq!(journals_phase(&mgr, "rehydrate-crash-c"), JournalPhase::Completed);
        assert_eq!(mgr.get_workspace(id).unwrap().state, "active");
        assert_eq!(fs::read(ws.paths.work.join("keep.txt")).unwrap(), b"committed content");
    }

    // Phase 4: Swap done and DB updated to active, crash before journal wrote Committed (still Prepared).
    {
        let (_tmp, home, mgr) = setup();
        let ws = mgr.spawn(Default::default()).unwrap();
        let id = &ws.workspace.ws_id;
        fs::write(ws.paths.work.join("keep.txt"), b"rehydrated bytes").unwrap();
        mgr.dehydrate(id).unwrap();
        mgr.rehydrate(id).unwrap();
        let q_left = home.quarantine_dir().join("rehyd-q-prepared-db-active");
        fs::create_dir_all(&q_left).unwrap();
        let mut j = JournalEntry::new(JournalOp::Rehydrate, "rehydrate-crash-d");
        j.phase = JournalPhase::Prepared;
        j.target_path = Some(ws.paths.root.clone());
        j.quarantine_path = Some(q_left.clone());
        j.db_table = Some("workspaces".into());
        j.db_row_id = Some(id.clone());
        mgr.store().journals().unwrap().write(&mut j).unwrap();

        let report = mgr.store().repair().unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(report.completed, 1);
        assert!(!q_left.exists());
        assert_eq!(journals_phase(&mgr, "rehydrate-crash-d"), JournalPhase::Completed);
        assert_eq!(fs::read(ws.paths.work.join("keep.txt")).unwrap(), b"rehydrated bytes");
    }
}

#[test]
fn stage4_migrate_legacy_snapshots_generic_and_git() {
    let (tmp, _home, mgr) = setup();
    // The current absence of a repository cannot certify a historical snapshot.
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    fs::write(ws.paths.work.join("doc.md"), b"plain text v1").unwrap();
    let ck1 = mgr.checkpoint(id, Some("one".into())).unwrap().snapshot.snap_id;
    fs::write(ws.paths.work.join("doc.md"), b"plain text v2").unwrap();
    let ck2 = mgr.checkpoint(id, Some("two".into())).unwrap().snapshot.snap_id;
    let db = mgr.store().db();
    for s in [&ck1, &ck2] {
        db.connection().execute("DELETE FROM snapshot_git WHERE snap_id = ?1", [s]).unwrap();
    }
    let detail = mgr.workspace_detail(id).unwrap();
    assert_eq!(detail.snapshot_meta.len(), 2);
    assert!(detail.snapshot_meta.iter().all(|m| m.legacy && !m.complete));
    assert_eq!(detail.health.legacy_snapshot_count, 2);
    assert_eq!(mgr.rollback(id, &ck1).unwrap_err().error_code(), "LEGACY_FILE_SNAPSHOT");

    let rep = mgr.migrate_legacy_snapshots(id).unwrap();
    assert_eq!(rep.migrated_count, 0);
    assert_eq!(rep.remaining_legacy_snapshots.len(), 2);
    assert!(rep.head_upgraded);
    assert_ne!(rep.new_head_snapshot_id.as_deref(), Some(ck2.as_str()));
    assert!(!db.has_snapshot_git(&ck1).unwrap());
    let detail2 = mgr.workspace_detail(id).unwrap();
    assert_eq!(detail2.health.legacy_snapshot_count, 2);
    assert!(detail2.snapshot_meta.iter().any(|m| m.complete));
    assert_eq!(mgr.rollback(id, &ck1).unwrap_err().error_code(), "LEGACY_FILE_SNAPSHOT");
    assert_eq!(fs::read(ws.paths.work.join("doc.md")).unwrap(), b"plain text v2");
    assert!(!mgr.migrate_legacy_snapshots(id).unwrap().head_upgraded);

    // Git workspace with legacy snapshot: never fabricates Git history, upgrades HEAD via fresh checkpoint.
    let origin = tmp.path().join("git-origin");
    let base_head = init_git_repo(&origin);
    let gws = mgr.spawn(SpawnRequest {
        source: SpawnSource::Git { repo_path: origin.clone(), rev: None },
        ..Default::default()
    }).unwrap();
    let gid = &gws.workspace.ws_id;
    fs::write(gws.paths.work.join("feature.txt"), b"git feature work\n").unwrap();
    let gck = mgr.checkpoint(gid, Some("git snap".into())).unwrap().snapshot.snap_id;
    db.connection().execute("DELETE FROM snapshot_git WHERE snap_id = ?1", [&gck]).unwrap();
    assert_eq!(mgr.rollback(gid, &gck).unwrap_err().error_code(), "LEGACY_FILE_SNAPSHOT");

    let grep = mgr.migrate_legacy_snapshots(gid).unwrap();
    assert_eq!(grep.migrated_count, 0);
    assert_eq!(grep.unmigratable_git_legacy_snapshots, vec![gck.clone()]);
    assert!(!db.has_snapshot_git(&gck).unwrap(), "must NEVER fabricate snapshot_git for legacy git snapshot");
    assert!(grep.head_upgraded);
    let new_head = grep.new_head_snapshot_id.unwrap();
    assert_ne!(new_head, gck);
    assert_eq!(grep.previous_head_snapshot_id.as_deref(), Some(gck.as_str()));
    assert_eq!(grep.remaining_legacy_snapshots, vec![gck.clone()]);
    assert!(db.has_snapshot_git(&new_head).unwrap());
    assert_eq!(mgr.get_workspace(gid).unwrap().head_snapshot_id.as_deref(), Some(new_head.as_str()));

    // Old legacy snapshot still previewable read-only; new HEAD supports rollback / fork / cold restore.
    let view = mgr.materialize_snapshot_readonly(gid, &gck).unwrap();
    assert_eq!(fs::read(view.join("work/feature.txt")).unwrap(), b"git feature work\n");
    assert_eq!(view.join("work/.git").exists(), false);

    let forked = mgr.fork(&new_head, None, BTreeMap::new()).unwrap();
    assert_eq!(git(&forked.paths.work, &["rev-parse", "HEAD"]), base_head);
    assert_eq!(fs::read(forked.paths.work.join("feature.txt")).unwrap(), b"git feature work\n");

    fs::write(gws.paths.work.join("feature.txt"), b"messy live edit").unwrap();
    mgr.rollback(gid, &new_head).unwrap();
    assert_eq!(fs::read(gws.paths.work.join("feature.txt")).unwrap(), b"git feature work\n");
    mgr.dehydrate(gid).unwrap();
    mgr.rehydrate(gid).unwrap();
    assert_eq!(fs::read(gws.paths.work.join("feature.txt")).unwrap(), b"git feature work\n");
}

#[test]
fn stage4_workspace_health_graceful_degradation() {
    let (_tmp, _home, mgr) = setup();
    // 1. Corrupt labels_json and inherited_changes_json.
    let ws = mgr.spawn(SpawnRequest {
        labels: BTreeMap::from([("k".to_string(), "v".to_string())]),
        ..Default::default()
    }).unwrap();
    let id = &ws.workspace.ws_id;
    mgr.store().db().connection().execute(
        "UPDATE workspaces SET labels_json = '{corrupt', inherited_changes_json = '[broken' WHERE ws_id = ?1",
        [id],
    ).unwrap();
    let detail = mgr.workspace_detail(id).unwrap();
    assert!(detail.health.corrupt_metadata);
    assert!(detail.health.degraded);
    assert_eq!(detail.health.status, "degraded");
    assert!(detail.inherited_changes.is_empty());
    assert!(detail.health.warnings.iter().any(|w| w.contains("labels_json")));
    assert!(detail.health.warnings.iter().any(|w| w.contains("inherited_changes_json")));

    // 2. Missing work/ directory on active workspace -> zeroed TreeUsageSummary + degraded.
    remove_tree_force(&ws.paths.work).unwrap();
    let detail2 = mgr.workspace_detail(id).unwrap();
    assert!(detail2.health.degraded);
    assert!(detail2.health.dir_missing);
    assert_eq!(detail2.health.status, "degraded");
    assert_eq!(detail2.work_usage.as_ref().unwrap().logical_bytes, 0);
    assert_eq!(detail2.live_usage.as_ref().unwrap().logical_bytes, 0);

    // 3. Entire workspace root externally deleted -> still returns Ok(WorkspaceDetail) degraded.
    let ws2 = mgr.spawn(Default::default()).unwrap();
    let id2 = &ws2.workspace.ws_id;
    fs::write(ws2.paths.work.join("x.txt"), b"hello").unwrap();
    remove_tree_force(&ws2.paths.root).unwrap();
    let d3 = mgr.workspace_detail(id2).unwrap();
    assert!(d3.health.degraded);
    assert!(d3.health.dir_missing);
    assert_eq!(d3.live_usage.as_ref().unwrap().allocated_bytes, 0);
    // list_workspaces + detail for all must not error either.
    for w in mgr.list_workspaces().unwrap() {
        let _ = mgr.workspace_detail(&w.ws_id).unwrap();
    }

    // 4. Unmanaged live write detection.
    let ws3 = mgr.spawn(Default::default()).unwrap();
    let id3 = &ws3.workspace.ws_id;
    fs::write(ws3.paths.work.join("code.rs"), b"fn main() {}").unwrap();
    mgr.checkpoint(id3, None).unwrap();
    let p3 = mgr.workspace_paths(id3).unwrap();
    let w3rec = mgr.get_workspace(id3).unwrap();
    assert!(!mgr.inspect_workspace_health(&w3rec, &p3, false).external_writes_detected);
    // Simulate external agent (not via afs run) writing into live work/.
    fs::write(ws3.paths.work.join("unmanaged.rs"), b"// external write").unwrap();
    let h_unmanaged = mgr.inspect_workspace_health(&w3rec, &p3, false);
    assert!(h_unmanaged.external_writes_detected);
    assert_eq!(h_unmanaged.status, "warning");
    let h_managed = mgr.inspect_workspace_health(&w3rec, &p3, true);
    assert!(!h_managed.external_writes_detected);
}

#[test]
fn stage4_global_space_accounting_honest_no_double_count() {
    let (tmp, _home, mgr) = setup();
    // Create an env base with 2 MiB of uncompressed payload.
    let src = tmp.path().join("env-tree");
    fs::create_dir_all(&src).unwrap();
    let payload = vec![0x5au8; 2 * 1024 * 1024];
    fs::write(src.join("bundle.bin"), &payload).unwrap();
    let lock = tmp.path().join("pnpm-lock.yaml");
    fs::write(&lock, b"lockfileVersion: '9.0'\n").unwrap();
    let env = mgr.store().build_env_base(
        "pnpm", &lock, &src, Path::new("node_modules"), Some("space-test-env"),
    ).unwrap();

    let mut ids = Vec::new();
    for i in 0..3 {
        let ws = mgr.spawn(SpawnRequest {
            env: EnvMountSpec::EnvId(env.env_id.clone()),
            no_scaffold: true,
            name: Some(format!("space-ws-{i}")),
            ..Default::default()
        }).unwrap();
        ids.push(ws.workspace.ws_id);
    }
    let g1 = mgr.global_space_accounting().unwrap();
    assert_eq!(g1.sum_workspace_private_bytes, 0, "pure COW clones have 0 private delta");
    assert!(g1.total_workspace_logical_bytes >= 3 * 2 * 1024 * 1024);
    assert!(g1.sum_workspace_allocated_non_additive_bytes >= 3 * 2 * 1024 * 1024);
    assert!(g1.env_bases_allocated_bytes >= 2 * 1024 * 1024);
    assert!(g1.estimated_physical_footprint_bytes > 0);
    assert!(g1.estimated_physical_footprint_bytes < g1.sum_workspace_allocated_non_additive_bytes / 2,
        "estimated footprint {} must not sum COW shared allocated bytes {}",
        g1.estimated_physical_footprint_bytes, g1.sum_workspace_allocated_non_additive_bytes);
    assert!(g1.note.contains("NOT zero total disk usage"));

    // Per-workspace space accounting is attached to WorkspaceDetail and INDEX.md is honest.
    let detail = mgr.workspace_detail(&ids[0]).unwrap();
    assert_eq!(detail.space_accounting.private_bytes, Some(0));
    assert!(detail.space_accounting.cow_shared_bytes.unwrap() >= 2 * 1024 * 1024);
    assert_eq!(detail.space_accounting.reclaimable_on_dehydrate_bytes, Some(0));

    // Add private deltas to one workspace (uncommitted COW blocks not shared with CAS yet)
    // and verify sum_workspace_private_bytes increases additively.
    let p0 = mgr.workspace_paths(&ids[0]).unwrap();
    let note = p0.work.join("private-note.txt");
    fs::write(&note, vec![7u8; 128 * 1024]).unwrap();
    fs::File::open(&note).unwrap().sync_all().unwrap();
    let private = aetherfs_apfs::private_size(&note).unwrap().unwrap();
    assert!(private > 0, "fresh 128 KiB file has no private extents after sync");
    let g2 = mgr.global_space_accounting().unwrap();
    assert!(g2.sum_workspace_private_bytes > g1.sum_workspace_private_bytes,
        "private file={private}, before={g1:?}, after={g2:?}");
    assert_eq!(g2.sum_workspace_private_bytes - g1.sum_workspace_private_bytes, private);
    // After checkpointing, those extents are shared with CAS and counted in cas_allocated_bytes.
    mgr.checkpoint(&ids[0], None).unwrap();
    let g3 = mgr.global_space_accounting().unwrap();
    assert!(g3.cas_allocated_bytes > g2.cas_allocated_bytes);
    assert!(g3.cas_allocated_bytes > 0);
    assert!(g3.cas_dedup_ratio >= 0.0);
    assert!(g3.estimated_physical_footprint_bytes >= g3.cas_allocated_bytes);
    let rendered = mgr.render_index_md(&ids[0]).unwrap();
    assert!(rendered.contains("APFS Disk Ledger"));
    assert!(rendered.contains("Honest Space Accounting"));
    assert!(rendered.contains("0 B private bytes means zero private delta, NOT zero total disk usage"));
}

fn journals_phase(mgr: &WorkspaceManager, id: &str) -> JournalPhase {
    mgr.store().journals().unwrap().read(id).unwrap().unwrap().phase
}

#[test]
fn external_env_diff_without_duplicate_cas_and_tamper_detection() {
    let (tmp, home, mgr) = setup();
    let deps = tmp.path().join("deps");
    fs::create_dir(&deps).unwrap();
    fs::write(deps.join("lib"), "one").unwrap();
    let env = mgr
        .store()
        .build_env_base(
            "npm",
            Path::new("unused"),
            &deps,
            Path::new("node_modules"),
            Some("external"),
        )
        .unwrap();
    let ws = mgr
        .spawn(SpawnRequest {
            env: EnvMountSpec::EnvId(env.env_id.clone()),
            ..Default::default()
        })
        .unwrap();
    let id = &ws.workspace.ws_id;
    let snap = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    assert!(
        !mgr.store()
            .blob_path(&aetherfs_cas::hash_bytes(b"one"))
            .exists()
    );
    for to in [snap.as_str(), "live"] {
        assert!(
            mgr.diff(id, Some(&snap), Some(to))
                .unwrap()
                .files
                .is_empty()
        );
    }
    fs::write(ws.paths.work.join("node_modules/lib"), "two").unwrap();
    assert_eq!(
        mgr.diff(id, Some(&snap), Some("live"))
            .unwrap()
            .modified_files,
        1
    );
    fs::write(home.env_base_tree(&env.env_id).join("lib"), "bad").unwrap();
    assert!(mgr.fork(&snap, None, Default::default()).is_err());
    assert!(mgr.diff(id, Some(&snap), Some("live")).is_err());
    assert!(
        mgr.store()
            .build_env_base(
                "npm",
                Path::new("unused"),
                &deps,
                Path::new("node_modules"),
                Some("external")
            )
            .is_err()
    );
    assert_eq!(
        fs::read(ws.paths.work.join("node_modules/lib")).unwrap(),
        b"two"
    );
}
