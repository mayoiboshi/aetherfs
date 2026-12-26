use super::*;
use crate::{
    AddProjectRepoRequest, AddWorkspaceRepoRequest, CreateProjectRequest,
    DeliveryApplyDryRunRequest, DeliveryCreateRequest, is_git_url, repo_name_from_git_url,
    validate_git_url,
};

fn commit_all(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(
        repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=t@t.local",
            "commit",
            "--no-gpg-sign",
            "-m",
            message,
        ],
    );
    git(repo, &["rev-parse", "HEAD"])
}

fn file_url(path: &Path) -> String {
    format!("file://{}", path.to_string_lossy())
}

#[test]
fn git_url_validation_and_repo_name_helpers() {
    assert!(is_git_url("https://github.com/org/repo.git"));
    assert!(is_git_url("  http://host/org/repo  "));
    assert!(is_git_url("ssh://git@host/org/repo.git"));
    assert!(is_git_url("file:///tmp/repo.git"));
    assert!(is_git_url("git@github.com:org/repo.git"));
    assert!(is_git_url("user.name_1@host-1.example:group/repo.git"));

    assert!(!is_git_url(""));
    assert!(!is_git_url("-https://github.com/org/repo.git"));
    assert!(!is_git_url("--upload-pack=touch /tmp/pwn"));
    assert!(!is_git_url("ext::ssh://host/repo"));
    assert!(!is_git_url("fd::17"));
    assert!(!is_git_url("https://github.com/org/repo with space.git"));
    assert!(!is_git_url("git@github.com:repo\nname.git"));
    assert!(!is_git_url("/Users/me/local/repo"));
    assert!(!is_git_url("~/local/repo"));

    for bad in [
        "",
        "-oProxyCommand=evil",
        "ext::sh -c evil",
        "fd::3",
        "https:///missing-host",
        "https://host-only",
        "ssh://git@/repo",
        "file://",
        "file:///",
        "https://host/repo name.git",
        "ftp://host/repo.git",
        "git@host:",
        "git@:repo",
    ] {
        assert!(validate_git_url(bad).is_err(), "expected rejection for {bad}");
    }

    assert_eq!(
        repo_name_from_git_url("https://github.com/org/my-repo.git"),
        "my-repo"
    );
    assert_eq!(
        repo_name_from_git_url("https://github.com/org/my-repo.git/"),
        "my-repo"
    );
    assert_eq!(
        repo_name_from_git_url("ssh://git@host/org/service/"),
        "service"
    );
    assert_eq!(repo_name_from_git_url("git@host:group/sub/proj.git"), "proj");
    assert_eq!(repo_name_from_git_url("file:///tmp/foo bar.git"), "foo-bar");
    assert_eq!(repo_name_from_git_url("https://host/.git"), "repo");
}

#[test]
fn single_git_url_spawn_caches_mirror_fetches_updates_and_rejects_bad_inputs() {
    let (tmp, home, mgr) = setup();
    let remote = tmp.path().join("alpha-service-work");
    let head1 = init_git_repo(&remote);
    let url = file_url(&remote);

    let ws1 = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrl {
                url: url.clone(),
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws1.workspace.name, "alpha-service-work");
    assert_eq!(ws1.workspace.mode, "git");
    assert_eq!(ws1.workspace.base_commit.as_deref(), Some(head1.as_str()));
    assert!(ws1.paths.work.join("README.md").is_file());
    assert!(!ws1.workspace.include_local);

    let detail1 = mgr.workspace_detail(&ws1.workspace.ws_id).unwrap();
    assert_eq!(detail1.workspace_repos.len(), 1);
    assert_eq!(detail1.workspace_repos[0].rel_path, ".");
    let mirror_path = PathBuf::from(&detail1.workspace_repos[0].origin_path);
    assert!(mirror_path.starts_with(home.bases_dir().canonicalize().unwrap().join("git-remotes")));
    assert!(mirror_path.join(".git").is_dir());

    // Advance remote origin and verify second spawn fetches and picks up the new commit.
    fs::write(remote.join("v2.txt"), b"second version\n").unwrap();
    let head2 = commit_all(&remote, "second commit");
    assert_ne!(head1, head2);

    let ws2 = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrl {
                url: url.clone(),
                rev: None,
            },
            name: Some("second-spawn".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws2.workspace.base_commit.as_deref(), Some(head2.as_str()));
    assert_eq!(
        fs::read_to_string(ws2.paths.work.join("v2.txt")).unwrap(),
        "second version\n"
    );
    assert!(
        ws2.workspace
            .origin_path
            .starts_with(home.bases_dir().canonicalize().unwrap().to_string_lossy().as_ref())
    );

    // Explicit remote branch name resolution.
    git(&remote, &["checkout", "-b", "feature/x"]);
    fs::write(remote.join("branch.txt"), b"branch content\n").unwrap();
    let branch_head = commit_all(&remote, "feature commit");
    git(&remote, &["checkout", "main"]);

    let ws_branch = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrl {
                url: url.clone(),
                rev: Some("feature/x".into()),
            },
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        ws_branch.workspace.base_commit.as_deref(),
        Some(branch_head.as_str())
    );
    assert!(ws_branch.paths.work.join("branch.txt").is_file());

    // include_local rejection and option-injection URLs.
    let err_inc = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrl {
                url: url.clone(),
                rev: None,
            },
            include_local: true,
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err_inc.exit_code(), 2);

    let err_inj = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrl {
                url: "--upload-pack=touch /tmp/aetherfs-pwn-test".into(),
                rev: None,
            },
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err_inj.exit_code(), 2);

    let err_ext = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrl {
                url: "ext::sh -c 'touch /tmp/aetherfs-pwn-test'".into(),
                rev: None,
            },
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err_ext.exit_code(), 2);
    assert!(!Path::new("/tmp/aetherfs-pwn-test").exists());
}

#[test]
fn multi_git_urls_spawn_and_delivery_apply_creates_local_review_branches_only() {
    let (tmp, home, mgr) = setup();
    let remote_a = tmp.path().join("repo-alpha");
    let remote_b = tmp.path().join("repo-beta");
    let head_a = init_git_repo(&remote_a);
    let head_b = init_git_repo(&remote_b);
    let url_a = file_url(&remote_a);
    let url_b = file_url(&remote_b);

    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrls {
                urls: vec![url_a.clone(), url_b.clone()],
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws.workspace.mode, "generic");
    assert!(ws.paths.work.join("repos/repo-alpha/.git").is_dir());
    assert!(ws.paths.work.join("repos/repo-beta/.git").is_dir());
    assert!(ws.paths.work.join("AGENTS.md").is_file());

    let detail = mgr.workspace_detail(&ws.workspace.ws_id).unwrap();
    assert_eq!(detail.workspace_repos.len(), 2);
    let ra = detail
        .workspace_repos
        .iter()
        .find(|r| r.rel_path == "repos/repo-alpha")
        .unwrap();
    let rb = detail
        .workspace_repos
        .iter()
        .find(|r| r.rel_path == "repos/repo-beta")
        .unwrap();
    assert_eq!(ra.base_commit, head_a);
    assert_eq!(rb.base_commit, head_b);
    assert!(
        ra.origin_path
            .starts_with(home.bases_dir().canonicalize().unwrap().to_string_lossy().as_ref())
    );
    assert!(
        rb.origin_path
            .starts_with(home.bases_dir().canonicalize().unwrap().to_string_lossy().as_ref())
    );

    // Duplicate basenames from two different URLs get -2 suffixes.
    let parent2 = tmp.path().join("second-parent");
    let remote_dup = parent2.join("repo-alpha");
    init_git_repo(&remote_dup);
    let ws_dup = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrls {
                urls: vec![file_url(&remote_a), file_url(&remote_dup)],
                rev: None,
            },
            ..Default::default()
        })
        .unwrap();
    assert!(ws_dup.paths.work.join("repos/repo-alpha/.git").is_dir());
    assert!(ws_dup.paths.work.join("repos/repo-alpha-2/.git").is_dir());

    // Modify A, leave B untouched: freeze and apply into local review branches on mirrors.
    fs::write(
        ws.paths.work.join("repos/repo-alpha/new-feature.txt"),
        b"delivered change\n",
    )
    .unwrap();
    let d = mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: ws.workspace.ws_id.clone(),
            title: "multi git url delivery".into(),
            summary: None,
            evidence: vec![],
            commit_message: Some("candidate A".into()),
            branch: Some("review/git-url-test".into()),
        })
        .unwrap();
    assert_eq!(d.delivery.status, "frozen");

    let plan = mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: d.delivery.delivery_id.clone(),
            branch: None,
            target_dir: None,
        })
        .unwrap();
    assert!(plan.confirmable, "conflicts: {:?}", plan.conflicts);
    let plan_id = plan.plan_id.clone().unwrap();
    let applied = mgr
        .apply_delivery_confirm(&d.delivery.delivery_id, &plan_id)
        .unwrap();
    assert!(applied.applied);

    let da = d
        .repos
        .iter()
        .find(|r| r.rel_path == "repos/repo-alpha")
        .unwrap();
    let mirror_a = PathBuf::from(&da.origin_path);
    let target_ref = format!("refs/heads/{}", da.target_branch);
    assert_eq!(
        git(&mirror_a, &["rev-parse", &target_ref]),
        da.candidate_commit
    );

    // Original remotes are never touched: no review branch, HEAD unchanged, worktree clean.
    assert_eq!(git(&remote_a, &["rev-parse", "HEAD"]), head_a);
    assert_eq!(git(&remote_a, &["rev-parse", "main"]), head_a);
    assert_eq!(git(&remote_b, &["rev-parse", "main"]), head_b);
    assert_eq!(git(&remote_a, &["status", "--porcelain"]), "");
    assert!(!crate::git_util::git_success(
        &remote_a,
        &["show-ref", "--verify", "--quiet", &target_ref]
    ));
    assert!(!crate::git_util::git_success(
        &remote_b,
        &["show-ref", "--verify", "--quiet", &target_ref]
    ));
}

#[test]
fn project_and_workspace_add_repo_with_origin_url() {
    let (tmp, home, mgr) = setup();
    let remote_x = tmp.path().join("service-x");
    let remote_y = tmp.path().join("lib-y");
    init_git_repo(&remote_x);
    let head_y = init_git_repo(&remote_y);

    let proj = mgr
        .project_create(CreateProjectRequest {
            name: "Remote Project".into(),
            root_path: None,
            description: None,
            create_default_workspace: false,
        })
        .unwrap();
    let pid = proj.project.project_id.clone();

    let added = mgr
        .project_add_repo(AddProjectRepoRequest {
            project_id: pid.clone(),
            rel_path: "".into(),
            origin_path: PathBuf::new(),
            default_ref: None,
            origin_url: Some(file_url(&remote_x)),
        })
        .unwrap();
    assert_eq!(added.rel_path, "repos/service-x");
    assert!(
        added
            .origin_path
            .starts_with(home.bases_dir().canonicalize().unwrap().to_string_lossy().as_ref())
    );

    // Also auto-detect git URL passed in origin_path.
    let added2 = mgr
        .project_add_repo(AddProjectRepoRequest {
            project_id: pid.clone(),
            rel_path: "".into(),
            origin_path: PathBuf::from(file_url(&remote_y)),
            default_ref: None,
            origin_url: None,
        })
        .unwrap();
    assert_eq!(added2.rel_path, "repos/lib-y");

    let spawned = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            project_id: Some(pid.clone()),
            ..Default::default()
        })
        .unwrap();
    assert!(spawned.paths.work.join("repos/service-x/README.md").is_file());
    assert!(spawned.paths.work.join("repos/lib-y/README.md").is_file());

    // Single git-url with a project having non-root repos also populates project repos cleanly.
    let ws_from_url = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrl {
                url: file_url(&remote_x),
                rev: None,
            },
            project_id: Some(pid.clone()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ws_from_url.workspace.mode, "git");
    assert!(ws_from_url.paths.work.join("README.md").is_file());
    assert!(ws_from_url.paths.work.join("repos/lib-y/README.md").is_file());

    // workspace_add_repo with origin_url auto-derives repos/<name>.
    let target_ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            ..Default::default()
        })
        .unwrap();
    let wr = mgr
        .workspace_add_repo(AddWorkspaceRepoRequest {
            ws_id: target_ws.workspace.ws_id.clone(),
            rel_path: "".into(),
            origin_path: PathBuf::new(),
            rev: None,
            include_local: false,
            origin_url: Some(file_url(&remote_y)),
        })
        .unwrap();
    assert_eq!(wr.rel_path, "repos/lib-y");
    assert_eq!(wr.base_commit, head_y);
    assert!(target_ws.paths.work.join("repos/lib-y/README.md").is_file());

    let err_local = mgr
        .workspace_add_repo(AddWorkspaceRepoRequest {
            ws_id: target_ws.workspace.ws_id.clone(),
            rel_path: "".into(),
            origin_path: PathBuf::new(),
            rev: None,
            include_local: true,
            origin_url: Some(file_url(&remote_y)),
        })
        .unwrap_err();
    assert_eq!(err_local.exit_code(), 2);

    // Empty GitUrls list is a usage error.
    let err_empty = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::GitUrls {
                urls: vec![],
                rev: None,
            },
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err_empty.exit_code(), 2);
}
