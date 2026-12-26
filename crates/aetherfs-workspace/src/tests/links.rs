use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use aetherfs_cas::WorkspaceRecord;

use crate::links::{
    AetherConfig, config_path, expand_tilde, external_shortcuts_dir, find_workspace_shortcut,
    read_config, reconcile_all_links, remove_workspace_link, sanitize_link_name, set_shortcuts_dir,
    sync_workspace_link, write_config,
};
use super::setup;

static SHORTCUT_ENV_LOCK: Mutex<()> = Mutex::new(());

struct ShortcutEnvGuard {
    _lock: Option<MutexGuard<'static, ()>>,
    prev: Option<std::ffi::OsString>,
}

impl ShortcutEnvGuard {
    fn set(path: &Path) -> Self {
        let lock = SHORTCUT_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Self::with_lock(Some(path), lock)
    }

    fn clear() -> Self {
        let lock = SHORTCUT_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Self::with_lock(None, lock)
    }

    fn with_lock(path: Option<&Path>, lock: MutexGuard<'static, ()>) -> Self {
        let prev = std::env::var_os("AETHERFS_SHORTCUTS_DIR");
        unsafe {
            match path {
                Some(p) => std::env::set_var("AETHERFS_SHORTCUTS_DIR", p),
                None => std::env::remove_var("AETHERFS_SHORTCUTS_DIR"),
            }
        }
        Self {
            _lock: Some(lock),
            prev,
        }
    }

}

impl Drop for ShortcutEnvGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(val) => unsafe { std::env::set_var("AETHERFS_SHORTCUTS_DIR", val) },
            None => unsafe { std::env::remove_var("AETHERFS_SHORTCUTS_DIR") },
        }
    }
}

fn make_ws(ws_id: &str, name: &str, state: &str) -> WorkspaceRecord {
    WorkspaceRecord {
        ws_id: ws_id.to_string(),
        name: name.to_string(),
        mode: "git".into(),
        state: state.into(),
        origin_path: String::new(),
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
    }
}

#[test]
fn sanitize_names_are_safe_and_bounded() {
    assert_eq!(sanitize_link_name("  hello/world\n\tfoo  ", "ws-1"), "hello-world-foo");
    assert_eq!(sanitize_link_name(".hidden.", "ws-abc"), "hidden");
    assert_eq!(sanitize_link_name("a--b---c", "ws-abc"), "a-b-c");
    assert_eq!(sanitize_link_name("..///", "ws-fallback"), "ws-fallback");
    assert_eq!(sanitize_link_name("   ", "ws-blank"), "ws-blank");

    let long_cn = "中文".repeat(100);
    let out = sanitize_link_name(&long_cn, "ws-cn");
    assert_eq!(out.chars().count(), 64);
    assert!(out.chars().all(|c| c != '/'));
}

#[test]
fn external_shortcuts_dir_only_enables_for_explicit_or_default_home() {
    let _guard = SHORTCUT_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe { std::env::remove_var("AETHERFS_SHORTCUTS_DIR") };
    let tmp = tempfile::tempdir().unwrap();
    let home = aetherfs_cas::AetherHome::open(tmp.path().join("custom-home")).unwrap();
    assert_eq!(external_shortcuts_dir(&home), None);
}

#[test]
fn sync_remove_and_reconcile_links_lifecycle() {
    let (tmp, home, _mgr) = setup();
    let ext_dir = tmp.path().join("external-shortcuts");
    let _env = ShortcutEnvGuard::set(&ext_dir);

    let ws1 = make_ws("ws-111111", "my proj", "active");
    let ws2 = make_ws("ws-222222", "my proj", "active");
    for ws in [&ws1, &ws2] {
        let work = home.workspaces_dir().join(&ws.ws_id).join("work");
        fs::create_dir_all(&work).unwrap();
    }

    let link1 = sync_workspace_link(&home, &ws1).expect("sync ws1 link");
    assert_eq!(link1, ext_dir.join("my proj"));
    assert_eq!(fs::read_link(&link1).unwrap(), home.workspaces_dir().join("ws-111111/work"));
    let internal1 = home.root().join("links/my proj");
    assert!(internal1.symlink_metadata().unwrap().file_type().is_symlink());
    assert_eq!(find_workspace_shortcut(&home, &ws1).unwrap(), link1);

    // Duplicate name gets suffixed candidate without clobbering ws1.
    let link2 = sync_workspace_link(&home, &ws2).expect("sync ws2 link");
    assert_eq!(link2, ext_dir.join("my proj-222222"));
    assert_eq!(fs::read_link(&link1).unwrap(), home.workspaces_dir().join("ws-111111/work"));
    assert_eq!(fs::read_link(&link2).unwrap(), home.workspaces_dir().join("ws-222222/work"));

    // Non-symlink user file is never overwritten.
    let ws3 = make_ws("ws-333333", "user file", "active");
    fs::create_dir_all(home.workspaces_dir().join("ws-333333/work")).unwrap();
    fs::create_dir_all(&ext_dir).unwrap();
    fs::write(ext_dir.join("user file"), b"user data").unwrap();
    let link3 = sync_workspace_link(&home, &ws3).expect("fallback link name for ws3");
    assert_ne!(link3, ext_dir.join("user file"));
    assert_eq!(fs::read(ext_dir.join("user file")).unwrap(), b"user data");

    // Dehydrated / missing work removes its link only.
    let mut ws1_dehyd = ws1.clone();
    ws1_dehyd.state = "dehydrated".into();
    assert_eq!(sync_workspace_link(&home, &ws1_dehyd), None);
    assert!(fs::symlink_metadata(&link1).is_err());
    assert!(fs::symlink_metadata(&link2).is_ok());

    // Foreign symlink and non-symlink must survive remove/reconcile.
    let foreign = ext_dir.join("foreign-link");
    symlink(tmp.path(), &foreign).unwrap();
    let mut ws2_dehyd = ws2.clone();
    ws2_dehyd.state = "dehydrated".into();
    remove_workspace_link(&home, &ws2.ws_id);
    assert!(fs::symlink_metadata(&link2).is_err());
    assert!(fs::symlink_metadata(&foreign).is_ok());
    assert!(ext_dir.join("user file").exists());

    // Reconcile brings back active ws1 and cleans orphaned symlinks into workspaces/.
    let orphan = ext_dir.join("orphan-link");
    symlink(home.workspaces_dir().join("ws-ghost/work"), &orphan).unwrap();
    let (synced, ext_ret) = reconcile_all_links(&home, std::slice::from_ref(&ws1));
    assert_eq!(synced, 1);
    assert_eq!(ext_ret, Some(ext_dir.clone()));
    assert!(ext_dir.join("my proj").symlink_metadata().is_ok());
    assert!(fs::symlink_metadata(&orphan).is_err());
    assert!(fs::symlink_metadata(&foreign).is_ok());
    assert!(ext_dir.join("user file").exists());
}

#[test]
fn workspace_detail_exposes_shortcut_path() {
    let (tmp, _home, mgr) = setup();
    let ext_dir = tmp.path().join("shortcuts-detail");
    let _env = ShortcutEnvGuard::set(&ext_dir);
    let src = tmp.path().join("src-repo");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.txt"), b"hello").unwrap();

    let spawned = mgr
        .spawn(crate::SpawnRequest {
            source: crate::SpawnSource::Dir { source_dir: src },
            name: Some("detail-shortcut".into()),
            include_local: true,
            ..Default::default()
        })
        .expect("spawn workspace");
    let detail = mgr.workspace_detail(&spawned.workspace.ws_id).unwrap();
    let shortcut = detail.shortcut_path.expect("detail has shortcut_path");
    assert_eq!(fs::read_link(&shortcut).unwrap(), spawned.paths.work);
}

#[test]
fn persisted_shortcuts_dir_migrates_and_unsets_cleanly() {
    let (tmp, home, _mgr) = setup();
    let env_guard = ShortcutEnvGuard::clear();

    assert_eq!(read_config(&home), AetherConfig::default());
    assert_eq!(external_shortcuts_dir(&home), None);

    let dir_a = tmp.path().join("shortcuts-a");
    let dir_b = tmp.path().join("shortcuts-b");
    let foreign_target = tmp.path().join("foreign-dir");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&foreign_target).unwrap();
    fs::write(dir_a.join("user-notes.txt"), b"keep me").unwrap();
    symlink(&foreign_target, dir_a.join("foreign-link")).unwrap();

    let ws = make_ws("ws-abc12345", "demo proj", "active");
    let work = home.workspaces_dir().join(&ws.ws_id).join("work");
    fs::create_dir_all(&work).unwrap();
    let workspaces = vec![ws.clone()];

    // Set dir A: config.json is written, symlink appears in A.
    let upd_a = set_shortcuts_dir(&home, Some(dir_a.clone()), &workspaces).unwrap();
    assert_eq!(upd_a.shortcuts_dir.as_deref(), Some(dir_a.as_path()));
    assert_eq!(upd_a.effective_shortcuts_dir.as_deref(), Some(dir_a.as_path()));
    assert_eq!(upd_a.previous_shortcuts_dir, None);
    assert_eq!(upd_a.synced_links, 1);
    assert_eq!(upd_a.cleaned_old_links, 0);
    assert_eq!(upd_a.config_path, config_path(&home));
    assert_eq!(
        read_config(&home),
        AetherConfig {
            shortcuts_dir: Some(dir_a.clone()),
        }
    );
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(config_path(&home)).unwrap()).unwrap();
    assert_eq!(persisted["shortcuts_dir"], serde_json::json!(dir_a.to_string_lossy()));
    assert_eq!(external_shortcuts_dir(&home), Some(dir_a.clone()));
    let link_a = dir_a.join("demo proj");
    assert_eq!(fs::read_link(&link_a).unwrap(), work);

    // Switch from A to B: only our symlinks are removed from A, user files survive.
    let upd_b = set_shortcuts_dir(&home, Some(dir_b.clone()), &workspaces).unwrap();
    assert_eq!(upd_b.previous_shortcuts_dir.as_deref(), Some(dir_a.as_path()));
    assert_eq!(upd_b.effective_shortcuts_dir.as_deref(), Some(dir_b.as_path()));
    assert_eq!(upd_b.cleaned_old_links, 1);
    assert_eq!(upd_b.synced_links, 1);
    assert!(fs::symlink_metadata(&link_a).is_err());
    assert_eq!(fs::read(dir_a.join("user-notes.txt")).unwrap(), b"keep me");
    assert_eq!(
        fs::read_link(dir_a.join("foreign-link")).unwrap(),
        foreign_target
    );
    let link_b = dir_b.join("demo proj");
    assert_eq!(fs::read_link(&link_b).unwrap(), work);

    // Env override still beats persisted config and is expanded.
    let env_target = tmp.path().join("env-override");
    unsafe { std::env::set_var("AETHERFS_SHORTCUTS_DIR", &env_target) };
    assert_eq!(external_shortcuts_dir(&home), Some(env_target.clone()));
    unsafe { std::env::remove_var("AETHERFS_SHORTCUTS_DIR") };
    assert_eq!(env_guard.prev, None);
    assert_eq!(external_shortcuts_dir(&home), Some(dir_b.clone()));

    // Unset falls back to None (isolated home) and cleans dir B's workspace links.
    let upd_unset = set_shortcuts_dir(&home, None, &workspaces).unwrap();
    assert_eq!(upd_unset.shortcuts_dir, None);
    assert_eq!(upd_unset.effective_shortcuts_dir, None);
    assert_eq!(upd_unset.previous_shortcuts_dir.as_deref(), Some(dir_b.as_path()));
    assert_eq!(upd_unset.cleaned_old_links, 1);
    assert_eq!(read_config(&home).shortcuts_dir, None);
    assert!(fs::symlink_metadata(&link_b).is_err());
    assert_eq!(external_shortcuts_dir(&home), None);
}

#[test]
fn set_shortcuts_dir_rejects_nested_relative_and_missing_config_fallback() {
    let (tmp, home, _mgr) = setup();
    let _env_guard = ShortcutEnvGuard::clear();

    for bad in [
        home.root().to_path_buf(),
        home.root().join("nested-shortcuts"),
        Path::new("relative/shortcuts").to_path_buf(),
        PathBuf::new(),
    ] {
        let err = set_shortcuts_dir(&home, Some(bad), &[]).unwrap_err();
        assert!(matches!(err, crate::WorkspaceError::UsageError(_)), "{err}");
    }
    assert!(!config_path(&home).exists());

    // Tilde expansion and corrupted config fallback to default.
    assert_eq!(expand_tilde(Path::new("~")), PathBuf::from(std::env::var_os("HOME").unwrap()));
    write_config(
        &home,
        &AetherConfig {
            shortcuts_dir: Some(tmp.path().join("ok")),
        },
    )
    .unwrap();
    assert!(read_config(&home).shortcuts_dir.is_some());
    fs::write(config_path(&home), b"{not valid json").unwrap();
    assert_eq!(read_config(&home), AetherConfig::default());
}
