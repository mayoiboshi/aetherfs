use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use aetherfs_apfs::{is_compressed, private_size};
use tempfile::TempDir;

use crate::*;

static ENV_MUTEX: Mutex<()> = Mutex::new(());

fn make_home() -> (TempDir, AetherHome) {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let home = AetherHome::open(tmp.path().join("aether-home")).expect("open APFS home");
    (tmp, home)
}

fn make_store() -> (TempDir, CasStore) {
    let (tmp, home) = make_home();
    let store = CasStore::open(home).expect("open CasStore");
    (tmp, store)
}

fn sample_workspace(ws_id: &str, env_id: Option<&str>) -> WorkspaceRecord {
    WorkspaceRecord {
        ws_id: ws_id.to_string(),
        name: format!("ws-{ws_id}"),
        mode: "git".to_string(),
        state: "active".to_string(),
        origin_path: "/tmp/origin".to_string(),
        origin_git_dir: Some("/tmp/origin/.git".to_string()),
        base_commit: Some("abc123".to_string()),
        current_branch: Some("main".to_string()),
        head_snapshot_id: None,
        env_id: env_id.map(str::to_string),
        labels_json: "{\"team\":\"sp\"}".to_string(),
        created_at: "2026-01-01T00:00:00Z".to_string(),
        updated_at: "2026-01-01T00:00:00Z".to_string(),
        ttl_days: Some(7),
        project_id: None,
        include_local: false,
        inherited_changes_json: "[]".to_string(),
    }
}

#[test]
fn home_layout_and_apfs_validation() {
    let (tmp, home) = make_home();
    assert!(home.root().join(".metadata_never_index").exists());
    assert!(home.cas_dir().is_dir());
    assert!(home.env_dir().is_dir());
    assert!(home.git_bases_dir().is_dir());
    assert!(home.workspaces_dir().is_dir());
    assert!(home.views_dir().is_dir());
    assert!(home.journals_dir().is_dir());
    assert!(home.quarantine_dir().is_dir());
    assert!(home.tmp_dir().is_dir());
    assert_eq!(home.meta_db_path(), home.root().join("meta.db"));
    assert_eq!(
        home.env_base_tree("env-1"),
        home.root().join("env/env-1/tree")
    );

    let _guard = ENV_MUTEX.lock().unwrap();
    let custom_root = tmp.path().join("env-var-home");
    unsafe { std::env::set_var("AETHERFS_HOME", &custom_root) };
    let opened = AetherHome::open_default().expect("open via AETHERFS_HOME");
    unsafe { std::env::remove_var("AETHERFS_HOME") };
    assert_eq!(opened.root(), custom_root.canonicalize().unwrap());
    assert!(opened.meta_db_path().parent().unwrap().exists());
}

#[test]
fn meta_db_crud_all_tables_and_pragmas() {
    let db = MetaDb::open_in_memory().expect("open in-memory db");
    let fk: i64 = db
        .connection()
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fk, 1);
    let busy: i64 = db
        .connection()
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .unwrap();
    assert_eq!(busy, 5000);

    let blob = BlobRecord {
        hash: "a".repeat(64),
        logical_bytes: 100,
        allocated_bytes: 16,
        compressed: true,
        created_at: "2026-01-01T00:00:00Z".into(),
    };
    db.insert_blob(&blob).unwrap();
    assert_eq!(db.get_blob(&blob.hash).unwrap(), Some(blob.clone()));
    assert_eq!(db.list_blobs().unwrap().len(), 1);

    let env = EnvBaseRecord {
        env_id: "env-abc".into(),
        kind: "pnpm".into(),
        lockfile_hash: "b".repeat(64),
        mount_relpath: "node_modules".into(),
        source_lockfile: Some("/repo/pnpm-lock.yaml".into()),
        logical_bytes: 500,
        allocated_bytes: 600,
        file_count: 10,
        created_at: "2026-01-01T00:00:00Z".into(),
        last_used_at: "2026-01-01T00:00:00Z".into(),
    };
    db.insert_env_base(&env).unwrap();
    assert_eq!(db.get_env_base("env-abc").unwrap(), Some(env.clone()));
    assert_eq!(
        db.find_env_base_by_key("pnpm", &env.lockfile_hash, "node_modules")
            .unwrap(),
        Some(env.clone())
    );
    db.touch_env_base("env-abc", "2026-01-02T00:00:00Z").unwrap();
    assert_eq!(
        db.get_env_base("env-abc").unwrap().unwrap().last_used_at,
        "2026-01-02T00:00:00Z"
    );
    assert_eq!(db.list_env_bases().unwrap().len(), 1);

    let git_base = GitBaseRecord {
        base_key: "gb1".into(),
        origin_path: "/repo".into(),
        commit_oid: "deadbeef".into(),
        logical_bytes: 1000,
        allocated_bytes: 1200,
        created_at: "2026-01-01T00:00:00Z".into(),
        last_used_at: "2026-01-01T00:00:00Z".into(),
    };
    db.insert_git_base(&git_base).unwrap();
    assert_eq!(db.get_git_base("gb1").unwrap(), Some(git_base.clone()));
    assert_eq!(db.list_git_bases().unwrap().len(), 1);

    let ws = sample_workspace("ws1", Some("env-abc"));
    db.insert_workspace(&ws).unwrap();
    assert_eq!(db.get_workspace("ws1").unwrap(), Some(ws.clone()));
    let mut ws2 = ws.clone();
    ws2.state = "dehydrated".into();
    ws2.current_branch = Some("feature/x".into());
    assert!(db.update_workspace(&ws2).unwrap());
    assert_eq!(db.get_workspace("ws1").unwrap().unwrap().state, "dehydrated");
    assert_eq!(db.list_workspaces_by_state("dehydrated").unwrap().len(), 1);
    assert_eq!(db.list_workspaces().unwrap().len(), 1);

    let snap = SnapshotRecord {
        snap_id: "snap1".into(),
        ws_id: "ws1".into(),
        parent_snap_id: None,
        message: Some("init".into()),
        file_count: 2,
        total_logical_bytes: 300,
        created_at: "2026-01-01T00:00:00Z".into(),
    };
    db.insert_snapshot(&snap).unwrap();
    assert_eq!(db.get_snapshot("snap1").unwrap(), Some(snap.clone()));
    assert_eq!(db.list_snapshots_for_workspace("ws1").unwrap().len(), 1);

    let entries = vec![
        SnapshotEntry {
            snap_id: "snap1".into(),
            scope: "work".into(),
            rel_path: "src/main.rs".into(),
            kind: "file".into(),
            blob_hash: Some(blob.hash.clone()),
            symlink_target: None,
            mode: 0o644,
            size_bytes: 100,
            mtime_secs: 1700000000,
            mtime_nanos: 123,
        },
        SnapshotEntry {
            snap_id: "snap1".into(),
            scope: "outputs".into(),
            rel_path: "dist/out".into(),
            kind: "file".into(),
            blob_hash: Some("c".repeat(64)),
            symlink_target: None,
            mode: 0o644,
            size_bytes: 200,
            mtime_secs: 1700000001,
            mtime_nanos: 456,
        },
    ];
    db.replace_snapshot_entries("snap1", &entries).unwrap();
    assert_eq!(db.list_snapshot_entries("snap1", Some("work")).unwrap().len(), 1);
    assert_eq!(db.list_snapshot_entries("snap1", None).unwrap().len(), 2);
    assert_eq!(
        db.get_snapshot_entry("snap1", "work", "src/main.rs").unwrap(),
        Some(entries[0].clone())
    );
    assert!(db.referenced_blob_hashes().unwrap().contains(&blob.hash));

    let art = ArtifactRecord {
        artifact_id: "art1".into(),
        ws_id: "ws1".into(),
        rel_path: "docs/report.md".into(),
        title: Some("Report".into()),
        kind: "doc".into(),
        summary: Some("summary".into()),
        blob_hash: Some(blob.hash.clone()),
        size_bytes: 42,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    };
    db.upsert_artifact(&art).unwrap();
    assert_eq!(db.get_artifact("art1").unwrap(), Some(art.clone()));
    assert_eq!(
        db.get_artifact_by_path("ws1", "docs/report.md").unwrap(),
        Some(art.clone())
    );
    assert_eq!(db.list_artifacts(Some("ws1")).unwrap().len(), 1);

    let ev = ApplyEventRecord {
        event_id: "ev1".into(),
        ws_id: "ws1".into(),
        kind: "apply".into(),
        target: Some("work".into()),
        summary: Some("applied".into()),
        dry_run: false,
        created_at: "2026-01-01T00:00:00Z".into(),
    };
    db.insert_apply_event(&ev).unwrap();
    assert_eq!(db.get_apply_event("ev1").unwrap(), Some(ev.clone()));
    assert_eq!(db.list_apply_events(Some("ws1"), Some(10)).unwrap().len(), 1);

    assert!(db.delete_apply_event("ev1").unwrap());
    assert!(db.delete_artifact("art1").unwrap());
    assert!(db.delete_snapshot("snap1").unwrap());
    assert!(db.list_snapshot_entries("snap1", None).unwrap().is_empty());
    assert!(db.delete_workspace("ws1").unwrap());
    assert!(db.delete_git_base("gb1").unwrap());
    assert!(db.delete_env_base("env-abc").unwrap());
    assert!(db.delete_blob(&blob.hash).unwrap());
}

#[test]
fn cas_dedup_compress_materialize_and_cow_isolation() {
    let (_tmp, store) = make_store();
    let payload =
        b"const answer: number = 42; // repeated line for compression\n".repeat(50_000);
    assert!(payload.len() > 1024 * 1024);

    let f1 = store.home().tmp_dir().join("f1.txt");
    let f2 = store.home().tmp_dir().join("f2.txt");
    fs::write(&f1, &payload).unwrap();
    fs::write(&f2, &payload).unwrap();

    let r1 = store.put_file(&f1).unwrap();
    let r2 = store.put_file(&f2).unwrap();
    let r3 = store.put_bytes(&payload).unwrap();

    assert_eq!(r1.hash, r2.hash);
    assert_eq!(r1.hash, r3.hash);
    assert_eq!(r1, r2);
    assert_eq!(store.db().list_blobs().unwrap().len(), 1);
    assert_eq!(
        fs::metadata(store.blob_path(&r1.hash)).unwrap().len(),
        payload.len() as u64
    );
    assert!(r1.compressed);
    assert!(is_compressed(&store.blob_path(&r1.hash)).unwrap());
    assert!(
        (r1.allocated_bytes as u64) < (r1.logical_bytes as u64) / 4,
        "compressed allocated_bytes {} should be < logical/4 {}",
        r1.allocated_bytes,
        r1.logical_bytes / 4
    );
    assert_eq!(
        fs::metadata(store.blob_path(&r1.hash))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o444
    );

    assert_eq!(store.read_blob_bytes(&r1.hash).unwrap(), payload);

    let m1 = store
        .home()
        .workspaces_dir()
        .join("ws-a/work/file.txt");
    let m2 = store
        .home()
        .workspaces_dir()
        .join("ws-b/work/file.txt");
    store.materialize_blob(&r1.hash, &m1, 0o640).unwrap();
    store.materialize_blob(&r1.hash, &m2, 0o644).unwrap();

    assert_eq!(
        fs::metadata(&m1).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(
        fs::metadata(&m2).unwrap().permissions().mode() & 0o777,
        0o644
    );
    assert_eq!(fs::read(&m1).unwrap(), payload);

    fs::write(&m1, b"mutated in ws-a").unwrap();
    assert_eq!(fs::read(&m2).unwrap(), payload, "other clone untouched");
    assert_eq!(
        store.read_blob_bytes(&r1.hash).unwrap(),
        payload,
        "CAS blob untouched after materialized clone mutation"
    );
    assert_eq!(
        fs::metadata(store.blob_path(&r1.hash))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o444
    );

    assert!(
        store
            .materialize_blob(&"0".repeat(64), &m2.with_file_name("none"), 0o644)
            .is_err()
    );
    assert!(validate_hash("../etc/passwd").is_err());
}

#[test]
fn env_base_detect_build_idempotent_mount_and_cow() {
    let (outer_tmp, store) = make_store();
    let fixtures = outer_tmp.path().join("fixtures");
    fs::create_dir_all(&fixtures).unwrap();
    let repo = fixtures.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(
        repo.join("package-lock.json"),
        b"{\"lockfileVersion\": 3}",
    )
    .unwrap();

    let npm_det = detect_lockfile(&repo).expect("detect npm");
    assert_eq!(npm_det.kind, "npm");
    assert_eq!(npm_det.mount_relpath, PathBuf::from("node_modules"));

    let lock = repo.join("pnpm-lock.yaml");
    fs::write(&lock, b"lockfileVersion: '9.0'\n").unwrap();
    let pnpm_det = detect_lockfile(&repo).expect("detect pnpm preferred");
    assert_eq!(pnpm_det.kind, "pnpm");
    assert_eq!(pnpm_det.lockfile_path, lock);

    let uv_repo = fixtures.join("uv-repo");
    fs::create_dir_all(&uv_repo).unwrap();
    fs::write(uv_repo.join("uv.lock"), b"version = 1").unwrap();
    assert_eq!(
        detect_lockfile(&uv_repo).unwrap().mount_relpath,
        PathBuf::from(".venv")
    );
    let poetry_repo = fixtures.join("poetry-repo");
    fs::create_dir_all(&poetry_repo).unwrap();
    fs::write(poetry_repo.join("poetry.lock"), b"# poetry").unwrap();
    assert_eq!(detect_lockfile(&poetry_repo).unwrap().kind, "poetry");

    let src_nm = fixtures.join("source_node_modules");
    fs::create_dir_all(src_nm.join(".bin")).unwrap();
    fs::create_dir_all(src_nm.join("pkg-a")).unwrap();
    fs::write(src_nm.join(".bin/tool"), b"#!/bin/sh\necho tool\n").unwrap();
    fs::set_permissions(
        src_nm.join(".bin/tool"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::write(
        src_nm.join("pkg-a/index.js"),
        b"module.exports = 42;\n".repeat(2000),
    )
    .unwrap();

    let rec1 = store
        .build_env_base("pnpm", &lock, &src_nm, Path::new("node_modules"), None)
        .unwrap();
    assert_eq!(rec1.kind, "pnpm");
    assert_eq!(rec1.mount_relpath, "node_modules");
    assert!(rec1.file_count >= 2);
    assert_eq!(store.list_env_bases().unwrap().len(), 1);

    let base_tree = store.home().env_base_tree(&rec1.env_id);
    assert_eq!(
        fs::metadata(base_tree.join(".bin/tool"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );

    std::thread::sleep(Duration::from_millis(5));
    let rec2 = store
        .build_env_base("pnpm", &lock, &src_nm, Path::new("node_modules"), None)
        .unwrap();
    assert_eq!(rec2.env_id, rec1.env_id);
    assert_eq!(rec2.created_at, rec1.created_at);
    assert_eq!(store.list_env_bases().unwrap().len(), 1);
    assert_eq!(
        store.home().tmp_dir().read_dir().unwrap().count(),
        0,
        "staging dir cleaned up"
    );

    let found = store.find_env_base_for_dir(&repo).unwrap();
    assert_eq!(found.map(|r| r.env_id), Some(rec1.env_id.clone()));

    let ws1 = store.home().workspaces_dir().join("ws-env-1");
    fs::create_dir_all(&ws1).unwrap();
    let mounted = store.mount_env_base(&rec1.env_id, &ws1).unwrap();
    assert_eq!(mounted, ws1.join("node_modules"));
    assert_eq!(
        fs::read(mounted.join("pkg-a/index.js")).unwrap(),
        fs::read(base_tree.join("pkg-a/index.js")).unwrap()
    );
    assert_eq!(
        private_size(&mounted.join("pkg-a/index.js"))
            .unwrap()
            .unwrap(),
        0
    );

    fs::write(mounted.join("pkg-a/index.js"), b"// modified by workspace\n").unwrap();
    fs::write(mounted.join("new_file.js"), b"new\n").unwrap();
    assert!(
        fs::read_to_string(base_tree.join("pkg-a/index.js"))
            .unwrap()
            .contains("module.exports = 42;")
    );
    assert!(!base_tree.join("new_file.js").exists());

    let ws2 = store.home().workspaces_dir().join("ws-env-2");
    fs::create_dir_all(&ws2).unwrap();
    let mounted2 = store.mount_env_base(&rec1.env_id, &ws2).unwrap();
    assert!(
        fs::read_to_string(mounted2.join("pkg-a/index.js"))
            .unwrap()
            .contains("module.exports = 42;")
    );

    let ws_rec = sample_workspace("ws-env-ref", Some(&rec1.env_id));
    store.db().insert_workspace(&ws_rec).unwrap();
    let dry_env_gc = store.gc_env_bases(false).unwrap();
    assert!(
        dry_env_gc.is_empty(),
        "referenced env base must not be collected"
    );

    let mut removed_ws = ws_rec.clone();
    removed_ws.state = "removed".into();
    store.db().update_workspace(&removed_ws).unwrap();
    let dry_env_gc = store.gc_env_bases(false).unwrap();
    assert_eq!(dry_env_gc.len(), 1);
    assert!(base_tree.exists(), "dry-run did not delete base");
    let applied = store.gc_env_bases(true).unwrap();
    assert_eq!(applied.len(), 1);
    assert!(!store.home().env_base_dir(&rec1.env_id).exists());
    assert_eq!(store.list_env_bases().unwrap().len(), 0);
}

#[test]
fn crash_recovery_repair_rollback_spawn_gc_and_tmp() {
    let (_tmp, store) = make_store();
    let home = store.home().clone();
    let journals = store.journals().unwrap();

    // 1. Interrupted Rollback (phase Prepared, crashed mid-swap: quarantine exists, target missing).
    let target1 = home.workspaces_dir().join("ws-rollback");
    let quarantine1 = home.quarantine_dir().join("rb-quar-1");
    let tmp_stash1 = home.tmp_dir().join("rb-tmp-1");
    fs::create_dir_all(&target1).unwrap();
    fs::write(target1.join("precious.txt"), b"precious original data").unwrap();
    fs::rename(&target1, &quarantine1).unwrap();
    fs::create_dir_all(&tmp_stash1).unwrap();
    let mut j1 = JournalEntry::new(JournalOp::Rollback, "rb-1");
    j1.phase = JournalPhase::Prepared;
    j1.target_path = Some(target1.clone());
    j1.quarantine_path = Some(quarantine1.clone());
    j1.temp_paths = vec![tmp_stash1.clone()];
    journals.write(&mut j1).unwrap();

    // 1b. Rollback already Committed: both exist, quarantine removed, target kept.
    let target1b = home.workspaces_dir().join("ws-rollback-committed");
    let quarantine1b = home.quarantine_dir().join("rb-quar-1b");
    fs::create_dir_all(&target1b).unwrap();
    fs::write(target1b.join("new.txt"), b"new").unwrap();
    fs::create_dir_all(&quarantine1b).unwrap();
    fs::write(quarantine1b.join("old.txt"), b"old").unwrap();
    let mut j1b = JournalEntry::new(JournalOp::Rollback, "rb-1b");
    j1b.phase = JournalPhase::Committed;
    j1b.target_path = Some(target1b.clone());
    j1b.quarantine_path = Some(quarantine1b.clone());
    journals.write(&mut j1b).unwrap();

    // 2. Interrupted Spawn (phase Prepared < Committed): partial target dir + temp + partial DB row.
    let spawn_target = home.workspaces_dir().join("ws-partial-spawn");
    fs::create_dir_all(&spawn_target).unwrap();
    fs::write(spawn_target.join("partial.txt"), b"partial").unwrap();
    let spawn_temp = home.tmp_dir().join("spawn-staging-abc");
    fs::create_dir_all(&spawn_temp).unwrap();
    let partial_ws = sample_workspace("ws-partial-spawn", None);
    store.db().insert_workspace(&partial_ws).unwrap();
    let mut j2 = JournalEntry::new(JournalOp::Spawn, "spawn-partial");
    j2.phase = JournalPhase::Prepared;
    j2.target_path = Some(spawn_target.clone());
    j2.temp_paths = vec![spawn_temp.clone()];
    j2.db_table = Some("workspaces".into());
    j2.db_row_id = Some(partial_ws.ws_id.clone());
    journals.write(&mut j2).unwrap();

    // 2b. Interrupted EnvBuild (phase Started < Committed) with partial env_bases row.
    let env_build_target = home.env_base_dir("env-partial");
    fs::create_dir_all(&env_build_target).unwrap();
    let partial_env = EnvBaseRecord {
        env_id: "env-partial".into(),
        kind: "pnpm".into(),
        lockfile_hash: "d".repeat(64),
        mount_relpath: "node_modules".into(),
        source_lockfile: None,
        logical_bytes: 0,
        allocated_bytes: 0,
        file_count: 0,
        created_at: "2026-01-01T00:00:00Z".into(),
        last_used_at: "2026-01-01T00:00:00Z".into(),
    };
    store.db().insert_env_base(&partial_env).unwrap();
    let mut j2b = JournalEntry::new(JournalOp::EnvBuild, "envbuild-partial");
    j2b.phase = JournalPhase::Started;
    j2b.target_path = Some(env_build_target.clone());
    j2b.db_table = Some("env_bases".into());
    j2b.db_row_id = Some("env-partial".into());
    journals.write(&mut j2b).unwrap();

    // 3. Interrupted Gc (phase Committed): quarantine exists and must be deleted.
    let gc_quarantine = home.quarantine_dir().join("gc-quar-committed");
    fs::create_dir_all(&gc_quarantine).unwrap();
    fs::write(gc_quarantine.join("trash"), b"trash").unwrap();
    let mut j3 = JournalEntry::new(JournalOp::Gc, "gc-committed");
    j3.phase = JournalPhase::Committed;
    j3.quarantine_path = Some(gc_quarantine.clone());
    journals.write(&mut j3).unwrap();

    // 3b. Interrupted Dehydrate (< Committed): quarantine exists, target missing -> restore target.
    let dehyd_target = home.workspaces_dir().join("ws-dehyd");
    let dehyd_quarantine = home.quarantine_dir().join("dehyd-quar");
    fs::create_dir_all(&dehyd_quarantine).unwrap();
    fs::write(dehyd_quarantine.join("keep.txt"), b"keep me").unwrap();
    let mut j3b = JournalEntry::new(JournalOp::Dehydrate, "dehyd-prepared");
    j3b.phase = JournalPhase::Prepared;
    j3b.target_path = Some(dehyd_target.clone());
    j3b.quarantine_path = Some(dehyd_quarantine.clone());
    journals.write(&mut j3b).unwrap();

    // Orphaned tmp directory and active tmp directory.
    let orphan_tmp = home.tmp_dir().join("orphan-tmp-dir");
    fs::create_dir_all(&orphan_tmp).unwrap();
    let active_tmp = home.tmp_dir().join("active-tmp-dir");
    fs::create_dir_all(&active_tmp).unwrap();
    let mut active_journal = JournalEntry::new(JournalOp::Rollback, "spawn-active-reference");
    active_journal.phase = JournalPhase::Started;
    active_journal.target_path = Some(home.workspaces_dir().join("nonexistent-target"));
    active_journal.quarantine_path = Some(home.quarantine_dir().join("nonexistent-q"));
    active_journal.temp_paths = vec![active_tmp.clone()];
    journals.write(&mut active_journal).unwrap();

    let report = store.repair().unwrap();
    assert!(report.errors.is_empty(), "repair errors: {:?}", report.errors);

    assert_eq!(
        fs::read(target1.join("precious.txt")).unwrap(),
        b"precious original data"
    );
    assert!(!quarantine1.exists());
    assert!(!tmp_stash1.exists());
    assert_eq!(
        journals.read("rb-1").unwrap().unwrap().phase,
        JournalPhase::RolledBack
    );

    assert!(target1b.join("new.txt").exists());
    assert!(!quarantine1b.exists());
    assert_eq!(
        journals.read("rb-1b").unwrap().unwrap().phase,
        JournalPhase::Completed
    );

    assert!(!spawn_target.exists());
    assert!(!spawn_temp.exists());
    assert!(store.db().get_workspace("ws-partial-spawn").unwrap().is_none());
    assert_eq!(
        journals.read("spawn-partial").unwrap().unwrap().phase,
        JournalPhase::RolledBack
    );

    assert!(!env_build_target.exists());
    assert!(store.db().get_env_base("env-partial").unwrap().is_none());
    assert_eq!(
        journals.read("envbuild-partial").unwrap().unwrap().phase,
        JournalPhase::RolledBack
    );

    assert!(!gc_quarantine.exists());
    assert_eq!(
        journals.read("gc-committed").unwrap().unwrap().phase,
        JournalPhase::Completed
    );
    assert_eq!(
        fs::read(dehyd_target.join("keep.txt")).unwrap(),
        b"keep me"
    );
    assert!(!dehyd_quarantine.exists());
    assert_eq!(
        journals.read("dehyd-prepared").unwrap().unwrap().phase,
        JournalPhase::RolledBack
    );

    assert!(!orphan_tmp.exists());
    assert!(
        active_tmp.exists(),
        "tmp referenced by non-terminal journal must survive"
    );
    assert_eq!(report.orphaned_tmp_removed, 1);
    assert!(report.restored >= 2);
    assert!(report.rolled_back >= 2);
    assert!(report.completed >= 2);
}

#[test]
fn gc_dry_run_vs_apply_and_storage_stats() {
    let (_tmp, store) = make_store();
    let referenced_data = b"referenced content line\n".repeat(20_000);
    let unreferenced_data = b"unreferenced content line!\n".repeat(20_000);
    let other_unreferenced = b"another unreferenced blob\n".repeat(10_000);

    let b_ref = store.put_bytes(&referenced_data).unwrap();
    let b_unref1 = store.put_bytes(&unreferenced_data).unwrap();
    let b_unref2 = store.put_bytes(&other_unreferenced).unwrap();

    let ws = sample_workspace("ws-gc-active", None);
    store.db().insert_workspace(&ws).unwrap();
    let snap = SnapshotRecord {
        snap_id: "snap-gc".into(),
        ws_id: ws.ws_id.clone(),
        parent_snap_id: None,
        message: None,
        file_count: 1,
        total_logical_bytes: referenced_data.len() as i64,
        created_at: "2026-01-01T00:00:00Z".into(),
    };
    store.db().insert_snapshot(&snap).unwrap();
    store
        .db()
        .insert_snapshot_entry(&SnapshotEntry {
            snap_id: snap.snap_id.clone(),
            scope: "work".into(),
            rel_path: "keep.txt".into(),
            kind: "file".into(),
            blob_hash: Some(b_ref.hash.clone()),
            symlink_target: None,
            mode: 0o644,
            size_bytes: referenced_data.len() as i64,
            mtime_secs: 1,
            mtime_nanos: 0,
        })
        .unwrap();

    let active_view = store.home().views_dir().join(&ws.ws_id);
    let stale_view = store.home().views_dir().join("ws-long-gone");
    fs::create_dir_all(&active_view).unwrap();
    fs::create_dir_all(&stale_view).unwrap();
    fs::write(stale_view.join("stale"), b"stale").unwrap();

    let orphan_q = store.home().quarantine_dir().join("orphan-quar-xyz");
    fs::create_dir_all(&orphan_q).unwrap();

    let stats = store.storage_stats().unwrap();
    assert_eq!(stats.blob_count, 3);
    assert_eq!(
        stats.cas_logical_bytes,
        (referenced_data.len() + unreferenced_data.len() + other_unreferenced.len()) as u64
    );
    assert_eq!(stats.workspace_count, 1);
    assert_eq!(stats.snapshot_count, 1);

    let dry = store.gc(false, false).unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.unreferenced_blobs.len(), 2);
    assert!(dry.unreferenced_blobs.contains(&b_unref1.hash));
    assert!(dry.unreferenced_blobs.contains(&b_unref2.hash));
    assert!(!dry.unreferenced_blobs.contains(&b_ref.hash));
    assert_eq!(dry.stale_views.len(), 1);
    assert_eq!(dry.orphaned_quarantine.len(), 1);
    assert!(store.blob_path(&b_ref.hash).exists());
    assert!(store.blob_path(&b_unref1.hash).exists());
    assert!(store.blob_path(&b_unref2.hash).exists());
    assert_eq!(store.db().list_blobs().unwrap().len(), 3);
    assert!(stale_view.exists());
    assert!(orphan_q.exists());

    let applied = store.gc(true, false).unwrap();
    assert!(!applied.dry_run);
    assert_eq!(applied.unreferenced_blobs.len(), 2);
    assert!(applied.reclaimed_allocated_bytes > 0);
    assert!(
        store.blob_path(&b_ref.hash).exists(),
        "referenced blob preserved"
    );
    assert_eq!(store.read_blob_bytes(&b_ref.hash).unwrap(), referenced_data);
    assert!(!store.blob_path(&b_unref1.hash).exists());
    assert!(!store.blob_path(&b_unref2.hash).exists());
    assert!(store.db().get_blob(&b_unref1.hash).unwrap().is_none());
    assert_eq!(store.db().list_blobs().unwrap().len(), 1);
    assert!(active_view.exists(), "active view preserved");
    assert!(!stale_view.exists(), "stale view removed");
    assert!(!orphan_q.exists(), "orphaned quarantine removed");

    let gjs = store.journals().unwrap().list().unwrap();
    let gc_journals: Vec<_> = gjs.iter().filter(|j| j.op == JournalOp::Gc).collect();
    assert_eq!(gc_journals.len(), 1);
    assert_eq!(gc_journals[0].phase, JournalPhase::Completed);

    let stats_after = store.storage_stats().unwrap();
    assert_eq!(stats_after.blob_count, 1);
    assert_eq!(stats_after.cas_logical_bytes, referenced_data.len() as u64);
    assert!(stats_after.cas_saved_bytes > 0);
    assert!(stats_after.dedup_ratio > 1.0);

    let b_art = store.put_bytes(b"artifact only referenced").unwrap();
    store
        .db()
        .upsert_artifact(&ArtifactRecord {
            artifact_id: "art-gc".into(),
            ws_id: ws.ws_id.clone(),
            rel_path: "out/report.txt".into(),
            title: None,
            kind: "doc".into(),
            summary: None,
            blob_hash: Some(b_art.hash.clone()),
            size_bytes: 24,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        })
        .unwrap();
    let dry2 = store.gc(false, false).unwrap();
    assert!(dry2.unreferenced_blobs.is_empty());

    // Ensure symlink is never followed by GC cleanup.
    let link_dir = store.home().views_dir().join("external-link-view");
    symlink(&active_view, &link_dir).unwrap();
    let _ = store.gc(true, false).unwrap();
    assert!(active_view.exists(), "symlink target outside must not be deleted");
}

#[test]
fn unsupported_filesystem_and_cross_volume_materialize_rules() {
    if Path::new("/dev").is_dir() && !aetherfs_apfs::is_apfs(Path::new("/dev")).unwrap() {
        let err = AetherHome::open(PathBuf::from("/dev")).unwrap_err();
        assert!(
            matches!(err, CasError::UnsupportedFilesystem(_)),
            "expected UnsupportedFilesystem on /dev, got {err:?}"
        );
    }

    let (_tmp, store) = make_store();
    let blob = store.put_bytes(b"cross volume check payload").unwrap();

    let vm_root = Path::new("/System/Volumes/VM");
    if vm_root.is_dir() && !aetherfs_apfs::same_volume(store.home().root(), vm_root).unwrap() {
        let dst = vm_root.join(format!("afs-cross-dst-{}", std::process::id()));
        let err = store.materialize_blob(&blob.hash, &dst, 0o644).unwrap_err();
        assert!(
            matches!(err, CasError::CrossVolume { .. } | CasError::Apfs(aetherfs_apfs::ApfsError::CrossVolume { .. })),
            "expected cross-volume rejection, got {err:?}"
        );
        assert!(!dst.exists());
    }

    // custom_key env base hash independence from lockfile bytes.
    let repo = store.home().tmp_dir().join("custom-key-repo");
    fs::create_dir_all(&repo).unwrap();
    let lock = repo.join("pnpm-lock.yaml");
    fs::write(&lock, b"lockfileVersion: 9").unwrap();
    let tree = store.home().tmp_dir().join("custom-key-nm");
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("a.js"), b"hello").unwrap();

    let rec_custom = store
        .build_env_base("pnpm", &lock, &tree, Path::new("node_modules"), Some("custom-key-v1"))
        .unwrap();
    assert_eq!(
        rec_custom.lockfile_hash,
        blake3::hash(b"custom-key-v1").to_hex().to_string()
    );
    // Remove temporary source tree from tmp/ so cleanup is tidy (drop of TempDir also cleans).
    fs::remove_dir_all(&tree).unwrap();
    let _ = fs::remove_dir_all(&repo);
}

use crate::{
    ApplyPlanRecord, ArtifactVersionRecord, CURRENT_SCHEMA_VERSION, DeliveryArtifactRecord,
    DeliveryRecord, DeliveryRepoRecord, ProjectRecord, ProjectRepoRecord, WorkspaceRepoRecord,
};

#[test]
fn v1_database_migrates_to_v3_with_automatic_backup_and_crud() {
    let tmp = tempfile::tempdir().unwrap();
    let home_dir = tmp.path().join("afs-home");
    fs::create_dir_all(&home_dir).unwrap();
    let db_path = home_dir.join("meta.db");

    // Construct a genuine v1 SQLite database (14-column workspaces, no v2 tables, user_version = 0).
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            PRAGMA user_version = 0;
            CREATE TABLE workspaces (
                ws_id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                mode TEXT NOT NULL CHECK(mode IN ('git', 'generic')),
                state TEXT NOT NULL CHECK(state IN ('active', 'dehydrated', 'removed')),
                origin_path TEXT NOT NULL,
                origin_git_dir TEXT,
                base_commit TEXT,
                current_branch TEXT,
                head_snapshot_id TEXT,
                env_id TEXT,
                labels_json TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                ttl_days INTEGER
            );
            CREATE TABLE snapshots (
                snap_id TEXT PRIMARY KEY,
                ws_id TEXT NOT NULL,
                parent_snap_id TEXT,
                message TEXT,
                file_count INTEGER NOT NULL,
                total_logical_bytes INTEGER NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE artifacts (
                artifact_id TEXT PRIMARY KEY,
                ws_id TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                title TEXT,
                kind TEXT NOT NULL CHECK(kind IN ('doc', 'code', 'data', 'media', 'other')),
                summary TEXT,
                blob_hash TEXT,
                size_bytes INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(ws_id, rel_path)
            );
            INSERT INTO workspaces (ws_id, name, mode, state, origin_path, labels_json, created_at, updated_at)
            VALUES ('ws-legacy1', 'legacy-ws', 'generic', 'active', '/tmp/legacy', '{}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
            INSERT INTO snapshots (snap_id, ws_id, message, file_count, total_logical_bytes, created_at)
            VALUES ('snap-legacy1', 'ws-legacy1', 'legacy snap', 1, 10, '2026-01-01T00:00:00Z');
            INSERT INTO artifacts (artifact_id, ws_id, rel_path, title, kind, size_bytes, created_at, updated_at)
            VALUES ('art-legacy1', 'ws-legacy1', 'out/a.md', 'Legacy Art', 'doc', 10, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
            "#,
        )
        .unwrap();
    }

    let db = MetaDb::open(&db_path).expect("migrate v1 -> v3");

    // Automatic pre-migration backup created under <parent>/backups/meta-v0-*.db.
    let backups_dir = home_dir.join("backups");
    let backups: Vec<_> = fs::read_dir(&backups_dir)
        .expect("backups dir exists")
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().starts_with("meta-v0-") && n.to_string_lossy().ends_with(".db"))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(backups.len(), 1, "exactly one pre-migration backup expected: {backups:?}");

    // Backup contains original v1 row (pre-migration snapshot).
    {
        let bconn = rusqlite::Connection::open(&backups[0]).unwrap();
        let name: String = bconn
            .query_row("SELECT name FROM workspaces WHERE ws_id = 'ws-legacy1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(name, "legacy-ws");
        let cnt: i64 = bconn
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='projects'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cnt, 0, "backup was taken before v2 tables were created");
    }

    assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
    let migrations = db.list_schema_migrations().unwrap();
    assert!(migrations.iter().any(|m| m.version == 2));
    assert!(migrations.iter().any(|m| m.version == 3));
    assert!(migrations.iter().any(|m| m.version == 4));
    assert!(migrations.iter().any(|m| m.version == 5));
    assert!(migrations.iter().any(|m| m.version == 6));
    assert!(migrations.iter().any(|m| m.version == 7));

    // Existing v1 rows preserved with clean defaults for new columns.
    let legacy_ws = db.get_workspace("ws-legacy1").unwrap().unwrap();
    assert_eq!(legacy_ws.name, "legacy-ws");
    assert_eq!(legacy_ws.project_id, None);
    assert!(!legacy_ws.include_local);
    assert_eq!(legacy_ws.inherited_changes_json, "[]");
    assert_eq!(db.get_snapshot("snap-legacy1").unwrap().unwrap().message.as_deref(), Some("legacy snap"));
    assert_eq!(db.get_artifact("art-legacy1").unwrap().unwrap().title.as_deref(), Some("Legacy Art"));
    assert!(!db.has_snapshot_git("snap-legacy1").unwrap());
    assert_eq!(db.list_legacy_snapshot_ids("ws-legacy1").unwrap(), vec!["snap-legacy1".to_string()]);

    // All v2 tables CRUD.
    let proj = ProjectRecord {
        project_id: "proj-1".into(),
        name: "Cross Project".into(),
        root_path: Some("/tmp/proj".into()),
        description: "demo".into(),
        default_ws_id: Some("ws-legacy1".into()),
        created_at: "2026-02-01T00:00:00Z".into(),
        updated_at: "2026-02-01T00:00:00Z".into(),
    };
    db.insert_project(&proj).unwrap();
    assert_eq!(db.get_project("proj-1").unwrap(), Some(proj.clone()));
    assert_eq!(db.list_projects().unwrap().len(), 1);
    let mut proj2 = proj.clone();
    proj2.description = "updated".into();
    assert!(db.update_project(&proj2).unwrap());
    assert_eq!(db.get_project("proj-1").unwrap().unwrap().description, "updated");

    let prepo = ProjectRepoRecord {
        project_id: "proj-1".into(),
        rel_path: "repos/a".into(),
        origin_path: "/tmp/a".into(),
        default_ref: "main".into(),
        created_at: "2026-02-01T00:00:00Z".into(),
    };
    db.insert_project_repo(&prepo).unwrap();
    assert_eq!(db.get_project_repo("proj-1", "repos/a").unwrap(), Some(prepo.clone()));
    assert_eq!(db.list_project_repos("proj-1").unwrap().len(), 1);
    assert!(db.update_project_repo(&prepo).unwrap());

    // Link project_id on workspace and set workspace_repos.
    let mut ws_with_proj = legacy_ws.clone();
    ws_with_proj.project_id = Some("proj-1".to_string());
    ws_with_proj.include_local = true;
    ws_with_proj.inherited_changes_json = "[\"a\"]".into();
    assert!(db.update_workspace(&ws_with_proj).unwrap());
    assert_eq!(db.get_workspace("ws-legacy1").unwrap().unwrap().project_id.as_deref(), Some("proj-1"));

    let wrepo = WorkspaceRepoRecord {
        ws_id: "ws-legacy1".into(),
        rel_path: "repos/a".into(),
        origin_path: "/tmp/a".into(),
        origin_git_dir: Some("/tmp/a/.git".into()),
        base_commit: "commitabc".into(),
        base_ref: Some("main".into()),
        inherited_local: false,
        env_id: None,
        created_at: "2026-02-01T00:00:00Z".into(),
        updated_at: "2026-02-01T00:00:00Z".into(),
    };
    db.insert_workspace_repo(&wrepo).unwrap();
    assert_eq!(db.list_workspace_repos("ws-legacy1").unwrap().len(), 1);
    assert_eq!(db.get_workspace_repo("ws-legacy1", "repos/a").unwrap(), Some(wrepo.clone()));
    assert!(db.update_workspace_repo(&wrepo).unwrap());

    // artifact_versions + next_artifact_version_num
    assert_eq!(db.next_artifact_version_num("ws-legacy1", "out/a.md").unwrap(), 1);
    let v1 = ArtifactVersionRecord {
        version_id: "ver-1".into(),
        ws_id: "ws-legacy1".into(),
        rel_path: "out/a.md".into(),
        version_num: 1,
        title: "v1".into(),
        kind: "doc".into(),
        summary: "".into(),
        blob_hash: "a".repeat(64),
        size_bytes: 10,
        created_at: "2026-02-01T00:00:00Z".into(),
    };
    db.insert_artifact_version(&v1).unwrap();
    assert_eq!(db.next_artifact_version_num("ws-legacy1", "out/a.md").unwrap(), 2);
    assert_eq!(db.get_artifact_version("ver-1").unwrap(), Some(v1.clone()));
    assert_eq!(db.list_artifact_versions("ws-legacy1", Some("out/a.md")).unwrap().len(), 1);

    // insert_delivery_tx atomic rollback on constraint failure: nothing persists.
    let d_bad = DeliveryRecord {
        delivery_id: "del-bad".into(),
        ws_id: "ws-legacy1".into(),
        snapshot_id: "snap-legacy1".into(),
        title: "bad".into(),
        summary: "".into(),
        evidence_json: "[]".into(),
        status: "frozen".into(),
        created_at: "2026-02-01T00:00:00Z".into(),
    };
    let repos_dup = vec![
        DeliveryRepoRecord {
            delivery_id: "del-bad".into(),
            rel_path: "repos/a".into(),
            origin_path: "/tmp/a".into(),
            base_commit: "b1".into(),
            head_commit: "h1".into(),
            candidate_commit: "c1".into(),
            candidate_bundle_path: "/tmp/b1.bundle".into(),
            had_uncommitted: false,
            commits_ahead: 1,
            changed_files_json: "[]".into(),
            target_branch: "aetherfs/x".into(),
        },
        DeliveryRepoRecord {
            delivery_id: "del-bad".into(),
            rel_path: "repos/a".into(), // duplicate PK inside same tx -> entire tx aborts
            origin_path: "/tmp/a".into(),
            base_commit: "b1".into(),
            head_commit: "h1".into(),
            candidate_commit: "c1".into(),
            candidate_bundle_path: "/tmp/b1.bundle".into(),
            had_uncommitted: false,
            commits_ahead: 1,
            changed_files_json: "[]".into(),
            target_branch: "aetherfs/x".into(),
        },
    ];
    assert!(db.insert_delivery_tx(&d_bad, &repos_dup, &[]).is_err());
    assert!(db.get_delivery("del-bad").unwrap().is_none(), "atomic insert_delivery_tx rolled back cleanly");

    // Valid insert_delivery_tx with delivery_repos + delivery_artifacts.
    let d1 = DeliveryRecord { delivery_id: "del-1".into(), title: "good".into(), ..d_bad };
    let r1 = DeliveryRepoRecord { delivery_id: "del-1".into(), ..repos_dup[0].clone() };
    let da1 = DeliveryArtifactRecord {
        delivery_id: "del-1".into(),
        version_id: "ver-1".into(),
        rel_path: "out/a.md".into(),
        blob_hash: "a".repeat(64),
        title: "v1".into(),
        kind: "doc".into(),
        summary: "".into(),
        size_bytes: 10,
    };
    db.insert_delivery_tx(&d1, std::slice::from_ref(&r1), std::slice::from_ref(&da1)).unwrap();
    assert_eq!(db.get_delivery("del-1").unwrap(), Some(d1.clone()));
    assert_eq!(db.list_deliveries(Some("ws-legacy1")).unwrap().len(), 1);
    assert_eq!(db.list_delivery_repos("del-1").unwrap(), vec![r1]);
    assert_eq!(db.list_delivery_artifacts("del-1").unwrap(), vec![da1]);

    // apply_plans CRUD + status update
    let plan = ApplyPlanRecord {
        plan_id: "plan-crud-1".into(),
        delivery_id: "del-1".into(),
        ws_id: "ws-legacy1".into(),
        mode: "git".into(),
        target_branch: Some("aetherfs/x".into()),
        target_dir: None,
        plan_json: "{}".into(),
        status: "planned".into(),
        idempotency_key: Some("idem-1".into()),
        created_at: "2026-02-01T00:00:00Z".into(),
        updated_at: "2026-02-01T00:00:00Z".into(),
    };
    db.insert_apply_plan(&plan).unwrap();
    assert_eq!(db.get_apply_plan("plan-crud-1").unwrap(), Some(plan.clone()));
    assert_eq!(db.list_apply_plans(Some("del-1"), None).unwrap().len(), 1);
    assert!(db.update_apply_plan_status("plan-crud-1", "applying").unwrap());
    assert_eq!(db.get_apply_plan("plan-crud-1").unwrap().unwrap().status, "applying");

    // delete_workspace cleans v2 child tables in one transaction without FK failures.
    assert!(db.delete_workspace("ws-legacy1").unwrap());
    assert!(db.get_workspace("ws-legacy1").unwrap().is_none());
    assert!(db.list_workspace_repos("ws-legacy1").unwrap().is_empty());
    assert!(db.list_artifact_versions("ws-legacy1", None).unwrap().is_empty());
    assert!(db.list_deliveries(Some("ws-legacy1")).unwrap().is_empty());
    assert!(db.list_apply_plans(None, Some("ws-legacy1")).unwrap().is_empty());

    assert!(db.delete_project("proj-1").unwrap().is_empty());
    assert!(db.list_project_repos("proj-1").unwrap().is_empty());

    drop(db);
    // Reopening must not migrate or back up a second time.
    let db_again = MetaDb::open(&db_path).unwrap();
    assert_eq!(db_again.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
    assert_eq!(fs::read_dir(backups_dir).unwrap().count(), 1);
}

#[test]
fn v2_upgrade_preserves_rows_and_never_assumes_scratch_ownership() {
    let (_tmp, home) = make_home();
    let path = home.meta_db_path();
    let db = MetaDb::open(&path).unwrap();
    let ws = sample_workspace("ws-v2", None);
    db.insert_workspace(&ws).unwrap();
    db.connection().execute_batch(
        "DROP TABLE workspace_scratch;
         DROP TABLE snapshot_scratch;
         DROP TABLE rollback_commits;
         DELETE FROM schema_migrations WHERE version=3;
         PRAGMA user_version=2;"
    ).unwrap();
    drop(db);
    let db = MetaDb::open(&path).unwrap();
    assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
    assert_eq!(db.get_workspace(&ws.ws_id).unwrap().unwrap().name, ws.name);
    assert!(db.scratch_identity(&ws.ws_id).unwrap().is_none());
    let paths = fs::read_dir(home.backups_dir()).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(paths.len(), 1);
    let backup = paths[0].path();
    let conn = rusqlite::Connection::open(&backup).unwrap();
    assert_eq!(conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0)).unwrap(), 2);
    assert!(db.backup_to(&backup).is_err());
    assert_eq!(conn.query_row("SELECT COUNT(*) FROM workspaces", [], |r| r.get::<_, i32>(0)).unwrap(), 1);
}

#[test]
fn future_schema_is_rejected_before_migration() {
    let (_tmp, home) = make_home();
    let path = home.meta_db_path();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA user_version = 999;").unwrap();
    drop(conn);
    let before = fs::read(&path).unwrap();
    assert!(matches!(MetaDb::open(&path), Err(CasError::InvalidInput(_))));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn corrupt_journal_prevents_tmp_sweep() {
    let (_tmp, store) = make_store();
    let pending = store.home().tmp_dir().join("pending-bytes");
    fs::write(&pending, b"keep").unwrap();
    fs::write(store.home().journals_dir().join("broken.json"), b"{").unwrap();
    let saved = store.home().quarantine_dir().join("possibly-active");
    fs::create_dir(&saved).unwrap();
    assert!(store.gc(true, false).is_err());
    assert!(saved.exists());
    for _ in 0..2 {
        let report = store.repair().unwrap();
        assert!(!report.errors.is_empty());
        assert_eq!(fs::read(&pending).unwrap(), b"keep");
    }
}

#[test]
fn commit_snapshot_atomicity_leaves_no_orphan_rows() {
    let db = MetaDb::open_in_memory().unwrap();
    let ws = WorkspaceRecord {
        ws_id: "ws-atomic".into(),
        name: "atomic".into(),
        mode: "git".into(),
        state: "active".into(),
        origin_path: "/tmp/o".into(),
        origin_git_dir: None,
        base_commit: None,
        current_branch: None,
        head_snapshot_id: None,
        env_id: None,
        labels_json: "{}".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        ttl_days: None,
        project_id: None,
        include_local: false,
        inherited_changes_json: "[]".into(),
    };
    db.insert_workspace(&ws).unwrap();

    let rec = SnapshotRecord {
        snap_id: "snap-atomic-fail".into(),
        ws_id: "ws-atomic".into(),
        parent_snap_id: None,
        message: Some("must roll back".into()),
        file_count: 1,
        total_logical_bytes: 5,
        created_at: "2026-01-02T00:00:00Z".into(),
    };
    // Invalid scope violates CHECK(scope IN ('work','outputs')) inside tx.
    let bad_entries = vec![SnapshotEntry {
        snap_id: rec.snap_id.clone(),
        scope: "bogus_scope".into(),
        rel_path: "a".into(),
        kind: "file".into(),
        blob_hash: None,
        symlink_target: None,
        mode: 0o644,
        size_bytes: 5,
        mtime_secs: 1,
        mtime_nanos: 0,
    }];
    let tx = db.unchecked_transaction().unwrap();
    let res = db.commit_snapshot(tx, &rec, &bad_entries, &[]);
    assert!(res.is_err(), "invalid entry must cause commit_snapshot failure");

    assert!(db.get_snapshot("snap-atomic-fail").unwrap().is_none(), "no orphan snapshots row left!");
    assert_eq!(db.list_snapshot_entries("snap-atomic-fail", None).unwrap().len(), 0);
    assert_eq!(db.get_workspace("ws-atomic").unwrap().unwrap().head_snapshot_id, None);
    assert!(!db.has_snapshot_git("snap-atomic-fail").unwrap());

    // Valid commit succeeds and writes snapshot_git atomically.
    let mut good_rec = rec.clone();
    good_rec.snap_id = "snap-atomic-ok".into();
    let mut good_entries = bad_entries;
    good_entries[0].snap_id = good_rec.snap_id.clone();
    good_entries[0].scope = "work".into();
    good_entries[0].kind = "dir".into();
    let tx = db.unchecked_transaction().unwrap();
    db.commit_snapshot(tx, &good_rec, &good_entries, &[]).unwrap();
    assert!(db.has_snapshot_git("snap-atomic-ok").unwrap());
    assert_eq!(db.get_workspace("ws-atomic").unwrap().unwrap().head_snapshot_id.as_deref(), Some("snap-atomic-ok"));
    assert!(db.list_legacy_snapshot_ids("ws-atomic").unwrap().is_empty());
}

#[test]
fn historical_artifact_and_delivery_refs_protect_blobs_in_gc() {
    let tmp = tempfile::tempdir().unwrap();
    let home = AetherHome::open(tmp.path().join("gc-v2-home")).unwrap();
    assert!(home.deliveries_dir().is_dir());
    assert!(home.backups_dir().is_dir());
    let store = CasStore::open(home).unwrap();

    let b_old = store.put_bytes(b"historical version payload v1\n".repeat(200).as_slice()).unwrap();
    let b_new = store.put_bytes(b"current version payload v2\n".repeat(200).as_slice()).unwrap();
    let b_orphan = store.put_bytes(b"truly orphan blob payload\n".repeat(200).as_slice()).unwrap();

    store.db().insert_workspace(&WorkspaceRecord {
        ws_id: "ws-gc2".into(),
        name: "gc2".into(),
        mode: "git".into(),
        state: "active".into(),
        origin_path: "/tmp/g".into(),
        origin_git_dir: None,
        base_commit: None,
        current_branch: None,
        head_snapshot_id: None,
        env_id: None,
        labels_json: "{}".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        ttl_days: None,
        project_id: None,
        include_local: false,
        inherited_changes_json: "[]".into(),
    }).unwrap();

    let tx = store.db().unchecked_transaction().unwrap();
    store.db().commit_snapshot(tx, &SnapshotRecord {
        snap_id: "snap-gc2".into(),
        ws_id: "ws-gc2".into(),
        parent_snap_id: None,
        message: None,
        file_count: 0,
        total_logical_bytes: 0,
        created_at: "2026-01-01T00:00:00Z".into(),
    }, &[], &[]).unwrap();

    // Current `artifacts` row points to b_new only; b_old is referenced only by artifact_versions and delivery_artifacts.
    store.db().upsert_artifact(&ArtifactRecord {
        artifact_id: "art-gc2".into(),
        ws_id: "ws-gc2".into(),
        rel_path: "out/r.md".into(),
        title: Some("R".into()),
        kind: "doc".into(),
        summary: None,
        blob_hash: Some(b_new.hash.clone()),
        size_bytes: b_new.logical_bytes,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-02T00:00:00Z".into(),
    }).unwrap();

    let ver1 = ArtifactVersionRecord {
        version_id: "ver-gc-v1".into(),
        ws_id: "ws-gc2".into(),
        rel_path: "out/r.md".into(),
        version_num: 1,
        title: "v1".into(),
        kind: "doc".into(),
        summary: "".into(),
        blob_hash: b_old.hash.clone(),
        size_bytes: b_old.logical_bytes,
        created_at: "2026-01-01T00:00:00Z".into(),
    };
    store.db().insert_artifact_version(&ver1).unwrap();

    store.db().insert_delivery_tx(&DeliveryRecord {
        delivery_id: "del-gc2".into(),
        ws_id: "ws-gc2".into(),
        snapshot_id: "snap-gc2".into(),
        title: "D1".into(),
        summary: "".into(),
        evidence_json: "[]".into(),
        status: "frozen".into(),
        created_at: "2026-01-02T00:00:00Z".into(),
    }, &[], &[DeliveryArtifactRecord {
        delivery_id: "del-gc2".into(),
        version_id: ver1.version_id.clone(),
        rel_path: "out/r.md".into(),
        blob_hash: b_old.hash.clone(),
        title: "v1".into(),
        kind: "doc".into(),
        summary: "".into(),
        size_bytes: b_old.logical_bytes,
    }]).unwrap();

    let report = store.gc(true, true).unwrap();
    assert!(report.unreferenced_blobs.contains(&b_orphan.hash));
    assert!(!report.unreferenced_blobs.contains(&b_old.hash));
    assert!(!report.unreferenced_blobs.contains(&b_new.hash));

    assert!(store.blob_path(&b_old.hash).exists(), "historical blob protected by versions/delivery");
    assert!(store.blob_path(&b_new.hash).exists());
    assert!(!store.blob_path(&b_orphan.hash).exists(), "unreferenced blob collected");

    // After removing delivery + artifact_versions + old references, b_old becomes collectible.
    store.db().delete_delivery("del-gc2").unwrap();
    // version delete requires removing delivery_artifacts first or cascade; delivery already deleted removes FK refs.

    store.db().connection().execute("DELETE FROM artifact_versions WHERE version_id = 'ver-gc-v1'", []).unwrap();
    let rep2 = store.gc(true, true).unwrap();
    assert!(rep2.unreferenced_blobs.contains(&b_old.hash));
    assert!(!store.blob_path(&b_old.hash).exists());

    // Honest storage stats fields populated.
    let stats = store.storage_stats().unwrap();
    assert_eq!(stats.blob_count, (stats.cas_compressed_blob_count + stats.cas_uncompressed_blob_count) as u64);
    assert!(stats.cas_compression_ratio >= 0.0);
}

#[test]
fn delivery_apply_conditional_compensation_and_corrupt_journal_surfaced() {
    use std::process::Command;

    let tmp = tempfile::tempdir().unwrap();
    let home = AetherHome::open(tmp.path().join("repair-v2-home")).unwrap();
    let store = CasStore::open(home.clone()).unwrap();

    let origin = tmp.path().join("git-origin");
    fs::create_dir_all(&origin).unwrap();
    let git = |args: &[&str]| -> String {
        let out = Command::new("git").current_dir(&origin).args(args).output().unwrap();
        assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "CasTest"]);
    git(&["config", "user.email", "cas@test"]);
    fs::write(origin.join("a.txt"), b"base").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-m", "base"]);
    let base_oid = git(&["rev-parse", "HEAD"]);

    let tree_oid = git(&["rev-parse", "HEAD^{tree}"]);
    let new_oid = {
        let out = Command::new("git")
            .current_dir(&origin)
            .args(["commit-tree", &tree_oid, "-p", &base_oid, "-m", "applied commit"])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["update-ref", "refs/heads/aetherfs/partial", &new_oid]);
    git(&["update-ref", "refs/heads/keep-me", &base_oid]);

    store.db().insert_workspace(&WorkspaceRecord {
        ws_id: "ws-da".into(),
        name: "da".into(),
        mode: "generic".into(),
        state: "active".into(),
        origin_path: origin.to_string_lossy().into_owned(),
        origin_git_dir: None,
        base_commit: Some(base_oid.clone()),
        current_branch: None,
        head_snapshot_id: None,
        env_id: None,
        labels_json: "{}".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
        ttl_days: None,
        project_id: None,
        include_local: false,
        inherited_changes_json: "[]".into(),
    }).unwrap();
    let tx = store.db().unchecked_transaction().unwrap();
    store.db().commit_snapshot(tx, &SnapshotRecord {
        snap_id: "snap-da".into(),
        ws_id: "ws-da".into(),
        parent_snap_id: None,
        message: None,
        file_count: 0,
        total_logical_bytes: 0,
        created_at: "2026-01-01T00:00:00Z".into(),
    }, &[], &[]).unwrap();

    for (pid, did) in [("plan-da-1", "del-da-1"), ("plan-da-2", "del-da-2")] {
        store.db().insert_delivery(&DeliveryRecord {
            delivery_id: did.into(),
            ws_id: "ws-da".into(),
            snapshot_id: "snap-da".into(),
            title: "d".into(),
            summary: "".into(),
            evidence_json: "[]".into(),
            status: "frozen".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
        }).unwrap();
        store.db().insert_apply_plan(&ApplyPlanRecord {
            plan_id: pid.into(),
            delivery_id: did.into(),
            ws_id: "ws-da".into(),
            mode: if pid.ends_with('1') { "git".into() } else { "directory".into() },
            target_branch: None,
            target_dir: None,
            plan_json: "{}".into(),
            status: "applying".into(),
            idempotency_key: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        }).unwrap();
    }

    let journals = store.journals().unwrap();

    let temp_stage = home.tmp_dir().join("delivery-apply-tmp-stage");
    fs::create_dir_all(&temp_stage).unwrap();
    let mut j1 = JournalEntry::new(JournalOp::DeliveryApply, "da-git-crash");
    j1.phase = JournalPhase::Committed;
    j1.db_table = Some("apply_plans".into());
    j1.db_row_id = Some("plan-da-1".into());
    j1.temp_paths = vec![temp_stage.clone()];
    j1.detail = Some(serde_json::json!({
        "plan_id": "plan-da-1",
        "mode": "git",
        "repos": [
            {
                "origin_path": origin,
                "target_ref": "refs/heads/aetherfs/partial",
                "expected_old_oid": base_oid,
                "new_oid": new_oid,
                "updated": true
            },
            {
                "origin_path": origin,
                "target_ref": "refs/heads/keep-me",
                "expected_old_oid": null,
                "new_oid": base_oid,
                "updated": false
            }
        ]
    }).to_string());
    journals.write(&mut j1).unwrap();

    let dir_target = tmp.path().join("dir-apply-target");
    fs::create_dir_all(&dir_target).unwrap();
    fs::write(dir_target.join("created_by_apply.txt"), b"created by partial apply").unwrap();
    fs::write(dir_target.join("pre_existing.txt"), b"keep pre-existing").unwrap();
    let mut j2 = JournalEntry::new(JournalOp::DeliveryApply, "da-dir-crash");
    j2.phase = JournalPhase::Prepared;
    j2.db_table = Some("apply_plans".into());
    j2.db_row_id = Some("plan-da-2".into());
    j2.detail = Some(serde_json::json!({
        "plan_id": "plan-da-2",
        "mode": "directory",
        "target_dir": dir_target,
        "created_files": ["created_by_apply.txt"]
    }).to_string());
    journals.write(&mut j2).unwrap();

    fs::write(journals.path_for("corrupt-broken"), b"{ not valid json !!!").unwrap();

    let report = store.repair().unwrap();
    assert_eq!(report.completed, 1, "committed plan must be finalized");
    assert_eq!(report.rolled_back, 1, "only the prepared plan can roll back");
    assert!(report.warnings.iter().any(|w| w.contains("created_by_apply.txt")));
    assert!(
        report.errors.iter().any(|e| e.contains("corrupt-broken")),
        "corrupt journal must appear in report.errors: {:?}",
        report.errors
    );

    let show_partial = Command::new("git")
        .current_dir(&origin)
        .args(["show-ref", "--verify", "--quiet", "refs/heads/aetherfs/partial"])
        .status()
        .unwrap();
    assert!(show_partial.success(), "repair cannot delete a committed review branch");
    assert_eq!(git(&["rev-parse", "refs/heads/keep-me"]), base_oid);

    assert_eq!(store.db().get_apply_plan("plan-da-1").unwrap().unwrap().status, "applied");
    assert_eq!(store.db().get_apply_plan("plan-da-2").unwrap().unwrap().status, "compensated");
    assert_eq!(journals.read("da-git-crash").unwrap().unwrap().phase, JournalPhase::Completed);
    assert_eq!(journals.read("da-dir-crash").unwrap().unwrap().phase, JournalPhase::RolledBack);
    assert!(!temp_stage.exists());

    assert!(dir_target.join("created_by_apply.txt").exists(), "legacy path alone is not proof of ownership");
    assert!(dir_target.join("pre_existing.txt").exists(), "pre-existing file untouched");
}

#[test]
fn concurrent_env_builds_publish_one_sealed_base() {
    let (tmp, home) = make_home();
    let tree = tmp.path().join("dependencies");
    fs::create_dir(&tree).unwrap();
    for i in 0..100 {
        fs::write(tree.join(i.to_string()), format!("file {i}")).unwrap();
    }
    let store = CasStore::open(home.clone()).unwrap();
    let barrier = std::sync::Barrier::new(4);
    let results = std::thread::scope(|s| {
        let workers: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(|| {
                    let store = CasStore::open(home.clone()).unwrap();
                    barrier.wait();
                    store
                        .build_env_base(
                            "npm",
                            Path::new("unused"),
                            &tree,
                            Path::new("node_modules"),
                            Some("same"),
                        )
                        .unwrap()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .collect::<Vec<_>>()
    });
    let first = &results[0];
    assert!(
        results
            .iter()
            .all(|r| r.env_id == first.env_id && r.created_at == first.created_at)
    );
    assert_eq!(store.db().list_env_bases().unwrap().len(), 1);
    store.repair().unwrap();
    assert_eq!(
        store
            .read_blob_bytes(&format!("env:{}:50", first.env_id))
            .unwrap(),
        b"file 50"
    );
}

#[test]
fn home_resolves_parent_components_and_symlink_prefixes_after_creation() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let launch = base.join("launch");
    fs::create_dir(&launch).unwrap();
    symlink(&launch, base.join("shortcut")).unwrap();
    let home = AetherHome::open(base.join("shortcut/../preview-data")).unwrap();
    assert_eq!(home.root(), base.join("preview-data"));
    assert_eq!(home.workspaces_dir(), home.workspaces_dir().canonicalize().unwrap());
    assert_eq!(home.views_dir(), home.views_dir().canonicalize().unwrap());
}
