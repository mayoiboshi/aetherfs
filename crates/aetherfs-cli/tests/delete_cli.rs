use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_afs")
}

fn afs(home: &Path, args: &[&str]) -> Output {
    let mut full = vec!["--home", home.to_str().unwrap()];
    full.extend_from_slice(args);
    Command::new(bin())
        .args(&full)
        .env("AETHERFS_HOME", home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .output()
        .expect("run afs")
}

fn afs_json(home: &Path, args: &[&str]) -> Value {
    let mut full = args.to_vec();
    full.push("--json");
    let out = afs(home, &full);
    assert!(
        out.status.success(),
        "afs {:?} failed: stdout={} stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON")
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git");
    assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(path: &Path) -> String {
    fs::create_dir_all(path).unwrap();
    git(path, &["init", "-b", "main"]);
    git(path, &["config", "user.name", "CLI Test"]);
    git(path, &["config", "user.email", "cli@test.local"]);
    fs::write(path.join("README.md"), b"# original readme\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-m", "init"]);
    git(path, &["rev-parse", "HEAD"])
}

#[test]
fn cli_remove_dirty_refusal_force_and_project_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let home: PathBuf = tmp.path().join("home");
    let origin = tmp.path().join("origin");
    let origin_head = init_repo(&origin);

    // 1. Dirty workspace refuses `afs remove` with exit 3 and removes with --force (and `rm` alias).
    let spawned = afs_json(
        &home,
        &["spawn", "--git", origin.to_str().unwrap(), "--name", "cli-remove-me"],
    );
    let ws_id = spawned["workspace"]["ws_id"].as_str().unwrap().to_string();
    let ws_root = PathBuf::from(spawned["paths"]["root"].as_str().unwrap());
    let work = PathBuf::from(spawned["paths"]["work"].as_str().unwrap());
    fs::write(work.join("README.md"), b"dirty change in workspace\n").unwrap();

    let dirty = afs(&home, &["remove", "--ws", &ws_id, "--json-errors"]);
    assert_eq!(dirty.status.code(), Some(3), "stdout={}", String::from_utf8_lossy(&dirty.stdout));
    let err_json: Value = serde_json::from_slice(&dirty.stdout).unwrap();
    assert_eq!(err_json["error"]["code"], "WORKSPACE_HAS_UNSAVED_CHANGES");
    assert!(ws_root.is_dir(), "refused delete leaves workspace copy intact");
    assert_eq!(fs::read_to_string(origin.join("README.md")).unwrap(), "# original readme\n");

    let removed = afs_json(&home, &["rm", "--ws", &ws_id, "--force"]);
    assert_eq!(removed["ws_id"], ws_id);
    assert_eq!(removed["removed_dir"], true);
    assert!(!ws_root.exists(), "forced remove deletes workspace copy");
    assert_eq!(fs::read_to_string(origin.join("README.md")).unwrap(), "# original readme\n");
    assert_eq!(git(&origin, &["rev-parse", "HEAD"]), origin_head);

    // 2. `afs project delete` default detaches workspaces without deleting them.
    let proj = afs_json(&home, &["project", "create", "Keep Children", "--no-default-ws"]);
    let pid = proj["project"]["project_id"].as_str().unwrap().to_string();
    let w_child = afs_json(
        &home,
        &["spawn", "--git", origin.to_str().unwrap(), "--project", &pid],
    );
    let child_id = w_child["workspace"]["ws_id"].as_str().unwrap().to_string();
    let child_root = PathBuf::from(w_child["paths"]["root"].as_str().unwrap());

    let proj_deleted = afs_json(&home, &["project", "rm", &pid]);
    assert_eq!(proj_deleted["project_id"], pid);
    assert_eq!(proj_deleted["deleted_workspaces"].as_array().unwrap().len(), 0);
    assert_eq!(proj_deleted["detached_workspaces"].as_array().unwrap().len(), 1);
    assert!(child_root.is_dir(), "detach keeps child workspace dir");
    assert_eq!(
        afs_json(&home, &["status", "--ws", &child_id])["workspace"]["project_id"],
        Value::Null
    );

    // 3. `afs project delete --delete-workspaces` cascades into child copies, origin untouched.
    let proj2 = afs_json(&home, &["project", "create", "Cascade Children", "--no-default-ws"]);
    let pid2 = proj2["project"]["project_id"].as_str().unwrap().to_string();
    let w_c1 = afs_json(
        &home,
        &["spawn", "--git", origin.to_str().unwrap(), "--project", &pid2],
    );
    let w_c2 = afs_json(
        &home,
        &["spawn", "--git", origin.to_str().unwrap(), "--project", &pid2],
    );
    let c1_root = PathBuf::from(w_c1["paths"]["root"].as_str().unwrap());
    let c2_root = PathBuf::from(w_c2["paths"]["root"].as_str().unwrap());

    fs::write(c1_root.join("work/local-note"), "draft").unwrap();
    let detach = afs_json(&home, &["project", "delete", &pid2, "--dry-run"]);
    assert!(detach.get("confirmation").is_none());
    assert_eq!(detach["can_delete_directly"], true);
    assert_eq!(detach["requires_force"], false);
    assert_eq!(detach["detached_workspaces"].as_array().unwrap().len(), 2);
    let batch = afs_json(
        &home,
        &[
            "project",
            "delete",
            &pid2,
            "--dry-run",
            "--delete-workspaces",
        ],
    );
    assert_eq!(batch["can_delete_directly"], false);
    assert_eq!(batch["requires_force"], true);
    assert_eq!(batch["confirmation"].as_str().unwrap().len(), 64);
    let casc = afs_json(
        &home,
        &["project", "delete", &pid2, "--delete-workspaces", "--force"],
    );
    assert_eq!(casc["deleted_workspaces"].as_array().unwrap().len(), 2);
    assert!(!c1_root.exists());
    assert!(!c2_root.exists());
    assert_eq!(fs::read_to_string(origin.join("README.md")).unwrap(), "# original readme\n");
    assert_eq!(git(&origin, &["rev-parse", "HEAD"]), origin_head);
}

#[test]
fn repair_reports_unresolved_errors_to_people_and_scripts() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("local");
    afs_json(&home, &["spawn", "--name", "fixture"]);
    fs::write(home.join("journals/unfinished.json"), b"{").unwrap();
    let out = afs(&home, &["repair", "--json"]);
    assert_eq!(out.status.code(), Some(3));
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!data["errors"].as_array().unwrap().is_empty());
    for args in [
        vec!["repair", "--json-errors"],
        vec!["repair", "--json", "--json-errors"],
    ] {
        let receipt = afs(&home, &args);
        assert_eq!(receipt.status.code(), Some(3));
        let body: Value = serde_json::from_slice(&receipt.stdout).unwrap();
        assert_eq!(body["error"]["code"], "REPAIR_INCOMPLETE");
        assert_eq!(body["exit_code"], 3);
        assert!(!body["errors"].as_array().unwrap().is_empty());
    }
    let human = afs(&home, &["repair"]);
    assert_eq!(human.status.code(), Some(3));
    let human = String::from_utf8_lossy(&human.stdout);
    assert!(
        human.contains("Repair incomplete") && human.contains("unfinished.json"),
        "{human}"
    );
}
