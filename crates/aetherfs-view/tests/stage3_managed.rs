use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;

use aetherfs_cas::AetherHome;
use aetherfs_host::ManagedHostSession;
use aetherfs_view::{UiConfig, bind_server};
use aetherfs_workspace::{SpawnRequest, SpawnSource, WorkspaceManager};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

async fn http_get(addr: SocketAddr, path: &str, token: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf);
    let mut parts = text.splitn(2, "\r\n\r\n");
    let head = parts.next().unwrap_or("");
    let body = parts.next().unwrap_or("");
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let val = serde_json::from_str(body).unwrap_or(Value::Null);
    (status, val)
}

fn init_git(path: &Path) {
    fs::create_dir_all(path).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.name", "ViewTest"][..],
        &["config", "user.email", "view@example.com"][..],
    ] {
        assert!(Command::new("git").current_dir(path).args(args).status().unwrap().success());
    }
    fs::write(path.join("a.txt"), b"hello\n").unwrap();
    for args in [&["add", "-A"][..], &["commit", "-m", "init"][..]] {
        assert!(Command::new("git").current_dir(path).args(args).status().unwrap().success());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn view_exposes_managed_session_and_context_api() {
    let tmp = tempfile::tempdir().unwrap();
    let home = AetherHome::open(tmp.path().join("home")).unwrap();
    let repo = tmp.path().join("origin");
    init_git(&repo);

    let mgr = WorkspaceManager::open(home.clone()).unwrap();
    let ws = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: repo,
                rev: None,
            },
            name: Some("view-managed".into()),
            ..Default::default()
        })
        .unwrap();
    let ws_id = ws.workspace.ws_id.clone();
    fs::write(
        ws.paths.work.join("STATUS.md"),
        "## 当前目标\n验证工作台托管标识\n\n## 进度\n- 接口接入完成\n\n## 阻塞与下一步\n- 实机核验\n",
    )
    .unwrap();

    let bound = bind_server(UiConfig {
        home: home.clone(),
        port: 0,
        token: Some("view-stage3-test-token".into()),
        open_browser: false,
    })
    .await
    .unwrap();
    let addr = bound.addr();
    let token = bound.token().to_string();
    let (tx, rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        bound
            .serve_until(async move {
                let _ = rx.await;
            })
            .await
    });

    // Unmanaged initially.
    let (code, list) = http_get(addr, "/api/workspaces", &token).await;
    assert_eq!(code, 200);
    let item = list
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["ws_id"] == Value::String(ws_id.clone()))
        .unwrap();
    assert_eq!(item["managed"], Value::Bool(false));
    assert_eq!(item["active_session"], Value::Null);

    let (code, detail) = http_get(addr, &format!("/api/workspaces/{ws_id}"), &token).await;
    assert_eq!(code, 200);
    assert_eq!(detail["managed"], Value::Bool(false));
    assert_eq!(detail["active_session"], Value::Null);

    let (code, ctx) = http_get(addr, &format!("/api/workspaces/{ws_id}/context"), &token).await;
    assert_eq!(code, 200);
    assert_eq!(ctx["ws_id"], Value::String(ws_id.clone()));
    assert_eq!(ctx["managed"], Value::Bool(false));
    assert_eq!(ctx["goal"], Value::String("验证工作台托管标识".into()));
    assert_eq!(ctx["progress"][0], Value::String("接口接入完成".into()));
    assert_eq!(ctx["next_steps"][0], Value::String("实机核验".into()));

    // Start a live managed host session.
    let session =
        ManagedHostSession::start(home.clone(), ws_id.clone(), "codex".into()).unwrap();
    let sid = session.session_id().to_string();

    let (_, list) = http_get(addr, "/api/workspaces", &token).await;
    let item = list
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["ws_id"] == Value::String(ws_id.clone()))
        .unwrap();
    assert_eq!(item["managed"], Value::Bool(true));
    assert_eq!(item["active_session"]["session_id"], Value::String(sid.clone()));

    let (_, detail) = http_get(addr, &format!("/api/workspaces/{ws_id}"), &token).await;
    assert_eq!(detail["managed"], Value::Bool(true));
    assert_eq!(detail["active_session"]["session_id"], Value::String(sid.clone()));
    assert_eq!(detail["active_session"]["ws_id"], Value::String(ws_id.clone()));
    assert_eq!(detail["active_session"]["profile"], Value::String("codex".into()));

    let (code, ctx) = http_get(addr, &format!("/api/workspaces/{ws_id}/context"), &token).await;
    assert_eq!(code, 200);
    assert_eq!(ctx["managed"], Value::Bool(true));
    assert_eq!(ctx["session_id"], Value::String(sid.clone()));

    session.close();
    let (_, detail) = http_get(addr, &format!("/api/workspaces/{ws_id}"), &token).await;
    assert_eq!(detail["managed"], Value::Bool(false));
    assert_eq!(detail["active_session"], Value::Null);

    let _ = tx.send(());
    handle.await.unwrap().unwrap();
}
