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
fn template_repo_cli_previews_renames_changes_ref_and_removes_only_the_registration() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let origin = tmp.path().join("origin");
    let first = init_repo(&origin);
    git(&origin, &["tag", "v1"]);
    fs::write(origin.join("README.md"), "v2").unwrap();
    git(&origin, &["commit", "-qam", "v2"]);
    let project = afs_json(&home, &["project", "create", "Template", "--no-default-ws"]);
    let pid = project["project"]["project_id"].as_str().unwrap();
    let add = afs_json(
        &home,
        &[
            "project",
            "add-repo",
            pid,
            "--rel",
            "repos/web",
            "--origin",
            origin.to_str().unwrap(),
        ],
    );
    let show = || afs_json(&home, &["project", "show", pid])["repos"].clone();
    let change = [
        "project",
        "update-repo",
        pid,
        "--rel",
        "repos/web",
        "--new-rel",
        "repos/site",
        "--ref",
        "v1",
    ];
    let mut dry = change.to_vec();
    dry.push("--dry-run");
    let plan = afs_json(&home, &dry);
    assert_eq!(plan["resolved_commit"], first);
    assert_eq!(plan["before"], add);
    assert_eq!(show()[0], add);
    let edited = afs_json(&home, &change);
    assert_eq!(edited["after"], plan["after"]);
    assert_eq!(show()[0]["default_ref"], "v1");
    let moved = afs_json(
        &home,
        &[
            "project",
            "rename-repo",
            pid,
            "--rel",
            "repos/site",
            "--to",
            "repos/ui",
        ],
    );
    assert_eq!(moved["after"]["default_ref"], "v1");
    let updated = afs_json(
        &home,
        &[
            "project",
            "update-repo",
            pid,
            "--rel",
            "repos/ui",
            "--ref",
            "HEAD",
        ],
    );
    assert_eq!(updated["after"]["default_ref"], "HEAD");
    assert!(
        !afs(&home, &["project", "update-repo", pid, "--rel", "repos/ui"])
            .status
            .success()
    );
    let remove = ["project", "remove-repo", pid, "--rel", "repos/ui"];
    let mut preview = remove.to_vec();
    preview.push("--dry-run");
    assert!(afs_json(&home, &preview)["after"].is_null());
    assert_eq!(show()[0], updated["after"]);
    assert_eq!(afs_json(&home, &remove)["before"], updated["after"]);
    assert!(show().as_array().unwrap().is_empty());
    assert!(!afs(&home, &remove).status.success());
    assert_eq!(fs::read_to_string(origin.join("README.md")).unwrap(), "v2");
}

#[test]
fn cli_project_spawn_repo_workflow() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let root = tmp.path().join("demo-root");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("AGENTS.md"), b"# Demo Rules\n").unwrap();
    let head_a = init_repo(&root.join("repo-a"));
    init_repo(&root.join("repo-b"));
    let extra_origin = tmp.path().join("extra-origin");
    let head_c = init_repo(&extra_origin);

    // Default clean state on dirty origin.
    fs::write(root.join("repo-a/wip.txt"), b"dirty wip").unwrap();
    fs::write(root.join("repo-a/README.md"), b"dirty edit").unwrap();

    // 1. afs project create with root + default workspace.
    let created = afs_json(
        &home,
        &[
            "project", "create", "Demo Project", "--root",
            root.to_str().unwrap(), "--description", "CLI demo project",
        ],
    );
    let pid = created["project"]["project_id"].as_str().unwrap().to_string();
    let default_ws_id = created["project"]["default_ws_id"]
        .as_str()
        .expect("default workspace created")
        .to_string();
    assert_eq!(created["repos"].as_array().unwrap().len(), 2);
    assert!(default_ws_id.starts_with("ws-"));
    assert!(!home
        .join("workspaces")
        .join(&default_ws_id)
        .join("work/repo-a/wip.txt")
        .exists());
    assert!(home
        .join("workspaces")
        .join(&default_ws_id)
        .join("work/AGENTS.md")
        .is_file());

    // 2. project list / show (human + JSON).
    let list_human = afs_ok(&home, &["project", "list"]);
    assert!(list_human.contains(&pid));
    assert!(list_human.contains("Demo Project"));
    let show = afs_json(&home, &["project", "show", &pid]);
    assert_eq!(show["project"]["name"], "Demo Project");
    assert_eq!(show["workspaces"].as_array().unwrap().len(), 1);

    // 3. project add-repo --rel --origin --ref.
    let added = afs_json(
        &home,
        &[
            "project", "add-repo", &pid, "--rel", "repos/extra", "--origin",
            extra_origin.to_str().unwrap(),
        ],
    );
    assert_eq!(added["rel_path"], "repos/extra");
    assert_eq!(added["default_ref"], "HEAD");

    // 4. spawn --project <PID> (clean by default).
    let spawned = afs_json(&home, &["spawn", "--project", &pid]);
    let task_ws = spawned["workspace"]["ws_id"].as_str().unwrap().to_string();
    assert_eq!(spawned["workspace"]["project_id"], pid);
    assert_eq!(spawned["workspace"]["include_local"], false);
    let task_work = home.join("workspaces").join(&task_ws).join("work");
    assert!(!task_work.join("repo-a/wip.txt").exists());
    assert!(task_work.join("repos/extra/README.md").is_file());
    assert_eq!(
        git(&task_work.join("repo-a"), &["rev-parse", "HEAD"]),
        head_a
    );

    // 5. spawn --project --include-local inherits dirty repo state and reports it.
    let local_spawn = afs_json(
        &home,
        &["spawn", "--project", &pid, "--include-local"],
    );
    assert_eq!(local_spawn["workspace"]["include_local"], true);
    let local_ws_id = local_spawn["workspace"]["ws_id"].as_str().unwrap();
    let local_status = afs_json(&home, &["status", "--ws", local_ws_id]);
    assert_eq!(local_status["inherited_changes"].as_array().unwrap().len(), 1);
    assert!(local_status["inherited_changes"][0]["files"]
        .as_array()
        .unwrap()
        .contains(&serde_json::json!("wip.txt")));
    assert_eq!(local_status["workspace_repos"].as_array().unwrap().len(), 3);

    // 6. afs repo add --ws --rel --origin --ref and --include-local.
    let repo_bound = afs_json(
        &home,
        &[
            "repo", "add", "--ws", &task_ws, "--rel", "extra/live", "--origin",
            extra_origin.to_str().unwrap(), "--ref", &head_c,
        ],
    );
    assert_eq!(repo_bound["base_commit"], head_c);
    assert_eq!(repo_bound["inherited_local"], false);

    let other_origin = tmp.path().join("other-origin");
    init_repo(&other_origin);
    fs::write(other_origin.join("local_only.txt"), b"local").unwrap();
    let repo_live = afs_json(
        &home,
        &[
            "repo", "add", "--ws", &task_ws, "--rel", "extra/local", "--origin",
            other_origin.to_str().unwrap(), "--include-local",
        ],
    );
    assert_eq!(repo_live["inherited_local"], true);
    assert!(task_work.join("extra/local/local_only.txt").is_file());

    // Status --ws human & global status JSON include projects.
    let status_human = afs_ok(&home, &["status", "--ws", &task_ws]);
    assert!(status_human.contains("git_repos ("));
    let global_status = afs_json(&home, &["status"]);
    assert_eq!(global_status["projects"].as_array().unwrap().len(), 1);

    // 7. CLI validation: --no-default-ws and invalid rel exit codes.
    let bare = afs_json(&home, &["project", "create", "Bare", "--no-default-ws"]);
    assert!(bare["project"]["default_ws_id"].is_null());
    let bad = afs(
        &home,
        &[
            "repo", "add", "--ws", &task_ws, "--rel", "../escape", "--origin",
            extra_origin.to_str().unwrap(),
        ],
    );
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn move_workspace_previews_guards_source_and_preserves_context() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let src = afs_json(&home, &["project", "create", "Source"]);
    let dst = afs_json(&home, &["project", "create", "Destination", "--no-default-ws"]);
    let ws = src["project"]["default_ws_id"].as_str().unwrap();
    let from = src["project"]["project_id"].as_str().unwrap();
    let to = dst["project"]["project_id"].as_str().unwrap();
    let args = ["project", "move-workspace", "--ws", ws, "--from", from, "--to", to];
    let mut preview = args.to_vec();
    preview.push("--dry-run");
    let plan = afs_json(&home, &preview);
    assert_eq!(plan["dry_run"], true);
    assert_eq!(plan["target_default_ws_id"], ws);
    let ctx = || afs_json(&home, &["context", "--ws", ws])["project"]["project_id"].clone();
    assert_eq!(ctx(), from);
    assert_eq!(afs_json(&home, &args)["changed"], true);
    assert_eq!(ctx(), to);
    assert_eq!(afs(&home, &args).status.code(), Some(3));
    assert_eq!(ctx(), to);
}

#[test]
fn edit_asset_title_by_id_and_read_it_in_new_processes() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("data");
    let project = afs_json(&home, &["project", "create", "Collection"]);
    let project_id = project["project"]["project_id"].as_str().unwrap();
    let ws = project["project"]["default_ws_id"].as_str().unwrap();
    let src = temp.path().join("sample.dat");
    fs::write(&src, b"shared file").unwrap();
    let data = afs_json(
        &home,
        &[
            "asset",
            "import",
            "--project",
            project_id,
            src.to_str().unwrap(),
        ],
    );
    let id = data["asset_id"].as_str().unwrap();
    assert_eq!(data["asset"]["display_name"], "sample.dat");
    afs_json(&home, &["asset", "mount", "--ws", ws, id]);
    let title = "Project / v5: 日本語";
    let args = ["asset", "set-display-name", "--project", project_id, id];
    assert!(!afs(&home, &args).status.success());
    let renamed = afs_json(&home, &[&args[..], &["--display-name", title]].concat());
    assert_eq!(renamed["mount_path"], "inputs/sample.dat");
    assert_eq!(renamed["asset"]["display_name"], title);
    assert_eq!(renamed["asset"]["digest"], data["asset"]["digest"]);
    let ctx = afs_json(&home, &["context", "--ws", ws]);
    assert_eq!(ctx["mounted_assets"][0]["display_name"], title);
    assert_eq!(ctx["mounted_assets"][0]["name"], "sample.dat");
    let stale = afs(
        &home,
        &[&args[..], &["--reset", "--if-current", "sample.dat"]].concat(),
    );
    assert_eq!(stale.status.code(), Some(3));
    assert_eq!(
        afs_json(&home, &["asset", "list", "--project", project_id])["assets"][0]["display_name"],
        title
    );
    assert_eq!(
        afs_json(&home, &[&args[..], &["--reset"]].concat())["asset"]["display_name"],
        "sample.dat"
    );
}
