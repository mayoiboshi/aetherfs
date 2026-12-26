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
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(path: &Path) -> String {
    fs::create_dir_all(path).unwrap();
    git(path, &["init", "-b", "main"]);
    git(path, &["config", "user.name", "CLI Test"]);
    git(path, &["config", "user.email", "cli@test.local"]);
    fs::write(path.join("README.md"), b"# repo\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-m", "init"]);
    git(path, &["rev-parse", "HEAD"])
}

#[test]
fn cli_git_url_spawn_and_repo_add() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let remote_a = tmp.path().join("cli-remote-a");
    let remote_b = tmp.path().join("cli-remote-b");
    let head_a = init_repo(&remote_a);
    init_repo(&remote_b);
    let url_a = format!("file://{}", remote_a.display());
    let url_b = format!("file://{}", remote_b.display());

    // afs spawn --git-url <url>
    let spawned = afs_json(&home, &["spawn", "--git-url", &url_a]);
    assert_eq!(spawned["workspace"]["name"], "cli-remote-a");
    assert_eq!(spawned["workspace"]["mode"], "git");
    assert_eq!(spawned["workspace"]["base_commit"], head_a);
    let work = Path::new(spawned["paths"]["work"].as_str().unwrap());
    assert!(work.join("README.md").is_file());

    // afs spawn --git-url u1 --git-url u2 --name multi
    let multi = afs_json(
        &home,
        &[
            "spawn",
            "--git-url",
            &url_a,
            "--git-url",
            &url_b,
            "--name",
            "multi-remote",
        ],
    );
    assert_eq!(multi["workspace"]["name"], "multi-remote");
    let multi_work = Path::new(multi["paths"]["work"].as_str().unwrap());
    assert!(multi_work.join("repos/cli-remote-a/.git").is_dir());
    assert!(multi_work.join("repos/cli-remote-b/.git").is_dir());

    // afs spawn --from <git-url> --ref main
    let from_url = afs_json(&home, &["spawn", "--from", &url_b, "--ref", "main"]);
    assert_eq!(from_url["workspace"]["mode"], "git");
    assert_eq!(from_url["workspace"]["name"], "cli-remote-b");

    // Option conflicts and invalid flags exit with code 2.
    for bad_args in [
        vec!["spawn", "--git-url", &url_a, "--git", remote_a.to_str().unwrap()],
        vec!["spawn", "--git-url", &url_a, "--from", &url_a],
        vec!["spawn", "--git-url", &url_a, "--include-local"],
        vec!["project", "add-repo", "proj-nonexistent", "--rel", "x"],
        vec!["repo", "add", "--ws", "ws-nonexistent"],
    ] {
        let out = afs(&home, &bad_args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {:?}: stdout={} stderr={}",
            bad_args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // afs project add-repo ... --url <url> (auto rel)
    let proj = afs_json(
        &home,
        &["project", "create", "remote-proj", "--no-default-ws"],
    );
    let pid = proj["project"]["project_id"].as_str().unwrap().to_string();
    let added = afs_json(&home, &["project", "add-repo", &pid, "--url", &url_a]);
    assert_eq!(added["rel_path"], "repos/cli-remote-a");

    // Spawn from project to verify baseline cloning from remote mirror.
    let proj_ws = afs_json(&home, &["spawn", "--project", &pid]);
    let proj_work = Path::new(proj_ws["paths"]["work"].as_str().unwrap());
    assert!(proj_work.join("repos/cli-remote-a/README.md").is_file());

    // afs repo add --ws <id> --url <url> (auto rel)
    let bound = afs_json(
        &home,
        &[
            "repo",
            "add",
            "--ws",
            spawned["workspace"]["ws_id"].as_str().unwrap(),
            "--url",
            &url_b,
        ],
    );
    assert_eq!(bound["rel_path"], "repos/cli-remote-b");
    assert!(work.join("repos/cli-remote-b/README.md").is_file());

    // --origin with URL string also works.
    let bound2 = afs_json(
        &home,
        &[
            "repo",
            "add",
            "--ws",
            spawned["workspace"]["ws_id"].as_str().unwrap(),
            "--origin",
            &url_a,
            "--rel",
            "custom/name-a",
        ],
    );
    assert_eq!(bound2["rel_path"], "custom/name-a");
    assert!(work.join("custom/name-a/README.md").is_file());
}
