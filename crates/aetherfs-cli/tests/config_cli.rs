use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_afs")
}

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    shortcuts_a: PathBuf,
    shortcuts_b: PathBuf,
    fixtures: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let shortcuts_a = tmp.path().join("shortcuts-a");
        let shortcuts_b = tmp.path().join("shortcuts-b");
        let fixtures = tmp.path().join("fixtures");
        fs::create_dir_all(&fixtures).unwrap();
        Self {
            _tmp: tmp,
            home,
            shortcuts_a,
            shortcuts_b,
            fixtures,
        }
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

    fn run_json(&self, args: &[&str]) -> serde_json::Value {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "afs {:?} failed: {}\nstdout: {}",
            args,
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        serde_json::from_slice(&out.stdout).expect("json stdout")
    }

    fn spawn_dir(&self, name: &str) -> String {
        let src = self.fixtures.join(name);
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("README.md"), name).unwrap();
        let v = self.run_json(&["spawn", "--from", src.to_str().unwrap(), "--name", name, "--json"]);
        v["workspace"]["ws_id"].as_str().unwrap().to_string()
    }
}

fn link_target(dir: &Path) -> PathBuf {
    fs::read_link(dir.join("cfg-ws")).expect("symlink exists")
}

#[test]
fn config_show_set_unset_persists_and_migrates_symlinks() {
    let fx = Fixture::new();
    let ws_id = fx.spawn_dir("cfg-ws");
    let expected_work = fx
        .home
        .canonicalize()
        .unwrap()
        .join("workspaces")
        .join(&ws_id)
        .join("work");

    // Default `afs config --json` behaves like `afs config show`.
    let default_show = fx.run_json(&["config", "--json"]);
    assert_eq!(
        default_show["home"],
        serde_json::json!(fx.home.canonicalize().unwrap())
    );
    assert_eq!(default_show["shortcuts_dir"], serde_json::Value::Null);
    assert_eq!(default_show["effective_shortcuts_dir"], serde_json::Value::Null);
    assert_eq!(default_show["env_override"], serde_json::json!(false));
    assert!(default_show["config_path"].is_string());
    assert!(default_show.get("default_shortcuts_dir").is_some());

    // Set dir A -> symlinks created in A and persisted in config.json.
    let set_a = fx.run_json(&[
        "config",
        "set",
        "shortcuts-dir",
        fx.shortcuts_a.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(set_a["shortcuts_dir"], serde_json::json!(fx.shortcuts_a));
    assert_eq!(set_a["effective_shortcuts_dir"], serde_json::json!(fx.shortcuts_a));
    assert_eq!(link_target(&fx.shortcuts_a), expected_work);
    assert!(fx.home.join("config.json").is_file());

    let show_a = fx.run_json(&["config", "show", "--json"]);
    assert_eq!(show_a["shortcuts_dir"], serde_json::json!(fx.shortcuts_a));
    assert_eq!(show_a["effective_shortcuts_dir"], serde_json::json!(fx.shortcuts_a));

    // Switch A -> B -> symlinks move cleanly.
    fs::write(fx.shortcuts_a.join("personal.txt"), b"untouched").unwrap();
    let set_b = fx.run_json(&[
        "config",
        "set",
        "shortcuts_dir",
        fx.shortcuts_b.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(set_b["shortcuts_dir"], serde_json::json!(fx.shortcuts_b));
    assert!(fs::symlink_metadata(fx.shortcuts_a.join("cfg-ws")).is_err());
    assert_eq!(fs::read(fx.shortcuts_a.join("personal.txt")).unwrap(), b"untouched");
    assert_eq!(link_target(&fx.shortcuts_b), expected_work);

    // Unset -> falls back to no external shortcuts for isolated home.
    let unset = fx.run_json(&["config", "unset", "shortcuts-dir", "--json"]);
    assert_eq!(unset["shortcuts_dir"], serde_json::Value::Null);
    assert_eq!(unset["effective_shortcuts_dir"], serde_json::Value::Null);
    assert!(fs::symlink_metadata(fx.shortcuts_b.join("cfg-ws")).is_err());
    assert_eq!(
        fs::read_link(fx.home.join("links/cfg-ws")).unwrap(),
        expected_work
    );

    // Invalid key exits non-zero with usage error code 2.
    let bad_key = fx.run(&["config", "set", "unknown-key", "foo", "--json"]);
    assert!(!bad_key.status.success());
    assert_eq!(bad_key.status.code(), Some(2));
}
