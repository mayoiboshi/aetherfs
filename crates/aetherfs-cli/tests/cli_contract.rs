use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_afs")
}

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    work_root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("create tempdir");
        let home = tmp.path().join("aether-home");
        let work_root = tmp.path().join("fixtures");
        fs::create_dir_all(&work_root).unwrap();
        Self {
            _tmp: tmp,
            home,
            work_root,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut full: Vec<&str> = Vec::with_capacity(args.len() + 2);
        full.push("--home");
        full.push(self.home.to_str().unwrap());
        full.extend_from_slice(args);
        Command::new(bin())
            .args(&full)
            .stdin(Stdio::null())
            .output()
            .expect("execute afs")
    }

    fn run_json(&self, args: &[&str]) -> serde_json::Value {
        let mut full = args.to_vec();
        full.push("--json");
        let out = self.run(&full);
        assert_eq!(
            out.status.code(),
            Some(0),
            "expected exit 0 for {:?}, got {:?}: stdout={} stderr={}",
            args,
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "invalid JSON from {:?}: {e}\nstdout={}",
                args,
                String::from_utf8_lossy(&out.stdout)
            )
        })
    }

    fn run_err(&self, args: &[&str], expected_exit: i32, expected_code: &str) -> serde_json::Value {
        // Place --json-errors before any `--` separator so it applies to `afs` itself.
        let dash_pos = args.iter().position(|a| *a == "--").unwrap_or(args.len());
        let mut full: Vec<&str> = args[..dash_pos].to_vec();
        full.push("--json-errors");
        full.extend_from_slice(&args[dash_pos..]);
        let out = self.run(&full);
        assert_eq!(
            out.status.code(),
            Some(expected_exit),
            "expected exit {expected_exit} for {:?}, got {:?}: stdout={} stderr={}",
            args,
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stderr.is_empty(),
            "expected empty stderr with --json-errors, got: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "expected valid JSON error receipt, got {e}: {}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        assert_eq!(v["ok"], serde_json::json!(false));
        assert_eq!(v["exit_code"], serde_json::json!(expected_exit));
        assert_eq!(v["error"]["code"], serde_json::json!(expected_code));
        let expected_cat = match expected_exit {
            3 => "policy",
            2 => "usage",
            _ => "operational",
        };
        assert_eq!(v["error"]["category"], serde_json::json!(expected_cat));
        assert!(v["error"]["message"].is_string());
        assert!(v["error"]["recovery"].is_string());
        assert!(v["error"].get("next_command").is_some());
        v
    }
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

fn init_repo(path: &Path) -> String {
    fs::create_dir_all(path).unwrap();
    run_git(path, &["init", "-b", "main"]);
    run_git(path, &["config", "user.name", "CLI Test"]);
    run_git(path, &["config", "user.email", "cli@test.local"]);
    fs::write(path.join("hello.txt"), b"hello world\n").unwrap();
    run_git(path, &["add", "-A"]);
    run_git(path, &["commit", "-m", "init"]);
    run_git(path, &["rev-parse", "HEAD"])
}

#[test]
fn help_and_usage_exit_codes_and_json_errors_stream() {
    let fx = Fixture::new();

    for args in [
        vec!["--help"],
        vec!["--json-errors", "--help"],
        vec!["spawn", "--help"],
        vec!["env", "build", "--help"],
        vec!["env", "list", "--help"],
        vec!["env", "gc", "--help"],
        vec!["run", "--help"],
        vec!["checkpoint", "--help"],
        vec!["rollback", "--help"],
        vec!["fork", "--help"],
        vec!["diff", "--help"],
        vec!["publish", "--help"],
        vec!["apply", "--help"],
        vec!["ui", "--help"],
        vec!["status", "--help"],
        vec!["dehydrate", "--help"],
        vec!["rehydrate", "--help"],
        vec!["gc", "--help"],
        vec!["repair", "--help"],
    ] {
        let out = fx.run(&args);
        assert_eq!(out.status.code(), Some(0), "help failed for {:?}", args);
        assert!(!out.stdout.is_empty());
    }

    // Clap parser errors exit 2 on stderr (without --json-errors), stdout empty.
    let bad1 = fx.run(&["not-a-real-subcommand"]);
    assert_eq!(bad1.status.code(), Some(2));
    assert!(bad1.stdout.is_empty());
    assert!(!bad1.stderr.is_empty());

    let bad2 = fx.run(&["checkpoint", "--ws"]);
    assert_eq!(bad2.status.code(), Some(2));
    assert!(!bad2.stderr.is_empty());

    // Clap parser errors with --json-errors emit JSON on stdout and exit 2.
    let bad_json = fx.run(&["checkpoint", "--ws", "--json-errors"]);
    assert_eq!(bad_json.status.code(), Some(2));
    assert!(bad_json.stderr.is_empty());
    let v: serde_json::Value = serde_json::from_slice(&bad_json.stdout).unwrap();
    assert_eq!(v["ok"], false);
    assert_eq!(v["exit_code"], 2);
    assert_eq!(v["error"]["code"], "USAGE_ERROR");
    assert_eq!(v["error"]["category"], "usage");

    // Human-readable error goes to stderr when --json-errors is false.
    let human_err = fx.run(&["status", "--ws", "ws-missing"]);
    assert_eq!(human_err.status.code(), Some(1));
    assert!(human_err.stdout.is_empty());
    assert!(String::from_utf8_lossy(&human_err.stderr).contains("NOT_FOUND"));
}

#[test]
fn exit_codes_0_1_2_3_and_error_receipts() {
    let fx = Fixture::new();

    let status = fx.run_json(&["status"]);
    assert_eq!(status["workspace_count"], 0);
    assert!(status["storage"].is_object());

    fx.run_err(&["status", "--ws", "ws-does-not-exist"], 1, "NOT_FOUND");
    fx.run_err(&["spawn", "--from", "/nonexistent-dir-xyz-123"], 1, "NOT_FOUND");

    fx.run_err(&["spawn", "--git", "/tmp", "--from", "/tmp"], 2, "USAGE_ERROR");
    fx.run_err(&["spawn", "--ref", "HEAD"], 2, "USAGE_ERROR");
    fx.run_err(&["spawn", "--label", "no-equals-sign"], 2, "USAGE_ERROR");
    fx.run_err(
        &["env", "build", "--dir", fx.work_root.to_str().unwrap()],
        2,
        "USAGE_ERROR",
    );

    let spawned = fx.run_json(&["spawn", "--name", "test-ws"]);
    let ws_id = spawned["workspace"]["ws_id"].as_str().unwrap().to_string();
    assert!(spawned["paths"]["work"].is_string());
    assert!(spawned["paths"]["index_md"].is_string());

    let human_out = fx.run(&["status", "--ws", &ws_id]);
    assert_eq!(human_out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&human_out.stdout).contains(&ws_id));

    fx.run_err(
        &["publish", "--ws", &ws_id, "../outside", "--title", "Escape"],
        3,
        "PATH_ESCAPE",
    );
    fx.run_err(
        &["publish", "--ws", &ws_id, "/etc/passwd", "--title", "Abs"],
        3,
        "PATH_ESCAPE",
    );

    // Direct mutable workspace apply without --dry-run is refused with DELIVERY_CONFIRM_REQUIRED (exit 3).
    fx.run_err(
        &[
            "apply",
            "--ws",
            &ws_id,
            "--target",
            fx.work_root.to_str().unwrap(),
        ],
        3,
        "DELIVERY_CONFIRM_REQUIRED",
    );
    // Directory delivery with no published artifacts refuses NO_OUTPUTS in --dry-run.
    fx.run_err(
        &[
            "apply",
            "--ws",
            &ws_id,
            "--target",
            fx.work_root.to_str().unwrap(),
            "--dry-run",
        ],
        3,
        "NO_OUTPUTS",
    );

    let origin_guard = fx.home.to_str().unwrap();
    fx.run_err(
        &[
            "run",
            "--ws",
            &ws_id,
            "--allow-write",
            origin_guard,
            "--",
            "true",
        ],
        3,
        "ALLOW_WRITE_DENIED",
    );

    fx.run_err(
        &["run", "--ws", &ws_id, "--profile", "bogus-profile", "--", "true"],
        2,
        "USAGE_ERROR",
    );

    let dehyd = fx.run_json(&["dehydrate", "--ws", &ws_id]);
    assert_eq!(dehyd["state"], "dehydrated");
    let err_dehyd = fx.run_err(
        &["checkpoint", "--ws", &ws_id, "-m", "should fail"],
        3,
        "WORKSPACE_DEHYDRATED",
    );
    assert!(
        err_dehyd["error"]["next_command"]
            .as_str()
            .unwrap_or("")
            .contains("rehydrate")
    );
    fx.run_err(&["run", "--ws", &ws_id, "--", "true"], 3, "WORKSPACE_DEHYDRATED");

    let rehyd = fx.run_json(&["rehydrate", "--ws", &ws_id]);
    assert_eq!(rehyd["state"], "active");
}

#[test]
fn end_to_end_workflow_env_run_checkpoint_publish_apply_gc() {
    let fx = Fixture::new();

    let repo = fx.work_root.join("pnpm-repo");
    fs::create_dir_all(repo.join("node_modules/lodash")).unwrap();
    fs::write(
        repo.join("pnpm-lock.yaml"),
        b"lockfileVersion: '9.0'\nimporters: {}\n",
    )
    .unwrap();
    fs::write(
        repo.join("node_modules/lodash/index.js"),
        b"module.exports = { add: (a, b) => a + b };\n",
    )
    .unwrap();
    fs::write(repo.join("index.js"), b"console.log('hello aetherfs');\n").unwrap();
    fs::write(repo.join(".gitignore"), b"node_modules/\n").unwrap();
    init_repo(&repo);

    let env_rec = fx.run_json(&["env", "build", "--dir", repo.to_str().unwrap()]);
    assert_eq!(env_rec["kind"], "pnpm");
    assert_eq!(env_rec["mount_relpath"], "node_modules");
    let env_id = env_rec["env_id"].as_str().unwrap().to_string();

    let env_list = fx.run_json(&["env", "list"]);
    assert_eq!(env_list["count"], 1);

    let spawn_res = fx.run_json(&[
        "spawn",
        "--git",
        repo.to_str().unwrap(),
        "--env",
        "auto",
        "--label",
        "purpose=cli-test",
        "--ttl-days",
        "3",
    ]);
    let ws_id = spawn_res["workspace"]["ws_id"].as_str().unwrap().to_string();
    assert_eq!(spawn_res["workspace"]["env_id"], serde_json::json!(env_id));
    assert_eq!(spawn_res["workspace"]["ttl_days"], serde_json::json!(3));

    let run_ok = fx.run(&[
        "run",
        "--ws",
        &ws_id,
        "--",
        "/bin/sh",
        "-c",
        "printf 'sandbox deliverable\\n' > \"$AETHERFS_OUTPUTS/report.txt\" && echo DONE",
    ]);
    assert_eq!(run_ok.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&run_ok.stdout).contains("DONE"));

    let run_fail = fx.run(&["run", "--ws", &ws_id, "--", "/usr/bin/false"]);
    assert!(!run_fail.status.success());
    assert_ne!(run_fail.status.code(), Some(0));

    let run_capture = fx.run_json(&[
        "run",
        "--ws",
        &ws_id,
        "--json",
        "--",
        "/bin/sh",
        "-c",
        "echo captured-stdout; echo captured-stderr >&2",
    ]);
    assert_eq!(run_capture["ok"], true);
    assert_eq!(run_capture["exit_code"], 0);
    assert!(run_capture["stdout"].as_str().unwrap().contains("captured-stdout"));
    assert!(run_capture["stderr"].as_str().unwrap().contains("captured-stderr"));
    assert!(run_capture["profile_path"].as_str().unwrap().ends_with("sandbox.sb"));

    let ck1 = fx.run_json(&["checkpoint", "--ws", &ws_id, "--message", "first ckpt"]);
    let snap1 = ck1["snapshot"]["snap_id"].as_str().unwrap().to_string();

    let work_path = PathBuf::from(spawn_res["paths"]["work"].as_str().unwrap());
    fs::write(work_path.join("index.js"), b"console.log('modified');\n").unwrap();
    let diff_report = fx.run_json(&["diff", "--ws", &ws_id]);
    assert!(diff_report["files"].as_array().unwrap().len() >= 1);

    let rb = fx.run_json(&["rollback", "--ws", &ws_id, "--to", &snap1]);
    assert_eq!(rb["restored_snapshot_id"], serde_json::json!(snap1));

    let fork_res = fx.run_json(&["fork", "--from", &snap1, "--name", "branch-fork"]);
    assert!(fork_res["workspace"]["ws_id"].is_string());

    let pub_res = fx.run_json(&[
        "publish",
        "--ws",
        &ws_id,
        "report.txt",
        "--title",
        "Sandbox Report",
        "--kind",
        "doc",
    ]);
    assert_eq!(pub_res["rel_path"], "report.txt");

    let target_dir = fx.work_root.join("applied-output");
    fs::create_dir_all(&target_dir).unwrap();
    let apply_dry = fx.run_json(&[
        "apply",
        "--ws",
        &ws_id,
        "--target",
        target_dir.to_str().unwrap(),
        "--dry-run",
    ]);
    assert_eq!(apply_dry["dry_run"], true);
    assert_eq!(apply_dry["applied"], false);

    fx.run_err(
        &[
            "apply",
            "--ws",
            &ws_id,
            "--target",
            target_dir.to_str().unwrap(),
        ],
        3,
        "DELIVERY_CONFIRM_REQUIRED",
    );
    let delivery = fx.run_json(&[
        "delivery",
        "create",
        "--ws",
        &ws_id,
        "--title",
        "cli deliver artifacts",
    ]);
    let delivery_id = delivery["delivery"]["delivery_id"].as_str().unwrap().to_string();
    let dplan = fx.run_json(&[
        "apply",
        "--delivery",
        &delivery_id,
        "--target",
        target_dir.to_str().unwrap(),
        "--dry-run",
    ]);
    assert_eq!(dplan["confirmable"], true);
    let plan_id = dplan["plan_id"].as_str().unwrap().to_string();
    let apply_real = fx.run_json(&[
        "apply",
        "--delivery",
        &delivery_id,
        "--confirm",
        &plan_id,
    ]);
    assert_eq!(apply_real["applied"], true);
    assert_eq!(
        fs::read_to_string(target_dir.join("report.txt")).unwrap(),
        "sandbox deliverable\n"
    );

    let git_work = PathBuf::from(spawn_res["paths"]["work"].as_str().unwrap());
    fs::write(git_work.join("new-code.rs"), b"fn main() {}\n").unwrap();
    fx.run_err(&["apply", "--ws", &ws_id], 3, "DELIVERY_CONFIRM_REQUIRED");

    let git_apply = fx.run_json(&[
        "apply",
        "--ws",
        &ws_id,
        "--branch",
        "aetherfs/cli-delivery",
        "--commit-message",
        "add new-code.rs",
        "--dry-run",
    ]);
    assert_eq!(git_apply["dry_run"], true);

    let gc_dry = fx.run_json(&["gc"]);
    assert_eq!(gc_dry["dry_run"], true);
    let gc_apply = fx.run_json(&["gc", "--apply", "--include-env"]);
    assert_eq!(gc_apply["dry_run"], false);
    let rep = fx.run_json(&["repair"]);
    assert!(rep["errors"].as_array().unwrap().is_empty());
}

#[test]
fn git_apply_branch_and_policy_codes_via_cli() {
    let fx = Fixture::new();
    let origin = fx.work_root.join("origin-git");
    let base_oid = init_repo(&origin);

    let spawn = fx.run_json(&["spawn", "--git", origin.to_str().unwrap()]);
    let ws_id = spawn["workspace"]["ws_id"].as_str().unwrap().to_string();
    let work = PathBuf::from(spawn["paths"]["work"].as_str().unwrap());

    fs::write(work.join("feature.rs"), b"pub fn added() -> u32 { 7 }\n").unwrap();
    fx.run_err(&["apply", "--ws", &ws_id], 3, "DELIVERY_CONFIRM_REQUIRED");

    let delivery = fx.run_json(&[
        "delivery",
        "create",
        "--ws",
        &ws_id,
        "--title",
        "add feature.rs",
        "--commit-message",
        "feat: add feature.rs",
        "--branch",
        &format!("aetherfs/{ws_id}"),
    ]);
    let delivery_id = delivery["delivery"]["delivery_id"].as_str().unwrap().to_string();
    let dplan = fx.run_json(&["apply", "--delivery", &delivery_id, "--dry-run"]);
    assert_eq!(dplan["confirmable"], true);
    let plan_id = dplan["plan_id"].as_str().unwrap().to_string();
    let applied = fx.run_json(&["apply", "--delivery", &delivery_id, "--confirm", &plan_id]);
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["branch"], serde_json::json!(format!("aetherfs/{ws_id}")));
    let branch_ref = format!("refs/heads/aetherfs/{ws_id}");
    assert_eq!(
        run_git(&origin, &["rev-parse", &branch_ref]),
        applied["commit_oid"].as_str().unwrap()
    );
    assert_eq!(run_git(&origin, &["rev-parse", "HEAD"]), base_oid);

    fx.run_err(&["apply", "--ws", &ws_id], 3, "DELIVERY_CONFIRM_REQUIRED");
    // Fresh preview on the already-applied branch reports BRANCH_EXISTS conflict without a plan_id.
    let conflict_plan = fx.run_json(&["apply", "--delivery", &delivery_id, "--dry-run"]);
    assert_eq!(conflict_plan["confirmable"], false);
    assert!(conflict_plan["plan_id"].is_null());
    assert!(conflict_plan["conflicts"][0].as_str().unwrap().contains("already exists"));
}

#[test]
fn ui_binds_prints_url_immediately_and_serves() {
    let fx = Fixture::new();
    fx.run_json(&["status"]);

    let mut child = Command::new(bin())
        .args([
            "--home",
            fx.home.to_str().unwrap(),
            "ui",
            "--port",
            "0",
            "--token",
            "cli-test-token-123",
            "--json",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn afs ui");

    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let _ = tx.send(line);
    });

    let first_line = rx
        .recv_timeout(Duration::from_secs(15))
        .expect("UI should print startup JSON line immediately after bind");
    let v: serde_json::Value =
        serde_json::from_str(first_line.trim()).expect("startup line is valid JSON");
    let url = v["url"].as_str().expect("url field").to_string();
    let token = v["token"].as_str().expect("token field").to_string();
    assert_eq!(token, "cli-test-token-123");
    assert!(url.starts_with("http://127.0.0.1:"));
    assert!(url.ends_with("/?token=cli-test-token-123"));
    assert!(v["addr"].as_str().unwrap().contains(':'));
    assert_ne!(v["addr"].as_str().unwrap(), "127.0.0.1:0");

    let base = url.split('?').next().unwrap().trim_end_matches('/').to_string();
    let api_url = format!("{base}/api/status?token={token}");
    let curl_out = Command::new("/usr/bin/curl")
        .args(["-s", "-o", "/dev/null", "-w", "%{http_code}", "--max-time", "5", &api_url])
        .output()
        .expect("run curl");
    assert_eq!(
        String::from_utf8_lossy(&curl_out.stdout).trim(),
        "200",
        "expected HTTP 200 from UI status endpoint"
    );

    let root_api = format!("{base}/api/status");
    let curl_unauth = Command::new("/usr/bin/curl")
        .args(["-s", "-o", "/dev/null", "-w", "%{http_code}", "--max-time", "5", &root_api])
        .output()
        .expect("run curl");
    assert_eq!(String::from_utf8_lossy(&curl_unauth.stdout).trim(), "401");

    let _ = child.kill();
    let _ = child.wait();
}


#[test]
fn storage_contract_preview_is_bound_to_workspace_limits_and_retains_published_files() {
    let fx = Fixture::new();
    let task = fx.run_json(&["spawn", "--name", "Retention"]);
    let id = task["workspace"]["ws_id"].as_str().unwrap();
    let other = fx.run_json(&["spawn", "--name", "Other"]);
    let other_id = other["workspace"]["ws_id"].as_str().unwrap();
    let root = Path::new(task["paths"]["work"].as_str().unwrap());
    let checkpoint = |name: &str| {
        fs::write(root.join("draft"), name).unwrap();
        fx.run_json(&["checkpoint", "--ws", id, "-m", name])
    };
    fs::write(root.join("script.py"), "app = SCRATCH / 'build.app'").unwrap();
    fs::write(root.join("artifacts/report.txt"), "published data").unwrap();
    fx.run_json(&["publish", "--ws", id, "report.txt", "--title", "Report"]);
    let report = fx.run_json(&["storage", "review", "--ws", id]);
    assert_eq!(report["temporary_references"], 1);
    let first = checkpoint("first");
    fs::remove_file(root.join("artifacts/report.txt")).unwrap();
    checkpoint("second");
    let latest = checkpoint("third");
    let inspect = fx.run_json(&["storage", "history", "--ws", id]);
    assert_eq!(inspect["selected"], 0);
    assert!(inspect["confirmation"].is_null());
    let plan = fx.run_json(&["storage", "history", "--ws", id, "--keep-last", "1", "--dry-run"]);
    let approve = plan["confirmation"].as_str().unwrap();
    assert!(plan["published_bytes"].as_u64().unwrap() > 0);
    for (target, limit) in [(other_id, "1"), (id, "2")] {
        fx.run_err(
            &["storage", "history", "--ws", target, "--keep-last", limit, "--confirm", approve],
            3,
            "HISTORY_PREVIEW_CHANGED",
        );
    }
    let args = ["storage", "history", "--ws", id, "--keep-last", "1", "--confirm", approve];
    let applied = fx.run_json(&args);
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["orphan_blobs"], applied["collected_blobs"]);
    let saved = fx.run_json(&["storage", "history", "--ws", id]);
    assert_eq!(saved["snapshots"].as_array().unwrap().len(), 1);
    assert_eq!(saved["snapshots"][0]["snapshot"]["snap_id"], latest["snapshot"]["snap_id"]);
    assert_ne!(saved["snapshots"][0]["snapshot"]["snap_id"], first["snapshot"]["snap_id"]);
    fx.run_err(&args, 3, "HISTORY_PREVIEW_CHANGED");
    assert_eq!(fs::read(root.join("draft")).unwrap(), b"third");
}
