use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_afs")
}

fn afs(home: &Path, args: &[&str]) -> Output {
    let mut full = vec!["--home", home.to_str().unwrap()];
    full.extend_from_slice(args);
    Command::new(bin())
        .args(&full)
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

fn afs_json(home: &Path, args: &[&str]) -> serde_json::Value {
    let mut full = args.to_vec();
    full.push("--json");
    let text = afs_ok(home, &full);
    serde_json::from_str(&text).expect("valid JSON output")
}

fn git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_repo(path: &Path) {
    fs::create_dir_all(path).unwrap();
    git(path, &["init", "-b", "main"]);
    git(path, &["config", "user.name", "Test"]);
    git(path, &["config", "user.email", "test@example.com"]);
    fs::write(path.join("README.md"), b"init\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-m", "initial"]);
}

fn run_git_stdout(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("git");
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn git_out(cwd: &Path, args: &[&str]) -> String {
    run_git_stdout(cwd, args)
}

#[test]
fn spawn_from_autodetect_and_human_multirepo_status_apply() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let parent = tmp.path().join("adc-cross-domain");
    init_repo(&parent.join("repo-a"));
    init_repo(&parent.join("repo-b"));
    fs::write(parent.join("top-level.txt"), b"plain file\n").unwrap();

    let help = afs_ok(&home, &["spawn", "--help"]);
    assert!(
        help.contains("multi-repo parent directory"),
        "help missing auto-detect text: {help}"
    );
    assert!(
        help.contains("defaults to source directory basename"),
        "help missing basename default text: {help}"
    );

    let spawn = afs_json(&home, &["spawn", "--from", parent.to_str().unwrap()]);
    assert_eq!(spawn["workspace"]["name"].as_str(), Some("adc-cross-domain"));
    assert_eq!(spawn["workspace"]["mode"].as_str(), Some("generic"));
    let ws_id = spawn["workspace"]["ws_id"].as_str().unwrap().to_string();

    let ws_work = home.join("workspaces").join(&ws_id).join("work");
    fs::write(ws_work.join("repo-a/new.txt"), b"change a\n").unwrap();
    git(&ws_work.join("repo-a"), &["add", "-A"]);
    git(&ws_work.join("repo-a"), &["commit", "-m", "feat in repo-a"]);
    fs::write(ws_work.join("repo-b/uncommitted.txt"), b"wip\n").unwrap();

    let status_human = afs_ok(&home, &["status", "--ws", &ws_id]);
    assert!(
        status_human.contains("git_repos (2):"),
        "status missing git_repos:\n{status_human}"
    );
    assert!(
        status_human.contains("repo-a: branch=main, HEAD="),
        "status missing repo-a line:\n{status_human}"
    );
    assert!(status_human.contains("dirty"), "status missing dirty marker:\n{status_human}");
    assert!(status_human.contains("clean"), "status missing clean marker:\n{status_human}");

    let dry_human = afs_ok(
        &home,
        &["apply", "--ws", &ws_id, "--branch", "agent/multi-test", "--dry-run"],
    );
    assert!(
        dry_human.contains("sub-repos (2):"),
        "dry-run missing sub-repos:\n{dry_human}"
    );
    assert!(
        dry_human.contains("repo-a -> branch agent/multi-test"),
        "dry-run missing repo-a result:\n{dry_human}"
    );
    assert!(
        dry_human.contains("repo-b -> branch agent/multi-test"),
        "dry-run missing repo-b result:\n{dry_human}"
    );

    // Raw mutable apply without --dry-run must be refused with DELIVERY_CONFIRM_REQUIRED (exit 3).
    let raw_apply = afs(
        &home,
        &[
            "apply",
            "--ws",
            &ws_id,
            "--branch",
            "agent/multi-test",
            "--commit-message",
            "wip in repo-b",
        ],
    );
    assert_eq!(raw_apply.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&raw_apply.stderr).contains("DELIVERY_CONFIRM_REQUIRED"));

    let delivery = afs_json(
        &home,
        &[
            "delivery",
            "create",
            "--ws",
            &ws_id,
            "--title",
            "multi test",
            "--branch",
            "agent/multi-test",
            "--commit-message",
            "wip in repo-b",
        ],
    );
    let delivery_id = delivery["delivery"]["delivery_id"].as_str().unwrap().to_string();
    let plan = afs_json(
        &home,
        &["apply", "--delivery", &delivery_id, "--dry-run", "--branch", "agent/multi-test"],
    );
    assert_eq!(plan["confirmable"], true, "plan conflicts: {plan}");
    let plan_id = plan["plan_id"].as_str().unwrap().to_string();
    let apply_human = afs_ok(
        &home,
        &["apply", "--delivery", &delivery_id, "--confirm", &plan_id],
    );
    assert!(
        apply_human.contains("applied"),
        "apply output missing applied status:\n{apply_human}"
    );
    assert!(
        apply_human.contains("repo-a -> branch agent/multi-test"),
        "apply output missing repo-a:\n{apply_human}"
    );
    assert!(
        apply_human.contains("repo-b -> branch agent/multi-test"),
        "apply output missing repo-b:\n{apply_human}"
    );
    // Frozen candidate for repo-b preserved agent commit from repo-a and committed B's WIP.
    let repo_a_head = run_git_stdout(&ws_work.join("repo-a"), &["rev-parse", "HEAD"]);
    assert_eq!(git_out(&parent.join("repo-a"), &["rev-parse", "refs/heads/agent/multi-test"]), repo_a_head);

    let single = tmp.path().join("single-proj");
    init_repo(&single);
    let s_spawn = afs_json(&home, &["spawn", "--from", single.to_str().unwrap()]);
    assert_eq!(s_spawn["workspace"]["mode"].as_str(), Some("git"));
    assert_eq!(s_spawn["workspace"]["name"].as_str(), Some("single-proj"));
}

#[test]
fn scaffold_layout_and_view_code_materialize_readonly_view() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");

    // Root-git workspaces do NOT auto-scaffold; non-root-Git workspaces scaffold by default.
    let spawn = afs_json(&home, &["spawn", "--name", "standard-ws"]);
    let ws_id = spawn["workspace"]["ws_id"].as_str().unwrap().to_string();
    let work = home.join("workspaces").join(&ws_id).join("work");

    for file in ["AGENTS.md", "STATUS.md"] {
        assert!(work.join(file).is_file(), "expected scaffold file {file}");
    }
    for dir in ["inputs", "docs", "repos", "artifacts", "scratch"] {
        assert!(work.join(dir).is_dir(), "expected scaffold dir {dir}/");
    }

    // --no-scaffold opts out of scaffolding.
    let no_scaf = afs_json(&home, &["spawn", "--name", "bare-ws", "--no-scaffold"]);
    let no_scaf_id = no_scaf["workspace"]["ws_id"].as_str().unwrap().to_string();
    assert!(!home.join("workspaces").join(&no_scaf_id).join("work/AGENTS.md").exists());

    // Write a file into repos/demo and verify publish resolution prefers work/artifacts/.
    let repo = work.join("repos/demo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("hello.txt"), b"hello code view\n").unwrap();
    fs::write(work.join("artifacts/report.md"), b"# report\n").unwrap();
    let pub_res = afs_json(&home, &["publish", "--ws", &ws_id, "report.md", "--title", "Report"]);
    assert_eq!(pub_res["rel_path"].as_str(), Some("report.md"));

    // `afs view code --json` materializes the external read-only view.
    let view = afs_json(&home, &["view", "code", "--ws", &ws_id]);
    assert_eq!(view["ws_id"].as_str(), Some(ws_id.as_str()));
    let view_path = std::path::PathBuf::from(view["path"].as_str().unwrap());
    let file_count = view["file_count"].as_u64().unwrap();
    assert!(file_count >= 1, "expected at least one code file, got {view}");
    assert!(view_path.is_dir(), "view path must exist: {}", view_path.display());
    let actual = view_path.canonicalize().unwrap();
    let other = home.join("unrelated/views");
    fs::create_dir_all(&other).unwrap();
    assert!(!actual.starts_with(other.canonicalize().unwrap()));
    assert!(
        actual.starts_with(home.join("views").canonicalize().unwrap()),
        "view path must live under <home>/views: {}",
        view_path.display()
    );
    assert!(
        view_path.join("demo/hello.txt").is_file(),
        "expected repos/ prefix stripped in code view: {}",
        view_path.display()
    );

    // Human-readable summary also works.
    let human = afs_ok(&home, &["view", "code", "--ws", &ws_id]);
    assert!(human.contains("Read-only code view"), "unexpected human output: {human}");
    assert!(human.contains(view_path.to_str().unwrap()), "human output missing path: {human}");
}
