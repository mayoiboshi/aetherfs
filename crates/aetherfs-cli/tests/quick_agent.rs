use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use aetherfs_cas::AetherHome;
use aetherfs_workspace::WorkspaceManager;
use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_afs")
}

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    fixtures: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let fixtures = tmp.path().join("fixtures");
        fs::create_dir_all(&fixtures).unwrap();
        Self { _tmp: tmp, home, fixtures }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut full = vec!["--home", self.home.to_str().unwrap()];
        full.extend_from_slice(args);
        Command::new(bin())
            .args(&full)
            .env_remove("AETHERFS_HOST_SOCK")
            .env_remove("AETHERFS_HOST_TOKEN")
            .env_remove("AETHERFS_WS")
            .env_remove("AETHERFS_SHORTCUTS_DIR")
            .stdin(Stdio::null())
            .output()
            .expect("run afs")
    }

    fn spawn_dir(&self, name: &str) -> String {
        let src = self.fixtures.join(name);
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("README.md"), name).unwrap();
        let out = self.run(&[
            "spawn",
            "--from",
            src.to_str().unwrap(),
            "--name",
            name,
            "--json",
        ]);
        assert!(
            out.status.success(),
            "spawn failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        v["workspace"]["ws_id"].as_str().unwrap().to_string()
    }

    fn mgr(&self) -> WorkspaceManager {
        WorkspaceManager::open(AetherHome::open(self.home.clone()).unwrap()).unwrap()
    }
}

#[test]
fn codex_and_claude_help_are_ultra_short() {
    let fx = Fixture::new();
    for cmd in ["codex", "claude", "agy", "antigravity"] {
        let out = fx.run(&[cmd, "--help"]);
        assert!(out.status.success(), "{cmd} --help must succeed");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("--ws"), "{cmd} help should document --ws: {text}");
        assert!(text.contains("--isolated-home"), "{cmd} help should document --isolated-home");
        assert!(text.contains("--allow-write"), "{cmd} help should document --allow-write");
        assert!(text.contains("[WORKSPACE]"), "{cmd} help should document optional positional WORKSPACE: {text}");
    }
}

#[test]
fn run_profile_help_lists_antigravity() {
    let fx = Fixture::new();
    let out = fx.run(&["run", "--help"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("codex|claude|antigravity|generic"), "{text}");
}

#[test]
fn resolve_quick_workspace_rules() {
    let fx = Fixture::new();
    let mgr = fx.mgr();

    let err = aetherfs_cli::commands::resolve_quick_workspace(&mgr, None).unwrap_err();
    assert!(err.to_string().contains("afs spawn --from ."), "{err}");

    let ws1 = fx.spawn_dir("alpha");
    let mgr = fx.mgr();
    let picked = aetherfs_cli::commands::resolve_quick_workspace(&mgr, None).unwrap();
    assert_eq!(picked.ws_id, ws1);
    assert_eq!(
        aetherfs_cli::commands::resolve_quick_workspace(&mgr, Some(&ws1)).unwrap().ws_id,
        ws1
    );
    assert_eq!(
        aetherfs_cli::commands::resolve_quick_workspace(&mgr, Some("ALPHA")).unwrap().ws_id,
        ws1
    );
    assert!(aetherfs_cli::commands::resolve_quick_workspace(&mgr, Some("missing-name")).is_err());

    let ws2 = fx.spawn_dir("beta");
    let mgr = fx.mgr();
    let err = aetherfs_cli::commands::resolve_quick_workspace(&mgr, None).unwrap_err();
    assert!(err.to_string().contains("afs codex"), "{err}");
    assert_eq!(
        aetherfs_cli::commands::resolve_quick_workspace(&mgr, Some("beta")).unwrap().ws_id,
        ws2
    );

    let src = fx.fixtures.join("alpha-2");
    fs::create_dir_all(&src).unwrap();
    let out = fx.run(&["spawn", "--from", src.to_str().unwrap(), "--name", "alpha"]);
    assert!(out.status.success());
    let mgr = fx.mgr();
    let err = aetherfs_cli::commands::resolve_quick_workspace(&mgr, Some("alpha")).unwrap_err();
    assert!(err.to_string().contains("multiple active workspaces"), "{err}");

    let out = fx.run(&["dehydrate", "--ws", &ws2, "--json"]);
    assert!(
        out.status.success(),
        "dehydrate failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let mgr = fx.mgr();
    let dehyd = aetherfs_cli::commands::resolve_quick_workspace(&mgr, Some(&ws2)).unwrap();
    assert_eq!(dehyd.ws_id, ws2);
    let run_out = fx.run(&["codex", &ws2]);
    assert_eq!(run_out.status.code(), Some(3));
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(combined.contains("WORKSPACE_DEHYDRATED"), "{combined}");
}

#[cfg(unix)]
#[test]
fn resolve_agent_binary_public_helper_matches_path() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let bin_dir = tmp.path().join("custom-bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let fake_agent = bin_dir.join("custom-agent-bin");
    fs::write(&fake_agent, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&fake_agent, fs::Permissions::from_mode(0o755)).unwrap();

    let old_path = std::env::var_os("PATH");
    let mut paths: Vec<PathBuf> = vec![bin_dir.clone()];
    if let Some(existing) = &old_path {
        paths.extend(std::env::split_paths(existing));
    }
    let joined = std::env::join_paths(paths).unwrap();
    unsafe { std::env::set_var("PATH", &joined) };
    let resolved = aetherfs_cli::commands::resolve_agent_binary("custom-agent-bin");
    assert_eq!(resolved, Some(fake_agent));

    let clean_path = std::env::join_paths(["/usr/bin", "/bin"]).unwrap();
    unsafe { std::env::set_var("PATH", &clean_path) };
    let codex_resolved = aetherfs_cli::commands::resolve_agent_binary("codex");
    assert!(
        codex_resolved.is_some(),
        "codex should fall back to ChatGPT.app bundled path under clean PATH"
    );

    unsafe {
        if let Some(prev) = old_path {
            std::env::set_var("PATH", prev);
        } else {
            std::env::remove_var("PATH");
        }
    }
}

#[test]
fn repair_reports_synced_links() {
    let fx = Fixture::new();
    let _ws1 = fx.spawn_dir("repair-shortcut");
    let home = fx.home.clone();
    assert!(home.join("links/repair-shortcut").symlink_metadata().is_ok());
    let out = fx.run(&["repair", "--json"]);
    assert!(
        out.status.success(),
        "repair failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v.get("synced_links").is_some(), "repair JSON has synced_links: {v}");
    assert!(v.get("shortcuts_dir").is_some(), "repair JSON has shortcuts_dir: {v}");
}
