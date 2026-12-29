use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use aetherfs_cas::{AetherHome, EnvBaseRecord};
use tempfile::TempDir;

use crate::*;

mod safety;
mod history;
mod storage;
mod rollback_protection;
mod symlink_restore;
mod assets;
mod identity_repair;
mod scratch_safety;
mod scratch_cleanup;
mod delivery_safety;
mod delivery_lifecycle;
mod delete_safety;
mod project_recovery;
mod project_move;
mod project_repo;
mod remote_url;
mod stage1;
mod stage2;
mod stage4;
mod links;
mod docs_view;

fn setup() -> (TempDir, AetherHome, WorkspaceManager) {
    let tmp = tempfile::tempdir().expect("create outer tempdir");
    let home = AetherHome::open(tmp.path().join("home")).expect("open APFS home");
    let mgr = WorkspaceManager::open(home.clone()).expect("open WorkspaceManager");
    (tmp, home, mgr)
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_git_repo(path: &Path) -> String {
    fs::create_dir_all(path).unwrap();
    git(path, &["init", "-b", "main"]);
    git(path, &["config", "user.name", "Test User"]);
    git(path, &["config", "user.email", "test@example.com"]);
    fs::write(path.join("tracked.txt"), b"line1\nline2\nline3\n").unwrap();
    fs::write(path.join("README.md"), b"# Test Repo\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-m", "initial commit"]);
    git(path, &["rev-parse", "HEAD"])
}

fn make_pnpm_env_base(mgr: &WorkspaceManager, root: &Path) -> (PathBuf, EnvBaseRecord) {
    let repo_like = root.join("pnpm-fixture");
    let src_nm = repo_like.join("src_node_modules");
    fs::create_dir_all(src_nm.join("pkg")).unwrap();
    fs::write(
        repo_like.join("pnpm-lock.yaml"),
        b"lockfileVersion: '9.0'\npackages: {}\n",
    )
    .unwrap();
    fs::write(src_nm.join("pkg/index.js"), b"export default 123;\n").unwrap();
    let lock = repo_like.join("pnpm-lock.yaml");
    let rec = mgr
        .store()
        .build_env_base(
            "pnpm",
            &lock,
            &src_nm,
            Path::new("node_modules"),
            None,
        )
        .unwrap();
    (lock, rec)
}

#[test]
fn test_1_git_spawn_full_cow_and_cached_base_reuse() {
    let (tmp, home, mgr) = setup();
    let origin = tmp.path().join("origin-repo");
    let commit1 = init_git_repo(&origin);

    fs::write(origin.join("tracked.txt"), b"line1\ncommit2\nline3\n").unwrap();
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-m", "second commit"]);
    let commit2 = git(&origin, &["rev-parse", "HEAD"]);
    assert_ne!(commit1, commit2);

    let r1 = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin.clone(),
                rev: None,
            },
            name: Some("g1".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r1.workspace.mode, "git");
    assert_eq!(r1.workspace.base_commit.as_deref(), Some(commit2.as_str()));
    let base_key1 = r1
        .git_base_key
        .clone()
        .expect("clean repo uses git_base cache");
    assert!(home.git_base_dir(&base_key1).join("repo/.git").is_dir());
    assert_eq!(
        fs::read_to_string(r1.paths.work.join("tracked.txt")).unwrap(),
        "line1\ncommit2\nline3\n"
    );

    fs::write(r1.paths.work.join("agent.txt"), b"created by agent\n").unwrap();
    git(&r1.paths.work, &["add", "-A"]);
    git(
        &r1.paths.work,
        &["commit", "-m", "agent commit in clone"],
    );
    assert!(!origin.join("agent.txt").exists());
    assert_eq!(git(&origin, &["rev-parse", "HEAD"]), commit2);
    assert_eq!(
        fs::read_to_string(origin.join("tracked.txt")).unwrap(),
        "line1\ncommit2\nline3\n"
    );

    let r2 = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin.clone(),
                rev: Some(commit1.clone()),
            },
            ..Default::default()
        })
        .unwrap();
    let r3 = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin.clone(),
                rev: Some(commit1.clone()),
            },
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r2.git_base_key, r3.git_base_key);
    assert!(r2.git_base_key.is_some());
    assert_ne!(r2.git_base_key.as_deref(), Some(base_key1.as_str()));
    assert_eq!(
        fs::read_to_string(r2.paths.work.join("tracked.txt")).unwrap(),
        "line1\nline2\nline3\n"
    );
    assert_eq!(
        r2.workspace.current_branch.as_deref(),
        Some(format!("aetherfs/{}", r2.workspace.ws_id).as_str())
    );

    fs::write(origin.join("uncommitted.txt"), b"dirty origin edit").unwrap();
    let dirty_ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin.clone(),
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    assert!(dirty_ws.git_base_key.is_some(), "clean-by-default spawn uses cached git_base");
    assert!(!dirty_ws.workspace.include_local);
    assert!(
        !dirty_ws.paths.work.join("uncommitted.txt").exists(),
        "default spawn must NOT inherit uncommitted dirty files"
    );
    assert_eq!(dirty_ws.workspace.base_commit.as_deref(), Some(commit2.as_str()));
    let clean_detail = mgr.workspace_detail(&dirty_ws.workspace.ws_id).unwrap();
    assert!(clean_detail.inherited_changes.is_empty());
    assert_eq!(clean_detail.workspace_repos.len(), 1);
    assert_eq!(clean_detail.workspace_repos[0].rel_path, ".");
    assert!(!clean_detail.workspace_repos[0].inherited_local);

    let local_ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin.clone(),
                rev: None,
            },
            include_local: true,
            ..Default::default()
        })
        .unwrap();
    assert!(local_ws.workspace.include_local);
    assert!(local_ws.git_base_key.is_none(), "include_local clones live working tree");
    assert_eq!(
        fs::read_to_string(local_ws.paths.work.join("uncommitted.txt")).unwrap(),
        "dirty origin edit"
    );
    let local_detail = mgr.workspace_detail(&local_ws.workspace.ws_id).unwrap();
    assert_eq!(local_detail.inherited_changes.len(), 1);
    assert_eq!(local_detail.inherited_changes[0].repo_rel, ".");
    assert!(
        local_detail.inherited_changes[0]
            .files
            .contains(&"uncommitted.txt".to_string())
    );
    assert_eq!(local_detail.workspace_repos.len(), 1);
    assert!(local_detail.workspace_repos[0].inherited_local);
    assert_eq!(mgr.list_workspaces().unwrap().len(), 5);
    assert_eq!(mgr.list_active_workspaces().unwrap().len(), 5);
    let detail = mgr.workspace_detail(&r1.workspace.ws_id).unwrap();
    assert!(detail.live_usage.is_some());
}

#[test]
fn test_2_generic_spawn_dir_env_auto_and_sandbox_config() {
    let (tmp, _home, mgr) = setup();
    let empty_spawn = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            env: EnvMountSpec::None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(empty_spawn.workspace.mode, "generic");
    assert!(empty_spawn.paths.work.is_dir());
    assert!(empty_spawn.paths.outputs.is_dir());
    assert!(empty_spawn.paths.tmp.is_dir());
    assert!(empty_spawn.paths.meta.is_dir());
    assert!(empty_spawn.paths.root.join(".metadata_never_index").exists());

    let (lock_path, env_rec) = make_pnpm_env_base(&mgr, tmp.path());

    let src_dir = tmp.path().join("project-with-lock");
    fs::create_dir_all(&src_dir).unwrap();
    fs::copy(&lock_path, src_dir.join("pnpm-lock.yaml")).unwrap();
    fs::write(src_dir.join("main.ts"), b"console.log('hi');\n").unwrap();

    let auto_ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: src_dir.clone(),
            },
            env: EnvMountSpec::Auto,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(auto_ws.workspace.env_id.as_deref(), Some(env_rec.env_id.as_str()));
    assert_eq!(
        fs::read_to_string(auto_ws.paths.work.join("node_modules/pkg/index.js")).unwrap(),
        "export default 123;\n"
    );
    assert_eq!(
        fs::read_to_string(auto_ws.paths.work.join("main.ts")).unwrap(),
        "console.log('hi');\n"
    );

    // Writing into mounted node_modules must not mutate env base.
    fs::write(
        auto_ws.paths.work.join("node_modules/pkg/index.js"),
        b"export default 999;\n",
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(
            mgr.store()
                .home()
                .env_base_tree(&env_rec.env_id)
                .join("pkg/index.js"),
        )
        .unwrap(),
        "export default 123;\n"
    );

    // Explicit EnvId replaces pre-existing node_modules in cloned dir.
    let src_with_nm = tmp.path().join("project-with-nm");
    fs::create_dir_all(src_with_nm.join("node_modules/stale")).unwrap();
    fs::write(src_with_nm.join("node_modules/stale/old.js"), b"old").unwrap();
    fs::copy(&lock_path, src_with_nm.join("pnpm-lock.yaml")).unwrap();
    let explicit_ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir {
                source_dir: src_with_nm,
            },
            env: EnvMountSpec::EnvId(env_rec.env_id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert!(!explicit_ws.paths.work.join("node_modules/stale").exists());
    assert!(explicit_ws.paths.work.join("node_modules/pkg/index.js").exists());

    // Sandbox config denies origin, git dir, and AetherFS internals.
    let cfg = mgr
        .build_sandbox_config(
            &explicit_ws.workspace.ws_id,
            AgentProfile::Codex,
            true,
            true,
        )
        .unwrap();
    assert!(cfg.deny_write.iter().any(|p| p == Path::new(&explicit_ws.workspace.origin_path)));
    assert!(cfg.deny_write.iter().any(|p| p.ends_with("cas")));
    assert!(cfg.deny_write.iter().any(|p| p.ends_with("meta.db")));
    let sbpl = aetherfs_sandbox::generate_sbpl(&cfg).expect("generate sbpl without overlap errors");
    assert!(sbpl.contains("(version 1)"));
}

#[test]
fn test_3_checkpoint_rollback_exact_restore_and_mtime_fastpath() {
    let (tmp, _home, mgr) = setup();
    let src_dir = tmp.path().join("ck-src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(src_dir.join("a.txt"), b"initial a\n").unwrap();
    fs::write(src_dir.join("b.txt"), b"to be deleted\n").unwrap();

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: src_dir },
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;

    // Edit a.txt, delete b.txt, add binary with NUL, symlink, empty dir, outputs file.
    fs::write(ws.paths.work.join("a.txt"), b"edited uncommitted a content\nline2\n").unwrap();
    fs::remove_file(ws.paths.work.join("b.txt")).unwrap();
    let mut bin_bytes = vec![0u8, 159, 146, 150, 0, 1, 2, 3];
    bin_bytes.extend_from_slice(&[255u8; 4096]);
    fs::write(ws.paths.work.join("bin.dat"), &bin_bytes).unwrap();
    symlink("a.txt", ws.paths.work.join("link_to_a")).unwrap();
    fs::create_dir_all(ws.paths.work.join("empty_dir/nested_empty")).unwrap();
    fs::create_dir_all(ws.paths.outputs.join("reports")).unwrap();
    fs::write(ws.paths.outputs.join("reports/summary.md"), b"# output report\n").unwrap();

    let ck1 = mgr.checkpoint(ws_id, Some("snap1 state".into())).unwrap();
    let snap1 = ck1.snapshot.snap_id.clone();
    assert!(ck1.new_blobs >= 3);

    // Immediate checkpoint without touching files: mtime+size fast-path reuses all blobs.
    let ck_noop = mgr.checkpoint(ws_id, Some("noop".into())).unwrap();
    assert_eq!(ck_noop.new_blobs, 0, "unchanged files must hit mtime+size fast-path");
    let total_file_entries = mgr
        .store()
        .db()
        .list_snapshot_entries(&ck_noop.snapshot.snap_id, None)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == "file")
        .count();
    assert_eq!(
        ck_noop.reused_blobs, total_file_entries,
        "all unchanged files must be reused via mtime+size fast-path"
    );
    assert_eq!(ck_noop.snapshot.parent_snap_id.as_deref(), Some(snap1.as_str()));

    // Modify only a.txt and add c.txt: unchanged bin.dat still reuses via fast-path.
    fs::write(ws.paths.work.join("a.txt"), b"changed again after snap1\n").unwrap();
    fs::write(ws.paths.work.join("c.txt"), b"brand new file\n").unwrap();
    let ck2 = mgr.checkpoint(ws_id, Some("snap2 partial".into())).unwrap();
    assert!(ck2.reused_blobs >= 1, "bin.dat unchanged must reuse via mtime+size");
    assert!(ck2.new_blobs >= 2);
    let snap2 = ck2.snapshot.snap_id.clone();

    // Destructive edit of work/ and outputs/.
    fs::remove_file(ws.paths.work.join("a.txt")).unwrap();
    fs::remove_file(ws.paths.work.join("link_to_a")).unwrap();
    fs::remove_file(ws.paths.work.join("c.txt")).unwrap();
    aetherfs_apfs::remove_tree_force(&ws.paths.work.join("empty_dir")).unwrap();
    fs::write(ws.paths.work.join("bin.dat"), b"corrupted").unwrap();
    fs::write(ws.paths.work.join("stray.txt"), b"stray file that should disappear").unwrap();
    fs::write(ws.paths.outputs.join("reports/summary.md"), b"ruined").unwrap();

    let rb = mgr.rollback(ws_id, &snap1).unwrap();
    assert_eq!(rb.restored_snapshot_id, snap1);
    assert_eq!(rb.previous_head_snapshot_id.as_deref(), Some(snap2.as_str()));

    assert_eq!(
        fs::read(ws.paths.work.join("a.txt")).unwrap(),
        b"edited uncommitted a content\nline2\n"
    );
    assert!(!ws.paths.work.join("b.txt").exists(), "b.txt deleted in snap1 stays deleted");
    assert!(!ws.paths.work.join("c.txt").exists(), "c.txt added after snap1 is rolled back");
    assert!(!ws.paths.work.join("stray.txt").exists());
    assert_eq!(fs::read(ws.paths.work.join("bin.dat")).unwrap(), bin_bytes);
    assert_eq!(
        fs::read_link(ws.paths.work.join("link_to_a")).unwrap(),
        PathBuf::from("a.txt")
    );
    assert!(ws.paths.work.join("empty_dir/nested_empty").is_dir());
    assert_eq!(
        fs::read_dir(ws.paths.work.join("empty_dir/nested_empty")).unwrap().count(),
        0
    );
    assert_eq!(
        fs::read(ws.paths.outputs.join("reports/summary.md")).unwrap(),
        b"# output report\n"
    );

    let after_rb_ck = mgr.checkpoint(ws_id, Some("post rollback fast-path".into())).unwrap();
    assert_eq!(after_rb_ck.new_blobs, 0, "restored mtimes allow fast-path reuse against snap1");
    assert!(after_rb_ck.reused_blobs >= 2);
}


#[test]
fn test_4_fork_from_historical_snapshot_isolated() {
    let (tmp, _home, mgr) = setup();
    let src_dir = tmp.path().join("fork-src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(src_dir.join("note.txt"), b"version one\n").unwrap();

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: src_dir },
            ..Default::default()
        })
        .unwrap();
    let ck_a = mgr.checkpoint(&ws.workspace.ws_id, Some("v1".into())).unwrap();

    fs::write(ws.paths.work.join("note.txt"), b"version two\n").unwrap();
    fs::write(ws.paths.work.join("only_in_v2.txt"), b"v2").unwrap();
    let ck_b = mgr.checkpoint(&ws.workspace.ws_id, Some("v2".into())).unwrap();

    let mut labels = BTreeMap::new();
    labels.insert("forked".to_string(), "yes".to_string());
    let forked = mgr
        .fork(&ck_a.snapshot.snap_id, Some("sibling".into()), labels)
        .unwrap();

    assert_ne!(forked.workspace.ws_id, ws.workspace.ws_id);
    assert_eq!(forked.workspace.name, "sibling");
    assert_eq!(
        fs::read_to_string(forked.paths.work.join("note.txt")).unwrap(),
        "version one\n"
    );
    assert!(!forked.paths.work.join("only_in_v2.txt").exists());
    assert_eq!(
        fs::read_to_string(ws.paths.work.join("note.txt")).unwrap(),
        "version two\n"
    );

    let fork_head = forked.workspace.head_snapshot_id.clone().unwrap();
    let fork_head_rec = mgr.store().db().get_snapshot(&fork_head).unwrap().unwrap();
    assert_eq!(fork_head_rec.parent_snap_id.as_deref(), Some(ck_a.snapshot.snap_id.as_str()));
    assert_eq!(fork_head_rec.ws_id, forked.workspace.ws_id);
    assert_ne!(fork_head, ck_b.snapshot.snap_id);

    // Mutating sibling does not mutate original.
    fs::write(forked.paths.work.join("note.txt"), b"sibling edit\n").unwrap();
    assert_eq!(
        fs::read_to_string(ws.paths.work.join("note.txt")).unwrap(),
        "version two\n"
    );
}

#[test]
fn test_5_diff_text_hunks_binary_and_git_fallback() {
    let (tmp, _home, mgr) = setup();
    let origin = tmp.path().join("diff-git-origin");
    init_git_repo(&origin);

    // Git fallback before any checkpoint: base_commit..live.
    let git_ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin.clone(),
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    fs::write(
        git_ws.paths.work.join("tracked.txt"),
        b"line1\ninserted-line\nline2\nline3\n",
    )
    .unwrap();
    let git_diff = mgr.diff(&git_ws.workspace.ws_id, None, None).unwrap();
    assert!(git_diff.from.starts_with("git:"));
    let td = git_diff.files.iter().find(|f| f.rel_path == "tracked.txt").unwrap();
    assert_eq!(td.kind, DiffKind::Modified);
    assert_eq!(td.added_lines, 1);
    assert!(!td.hunks.is_empty());

    // Snapshot vs snapshot and live diff.
    let src_dir = tmp.path().join("diff-src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(src_dir.join("story.txt"), b"one\ntwo\nthree\nfour\n").unwrap();
    fs::write(src_dir.join("blob.bin"), b"\0\0\0\x01\x02").unwrap();
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: src_dir },
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;
    let s1 = mgr.checkpoint(ws_id, Some("s1".into())).unwrap().snapshot.snap_id;

    fs::write(
        ws.paths.work.join("story.txt"),
        b"one\nTWO CHANGED\nthree\nfour\nfive-added\n",
    )
    .unwrap();
    fs::write(ws.paths.work.join("blob.bin"), b"\0\0\0\xff\xfe\xfd\x99\n").unwrap();
    fs::write(ws.paths.work.join("added.txt"), b"hello added\n").unwrap();

    let live_diff = mgr.diff(ws_id, None, None).unwrap();
    let story = live_diff.files.iter().find(|f| f.rel_path == "story.txt").unwrap();
    assert_eq!(story.kind, DiffKind::Modified);
    assert!(!story.binary);
    assert_eq!(story.added_lines, 2);
    assert_eq!(story.removed_lines, 1);
    assert!(!story.hunks.is_empty());
    assert!(story.hunks[0].lines.iter().any(|l| l.starts_with("+TWO CHANGED")));
    assert!(story.hunks[0].lines.iter().any(|l| l.starts_with("-two")));
    assert!(story.hunks[0].header.starts_with("@@ "));

    let bin = live_diff.files.iter().find(|f| f.rel_path == "blob.bin").unwrap();
    assert_eq!(bin.kind, DiffKind::Modified);
    assert!(bin.binary);
    assert!(bin.hunks.is_empty());
    assert_ne!(bin.old_hash, bin.new_hash);
    assert!(bin.old_size.is_some() && bin.new_size.is_some());
    assert!(live_diff.files.iter().any(|f| f.rel_path == "added.txt" && f.kind == DiffKind::Added));

    let s2 = mgr.checkpoint(ws_id, Some("s2".into())).unwrap().snapshot.snap_id;
    let snap_diff = mgr.diff(ws_id, Some(&s1), Some(&s2)).unwrap();
    assert_eq!(snap_diff.from, s1);
    assert_eq!(snap_diff.to, s2);
    assert!(snap_diff.files.iter().any(|f| f.rel_path == "story.txt"));
}

#[test]
fn test_6_publish_path_escape_index_and_sandbox_helpers() {
    let (tmp, _home, mgr) = setup();
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;

    fs::create_dir_all(ws.paths.outputs.join("docs")).unwrap();
    fs::write(ws.paths.outputs.join("docs/report.md"), b"# Findings\nAll good.\n").unwrap();

    let art1 = mgr
        .publish(PublishRequest {
            ws_id: ws_id.clone(),
            rel_path: "docs/report.md".into(),
            title: Some("Findings Report".into()),
            kind: None,
            summary: Some("summary".into()),
        })
        .unwrap();
    assert_eq!(art1.kind, "doc");
    assert!(art1.blob_hash.is_some());
    assert_eq!(art1.size_bytes, b"# Findings\nAll good.\n".len() as i64);

    // Republish same path updates in place.
    fs::write(ws.paths.outputs.join("docs/report.md"), b"# Findings v2\n").unwrap();
    let art2 = mgr
        .publish(PublishRequest {
            ws_id: ws_id.clone(),
            rel_path: "docs/report.md".into(),
            title: Some("Findings Report v2".into()),
            kind: Some("doc".into()),
            summary: None,
        })
        .unwrap();
    assert_eq!(art1.artifact_id, art2.artifact_id);
    assert_eq!(mgr.workspace_detail(ws_id).unwrap().artifacts.len(), 1);

    for bad in ["../secret.txt", "/etc/passwd", "docs/../../escape"] {
        let err = mgr
            .publish(PublishRequest {
                ws_id: ws_id.clone(),
                rel_path: bad.into(),
                title: None,
                kind: None,
                summary: None,
            })
            .unwrap_err();
        assert_eq!(err.error_code(), "PATH_ESCAPE");
        assert_eq!(err.exit_code(), 3);
        assert_eq!(err.category(), "policy_refusal");
        assert!(err.recovery().is_some());
        assert!(matches!(err, WorkspaceError::PolicyRefusal { code: "PATH_ESCAPE", .. }));
    }

    let outside = tmp.path().join("outside-secret.txt");
    fs::write(&outside, b"outside secret").unwrap();
    symlink(&outside, ws.paths.outputs.join("sneaky-link")).unwrap();
    let err = mgr
        .publish(PublishRequest {
            ws_id: ws_id.clone(),
            rel_path: "sneaky-link".into(),
            title: None,
            kind: None,
            summary: None,
        })
        .unwrap_err();
    assert_eq!(err.error_code(), "PATH_ESCAPE");

    let index_md = fs::read_to_string(&ws.paths.index_md).unwrap();
    assert!(index_md.contains("APFS Disk Ledger"));
    assert!(index_md.contains("Deliverables"));
    assert!(index_md.contains("Checkpoint Timeline"));
    assert!(index_md.contains("Apply History"));
    assert!(index_md.contains("Findings Report v2"));
    assert!(index_md.contains("docs/report.md"));

    assert_eq!(WorkspaceError::UsageError("bad".into()).exit_code(), 2);
    assert_eq!(WorkspaceError::UsageError("bad".into()).error_code(), "USAGE_ERROR");
    assert_eq!(WorkspaceError::NotFound("x".into()).exit_code(), 1);
}

#[test]
fn test_7_apply_git_modes_and_generic_target_conflicts() {
    let (tmp, _home, mgr) = setup();
    let origin = tmp.path().join("apply-origin");
    let base_oid = init_git_repo(&origin);

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin.clone(),
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();

    fs::write(origin.join("tracked.txt"), b"DIRTY ORIGIN EDIT DO NOT TOUCH\n").unwrap();
    fs::write(origin.join("untracked_origin.txt"), b"untracked in origin\n").unwrap();

    fs::write(ws.paths.work.join("feature.txt"), b"feature v1\n").unwrap();

    // Direct mutable workspace apply without --dry-run or --patch is refused.
    let err_direct = mgr
        .apply(ApplyRequest {
            ws_id: ws.workspace.ws_id.clone(),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err_direct.error_code(), "DELIVERY_CONFIRM_REQUIRED");
    assert_eq!(err_direct.exit_code(), 3);
    assert!(err_direct.next_command().unwrap().contains("delivery create"));

    // Legacy candidate dry-run safety rules (WORKTREE_DIRTY without commit_message) still hold.
    let err_preview_dirty = mgr
        .apply(ApplyRequest {
            ws_id: ws.workspace.ws_id.clone(),
            dry_run: true,
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err_preview_dirty.error_code(), "WORKTREE_DIRTY");

    // patch_out still writes unified patch without touching origin refs or worktree index.
    let patch_path = tmp.path().join("patches/feature.patch");
    let patch_report = mgr
        .apply(ApplyRequest {
            ws_id: ws.workspace.ws_id.clone(),
            patch_out: Some(patch_path.clone()),
            ..Default::default()
        })
        .unwrap();
    assert!(patch_report.applied);
    let patch_text = fs::read_to_string(&patch_path).unwrap();
    assert!(patch_text.contains("feature.txt"));
    assert_eq!(git(&origin, &["rev-parse", "HEAD"]), base_oid);

    // Dry-run candidate preview works without pushing branches.
    let preview = mgr
        .apply(ApplyRequest {
            ws_id: ws.workspace.ws_id.clone(),
            commit_message: Some("agent feature commit".into()),
            dry_run: true,
            ..Default::default()
        })
        .unwrap();
    assert!(preview.dry_run);
    assert!(!preview.applied);
    assert_eq!(preview.ahead_commits, 1);

    // Immutable delivery freezes dirty workspace into a candidate commit, origin branch created on confirm.
    let delivery = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: ws.workspace.ws_id.clone(),
            title: "apply git modes".into(),
            summary: None,
            evidence: vec!["test_7".into()],
            commit_message: Some("agent feature commit".into()),
            branch: None,
        })
        .unwrap();
    let plan = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: delivery.delivery.delivery_id.clone(),
            branch: Some(format!("aetherfs/{}", ws.workspace.ws_id)),
            target_dir: None,
        })
        .unwrap();
    assert!(plan.confirmable);
    assert!(plan.plan_id.is_some());
    let applied = mgr
        .apply_delivery_confirm(&delivery.delivery.delivery_id, plan.plan_id.as_deref().unwrap())
        .unwrap();
    assert!(applied.applied);
    assert_eq!(git(&ws.paths.work, &["rev-parse", "HEAD"]), base_oid);
    assert!(applied.files.contains(&"feature.txt".to_owned()));
    let expected_branch = format!("aetherfs/{}", ws.workspace.ws_id);
    assert_eq!(
        git(&origin, &["rev-parse", &format!("refs/heads/{expected_branch}")]),
        applied.commit_oid.clone().unwrap()
    );
    assert_eq!(
        fs::read_to_string(origin.join("tracked.txt")).unwrap(),
        "DIRTY ORIGIN EDIT DO NOT TOUCH\n"
    );
    assert_eq!(
        fs::read_to_string(origin.join("untracked_origin.txt")).unwrap(),
        "untracked in origin\n"
    );
    assert_eq!(git(&origin, &["rev-parse", "HEAD"]), base_oid);
    assert_eq!(git(&origin, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");

    // Idempotent re-confirm returns already_applied=true without re-mutation.
    let replay = mgr
        .apply_delivery_confirm(&delivery.delivery.delivery_id, plan.plan_id.as_deref().unwrap())
        .unwrap();
    assert!(replay.already_applied);
    assert_eq!(replay.commit_oid, applied.commit_oid);

    // Existing branch conflict in dry-run prevents plan creation.
    let unchanged = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: ws.workspace.ws_id.clone(),
            title: "branch conflict".into(),
            summary: None,
            evidence: Vec::new(),
            commit_message: Some("agent feature commit".into()),
            branch: Some(expected_branch.clone()),
        })
        .unwrap_err();
    assert_eq!(unchanged.error_code(), "DELIVERY_UNCHANGED");
    let conflict_plan = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: delivery.delivery.delivery_id.clone(),
            branch: Some(expected_branch.clone()),
            target_dir: None,
        })
        .unwrap();
    assert!(!conflict_plan.confirmable);
    assert!(conflict_plan.plan_id.is_none());
    assert!(!conflict_plan.conflicts.is_empty());

    assert!(fs::read_to_string(mgr.workspace_paths(&ws.workspace.ws_id).unwrap().index_md)
        .unwrap()
        .contains("Apply History"));

    // ---- Generic / target_dir mode ----
    let gws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            ..Default::default()
        })
        .unwrap();
    let target_dir = tmp.path().join("deliver-target");
    // Legacy non-dry-run apply on target_dir is also refused.
    let legacy_err = mgr
        .apply(ApplyRequest {
            ws_id: gws.workspace.ws_id.clone(),
            target_dir: Some(target_dir.clone()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(legacy_err.error_code(), "DELIVERY_CONFIRM_REQUIRED");

    fs::write(gws.paths.outputs.join("result.txt"), b"new result from outputs\n").unwrap();
    fs::create_dir_all(gws.paths.outputs.join("sub")).unwrap();
    fs::write(gws.paths.outputs.join("sub/data.json"), b"{\"ok\":true}\n").unwrap();
    for path in ["result.txt", "sub/data.json"] {
        mgr.publish(PublishRequest {
            ws_id: gws.workspace.ws_id.clone(), rel_path: path.to_owned(),
            title: None, kind: None, summary: None,
        }).unwrap();
    }
    fs::create_dir_all(&target_dir).unwrap();
    fs::write(target_dir.join("result.txt"), b"pre-existing conflicting content\n").unwrap();

    let dir_delivery = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: gws.workspace.ws_id.clone(),
            title: "dir deliver".into(),
            summary: None,
            evidence: Vec::new(),
            commit_message: None,
            branch: None,
        })
        .unwrap();
    let conflict_preview = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: dir_delivery.delivery.delivery_id.clone(),
            branch: None,
            target_dir: Some(target_dir.clone()),
        })
        .unwrap();
    assert!(!conflict_preview.confirmable);
    assert!(conflict_preview.plan_id.is_none());
    assert_eq!(conflict_preview.conflicts, vec!["result.txt".to_string()]);
    assert_eq!(
        fs::read_to_string(target_dir.join("result.txt")).unwrap(),
        "pre-existing conflicting content\n"
    );

    // Fresh target directory receives only frozen published artifacts without overwriting anything.
    let clean_target = tmp.path().join("deliver-target-clean");
    let clean_preview = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: dir_delivery.delivery.delivery_id.clone(),
            branch: None,
            target_dir: Some(clean_target.clone()),
        })
        .unwrap();
    assert!(clean_preview.confirmable);
    assert!(clean_preview.plan_id.is_some());
    let dir_applied = mgr
        .apply_delivery_confirm(&dir_delivery.delivery.delivery_id, clean_preview.plan_id.as_deref().unwrap())
        .unwrap();
    assert!(dir_applied.applied);
    assert_eq!(
        fs::read_to_string(clean_target.join("result.txt")).unwrap(),
        "new result from outputs\n"
    );
    assert_eq!(
        fs::read_to_string(clean_target.join("sub/data.json")).unwrap(),
        "{\"ok\":true}\n"
    );
    assert_eq!(mgr.workspace_detail(&gws.workspace.ws_id).unwrap().apply_events.len(), 1);
}

#[test]
fn test_8_dehydrate_rehydrate_and_readonly_snapshot_view() {
    let (tmp, _home, mgr) = setup();
    let src_dir = tmp.path().join("dehyd-src");
    fs::create_dir_all(src_dir.join("sub")).unwrap();
    fs::write(src_dir.join("sub/a.txt"), b"original a payload\n").unwrap();

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: src_dir },
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;

    // Unsaved changes right before dehydrate must be captured by the final snapshot.
    fs::write(ws.paths.work.join("unsaved.txt"), b"created moments before dehydrate\n").unwrap();
    fs::create_dir_all(ws.paths.outputs.join("deliverables")).unwrap();
    fs::write(ws.paths.outputs.join("deliverables/out.txt"), b"deliverable bytes\n").unwrap();

    let d = mgr.dehydrate(ws_id).unwrap();
    assert_eq!(d.state, "dehydrated");
    assert!(!ws.paths.work.exists(), "work/ removed after dehydrate");
    assert!(ws.paths.index_md.exists(), "INDEX.md remains for dehydrated workspace");
    let ws_rec = mgr.get_workspace(ws_id).unwrap();
    assert_eq!(ws_rec.state, "dehydrated");
    assert_eq!(ws_rec.head_snapshot_id.as_deref(), Some(d.final_snapshot_id.as_str()));

    let ck_err = mgr.checkpoint(ws_id, Some("should fail".into())).unwrap_err();
    assert_eq!(ck_err.error_code(), "WORKSPACE_DEHYDRATED");
    assert_eq!(ck_err.exit_code(), 3);

    // Rehydrate restores byte-for-byte from head snapshot (including unsaved-at-dehydrate file).
    let r_ws = mgr.rehydrate(ws_id).unwrap();
    assert_eq!(r_ws.state, "active");
    assert_eq!(
        fs::read(ws.paths.work.join("unsaved.txt")).unwrap(),
        b"created moments before dehydrate\n"
    );
    assert_eq!(
        fs::read(ws.paths.work.join("sub/a.txt")).unwrap(),
        b"original a payload\n"
    );
    assert_eq!(
        fs::read(ws.paths.outputs.join("deliverables/out.txt")).unwrap(),
        b"deliverable bytes\n"
    );

    // Read-only snapshot view via clonefile + chmod 0o444 + Finder-browsable dirs.
    let view1 = mgr
        .materialize_snapshot_readonly(ws_id, &d.final_snapshot_id)
        .unwrap();
    assert!(view1.join(".READONLY_SNAPSHOT").exists());
    assert!(view1.join("work/unsaved.txt").is_file());
    assert_eq!(
        fs::read(view1.join("work/unsaved.txt")).unwrap(),
        b"created moments before dehydrate\n"
    );
    assert_eq!(
        fs::metadata(view1.join("work/unsaved.txt")).unwrap().permissions().mode() & 0o777,
        0o444
    );
    assert_eq!(
        fs::metadata(view1.join("work")).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // Idempotent second call returns same path.
    let view2 = mgr
        .materialize_snapshot_readonly(ws_id, &d.final_snapshot_id)
        .unwrap();
    assert_eq!(view1, view2);

    // NotFound for unknown workspace.
    let nf = mgr.get_workspace("ws-doesnotexist").unwrap_err();
    assert_eq!(nf.error_code(), "NOT_FOUND");
}

#[test]
fn test_9_spawn_from_snapshot_env_skip_and_open_default() {
    let (tmp, _home, mgr) = setup();
    let (lock_path, env_rec) = make_pnpm_env_base(&mgr, tmp.path());

    // Auto env mount skips if node_modules already exists in source dir.
    let src_dir = tmp.path().join("src-auto-skip");
    fs::create_dir_all(src_dir.join("node_modules/already")).unwrap();
    fs::write(src_dir.join("node_modules/already/keep.js"), b"keep me").unwrap();
    fs::copy(&lock_path, src_dir.join("pnpm-lock.yaml")).unwrap();

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: src_dir },
            env: EnvMountSpec::Auto,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws.workspace.env_id, None, "Auto skips when node_modules already exists");
    assert!(ws.paths.work.join("node_modules/already/keep.js").exists());

    fs::write(ws.paths.work.join("state.txt"), b"snapshot spawn payload\n").unwrap();
    let ck = mgr.checkpoint(&ws.workspace.ws_id, Some("base for snapshot spawn".into())).unwrap();

    // Spawn from Snapshot materializes files.
    let from_snap = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Snapshot { snap_id: ck.snapshot.snap_id.clone() },
            env: EnvMountSpec::None,
            name: Some("from-snap".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        fs::read_to_string(from_snap.paths.work.join("state.txt")).unwrap(),
        "snapshot spawn payload\n"
    );
    assert!(from_snap.workspace.head_snapshot_id.is_some());
    assert_eq!(
        mgr.store()
            .db()
            .get_snapshot(from_snap.workspace.head_snapshot_id.as_deref().unwrap())
            .unwrap()
            .unwrap()
            .parent_snap_id
            .as_deref(),
        Some(ck.snapshot.snap_id.as_str())
    );

    // open_default honors AETHERFS_HOME.
    static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = HOME_LOCK.lock().unwrap();
    let custom_home_dir = tmp.path().join("custom-default-home");
    unsafe { std::env::set_var("AETHERFS_HOME", &custom_home_dir) };
    let def_mgr = WorkspaceManager::open_default().expect("open_default via AETHERFS_HOME");
    unsafe { std::env::remove_var("AETHERFS_HOME") };
    assert_eq!(def_mgr.home().root(), custom_home_dir.canonicalize().unwrap());
    assert_eq!(def_mgr.list_workspaces().unwrap().len(), 0);

    // Apply on dehydrated workspace refuses with WORKSPACE_DEHYDRATED (exit 3).
    mgr.dehydrate(&ws.workspace.ws_id).unwrap();
    let app_err = mgr
        .apply(ApplyRequest {
            ws_id: ws.workspace.ws_id.clone(),
            target_dir: Some(tmp.path().join("nowhere")),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(app_err.exit_code(), 3);
    assert_eq!(app_err.error_code(), "WORKSPACE_DEHYDRATED");

    assert!(env_rec.env_id.starts_with("env-"));
}

#[test]
fn test_10_default_name_from_source_basename_and_empty_uses_ws_id() {
    let (tmp, _home, mgr) = setup();

    // 1. Dir spawn without name -> basename `adc-cross-domain`.
    let dir_parent = tmp.path().join("adc-cross-domain");
    fs::create_dir_all(&dir_parent).unwrap();
    fs::write(dir_parent.join("README.md"), b"# multi dir\n").unwrap();
    let ws_dir = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: dir_parent.clone() },
            name: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws_dir.workspace.name, "adc-cross-domain");
    assert_eq!(ws_dir.workspace.mode, "generic");

    // Whitespace-only name falls back to basename as well.
    let ws_ws_name = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: dir_parent.clone() },
            name: Some("   ".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws_ws_name.workspace.name, "adc-cross-domain");

    // 2. Git spawn without name -> repo basename.
    let git_repo = tmp.path().join("my-cool-repo");
    init_git_repo(&git_repo);
    let ws_git = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git { repo_path: git_repo, rev: None },
            name: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws_git.workspace.name, "my-cool-repo");

    // 3. Empty spawn -> ws_id.
    let ws_empty = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            name: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws_empty.workspace.name, ws_empty.workspace.ws_id);

    // 4. Snapshot spawn without name -> inherits parent name.
    let ck = mgr.checkpoint(&ws_dir.workspace.ws_id, Some("snap".into())).unwrap();
    let ws_snap = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Snapshot { snap_id: ck.snapshot.snap_id },
            name: None,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws_snap.workspace.name, "adc-cross-domain");
}

#[test]
fn test_11_dir_auto_detects_single_root_git_repo() {
    let (tmp, _home, mgr) = setup();
    let repo = tmp.path().join("auto-git-proj");
    let head_oid = init_git_repo(&repo);

    let ws_from_git = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git { repo_path: repo.clone(), rev: None },
            ..Default::default()
        })
        .unwrap();
    let ws_from_dir = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: repo.clone() },
            ..Default::default()
        })
        .unwrap();

    assert_eq!(ws_from_dir.workspace.mode, "git");
    assert_eq!(ws_from_git.workspace.mode, "git");
    assert_eq!(ws_from_dir.workspace.base_commit, Some(head_oid.clone()));
    assert_eq!(ws_from_dir.workspace.base_commit, ws_from_git.workspace.base_commit);
    assert_eq!(ws_from_dir.workspace.origin_git_dir, ws_from_git.workspace.origin_git_dir);
    assert_eq!(ws_from_dir.workspace.origin_path, ws_from_git.workspace.origin_path);
    assert_eq!(ws_from_dir.workspace.name, "auto-git-proj");
    assert!(ws_from_dir.paths.work.join(".git").is_dir());
    assert!(ws_from_dir.git_base_key.is_some());
    assert_eq!(ws_from_dir.git_base_key, ws_from_git.git_base_key);

    // Committing inside work/ does not affect origin.
    fs::write(ws_from_dir.paths.work.join("dir_mode_commit.txt"), b"hi").unwrap();
    git(&ws_from_dir.paths.work, &["add", "-A"]);
    git(&ws_from_dir.paths.work, &["commit", "-m", "dir auto git commit"]);
    assert!(!repo.join("dir_mode_commit.txt").exists());
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head_oid);
}

fn init_subrepo(path: &Path, tag: &str) {
    fs::create_dir_all(path).unwrap();
    git(path, &["init", "-b", "main"]);
    git(path, &["config", "user.name", "Multi Repo"]);
    git(path, &["config", "user.email", "multi@example.com"]);
    fs::write(path.join("code.txt"), format!("initial content for {tag}\n").as_bytes()).unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-m", &format!("init {tag}")]);
}

#[test]
fn test_12_multi_repo_spawn_detail_checkpoint_rollback_apply() {
    use std::os::unix::fs::MetadataExt;

    let (tmp, _home, mgr) = setup();
    let parent = tmp.path().join("cross-domain-suite");
    fs::create_dir_all(parent.join("docs")).unwrap();
    fs::write(parent.join("docs/guide.md"), b"# cross domain guide\n").unwrap();
    fs::write(parent.join("README.md"), b"# three repos parent\n").unwrap();
    init_subrepo(&parent.join("repo-a"), "repo-a");
    init_subrepo(&parent.join("repo-b"), "repo-b");
    init_subrepo(&parent.join("repo-c"), "repo-c");

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: parent.clone() },
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;
    assert_eq!(ws.workspace.mode, "generic");
    assert_eq!(ws.workspace.name, "cross-domain-suite");

    for repo_name in ["repo-a", "repo-b", "repo-c"] {
        let live_git = ws.paths.work.join(repo_name).join(".git");
        let origin_git = parent.join(repo_name).join(".git");
        assert!(live_git.is_dir(), "{live_git:?} must be cloned");
        assert_ne!(
            fs::metadata(&live_git).unwrap().ino(),
            fs::metadata(&origin_git).unwrap().ino(),
            ".git directories must be independent inodes"
        );
    }

    // workspace_detail reports all 3 sub-repos.
    let detail = mgr.workspace_detail(ws_id).unwrap();
    assert_eq!(detail.git_repos.len(), 3);
    assert_eq!(
        detail.git_repos.iter().map(|r| r.rel_path.as_str()).collect::<Vec<_>>(),
        vec!["repo-a", "repo-b", "repo-c"]
    );
    for r in &detail.git_repos {
        assert!(r.has_origin_counterpart);
        assert_eq!(r.branch.as_deref(), Some("main"));
        assert!(!r.dirty);
        assert!(r.head_short.is_some());
    }

    // Edit files, checkpoint, and verify no nested .git entries were snapshotted.
    fs::write(ws.paths.work.join("repo-a/code.txt"), b"v2 uncommitted in repo-a\n").unwrap();
    fs::write(ws.paths.work.join("docs/guide.md"), b"# updated guide\n").unwrap();
    let repo_a_saved_head = git(&ws.paths.work.join("repo-a"), &["rev-parse", "HEAD"]);
    let ck1 = mgr.checkpoint(ws_id, Some("multi ckpt 1".into())).unwrap();
    let entries = mgr.store().db().list_snapshot_entries(&ck1.snapshot.snap_id, None).unwrap();
    assert!(entries.iter().all(|e| !e.rel_path.split('/').any(|seg| seg == ".git")));
    assert!(entries.iter().any(|e| e.rel_path == "repo-a/code.txt"));
    assert!(entries.iter().any(|e| e.rel_path == "docs/guide.md"));

    // Destructive edits: commit inside repo-a (moves HEAD), delete repo-b file, delete repo-c files.
    fs::write(ws.paths.work.join("repo-a/code.txt"), b"committed after ckpt1\n").unwrap();
    git(&ws.paths.work.join("repo-a"), &["add", "-A"]);
    git(&ws.paths.work.join("repo-a"), &["commit", "-m", "destructive commit"]);
    assert_ne!(git(&ws.paths.work.join("repo-a"), &["rev-parse", "HEAD"]), repo_a_saved_head);
    fs::remove_file(ws.paths.work.join("repo-b/code.txt")).unwrap();
    aetherfs_apfs::remove_tree_force(&ws.paths.work.join("repo-c")).unwrap();

    let rb = mgr.rollback(ws_id, &ck1.snapshot.snap_id).unwrap();
    assert_eq!(rb.restored_snapshot_id, ck1.snapshot.snap_id);

    assert_eq!(
        fs::read_to_string(ws.paths.work.join("repo-a/code.txt")).unwrap(),
        "v2 uncommitted in repo-a\n"
    );
    assert_eq!(
        fs::read_to_string(ws.paths.work.join("repo-b/code.txt")).unwrap(),
        "initial content for repo-b\n"
    );
    assert_eq!(
        fs::read_to_string(ws.paths.work.join("repo-c/code.txt")).unwrap(),
        "initial content for repo-c\n"
    );
    assert_eq!(
        fs::read_to_string(ws.paths.work.join("docs/guide.md")).unwrap(),
        "# updated guide\n"
    );

    // Restore each repository as it was when the checkpoint was created.
    for repo_name in ["repo-a", "repo-b", "repo-c"] {
        assert!(ws.paths.work.join(repo_name).join(".git").is_dir(), "{repo_name}/.git must survive");
        let head = git(&ws.paths.work.join(repo_name), &["rev-parse", "HEAD"]);
        assert_eq!(head.len(), 40);
    }
    assert_eq!(
        git(&ws.paths.work.join("repo-a"), &["rev-parse", "HEAD"]),
        repo_a_saved_head
    );

    // Multi-repo Git apply: commit in repo-a and repo-c, leave repo-b untouched.
    fs::write(ws.paths.work.join("repo-a/code.txt"), b"committed change A\n").unwrap();
    git(&ws.paths.work.join("repo-a"), &["add", "-A"]);
    git(&ws.paths.work.join("repo-a"), &["commit", "-m", "change A"]);

    fs::write(ws.paths.work.join("repo-c/code.txt"), b"committed change C\n").unwrap();
    git(&ws.paths.work.join("repo-c"), &["add", "-A"]);
    git(&ws.paths.work.join("repo-c"), &["commit", "-m", "change C"]);

    // Dirty origin/repo-a working tree file (must never be overwritten by apply).
    let dirty_origin_a = b"DIRTY UNCOMMITTED ORIGIN A FILE - DO NOT TOUCH\n";
    fs::write(parent.join("repo-a/code.txt"), dirty_origin_a).unwrap();
    let expected_branch = format!("aetherfs/{ws_id}");
    let branch_ref = format!("refs/heads/{expected_branch}");

    let dry = mgr.apply(ApplyRequest {
        ws_id: ws_id.clone(),
        dry_run: true,
        ..Default::default()
    }).unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.repo_results.len(), 3);
    for r in &dry.repo_results {
        match r.rel_path.as_str() {
            "repo-a" | "repo-c" => {
                assert!(r.commits_ahead >= 1, "{} should have commits ahead: {r:?}", r.rel_path);
                assert!(r.skipped_reason.is_none());
                assert!(!r.applied);
            }
            "repo-b" => {
                assert_eq!(r.commits_ahead, 0);
                assert_eq!(r.skipped_reason.as_deref(), Some("no new commits"));
                assert!(!r.applied);
            }
            other => panic!("unexpected repo {other}"),
        }
    }

    let check_ref_exists = |repo_rel: &str| -> bool {
        Command::new("git")
            .current_dir(parent.join(repo_rel))
            .args(["show-ref", "--verify", "--quiet", &branch_ref])
            .status()
            .unwrap()
            .success()
    };
    assert!(!check_ref_exists("repo-a"));
    assert!(!check_ref_exists("repo-b"));
    assert!(!check_ref_exists("repo-c"));

    // Raw mutable apply without dry-run is refused with DELIVERY_CONFIRM_REQUIRED.
    let raw_err = mgr.apply(ApplyRequest {
        ws_id: ws_id.clone(),
        dry_run: false,
        ..Default::default()
    }).unwrap_err();
    assert_eq!(raw_err.error_code(), "DELIVERY_CONFIRM_REQUIRED");
    assert_eq!(raw_err.exit_code(), 3);
    assert!(!check_ref_exists("repo-a"));
    assert!(!check_ref_exists("repo-c"));

    // Full delivery flow: freeze A + C, preview plan, confirm -> branches point to exact frozen candidates.
    let delivery = mgr.delivery_create(DeliveryCreateRequest {
        ws_id: ws_id.clone(),
        title: "test_12 multi".into(),
        summary: None,
        evidence: Vec::new(),
        commit_message: None,
        branch: Some(expected_branch.clone()),
    }).unwrap();
    let dplan = mgr.apply_delivery_dry_run(DeliveryApplyDryRunRequest {
        delivery_id: delivery.delivery.delivery_id.clone(),
        branch: Some(expected_branch.clone()),
        target_dir: None,
    }).unwrap();
    assert!(dplan.confirmable, "conflicts: {:?}", dplan.conflicts);
    assert_eq!(dplan.plan_id.is_some(), true);
    let dres = mgr.apply_delivery_confirm(
        &delivery.delivery.delivery_id,
        dplan.plan_id.as_deref().unwrap(),
    ).unwrap();
    let applied = ApplyReport {
        ws_id: ws_id.clone(),
        mode: "git".into(),
        dry_run: false,
        applied: dres.applied,
        branch: Some(expected_branch.clone()),
        commit_oid: None,
        ahead_commits: dres.ahead_commits,
        changed_files: dres.changed_files,
        files: dres.files,
        conflicts: dres.conflicts,
        patch_path: None,
        event_id: dres.event_id,
        summary: dres.summary,
        repo_results: dres.repo_results,
    };
    assert!(applied.applied);
    assert_eq!(applied.repo_results.len(), 2);

    assert_eq!(
        git(&parent.join("repo-a"), &["rev-parse", &branch_ref]),
        delivery.repos.iter().find(|r| r.rel_path == "repo-a").unwrap().candidate_commit
    );
    assert_eq!(
        git(&parent.join("repo-c"), &["rev-parse", &branch_ref]),
        delivery.repos.iter().find(|r| r.rel_path == "repo-c").unwrap().candidate_commit
    );
    assert!(!check_ref_exists("repo-b"), "repo-b with 0 commits ahead must be skipped");
    assert_eq!(fs::read(parent.join("repo-a/code.txt")).unwrap(), dirty_origin_a);

    // INDEX.md lists Git sub-repos cleanly and apply event recorded.
    let index_md = fs::read_to_string(&ws.paths.index_md).unwrap();
    assert!(index_md.contains("## Git Repositories"));
    assert!(index_md.contains("repo-a"));
    assert!(index_md.contains("repo-b"));
    assert!(index_md.contains("repo-c"));
    assert!(!mgr.workspace_detail(ws_id).unwrap().apply_events.is_empty());
}

#[test]
fn test_13_multi_repo_fork_dehydrate_rehydrate_and_discovery_filters() {
    let (tmp, _home, mgr) = setup();
    let parent = tmp.path().join("multi-lifecycle");
    fs::create_dir_all(parent.join("node_modules/ignored-pkg")).unwrap();
    init_subrepo(&parent.join("svc-x"), "svc-x");
    init_subrepo(&parent.join("svc-y"), "svc-y");
    // Put a fake git dir inside node_modules to ensure discovery skips it.
    fs::create_dir_all(parent.join("node_modules/ignored-pkg/.git")).unwrap();

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: parent.clone() },
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;
    let detail = mgr.workspace_detail(ws_id).unwrap();
    assert_eq!(
        detail.git_repos.iter().map(|r| r.rel_path.as_str()).collect::<Vec<_>>(),
        vec!["svc-x", "svc-y"]
    );

    let ck = mgr.checkpoint(ws_id, Some("ck".into())).unwrap();

    // Fork preserves nested .git dirs.
    let forked = mgr.fork(&ck.snapshot.snap_id, None, BTreeMap::new()).unwrap();
    assert_eq!(forked.workspace.name, format!("{}-fork", ws.workspace.name));
    assert!(forked.paths.work.join("svc-x/.git").is_dir());
    assert!(forked.paths.work.join("svc-y/.git").is_dir());
    assert_eq!(git(&forked.paths.work.join("svc-x"), &["rev-parse", "HEAD"]).len(), 40);

    // Nested repositories must return after a cold restore.
    mgr.dehydrate(ws_id).unwrap();
    let dehyd_detail = mgr.workspace_detail(ws_id).unwrap();
    assert!(dehyd_detail.git_repos.is_empty());
    assert!(!ws.paths.work.exists());

    let re_ws = mgr.rehydrate(ws_id).unwrap();
    assert_eq!(re_ws.state, "active");
    assert!(ws.paths.work.join("svc-x/.git").is_dir(), "rehydrate restores svc-x/.git");
    assert!(ws.paths.work.join("svc-y/.git").is_dir(), "rehydrate restores svc-y/.git");
    assert_eq!(git(&ws.paths.work.join("svc-x"), &["rev-parse", "HEAD"]).len(), 40);
    assert_eq!(mgr.workspace_detail(ws_id).unwrap().git_repos.len(), 2);
}

#[test]
fn test_14_standard_scaffold_non_destructive_and_git_unpolluted() {
    let (_tmp, _home, mgr) = setup();

    // Empty spawn gets standard layout by default.
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            name: Some("scaffold-demo".into()),
            ..Default::default()
        })
        .unwrap();
    for sub in ["inputs", "docs", "repos", "artifacts", "scratch"] {
        assert!(ws.paths.work.join(sub).is_dir(), "missing scaffold dir {sub}");
    }
    assert!(ws.paths.artifacts_dir.is_dir());
    assert_eq!(ws.paths.artifacts_dir, ws.paths.work.join("artifacts"));
    assert_eq!(ws.paths.outputs_dir, ws.paths.outputs);

    let agents = fs::read_to_string(ws.paths.work.join("AGENTS.md")).unwrap();
    assert!(agents.contains("inputs/"));
    assert!(agents.contains("scratch/"));
    assert!(agents.contains("artifacts/"));
    assert!(agents.contains("STATUS.md"));

    let status_md = fs::read_to_string(ws.paths.work.join("STATUS.md")).unwrap();
    assert!(status_md.contains("当前目标"));
    assert!(status_md.contains("进度"));
    assert!(status_md.contains("涉及仓库与分支"));
    assert!(status_md.contains("阻塞与下一步"));

    // Non-destructive: overwriting AGENTS.md by user is never overwritten by scaffold.
    fs::write(ws.paths.work.join("AGENTS.md"), b"CUSTOM USER RULES - KEEP ME\n").unwrap();
    ensure_standard_workspace_layout(&ws.paths.work, "other-name").unwrap();
    assert_eq!(
        fs::read_to_string(ws.paths.work.join("AGENTS.md")).unwrap(),
        "CUSTOM USER RULES - KEEP ME\n"
    );

    // no_scaffold = true leaves work/ completely empty for Empty source.
    let raw_ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            no_scaffold: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(fs::read_dir(&raw_ws.paths.work).unwrap().count(), 0);

    // Non-Git Dir source with existing custom AGENTS.md is preserved.
    let tmp_src = tempfile::tempdir().unwrap();
    fs::write(tmp_src.path().join("AGENTS.md"), b"ORIGINAL DIR AGENTS\n").unwrap();
    let dir_ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: tmp_src.path().to_path_buf() },
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir_ws.paths.work.join("AGENTS.md")).unwrap(),
        "ORIGINAL DIR AGENTS\n"
    );
    assert!(dir_ws.paths.work.join("STATUS.md").is_file());
    assert!(dir_ws.paths.work.join("inputs").is_dir());

    // Single root Git repo is NEVER polluted by scaffold files.
    let git_repo_dir = tempfile::tempdir().unwrap();
    init_git_repo(git_repo_dir.path());
    let git_ws1 = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git { repo_path: git_repo_dir.path().to_path_buf(), rev: None },
            ..Default::default()
        })
        .unwrap();
    assert!(!git_ws1.paths.work.join("AGENTS.md").exists());
    assert!(!git_ws1.paths.work.join("STATUS.md").exists());
    assert!(!git_ws1.paths.work.join("inputs").exists());
    assert_eq!(git(&git_ws1.paths.work, &["status", "--porcelain"]), "");

    let git_ws2 = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: git_repo_dir.path().to_path_buf() },
            ..Default::default()
        })
        .unwrap();
    assert_eq!(git_ws2.workspace.mode, "git");
    assert!(!git_ws2.paths.work.join("AGENTS.md").exists());
    assert_eq!(git(&git_ws2.paths.work, &["status", "--porcelain"]), "");

    // Sandbox config exposes AETHERFS_ARTIFACTS env var pointing to work/artifacts.
    let cfg = mgr
        .build_sandbox_config(&ws.workspace.ws_id, AgentProfile::Generic, true, true)
        .unwrap();
    assert_eq!(
        cfg.extra_env.get("AETHERFS_ARTIFACTS"),
        Some(&ws.paths.artifacts_dir.to_string_lossy().into_owned())
    );
}


#[test]
fn test_15_scratch_excluded_from_checkpoint_and_diff_and_restored_empty() {
    let (tmp, _home, mgr) = setup();
    let src = tmp.path().join("scratch-src");
    fs::create_dir_all(src.join("docs")).unwrap();
    fs::write(src.join("docs/keep.md"), b"real doc v1\n").unwrap();

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: src },
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;

    fs::create_dir_all(ws.paths.work.join("scratch/sub")).unwrap();
    fs::write(ws.paths.work.join("scratch/draft.md"), b"draft v1\n").unwrap();
    fs::write(ws.paths.work.join("scratch/sub/tmp.txt"), b"temp bytes\n").unwrap();

    let ck1 = mgr.checkpoint(ws_id, Some("ck1".into())).unwrap();
    let entries1 = mgr.store().db().list_snapshot_entries(&ck1.snapshot.snap_id, None).unwrap();
    assert!(entries1.iter().all(|e| e.rel_path != "scratch" && !e.rel_path.starts_with("scratch/")));
    assert!(entries1.iter().any(|e| e.rel_path == "docs/keep.md"));

    // Modifying scratch only produces zero new blobs in checkpoint.
    fs::write(ws.paths.work.join("scratch/draft.md"), b"draft v2 changed!\n").unwrap();
    let ck_scratch = mgr.checkpoint(ws_id, Some("scratch only".into())).unwrap();
    assert_eq!(ck_scratch.new_blobs, 0, "scratch edits must not create new CAS blobs");

    // diff ignores top-level scratch/ changes but reports docs/keep.md.
    fs::write(ws.paths.work.join("docs/keep.md"), b"real doc v2\n").unwrap();
    fs::write(ws.paths.work.join("scratch/new_file.txt"), b"new scratch\n").unwrap();
    let diff = mgr.diff(ws_id, None, None).unwrap();
    assert!(diff.files.iter().any(|f| f.rel_path == "docs/keep.md"));
    assert!(diff.files.iter().all(|f| f.rel_path != "scratch" && !f.rel_path.starts_with("scratch/")));

    // Nested foo/scratch is NOT skipped (only exact top-level work/scratch).
    fs::create_dir_all(ws.paths.work.join("docs/scratch")).unwrap();
    fs::write(ws.paths.work.join("docs/scratch/nested.txt"), b"nested scratch kept\n").unwrap();
    let ck_nested = mgr.checkpoint(ws_id, Some("nested scratch".into())).unwrap();
    let entries_n = mgr.store().db().list_snapshot_entries(&ck_nested.snapshot.snap_id, None).unwrap();
    assert!(entries_n.iter().any(|e| e.rel_path == "docs/scratch/nested.txt"));

    // rollback to ck1 recreates empty scratch/ cleanly.
    aetherfs_apfs::remove_tree_force(&ws.paths.work.join("scratch")).unwrap();
    mgr.rollback(ws_id, &ck1.snapshot.snap_id).unwrap();
    assert!(ws.paths.work.join("scratch").is_dir());
    assert_eq!(fs::read_dir(ws.paths.work.join("scratch")).unwrap().count(), 0);

    // dehydrate -> rehydrate also keeps scratch/ present.
    mgr.dehydrate(ws_id).unwrap();
    mgr.rehydrate(ws_id).unwrap();
    assert!(ws.paths.work.join("scratch").is_dir());
}

#[test]
fn test_16_artifacts_unified_publish_and_apply_target() {
    let (tmp, _home, mgr) = setup();
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;
    assert!(ws.paths.artifacts_dir.is_dir());

    fs::write(ws.paths.artifacts_dir.join("report.md"), b"artifact report v1\n").unwrap();
    fs::write(ws.paths.outputs.join("report.md"), b"legacy output report\n").unwrap();
    fs::write(ws.paths.outputs.join("legacy-only.md"), b"legacy only\n").unwrap();
    fs::create_dir_all(ws.paths.artifacts_dir.join("sub")).unwrap();
    fs::write(ws.paths.artifacts_dir.join("sub/data.json"), b"{\"ok\":true}\n").unwrap();

    // Resolution priority: work/artifacts first, prefix normalization, fallback to outputs.
    assert_eq!(
        mgr.resolve_deliverable_path(ws_id, "report.md").unwrap(),
        ws.paths.artifacts_dir.join("report.md").canonicalize().unwrap()
    );
    assert_eq!(
        mgr.resolve_deliverable_path(ws_id, "artifacts/report.md").unwrap(),
        ws.paths.artifacts_dir.join("report.md").canonicalize().unwrap()
    );
    assert_eq!(
        mgr.resolve_deliverable_path(ws_id, "legacy-only.md").unwrap(),
        ws.paths.outputs.join("legacy-only.md").canonicalize().unwrap()
    );

    let a1 = mgr
        .publish(PublishRequest {
            ws_id: ws_id.into(),
            rel_path: "report.md".into(),
            title: Some("Report".into()),
            kind: None,
            summary: None,
        })
        .unwrap();
    assert_eq!(a1.rel_path, "report.md");
    assert_eq!(
        mgr.store().read_blob_bytes(a1.blob_hash.as_deref().unwrap()).unwrap(),
        b"artifact report v1\n"
    );

    // Passing `artifacts/report.md` normalizes to the same rel_path `report.md` (upsert).
    let a1b = mgr
        .publish(PublishRequest {
            ws_id: ws_id.into(),
            rel_path: "artifacts/report.md".into(),
            title: Some("Report v2".into()),
            kind: None,
            summary: None,
        })
        .unwrap();
    assert_eq!(a1.artifact_id, a1b.artifact_id);
    assert_eq!(a1b.rel_path, "report.md");

    let a_legacy = mgr
        .publish(PublishRequest {
            ws_id: ws_id.into(),
            rel_path: "legacy-only.md".into(),
            title: Some("Legacy".into()),
            kind: None,
            summary: None,
        })
        .unwrap();
    assert_eq!(a_legacy.rel_path, "legacy-only.md");

    // Strict PATH_ESCAPE on traversal, absolute paths, and escaping symlinks in BOTH roots.
    for bad in ["../AGENTS.md", "/etc/passwd", "artifacts/../../secret"] {
        let err = mgr
            .publish(PublishRequest {
                ws_id: ws_id.into(),
                rel_path: bad.into(),
                title: None,
                kind: None,
                summary: None,
            })
            .unwrap_err();
        assert_eq!(err.error_code(), "PATH_ESCAPE");
        assert_eq!(err.exit_code(), 3);
        assert!(mgr.resolve_deliverable_path(ws_id, bad).is_err());
    }

    let outside = tmp.path().join("outside-secret.txt");
    fs::write(&outside, b"secret outside\n").unwrap();
    symlink(&outside, ws.paths.artifacts_dir.join("evil_art")).unwrap();
    symlink(&outside, ws.paths.outputs.join("evil_out")).unwrap();
    for evil in ["evil_art", "evil_out"] {
        let err = mgr
            .publish(PublishRequest {
                ws_id: ws_id.into(),
                rel_path: evil.into(),
                title: None,
                kind: None,
                summary: None,
            })
            .unwrap_err();
        assert_eq!(err.error_code(), "PATH_ESCAPE");
    }

    // list_deliverable_files merges with work/artifacts winning duplicates.
    let files = mgr.list_deliverable_files(ws_id).unwrap();
    assert_eq!(files.iter().filter(|f| f.rel_path == "report.md").count(), 1);
    let rep_info = files.iter().find(|f| f.rel_path == "report.md").unwrap();
    assert_eq!(rep_info.source_dir, "artifacts");
    assert!(rep_info.published);
    assert!(files.iter().any(|f| f.rel_path == "legacy-only.md" && f.source_dir == "outputs"));

    // Once published, editing a draft cannot change the approved bytes.
    fs::write(ws.paths.artifacts_dir.join("report.md"), b"draft v2").unwrap();
    let live = mgr.list_deliverable_files(ws_id).unwrap();
    assert!(!live.iter().find(|a| a.rel_path == "report.md").unwrap().published);
    let target = tmp.path().join("deliver-dest");
    let d1 = mgr.delivery_create(DeliveryCreateRequest {
        ws_id: ws_id.into(),
        title: "v1 artifacts".into(),
        summary: None,
        evidence: Vec::new(),
        commit_message: None,
        branch: None,
    }).unwrap();
    let p1 = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: d1.delivery.delivery_id.clone(),
            branch: None,
            target_dir: Some(target.clone()),
        })
        .unwrap();
    assert!(p1.confirmable, "conflicts: {:?}", p1.conflicts);
    let rep = mgr
        .apply_delivery_confirm(&d1.delivery.delivery_id, p1.plan_id.as_deref().unwrap())
        .unwrap();
    assert!(rep.applied);
    assert_eq!(
        fs::read_to_string(target.join("report.md")).unwrap(),
        "artifact report v1\n"
    );
    assert_eq!(
        fs::read_to_string(target.join("legacy-only.md")).unwrap(),
        "legacy only\n"
    );
    assert!(!target.join("sub/data.json").exists(), "unpublished draft leaked");
    remove_all_files_in(&ws.paths.artifacts_dir);
    remove_all_files_in(&ws.paths.outputs);
    let target2 = tmp.path().join("after-removal");
    let p2 = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: d1.delivery.delivery_id.clone(),
            branch: None,
            target_dir: Some(target2.clone()),
        })
        .unwrap();
    mgr.apply_delivery_confirm(&d1.delivery.delivery_id, p2.plan_id.as_deref().unwrap())
        .unwrap();
    assert_eq!(fs::read(target2.join("report.md")).unwrap(), b"artifact report v1\n");
}

fn remove_all_files_in(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() && !fs::symlink_metadata(&p).unwrap().file_type().is_symlink() {
            aetherfs_apfs::remove_tree_force(&p).unwrap();
        } else {
            fs::remove_file(&p).unwrap();
        }
    }
}

#[test]
fn test_17_code_view_dual_mode_and_readonly_materialization() {

    let (tmp, home, mgr) = setup();
    let parent = tmp.path().join("code-view-parent");
    fs::create_dir_all(&parent).unwrap();

    // repo-a inside repos/ with tracked files to modify and delete.
    let repo_a = parent.join("repos/repo-a");
    fs::create_dir_all(repo_a.join("src")).unwrap();
    fs::create_dir_all(repo_a.join("node_modules/junk")).unwrap();
    git(&repo_a, &["init", "-b", "main"]);
    git(&repo_a, &["config", "user.name", "CV Test"]);
    git(&repo_a, &["config", "user.email", "cv@test.local"]);
    fs::write(repo_a.join(".gitignore"), b"node_modules/\n").unwrap();
    fs::write(repo_a.join("src/lib.rs"), b"fn a() {}\n").unwrap();
    fs::write(repo_a.join("deleted.rs"), b"old code line1\nold code line2\n").unwrap();
    fs::write(repo_a.join("node_modules/junk/skip.js"), b"ignored junk").unwrap();
    git(&repo_a, &["add", "-A"]);
    git(&repo_a, &["commit", "-m", "init repo-a"]);

    // repo-b inside repos/.
    let repo_b = parent.join("repos/repo-b");
    fs::create_dir_all(&repo_b).unwrap();
    git(&repo_b, &["init", "-b", "main"]);
    git(&repo_b, &["config", "user.name", "CV Test"]);
    git(&repo_b, &["config", "user.email", "cv@test.local"]);
    fs::write(repo_b.join("main.py"), b"print('hi')\n").unwrap();
    git(&repo_b, &["add", "-A"]);
    git(&repo_b, &["commit", "-m", "init repo-b"]);

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: parent.clone() },
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;
    let work = &ws.paths.work;

    // Create M, A, D changes inside workspace sub-repos.
    fs::write(work.join("repos/repo-a/src/lib.rs"), b"fn a() {}\nfn changed() {}\n").unwrap();
    fs::write(work.join("repos/repo-b/new_feature.py"), b"x = 1\ny = 2\n").unwrap();
    fs::remove_file(work.join("repos/repo-a/deleted.rs")).unwrap();
    // Ignored node_modules file must never appear in code view.
    fs::create_dir_all(work.join("repos/repo-a/node_modules/junk")).unwrap();
    fs::write(work.join("repos/repo-a/node_modules/junk/skip.js"), b"changed junk").unwrap();
    // Plain non-Git file directly in work/repos/.
    fs::write(work.join("repos/plain_note.txt"), b"plain note\n").unwrap();

    let tree_all = mgr.code_view_tree(ws_id, false).unwrap();
    assert_eq!(tree_all.root_kind, "multi-repo");
    assert_eq!(tree_all.changed_files, 3, "expected M + A + D = 3 changed: {tree_all:?}");
    assert_eq!(tree_all.repos.len(), 2);
    assert_eq!(tree_all.repos[0].rel_path, "repos/repo-a");
    assert_eq!(tree_all.repos[1].rel_path, "repos/repo-b");

    let paths_in_tree: Vec<&str> = tree_all.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(paths_in_tree.contains(&"repo-a/src/lib.rs"));
    assert!(paths_in_tree.contains(&"repo-b/new_feature.py"));
    assert!(paths_in_tree.contains(&"repo-a/deleted.rs"));
    assert!(paths_in_tree.contains(&"plain_note.txt"));
    assert!(paths_in_tree.iter().all(|p| !p.split('/').any(|seg| seg == ".git" || seg == "node_modules")));

    // repo_rel must be exact path relative to work/.
    let e_lib = tree_all.entries.iter().find(|e| e.path == "repo-a/src/lib.rs").unwrap();
    assert_eq!(e_lib.repo_rel.as_deref(), Some("repos/repo-a/src/lib.rs"));
    assert_eq!(e_lib.language, "rs");
    assert_eq!(e_lib.change_status.as_deref(), Some("M"));
    let e_del = tree_all.entries.iter().find(|e| e.path == "repo-a/deleted.rs").unwrap();
    assert_eq!(e_del.change_status.as_deref(), Some("D"));
    assert_eq!(e_del.size_bytes, 0);

    // changed_only = true filters to exactly the 3 changes.
    let tree_changed = mgr.code_view_tree(ws_id, true).unwrap();
    assert_eq!(tree_changed.changed_files, 3);
    assert_eq!(tree_changed.total_files, 3);
    let cp: Vec<&str> = tree_changed.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(cp.contains(&"repo-a/deleted.rs"));
    assert!(cp.contains(&"repo-a/src/lib.rs"));
    assert!(cp.contains(&"repo-b/new_feature.py"));

    // code_view_file for modified file (resolves work/repos/<view_path>) returns text + baseline diff.
    let f_lib = mgr.code_view_file(ws_id, "repo-a/src/lib.rs").unwrap();
    assert!(f_lib.content.as_deref().unwrap().contains("fn changed()"));
    assert!(!f_lib.is_binary);
    assert!(!f_lib.truncated);
    assert_eq!(f_lib.language, "rs");
    assert_eq!(f_lib.change_status.as_deref(), Some("M"));
    assert_eq!(f_lib.line_count, 2);
    assert_eq!(f_lib.added_lines, 1);
    assert_eq!(f_lib.removed_lines, 0);
    let hunks = f_lib.diff_hunks.as_ref().unwrap();
    assert!(!hunks.is_empty());
    assert!(hunks[0].lines.iter().any(|l| l.contains("+fn changed()")));
    assert!(PathBuf::from(&f_lib.abs_path).ends_with("work/repos/repo-a/src/lib.rs"));

    // Untracked added file shows all `+` lines.
    let f_new = mgr.code_view_file(ws_id, "repo-b/new_feature.py").unwrap();
    assert_eq!(f_new.change_status.as_deref(), Some("A"));
    assert_eq!(f_new.added_lines, 2);
    assert_eq!(f_new.removed_lines, 0);
    assert_eq!(f_new.language, "py");

    // Deleted file shows all `-` lines.
    let f_del = mgr.code_view_file(ws_id, "repo-a/deleted.rs").unwrap();
    assert_eq!(f_del.change_status.as_deref(), Some("D"));
    assert_eq!(f_del.added_lines, 0);
    assert_eq!(f_del.removed_lines, 2);
    assert!(f_del.content.is_none());
    assert!(f_del.diff_hunks.as_ref().unwrap().iter().flat_map(|h| &h.lines).any(|l| l == "-old code line1"));

    // Plain file inside work/repos/ resolves cleanly.
    let f_plain = mgr.code_view_file(ws_id, "plain_note.txt").unwrap();
    assert_eq!(f_plain.content.as_deref(), Some("plain note\n"));
    assert_eq!(f_plain.change_status, None);

    // Strict path escape & .git component rejection in code_view_file.
    for bad in ["../Cargo.toml", "/etc/passwd", "repo-a/.git/config", ".git/config"] {
        let err = mgr.code_view_file(ws_id, bad).unwrap_err();
        assert_eq!(err.error_code(), "PATH_ESCAPE", "expected PATH_ESCAPE for {bad}");
        assert_eq!(err.exit_code(), 3);
    }

    // materialize_code_view_readonly -> <home>/views/<ws_id>-code with 0o444 clones and zero junk.
    let mv1 = mgr.materialize_code_view_readonly(ws_id).unwrap();
    assert_eq!(mv1.ws_id, ws_id.as_str());
    assert_eq!(mv1.path, home.views_dir().join(format!("{ws_id}-code")));
    assert_eq!(mv1.file_count, tree_all.entries.iter().filter(|e| e.change_status.as_deref() != Some("D")).count());
    assert!(mv1.path.join(".READONLY_CODE_VIEW").is_file());

    let view_lib = mv1.path.join("repo-a/src/lib.rs");
    assert!(view_lib.is_file());
    assert_eq!(
        fs::read_to_string(&view_lib).unwrap(),
        "fn a() {}\nfn changed() {}\n"
    );
    assert_eq!(fs::metadata(&view_lib).unwrap().permissions().mode() & 0o777, 0o444);
    // Read-only write fails.
    assert!(fs::write(&view_lib, b"cannot overwrite readonly").is_err());
    assert!(!mv1.path.join("repo-a/deleted.rs").exists());

    // No .git, node_modules, scratch, or scaffold clutter anywhere in materialized view.
    for entry in walkdir::WalkDir::new(&mv1.path).into_iter().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        assert_ne!(name, ".git");
        assert_ne!(name, "node_modules");
        assert_ne!(name, "AGENTS.md");
        assert_ne!(name, "STATUS.md");
        assert_ne!(name, "scratch");
    }

    // Re-materializing atomically refreshes cleanly.
    let mv2 = mgr.materialize_code_view_readonly(ws_id).unwrap();
    assert_eq!(mv1, mv2);

    // Case 1 (single root Git repo) and Case 3 (plain workspace) root_kind checks.
    let git_repo_dir = tmp.path().join("single-cv-repo");
    init_git_repo(&git_repo_dir);
    let ws_single = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git { repo_path: git_repo_dir, rev: None },
            ..Default::default()
        })
        .unwrap();
    let t_single = mgr.code_view_tree(&ws_single.workspace.ws_id, false).unwrap();
    assert_eq!(t_single.root_kind, "single-git");
    assert!(t_single.entries.iter().any(|e| e.path == "tracked.txt"));
    assert!(t_single.entries.iter().all(|e| !e.path.split('/').any(|seg| seg == ".git")));

    let t_plain = mgr.code_view_tree(&raw_plain_id(&mgr), false).unwrap();
    assert_eq!(t_plain.root_kind, "plain");
    assert!(t_plain.entries.iter().any(|e| e.path == "AGENTS.md"));
    assert!(t_plain.entries.iter().all(|e| !e.path.starts_with("scratch")));
}

fn raw_plain_id(mgr: &WorkspaceManager) -> String {
    let ws = mgr.spawn(SpawnRequest { source: SpawnSource::Empty, ..Default::default() }).unwrap();
    fs::write(ws.paths.work.join("scratch/scratch.txt"), b"draft").unwrap();
    ws.workspace.ws_id
}
