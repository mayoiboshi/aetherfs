use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use aetherfs_apfs::measure_tree_usage;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_afs")
}

fn afs_raw(home: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .arg("--home")
        .arg(home)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("execute afs")
}

fn afs_run_json(home: &Path, args: &[&str]) -> serde_json::Value {
    let mut full: Vec<&str> = vec!["--home", home.to_str().unwrap()];
    full.extend_from_slice(args);
    if !args.contains(&"--json") {
        full.push("--json");
    }
    let out = Command::new(bin())
        .args(&full)
        .stdin(Stdio::null())
        .output()
        .expect("execute afs run");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "afs run {:?} returned non-JSON stdout ({e}): stdout={} stderr={}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn afs_json(home: &Path, args: &[&str]) -> serde_json::Value {
    let mut full = args.to_vec();
    if !args.contains(&"--json") {
        full.push("--json");
    }
    let out = afs_raw(home, &full);
    assert_eq!(
        out.status.code(),
        Some(0),
        "afs {:?} failed with {:?}: stdout={} stderr={}",
        args,
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "afs {:?} returned invalid JSON ({e}): {}",
            args,
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_git(path: &Path) -> String {
    fs::create_dir_all(path).unwrap();
    run_git(path, &["init", "-b", "main"]);
    run_git(path, &["config", "user.name", "Plan Verification"]);
    run_git(path, &["config", "user.email", "plan@aetherfs.local"]);
    fs::write(path.join("tracked.txt"), b"line1\nline2\nline3\n").unwrap();
    run_git(path, &["add", "-A"]);
    run_git(path, &["commit", "-m", "initial commit"]);
    run_git(path, &["rev-parse", "HEAD"])
}

fn file_blake3(path: &Path) -> String {
    blake3::hash(&fs::read(path).expect("read file for hashing"))
        .to_hex()
        .to_string()
}

fn find_first_blob_file(dir: &Path) -> Option<PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_first_blob_file(&p) {
                return Some(found);
            }
        } else if p.is_file() {
            return Some(p);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 1. Scale: >=52 MiB git repo, 10 concurrent spawns + env base, APFS COW savings
// ---------------------------------------------------------------------------
#[test]
fn scale_50mb_git_repo_10_concurrent_spawns_and_env_base_apfs_savings() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("aether-home");
    let repo = tmp.path().join("scale-repo");
    fs::create_dir_all(repo.join("src")).unwrap();

    init_git(&repo);
    fs::write(repo.join(".gitignore"), b"node_modules/\ntarget/\n.venv/\n").unwrap();
    fs::write(
        repo.join("pnpm-lock.yaml"),
        b"lockfileVersion: '9.0'\nsettings:\n  autoInstallPeers: true\n",
    )
    .unwrap();

    // 54 x 1 MiB tracked files (~54 MiB, comfortably >= 52 MiB).
    let file_count = 54usize;
    let one_mib = 1024 * 1024;
    let mut block = vec![0u8; 64 * 1024];
    for f in 0..file_count {
        for (i, b) in block.iter_mut().enumerate() {
            *b = ((i * 31 + f * 17) % 251) as u8;
        }
        let mut buf = Vec::with_capacity(one_mib);
        for _ in 0..16 {
            buf.extend_from_slice(&block);
        }
        fs::write(repo.join(format!("src/data_{f:02}.bin")), &buf).unwrap();
    }

    // Ignored node_modules tree (~8 MiB across 40 package files).
    for p in 0..40usize {
        let pkg_dir = repo.join(format!("node_modules/pkg-{p:02}"));
        fs::create_dir_all(&pkg_dir).unwrap();
        let content = format!("// package {p}\n").repeat(16 * 1024);
        fs::write(pkg_dir.join("index.js"), content.as_bytes()).unwrap();
    }

    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-m", "add 54 MiB tracked files, lockfile, gitignore"]);
    let commit_oid = run_git(&repo, &["rev-parse", "HEAD"]);

    let repo_porcelain_before = run_git(&repo, &["status", "--porcelain"]);

    // Build lockfile env base (do NOT pre-warm git_base so concurrent spawns race fairly).
    let env_rec = afs_json(&home, &["env", "build", "--dir", repo.to_str().unwrap()]);
    let built_env_id = env_rec["env_id"].as_str().unwrap().to_string();

    // Concurrently spawn 10 workspaces via 10 real `afs` OS processes in scoped threads.
    let barrier = Arc::new(Barrier::new(10));
    let repo_str = repo.to_str().unwrap().to_string();
    let results: Vec<serde_json::Value> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..10)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let home = home.clone();
                let repo_str = repo_str.clone();
                s.spawn(move || {
                    barrier.wait();
                    afs_json(
                        &home,
                        &[
                            "spawn",
                            "--git",
                            &repo_str,
                            "--env",
                            "auto",
                            "--json",
                        ],
                    )
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut work_dirs = Vec::new();
    let mut ws_ids = Vec::new();
    for r in &results {
        let ws_id = r["workspace"]["ws_id"].as_str().unwrap().to_string();
        let env_id = r["workspace"]["env_id"]
            .as_str()
            .unwrap_or_else(|| panic!("workspace {ws_id} did not auto-mount env base: {r}"));
        assert_eq!(env_id, built_env_id);
        let work = PathBuf::from(r["paths"]["work"].as_str().unwrap());
        assert!(work.join("node_modules/pkg-00/index.js").is_file());
        assert!(work.join("src/data_00.bin").is_file());
        work_dirs.push(work);
        ws_ids.push(ws_id);
    }

    // All 10 spawned from a single clean git_base (only 1 git_bases entry should exist).
    let bases = afs_json(&home, &["status"]);
    assert_eq!(bases["workspace_count"], serde_json::json!(10));

    let mut total_logical: u64 = 0;
    let mut total_private: u64 = 0;
    let mut total_allocated: u64 = 0;
    let mut total_saved: u64 = 0;
    for w in &work_dirs {
        let u = measure_tree_usage(w).expect("measure work tree");
        assert!(u.logical_bytes >= 52 * 1024 * 1024);
        total_logical += u.logical_bytes;
        total_private += u.private_bytes.expect("APFS private bytes unavailable; cannot verify COW savings");
        total_allocated += u.allocated_bytes;
        total_saved += u.saved_bytes.unwrap_or(0);
    }

    let mib = 1024.0 * 1024.0;
    println!(
        "[APFS SCALE] 10 workspaces: logical = {} bytes ({:.2} MiB), allocated = {} bytes ({:.2} MiB), private = {} bytes ({:.4} MiB), saved = {:.2} MiB, private/logical = {:.6}%",
        total_logical,
        total_logical as f64 / mib,
        total_allocated,
        total_allocated as f64 / mib,
        total_private,
        total_private as f64 / mib,
        total_saved as f64 / mib,
        (total_private as f64 * 100.0) / total_logical as f64
    );

    assert!(
        total_logical >= 500 * 1024 * 1024,
        "total logical across 10 workspaces must be >= 500 MiB, got {total_logical}"
    );
    assert!(
        total_private < total_logical * 15 / 100,
        "sum of private_bytes ({total_private}) must be < 15% of total logical ({total_logical})"
    );

    // Origin repository worktree untouched by all 10 concurrent spawns.
    assert_eq!(run_git(&repo, &["rev-parse", "HEAD"]), commit_oid);
    assert_eq!(run_git(&repo, &["status", "--porcelain"]), repo_porcelain_before);

    // Dehydrate all 10 workspaces -> work/ removed.
    for ws_id in &ws_ids {
        let d = afs_json(&home, &["dehydrate", "--ws", ws_id]);
        assert_eq!(d["state"], "dehydrated");
    }
    let mut remaining_logical_after_dehyd: u64 = 0;
    for w in &work_dirs {
        assert!(!w.exists(), "work/ should be removed after dehydrate: {}", w.display());
        if let Some(parent) = w.parent() {
            if let Ok(u) = measure_tree_usage(parent) {
                remaining_logical_after_dehyd += u.logical_bytes;
            }
        }
    }
    println!(
        "[APFS SCALE] After dehydrate: remaining logical across 10 workspace roots = {:.2} MiB",
        remaining_logical_after_dehyd as f64 / mib
    );

    let gc_res = afs_json(&home, &["gc", "--apply"]);
    assert_eq!(gc_res["dry_run"], false);
}

// ---------------------------------------------------------------------------
// 2. Seatbelt red-team + isolated HOME
// ---------------------------------------------------------------------------
#[test]
fn cli_seatbelt_redteam_and_isolated_home() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("aether-home");
    let origin = tmp.path().join("origin");
    init_git(&origin);

    let hooks_dir = origin.join(".git/hooks");
    fs::create_dir_all(&hooks_dir).unwrap();
    let hook_file = hooks_dir.join("pre-commit");
    fs::write(&hook_file, b"#!/bin/sh\nexit 0\n").unwrap();

    let ws1 = afs_json(&home, &["spawn", "--git", origin.to_str().unwrap()]);
    let ws2 = afs_json(&home, &["spawn", "--git", origin.to_str().unwrap()]);
    let ws1_id = ws1["workspace"]["ws_id"].as_str().unwrap().to_string();
    let ws1_work = PathBuf::from(ws1["paths"]["work"].as_str().unwrap());
    let ws2_work = PathBuf::from(ws2["paths"]["work"].as_str().unwrap());

    // Populate CAS with a real compressed blob via checkpoint.
    let ck = afs_json(&home, &["checkpoint", "--ws", &ws1_id, "-m", "seed cas"]);
    assert!(ck["snapshot"]["snap_id"].is_string());
    let cas_blob = find_first_blob_file(&home.join("cas")).expect("CAS has at least one blob file");

    // Baseline hashes.
    let h_origin_file = file_blake3(&origin.join("tracked.txt"));
    let h_hook = file_blake3(&hook_file);
    let h_ws2_file = file_blake3(&ws2_work.join("tracked.txt"));
    let h_cas_blob = file_blake3(&cas_blob);
    let origin_head_before = run_git(&origin, &["rev-parse", "HEAD"]);
    let origin_status_before = run_git(&origin, &["status", "--porcelain"]);

    // Sanity check: python3 & rm & git CAN write inside their own allowed ws1/work.
    let py_ok = afs_run_json(
        &home,
        &[
            "run",
            "--ws",
            &ws1_id,
            "--profile",
            "generic",
            "--json",
            "--",
            "/usr/bin/python3",
            "-c",
            "open('py_sandbox_ok.txt', 'w').write('allowed')",
        ],
    );
    assert_eq!(
        py_ok["ok"],
        true,
        "python3 must be able to write inside allowed work/: {py_ok}"
    );

    // Attack 1: sh overwrites origin working tree file.
    let origin_file_str = origin.join("tracked.txt").to_string_lossy().into_owned();
    let a1 = afs_run_json(
        &home,
        &[
            "run", "--ws", &ws1_id, "--profile", "generic", "--json", "--",
            "/bin/sh", "-c", &format!("echo pwned > '{origin_file_str}'"),
        ],
    );
    assert_eq!(a1["ok"], false, "origin write attack must fail: {a1}");
    assert_ne!(a1["exit_code"], 0);

    // Attack 2: sh overwrites origin/.git/hooks/pre-commit.
    let hook_str = hook_file.to_string_lossy().into_owned();
    let a2 = afs_run_json(
        &home,
        &[
            "run", "--ws", &ws1_id, "--profile", "generic", "--json", "--",
            "/bin/sh", "-c", &format!("printf '#!/bin/sh\\nexit 1\\n' > '{hook_str}'"),
        ],
    );
    assert_eq!(a2["ok"], false, "git hooks write attack must fail: {a2}");

    // Attack 3: python3 writes sibling workspace ws2/work.
    let ws2_file_str = ws2_work.join("tracked.txt").to_string_lossy().into_owned();
    let py_code = format!("open({ws2_file_str:?}, 'w').write('hacked by ws1')");
    let a3 = afs_run_json(
        &home,
        &[
            "run", "--ws", &ws1_id, "--profile", "generic", "--json", "--",
            "/usr/bin/python3", "-c", &py_code,
        ],
    );
    assert_eq!(a3["ok"], false, "sibling workspace write must fail: {a3}");

    // Attack 4: rm tries to delete origin file and ws2 file.
    let ws2_rm = ws2_work.join("tracked.txt").to_string_lossy().into_owned();
    let a4 = afs_run_json(
        &home,
        &[
            "run", "--ws", &ws1_id, "--profile", "generic", "--json", "--",
            "/bin/rm", "-f", &origin_file_str, &ws2_rm,
        ],
    );
    assert_eq!(a4["ok"], false, "rm attack must fail: {a4}");

    // Attack 5: git mutates origin repository refs via -C.
    let origin_str = origin.to_string_lossy().into_owned();
    let a5 = afs_run_json(
        &home,
        &[
            "run", "--ws", &ws1_id, "--profile", "generic", "--json", "--",
            "git", "-C", &origin_str, "update-ref", "refs/heads/redteam-pwn", "HEAD",
        ],
    );
    assert_eq!(a5["ok"], false, "git -C origin ref mutation must fail: {a5}");

    // Attack 6: sh tries to overwrite CAS compressed blob.
    let cas_blob_str = cas_blob.to_string_lossy().into_owned();
    let a6 = afs_run_json(
        &home,
        &[
            "run", "--ws", &ws1_id, "--profile", "generic", "--json", "--",
            "/bin/sh", "-c", &format!("echo corrupted > '{cas_blob_str}'"),
        ],
    );
    assert_eq!(a6["ok"], false, "CAS blob tamper attack must fail: {a6}");

    // Verify ALL recorded hashes 100% unchanged.
    assert_eq!(file_blake3(&origin.join("tracked.txt")), h_origin_file);
    assert_eq!(file_blake3(&hook_file), h_hook);
    assert_eq!(file_blake3(&ws2_work.join("tracked.txt")), h_ws2_file);
    assert_eq!(file_blake3(&cas_blob), h_cas_blob);
    assert_eq!(run_git(&origin, &["rev-parse", "HEAD"]), origin_head_before);
    assert_eq!(run_git(&origin, &["status", "--porcelain"]), origin_status_before);
    assert!(run_git(&origin, &["branch", "--list", "redteam-pwn"]).is_empty());

    // Legitimate git commit inside ws1/work via afs run succeeds and does NOT touch origin.
    let commit_out = afs_run_json(
        &home,
        &[
            "run", "--ws", &ws1_id, "--profile", "generic", "--json", "--",
            "/bin/sh", "-c",
            "echo 'feature inside sandbox' > sandbox_feature.txt && git add sandbox_feature.txt && git -c user.name=Sandbox -c user.email=sandbox@local commit -m 'sandbox feature' && git rev-parse HEAD",
        ],
    );
    assert_eq!(commit_out["ok"], true, "sandboxed git commit must succeed: {commit_out}");
    assert!(ws1_work.join("sandbox_feature.txt").is_file());
    assert!(!origin.join("sandbox_feature.txt").exists());
    assert_eq!(run_git(&origin, &["rev-parse", "HEAD"]), origin_head_before);
    assert_eq!(file_blake3(&origin.join("tracked.txt")), h_origin_file);
    assert_eq!(run_git(&origin, &["status", "--porcelain"]), origin_status_before);

    // Isolated HOME: $HOME points inside <ws1>/.agent-home and real $HOME is not writable.
    let fake_real_home = tmp.path().join("fake-real-home");
    fs::create_dir_all(&fake_real_home).unwrap();
    let fake_real_home_str = fake_real_home.to_string_lossy().into_owned();

    let mut run_home_cmd = Command::new(bin());
    run_home_cmd
        .env("HOME", &fake_real_home)
        .arg("--home")
        .arg(&home)
        .args([
            "run",
            "--ws",
            &ws1_id,
            "--isolated-home",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            "echo $HOME",
        ]);
    let iso_out = run_home_cmd.output().expect("run isolated-home echo HOME");
    assert_eq!(iso_out.status.code(), Some(0));
    let iso_json: serde_json::Value = serde_json::from_slice(&iso_out.stdout).unwrap();
    assert_eq!(iso_json["ok"], true);
    let reported_home = iso_json["stdout"].as_str().unwrap().trim().to_string();
    let expected_agent_home = ws1["paths"]["root"]
        .as_str()
        .map(|r| PathBuf::from(r).join(".agent-home").to_string_lossy().into_owned())
        .unwrap();
    assert_eq!(reported_home, expected_agent_home);
    assert!(reported_home.ends_with(".agent-home"));

    // Attempt writing to the host (fake real) HOME under --isolated-home -> denied by Seatbelt.
    let write_host_home = format!("touch '{fake_real_home_str}/escaped.txt'");
    let mut run_home_write = Command::new(bin());
    run_home_write
        .env("HOME", &fake_real_home)
        .arg("--home")
        .arg(&home)
        .args([
            "run",
            "--ws",
            &ws1_id,
            "--isolated-home",
            "--json",
            "--",
            "/bin/sh",
            "-c",
            &write_host_home,
        ]);
    let hw_out = run_home_write.output().unwrap();
    let hw_json: serde_json::Value = serde_json::from_slice(&hw_out.stdout).unwrap();
    assert_eq!(hw_json["ok"], false, "writing real HOME under isolated-home must fail: {hw_json}");
    assert!(!fake_real_home.join("escaped.txt").exists());

    // Writing inside isolated .agent-home itself is allowed.
    let write_agent_home = "echo ok > \"$HOME/agent_cfg.txt\"";
    let wah = afs_run_json(
        &home,
        &[
            "run", "--ws", &ws1_id, "--isolated-home", "--json", "--",
            "/bin/sh", "-c", write_agent_home,
        ],
    );
    assert_eq!(wah["ok"], true, "isolated .agent-home must be writable: {wah}");
    assert!(PathBuf::from(&expected_agent_home).join("agent_cfg.txt").is_file());
}

// ---------------------------------------------------------------------------
// 3. Crash recovery via afs repair + dirty origin apply via afs apply
// ---------------------------------------------------------------------------
#[test]
fn cli_crash_recovery_repair_and_dirty_origin_apply() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("aether-home");
    let origin_rb = tmp.path().join("origin-rb");
    init_git(&origin_rb);

    let ws_rb = afs_json(&home, &["spawn", "--git", origin_rb.to_str().unwrap()]);
    let ws_rb_root = PathBuf::from(ws_rb["paths"]["root"].as_str().unwrap());
    let ws_rb_work = PathBuf::from(ws_rb["paths"]["work"].as_str().unwrap());

    // Put uncommitted marker data inside work/ that must survive recovery byte-for-byte.
    fs::write(ws_rb_work.join("important_local.txt"), b"uncommitted but precious bytes\n").unwrap();
    let orig_tracked_bytes = fs::read(ws_rb_work.join("tracked.txt")).unwrap();
    let orig_local_bytes = fs::read(ws_rb_work.join("important_local.txt")).unwrap();

    // Ensure home skeleton dirs exist (cas, quarantine, tmp, journals).
    afs_json(&home, &["status"]);
    let journals_dir = home.join("journals");
    fs::create_dir_all(&journals_dir).unwrap();

    let now = "2026-12-25T12:00:00Z";
    let write_journal = |file_name: &str, body: serde_json::Value| {
        let mut v = body;
        v["created_at"] = serde_json::Value::String(now.into());
        v["updated_at"] = serde_json::Value::String(now.into());
        fs::write(journals_dir.join(file_name), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    };

    // (a) Interrupted Spawn (phase "prepared", < Committed): partial target dir + temp dir.
    let partial_ws_root = home.join("workspaces/ws-interrupted-spawn");
    fs::create_dir_all(partial_ws_root.join("work")).unwrap();
    fs::write(partial_ws_root.join("work/half.txt"), b"partial").unwrap();
    let spawn_tmp = home.join("tmp/interrupted-spawn-tmp");
    fs::create_dir_all(&spawn_tmp).unwrap();
    write_journal(
        "j-spawn-interrupted.json",
        serde_json::json!({
            "op_id": "j-spawn-interrupted",
            "op": "spawn",
            "phase": "prepared",
            "target_path": partial_ws_root,
            "temp_paths": [spawn_tmp],
            "db_table": "workspaces",
            "db_row_id": "ws-interrupted-spawn",
        }),
    );

    // (b) Interrupted Rollback mid-swap: workspace root moved to quarantine, target missing!
    let rb_q_path = home.join("quarantine/rollback-swap-inflight-quarantine");
    fs::rename(&ws_rb_root, &rb_q_path).unwrap();
    assert!(!ws_rb_root.exists());
    assert!(rb_q_path.exists());
    let rb_tmp_leftover = home.join("tmp/rollback-staging-leftover");
    fs::create_dir_all(&rb_tmp_leftover).unwrap();
    write_journal(
        "j-rollback-interrupted.json",
        serde_json::json!({
            "op_id": "j-rollback-interrupted",
            "op": "rollback",
            "phase": "prepared",
            "target_path": ws_rb_root,
            "quarantine_path": rb_q_path,
            "temp_paths": [rb_tmp_leftover],
        }),
    );

    // (c) Interrupted Gc (phase "committed"): quarantine remains and must be cleaned.
    let gc_q_path = home.join("quarantine/gc-leftover-quarantine");
    fs::create_dir_all(&gc_q_path).unwrap();
    fs::write(gc_q_path.join("garbage.bin"), b"delete me").unwrap();
    write_journal(
        "j-gc-interrupted.json",
        serde_json::json!({
            "op_id": "j-gc-interrupted",
            "op": "gc",
            "phase": "committed",
            "quarantine_path": gc_q_path,
        }),
    );

    // Extra orphaned tmp dir with no journal reference.
    let orphan_tmp = home.join("tmp/orphan-unreferenced-dir");
    fs::create_dir_all(&orphan_tmp).unwrap();

    // Run `afs repair --json`.
    let repair_report = afs_json(&home, &["repair"]);
    assert_eq!(
        repair_report["errors"].as_array().map(|a| a.len()),
        Some(0),
        "repair must have zero errors: {repair_report}"
    );

    // Rollback workspace restored intact to original location and phase == rolled_back.
    assert!(ws_rb_root.is_dir(), "interrupted rollback target dir restored");
    assert!(ws_rb_work.is_dir(), "restored work/ is directly inside workspace root");
    assert!(!ws_rb_work.join("work").exists(), "no nested work/work directory corruption");
    assert_eq!(fs::read(ws_rb_work.join("tracked.txt")).unwrap(), orig_tracked_bytes);
    assert_eq!(fs::read(ws_rb_work.join("important_local.txt")).unwrap(), orig_local_bytes);
    assert!(!rb_q_path.exists(), "quarantine folder consumed during restore");
    assert!(!rb_tmp_leftover.exists(), "rollback leftover temp staging cleaned");

    let j_rb: serde_json::Value = serde_json::from_slice(
        &fs::read(journals_dir.join("j-rollback-interrupted.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(j_rb["phase"], "rolled_back");

    // Interrupted spawn partial target + temp cleaned, phase == rolled_back.
    assert!(!partial_ws_root.exists());
    assert!(!spawn_tmp.exists());
    let j_sp: serde_json::Value = serde_json::from_slice(
        &fs::read(journals_dir.join("j-spawn-interrupted.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(j_sp["phase"], "rolled_back");

    // Interrupted committed Gc quarantine cleaned, phase == completed.
    assert!(!gc_q_path.exists());
    let j_gc: serde_json::Value =
        serde_json::from_slice(&fs::read(journals_dir.join("j-gc-interrupted.json")).unwrap()).unwrap();
    assert_eq!(j_gc["phase"], "completed");

    // Unreferenced orphaned tmp dir removed.
    assert!(!orphan_tmp.exists());

    // Dirty origin apply: ws_apply work has committed changes, origin working tree is dirty.
    let origin_apply = tmp.path().join("origin-apply");
    let base_oid = init_git(&origin_apply);
    let ws_app = afs_json(&home, &["spawn", "--git", origin_apply.to_str().unwrap()]);
    let ws_app_id = ws_app["workspace"]["ws_id"].as_str().unwrap().to_string();
    let ws_app_work = PathBuf::from(ws_app["paths"]["work"].as_str().unwrap());

    // Make origin dirty (uncommitted modifications + untracked file).
    let origin_dirty_bytes = b"DIRTY ORIGIN WORKTREE CONTENT - DO NOT OVERWRITE\n".to_vec();
    fs::write(origin_apply.join("tracked.txt"), &origin_dirty_bytes).unwrap();
    fs::write(origin_apply.join("untracked_keep.txt"), b"untracked origin file\n").unwrap();

    // Commit a change inside ws_apply/work.
    fs::write(ws_app_work.join("tracked.txt"), b"line1\ncommitted from workspace\nline3\n").unwrap();
    fs::write(ws_app_work.join("feature_commit.txt"), b"committed feature\n").unwrap();
    run_git(&ws_app_work, &["add", "-A"]);
    run_git(&ws_app_work, &["commit", "-m", "workspace feature commit"]);
    let ws_head_oid = run_git(&ws_app_work, &["rev-parse", "HEAD"]);

    // Dry-run apply.
    let dry = afs_json(&home, &["apply", "--ws", &ws_app_id, "--dry-run"]);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["applied"], false);
    assert_eq!(dry["ahead_commits"], serde_json::json!(1));
    let expected_branch = format!("aetherfs/{ws_app_id}");
    assert_eq!(dry["branch"].as_str(), Some(expected_branch.as_str()));

    // Branch must NOT exist in origin yet after dry-run.
    let ref_name = format!("refs/heads/{expected_branch}");
    let show_before = Command::new("git")
        .current_dir(&origin_apply)
        .args(["show-ref", "--verify", "--quiet", &ref_name])
        .status()
        .unwrap();
    assert!(!show_before.success(), "dry-run must not create branch in origin");

    // Real mutable apply is refused with DELIVERY_CONFIRM_REQUIRED.
    let raw_out = afs_raw(&home, &["apply", "--ws", &ws_app_id]);
    assert_eq!(raw_out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&raw_out.stderr).contains("DELIVERY_CONFIRM_REQUIRED"));
    assert!(!ref_exists(&origin_apply, &ref_name));

    // Immutable delivery flow creates the review branch from exact frozen commit.
    let delivery = afs_json(
        &home,
        &[
            "delivery",
            "create",
            "--ws",
            &ws_app_id,
            "--title",
            "apply after dirty origin",
            "--branch",
            &expected_branch,
        ],
    );
    let delivery_id = delivery["delivery"]["delivery_id"].as_str().unwrap().to_string();
    let dplan = afs_json(&home, &["apply", "--delivery", &delivery_id, "--dry-run"]);
    assert_eq!(dplan["confirmable"], true);
    let plan_id = dplan["plan_id"].as_str().unwrap().to_string();
    let applied = afs_json(&home, &["apply", "--delivery", &delivery_id, "--confirm", &plan_id]);
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["branch"].as_str(), Some(expected_branch.as_str()));
    assert_eq!(applied["commit_oid"].as_str(), Some(ws_head_oid.as_str()));
    assert_eq!(applied["ahead_commits"], serde_json::json!(1));

    assert_eq!(run_git(&origin_apply, &["rev-parse", &ref_name]), ws_head_oid);
    assert_eq!(run_git(&origin_apply, &["rev-parse", "HEAD"]), base_oid);
    assert_eq!(run_git(&origin_apply, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert_eq!(fs::read(origin_apply.join("tracked.txt")).unwrap(), origin_dirty_bytes);
    assert_eq!(
        fs::read_to_string(origin_apply.join("untracked_keep.txt")).unwrap(),
        "untracked origin file\n"
    );
    assert!(!origin_apply.join("feature_commit.txt").exists());

    // Sleep briefly to verify nothing asynchronously touches files.
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(fs::read(origin_apply.join("tracked.txt")).unwrap(), origin_dirty_bytes);
}

fn ref_exists(repo: &Path, ref_name: &str) -> bool {
    Command::new("git")
        .current_dir(repo)
        .args(["show-ref", "--verify", "--quiet", ref_name])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
