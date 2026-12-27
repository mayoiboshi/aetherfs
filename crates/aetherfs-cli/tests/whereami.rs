use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

fn afs(home: &Path, cwd: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_afs"));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("AETHERFS_") {
            c.env_remove(key);
        }
    }
    c.current_dir(cwd)
        .env("HOME", home.parent().unwrap())
        .env("AETHERFS_HOME", home)
        .args(["--json", "--json-errors"]);
    c
}
fn result(c: &mut Command, code: i32) -> Value {
    let o = c.output().unwrap();
    assert_eq!(o.status.code(), Some(code), "{o:?}");
    serde_json::from_slice(&o.stdout).expect("JSON output")
}
fn new(home: &Path) -> (String, std::path::PathBuf) {
    let created = result(
        afs(home, home.parent().unwrap()).args(["spawn", "--name", "Task"]),
        0,
    );
    (
        created["workspace"]["ws_id"].as_str().unwrap().into(),
        created["paths"]["work"].as_str().unwrap().into(),
    )
}
fn refuse(c: &mut Command) {
    assert_eq!(result(c, 3)["error"]["code"], "WORKSPACE_MISMATCH");
}

#[test]
fn ordinary_directory_never_initializes_or_guesses_a_workspace() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("new home");
    let out = result(afs(&home, t.path()).arg("whereami"), 0);
    assert_eq!(out["inside"], false);
    assert!(out["ws_id"].is_null() && !home.exists());
    let (id, work) = new(&home);
    for outside in [
        t.path(),
        work.parent().unwrap(),
        &work.parent().unwrap().join("outputs"),
        &home.join("links"),
    ] {
        assert_eq!(
            result(afs(&home, outside).arg("whereami"), 0)["inside"],
            false
        );
        refuse(afs(&home, outside).args(["whereami", "--expect", &id]));
    }
    let fake = home.join("workspaces/ws-missing/work");
    fs::create_dir_all(&fake).unwrap();
    assert_eq!(
        result(afs(&home, &fake).arg("whereami"), 1)["error"]["code"],
        "NOT_FOUND"
    );
}

#[test]
fn resolves_alias_subdirectories_and_project_without_reading_work_trees() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let p = result(
        afs(&home, t.path()).args(["project", "create", "My Project"]),
        0,
    );
    let id = p["project"]["default_ws_id"].as_str().unwrap();
    let work = home
        .join("workspaces")
        .join(id)
        .join("work")
        .canonicalize()
        .unwrap();
    let sub = work.join("repos/中文 path");
    fs::create_dir(&sub).unwrap();
    let alias = t.path().join("快捷入口");
    symlink(&sub, &alias).unwrap();
    let home_alias = t.path().join("via");
    symlink(&home, &home_alias).unwrap();
    let snap = result(
        afs(&home, &work).args(["checkpoint", "--ws", id, "-m", "baseline"]),
        0,
    );
    let blocked = work.join("inputs");
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0)).unwrap();
    let res = result(
        afs(&home_alias, &alias).args(["whereami", "--expect", id]),
        0,
    );
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(res["inside"], true);
    assert_eq!(res["ws_id"], id);
    assert_eq!(res["relative_path"], "repos/中文 path");
    assert_eq!(res["work_dir"], work.to_str().unwrap());
    assert_eq!(res["project_id"], p["project"]["project_id"]);
    assert_eq!(res["project_name"], "My Project");
    assert_eq!(res["head_snapshot_id"], snap["snapshot"]["snap_id"]);
    assert_eq!(res["managed_writer_active"], false);
    assert_eq!(res["managed"], false);
    assert_eq!(
        result(
            afs(t.path(), &work)
                .arg("--home")
                .arg(&home)
                .arg("whereami"),
            0
        )["relative_path"],
        "."
    );
}

#[test]
fn resume_checks_the_real_location_and_does_not_follow_stale_hints() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let (a, first) = new(&home);
    let (b, second) = new(&home);
    let via = first.join("to-other");
    symlink(&second, &via).unwrap();
    assert_eq!(result(afs(&home, &via).arg("whereami"), 0)["ws_id"], b);
    refuse(afs(&home, &via).args(["whereami", "--expect", &a]));
    refuse(afs(&home, &second).env("AETHERFS_WS", &a).arg("whereami"));
    refuse(
        afs(&home, &second)
            .env("AETHERFS_WORK", &first)
            .arg("whereami"),
    );
    refuse(
        afs(&home, &second)
            .env("AETHERFS_MANAGED", "1")
            .arg("whereami"),
    );
    refuse(
        afs(&home, &first)
            .env("AETHERFS_WS", &a)
            .args(["whereami", "--ws", &b]),
    );
    assert_eq!(result(afs(&home, &first).arg("whereami"), 0)["ws_id"], a);
    let external = t.path().join("external");
    fs::create_dir(&external).unwrap();
    let shortcut = first.join("inputs/mounted");
    symlink(external, &shortcut).unwrap();
    refuse(afs(&home, &shortcut).args(["whereami", "--expect", &a]));
}

#[test]
fn managed_identity_is_pinned_and_does_not_disclose_credentials() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let (a, work) = new(&home);
    let (b, other) = new(&home);
    let cli = env!("CARGO_BIN_EXE_afs");
    let run = |script: &str, code: i32| {
        let data = result(
            afs(&home, &work).args([
                "run",
                "--ws",
                &a,
                "--isolated-home",
                "--",
                "/bin/sh",
                "-c",
                script,
                "test",
                cli,
                &a,
                &b,
                other.to_str().unwrap(),
            ]),
            code,
        );
        assert_eq!(data["exit_code"], code);
        serde_json::from_str::<Value>(data["stdout"].as_str().unwrap()).unwrap()
    };
    let inside = run(r#"cd repos && "$1" --json-errors whereami --expect "$2" --json"#, 0);
    assert_eq!(inside["managed"], true);
    assert_eq!(inside["managed_writer_active"], true);
    assert_eq!(inside["ws_id"], a);
    assert_eq!(inside["relative_path"], "repos");
    assert!(inside.get("token").is_none() && inside.get("session_id").is_none());
    for script in [
        r#""$1" --json-errors whereami --expect "$3" --json"#,
        r#"cd "$4" && "$1" --json-errors whereami --json"#,
        r#"AETHERFS_WS="$3" "$1" --json-errors whereami --json"#,
    ] {
        assert_eq!(run(script, 3)["error"]["code"], "WORKSPACE_MISMATCH");
    }
}
