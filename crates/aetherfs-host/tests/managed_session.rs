use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use aetherfs_cas::AetherHome;
use aetherfs_host::{HostClient, HostError, ManagedHostSession, read_live_session};
use aetherfs_sandbox::{AgentProfile, RunOptions, run_in_sandbox};
use aetherfs_workspace::{SpawnRequest, SpawnSource, WorkspaceManager};
use serde_json::{Value, json};
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    home: AetherHome,
    ws_id: String,
    sibling_ws_id: String,
    mgr: WorkspaceManager,
}

fn make_git_repo(path: &Path) {
    fs::create_dir_all(path).unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "HostTest"],
        vec!["config", "user.email", "host@example.com"],
    ] {
        let ok = Command::new("git")
            .current_dir(path)
            .args(&args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(ok.success());
    }
    fs::write(path.join("README.md"), b"hello host\n").unwrap();
    for args in [vec!["add", "-A"], vec!["commit", "-m", "init"]] {
        let ok = Command::new("git")
            .current_dir(path)
            .args(&args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(ok.success());
    }
}

fn setup() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let home = AetherHome::open(tmp.path().join("home")).unwrap();
    let mgr = WorkspaceManager::open(home.clone()).unwrap();
    let repo = tmp.path().join("origin");
    make_git_repo(&repo);

    let mk = |name: &str| {
        mgr.spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: repo.clone(),
                rev: None,
            },
            name: Some(name.to_string()),
            ..Default::default()
        })
        .unwrap()
    };
    let ws_id = mk("main-ws").workspace.ws_id;
    let sibling_ws_id = mk("sibling-ws").workspace.ws_id;

    Fixture {
        _tmp: tmp,
        home,
        ws_id,
        sibling_ws_id,
        mgr,
    }
}

fn raw_call(
    sock: &Path,
    token: &str,
    op: &str,
    params: Value,
) -> aetherfs_host::HostResponse {
    let client = HostClient::new(sock, token);
    client.call(op, params).expect("raw host call succeeds")
}

#[test]
fn session_serves_allowlist_and_rejects_forged_cross_and_destructive() {
    let fx = setup();
    let session = ManagedHostSession::start(fx.home.clone(), fx.ws_id.clone(), "generic".into())
        .expect("start host session");

    assert_eq!(
        session.env_vars().get("AETHERFS_MANAGED").map(String::as_str),
        Some("1")
    );
    assert_eq!(session.token().len(), 64);
    let sock = session.client_sock_path().to_path_buf();
    assert!(session.sock_path().exists());
    let mode = fs::symlink_metadata(session.sock_path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "socket must be owner-only 0600");

    let client = HostClient::new(&sock, session.token());
    let ctx_val = client.call("context", json!({})).unwrap();
    assert!(ctx_val.ok, "context failed: {:?}", ctx_val.error);
    assert_eq!(ctx_val.data.unwrap()["ws_id"], fx.ws_id);

    let fast = client.call("status", json!({"quick":true})).unwrap().data.unwrap();
    assert_eq!(fast["workspace_count"], 1);
    assert_eq!(fast["workspaces"][0]["ws_id"], fx.ws_id);
    let status_val = client.call("status", json!({})).unwrap();
    assert!(status_val.ok);
    assert_eq!(status_val.data.unwrap()["workspace"]["ws_id"], fx.ws_id);

    let cp = client
        .call("checkpoint", json!({"message": "from socket"}))
        .unwrap();
    assert!(cp.ok, "checkpoint failed: {:?}", cp.error);

    let ws_paths = fx.mgr.workspace_paths(&fx.ws_id).unwrap();
    fs::create_dir_all(&ws_paths.artifacts_dir).unwrap();
    fs::write(
        ws_paths.artifacts_dir.join("report.md"),
        b"# Report\nfrom sandbox\n",
    )
    .unwrap();
    let pub_resp = client
        .call(
            "publish",
            json!({"rel_path": "artifacts/report.md", "title": "Report", "kind": "doc", "summary": "s"}),
        )
        .unwrap();
    assert!(pub_resp.ok, "publish failed: {:?}", pub_resp.error);

    let diff_resp = client.call("diff", json!({})).unwrap();
    assert!(diff_resp.ok, "diff failed: {:?}", diff_resp.error);

    let del_resp = client
        .call("delivery_create", json!({"title": "D1", "summary": "done"}))
        .unwrap();
    assert!(del_resp.ok, "delivery_create failed: {:?}", del_resp.error);

    let origins = fx.mgr.workspace_detail(&fx.ws_id).unwrap().operation_origins;
    for prefix in ["snap-", "del-", "ver-"] {
        assert!(origins.iter().any(|(key,id)| key.starts_with(prefix) && id.as_deref()==Some(session.session_id())));
    }
    let external = fx.mgr.checkpoint(&fx.ws_id, None).unwrap().snapshot.snap_id;
    assert_eq!(fx.mgr.workspace_detail(&fx.ws_id).unwrap().operation_origins[&external], None);
    let forged = HostClient::new(&sock, "0".repeat(64));
    let resp = forged.call("context", json!({})).unwrap();
    assert!(!resp.ok && resp.exit_code == 3);
    assert_eq!(resp.error.unwrap().code, "UNAUTHORIZED");

    let resp = raw_call(
        &sock,
        session.token(),
        "context",
        json!({"ws_id": fx.sibling_ws_id}),
    );
    assert!(!resp.ok && resp.exit_code == 3);
    assert_eq!(resp.error.unwrap().code, "CROSS_WORKSPACE_FORBIDDEN");

    for op in [
        "apply",
        "apply_confirm",
        "gc",
        "repair",
        "rollback",
        "dehydrate",
        "rehydrate",
        "spawn",
        "exec",
    ] {
        let resp = raw_call(&sock, session.token(), op, json!({}));
        assert!(!resp.ok && resp.exit_code == 3, "op {op} must exit 3");
        let err = resp.error.unwrap();
        assert_eq!(err.code, "FORBIDDEN_OPERATION", "op {op}");
        assert_eq!(err.category, "policy");
    }

    let marker = read_live_session(&ws_paths.root).expect("live session marker");
    assert_eq!(marker.ws_id, fx.ws_id);
    assert_eq!(marker.pid, std::process::id());

    let started = std::time::Instant::now();
    let sock_owned = session.sock_path().to_path_buf();
    let marker_path = ws_paths.meta.join("session.json");
    drop(session);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "Drop took too long"
    );

    assert!(!sock_owned.exists(), "socket file must be removed on Drop");
    assert!(
        !marker_path.exists(),
        "session.json must be removed on Drop"
    );
    assert!(
        UnixStream::connect(&sock).is_err(),
        "connecting old client socket must fail"
    );
    assert!(
        UnixStream::connect(&sock_owned).is_err(),
        "connecting old real socket must fail"
    );
    assert!(read_live_session(&ws_paths.root).is_none());
}

#[test]
fn stale_session_marker_pid_is_ignored() {
    let fx = setup();
    let paths = fx.mgr.workspace_paths(&fx.ws_id).unwrap();
    fs::create_dir_all(&paths.meta).unwrap();
    let mut child = Command::new("/bin/sh").arg("-c").arg("exit 0").spawn().unwrap();
    let dead_pid = child.id();
    let _ = child.wait().unwrap();

    let marker = json!({
        "session_id": "sess-dead",
        "ws_id": fx.ws_id,
        "pid": dead_pid,
        "profile": "generic",
        "started_at": "2026-01-01T00:00:00Z"
    });
    fs::write(
        paths.meta.join("session.json"),
        serde_json::to_vec(&marker).unwrap(),
    )
    .unwrap();
    assert!(
        read_live_session(&paths.root).is_none(),
        "reaped pid {dead_pid} must not look live"
    );
}

#[test]
fn status_md_parsing_zh_and_en_sections() {
    let fx = setup();
    let paths = fx.mgr.workspace_paths(&fx.ws_id).unwrap();

    fs::write(
        paths.work.join("STATUS.md"),
        "# 状态\n\n## 当前目标\n实现托管模式\n\n## 进度\n- [x] 完成协议\n- [ ] 接入 UI\n\n## 涉及仓库与分支\n- repo-a\n\n## 阻塞与下一步\n- 下一步：写测试\n",
    )
    .unwrap();
    let ctx = aetherfs_host::build_workspace_context(&fx.mgr, &fx.ws_id, None).unwrap();
    assert_eq!(ctx.goal.as_deref(), Some("实现托管模式"));
    assert_eq!(ctx.progress, vec!["完成协议", "接入 UI"]);
    assert_eq!(ctx.next_steps, vec!["下一步：写测试"]);
    assert!(!ctx.managed);
    assert!(ctx.status_md.is_some());

    fs::write(
        paths.work.join("STATUS.md"),
        "## Goal\nShip stage 3\n## Progress\n- Did A\n## Next Steps\n- Do B\n",
    )
    .unwrap();
    let ctx2 = aetherfs_host::build_workspace_context(&fx.mgr, &fx.ws_id, None).unwrap();
    assert_eq!(ctx2.goal.as_deref(), Some("Ship stage 3"));
    assert_eq!(ctx2.progress, vec!["Did A"]);
    assert_eq!(ctx2.next_steps, vec!["Do B"]);

    let ctx3 =
        aetherfs_host::build_workspace_context(&fx.mgr, &fx.ws_id, Some(("sess-manual",))).unwrap();
    assert!(ctx3.managed);
    assert_eq!(ctx3.session_id.as_deref(), Some("sess-manual"));
}

#[test]
fn locks_block_exclusive_rollback_and_dehydrate_but_allow_checkpoint() {
    let fx = setup();
    let session =
        ManagedHostSession::start(fx.home.clone(), fx.ws_id.clone(), "generic".into()).unwrap();
    let _run_lock = fx.mgr.workspace_guard(&fx.ws_id, false).unwrap();
    let paths = fx.mgr.workspace_paths(&fx.ws_id).unwrap();

    assert!(
        fx.mgr.workspace_guard(&fx.ws_id, true).is_err(),
        "exclusive lock must conflict with live SH lock"
    );

    let rb_client = WorkspaceManager::open(fx.home.clone()).unwrap();
    let rb = rb_client.rollback(&fx.ws_id, "snap-nonexistent");
    assert!(
        matches!(rb, Err(ref e) if e.error_code() == "WORKSPACE_BUSY"),
        "rollback must be WORKSPACE_BUSY, got {rb:?}"
    );

    let de = rb_client.dehydrate(&fx.ws_id);
    assert!(
        matches!(de, Err(ref e) if e.error_code() == "WORKSPACE_BUSY"),
        "dehydrate must be WORKSPACE_BUSY, got {de:?}"
    );

    let cp = HostClient::new(session.client_sock_path(), session.token())
        .call("checkpoint", json!({"message": "concurrent"}))
        .unwrap();
    assert!(
        cp.ok,
        "checkpoint via socket must succeed under SH lock: {:?}",
        cp.error
    );
    assert!(paths.root.join(".aetherfs/session.json").exists());
    drop(session);
}

#[test]
fn seatbelt_sandbox_can_reach_host_socket_but_not_meta_db_or_cas() {
    let fx = setup();
    let session =
        ManagedHostSession::start(fx.home.clone(), fx.ws_id.clone(), "generic".into()).unwrap();
    let mut cfg = fx
        .mgr
        .build_sandbox_config(&fx.ws_id, AgentProfile::Generic, true, true)
        .unwrap();
    for (k, v) in session.env_vars() {
        cfg.extra_env.insert(k, v);
    }
    cfg.extra_env.insert(
        "META_DB".into(),
        fx.home.meta_db_path().to_string_lossy().into_owned(),
    );
    cfg.extra_env.insert(
        "CAS_DIR".into(),
        fx.home.cas_dir().to_string_lossy().into_owned(),
    );
    let script = r#"
import json, os, socket

sock_path = os.environ["AETHERFS_HOST_SOCK"]
token = os.environ["AETHERFS_HOST_TOKEN"]

def call(op, params, tok=None):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(10)
    s.connect(sock_path)
    s.sendall((json.dumps({"token": tok if tok is not None else token, "op": op, "params": params}) + "\n").encode())
    buf = b""
    while b"\n" not in buf:
        chunk = s.recv(65536)
        if not chunk:
            break
        buf += chunk
    s.close()
    return json.loads(buf.decode())

out = {}
out["context_ok"] = call("context", {})["ok"]
out["forbidden"] = call("apply", {})["error"]["code"]
out["forged"] = call("context", {}, tok="bad")["error"]["code"]
out["write_denied"] = []
for path in [os.environ["META_DB"], os.environ["CAS_DIR"]]:
    target = os.path.join(path, "probe-write") if os.path.isdir(path) else path + "-probe"
    try:
        with open(target, "w") as f:
            f.write("bad")
        out["write_denied"].append(False)
    except OSError as e:
        out["write_denied"].append(e.errno == 1)
print(json.dumps(out))
"#;
    let out = run_in_sandbox(
        &cfg,
        &["python3".to_string(), "-c".to_string(), script.to_string()],
        RunOptions {
            capture: true,
        },
    )
    .expect("run sandbox python");
    assert_eq!(out.exit_code, 0, "stdout={} stderr={}", out.stdout, out.stderr);
    let v: Value = serde_json::from_str(&out.stdout).expect("parse python json");
    assert_eq!(v["context_ok"], true);
    assert_eq!(v["forbidden"], "FORBIDDEN_OPERATION");
    assert_eq!(v["forged"], "UNAUTHORIZED");
    assert_eq!(
        v["write_denied"],
        json!([true, true]),
        "meta.db and cas writes must be Seatbelt EPERM"
    );
}

#[test]
fn host_error_conversions_preserve_codes() {
    let e = HostError::Usage("bad".into());
    assert_eq!(e.exit_code(), 2);
    assert_eq!(e.code(), "USAGE_ERROR");
}

#[test]
fn single_writer_does_not_block_sibling_delivery_or_checkpoint() {
    use aetherfs_workspace::{DeliveryApplyDryRunRequest, DeliveryCreateRequest};
    let fx = setup();
    let start = || ManagedHostSession::start(fx.home.clone(), fx.ws_id.clone(), "generic".into());
    let first = start().unwrap();
    let err = start().unwrap_err();
    assert_eq!(err.code(), "WORKSPACE_BUSY");
    let paths = fx.mgr.workspace_paths(&fx.ws_id).unwrap();
    assert_eq!(
        read_live_session(&paths.root).unwrap().session_id,
        first.session_id()
    );
    fx.mgr.checkpoint(&fx.ws_id, None).unwrap();
    assert!(fx.mgr.dehydrate(&fx.ws_id).is_err());
    let sibling = fx.mgr.workspace_paths(&fx.sibling_ws_id).unwrap();
    fs::write(sibling.work.join("README.md"), "independent").unwrap();
    let frozen = fx
        .mgr
        .delivery_create(DeliveryCreateRequest {
            ws_id: fx.sibling_ws_id.clone(),
            title: "parallel".into(),
            summary: None,
            evidence: vec![],
            commit_message: None,
            branch: None,
        })
        .unwrap();
    let id = frozen.delivery.delivery_id;
    let preview = fx
        .mgr
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: id.clone(),
            branch: None,
            target_dir: None,
        })
        .unwrap();
    let plan = preview.plan_id.unwrap();
    assert!(fx.mgr.apply_delivery_confirm(&id, &plan).unwrap().applied);
    assert!(
        fx.mgr
            .apply_delivery_confirm(&id, &plan)
            .unwrap()
            .already_applied
    );
    first.close();
    start().unwrap().close();
}
