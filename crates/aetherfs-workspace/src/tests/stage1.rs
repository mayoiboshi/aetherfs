use super::*;
use crate::{
    AddProjectRepoRequest, AddWorkspaceRepoRequest, CreateProjectRequest,
};

#[test]
fn project_create_discovers_repos_and_spawns_clean_default_workspace() {
    let (tmp, _home, mgr) = setup();
    let root = tmp.path().join("suite-root");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("AGENTS.md"), b"# Project Rules\n").unwrap();
    fs::write(root.join("docs/spec.md"), b"spec v1\n").unwrap();
    init_subrepo(&root.join("svc-a"), "svc-a");
    init_subrepo(&root.join("libs/svc-b"), "svc-b");

    let head_a = git(&root.join("svc-a"), &["rev-parse", "HEAD"]);
    fs::write(root.join("svc-a/uncommitted.txt"), b"local wip").unwrap();
    fs::write(root.join("svc-a/code.txt"), b"dirty local edit").unwrap();
    fs::write(root.join("docs/uncommitted-note.md"), b"draft note").unwrap();

    let detail = mgr
        .project_create(CreateProjectRequest {
            name: "Cross Domain".into(),
            root_path: Some(root.clone()),
            description: Some("multi repo project".into()),
            create_default_workspace: true,
        })
        .unwrap();
    assert!(detail.project.project_id.starts_with("proj-"));
    assert_eq!(detail.project.name, "Cross Domain");
    assert_eq!(detail.project.description, "multi repo project");
    let default_ws_id = detail
        .project
        .default_ws_id
        .as_deref()
        .expect("default workspace persisted");
    assert_eq!(detail.workspaces.len(), 1);
    assert_eq!(detail.workspaces[0].ws_id, default_ws_id);
    assert_eq!(
        detail.workspaces[0].project_id.as_deref(),
        Some(detail.project.project_id.as_str())
    );
    assert_eq!(
        detail.repos.iter().map(|r| r.rel_path.as_str()).collect::<Vec<_>>(),
        vec!["libs/svc-b", "svc-a"]
    );

    // Default workspace starts from clean committed baselines and inherits top-level docs.
    let ws_paths = mgr.workspace_paths(default_ws_id).unwrap();
    assert!(!ws_paths.work.join("svc-a/uncommitted.txt").exists());
    assert_eq!(
        fs::read_to_string(ws_paths.work.join("svc-a/code.txt")).unwrap(),
        "initial content for svc-a\n"
    );
    assert_eq!(
        git(&ws_paths.work.join("svc-a"), &["rev-parse", "HEAD"]),
        head_a
    );
    assert_eq!(
        fs::read_to_string(ws_paths.work.join("AGENTS.md")).unwrap(),
        "# Project Rules\n"
    );
    assert_eq!(
        fs::read_to_string(ws_paths.work.join("docs/spec.md")).unwrap(),
        "spec v1\n"
    );
    let ws_detail = mgr.workspace_detail(default_ws_id).unwrap();
    assert_eq!(ws_detail.workspace_repos.len(), 2);
    assert!(ws_detail.workspace_repos.iter().all(|r| !r.inherited_local));
    assert!(ws_detail.inherited_changes.is_empty());

    // Project list / show / add-repo + validation.
    assert_eq!(mgr.project_list().unwrap().len(), 1);
    let external = tmp.path().join("external-repo");
    let external_head = init_git_repo(&external);
    let added = mgr
        .project_add_repo(AddProjectRepoRequest {
            project_id: detail.project.project_id.clone(),
            rel_path: "./repos/ext/".into(),
            origin_path: external.clone(),
            default_ref: None,
            origin_url: None,
        })
        .unwrap();
    assert_eq!(added.rel_path, "repos/ext");
    assert_eq!(added.default_ref, "HEAD");

    for bad_rel in ["../escape", "/abs/path", "a/../../b"] {
        let err = mgr
            .project_add_repo(AddProjectRepoRequest {
                project_id: detail.project.project_id.clone(),
                rel_path: bad_rel.into(),
                origin_path: external.clone(),
                default_ref: None,
                origin_url: None,
            })
            .unwrap_err();
        assert_eq!(err.exit_code(), 2, "expected usage error for {bad_rel}");
    }

    // Spawn another workspace from the project; default_ws_id stays unchanged.
    let task_ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            project_id: Some(detail.project.project_id.clone()),
            include_local: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        task_ws.workspace.project_id.as_deref(),
        Some(detail.project.project_id.as_str())
    );
    assert!(task_ws.workspace.include_local);
    assert_eq!(
        fs::read_to_string(task_ws.paths.work.join("svc-a/uncommitted.txt")).unwrap(),
        "local wip"
    );
    assert_eq!(
        fs::read_to_string(task_ws.paths.work.join("repos/ext/tracked.txt")).unwrap(),
        "line1\nline2\nline3\n"
    );
    let svc_a_wr = mgr
        .store()
        .db()
        .get_workspace_repo(&task_ws.workspace.ws_id, "svc-a")
        .unwrap()
        .unwrap();
    assert_eq!(svc_a_wr.base_commit, head_a);
    let task_detail = mgr.workspace_detail(&task_ws.workspace.ws_id).unwrap();
    assert_eq!(task_detail.workspace_repos.len(), 3);
    assert!(task_detail.workspace_repos.iter().all(|r| r.inherited_local));
    let inherited = &task_detail.inherited_changes;
    assert!(inherited.iter().any(|c| c.repo_rel == "svc-a"
        && c.files.contains(&"uncommitted.txt".to_string())
        && c.files.contains(&"code.txt".to_string())));
    assert!(inherited.iter().all(|c| !c.repo_rel.starts_with("repos/ext")));

    let proj_after = mgr.project_show(&detail.project.project_id).unwrap();
    assert_eq!(proj_after.project.default_ws_id.as_deref(), Some(default_ws_id));
    assert_eq!(proj_after.workspaces.len(), 2);
    assert_eq!(
        git(&external, &["rev-parse", "HEAD"]),
        external_head
    );

    // Project without default workspace.
    let bare_proj = mgr
        .project_create(CreateProjectRequest {
            name: "No Default".into(),
            root_path: None,
            description: None,
            create_default_workspace: false,
        })
        .unwrap();
    assert!(bare_proj.project.default_ws_id.is_none());
    assert!(bare_proj.workspaces.is_empty());
}

#[test]
fn multi_repo_spawn_clean_vs_include_local_and_per_repo_env() {
    let (tmp, _home, mgr) = setup();
    let (lock_path, _env_rec) = make_pnpm_env_base(&mgr, tmp.path());

    let parent = tmp.path().join("multi-baseline");
    fs::create_dir_all(parent.join("docs")).unwrap();
    fs::write(parent.join("docs/keep.md"), b"keep docs\n").unwrap();
    fs::write(parent.join("AGENTS.md"), b"# Top Rules\n").unwrap();

    let repo_a = parent.join("apps/web");
    init_subrepo(&repo_a, "web");
    fs::write(repo_a.join(".gitignore"), b"node_modules/\n").unwrap();
    fs::copy(&lock_path, repo_a.join("pnpm-lock.yaml")).unwrap();
    git(&repo_a, &["add", ".gitignore", "pnpm-lock.yaml"]);
    git(&repo_a, &["commit", "-m", "add lockfile"]);
    let commit_a = git(&repo_a, &["rev-parse", "HEAD"]);

    let repo_b = parent.join("svc-b");
    init_subrepo(&repo_b, "svc-b");
    let commit_b = git(&repo_b, &["rev-parse", "HEAD"]);

    // Dirty state: untracked, modified tracked, ignored dependency dirs, and an extra commit in B.
    fs::write(repo_a.join("uncommitted.txt"), b"dirty A").unwrap();
    fs::write(repo_a.join("code.txt"), b"dirty tracked A").unwrap();
    fs::create_dir_all(repo_a.join("node_modules/junk")).unwrap();
    fs::write(repo_a.join("node_modules/junk/a.js"), b"junk").unwrap();
    fs::write(repo_b.join("new_commit.txt"), b"committed ahead").unwrap();
    git(&repo_b, &["add", "-A"]);
    git(&repo_b, &["commit", "-m", "local commit in B"]);
    let local_head_b = git(&repo_b, &["rev-parse", "HEAD"]);
    assert_ne!(local_head_b, commit_b);
    fs::write(repo_b.join("dirty_b.txt"), b"dirty B").unwrap();

    let env_for_a = mgr
        .store()
        .build_env_base(
            "pnpm",
            &repo_a.join("pnpm-lock.yaml"),
            &tmp.path().join("pnpm-fixture/src_node_modules"),
            Path::new("node_modules"),
            None,
        )
        .unwrap();

    let clean = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: parent.clone() },
            env: EnvMountSpec::Auto,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(clean.workspace.mode, "generic");
    assert!(!clean.workspace.include_local);
    assert_eq!(
        git(&clean.paths.work.join("apps/web"), &["rev-parse", "HEAD"]),
        commit_a
    );
    assert_eq!(
        git(&clean.paths.work.join("svc-b"), &["rev-parse", "HEAD"]),
        local_head_b,
        "clean baseline starts at committed HEAD (including new commits) without uncommitted edits"
    );
    assert!(!clean.paths.work.join("apps/web/uncommitted.txt").exists());
    assert!(!clean.paths.work.join("apps/web/node_modules/junk").exists());
    assert!(clean.paths.work.join("svc-b/new_commit.txt").exists());
    assert!(!clean.paths.work.join("svc-b/dirty_b.txt").exists());
    assert_eq!(
        fs::read_to_string(clean.paths.work.join("docs/keep.md")).unwrap(),
        "keep docs\n"
    );
    assert_eq!(
        fs::read_to_string(clean.paths.work.join("AGENTS.md")).unwrap(),
        "# Top Rules\n"
    );
    let clean_detail = mgr.workspace_detail(&clean.workspace.ws_id).unwrap();
    assert_eq!(clean_detail.workspace_repos.len(), 2);
    assert!(clean_detail.inherited_changes.is_empty());
    let wr_a = clean_detail
        .workspace_repos
        .iter()
        .find(|r| r.rel_path == "apps/web")
        .unwrap();
    assert_eq!(wr_a.base_commit, commit_a);
    assert!(!wr_a.inherited_local);
    assert_eq!(
        wr_a.env_id.as_deref(),
        Some(env_for_a.env_id.as_str()),
        "sub-repo pnpm lockfile should mount matching env_base"
    );
    assert_eq!(
        fs::read_to_string(clean.paths.work.join("apps/web/node_modules/pkg/index.js")).unwrap(),
        "export default 123;\n"
    );

    let live = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: parent.clone() },
            include_local: true,
            env: EnvMountSpec::Auto,
            ..Default::default()
        })
        .unwrap();
    assert!(live.workspace.include_local);
    assert_eq!(
        fs::read_to_string(live.paths.work.join("apps/web/uncommitted.txt")).unwrap(),
        "dirty A"
    );
    assert_eq!(
        git(&live.paths.work.join("svc-b"), &["rev-parse", "HEAD"]),
        local_head_b
    );
    assert_eq!(
        fs::read_to_string(live.paths.work.join("svc-b/dirty_b.txt")).unwrap(),
        "dirty B"
    );
    let live_detail = mgr.workspace_detail(&live.workspace.ws_id).unwrap();
    assert_eq!(live_detail.workspace_repos.len(), 2);
    assert!(live_detail.workspace_repos.iter().all(|r| r.inherited_local));
    assert!(live_detail.inherited_changes.iter().any(|c| c.repo_rel == "apps/web"
        && c.files.contains(&"uncommitted.txt".to_string())));
    assert!(live_detail.inherited_changes.iter().any(|c| c.repo_rel == "svc-b"
        && c.files.contains(&"dirty_b.txt".to_string())));
}

#[test]
fn workspace_add_repo_binds_explicit_baselines_and_mounts_env() {
    let (tmp, _home, mgr) = setup();
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Empty,
            env: EnvMountSpec::None,
            ..Default::default()
        })
        .unwrap();
    let ws_id = &ws.workspace.ws_id;

    let origin = tmp.path().join("bind-origin");
    let c1 = init_git_repo(&origin);
    fs::write(origin.join("tracked.txt"), b"v2\n").unwrap();
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-m", "v2"]);
    fs::write(
        origin.join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\npackages: {}\n",
    )
    .unwrap();
    fs::create_dir_all(origin.join("node_modules/pkg")).unwrap();
    fs::write(origin.join("node_modules/pkg/index.js"), b"module-a").unwrap();
    git(&origin, &["add", "pnpm-lock.yaml"]);
    git(&origin, &["commit", "-m", "lock"]);
    let env_rec = mgr
        .store()
        .build_env_base(
            "pnpm",
            &origin.join("pnpm-lock.yaml"),
            &origin.join("node_modules"),
            Path::new("node_modules"),
            None,
        )
        .unwrap();

    // Dirty origin state must NOT enter default explicit binding at specific rev.
    fs::write(origin.join("dirty.txt"), b"dirty").unwrap();
    let bound = mgr
        .workspace_add_repo(AddWorkspaceRepoRequest {
            ws_id: ws_id.clone(),
            rel_path: "repos/service-a".into(),
            origin_path: origin.clone(),
            rev: Some(c1.clone()),
            include_local: false,
            origin_url: None,
        })
        .unwrap();
    assert_eq!(bound.base_commit, c1);
    assert!(!bound.inherited_local);
    assert_eq!(
        git(&ws.paths.work.join("repos/service-a"), &["rev-parse", "HEAD"]),
        c1
    );
    assert!(!ws.paths.work.join("repos/service-a/dirty.txt").exists());

    // Default rev=None binds committed HEAD and mounts matching env_base.
    let expected_head = git(&origin, &["rev-parse", "HEAD"]);
    let bound_head = mgr
        .workspace_add_repo(AddWorkspaceRepoRequest {
            ws_id: ws_id.clone(),
            rel_path: "services/head".into(),
            origin_path: origin.clone(),
            rev: None,
            include_local: false,
            origin_url: None,
        })
        .unwrap();
    assert_eq!(bound_head.base_commit, expected_head);
    assert_eq!(
        bound_head.env_id.as_deref(),
        Some(env_rec.env_id.as_str())
    );
    assert_eq!(
        fs::read_to_string(ws.paths.work.join("services/head/node_modules/pkg/index.js")).unwrap(),
        "module-a"
    );

    // Explicit include_local binds live dirty state and records inherited_changes.
    let bound_live = mgr
        .workspace_add_repo(AddWorkspaceRepoRequest {
            ws_id: ws_id.clone(),
            rel_path: "services/live".into(),
            origin_path: origin.clone(),
            rev: None,
            include_local: true,
            origin_url: None,
        })
        .unwrap();
    assert!(bound_live.inherited_local);
    assert!(ws.paths.work.join("services/live/dirty.txt").exists());
    let detail = mgr.workspace_detail(ws_id).unwrap();
    assert_eq!(detail.workspace_repos.len(), 3);
    assert!(detail.inherited_changes.iter().any(|c| c.repo_rel == "services/live"
        && c.files.contains(&"dirty.txt".to_string())));

    // Existing target path is never overwritten.
    let err = mgr
        .workspace_add_repo(AddWorkspaceRepoRequest {
            ws_id: ws_id.clone(),
            rel_path: "services/head".into(),
            origin_path: origin.clone(),
            rev: None,
            include_local: false,
            origin_url: None,
        })
        .unwrap_err();
    assert_eq!(err.exit_code(), 2);

    // Sandbox config denies writes to all bound origins.
    let cfg = mgr
        .build_sandbox_config(ws_id, AgentProfile::Generic, false, true)
        .unwrap();
    assert!(cfg.deny_write.contains(&origin.canonicalize().unwrap()));
}

#[test]
fn snapshot_membership_survives_new_repo_fork_spawn_and_rollback() {
    let (tmp, _, mgr) = setup();
    let origin = tmp.path().join("external");
    init_subrepo(&origin, "lib");
    fs::write(origin.join("local.txt"), "inherited").unwrap();
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = &ws.workspace.ws_id;
    let before = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    let binding = mgr
        .workspace_add_repo(AddWorkspaceRepoRequest {
            ws_id: id.clone(),
            origin_path: origin,
            rel_path: "repos/lib".into(),
            rev: None,
            include_local: true,
            origin_url: None,
        })
        .unwrap();
    let after = mgr.checkpoint(id, None).unwrap().snapshot.snap_id;
    for (snap, present) in [(&before, false), (&after, true)] {
        let fork = mgr.fork(snap, None, Default::default()).unwrap();
        let spawned = mgr
            .spawn(SpawnRequest {
                source: SpawnSource::Snapshot {
                    snap_id: snap.clone(),
                },
                ..Default::default()
            })
            .unwrap();
        mgr.rollback(id, snap).unwrap();
        for dest in [id, &fork.workspace.ws_id, &spawned.workspace.ws_id] {
            let d = mgr.workspace_detail(dest).unwrap();
            assert_eq!(d.paths.work.join("repos/lib/.git").is_dir(), present);
            assert_eq!(d.workspace_repos.len(), usize::from(present));
            assert_eq!(d.workspace.include_local, present);
            assert_eq!(!d.inherited_changes.is_empty(), present);
            if present {
                assert_eq!(d.workspace_repos[0].base_commit, binding.base_commit);
            }
            assert!(
                mgr.diff(dest, Some(snap), Some("live"))
                    .unwrap()
                    .files
                    .is_empty()
            );
            let del = mgr
                .delivery_create(DeliveryCreateRequest {
                    ws_id: dest.clone(),
                    title: "check".into(),
                    summary: None,
                    evidence: vec![],
                    commit_message: None,
                    branch: None,
                })
                .unwrap();
            assert_eq!(del.repos.len(), usize::from(present));
        }
    }
}
