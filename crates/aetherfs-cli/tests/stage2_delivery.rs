use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_afs")
}

fn afs_raw(home: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .arg("--home")
        .arg(home)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .output()
        .expect("run afs")
}

fn afs_json(home: &Path, args: &[&str]) -> serde_json::Value {
    let mut full = args.to_vec();
    full.push("--json");
    let out = afs_raw(home, &full);
    assert_eq!(
        out.status.code(),
        Some(0),
        "afs {:?} failed: stdout={} stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON")
}

fn afs_err(home: &Path, args: &[&str]) -> (i32, String) {
    let out = afs_raw(home, args);
    (
        out.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(path: &Path, tag: &str) -> String {
    fs::create_dir_all(path).unwrap();
    git(path, &["init", "-b", "main"]);
    git(path, &["config", "user.name", "Stage2"]);
    git(path, &["config", "user.email", "stage2@example.com"]);
    fs::write(path.join("code.txt"), format!("initial {tag}\n")).unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-m", &format!("init {tag}")]);
    git(path, &["rev-parse", "HEAD"])
}

fn ref_oid(repo: &Path, branch: &str) -> Option<String> {
    let out = Command::new("git")
        .current_dir(repo)
        .args(["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")])
        .output()
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

struct AbcFixture {
    tmp: tempfile::TempDir,
    home: PathBuf,
    parent: PathBuf,
    ws_id: String,
    work: PathBuf,
}

fn setup_abc() -> AbcFixture {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("afs-home");
    let parent = tmp.path().join("suite");
    init_repo(&parent.join("repo-a"), "a");
    init_repo(&parent.join("repo-b"), "b");
    init_repo(&parent.join("repo-c"), "c");

    let spawn = afs_json(
        &home,
        &["spawn", "--from", parent.to_str().unwrap(), "--name", "abc-suite"],
    );
    let ws_id = spawn["workspace"]["ws_id"].as_str().unwrap().to_string();
    let work = PathBuf::from(spawn["paths"]["work"].as_str().unwrap());

    fs::write(work.join("repo-a/code.txt"), b"A committed\n").unwrap();
    git(&work.join("repo-a"), &["add", "-A"]);
    git(&work.join("repo-a"), &["commit", "-m", "feat A"]);

    fs::write(work.join("repo-b/code.txt"), b"B uncommitted\n").unwrap();
    fs::write(work.join("repo-b/extra.txt"), b"B extra\n").unwrap();

    AbcFixture {
        tmp,
        home,
        parent,
        ws_id,
        work,
    }
}

#[test]
fn cli_delivery_lifecycle_abc_and_frozen_view_code() {
    let fx = setup_abc();
    let home = &fx.home;

    // Raw `apply --ws` without dry-run refused on Git workspaces (exit 3, DELIVERY_CONFIRM_REQUIRED).
    for extra in [vec![], vec!["--force"], vec!["--branch", "force/branch"]] {
        let mut args = vec!["apply", "--ws", fx.ws_id.as_str()];
        args.extend(extra);
        let (code, text) = afs_err(home, &args);
        assert_eq!(code, 3, "expected exit 3, got: {text}");
        assert!(text.contains("DELIVERY_CONFIRM_REQUIRED"), "expected DELIVERY_CONFIRM_REQUIRED: {text}");
    }
    assert!(ref_oid(&fx.parent.join("repo-a"), &format!("aetherfs/{}", fx.ws_id)).is_none());

    // Mutually exclusive --ws and --delivery rejected with usage exit 2.
    let (code, _) = afs_err(home, &["apply", "--ws", &fx.ws_id, "--delivery", "del-00000000", "--dry-run"]);
    assert_eq!(code, 2);

    // view code mutually exclusive and required checks.
    let (code, _) = afs_err(home, &["view", "code"]);
    assert_eq!(code, 2);
    let (code, _) = afs_err(home, &["view", "code", "--ws", &fx.ws_id, "--delivery", "del-00000000"]);
    assert_eq!(code, 2);

    // Freeze delivery 1.
    let d1 = afs_json(
        home,
        &[
            "delivery",
            "create",
            "--ws",
            &fx.ws_id,
            "--title",
            "First immutable",
            "--summary",
            "summary one",
            "--evidence",
            "test evidence 1",
            "--evidence",
            "test evidence 2",
            "--commit-message",
            "freeze B work",
        ],
    );
    let did1 = d1["delivery"]["delivery_id"].as_str().unwrap().to_string();
    assert_eq!(d1["delivery"]["title"], "First immutable");
    assert!(d1["delivery"]["evidence_json"].as_str().unwrap().contains("test evidence 2"));

    // delivery list and show.
    let list = afs_json(home, &["delivery", "list", "--ws", &fx.ws_id]);
    assert_eq!(list["count"], 1);
    assert_eq!(list["deliveries"][0]["delivery_id"], did1);
    let list_all = afs_json(home, &["delivery", "list"]);
    assert_eq!(list_all["count"], 1);
    let show = afs_json(home, &["delivery", "show", &did1]);
    assert_eq!(show["repos"].as_array().unwrap().len(), 3);
    assert_eq!(show["plans"].as_array().unwrap().len(), 0);

    // Freeze-once: edit live work/ after freezing d1.
    fs::write(fx.work.join("repo-a/code.txt"), b"SECOND GENERATION EDIT\n").unwrap();
    fs::write(fx.work.join("repo-a/new_gen2.rs"), b"pub fn gen2() {}\n").unwrap();

    // `afs view code --delivery <did1>` materializes frozen checkpoint, NOT live edits.
    let view1 = afs_json(home, &["view", "code", "--delivery", &did1]);
    assert_eq!(view1["ws_id"], fx.ws_id);
    assert_eq!(view1["delivery_id"], did1);
    let view_path = PathBuf::from(view1["path"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(view_path.join("repo-a/code.txt")).unwrap(),
        "A committed\n",
        "delivery view must stay frozen at first delivery"
    );
    assert!(view_path.join("repo-b/code.txt").is_file());
    assert!(!view_path.join("repo-a/new_gen2.rs").exists());
    assert!(fs::metadata(view_path.join("repo-a/code.txt")).unwrap().permissions().readonly());

    // Re-materializing live code view (`--ws`) reflects current work/, proving the difference.
    let live_view = afs_json(home, &["view", "code", "--ws", &fx.ws_id]);
    let live_view_path = PathBuf::from(live_view["path"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(live_view_path.join("repo-a/code.txt")).unwrap(),
        "SECOND GENERATION EDIT\n"
    );
    // Re-reading frozen delivery view again still returns the exact original bytes.
    let view1_again = afs_json(home, &["view", "code", "--delivery", &did1]);
    assert_eq!(
        fs::read_to_string(PathBuf::from(view1_again["path"].as_str().unwrap()).join("repo-a/code.txt")).unwrap(),
        "A committed\n"
    );

    // Apply d1 to origin review branches.
    let branch = format!("review/{}", did1);
    let plan = afs_json(home, &["apply", "--delivery", &did1, "--dry-run", "--branch", &branch]);
    assert_eq!(plan["confirmable"], true, "plan: {plan}");
    assert_eq!(plan["repo_results"].as_array().unwrap().len(), 2);
    let plan_id = plan["plan_id"].as_str().unwrap().to_string();

    // Mutate work/ between dry-run and confirm: frozen candidate still used.
    fs::write(fx.work.join("repo-b/code.txt"), b"LATE UNFROZEN B EDIT\n").unwrap();

    let applied = afs_json(home, &["apply", "--delivery", &did1, "--confirm", &plan_id]);
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["already_applied"], false);

    let da = show["repos"].as_array().unwrap().iter().find(|r| r["rel_path"] == "repo-a").unwrap();
    let db = show["repos"].as_array().unwrap().iter().find(|r| r["rel_path"] == "repo-b").unwrap();
    assert_eq!(
        ref_oid(&fx.parent.join("repo-a"), &branch).unwrap(),
        da["candidate_commit"].as_str().unwrap()
    );
    assert_eq!(
        ref_oid(&fx.parent.join("repo-b"), &branch).unwrap(),
        db["candidate_commit"].as_str().unwrap()
    );
    assert!(ref_oid(&fx.parent.join("repo-c"), &branch).is_none(), "repo C untouched -> no branch");
    assert!(fs::read_to_string(fx.tmp.path().join("suite/repo-a/code.txt")).unwrap().contains("initial a"));

    // Idempotent retry: same plan_id returns already_applied=true with exact same commit.
    let again = afs_json(home, &["apply", "--delivery", &did1, "--confirm", &plan_id]);
    assert_eq!(again["already_applied"], true);
    assert_eq!(again["commit_oid"], applied["commit_oid"]);

    // CLI mutual exclusion for --dry-run + --confirm -> clap exit 2.
    let (code, _) = afs_err(home, &["apply", "--delivery", &did1, "--dry-run", "--confirm", &plan_id]);
    assert_eq!(code, 2);
    let _ = &fx.tmp;
}

#[test]
fn cli_multirepo_midflight_failure_conditional_compensation_and_retry_guard() {
    let fx = setup_abc();
    let home = &fx.home;
    let branch = "review/compensate-inline";

    let d = afs_json(
        home,
        &[
            "delivery", "create", "--ws", &fx.ws_id, "--title", "comp test",
            "--branch", branch, "--commit-message", "freeze B",
        ],
    );
    let did = d["delivery"]["delivery_id"].as_str().unwrap().to_string();

    let plan = afs_json(home, &["apply", "--delivery", &did, "--dry-run"]);
    assert_eq!(plan["confirmable"], true);
    assert_eq!(plan["repo_results"].as_array().unwrap().len(), 2);
    let plan_id = plan["plan_id"].as_str().unwrap().to_string();

    // Inject failure on repo-b AFTER repo-a's branch has been created.
    let mut full = vec!["--home", home.to_str().unwrap(), "apply", "--delivery", &did, "--confirm", &plan_id, "--json"];
    full.push("--json-errors");
    let out = Command::new(bin())
        .args(&full)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("AETHERFS_TEST_FAIL_APPLY_REPO", "repo-b")
        .stdin(Stdio::null())
        .output()
        .expect("run afs");
    assert_ne!(out.status.code(), Some(0), "expected failure: stdout={}", String::from_utf8_lossy(&out.stdout));
    assert!(String::from_utf8_lossy(&out.stdout).contains("injected apply failure"), "stdout={}", String::from_utf8_lossy(&out.stdout));

    // Repo A's branch must have been automatically removed by conditional compensation; Repo B & C never touched.
    assert!(ref_oid(&fx.parent.join("repo-a"), branch).is_none(), "repo A branch must be compensated away");
    assert!(ref_oid(&fx.parent.join("repo-b"), branch).is_none());
    assert!(ref_oid(&fx.parent.join("repo-c"), branch).is_none());

    // Plan marked compensated; re-confirming refuses PLAN_NOT_EXECUTABLE.
    let show = afs_json(home, &["delivery", "show", &did]);
    let pstatus = show["plans"].as_array().unwrap().iter().find(|p| p["plan_id"] == plan_id).unwrap()["status"].as_str().unwrap();
    assert_eq!(pstatus, "compensated");
    let (code, text) = afs_err(home, &["apply", "--delivery", &did, "--confirm", &plan_id]);
    assert_eq!(code, 3);
    assert!(text.contains("PLAN_NOT_EXECUTABLE"), "{text}");
}

#[test]
fn cli_crash_journal_repair_and_human_moved_branch_protection() {
    let fx = setup_abc();
    let home = &fx.home;

    // Scenario 1: crash after Repo A branch created, human did NOT move it -> `afs repair` removes it.
    let branch1 = "review/crash-auto-clean";
    let d1 = afs_json(
        home,
        &["delivery", "create", "--ws", &fx.ws_id, "--title", "crash 1", "--branch", branch1, "--commit-message", "cand"],
    );
    let did1 = d1["delivery"]["delivery_id"].as_str().unwrap().to_string();
    let plan1 = afs_json(home, &["apply", "--delivery", &did1, "--dry-run"]);
    assert_eq!(plan1["confirmable"], true);
    let pid1 = plan1["plan_id"].as_str().unwrap();

    let crash_out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "apply", "--delivery", &did1, "--confirm", pid1])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("AETHERFS_TEST_ABORT_APPLY_AFTER_REPO", "repo-a")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run crashing afs");
    assert!(!crash_out.status.success(), "child must abort hard");
    assert!(ref_oid(&fx.parent.join("repo-a"), branch1).is_some(), "repo A branch must exist right after crash");
    assert!(ref_oid(&fx.parent.join("repo-b"), branch1).is_none());

    // Directly retrying an interrupted `applying` plan before repair is refused with PLAN_NOT_EXECUTABLE.
    let (code, text) = afs_err(home, &["apply", "--delivery", &did1, "--confirm", pid1]);
    assert_eq!(code, 3);
    assert!(text.contains("PLAN_NOT_EXECUTABLE"), "{text}");
    assert!(ref_oid(&fx.parent.join("repo-a"), branch1).is_some(), "refused retry must not mutate");

    let repair1 = afs_json(home, &["repair"]);
    assert_eq!(repair1["errors"].as_array().unwrap().len(), 0, "repair errors: {repair1}");
    assert!(repair1["rolled_back"].as_u64().unwrap_or(0) >= 1);
    assert!(ref_oid(&fx.parent.join("repo-a"), branch1).is_none(), "afs repair must conditionally remove crashed branch");
    let j1_files: Vec<PathBuf> = fs::read_dir(home.join("journals"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().contains(&format!("apply-{pid1}")))
        .collect();
    assert_eq!(j1_files.len(), 1);
    let j1_json: serde_json::Value = serde_json::from_slice(&fs::read(&j1_files[0]).unwrap()).unwrap();
    assert_eq!(j1_json["phase"], "rolled_back");

    // Scenario 2: crash after Repo A branch created; human MOVES Repo A branch to a different commit -> `afs repair` MUST NOT delete human's branch!
    let branch2 = "review/crash-human-moved";
    // Identical content reuses the immutable delivery with a new target.
    let plan2 = afs_json(home, &["apply", "--delivery", &did1, "--branch", branch2, "--dry-run"]);
    assert_eq!(plan2["branch"], branch2);
    let pid2 = plan2["plan_id"].as_str().unwrap();

    let crash_out2 = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "apply", "--delivery", &did1, "--confirm", pid2])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("AETHERFS_TEST_ABORT_APPLY_AFTER_REPO", "repo-a")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run crashing afs 2");
    assert!(!crash_out2.status.success());
    let cand_a = ref_oid(&fx.parent.join("repo-a"), branch2).unwrap();

    // Human creates a new commit and moves refs/heads/<branch2> to it while system is "down".
    let tree_oid = git(&fx.parent.join("repo-a"), &["rev-parse", &format!("{cand_a}^{{tree}}")]);
    let human_commit = git(
        &fx.parent.join("repo-a"),
        &["commit-tree", &tree_oid, "-p", &cand_a, "-m", "human fix on review branch"],
    );
    git(&fx.parent.join("repo-a"), &["update-ref", &format!("refs/heads/{branch2}"), &human_commit]);

    let repair2 = afs_json(home, &["repair"]);
    assert_eq!(repair2["errors"].as_array().unwrap().len(), 0, "conditional skip of moved ref is NOT an error: {repair2}");
    assert_eq!(
        ref_oid(&fx.parent.join("repo-a"), branch2).unwrap(),
        human_commit,
        "human's commit on moved branch must NEVER be deleted by conditional compensation"
    );
    assert!(ref_oid(&fx.parent.join("repo-b"), branch2).is_none());

    // Re-running repair is idempotent and leaves the human commit intact.
    let repair3 = afs_json(home, &["repair"]);
    assert_eq!(repair3["errors"].as_array().unwrap().len(), 0);
    assert_eq!(ref_oid(&fx.parent.join("repo-a"), branch2).unwrap(), human_commit);
}

#[test]
fn duplicate_delivery_is_skipped_and_revocation_retains_snapshots() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let base = afs_json(&home, &["spawn", "--name", "Report"]);
    let ws = base["workspace"]["ws_id"].as_str().unwrap();
    let make = ["delivery", "create", "--ws", ws, "--title", "First"];
    let d = afs_json(&home, &make);
    let did = d["delivery"]["delivery_id"].as_str().unwrap();
    let snapshots = || afs_json(&home, &["status", "--ws", ws])["snapshots"].clone();
    let before = snapshots();
    let raw = afs_raw(&home, &["delivery","create","--ws",ws,"--title","Other","--json-errors"]);
    assert_eq!(raw.status.code(), Some(3));
    let err: serde_json::Value = serde_json::from_slice(&raw.stdout).unwrap();
    assert_eq!(err["error"]["code"], "DELIVERY_UNCHANGED");
    assert_eq!(snapshots(), before);
    assert_eq!(afs_err(&home, &["delivery","revoke",did,"--ws","ws-other"]).0,2);
    let retired = afs_json(&home, &["delivery", "revoke", did, "--ws", ws]);
    assert_eq!(retired["revoked"], true);
    assert_eq!(retired["delivery"]["snapshot_id"],d["delivery"]["snapshot_id"]);
    assert_eq!(snapshots(), before);
    assert!(afs_json(&home, &["context", "--ws", ws])["latest_delivery"].is_null());
    assert_eq!(afs_json(&home, &["delivery", "list", "--ws", ws])["count"], 1);
    assert_ne!(afs_json(&home, &make)["delivery"]["delivery_id"], did);
}
