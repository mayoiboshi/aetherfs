use super::*;
use crate::ProjectRepoAction::{Remove, Update};
use std::os::unix::fs::MetadataExt;

fn project(m: &WorkspaceManager, root_path: Option<PathBuf>) -> String {
    m.project_create(CreateProjectRequest {
        name: "Template".into(),
        root_path,
        description: None,
        create_default_workspace: false,
    })
    .unwrap()
    .project
    .project_id
}

fn task(m: &WorkspaceManager, id: &str) -> SpawnResult {
    m.spawn(SpawnRequest {
        project_id: Some(id.into()),
        ..Default::default()
    })
    .unwrap()
}

fn edit(path: Option<&str>, rev: Option<&str>) -> ProjectRepoAction {
    Update {
        new_rel_path: path.map(str::to_owned),
        default_ref: rev.map(str::to_owned),
    }
}

fn add(id: &str, path: &Path, rel: &str) -> AddProjectRepoRequest {
    AddProjectRepoRequest {
        project_id: id.into(),
        rel_path: rel.into(),
        origin_path: path.into(),
        default_ref: None,
        origin_url: None,
    }
}

#[test]
fn template_repo_edits_only_affect_future_spawns_and_preserve_delivery_history() {
    let (tmp, home, m) = setup();
    let origin = tmp.path().join("app");
    let initial = init_git_repo(&origin);
    git(&origin, &["tag", "stable"]);
    fs::write(origin.join("tracked.txt"), "v2").unwrap();
    git(&origin, &["commit", "-qam", "second"]);
    let head = git(&origin, &["rev-parse", "HEAD"]);
    let pid = project(&m, None);
    let old = m.project_add_repo(add(&pid, &origin, "repos/app")).unwrap();
    let first = task(&m, &pid);
    let id = &first.workspace.ws_id;
    let file = first.paths.work.join("repos/app/tracked.txt");
    assert_eq!(fs::read_to_string(&file).unwrap(), "v2");
    fs::write(&file, "for delivery").unwrap();
    let frozen = m
        .delivery_create(DeliveryCreateRequest {
            ws_id: id.clone(),
            title: "release".into(),
            summary: None,
            evidence: vec![],
            commit_message: None,
            branch: None,
        })
        .unwrap();
    fs::write(&file, "draft").unwrap();
    let inode = fs::metadata(&file).unwrap().ino();
    let bindings = m.store().db().list_workspace_repos(id).unwrap();
    let history = m.store().db().list_snapshots_for_workspace(id).unwrap();
    let original = m.project_show(&pid).unwrap();
    let request = || edit(Some("repos/新目录"), Some("stable"));
    let preview = m
        .project_change_repo(&pid, &old.rel_path, request(), Some(&old), true)
        .unwrap();
    assert_eq!(preview.resolved_commit.as_deref(), Some(initial.as_str()));
    assert!(preview.changed && preview.dry_run);
    assert_eq!(m.project_show(&pid).unwrap(), original);
    let updated = m
        .project_change_repo(&pid, &old.rel_path, request(), Some(&old), false)
        .unwrap();
    assert_eq!(updated.after, preview.after);
    let next = updated.after.unwrap();
    assert_eq!(
        (&next.origin_path, &next.created_at),
        (&old.origin_path, &old.created_at)
    );
    assert_eq!(next.default_ref, "stable");
    drop(m);
    let m = WorkspaceManager::open(home).unwrap();
    assert_eq!(m.project_show(&pid).unwrap().repos, [next.clone()]);
    let second = task(&m, &pid);
    assert!(!second.paths.work.join("repos/app").exists());
    assert_eq!(
        git(
            &second.paths.work.join(&next.rel_path),
            &["rev-parse", "HEAD"]
        ),
        initial
    );
    let current = m.project_show(&pid).unwrap();
    assert!(
        !m.project_change_repo(&pid, &next.rel_path, request(), Some(&next), false)
            .unwrap()
            .changed
    );
    assert_eq!(m.project_show(&pid).unwrap(), current);
    for (rev, oid) in [
        ("main", &head),
        (initial.as_str(), &initial),
        ("HEAD", &head),
    ] {
        let result = m
            .project_change_repo(&pid, &next.rel_path, edit(None, Some(rev)), None, false)
            .unwrap();
        assert_eq!(result.resolved_commit.as_ref(), Some(oid));
        assert_eq!(result.after.unwrap().default_ref, rev);
        assert_eq!(
            git(
                &task(&m, &pid).paths.work.join(&next.rel_path),
                &["rev-parse", "HEAD"]
            ),
            *oid
        );
    }
    assert!(
        m.project_change_repo(&pid, &next.rel_path, Remove, None, true)
            .unwrap()
            .after
            .is_none()
    );
    assert!(
        m.project_change_repo(&pid, &next.rel_path, Remove, None, false)
            .unwrap()
            .after
            .is_none()
    );
    assert!(m.project_show(&pid).unwrap().repos.is_empty());
    assert!(!task(&m, &pid).paths.work.join(&next.rel_path).exists());
    assert_eq!(fs::metadata(&file).unwrap().ino(), inode);
    assert_eq!(fs::read_to_string(&file).unwrap(), "draft");
    assert_eq!(
        fs::read_to_string(origin.join("tracked.txt")).unwrap(),
        "v2"
    );
    assert_eq!(m.store().db().list_workspace_repos(id).unwrap(), bindings);
    assert_eq!(
        m.store().db().list_snapshots_for_workspace(id).unwrap(),
        history
    );
    assert_eq!(
        m.delivery_show(&frozen.delivery.delivery_id).unwrap(),
        frozen
    );
    assert_eq!(
        m.project_show(&pid).unwrap().project.default_ws_id.as_ref(),
        Some(id)
    );
    let copy = m
        .fork(
            &frozen.delivery.snapshot_id,
            Some("recall".into()),
            BTreeMap::new(),
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(copy.paths.work.join("repos/app/tracked.txt")).unwrap(),
        "for delivery"
    );
}

#[test]
fn template_repo_rejects_collisions_invalid_baselines_and_stale_mutations() {
    let (tmp, _, m) = setup();
    let one = tmp.path().join("one");
    let two = tmp.path().join("two");
    init_git_repo(&one);
    init_git_repo(&two);
    let pid = project(&m, None);
    let old = m.project_add_repo(add(&pid, &one, "repos/app")).unwrap();
    assert_eq!(
        m.project_add_repo(add(&pid, &one, "repos/app")).unwrap(),
        old
    );
    m.project_add_repo(add(&pid, &two, "repos/api")).unwrap();
    let before = m.project_show(&pid).unwrap();
    assert_eq!(
        m.project_add_repo(add(&pid, &two, "repos/app"))
            .unwrap_err()
            .error_code(),
        "PROJECT_REPO_CONFLICT"
    );
    for dest in [
        "repos/api",
        "repos/API",
        "repos//api/",
        "repos/./api",
        "repos",
        "repos/api/sub",
        "",
        "/",
        "/tmp/x",
        "../x",
        "repos/.git/z",
        "repos/.aetherfs",
        "bad\nline",
    ] {
        assert!(
            m.project_change_repo(
                &pid,
                &old.rel_path,
                edit(Some(dest), Some("main")),
                None,
                false
            )
            .is_err(),
            "{dest}"
        );
    }
    for rev in ["", "missing", "--help", "HEAD:tracked.txt", "HEAD\nmain"] {
        assert!(
            m.project_change_repo(
                &pid,
                &old.rel_path,
                edit(Some("repos/new"), Some(rev)),
                None,
                false
            )
            .is_err(),
            "{rev}"
        );
    }
    assert_eq!(m.project_show(&pid).unwrap(), before);
    let new = m
        .project_change_repo(
            &pid,
            &old.rel_path,
            edit(None, Some("main")),
            Some(&old),
            false,
        )
        .unwrap()
        .after
        .unwrap();
    for op in [Remove, edit(Some("repos/stale"), None)] {
        assert_eq!(
            m.project_change_repo(&pid, &old.rel_path, op, Some(&old), false)
                .unwrap_err()
                .error_code(),
            "PROJECT_REPO_CHANGED"
        );
    }
    assert_eq!(
        m.store()
            .db()
            .get_project_repo(&pid, &old.rel_path)
            .unwrap(),
        Some(new.clone())
    );
    fs::rename(&one, tmp.path().join("offline")).unwrap();
    let renamed = m
        .project_change_repo(
            &pid,
            &old.rel_path,
            edit(Some("repos/moved"), None),
            Some(&new),
            false,
        )
        .unwrap()
        .after
        .unwrap();
    assert_eq!(renamed.default_ref, "main");
    m.project_change_repo(&pid, &renamed.rel_path, Remove, Some(&renamed), false)
        .unwrap();
    assert_eq!(m.project_show(&pid).unwrap().repos.len(), 1);
}

#[test]
fn template_repo_root_and_remote_refs_remain_independent() {
    let (tmp, _, m) = setup();
    let origin = tmp.path().join("source");
    let first = init_git_repo(&origin);
    git(&origin, &["branch", "previous"]);
    fs::write(origin.join("tracked.txt"), "v2").unwrap();
    git(&origin, &["commit", "-qam", "v2"]);
    let pid = project(&m, Some(origin.clone()));
    m.project_change_repo(&pid, ".", edit(Some("repos/source"), None), None, false)
        .unwrap();
    let w = task(&m, &pid);
    assert!(!w.paths.work.join(".git").exists());
    assert!(w.paths.work.join("repos/source/.git").is_dir());
    m.project_change_repo(&pid, "repos/source", Remove, None, false)
        .unwrap();
    assert!(!task(&m, &pid).paths.work.join("tracked.txt").exists());
    let mut registration = AddProjectRepoRequest {
        origin_url: Some(format!("file://{}", origin.display())),
        ..add(&pid, &origin, "repos/remote")
    };
    let old = m.project_add_repo(registration.clone()).unwrap();
    let mirror = Path::new(&old.origin_path);
    let head = git(mirror, &["rev-parse", "HEAD"]);
    assert_eq!(m.project_add_repo(registration.clone()).unwrap(), old);
    registration.default_ref = Some("previous".into());
    assert_eq!(
        m.project_add_repo(registration).unwrap_err().error_code(),
        "PROJECT_REPO_CONFLICT"
    );
    assert_eq!(git(mirror, &["rev-parse", "HEAD"]), head);
    let change = m
        .project_change_repo(
            &pid,
            &old.rel_path,
            edit(None, Some("previous")),
            None,
            false,
        )
        .unwrap();
    assert_eq!(change.after.unwrap().default_ref, first);
    assert_eq!(git(mirror, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(
            &task(&m, &pid).paths.work.join(&old.rel_path),
            &["rev-parse", "HEAD"]
        ),
        first
    );
    m.project_change_repo(&pid, &old.rel_path, Remove, None, false)
        .unwrap();
    assert_eq!(git(mirror, &["rev-parse", "HEAD"]), head);
}

#[test]
fn template_repo_under_project_documents_does_not_return_after_detach() {
    let (tmp, _, m) = setup();
    let root = tmp.path().join("suite");
    let source = root.join("docs/manual");
    init_git_repo(&source);
    fs::write(root.join("docs/note.md"), "notes").unwrap();
    let pid = project(&m, Some(root.clone()));
    m.project_change_repo(
        &pid,
        "docs/manual",
        edit(Some("repos/manual"), None),
        None,
        false,
    )
    .unwrap();
    let renamed = task(&m, &pid);
    assert!(!renamed.paths.work.join("docs/manual").exists());
    assert!(renamed.paths.work.join("repos/manual/.git").is_dir());
    m.project_change_repo(&pid, "repos/manual", Remove, None, false)
        .unwrap();
    let empty = task(&m, &pid);
    assert!(!empty.paths.work.join("docs/manual").exists());
    assert!(!empty.paths.work.join("repos/manual").exists());
    assert_eq!(
        fs::read_to_string(empty.paths.work.join("docs/note.md")).unwrap(),
        "notes"
    );
    assert!(source.join(".git").is_dir());
}

#[test]
fn template_repo_failure_preserves_the_entire_record_and_invalidates_stale_deletion() {
    let (tmp, _, m) = setup();
    let origin = tmp.path().join("source");
    init_git_repo(&origin);
    let pid = project(&m, None);
    let original = m
        .project_add_repo(add(&pid, &origin, "repos/first"))
        .unwrap();
    let check = m.project_delete_preflight(&pid).unwrap();
    let before = m.project_show(&pid).unwrap();
    let db = m.store().db();
    db.connection().execute_batch("CREATE TEMP TRIGGER refuse_touch BEFORE UPDATE ON projects BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    for change in [Remove, edit(Some("repos/new"), Some("main"))] {
        assert!(
            m.project_change_repo(&pid, &original.rel_path, change, None, false)
                .is_err()
        );
        assert_eq!(m.project_show(&pid).unwrap(), before);
    }
    db.connection()
        .execute_batch("DROP TRIGGER refuse_touch")
        .unwrap();
    m.project_change_repo(
        &pid,
        &original.rel_path,
        edit(Some("repos/new"), Some("main")),
        None,
        false,
    )
    .unwrap();
    assert_eq!(
        m.project_delete_checked(&pid, true, true, Some(&check.confirmation))
            .unwrap_err()
            .error_code(),
        "DELETE_PREFLIGHT_STALE"
    );
    assert_eq!(m.project_show(&pid).unwrap().repos[0].rel_path, "repos/new");
}
