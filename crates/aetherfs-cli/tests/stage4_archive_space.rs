use std::fs;
use std::path::Path;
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

fn afs_ok(home: &Path, args: &[&str]) -> String {
    let out = afs(home, args);
    assert!(
        out.status.success(),
        "afs {:?} failed: stdout={} stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn afs_json(home: &Path, args: &[&str]) -> Value {
    let mut full = args.to_vec();
    full.push("--json");
    let text = afs_ok(home, &full);
    serde_json::from_str(&text).expect("valid JSON output")
}

#[test]
fn cli_stage4_repair_migrate_legacy_flag_and_status_ledger() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("afs-home");

    let spawn = afs_json(&home, &["spawn", "--name", "cli-s4-generic"]);
    let ws_id = spawn["workspace"]["ws_id"].as_str().unwrap().to_string();
    let work = spawn["paths"]["work"].as_str().unwrap().to_string();

    fs::write(Path::new(&work).join("a.txt"), b"hello v1").unwrap();
    let ck1 = afs_json(&home, &["checkpoint", "--ws", &ws_id, "-m", "ck1"]);
    let snap1 = ck1["snapshot"]["snap_id"].as_str().unwrap().to_string();

    // Simulate a legacy file-only snapshot.
    let mgr = aetherfs_workspace::WorkspaceManager::open(
        aetherfs_cas::AetherHome::open(home.clone()).unwrap(),
    ).unwrap();
    mgr.store().db().connection().execute(
        "DELETE FROM snapshot_git WHERE snap_id = ?1", [&snap1],
    ).unwrap();

    // Default `afs repair` is non-destructive but surfaces legacy snapshot IDs.
    let rep = afs_json(&home, &["repair"]);
    let legacy = rep["legacy_snapshots"].as_array().expect("legacy_snapshots array");
    assert_eq!(legacy.len(), 1);
    assert!(legacy[0].as_str().unwrap().contains(&snap1));
    assert!(!rep["warnings"].as_array().unwrap().is_empty());
    assert!(!mgr.store().db().has_snapshot_git(&snap1).unwrap(), "default repair must not migrate");

    // Human repair output mentions legacy snapshots.
    let human_repair = afs_ok(&home, &["repair"]);
    assert!(human_repair.contains("legacy snapshots remaining: 1"));

    // Keep the old files readable and record a fresh checkpoint of today's state.
    let rep2 = afs_json(&home, &["repair", "--migrate-legacy"]);
    assert_eq!(rep2["legacy_snapshots"].as_array().unwrap().len(), 1);
    assert!(!mgr.store().db().has_snapshot_git(&snap1).unwrap());

    // Global status (JSON and human) includes honest space accounting.
    let status = afs_json(&home, &["status"]);
    let sa = &status["space_accounting"];
    assert!(sa["estimated_physical_footprint_bytes"].as_u64().is_some());
    assert!(sa["cas_allocated_bytes"].as_u64().is_some());
    assert!(sa["note"].as_str().unwrap().contains("NOT zero total disk usage"));
    let human_status = afs_ok(&home, &["status"]);
    assert!(human_status.contains("Honest space ledger"));
    assert!(human_status.contains("estimated physical footprint"));

    let ws_detail = afs_json(&home, &["status", "--ws", &ws_id]);
    assert!(ws_detail["health"]["status"].is_string());
    assert!(ws_detail["snapshot_meta"].as_array().unwrap().iter().any(|s| s["complete"] == Value::Bool(true)));
    assert!(ws_detail["space_accounting"]["logical_bytes"].as_u64().unwrap() > 0);
    let human_ws = afs_ok(&home, &["status", "--ws", &ws_id]);
    assert!(human_ws.contains("health:"));
    assert!(human_ws.contains("cow_shared="));
}

#[test]
fn cli_stage4_rehydrate_external_files_refused_with_exit_3() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("afs-home");
    let spawn = afs_json(&home, &["spawn", "--name", "cli-s4-dehyd"]);
    let ws_id = spawn["workspace"]["ws_id"].as_str().unwrap().to_string();
    let root = spawn["paths"]["root"].as_str().unwrap().to_string();
    fs::write(Path::new(&root).join("work/keep.txt"), b"keep me").unwrap();

    afs_ok(&home, &["dehydrate", "--ws", &ws_id]);
    let work_dir = Path::new(&root).join("work");
    fs::create_dir_all(&work_dir).unwrap();
    fs::write(work_dir.join("stranger"), b"external").unwrap();

    let out = afs(&home, &["rehydrate", "--ws", &ws_id, "--json-errors"]);
    assert_eq!(out.status.code(), Some(3), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let receipt: Value = serde_json::from_slice(&out.stdout).expect("json error receipt");
    assert_eq!(receipt["error"]["code"], "EXTERNAL_FILES_DETECTED");
    assert_eq!(
        receipt["error"]["recovery"],
        "Inspect or move external files in work/ or outputs/ before rehydrating."
    );
    assert_eq!(fs::read(work_dir.join("stranger")).unwrap(), b"external");
}

#[test]
fn opt_in_build_cache_skips_only_regenerable_outputs() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("cache-home");
    let ws = afs_json(&home, &["spawn"]);
    let id = ws["workspace"]["ws_id"].as_str().unwrap();
    let work = std::path::Path::new(ws["paths"]["work"].as_str().unwrap());
    let command = r#"mkdir -p "$CARGO_TARGET_DIR" target && echo cached > "$CARGO_TARGET_DIR/generated" && echo kept > target/source"#;
    let result: Value = serde_json::from_str(&afs_ok(
        &home,
        &[
            "--json",
            "run",
            "--ws",
            id,
            "--build-cache",
            "--",
            "/bin/sh",
            "-c",
            command,
        ],
    ))
    .unwrap();
    assert_eq!(result["exit_code"], 0);
    let cache = work
        .parent()
        .unwrap()
        .join("tmp/build-cache/cargo/generated");
    assert!(cache.exists());
    let summary = afs_json(&home, &["status", "--quick"]);
    assert_eq!(summary["workspace_count"], 1);
    assert!(summary.get("space_accounting").is_none());
    afs_json(&home, &["dehydrate", "--ws", id]);
    assert!(!cache.exists());
    afs_json(&home, &["rehydrate", "--ws", id]);
    assert!(work.join("target/source").exists());
}
