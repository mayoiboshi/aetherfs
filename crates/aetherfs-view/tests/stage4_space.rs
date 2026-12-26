use std::fs;
use std::net::SocketAddr;

use aetherfs_cas::AetherHome;
use aetherfs_view::{UiConfig, bind_server};
use aetherfs_workspace::{SpawnRequest, WorkspaceManager};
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn view_status_exposes_space_accounting_and_detail_exposes_health() {
    let tmp = tempfile::tempdir().unwrap();
    let home = AetherHome::open(tmp.path().join("home")).unwrap();
    let mgr = WorkspaceManager::open(home.clone()).unwrap();
    let ws = mgr.spawn(SpawnRequest {
        name: Some("s4-view".into()),
        ..Default::default()
    }).unwrap();
    let ws_id = ws.workspace.ws_id.clone();
    fs::write(ws.paths.work.join("doc.txt"), b"content").unwrap();
    mgr.checkpoint(&ws_id, None).unwrap();

    let bound = bind_server(UiConfig {
        home: home.clone(),
        port: 0,
        token: Some("stage4-space-token".into()),
        open_browser: false,
    }).await.unwrap();
    let addr = bound.addr();
    let token = bound.token().to_string();
    let (tx, rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        bound.serve_until(async move { let _ = rx.await; }).await
    });

    let (code, status) = http_get(addr, "/api/status", &token).await;
    assert_eq!(code, 200);
    let sa = &status["space_accounting"];
    assert!(sa["estimated_physical_footprint_bytes"].as_u64().unwrap() > 0);
    assert!(sa["note"].as_str().unwrap().contains("COW shared"));

    let (code, detail) = http_get(addr, &format!("/api/workspaces/{ws_id}"), &token).await;
    assert_eq!(code, 200);
    let inner = &detail["detail"];
    assert!(inner["health"]["status"].is_string());
    assert!(inner["space_accounting"]["logical_bytes"].is_u64());
    assert!(inner["snapshot_meta"].is_array());

    // Degrade workspace externally (delete work/) -> API still serves 200 with degraded health.
    aetherfs_apfs::remove_tree_force(&ws.paths.work).unwrap();
    let (code, degraded) = http_get(addr, &format!("/api/workspaces/{ws_id}"), &token).await;
    assert_eq!(code, 200);
    assert_eq!(degraded["detail"]["health"]["degraded"], Value::Bool(true));
    assert_eq!(degraded["detail"]["live_usage"]["logical_bytes"], Value::from(0));

    // Delete the entire workspace root externally -> still 200 with degraded health.
    aetherfs_apfs::remove_tree_force(&ws.paths.root).unwrap();
    let (code, root_gone) = http_get(addr, &format!("/api/workspaces/{ws_id}"), &token).await;
    assert_eq!(code, 200, "body={root_gone}");
    assert_eq!(root_gone["detail"]["health"]["degraded"], Value::Bool(true));
    assert_eq!(root_gone["detail"]["health"]["dir_missing"], Value::Bool(true));
    let (code, status2) = http_get(addr, "/api/status", &token).await;
    assert_eq!(code, 200, "body={status2}");

    let _ = tx.send(());
    let _ = handle.await;
}
