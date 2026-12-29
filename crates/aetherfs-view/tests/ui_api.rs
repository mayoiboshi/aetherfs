use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;

use aetherfs_cas::AetherHome;
use aetherfs_view::{UiConfig, bind_server};
use aetherfs_workspace::{PublishRequest, SpawnRequest, SpawnSource, WorkspaceManager};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, oneshot};

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

struct Fixture {
    _tmp: TempDir,
    home: AetherHome,
    ws_id: String,
    snap_id: String,
    origin_path: PathBuf,
    base_commit: String,
}

fn git_out(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_git_repo(path: &Path) -> String {
    fs::create_dir_all(path).unwrap();
    git_out(path, &["init", "-b", "main"]);
    git_out(path, &["config", "user.name", "Test User"]);
    git_out(path, &["config", "user.email", "test@example.com"]);
    fs::write(path.join("hello.txt"), b"line1\nline2\nline3\n").unwrap();
    git_out(path, &["add", "-A"]);
    git_out(path, &["commit", "-m", "initial"]);
    git_out(path, &["rev-parse", "HEAD"])
}

async fn setup_fixture() -> (tokio::sync::MutexGuard<'static, ()>, Fixture) {
    let guard = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let home = AetherHome::open(tmp.path().join("home")).unwrap();
    unsafe { std::env::set_var("AETHERFS_HOME", home.root()) };

    let origin_path = tmp.path().join("origin");
    let base_commit = init_git_repo(&origin_path);

    let mgr = WorkspaceManager::open(home.clone()).unwrap();
    let spawn = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: origin_path.clone(),
                rev: None,
            },
            name: Some("ui-test-ws".to_string()),
            env: Default::default(),
            labels: BTreeMap::new(),
            ttl_days: None,
            no_scaffold: false,
            ..Default::default()
        })
        .unwrap();
    let ws_id = spawn.workspace.ws_id.clone();
    let paths = &spawn.paths;

    fs::write(paths.work.join("secret.txt"), b"TOP_SECRET_WORK_CONTENT\n").unwrap();
    let ck = mgr
        .checkpoint(&ws_id, Some("baseline checkpoint".to_string()))
        .unwrap();
    let snap_id = ck.snapshot.snap_id.clone();

    fs::write(
        paths.work.join("hello.txt"),
        b"line1\nline2 modified in workspace\nline3\nline4 added\n",
    )
    .unwrap();
    fs::write(
        paths.outputs.join("report.md"),
        b"# Report Title\n\nHello **world** from AetherFS.\n",
    )
    .unwrap();
    fs::write(paths.outputs.join("unpublished.txt"), b"draft deliverable\n").unwrap();

    mgr.publish(PublishRequest {
        ws_id: ws_id.clone(),
        rel_path: "report.md".to_string(),
        title: Some("Published Report".to_string()),
        kind: Some("doc".to_string()),
        summary: Some("A published markdown report".to_string()),
    })
    .unwrap();

    (
        guard,
        Fixture {
            _tmp: tmp,
            home,
            ws_id,
            snap_id,
            origin_path,
            base_commit,
        },
    )
}

struct ServerHandle {
    addr: SocketAddr,
    token: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join: tokio::task::JoinHandle<Result<(), aetherfs_view::ViewError>>,
}

impl ServerHandle {
    async fn stop(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.join.await;
    }
}

async fn start_server(home: AetherHome, token: Option<String>) -> ServerHandle {
    let is_generated = token.is_none();
    let bound = bind_server(UiConfig {
        home,
        port: 0,
        token,
        open_browser: false,
    })
    .await
    .unwrap();
    let addr = bound.addr();
    assert!(addr.ip().is_loopback(), "server must bind to loopback, got {addr}");
    assert_eq!(addr.ip().to_string(), "127.0.0.1");
    let tok = bound.token().to_string();
    assert_eq!(tok.len(), 32);
    if is_generated {
        assert!(tok.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
    }
    assert_eq!(
        bound.url(),
        format!("http://127.0.0.1:{}/?token={tok}", addr.port())
    );
    assert_eq!(
        bound.base_url(),
        format!("http://127.0.0.1:{}/", addr.port())
    );

    let (tx, rx) = oneshot::channel::<()>();
    let join = tokio::spawn(async move {
        bound
            .serve_until(async move {
                let _ = rx.await;
            })
            .await
    });
    ServerHandle {
        addr,
        token: tok,
        shutdown_tx: Some(tx),
        join,
    }
}

struct HttpResponse {
    status: u16,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("invalid JSON ({e}) from status {}: {}", self.status, self.text()))
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }
}

async fn raw_http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect to UI server");
    let custom_host = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("host")).map(|(_, v)| *v);
    let host_val = custom_host.map(str::to_string).unwrap_or_else(|| format!("127.0.0.1:{}", addr.port()));
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host_val}\r\nConnection: close\r\n");
    let mut has_len = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("host") {
            continue;
        }
        if k.eq_ignore_ascii_case("content-length") {
            has_len = true;
        }
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    let mut raw = head.into_bytes();
    if let Some(b) = body {
        if !has_len {
            raw.extend_from_slice(format!("Content-Length: {}\r\n", b.len()).as_bytes());
        }
        raw.extend_from_slice(b"\r\n");
        raw.extend_from_slice(b);
    } else {
        raw.extend_from_slice(b"\r\n");
    }
    stream.write_all(&raw).await.unwrap();

    let mut raw_resp = Vec::new();
    stream.read_to_end(&mut raw_resp).await.unwrap();
    let header_end = raw_resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response contains header terminator");
    let header_text = String::from_utf8_lossy(&raw_resp[..header_end]).into_owned();
    let mut lines = header_text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("bad status line: {status_line}"));
    let mut hdrs = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let mut body_bytes = raw_resp[header_end + 4..].to_vec();
    if hdrs
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        body_bytes = decode_chunked(&body_bytes);
    }
    HttpResponse {
        status,
        headers: hdrs,
        body: body_bytes,
    }
}

fn decode_chunked(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = input.windows(2).position(|w| w == b"\r\n") {
        let size_line = String::from_utf8_lossy(&input[..pos]);
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(hex, 16) else {
            break;
        };
        if size == 0 {
            break;
        }
        let start = pos + 2;
        if start + size > input.len() {
            break;
        }
        out.extend_from_slice(&input[start..start + size]);
        let next = (start + size + 2).min(input.len());
        input = &input[next..];
    }
    out
}

async fn bearer_get(addr: SocketAddr, path: &str, token: &str) -> HttpResponse {
    raw_http(
        addr,
        "GET",
        path,
        &[
            ("Authorization", &format!("Bearer {token}")),
            ("Accept", "application/json"),
        ],
        None,
    )
    .await
}

async fn bearer_post(addr: SocketAddr, path: &str, token: &str, body: &Value) -> HttpResponse {
    let bytes = serde_json::to_vec(body).unwrap();
    raw_http(
        addr,
        "POST",
        path,
        &[
            ("Authorization", &format!("Bearer {token}")),
            ("Content-Type", "application/json"),
        ],
        Some(&bytes),
    )
    .await
}

#[tokio::test]
async fn scratch_api_reviews_specific_workspaces_and_refuses_unreviewed_changes() {
    let (_guard, fx) = setup_fixture().await;
    let m = WorkspaceManager::open(fx.home.clone()).unwrap();
    let a = m.spawn(SpawnRequest::default()).unwrap();
    let b = m.spawn(SpawnRequest::default()).unwrap();
    let id = &a.workspace.ws_id;
    let cache = a.paths.work.join("scratch/cache");
    fs::write(&cache, "test").unwrap();
    fs::write(b.paths.work.join("scratch/other"), "unchanged").unwrap();
    let srv = start_server(fx.home.clone(), None).await;
    let res = bearer_get(srv.addr, &format!("/api/scratch?ws={id}"), &srv.token).await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert_eq!(res.json()[0]["usage"]["logical_bytes"], 4);
    assert_eq!(res.json().as_array().unwrap().len(), 1);
    let post = |route: &'static str, body: Value| {
        let addr = srv.addr;
        let token = srv.token.clone();
        async move { bearer_post(addr, route, &token, &body).await }
    };
    let review = "/api/scratch/preview";
    let clean = "/api/scratch/clean";
    let scope = json!({"ws_ids":[id]});
    assert_eq!(post(review, json!({"ws_ids":[]})).await.status, 400);
    assert_eq!(post(review, json!({"ws_ids":[id,id]})).await.status, 400);
    assert_ne!(post(clean, scope.clone()).await.status, 200);
    assert_eq!(
        post(clean, json!({"ws_ids":[id],"confirm":"old"}))
            .await
            .status,
        409
    );
    let plan = post(review, scope.clone()).await.json();
    let mut body = json!({"ws_ids":[id],"confirm":plan["confirmation"]});
    assert_eq!(
        bearer_post(srv.addr, clean, "invalid", &body).await.status,
        401
    );
    let mut invalid = body.clone();
    invalid["path"] = json!("docs");
    assert_ne!(post(clean, invalid).await.status, 200);
    fs::write(&cache, "later").unwrap();
    assert_eq!(post(clean, body.clone()).await.status, 409);
    assert_eq!(fs::read_to_string(&cache).unwrap(), "later");
    body["confirm"] = post(review, scope).await.json()["confirmation"].clone();
    let result = post(clean, body.clone()).await;
    assert_eq!(result.status, 200, "{}", result.text());
    assert_eq!(result.json()["cleaned"], json!([id]));
    assert_eq!(result.json()["removed_logical_bytes"], 5);
    assert!(!cache.exists());
    assert_eq!(
        fs::read_to_string(b.paths.work.join("scratch/other")).unwrap(),
        "unchanged"
    );
    assert_eq!(post(clean, body).await.status, 409);
}

#[tokio::test]
async fn template_repo_http_supports_atomic_edit_and_conditional_removal() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;
    let p = bearer_post(
        srv.addr,
        "/api/projects",
        &srv.token,
        &json!({"name":"Templates", "create_default_workspace":false}),
    )
    .await
    .json();
    let id = p["project"]["project_id"].as_str().unwrap();
    let url = format!("/api/projects/{id}/repos");
    let origin = fx.home.root().parent().unwrap().join("template");
    let commit = init_git_repo(&origin);
    let add = bearer_post(
        srv.addr,
        &url,
        &srv.token,
        &json!({"rel_path":"repos/app", "origin_path":origin}),
    )
    .await;
    assert_eq!(add.status, 200);
    let old = add.json()["repos"][0].clone();
    let send = |method: &'static str, body: Value| {
        let url = url.clone();
        let auth = format!("Bearer {}", srv.token);
        let addr = srv.addr;
        async move {
            raw_http(
                addr,
                method,
                &url,
                &[
                    ("Authorization", &auth),
                    ("Content-Type", "application/json"),
                ],
                Some(&serde_json::to_vec(&body).unwrap()),
            )
            .await
        }
    };
    let mut body = json!({"rel_path":"repos/app","new_rel_path":"repos/new app",
        "default_ref":"main","expected":old,"dry_run":true});
    let check = send("PATCH", body.clone()).await;
    assert_eq!(check.status, 200, "{}", check.text());
    assert_eq!(check.json()["resolved_commit"], commit);
    assert_eq!(
        send(
            "PATCH",
            json!({"rel_path":"repos/app","new_rel_path":"repos/bad",
        "default_ref":"unknown"})
        )
        .await
        .status,
        400
    );
    assert_eq!(send("DELETE", body.clone()).await.status, 400);
    body["dry_run"] = json!(false);
    let saved = send("PATCH", body).await;
    assert_eq!(saved.status, 200, "{}", saved.text());
    let current = saved.json()["after"].clone();
    assert_eq!(current["rel_path"], "repos/new app");
    assert_eq!(current["default_ref"], "main");
    let stale = send(
        "DELETE",
        json!({"rel_path":"repos/new app", "expected":old}),
    )
    .await;
    assert_eq!(stale.status, 409);
    assert_eq!(stale.json()["code"], "PROJECT_REPO_CHANGED");
    let deleted = send(
        "DELETE",
        json!({"rel_path":"repos/new app","expected":current}),
    )
    .await;
    assert_eq!(deleted.status, 200);
    assert!(deleted.json()["after"].is_null());
    assert_eq!(
        send("DELETE", json!({"rel_path":"repos/new app"}))
            .await
            .status,
        404
    );
    assert_eq!(git_out(&origin, &["rev-parse", "HEAD"]), commit);
}

#[tokio::test]
async fn test_1_index_html_is_self_contained() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    let res = raw_http(srv.addr, "GET", "/", &[], None).await;
    assert_eq!(res.status, 200);
    let ct = res.header("content-type").unwrap_or("");
    assert!(ct.contains("text/html"), "unexpected content-type: {ct}");
    assert!(res.text().contains("AetherFS"));
    assert!(!res.text().contains("<script src="));
    assert!(!res.text().contains("href=\"http"));

    srv.stop().await;
}

#[tokio::test]
async fn test_2_status_auth_and_storage_stats() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    let no_token = raw_http(srv.addr, "GET", "/api/status", &[], None).await;
    assert_eq!(no_token.status, 401);
    assert_eq!(no_token.json()["error"], "unauthorized");

    let bad_token = bearer_get(srv.addr, "/api/status", "wrong-token").await;
    assert_eq!(bad_token.status, 401);
    assert_eq!(bad_token.json()["error"], "unauthorized");

    let bad_host = raw_http(
        srv.addr,
        "GET",
        "/api/status",
        &[
            ("Authorization", &format!("Bearer {}", srv.token)),
            ("Host", "evil.example.com"),
        ],
        None,
    )
    .await;
    assert_eq!(bad_host.status, 403, "expected DNS rebinding guard 403");

    let ok = bearer_get(srv.addr, "/api/status", &srv.token).await;
    assert_eq!(ok.status, 200, "body: {}", ok.text());
    let body = ok.json();
    let stats = &body["storage_stats"];
    assert_eq!(stats["workspace_count"], 1);
    assert_eq!(stats["snapshot_count"], 1);
    assert!(stats["blob_count"].as_u64().unwrap() > 0);
    assert!(stats["cas_logical_bytes"].as_u64().unwrap() > 0);
    assert_eq!(body["workspaces"].as_array().unwrap().len(), 1);
    let ws0 = &body["workspaces"][0];
    assert_eq!(ws0["ws_id"].as_str().unwrap(), fx.ws_id);
    assert_eq!(ws0["snapshot_count"], 1);
    assert_eq!(ws0["artifact_count"], 1);
    assert!(ws0["live_usage"]["logical_bytes"].as_u64().unwrap() > 0);
    assert!(body["env_bases"].is_array());

    let q = raw_http(
        srv.addr,
        "GET",
        &format!("/api/workspaces?token={}", srv.token),
        &[],
        None,
    )
    .await;
    assert_eq!(q.status, 200);
    assert_eq!(q.json().as_array().unwrap().len(), 1);

    srv.stop().await;
}

#[tokio::test]
async fn test_3_artifact_content_preview_raw_and_jail() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), Some("fixed-test-token-0123456789abcde".into())).await;
    assert_eq!(srv.token, "fixed-test-token-0123456789abcde");

    let ws = &fx.ws_id;
    let preview = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-content?path=report.md"),
        &srv.token,
    )
    .await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    let pj = preview.json();
    assert_eq!(pj["rel_path"], "report.md");
    assert_eq!(pj["kind"], "markdown");
    assert!(pj["mime"].as_str().unwrap().contains("markdown"));
    assert_eq!(pj["truncated"], false);
    assert!(pj["content"].as_str().unwrap().contains("Report Title"));

    let raw = raw_http(
        srv.addr,
        "GET",
        &format!("/api/workspaces/{ws}/artifact-content?path=report.md&raw=1&token={}", srv.token),
        &[],
        None,
    )
    .await;
    assert_eq!(raw.status, 200);
    assert_eq!(raw.text(), "# Report Title\n\nHello **world** from AetherFS.\n");
    assert!(raw.header("content-type").unwrap_or("").contains("text/markdown"));

    let escape = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-content?path=../work/secret.txt"),
        &srv.token,
    )
    .await;
    assert_eq!(escape.status, 403, "expected 403 for traversal, got {}", escape.text());
    assert!(!escape.text().contains("TOP_SECRET_WORK_CONTENT"));

    let abs_escape = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-content?path=/etc/passwd"),
        &srv.token,
    )
    .await;
    assert_eq!(abs_escape.status, 403);

    let outputs_dir = fx.home.workspaces_dir().join(ws).join("outputs");
    std::os::unix::fs::symlink("/etc/passwd", outputs_dir.join("link_out")).unwrap();
    let sym_escape = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-content?path=link_out"),
        &srv.token,
    )
    .await;
    assert_eq!(sym_escape.status, 403);

    let detail = bearer_get(srv.addr, &format!("/api/workspaces/{ws}"), &srv.token).await;
    assert_eq!(detail.status, 200);
    let dj = detail.json();
    assert!(dj["detail"]["workspace"]["ws_id"].as_str().is_some());
    assert!(dj["index_md"].as_str().unwrap().contains("APFS Disk Ledger"));
    let files = dj["outputs_files"].as_array().unwrap();
    assert!(files.iter().any(|f| f["rel_path"] == "unpublished.txt" && f["published"] == false));
    assert!(files.iter().any(|f| f["rel_path"] == "report.md" && f["published"] == true));

    srv.stop().await;
}

#[tokio::test]
async fn test_4_diff_returns_real_text_hunks() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    let ws = &fx.ws_id;
    let res = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/diff?from={}&to=live", fx.snap_id),
        &srv.token,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.text());
    let rep: aetherfs_workspace::DiffReport = serde_json::from_slice(&res.body).unwrap();
    assert_eq!(rep.ws_id, *ws);
    assert!(rep.files.iter().any(|f| f.rel_path == "hello.txt"), "expected hello.txt in diff");
    assert!(rep.patch.contains("+line2 modified in workspace"), "patch: {}", rep.patch);
    assert!(rep.patch.contains("@@ -"), "expected unified diff hunk header, patch: {}", rep.patch);

    srv.stop().await;
}

#[tokio::test]
async fn test_5_materialize_snapshot_readonly_on_disk() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    let res = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/snapshots/{}/materialize", fx.ws_id, fx.snap_id),
        &srv.token,
        &json!({ "open_in_finder": false }),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.text());
    let body = res.json();
    assert_eq!(body["ws_id"].as_str().unwrap(), fx.ws_id);
    assert_eq!(body["snap_id"].as_str().unwrap(), fx.snap_id);
    let path = PathBuf::from(body["path"].as_str().unwrap());
    assert!(path.is_dir(), "materialized directory must exist on disk: {}", path.display());
    assert!(path.starts_with(fx.home.views_dir()));
    assert_eq!(
        fs::read_to_string(path.join("work/hello.txt")).unwrap(),
        "line1\nline2\nline3\n"
    );
    assert!(path.join(".READONLY_SNAPSHOT").is_file());

    srv.stop().await;
}

#[tokio::test]
async fn test_6_apply_preview_dry_run_does_not_mutate() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    assert_eq!(git_out(&fx.origin_path, &["rev-parse", "HEAD"]), fx.base_commit);
    let branches_before = git_out(&fx.origin_path, &["branch", "--list"]);

    let preview = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/apply/preview", fx.ws_id),
        &srv.token,
        &json!({
            "branch": "aetherfs/ui-preview-test",
            "commit_message": "test commit",
            "force": false,
            "allow_dirty": true
        }),
    )
    .await;
    assert_eq!(preview.status, 200, "preview body: {}", preview.text());
    let rep: aetherfs_workspace::ApplyReport = serde_json::from_slice(&preview.body).unwrap();
    assert!(rep.dry_run, "preview report must be dry_run=true");
    assert!(!rep.applied, "preview report must have applied=false");
    assert_eq!(rep.branch.as_deref(), Some("aetherfs/ui-preview-test"));

    assert_eq!(git_out(&fx.origin_path, &["rev-parse", "HEAD"]), fx.base_commit);
    assert_eq!(git_out(&fx.origin_path, &["branch", "--list"]), branches_before);

    let target_dir = fx.home.root().parent().unwrap().join("delivery_target_preview");
    let dir_preview = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/apply/preview", fx.ws_id),
        &srv.token,
        &json!({ "target_dir": target_dir }),
    )
    .await;
    assert_eq!(dir_preview.status, 200, "dir preview: {}", dir_preview.text());
    assert_eq!(dir_preview.json()["dry_run"], true);
    assert!(!target_dir.exists(), "dry-run must not create target_dir");

    // HTTP confirm on mutable workspace must refuse with 409 DELIVERY_CONFIRM_REQUIRED.
    let confirm_refused = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/apply/confirm", fx.ws_id),
        &srv.token,
        &json!({
            "branch": "aetherfs/ui-confirm-refused",
            "commit_message": "should not apply",
            "force": true
        }),
    )
    .await;
    assert_eq!(confirm_refused.status, 409, "body: {}", confirm_refused.text());
    assert_eq!(confirm_refused.json()["error"], "DELIVERY_CONFIRM_REQUIRED");
    assert_eq!(
        git_out(&fx.origin_path, &["branch", "--list", "aetherfs/ui-confirm-refused"]),
        ""
    );

    srv.stop().await;
}

#[tokio::test]
async fn test_7_open_rejects_outside_paths_and_allows_jailed_paths() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    let outside = bearer_post(
        srv.addr,
        "/api/open",
        &srv.token,
        &json!({ "path": "/etc/passwd", "action": "open" }),
    )
    .await;
    assert_eq!(outside.status, 403, "body: {}", outside.text());

    let outside_etc = bearer_post(
        srv.addr,
        "/api/open",
        &srv.token,
        &json!({ "path": "/etc", "action": "finder" }),
    )
    .await;
    assert_eq!(outside_etc.status, 403);

    let meta_db = fx.home.meta_db_path().to_string_lossy().into_owned();
    let outside_home = bearer_post(
        srv.addr,
        "/api/open",
        &srv.token,
        &json!({ "path": meta_db, "action": "open" }),
    )
    .await;
    assert_eq!(outside_home.status, 403);

    let ws_root = fx.home.workspaces_dir().join(&fx.ws_id);
    std::os::unix::fs::symlink("/etc", ws_root.join("escape_link")).unwrap();
    let via_symlink = bearer_post(
        srv.addr,
        "/api/open",
        &srv.token,
        &json!({ "path": ws_root.join("escape_link/passwd").to_string_lossy(), "action": "open" }),
    )
    .await;
    assert_eq!(via_symlink.status, 403);

    let bad_action = bearer_post(
        srv.addr,
        "/api/open",
        &srv.token,
        &json!({ "path": ws_root.to_string_lossy(), "action": "exec" }),
    )
    .await;
    assert_eq!(bad_action.status, 400);

    srv.stop().await;
}

struct EnvVarGuard(&'static str);

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        unsafe { std::env::remove_var(self.0) };
    }
}

#[tokio::test]
async fn test_8_pick_directory_auth_selection_and_cancel() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    let no_auth = bearer_post(srv.addr, "/api/pick-directory", "wrong-token", &json!({})).await;
    assert_eq!(no_auth.status, 401);
    let no_header = raw_http(srv.addr, "POST", "/api/pick-directory", &[("Content-Type", "application/json")], Some(b"{}")).await;
    assert_eq!(no_header.status, 401);

    let target_dir = fx.home.root().join("picked_target");
    fs::create_dir_all(&target_dir).unwrap();
    let target_str = target_dir.to_string_lossy().into_owned();
    unsafe { std::env::set_var("AETHERFS_TEST_PICK_DIR_RESULT", format!("{target_str}/")) };
    let _env_cleanup = EnvVarGuard("AETHERFS_TEST_PICK_DIR_RESULT");

    let picked = bearer_post(
        srv.addr,
        "/api/pick-directory",
        &srv.token,
        &json!({ "prompt": "选择目录", "default_path": "~" }),
    )
    .await;
    assert_eq!(picked.status, 200, "body: {}", picked.text());
    let pj = picked.json();
    assert_eq!(pj["cancelled"], false);
    assert_eq!(pj["path"].as_str().unwrap(), target_str, "trailing slash must be stripped");

    unsafe { std::env::set_var("AETHERFS_TEST_PICK_DIR_RESULT", "__CANCEL__") };
    let cancelled = bearer_post(
        srv.addr,
        "/api/pick-directory",
        &srv.token,
        &json!({ "prompt": "选择目录" }),
    )
    .await;
    assert_eq!(cancelled.status, 200, "body: {}", cancelled.text());
    let cj = cancelled.json();
    assert_eq!(cj["cancelled"], true);
    assert!(cj["path"].is_null());

    srv.stop().await;
}

#[tokio::test]
async fn test_9_spawn_workspaces_via_api_and_validation() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    let initial = bearer_get(srv.addr, "/api/workspaces", &srv.token).await;
    assert_eq!(initial.status, 200);
    assert_eq!(initial.json().as_array().unwrap().len(), 1);

    // Without `mode`: empty source_path creates a blank workspace (EnvMountSpec::None).
    let generic_spawn = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "name": "API 空白工作区" }),
    )
    .await;
    assert_eq!(generic_spawn.status, 200, "body: {}", generic_spawn.text());
    let generic_id = generic_spawn.json()["spawn"]["workspace"]["ws_id"]
        .as_str()
        .expect("generic ws_id")
        .to_string();
    assert_eq!(generic_spawn.json()["spawn"]["workspace"]["mode"].as_str().unwrap(), "generic");
    assert!(fx.home.workspaces_dir().join(&generic_id).join("work").is_dir());

    // Without `mode`: a single Git repo directory auto-detects Git and defaults name to basename.
    let single_repo_dir = fx.home.root().parent().unwrap().join("my-single-git-app");
    init_git_repo(&single_repo_dir);
    let git_spawn = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "source_path": single_repo_dir.to_string_lossy() }),
    )
    .await;
    assert_eq!(git_spawn.status, 200, "body: {}", git_spawn.text());
    let git_id = git_spawn.json()["spawn"]["workspace"]["ws_id"]
        .as_str()
        .expect("git ws_id")
        .to_string();
    assert_eq!(git_spawn.json()["spawn"]["workspace"]["mode"].as_str().unwrap(), "git");
    assert_eq!(git_spawn.json()["spawn"]["workspace"]["name"].as_str().unwrap(), "my-single-git-app");
    assert_eq!(
        fs::read_to_string(fx.home.workspaces_dir().join(&git_id).join("work/hello.txt")).unwrap(),
        "line1\nline2\nline3\n"
    );

    // Without `mode`: multi-repo parent directory containing 2+ nested Git repos.
    let multi_parent = fx.home.root().parent().unwrap().join("adc-cross-domain");
    init_git_repo(&multi_parent.join("repo-a"));
    init_git_repo(&multi_parent.join("repo-b"));
    fs::create_dir_all(multi_parent.join("docs")).unwrap();
    fs::write(multi_parent.join("docs/readme.md"), b"cross domain notes\n").unwrap();

    let multi_spawn = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "source_path": multi_parent.to_string_lossy() }),
    )
    .await;
    assert_eq!(multi_spawn.status, 200, "body: {}", multi_spawn.text());
    let multi_id = multi_spawn.json()["spawn"]["workspace"]["ws_id"]
        .as_str()
        .expect("multi ws_id")
        .to_string();
    assert_eq!(multi_spawn.json()["spawn"]["workspace"]["name"].as_str().unwrap(), "adc-cross-domain");

    let list_after = bearer_get(srv.addr, "/api/workspaces", &srv.token).await;
    assert_eq!(list_after.status, 200);
    let arr = list_after.json();
    let arr = arr.as_array().unwrap();
    assert_eq!(arr.len(), 4, "expected 4 workspaces, got {arr:?}");
    let ids: Vec<&str> = arr.iter().filter_map(|w| w["ws_id"].as_str()).collect();
    assert!(ids.contains(&generic_id.as_str()));
    assert!(ids.contains(&git_id.as_str()));
    assert!(ids.contains(&multi_id.as_str()));

    let multi_summary = arr.iter().find(|w| w["ws_id"] == multi_id).unwrap();
    let summary_repos = multi_summary["git_repos"].as_array().unwrap();
    assert_eq!(summary_repos.len(), 2, "summary git_repos: {summary_repos:?}");

    let git_summary = arr.iter().find(|w| w["ws_id"] == git_id).unwrap();
    let single_repos = git_summary["git_repos"].as_array().unwrap();
    assert_eq!(single_repos.len(), 1);
    assert_eq!(single_repos[0]["rel_path"].as_str().unwrap(), ".");

    let detail = bearer_get(srv.addr, &format!("/api/workspaces/{multi_id}"), &srv.token).await;
    assert_eq!(detail.status, 200);
    let dj = detail.json();
    let repos = dj["detail"]["git_repos"].as_array().unwrap();
    assert_eq!(repos.len(), 2, "detail git_repos: {repos:?}");
    assert_eq!(repos[0]["rel_path"].as_str().unwrap(), "repo-a");
    assert_eq!(repos[1]["rel_path"].as_str().unwrap(), "repo-b");
    assert_eq!(repos[0]["has_origin_counterpart"], true);

    // Multi-repo git apply preview returns repo_results without modifying origin sub-repos.
    for sub in ["repo-a", "repo-b"] {
        let sub_work = fx.home.workspaces_dir().join(&multi_id).join("work").join(sub);
        fs::write(sub_work.join("feature.txt"), format!("feature in {sub}\n")).unwrap();
        git_out(&sub_work, &["add", "-A"]);
        git_out(&sub_work, &["commit", "-m", "feature commit"]);
    }
    let multi_apply_preview = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{multi_id}/apply/preview"),
        &srv.token,
        &json!({ "mode": "git", "branch": "aetherfs/multi-test" }),
    )
    .await;
    assert_eq!(multi_apply_preview.status, 200, "body: {}", multi_apply_preview.text());
    let repo_results = multi_apply_preview.json()["repo_results"].as_array().cloned().unwrap_or_default();
    assert_eq!(repo_results.len(), 2, "expected 2 repo_results, got {repo_results:?}");
    assert!(repo_results.iter().all(|r| r["commits_ahead"].as_u64().unwrap_or(0) >= 1));
    assert_eq!(
        git_out(&multi_parent.join("repo-a"), &["branch", "--list", "aetherfs/multi-test"]),
        "",
        "dry-run must not create branches in origin sub-repos"
    );

    // Legacy explicit mode:"git" without path now falls back to an empty workspace per unified rules.
    let bad_git = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "mode": "git", "source_path": "   " }),
    )
    .await;
    assert_eq!(bad_git.status, 200, "empty source_path creates blank workspace: {}", bad_git.text());
    assert_eq!(bad_git.json()["spawn"]["workspace"]["mode"].as_str().unwrap(), "generic");

    srv.stop().await;
}

#[tokio::test]
async fn test_10_code_view_endpoints_and_artifacts_unification() {
    let (_guard, fx) = setup_fixture().await;

    let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
    let paths = mgr.workspace_paths(&fx.ws_id).unwrap();
    fs::create_dir_all(&paths.work).unwrap();
    // Ensure artifacts/ dir exists inside work/ and write a deliverable there.
    let artifacts_dir = paths.work.join("artifacts");
    fs::create_dir_all(&artifacts_dir).unwrap();
    fs::write(
        artifacts_dir.join("report.md"),
        b"# Artifact Report\n\nDelivered via work/artifacts/.\n",
    )
    .unwrap();
    fs::write(paths.work.join("secret.txt"), b"TOP_SECRET_WORK_CONTENT\n").unwrap();
    let work_readme = paths.work.join("README.md");
    if !work_readme.exists() {
        fs::write(&work_readme, b"# Work Readme\n").unwrap();
    }
    fs::write(work_dir_status(&paths.work), b"# Status\n\nIn progress.\n").unwrap();
    fs::write(paths.work.join("AGENTS.md"), b"# Agents\n").unwrap();

    // Build a multi-repo workspace via SpawnSource::Dir (work/repos/repo-a, work/repos/repo-b).
    let multi_src = fx.home.root().parent().unwrap().join("multi-code-ws");
    let repo_a_origin = multi_src.join("repo-a");
    let repo_b_origin = multi_src.join("repo-b");
    init_git_repo(&repo_a_origin);
    init_git_repo(&repo_b_origin);
    let spawned_multi = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Dir { source_dir: multi_src },
            name: None,
            env: aetherfs_workspace::EnvMountSpec::None,
            labels: BTreeMap::new(),
            ttl_days: None,
            no_scaffold: false,
            ..Default::default()
        })
        .unwrap();
    let multi_ws_id = spawned_multi.workspace.ws_id.clone();
    let multi_work = &spawned_multi.paths.work;

    // Modify tracked file + add untracked file in repo-a; add ignored file in .git.
    fs::write(
        multi_work.join("repo-a/hello.txt"),
        b"line1\nline2 changed by agent\nline3\nline4 new\n",
    )
    .unwrap();
    fs::create_dir_all(multi_work.join("repo-a/src")).unwrap();
    fs::write(
        multi_work.join("repo-a/src/main.rs"),
        b"fn main() {\n    println!(\"hello\");\n}\n",
    )
    .unwrap();
    assert!(multi_work.join("repo-b/hello.txt").is_file());
    fs::write(multi_work.join("repo-a/.git/ignore_check.txt"), b"ignored\n").unwrap();
    // Also symlink a clean-looking file to outside work/ for traversal guard checks.
    std::os::unix::fs::symlink("/etc/passwd", multi_work.join("repo-a/escape_link")).unwrap();

    let srv = start_server(fx.home.clone(), None).await;

    // 1. work/artifacts/report.md appears in workspace detail and previews via /artifact-content.
    let detail = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(detail.status, 200, "body: {}", detail.text());
    let dj = detail.json();
    let files = dj["outputs_files"].as_array().unwrap();
    let art_entry = files
        .iter()
        .find(|f| f["rel_path"].as_str() == Some("report.md") && f["source_dir"].as_str() == Some("artifacts"))
        .expect("report.md from artifacts/ must appear in outputs_files");
    assert!(dj["deliverables_files"].is_array());
    assert_eq!(dj["agents_md_exists"], true);
    assert!(dj["status_md"].as_str().unwrap().contains("In progress."));

    let art_preview = bearer_get(
        srv.addr,
        &format!(
            "/api/workspaces/{}/artifact-content?path={}",
            fx.ws_id,
            art_entry["query_path"].as_str().unwrap()
        ),
        &srv.token,
    )
    .await;
    assert_eq!(art_preview.status, 200, "body: {}", art_preview.text());
    assert!(art_preview.json()["content"].as_str().unwrap().contains("Artifact Report"));

    let art_direct = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/artifact-content?path=report.md", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(art_direct.status, 200);
    assert!(art_direct.json()["content"].as_str().unwrap().contains("Artifact Report"));
    assert_eq!(art_entry["published"], false);
    let published = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/artifact-content?path=report.md&published=true", fx.ws_id),
        &srv.token,
    ).await;
    assert_eq!(published.status, 200);
    assert!(published.json()["content"].as_str().unwrap().contains("Report Title"));

    let escape = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/artifact-content?path=../work/secret.txt", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(escape.status, 403, "expected 403, got {}", escape.text());
    assert!(!escape.text().contains("TOP_SECRET_WORK_CONTENT"));

    // 2. Multi-repo code-view tree.
    let tree_all = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{multi_ws_id}/code-view/tree?changed_only=0"),
        &srv.token,
    )
    .await;
    assert_eq!(tree_all.status, 200, "body: {}", tree_all.text());
    let tj: aetherfs_workspace::CodeViewTree = serde_json::from_slice(&tree_all.body).unwrap();
    assert_eq!(tj.ws_id, multi_ws_id);
    assert!(tj.entries.len() >= 3, "expected entries from both repos: {:?}", tj.entries);
    assert!(tj.entries.iter().all(|e| !e.path.contains(".git")), "tree must exclude .git files");
    assert!(tj.entries.iter().all(|e| e.path != "escape_link"), "symlink escaping work must not be listed");
    assert!(tj.changed_files >= 2, "expected at least 2 changed files: {}", tj.changed_files);

    let tree_changed = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{multi_ws_id}/code-view/tree?changed_only=1"),
        &srv.token,
    )
    .await;
    assert_eq!(tree_changed.status, 200);
    let tcj: aetherfs_workspace::CodeViewTree = serde_json::from_slice(&tree_changed.body).unwrap();
    assert!(tcj.entries.iter().all(|e| e.change_status.is_some()), "changed_only must return only changed files");
    assert!(tcj.entries.len() < tj.entries.len(), "filtered list must be smaller than full tree");

    // 3. code-view/file content + baseline diff_hunks.
    let entry_a = tj
        .entries
        .iter()
        .find(|e| e.path.ends_with("hello.txt") && e.change_status.is_some())
        .expect("modified hello.txt in repo-a");
    let file_res = bearer_get(
        srv.addr,
        &format!(
            "/api/workspaces/{multi_ws_id}/code-view/file?path={}",
            entry_a.path
        ),
        &srv.token,
    )
    .await;
    assert_eq!(file_res.status, 200, "body: {}", file_res.text());
    let fj: aetherfs_workspace::CodeViewFile = serde_json::from_slice(&file_res.body).unwrap();
    assert!(fj.content.as_deref().unwrap_or("").contains("line2 changed by agent"));
    assert!(fj.diff_hunks.as_ref().is_some_and(|h| !h.is_empty()), "expected non-empty diff_hunks");
    assert!(fj.abs_path.ends_with("hello.txt"));

    // 4. .git path escape returns 403.
    let git_cfg = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{multi_ws_id}/code-view/file?path=repo-a/.git/config"),
        &srv.token,
    )
    .await;
    assert_eq!(git_cfg.status, 403, "expected 403 for .git/config, got {}", git_cfg.text());

    let traversal = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{multi_ws_id}/code-view/file?path=../../etc/passwd"),
        &srv.token,
    )
    .await;
    assert_eq!(traversal.status, 403);

    // 5. code-view/materialize creates external read-only APFS clone dir on disk.
    let mat = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{multi_ws_id}/code-view/materialize"),
        &srv.token,
        &json!({ "open_in_finder": false }),
    )
    .await;
    assert_eq!(mat.status, 200, "body: {}", mat.text());
    let mj = mat.json();
    assert_eq!(mj["ws_id"].as_str().unwrap(), multi_ws_id);
    let view_path = PathBuf::from(mj["path"].as_str().unwrap());
    assert!(view_path.is_dir(), "materialized code view dir must exist: {}", view_path.display());
    assert!(view_path.starts_with(fx.home.views_dir()));
    assert!(!view_path.starts_with(&multi_work));
    assert!(mj["file_count"].as_u64().unwrap() >= 2);
    assert!(view_path.join(".READONLY_CODE_VIEW").is_file());
    let mat_file = fs::read_to_string(view_path.join(&entry_a.path)).unwrap();
    assert!(mat_file.contains("line2 changed by agent"));

    srv.stop().await;
}

fn work_dir_status(work: &Path) -> PathBuf {
    work.join("STATUS.md")
}

#[tokio::test]
async fn test_11_projects_and_workspace_repo_endpoints() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;
    let base_dir = fx.home.root().parent().unwrap().to_path_buf();

    // Create project without root first, then add repos explicitly.
    let create_no_root = bearer_post(
        srv.addr,
        "/api/projects",
        &srv.token,
        &json!({ "name": "API Empty Root Project", "create_default_workspace": false }),
    )
    .await;
    assert_eq!(create_no_root.status, 200, "{}", create_no_root.text());
    let p1_id = create_no_root.json()["project"]["project_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(create_no_root.json()["project"]["default_ws_id"].is_null());

    let extra_repo = base_dir.join("api-extra-repo");
    init_git_repo(&extra_repo);
    fs::write(extra_repo.join("dirty.txt"), b"dirty http").unwrap();

    let add_r = bearer_post(
        srv.addr,
        &format!("/api/projects/{p1_id}/repos"),
        &srv.token,
        &json!({
            "rel_path": "repos/extra",
            "origin_path": extra_repo.to_string_lossy(),
            "default_ref": "HEAD"
        }),
    )
    .await;
    assert_eq!(add_r.status, 200, "{}", add_r.text());
    assert_eq!(add_r.json()["repos"].as_array().unwrap().len(), 1);

    // Invalid traversal rel_path -> 400.
    let bad_rel = bearer_post(
        srv.addr,
        &format!("/api/projects/{p1_id}/repos"),
        &srv.token,
        &json!({ "rel_path": "../escape", "origin_path": extra_repo.to_string_lossy() }),
    )
    .await;
    assert_eq!(bad_rel.status, 400);

    // Project create with root auto-discovers repos and creates default workspace.
    let proj_root = base_dir.join("api-proj-root");
    fs::create_dir_all(proj_root.join("docs")).unwrap();
    fs::write(proj_root.join("AGENTS.md"), b"# Root Agents\n").unwrap();
    init_git_repo(&proj_root.join("repo-x"));
    init_git_repo(&proj_root.join("repo-y"));
    fs::write(proj_root.join("repo-x/local.txt"), b"local dirty").unwrap();

    let create_root = bearer_post(
        srv.addr,
        "/api/projects",
        &srv.token,
        &json!({
            "name": "API Root Project",
            "root_path": proj_root.to_string_lossy(),
            "description": "root desc"
        }),
    )
    .await;
    assert_eq!(create_root.status, 200, "{}", create_root.text());
    let pj = create_root.json();
    let p2_id = pj["project"]["project_id"].as_str().unwrap().to_string();
    let default_ws = pj["project"]["default_ws_id"].as_str().unwrap().to_string();
    assert_eq!(pj["repos"].as_array().unwrap().len(), 2);
    assert_eq!(pj["workspaces"].as_array().unwrap().len(), 1);

    // Default workspace is clean for repo-x and preserves top-level AGENTS.md.
    let d_resp = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{default_ws}"),
        &srv.token,
    )
    .await;
    assert_eq!(d_resp.status, 200);
    let dj = d_resp.json();
    assert_eq!(
        dj["detail"]["workspace"]["project_id"].as_str(),
        Some(p2_id.as_str())
    );
    assert_eq!(
        dj["detail"]["workspace"]["include_local"].as_bool(),
        Some(false)
    );
    assert_eq!(dj["detail"]["inherited_changes"].as_array().unwrap().len(), 0);
    assert_eq!(dj["detail"]["workspace_repos"].as_array().unwrap().len(), 2);

    // List projects, get single project, and status includes projects.
    let list_p = bearer_get(srv.addr, "/api/projects", &srv.token).await;
    assert_eq!(list_p.status, 200);
    assert_eq!(list_p.json().as_array().unwrap().len(), 2);
    let show_p = bearer_get(srv.addr, &format!("/api/projects/{p1_id}"), &srv.token).await;
    assert_eq!(show_p.status, 200);
    assert_eq!(show_p.json()["repos"].as_array().unwrap().len(), 1);
    let status_res = bearer_get(srv.addr, "/api/status", &srv.token).await;
    assert_eq!(status_res.status, 200);
    assert_eq!(status_res.json()["projects"].as_array().unwrap().len(), 2);

    // POST /api/workspaces/spawn with project_id + include_local=true.
    let spawn_local = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "project_id": p2_id, "include_local": true, "name": "local-task" }),
    )
    .await;
    assert_eq!(spawn_local.status, 200, "{}", spawn_local.text());
    let local_ws_id = spawn_local.json()["spawn"]["workspace"]["ws_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        spawn_local.json()["spawn"]["workspace"]["include_local"].as_bool(),
        Some(true)
    );
    assert_eq!(
        fs::read_to_string(
            fx.home.workspaces_dir().join(&local_ws_id).join("work/repo-x/local.txt"),
        )
        .unwrap(),
        "local dirty"
    );

    // Summaries in /api/workspaces include new fields.
    let ws_list = bearer_get(srv.addr, "/api/workspaces", &srv.token).await;
    let arr = ws_list.json();
    let sum = arr
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["ws_id"] == local_ws_id)
        .unwrap();
    assert_eq!(sum["project_id"].as_str(), Some(p2_id.as_str()));
    assert_eq!(sum["include_local"].as_bool(), Some(true));
    assert!(sum["inherited_changes"].as_array().unwrap().len() >= 1);
    assert!(sum["workspace_repos"].as_array().unwrap().len() >= 2);

    // POST /api/workspaces/{id}/repos binds an additional repo cleanly.
    let ws_add = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{default_ws}/repos"),
        &srv.token,
        &json!({
            "rel_path": "extra/api-repo",
            "origin_path": extra_repo.to_string_lossy(),
        }),
    )
    .await;
    assert_eq!(ws_add.status, 200, "{}", ws_add.text());
    assert_eq!(ws_add.json()["rel_path"].as_str(), Some("extra/api-repo"));
    assert_eq!(ws_add.json()["inherited_local"].as_bool(), Some(false));
    assert!(
        !fx.home
            .workspaces_dir()
            .join(&default_ws)
            .join("work/extra/api-repo/dirty.txt")
            .exists()
    );

    srv.stop().await;
}

#[tokio::test]
async fn test_12_stage2_delivery_and_artifact_endpoints() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    // Publish artifact v1 then v2 to test artifact_versions and published=true prefix normalization.
    let art_dir = fx.home.workspaces_dir().join(&fx.ws_id).join("work/artifacts");
    fs::create_dir_all(&art_dir).unwrap();
    let report = art_dir.join("api-report.md");
    fs::write(&report, b"http v1\n").unwrap();
    {
        let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
        for (title, body) in [("V1", "http v1\n"), ("V2", "http v2\n")] {
            fs::write(&report, body).unwrap();
            mgr.publish(PublishRequest {
                ws_id: fx.ws_id.clone(),
                rel_path: "api-report.md".into(),
                title: Some(title.into()),
                kind: None,
                summary: None,
            }).unwrap();
        }
    }

    let versions_resp = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/artifact-versions?path=artifacts/api-report.md", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(versions_resp.status, 200, "body: {}", versions_resp.text());
    let versions = versions_resp.json();
    assert_eq!(versions["count"], 2);
    assert_eq!(versions["versions"][0]["version_num"], 1);
    assert_eq!(versions["versions"][1]["version_num"], 2);

    let pub_prefixed = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/artifact-content?path=artifacts/api-report.md&published=true", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(pub_prefixed.status, 200, "body: {}", pub_prefixed.text());
    assert_eq!(pub_prefixed.json()["content"], "http v2\n");

    // Raw mutable apply confirm via HTTP must be 409 DELIVERY_CONFIRM_REQUIRED.
    let direct_confirm = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/apply/confirm", fx.ws_id),
        &srv.token,
        &json!({ "branch": "http/direct-branch", "allow_dirty": true }),
    )
    .await;
    assert_eq!(direct_confirm.status, 409);
    assert_eq!(direct_confirm.json()["error"], "DELIVERY_CONFIRM_REQUIRED");
    assert_eq!(git_out(&fx.origin_path, &["branch", "--list", "http/direct-branch"]), "");

    // Create immutable delivery via POST /api/workspaces/{id}/deliveries.
    fs::write(fx.home.workspaces_dir().join(&fx.ws_id).join("work/feature_http.rs"), b"pub fn x() {}\n").unwrap();
    let create_resp = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/deliveries", fx.ws_id),
        &srv.token,
        &json!({
            "title": "HTTP Delivery",
            "summary": "api test",
            "evidence": ["ui_api"],
            "commit_message": "http candidate"
        }),
    )
    .await;
    assert_eq!(create_resp.status, 200, "body: {}", create_resp.text());
    let delivery = create_resp.json();
    let did = delivery["delivery"]["delivery_id"].as_str().unwrap().to_string();
    assert_eq!(delivery["artifacts"].as_array().unwrap().len(), 2);
    assert_eq!(delivery["delivery"]["progress"]["stage"], "frozen");

    // GET list + show + unauthenticated rejection.
    let no_auth = bearer_get(srv.addr, &format!("/api/deliveries/{did}"), "wrong-token").await;
    assert_eq!(no_auth.status, 401);
    let list_resp = bearer_get(srv.addr, &format!("/api/workspaces/{}/deliveries", fx.ws_id), &srv.token).await;
    assert_eq!(list_resp.status, 200);
    assert_eq!(list_resp.json()["count"], 1);
    let show_resp = bearer_get(srv.addr, &format!("/api/deliveries/{did}"), &srv.token).await;
    assert_eq!(show_resp.status, 200);
    assert_eq!(show_resp.json()["delivery"]["title"], "HTTP Delivery");

    // Code view endpoints on frozen delivery.
    let tree_resp = bearer_get(srv.addr, &format!("/api/deliveries/{did}/code-view/tree?changed_only=true"), &srv.token).await;
    assert_eq!(tree_resp.status, 200, "body: {}", tree_resp.text());
    let entries = tree_resp.json()["entries"].as_array().cloned().unwrap_or_default();
    assert!(entries.iter().any(|e| e["path"] == "feature_http.rs"), "entries: {entries:?}");

    let file_resp = bearer_get(srv.addr, &format!("/api/deliveries/{did}/code-view/file?path=feature_http.rs"), &srv.token).await;
    assert_eq!(file_resp.status, 200, "body: {}", file_resp.text());
    assert_eq!(file_resp.json()["change_status"], "A");
    assert_eq!(file_resp.json()["content"], "pub fn x() {}\n");

    let mat_resp = bearer_post(srv.addr, &format!("/api/deliveries/{did}/code-view/materialize"), &srv.token, &json!({})).await;
    assert_eq!(mat_resp.status, 200, "body: {}", mat_resp.text());
    let mat_path = PathBuf::from(mat_resp.json()["path"].as_str().unwrap());
    assert!(mat_path.join("feature_http.rs").is_file());
    assert!(mat_path.join("work/feature_http.rs").is_file() || mat_path.join("feature_http.rs").is_file());

    // Apply preview + confirm endpoints on delivery.
    let branch_name = format!("http-review-{did}");
    let preview = bearer_post(
        srv.addr,
        &format!("/api/deliveries/{did}/apply/preview"),
        &srv.token,
        &json!({ "branch": branch_name }),
    )
    .await;
    assert_eq!(preview.status, 200, "body: {}", preview.text());
    assert_eq!(preview.json()["confirmable"], true);
    let plan_id = preview.json()["plan_id"].as_str().unwrap().to_string();
    let list_url = format!("/api/workspaces/{}/deliveries", fx.ws_id);
    let detail_url = format!("/api/deliveries/{did}");
    let checked = bearer_get(srv.addr, &list_url, &srv.token).await.json();
    let frozen = &checked["deliveries"][0];
    assert_eq!(frozen["status"], "frozen");
    assert_eq!(frozen["progress"]["stage"], "planned");
    assert_eq!(frozen["progress"]["primary"]["target_branch"], branch_name);
    assert!(frozen["progress"]["primary"].get("plan_json").is_none());
    let checked_detail = bearer_get(srv.addr, &detail_url, &srv.token).await.json();
    assert_eq!(checked_detail["delivery"]["progress"], frozen["progress"]);
    assert_eq!(checked_detail["plans"][0]["git_targets"][0]["target_branch"], branch_name);
    assert!(git_out(&fx.origin_path, &["branch", "--list", &branch_name]).is_empty());

    let confirm = bearer_post(
        srv.addr,
        &format!("/api/deliveries/{did}/apply/confirm"),
        &srv.token,
        &json!({ "plan_id": plan_id }),
    )
    .await;
    assert_eq!(confirm.status, 200, "body: {}", confirm.text());
    assert_eq!(confirm.json()["applied"], true);
    assert_eq!(
        git_out(&fx.origin_path, &["rev-parse", &format!("refs/heads/{branch_name}")]),
        delivery["repos"][0]["candidate_commit"].as_str().unwrap()
    );

    // /api/workspaces/{id}/apply/confirm delegates when delivery_id + plan_id supplied (idempotent).
    let delegated = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/apply/confirm", fx.ws_id),
        &srv.token,
        &json!({ "delivery_id": did, "plan_id": plan_id }),
    )
    .await;
    assert_eq!(delegated.status, 200, "body: {}", delegated.text());
    assert_eq!(delegated.json()["already_applied"], true);

    let applied = bearer_get(srv.addr, &detail_url, &srv.token).await.json();
    let target = &applied["plans"][0]["git_targets"][0];
    assert_eq!(applied["delivery"]["progress"]["stage"], "applied");
    assert_eq!(applied["delivery"]["progress"]["applied_count"], 1);
    assert_eq!(target["main_status"], "not_merged");
    assert_eq!(target["tree_status"], "different");
    assert!(target["checked_at"].is_string());
    assert_eq!(target["main_commit"], fx.base_commit);
    assert_eq!(target["target_branch"], branch_name);
    assert_eq!(target["branch_status"], "unchanged");
    assert_eq!(
        target["origin_path"],
        json!(fx.origin_path.canonicalize().unwrap())
    );
    let retry = bearer_post(
        srv.addr,
        &format!("{detail_url}/apply/preview"),
        &srv.token,
        &json!({"branch":"second-review"}),
    )
    .await;
    assert_eq!(retry.json()["confirmable"], true);
    let progress = bearer_get(srv.addr, &list_url, &srv.token).await.json()["deliveries"][0]["progress"].clone();
    assert_eq!(progress["stage"], "applied");
    assert_eq!(progress["primary"]["target_branch"], branch_name);
    assert_eq!(progress["latest_attempt"]["target_branch"], "second-review");
    // An unrelated re-preview and an external merge must not change the
    // original receipt. Even a deleted review branch can already be in main.
    git_out(&fx.origin_path,&["merge","--ff-only",&branch_name]);
    git_out(&fx.origin_path,&["branch","-d",&branch_name]);
    git_out(&fx.origin_path,&["pack-refs","--all"]);
    let after = bearer_get(srv.addr, &detail_url, &srv.token).await.json();
    let updated = &after["plans"][0]["git_targets"][0];
    assert_eq!(updated["main_status"], "merged");
    assert_eq!(updated["tree_status"], "identical");
    assert_eq!(updated["candidate_tree"], updated["main_tree"]);
    assert_eq!(updated["branch_status"], "missing");
    assert_eq!(after["delivery"]["progress"],progress);
    assert_eq!(after["plans"][0]["plan_id"],plan_id);
    srv.stop().await;
}

#[tokio::test]
async fn test_13_stage5_checkpoint_and_immutable_artifact_version_content() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;
    let ws = &fx.ws_id;

    let art_dir = fx.home.workspaces_dir().join(ws).join("work/artifacts");
    fs::create_dir_all(&art_dir).unwrap();
    let rel_file = art_dir.join("immutable.md");

    // Publish v1 via filesystem write + manager.publish, then create checkpoint via HTTP.
    fs::write(&rel_file, b"# Immutable V1\noriginal body\n").unwrap();
    let v1 = {
        let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
        mgr.publish(PublishRequest {
            ws_id: ws.clone(),
            rel_path: "immutable.md".to_string(),
            title: Some("Immutable V1".to_string()),
            kind: Some("doc".to_string()),
            summary: None,
        })
        .unwrap()
    };

    let ck_resp = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{ws}/checkpoint"),
        &srv.token,
        &json!({ "message": "stage5 http checkpoint" }),
    )
    .await;
    assert_eq!(ck_resp.status, 200, "body: {}", ck_resp.text());
    let ck = ck_resp.json();
    assert_eq!(ck["snapshot"]["message"], "stage5 http checkpoint");
    assert!(ck["snapshot"]["snap_id"].as_str().unwrap().starts_with("snap-"));
    assert!(ck["entries_count"].as_u64().unwrap() > 0);

    // Also verify checkpoint with omitted/empty body works.
    let ck_empty = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{ws}/checkpoint"),
        &srv.token,
        &json!({}),
    )
    .await;
    assert_eq!(ck_empty.status, 200, "body: {}", ck_empty.text());

    // Modify live draft in work/artifacts/, verify v1 version endpoint still serves original bytes.
    fs::write(&rel_file, b"# Live Draft MODIFIED\nunpublished draft edits\n").unwrap();
    let versions = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-versions?path=immutable.md"),
        &srv.token,
    )
    .await;
    assert_eq!(versions.status, 200);
    let v1_meta = versions.json()["versions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["version_num"] == 1 || (v1.blob_hash.is_some() && v["blob_hash"] == v1.blob_hash.as_deref().unwrap_or("")))
        .cloned()
        .expect("v1 version row");
    let v1_id = v1_meta["version_id"].as_str().unwrap().to_string();

    let v1_preview = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-versions/{v1_id}/content"),
        &srv.token,
    )
    .await;
    assert_eq!(v1_preview.status, 200, "body: {}", v1_preview.text());
    let v1j = v1_preview.json();
    assert_eq!(v1j["version_num"], 1);
    assert_eq!(v1j["published"], true);
    assert_eq!(v1j["kind"], "markdown");
    assert_eq!(v1j["content"], "# Immutable V1\noriginal body\n");

    let v1_raw = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-versions/{v1_id}/content?raw=1"),
        &srv.token,
    )
    .await;
    assert_eq!(v1_raw.status, 200);
    assert_eq!(v1_raw.text(), "# Immutable V1\noriginal body\n");
    assert!(v1_raw.header("content-type").unwrap_or("").contains("text/markdown"));

    // Publish v2, verify v1 stays immutable while v2 serves new content, and wrong ws rejects v1_id.
    let v2 = {
        let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
        fs::write(&rel_file, b"# Immutable V2\nsecond release\n").unwrap();
        mgr.publish(PublishRequest {
            ws_id: ws.clone(),
            rel_path: "immutable.md".to_string(),
            title: Some("Immutable V2".to_string()),
            kind: Some("doc".to_string()),
            summary: None,
        })
        .unwrap()
    };
    assert_ne!(v1.blob_hash, v2.blob_hash);
    let v1_after = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-versions/{v1_id}/content"),
        &srv.token,
    )
    .await;
    assert_eq!(v1_after.status, 200);
    assert_eq!(v1_after.json()["content"], "# Immutable V1\noriginal body\n");

    let v2_list = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-versions?path=immutable.md"),
        &srv.token,
    )
    .await;
    let v2_id = v2_list.json()["versions"][1]["version_id"]
        .as_str()
        .unwrap()
        .to_string();
    let v2_preview = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-versions/{v2_id}/content"),
        &srv.token,
    )
    .await;
    assert_eq!(v2_preview.status, 200);
    assert_eq!(v2_preview.json()["content"], "# Immutable V2\nsecond release\n");

    // Unknown version_id -> 404.
    let missing = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/artifact-versions/ver-nonexistent/content"),
        &srv.token,
    )
    .await;
    assert_eq!(missing.status, 404);

    // Dehydrate workspace -> POST /checkpoint must map WORKSPACE_DEHYDRATED to HTTP 409.
    {
        let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
        mgr.dehydrate(ws).unwrap();
    }
    let dehydrated_ck = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{ws}/checkpoint"),
        &srv.token,
        &json!({ "message": "should fail 409" }),
    )
    .await;
    assert_eq!(dehydrated_ck.status, 409, "body: {}", dehydrated_ck.text());
    assert_eq!(dehydrated_ck.json()["error"], "WORKSPACE_DEHYDRATED");

    // /api/status enrichment checks.
    let status = bearer_get(srv.addr, "/api/status", &srv.token).await;
    assert_eq!(status.status, 200);
    let st = status.json();
    assert!(st["space_accounting"]["estimated_physical_footprint_bytes"].is_u64());
    assert!(st["projects"].is_array());
    let ws0 = &st["workspaces"][0];
    assert!(ws0["health"]["status"].is_string());
    assert!(ws0["space_accounting"]["logical_bytes"].is_u64());
    assert!(ws0["include_local"].is_boolean());
    assert!(ws0["inherited_changes"].is_array());
    assert!(ws0["git_repos"].is_array());

    srv.stop().await;
}

#[tokio::test]
async fn test_git_url_http_spawn_and_repo_binding() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;

    let remote_a = fx._tmp.path().join("remote-alpha");
    let remote_b = fx._tmp.path().join("remote-beta");
    init_git_repo(&remote_a);
    init_git_repo(&remote_b);
    let url_a = format!("file://{}", remote_a.display());
    let url_b = format!("file://{}", remote_b.display());

    // 1. Single source_url.
    let r1 = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "source_url": url_a }),
    )
    .await;
    assert_eq!(r1.status, 200, "body: {}", r1.text());
    let ws1 = r1.json();
    assert_eq!(ws1["spawn"]["workspace"]["name"], "remote-alpha");
    assert_eq!(ws1["spawn"]["workspace"]["mode"], "git");
    let ws1_work = PathBuf::from(ws1["spawn"]["paths"]["work"].as_str().unwrap());
    assert!(ws1_work.join("hello.txt").is_file());
    let ws1_id = ws1["spawn"]["workspace"]["ws_id"].as_str().unwrap().to_string();

    // 2. Multi-line source_url creates multi-repo workspace.
    let multi_text = format!("\n{url_a}\n\n{url_b}\n");
    let r2 = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "source_url": multi_text }),
    )
    .await;
    assert_eq!(r2.status, 200, "body: {}", r2.text());
    let ws2_work = PathBuf::from(r2.json()["spawn"]["paths"]["work"].as_str().unwrap());
    assert!(ws2_work.join("repos/remote-alpha/.git").is_dir());
    assert!(ws2_work.join("repos/remote-beta/.git").is_dir());

    // 3. Git URL pasted directly in source_path (must not be treated as local path).
    let r3 = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "source_path": url_b }),
    )
    .await;
    assert_eq!(r3.status, 200, "body: {}", r3.text());
    assert_eq!(r3.json()["spawn"]["workspace"]["mode"], "git");
    assert_eq!(r3.json()["spawn"]["workspace"]["name"], "remote-beta");

    // 4. include_local with source_url is rejected with 400.
    let r4 = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "source_url": url_a, "include_local": true }),
    )
    .await;
    assert_eq!(r4.status, 400, "body: {}", r4.text());

    // 5. Project add-repo via origin_url with omitted rel_path auto-derives repos/<name>.
    let cp = bearer_post(
        srv.addr,
        "/api/projects",
        &srv.token,
        &json!({ "name": "Remote URL Project", "create_default_workspace": false }),
    )
    .await;
    assert_eq!(cp.status, 200, "body: {}", cp.text());
    let pid = cp.json()["project"]["project_id"].as_str().unwrap().to_string();

    let pr = bearer_post(
        srv.addr,
        &format!("/api/projects/{pid}/repos"),
        &srv.token,
        &json!({ "origin_url": url_b }),
    )
    .await;
    assert_eq!(pr.status, 200, "body: {}", pr.text());
    let repos = pr.json()["repos"].as_array().unwrap().clone();
    assert!(repos.iter().any(|r| r["rel_path"] == "repos/remote-beta"));

    // 6. Workspace add-repo via origin_url on ws1 (auto-derived rel_path).
    let wr = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{ws1_id}/repos"),
        &srv.token,
        &json!({ "origin_url": url_b }),
    )
    .await;
    assert_eq!(wr.status, 200, "body: {}", wr.text());
    assert_eq!(wr.json()["rel_path"], "repos/remote-beta");
    assert!(ws1_work.join("repos/remote-beta/.git").is_dir());

    srv.stop().await;
}

async fn bearer_delete(addr: SocketAddr, path: &str, token: &str) -> HttpResponse {
    raw_http(
        addr,
        "DELETE",
        path,
        &[
            ("Authorization", &format!("Bearer {token}")),
            ("Accept", "application/json"),
        ],
        None,
    )
    .await
}

#[tokio::test]
async fn test_14_delete_workspace_and_project_endpoints() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(
        fx.home.clone(),
        Some("0123456789abcdef0123456789abcdef".to_string()),
    )
    .await;

    let index = bearer_get(srv.addr, "/", &srv.token).await;
    assert_eq!(index.status, 200);
    let html = String::from_utf8(index.body).unwrap();
    for needle in [
        "ws-del-btn",
        "proj-del-btn",
        "data-del-ws",
        "data-del-project",
        "danger-zone-card",
        "open-delete-ws",
        "kind: \"deleteWs\"",
        "kind: \"deleteProject\"",
        "仍然彻底删除",
        "只会删除 AetherFS 内的隔离副本",
    ] {
        assert!(html.contains(needle), "index.html missing UI hook: {needle}");
    }
    assert!(!html.contains("window.confirm"));

    // 1. Dirty workspace returns 409 WORKSPACE_HAS_UNSAVED_CHANGES, then force=1 deletes it (200).
    let ws_root = fx.home.workspaces_dir().join(&fx.ws_id);
    let conflict = bearer_delete(
        srv.addr,
        &format!("/api/workspaces/{}", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(conflict.status, 409, "body: {}", conflict.text());
    let cj = conflict.json();
    assert_eq!(cj["code"], "WORKSPACE_HAS_UNSAVED_CHANGES");
    assert_eq!(cj["error"], "WORKSPACE_HAS_UNSAVED_CHANGES");
    assert!(cj["message"].as_str().unwrap_or("").contains("unsaved"));
    assert!(cj["recovery"].as_str().unwrap_or("").contains("--force"));
    assert!(ws_root.is_dir(), "workspace dir kept after 409");

    let forced = bearer_delete(
        srv.addr,
        &format!("/api/workspaces/{}?force=1", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(forced.status, 200, "body: {}", forced.text());
    assert_eq!(forced.json()["removed_dir"], true);
    assert!(!ws_root.exists(), "workspace dir removed after force=1");
    assert!(fx.origin_path.join(".git").is_dir());
    assert_eq!(
        fs::read(fx.origin_path.join("hello.txt")).unwrap(),
        b"line1\nline2\nline3\n"
    );
    assert_eq!(git_out(&fx.origin_path, &["rev-parse", "HEAD"]), fx.base_commit);

    // 2. Project delete default detaches child workspaces; cascade deletes them with origin untouched.
    let p1_resp = bearer_post(
        srv.addr,
        "/api/projects",
        &srv.token,
        &json!({ "name": "HTTP Detach Proj", "create_default_workspace": true }),
    )
    .await;
    assert_eq!(p1_resp.status, 200, "body: {}", p1_resp.text());
    let p1 = p1_resp.json();
    let pid1 = p1["project"]["project_id"].as_str().unwrap().to_string();
    let def1 = p1["project"]["default_ws_id"].as_str().unwrap().to_string();
    let def1_root = fx.home.workspaces_dir().join(&def1);
    assert!(def1_root.is_dir());

    let det_resp = bearer_delete(srv.addr, &format!("/api/projects/{pid1}"), &srv.token).await;
    assert_eq!(det_resp.status, 200, "body: {}", det_resp.text());
    assert_eq!(det_resp.json()["deleted_workspaces"].as_array().unwrap().len(), 0);
    assert_eq!(det_resp.json()["detached_workspaces"].as_array().unwrap().len(), 1);
    assert!(def1_root.is_dir(), "detached workspace remains on disk");
    assert_eq!(
        bearer_get(srv.addr, &format!("/api/projects/{pid1}"), &srv.token).await.status,
        404
    );

    // Cascade on a dirty child requires force; original repo root_path stays intact.
    let proj_root = fx._tmp.path().join("http-proj-root");
    fs::create_dir_all(&proj_root).unwrap();
    fs::write(proj_root.join("root-marker.txt"), b"keep root marker").unwrap();
    let origin_sub = proj_root.join("subrepo");
    let origin_sub_head = init_git_repo(&origin_sub);

    let p2_resp = bearer_post(
        srv.addr,
        "/api/projects",
        &srv.token,
        &json!({ "name": "HTTP Cascade Proj", "root_path": proj_root, "create_default_workspace": false }),
    )
    .await;
    assert_eq!(p2_resp.status, 200, "body: {}", p2_resp.text());
    let pid2 = p2_resp.json()["project"]["project_id"].as_str().unwrap().to_string();

    let sp = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({ "source_path": origin_sub, "project_id": pid2 }),
    )
    .await;
    assert_eq!(sp.status, 200, "body: {}", sp.text());
    let child_ws = sp.json()["spawn"]["workspace"]["ws_id"].as_str().unwrap().to_string();
    let child_root = PathBuf::from(sp.json()["spawn"]["paths"]["root"].as_str().unwrap());
    fs::write(child_root.join("work/hello.txt"), b"dirty child change\n").unwrap();

    let scope = format!("/api/projects/{pid2}/delete-preflight");
    let pre = bearer_get(srv.addr, &scope, &srv.token).await.json();
    assert_eq!(pre["requires_force"], true);
    assert_eq!(pre["workspaces"][0]["ws_id"], child_ws);
    assert_eq!(pre["workspaces"][0]["risks"][0]["path"], "hello.txt");
    fs::write(
        child_root.join("work/hello.txt"),
        b"updated after preview\n",
    )
    .unwrap();
    let stale = bearer_delete(
        srv.addr,
        &format!(
            "/api/projects/{pid2}?delete_workspaces=1&force=true&confirm={}",
            pre["confirmation"].as_str().unwrap()
        ),
        &srv.token,
    )
    .await;
    assert_eq!(stale.status, 409);
    assert_eq!(stale.json()["code"], "DELETE_PREFLIGHT_STALE");
    assert!(child_root.is_dir());

    let cascade_refused = bearer_delete(
        srv.addr,
        &format!("/api/projects/{pid2}?delete_workspaces=true"),
        &srv.token,
    )
    .await;
    assert_eq!(cascade_refused.status, 409, "body: {}", cascade_refused.text());
    assert_eq!(cascade_refused.json()["code"], "WORKSPACE_HAS_UNSAVED_CHANGES");
    assert!(child_root.is_dir());
    assert_eq!(
        bearer_get(srv.addr, &format!("/api/projects/{pid2}"), &srv.token).await.status,
        200,
        "project must not be deleted when cascade fails"
    );

    let cascade_ok = bearer_delete(
        srv.addr,
        &format!("/api/projects/{pid2}?delete_workspaces=1&force=true"),
        &srv.token,
    )
    .await;
    assert_eq!(cascade_ok.status, 200, "body: {}", cascade_ok.text());
    assert_eq!(cascade_ok.json()["deleted_workspaces"].as_array().unwrap().len(), 1);
    assert_eq!(cascade_ok.json()["deleted_workspaces"][0], child_ws);
    let batch = cascade_ok.json()["batch"].clone();
    assert_eq!(batch["status"], "completed");
    let receipts = bearer_get(
        srv.addr,
        &format!(
            "/api/project-deletions?id={}",
            batch["batch_id"].as_str().unwrap()
        ),
        &srv.token,
    )
    .await;
    assert_eq!(receipts.json()["batches"][0], batch);
    assert_eq!(
        bearer_get(srv.addr, "/api/project-deletions?pending=true", &srv.token)
            .await
            .json()["batches"],
        json!([])
    );
    assert!(!child_root.exists());
    assert!(proj_root.join("root-marker.txt").is_file(), "project root_path untouched");
    assert_eq!(git_out(&origin_sub, &["rev-parse", "HEAD"]), origin_sub_head);
    assert_eq!(fs::read(origin_sub.join("hello.txt")).unwrap(), b"line1\nline2\nline3\n");

    srv.stop().await;
}

#[tokio::test]
async fn test_15_delete_preflight_and_cas_space_fields() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(
        fx.home.clone(),
        Some("0123456789abcdef0123456789abcdef".to_string()),
    )
    .await;

    let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();

    let clean_spawn = mgr
        .spawn(SpawnRequest {
            source: SpawnSource::Git {
                repo_path: fx.origin_path.clone(),
                rev: None,
            },
            name: Some("clean-preflight-ws".to_string()),
            no_scaffold: true,
            ..Default::default()
        })
        .unwrap();
    let clean_id = clean_spawn.workspace.ws_id;
    let clean_work = clean_spawn.paths.work;

    let clean_res = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{clean_id}/delete-preflight"),
        &srv.token,
    )
    .await;
    assert_eq!(clean_res.status, 200, "body: {}", clean_res.text());
    let clean = clean_res.json();
    assert_eq!(clean["ws_id"], clean_id);
    assert_eq!(clean["can_delete_directly"], true, "clean={clean}");
    assert_eq!(clean["requires_force"], false);
    assert_eq!(clean["busy"], false);
    assert_eq!(clean["blocked_reason"], Value::Null);
    assert_eq!(clean["source_untouched"], true);
    assert_eq!(clean["snapshot_count"], 0);
    assert_eq!(clean["will_delete_snapshots"], false);
    assert_eq!(clean["confirmation"].as_str().unwrap().len(), 64);
    assert_eq!(clean["ignored_file_total"], 0);
    assert_eq!(clean["will_delete_deliveries"], false);
    assert_eq!(clean["unsaved_file_total"], 0);
    assert!(clean["unsaved_files"].as_array().unwrap().is_empty());
    assert_eq!(clean["running_session"], Value::Null);
    assert!(clean["origin_path"].as_str().is_some());

    fs::write(clean_work.join("draft note.txt"), b"uncommitted draft\n").unwrap();
    mgr.checkpoint(&clean_id, Some("preflight snap".to_string())).unwrap();
    fs::write(clean_work.join("hello.txt"), b"modified after checkpoint\n").unwrap();

    let stale = bearer_delete(
        srv.addr,
        &format!(
            "/api/workspaces/{clean_id}?force=true&confirm={}",
            clean["confirmation"].as_str().unwrap()
        ),
        &srv.token,
    )
    .await;
    assert_eq!(stale.status, 409);
    assert_eq!(stale.json()["code"], "DELETE_PREFLIGHT_STALE");
    assert!(clean_work.join("draft note.txt").exists());
    let dirty_res = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{clean_id}/delete-preflight"),
        &srv.token,
    )
    .await;
    assert_eq!(dirty_res.status, 200, "body: {}", dirty_res.text());
    let dirty = dirty_res.json();
    assert_eq!(dirty["can_delete_directly"], false, "dirty={dirty}");
    assert_eq!(dirty["requires_force"], true);
    assert_eq!(dirty["busy"], false);
    assert_eq!(dirty["blocked_reason"], "WORKSPACE_HAS_UNSAVED_CHANGES");
    let unsaved: Vec<&str> = dirty["unsaved_files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(unsaved.contains(&"hello.txt"), "unsaved={unsaved:?}");
    assert!(unsaved.contains(&"draft note.txt"), "unsaved={unsaved:?}");
    assert!(dirty["snapshot_count"].as_u64().unwrap() >= 1);
    assert_eq!(dirty["will_delete_snapshots"], true);
    assert_eq!(dirty["source_untouched"], true);
    assert!(dirty["dirty_repos"].as_array().unwrap().iter().any(|v| v == "root repo"));

    let orig_dirty = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/delete-preflight", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(orig_dirty.status, 200);
    assert_eq!(orig_dirty.json()["will_delete_deliveries"], false);
    assert_eq!(orig_dirty.json()["delivery_count"], 0);

    let missing = bearer_get(
        srv.addr,
        "/api/workspaces/ws-does-not-exist/delete-preflight",
        &srv.token,
    )
    .await;
    assert_eq!(missing.status, 404, "body: {}", missing.text());

    let status_res = bearer_get(srv.addr, "/api/status", &srv.token).await;
    assert_eq!(status_res.status, 200, "body: {}", status_res.text());
    let status_json = status_res.json();
    let sa = &status_json["space_accounting"];
    assert!(sa["cas_saved_bytes"].is_u64(), "space_accounting={sa}");
    assert!(sa["cas_savings_pct"].is_f64() || sa["cas_savings_pct"].is_u64(), "space_accounting={sa}");
    assert!(sa["cas_dedup_ratio"].is_f64() || sa["cas_dedup_ratio"].is_u64());
    assert!(sa["cas_compression_ratio"].is_f64() || sa["cas_compression_ratio"].is_u64());
    assert!(sa["note"].as_str().unwrap().contains("NOT zero total disk usage"));

    let still_there = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{clean_id}"),
        &srv.token,
    )
    .await;
    assert_eq!(still_there.status, 200, "preflight must never delete workspace");

    srv.stop().await;
}

#[tokio::test]
async fn test_16_shortcut_links_and_launch_agent_endpoint() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(
        fx.home.clone(),
        Some("0123456789abcdef0123456789abcdef".to_string()),
    )
    .await;

    struct MockLaunchGuard;
    impl Drop for MockLaunchGuard {
        fn drop(&mut self) {
            unsafe { std::env::remove_var("AETHERFS_TEST_LAUNCH_AGENT_MOCK") };
        }
    }
    unsafe { std::env::set_var("AETHERFS_TEST_LAUNCH_AGENT_MOCK", "1") };
    let _mock_guard = MockLaunchGuard;

    // Detail JSON carries shortcut_path (from <home>/links, no global shortcut env needed).
    let detail_res = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(detail_res.status, 200, "body: {}", detail_res.text());
    let detail_json = detail_res.json();
    let shortcut_str = detail_json["detail"]["shortcut_path"]
        .as_str()
        .expect("detail.shortcut_path must be populated for active workspace");
    let shortcut_path = PathBuf::from(shortcut_str);
    assert!(shortcut_path.starts_with(fx.home.root().join("links")));
    assert!(fs::symlink_metadata(&shortcut_path).unwrap().file_type().is_symlink());

    // List summary also exposes shortcut_path.
    let list_res = bearer_get(srv.addr, "/api/workspaces", &srv.token).await;
    assert_eq!(list_res.status, 200);
    let list_json = list_res.json();
    let items = list_json.as_array().expect("workspaces array");
    let summary = items
        .iter()
        .find(|w| w["ws_id"] == fx.ws_id)
        .expect("fixture workspace in list");
    assert_eq!(summary["shortcut_path"].as_str(), Some(shortcut_str));

    // Invalid agent -> 400 INVALID_AGENT.
    let bad_agent = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "rm -rf"}),
    )
    .await;
    assert_eq!(bad_agent.status, 400, "body: {}", bad_agent.text());
    assert_eq!(bad_agent.json()["error"], "INVALID_AGENT");

    // Missing workspace -> 404.
    let missing_ws = bearer_post(
        srv.addr,
        "/api/workspaces/ws-does-not-exist/launch-agent",
        &srv.token,
        &json!({"agent": "codex"}),
    )
    .await;
    assert_eq!(missing_ws.status, 404, "body: {}", missing_ws.text());

    // Mocked launch for codex (default agent when omitted) and claude.
    let default_launch = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({}),
    )
    .await;
    assert_eq!(default_launch.status, 200, "body: {}", default_launch.text());
    let dl = default_launch.json();
    assert_eq!(dl["ok"], true);
    assert_eq!(dl["launched"], true);
    assert_eq!(dl["mocked"], true);
    assert_eq!(dl["agent"], "codex");
    assert_eq!(dl["ws_id"], fx.ws_id);
    assert!(dl["command"].as_str().unwrap().contains(" run --ws "));
    let dl_bin = dl["agent_binary"].as_str().expect("agent_binary in response");
    assert!(dl_bin.ends_with("codex"), "agent_binary: {dl_bin}");
    assert!(
        dl["command"]
            .as_str()
            .unwrap()
            .ends_with(&format!("-- '{dl_bin}' -s danger-full-access")),
        "command: {}",
        dl["command"]
    );
    let command_prefix = if cfg!(feature = "dev-instance") { "afs-dev codex " } else { "afs codex " };
    assert!(dl["short_command"].as_str().unwrap().starts_with(command_prefix));

    let claude_launch = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "claude", "isolated_home": true, "build_cache": true}),
    )
    .await;
    assert_eq!(claude_launch.status, 200, "body: {}", claude_launch.text());
    let cl = claude_launch.json();
    assert_eq!(cl["agent"], "claude");
    assert!(cl["command"].as_str().unwrap().contains("--profile 'claude' --isolated-home --build-cache"));
    let cl_bin = cl["agent_binary"].as_str().expect("agent_binary in response");
    assert!(cl_bin.ends_with("claude"), "agent_binary: {cl_bin}");
    assert!(
        cl["command"].as_str().unwrap().contains("--settings "),
        "command: {}",
        cl["command"]
    );
    assert!(
        cl["command"]
            .as_str()
            .unwrap()
            .ends_with(&format!("-- '{cl_bin}' --settings '{{\"sandbox\":{{\"enabled\":false}}}}'")),
        "command: {}",
        cl["command"]
    );

    // Dehydrated workspace -> 409 WORKSPACE_DEHYDRATED.
    let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
    mgr.dehydrate(&fx.ws_id).unwrap();
    let dehyd_launch = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "codex"}),
    )
    .await;
    assert_eq!(dehyd_launch.status, 409, "body: {}", dehyd_launch.text());
    assert_eq!(dehyd_launch.json()["code"], "WORKSPACE_DEHYDRATED");
    assert!(fs::symlink_metadata(&shortcut_path).is_err(), "shortcut removed on dehydrate");

    // Rehydrate restores shortcut link.
    mgr.rehydrate(&fx.ws_id).unwrap();
    assert!(fs::symlink_metadata(&shortcut_path).is_ok(), "shortcut restored on rehydrate");

    srv.stop().await;
}

#[tokio::test]
async fn test_17_config_shortcuts_dir_endpoints() {
    let (_guard, fx) = setup_fixture().await;
    unsafe { std::env::remove_var("AETHERFS_SHORTCUTS_DIR") };
    let srv = start_server(
        fx.home.clone(),
        Some("0123456789abcdef0123456789abcdef".to_string()),
    )
    .await;

    let dir_a = fx.home.root().parent().unwrap().join("cfg-shortcuts-a");
    let dir_b = fx.home.root().parent().unwrap().join("cfg-shortcuts-b");
    fs::create_dir_all(&dir_a).unwrap();
    fs::write(dir_a.join("user-keep.txt"), b"do not delete").unwrap();

    // Initial GET /api/config: isolated home has no external shortcuts by default.
    let res = bearer_get(srv.addr, "/api/config", &srv.token).await;
    assert_eq!(res.status, 200, "body: {}", res.text());
    let initial = res.json();
    assert_eq!(initial["home"], json!(fx.home.root()));
    assert_eq!(initial["shortcuts_dir"], Value::Null);
    assert_eq!(initial["effective_shortcuts_dir"], Value::Null);
    assert_eq!(initial["env_override"], json!(false));
    assert!(initial["config_path"].is_string());

    // POST /api/config sets dir A -> symlink created in A, detail.shortcut_path points into A.
    let set_a = bearer_post(
        srv.addr,
        "/api/config",
        &srv.token,
        &json!({ "shortcuts_dir": dir_a.to_string_lossy() }),
    )
    .await;
    assert_eq!(set_a.status, 200, "body: {}", set_a.text());
    let set_a_json = set_a.json();
    assert_eq!(set_a_json["shortcuts_dir"], json!(dir_a));
    assert_eq!(set_a_json["effective_shortcuts_dir"], json!(dir_a));
    assert_eq!(set_a_json["synced_links"], json!(1));
    assert!(set_a_json.get("default_shortcuts_dir").is_some());

    let link_a = dir_a.join("ui-test-ws");
    assert!(fs::symlink_metadata(&link_a).unwrap().file_type().is_symlink());
    let detail_a = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(detail_a.status, 200);
    assert_eq!(
        detail_a.json()["detail"]["shortcut_path"],
        json!(link_a.to_string_lossy())
    );

    // Status exposes additive fields.
    let status_res = bearer_get(srv.addr, "/api/status", &srv.token).await;
    assert_eq!(status_res.status, 200);
    let status_json = status_res.json();
    assert_eq!(status_json["shortcuts_dir"], json!(dir_a));
    assert_eq!(status_json["effective_shortcuts_dir"], json!(dir_a));

    // Switch A -> B: symlink in A is removed, user file in A survives, symlink in B created.
    let set_b = bearer_post(
        srv.addr,
        "/api/config",
        &srv.token,
        &json!({ "shortcuts_dir": dir_b.to_string_lossy() }),
    )
    .await;
    assert_eq!(set_b.status, 200, "body: {}", set_b.text());
    let set_b_json = set_b.json();
    assert_eq!(set_b_json["previous_shortcuts_dir"], json!(dir_a));
    assert_eq!(set_b_json["effective_shortcuts_dir"], json!(dir_b));
    assert_eq!(set_b_json["cleaned_old_links"], json!(1));
    assert!(fs::symlink_metadata(&link_a).is_err());
    assert_eq!(fs::read(dir_a.join("user-keep.txt")).unwrap(), b"do not delete");
    let link_b = dir_b.join("ui-test-ws");
    assert!(fs::symlink_metadata(&link_b).is_ok());
    let detail_b = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(
        detail_b.json()["detail"]["shortcut_path"],
        json!(link_b.to_string_lossy())
    );

    // Invalid nested dir returns 400 USAGE_ERROR.
    let bad = bearer_post(
        srv.addr,
        "/api/config",
        &srv.token,
        &json!({ "shortcuts_dir": fx.home.root().join("nested").to_string_lossy() }),
    )
    .await;
    assert_eq!(bad.status, 400, "body: {}", bad.text());
    assert_eq!(bad.json()["code"], "USAGE_ERROR");

    // Reset with null cleans up B's symlinks and restores internal link fallback.
    let reset = bearer_post(
        srv.addr,
        "/api/config",
        &srv.token,
        &json!({ "shortcuts_dir": null }),
    )
    .await;
    assert_eq!(reset.status, 200, "body: {}", reset.text());
    assert_eq!(reset.json()["shortcuts_dir"], Value::Null);
    assert_eq!(reset.json()["effective_shortcuts_dir"], Value::Null);
    assert!(fs::symlink_metadata(&link_b).is_err());
    assert!(fx.home.root().join("links/ui-test-ws").symlink_metadata().is_ok());

    // Whitespace string is treated as unset as well.
    let ws_unset = bearer_post(
        srv.addr,
        "/api/config",
        &srv.token,
        &json!({ "shortcuts_dir": "   " }),
    )
    .await;
    assert_eq!(ws_unset.status, 200);
    assert_eq!(ws_unset.json()["shortcuts_dir"], Value::Null);

    srv.stop().await;
}

#[tokio::test]
async fn test_18_agents_discovery_sessions_and_multi_launch() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(
        fx.home.clone(),
        Some("0123456789abcdef0123456789abcdef".to_string()),
    )
    .await;

    struct MockLaunchGuard;
    impl Drop for MockLaunchGuard {
        fn drop(&mut self) {
            unsafe { std::env::remove_var("AETHERFS_TEST_LAUNCH_AGENT_MOCK") };
            unsafe { std::env::remove_var("CODEX_HOME") };
        }
    }
    unsafe { std::env::set_var("AETHERFS_TEST_LAUNCH_AGENT_MOCK", "1") };
    let _mock_guard = MockLaunchGuard;

    let agents_res = bearer_get(srv.addr, "/api/agents", &srv.token).await;
    assert_eq!(agents_res.status, 200, "body: {}", agents_res.text());
    let agents_json = agents_res.json();
    let agents = agents_json["agents"].as_array().expect("agents array");
    let ids: Vec<&str> = agents.iter().filter_map(|a| a["id"].as_str()).collect();
    assert!(ids.contains(&"codex") && ids.contains(&"claude") && ids.contains(&"antigravity"));
    let codex_info = agents.iter().find(|a| a["id"] == "codex").unwrap();
    assert_eq!(codex_info["supports_cwd_deeplink"], true);
    assert_eq!(codex_info["supports_resume_deeplink"], true);
    assert_eq!(codex_info["scheme"], "codex://");

    let harness = agents.iter().find(|a| a["id"] == "deepseek").unwrap();
    assert_eq!(harness["name"], "DeepSeek Harness");
    assert_eq!(harness["bundle_id"], "com.deepseek.dsh");
    assert_eq!(harness["scheme"], "dsh://");
    assert_eq!(harness["default_mode"], "desktop");
    assert_eq!(harness["supports_cwd_deeplink"], false);
    assert_eq!(harness["supports_resume_deeplink"], false);
    assert_eq!(harness["cli_binaries"], json!([]));

    let endpoint = format!("/api/workspaces/{}/launch-agent", fx.ws_id);
    for body in [
        json!({"agent":"deepseek","mode":"desktop","session_action":"new"}),
        json!({"agent":"dsh"}),
        json!({"agent":"DeepSeek-Harness","mode":"desktop"}),
    ] {
        let res = bearer_post(srv.addr, &endpoint, &srv.token, &body).await;
        assert_eq!(res.status, 200, "body: {}", res.text());
        let launch = res.json();
        assert_eq!(launch["mocked"], true);
        assert_eq!(launch["agent"], "deepseek");
        assert_eq!(launch["mode"], "desktop");
        assert_eq!(launch["ws_id"], fx.ws_id);
        assert_eq!(launch["work_dir"], json!(fx.home.workspaces_dir().join(&fx.ws_id).join("work")));
        assert_eq!(launch["deeplink"], "dsh://open");
        assert_eq!(launch["cwd_deeplink_supported"], false);
        assert!(launch["command"].is_null() && launch["session_id"].is_null());
        assert!(launch["hint"].as_str().unwrap().contains("DeepSeek Harness"));
    }
    for (body, error) in [
        (json!({"agent":"dsh","mode":"sandbox_cli"}), "DESKTOP_ONLY"),
        (json!({"agent":"deepseek","binary_path":"/bin/sh"}), "DESKTOP_ONLY"),
        (json!({"agent":"dsh","isolated_home":true}), "DESKTOP_ONLY"),
        (json!({"agent":"dsh","allow_write":["."]}), "DESKTOP_ONLY"),
        (json!({"agent":"dsh","session_action":"resume","session_id":"a"}), "DESKTOP_RESUME_UNSUPPORTED"),
        (json!({"agent":"dsh","session_id":"stale"}), "DESKTOP_RESUME_UNSUPPORTED"),
    ] {
        let res = bearer_post(srv.addr, &endpoint, &srv.token, &body).await;
        assert_eq!(res.status, 400);
        assert_eq!(res.json()["code"], error);
    }
    // Isolated fake CODEX_HOME with a read-only-compatible SQLite `state_5.sqlite`.
    let fake_codex_home = fx.home.root().parent().unwrap().join("fake-codex-home");
    fs::create_dir_all(&fake_codex_home).unwrap();
    {
        let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
        let work_dir = mgr.workspace_paths(&fx.ws_id).unwrap().work;
        let conn = rusqlite::Connection::open(fake_codex_home.join("state_5.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE threads (\
                id TEXT PRIMARY KEY, title TEXT, name TEXT, preview TEXT, \
                updated_at INTEGER, updated_at_ms INTEGER, source TEXT, \
                git_branch TEXT, cwd TEXT NOT NULL, archived INTEGER NOT NULL DEFAULT 0\
            );",
        )
        .unwrap();
        let cwd_str = work_dir.to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO threads (id, title, name, preview, updated_at, updated_at_ms, source, git_branch, cwd, archived) \
             VALUES ('11111111-2222-3333-4444-555555555555', 'Raw title', 'Pinned Task', 'preview text', 1700000000, 1700000000000, 'cli', 'main', ?1, 0)",
            rusqlite::params![cwd_str],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO threads (id, title, name, preview, updated_at, updated_at_ms, source, git_branch, cwd, archived) \
             VALUES ('subagent-1', 'Subagent', NULL, '', 1700000001, 1700000001000, '{\"subagent\":{\"thread_spawn\":{}}}', 'main', ?1, 0)",
            rusqlite::params![cwd_str],
        )
        .unwrap();
        for (id, name, cwd, archived) in [
            ("22222222-3333-4444-5555-666666666666", Some("Named task"), cwd_str.as_str(), 0),
            ("batch", None, cwd_str.as_str(), 0),
            ("blank", Some("   "), cwd_str.as_str(), 0),
            ("old", Some("Archived"), cwd_str.as_str(), 1),
            ("unrelated", Some("Other workspace"), "other/work", 0),
        ] {
            conn.execute(
                "INSERT INTO threads (id, title, name, source, cwd, archived)
                 VALUES (?1, 'Exec prompt', ?2, 'exec', ?3, ?4)",
                rusqlite::params![id, name, cwd, archived],
            ).unwrap();
        }
    }
    unsafe { std::env::set_var("CODEX_HOME", &fake_codex_home) };

    let sessions_res = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/sessions", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(sessions_res.status, 200, "body: {}", sessions_res.text());
    let sessions_json = sessions_res.json();
    assert_eq!(sessions_json["ws_id"], fx.ws_id);
    let sessions = sessions_json["sessions"].as_array().expect("sessions array");
    let codex_sess = sessions
        .iter()
        .find(|s| s["agent"] == "codex" && s["session_id"] == "11111111-2222-3333-4444-555555555555")
        .expect("seeded codex session discovered");
    assert_eq!(codex_sess["title"], "Pinned Task");
    assert_eq!(codex_sess["resumable_desktop"], true);
    assert_eq!(codex_sess["resumable_cli"], true);
    let named = sessions.iter().find(|s| s["session_id"] == "22222222-3333-4444-5555-666666666666")
        .expect("named exec task can be continued");
    assert_eq!(named["title"], "Named task");
    assert_eq!(named["resumable_cli"], true);
    assert_eq!(named["resumable_desktop"], true);
    for hidden in ["subagent-1", "batch", "blank", "old", "unrelated"] {
        assert!(!sessions.iter().any(|s| s["session_id"] == hidden));
    }

    // 1. codex + desktop + new
    let d_new = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "codex", "mode": "desktop", "session_action": "new"}),
    )
    .await;
    assert_eq!(d_new.status, 200, "body: {}", d_new.text());
    let dnj = d_new.json();
    assert_eq!(dnj["mocked"], true);
    assert_eq!(dnj["mode"], "desktop");
    let dl = dnj["deeplink"].as_str().unwrap();
    assert!(dl.starts_with("codex://threads/new?path="), "deeplink: {dl}");
    assert!(dl.contains("mode=codex"), "deeplink: {dl}");

    // 2. codex + desktop + resume (valid UUID vs invalid UUID)
    let d_res = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "codex", "mode": "desktop", "session_action": "resume", "session_id": "11111111-2222-3333-4444-555555555555"}),
    )
    .await;
    assert_eq!(d_res.status, 200, "body: {}", d_res.text());
    assert_eq!(d_res.json()["deeplink"], "codex://threads/11111111-2222-3333-4444-555555555555");

    let d_bad = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "codex", "mode": "desktop", "session_action": "resume", "session_id": "not-a-uuid"}),
    )
    .await;
    assert_eq!(d_bad.status, 400, "body: {}", d_bad.text());
    assert_eq!(d_bad.json()["error"], "INVALID_SESSION_ID");

    // codex/claude new in sandbox_cli must also carry anti-nesting flags.
    for (agent, expected_flag) in [
        ("codex", "-s danger-full-access"),
        ("claude", "--settings "),
        ("antigravity", "--profile 'antigravity'"),
    ] {
        let res = bearer_post(
            srv.addr,
            &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
            &srv.token,
            &json!({"agent": agent, "mode": "sandbox_cli", "session_action": "new"}),
        )
        .await;
        assert_eq!(res.status, 200, "body: {}", res.text());
        let cmd = res.json()["command"].as_str().unwrap().to_string();
        assert!(cmd.contains(expected_flag), "new {agent} missing `{expected_flag}`: {cmd}");
    }

    // 3. codex + sandbox_cli + resume
    let c_res = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "codex", "mode": "sandbox_cli", "session_action": "resume", "session_id": "11111111-2222-3333-4444-555555555555"}),
    )
    .await;
    assert_eq!(c_res.status, 200, "body: {}", c_res.text());
    let c_cmd = c_res.json()["command"].as_str().unwrap().to_string();
    assert!(c_cmd.contains("-s danger-full-access"), "cmd: {c_cmd}");
    assert!(c_cmd.contains("resume 11111111-2222-3333-4444-555555555555"), "cmd: {c_cmd}");

    // 4. claude + sandbox_cli + resume
    let cl_res = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "claude", "mode": "sandbox_cli", "session_action": "resume", "session_id": "sess-abc_123"}),
    )
    .await;
    assert_eq!(cl_res.status, 200, "body: {}", cl_res.text());
    let cl_cmd = cl_res.json()["command"].as_str().unwrap().to_string();
    assert!(cl_cmd.contains("--settings"), "cmd: {cl_cmd}");
    assert!(cl_cmd.contains("--resume sess-abc_123"), "cmd: {cl_cmd}");

    // 5. antigravity + sandbox_cli + resume
    let ag_res = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "antigravity", "mode": "sandbox_cli", "session_action": "resume", "session_id": "conv-42"}),
    )
    .await;
    assert_eq!(ag_res.status, 200, "body: {}", ag_res.text());
    let ag_cmd = ag_res.json()["command"].as_str().unwrap().to_string();
    assert!(ag_cmd.contains("--profile 'antigravity'"), "cmd: {ag_cmd}");
    assert!(ag_cmd.contains("-r conv-42"), "cmd: {ag_cmd}");

    // 6. Unverified binary_path rejected
    let bad_bin = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "codex", "binary_path": "/bin/sh"}),
    )
    .await;
    assert_eq!(bad_bin.status, 400, "body: {}", bad_bin.text());
    assert_eq!(bad_bin.json()["error"], "INVALID_BINARY_PATH");

    // 7. Invalid session_id with shell metacharacters rejected
    let bad_sid = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/launch-agent", fx.ws_id),
        &srv.token,
        &json!({"agent": "claude", "session_action": "resume", "session_id": "$(touch /tmp/pwn)"}),
    )
    .await;
    assert_eq!(bad_sid.status, 400, "body: {}", bad_sid.text());
    assert_eq!(bad_sid.json()["error"], "INVALID_SESSION_ID");

    srv.stop().await;
}

#[tokio::test]
async fn test_19_workspace_folder_docs_view_endpoints() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(
        fx.home.clone(),
        Some("0123456789abcdef0123456789abcdef".to_string()),
    )
    .await;

    let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
    let paths = mgr.workspace_paths(&fx.ws_id).unwrap();
    let work = &paths.work;
    fs::create_dir_all(work.join("docs/adc-knowledge")).unwrap();
    fs::create_dir_all(work.join("inputs")).unwrap();
    fs::create_dir_all(work.join("scratch")).unwrap();
    fs::write(work.join("docs/adc-knowledge/01-arch.md"), "# Arch\n\nKnowledge doc.\n").unwrap();
    let png_bytes: Vec<u8> = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
    fs::write(work.join("docs/adc-knowledge/diagram.png"), &png_bytes).unwrap();
    fs::write(work.join("inputs/brief.txt"), "brief content\n").unwrap();
    fs::write(work.join("scratch/tmp.md"), "scratch note\n").unwrap();
    fs::write(work.join("AGENTS.md"), "# Agents\n").unwrap();
    fs::write(work.join("STATUS.md"), "# Status\n").unwrap();
    fs::write(paths.root.join("INDEX.md"), "# Index\n").unwrap();

    // Default root is `docs` when `?root` omitted.
    let tree_default = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/files/tree", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(tree_default.status, 200, "body: {}", tree_default.text());
    assert_eq!(tree_default.json()["root"], "docs");

    let tree_res = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/files/tree?root=docs", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(tree_res.status, 200, "body: {}", tree_res.text());
    let tj = tree_res.json();
    assert_eq!(tj["total_count"], 2);
    assert_eq!(tj["counts"]["docs"], 2);
    assert_eq!(tj["counts"]["inputs"], 1);
    assert_eq!(tj["counts"]["artifacts"], 0);
    assert_eq!(tj["counts"]["scratch"], 1);
    // Fixture also seeds `hello.txt` and `secret.txt` in `work/`, both counted in `root`.
    assert_eq!(tj["counts"]["root"], 5);
    let rels: Vec<&str> = tj["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["rel_path"].as_str())
        .collect();
    assert_eq!(rels, vec!["adc-knowledge/01-arch.md", "adc-knowledge/diagram.png"]);

    let content_res = bearer_get(
        srv.addr,
        &format!(
            "/api/workspaces/{}/files/content?root=docs&path=adc-knowledge/01-arch.md",
            fx.ws_id
        ),
        &srv.token,
    )
    .await;
    assert_eq!(content_res.status, 200, "body: {}", content_res.text());
    let cj = content_res.json();
    assert_eq!(cj["kind"], "markdown");
    assert!(cj["text"].as_str().unwrap().contains("Knowledge doc."));

    let raw_res = bearer_get(
        srv.addr,
        &format!(
            "/api/workspaces/{}/files/raw?root=docs&path=adc-knowledge/diagram.png",
            fx.ws_id
        ),
        &srv.token,
    )
    .await;
    assert_eq!(raw_res.status, 200, "body: {}", raw_res.text());
    assert_eq!(raw_res.header("content-type"), Some("image/png"));
    assert_eq!(raw_res.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(raw_res.body, png_bytes);

    let root_tree = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/files/tree?root=root", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(root_tree.status, 200);
    let rt_json = root_tree.json();
    let root_rels: Vec<&str> = rt_json["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["rel_path"].as_str())
        .collect();
    assert!(root_rels.contains(&"AGENTS.md"));
    assert!(root_rels.contains(&"STATUS.md"));
    assert!(root_rels.contains(&"INDEX.md"));

    let escape_res = bearer_get(
        srv.addr,
        &format!(
            "/api/workspaces/{}/files/content?root=docs&path=../repos/secret",
            fx.ws_id
        ),
        &srv.token,
    )
    .await;
    assert!(
        escape_res.status == 403 || escape_res.status == 409,
        "status: {}, body: {}",
        escape_res.status,
        escape_res.text()
    );
    assert_eq!(escape_res.json()["code"], "PATH_ESCAPE");

    srv.stop().await;
}

#[tokio::test]
async fn test_20_promote_artifact_to_docs_and_media_types() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(
        fx.home.clone(),
        Some("0123456789abcdef0123456789abcdef".to_string()),
    )
    .await;

    let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
    let paths = mgr.workspace_paths(&fx.ws_id).unwrap();
    let work = &paths.work;
    fs::create_dir_all(work.join("inputs/assets/sub")).unwrap();
    fs::create_dir_all(work.join("artifacts/kit/sub")).unwrap();

    let png_bytes: Vec<u8> = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 9, 8, 7];
    let mp3_bytes: Vec<u8> = vec![0x49, 0x44, 0x33, 0x03, 0x00, 0x00, 0xff, 0xfb];
    let mp4_bytes: Vec<u8> = vec![0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'm', b'p', b'4', b'2'];
    let pdf_bytes: Vec<u8> = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n1 0 obj\nendobj\n".to_vec();

    fs::write(work.join("inputs/pic.png"), &png_bytes).unwrap();
    fs::write(work.join("inputs/song.mp3"), &mp3_bytes).unwrap();
    fs::write(work.join("inputs/movie.mp4"), &mp4_bytes).unwrap();
    fs::write(work.join("inputs/doc.pdf"), &pdf_bytes).unwrap();
    fs::write(work.join("inputs/assets/sub/bg.mp3"), &mp3_bytes).unwrap();

    let tree_res = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/files/tree?root=inputs", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(tree_res.status, 200, "body: {}", tree_res.text());
    let tree_json = tree_res.json();
    let find_entry = |name: &str| -> Value {
        tree_json["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == name)
            .unwrap_or_else(|| panic!("missing {name} in tree"))
            .clone()
    };
    assert_eq!(find_entry("pic.png")["kind"], "image");
    assert_eq!(find_entry("song.mp3")["kind"], "audio");
    assert_eq!(find_entry("movie.mp4")["kind"], "video");
    assert_eq!(find_entry("doc.pdf")["kind"], "pdf");

    for (name, kind, mime, bytes) in [
        ("pic.png", "image", "image/png", &png_bytes),
        ("song.mp3", "audio", "audio/mpeg", &mp3_bytes),
        ("movie.mp4", "video", "video/mp4", &mp4_bytes),
        ("doc.pdf", "pdf", "application/pdf", &pdf_bytes),
    ] {
        let content_res = bearer_get(
            srv.addr,
            &format!(
                "/api/workspaces/{}/files/content?root=inputs&path={name}",
                fx.ws_id
            ),
            &srv.token,
        )
        .await;
        assert_eq!(content_res.status, 200, "body: {}", content_res.text());
        let cj = content_res.json();
        assert_eq!(cj["kind"], kind);
        assert_eq!(cj["mime"], mime);
        assert_eq!(cj["is_binary"], true);
        assert!(cj["text"].is_null(), "expected null text for {name}");

        let raw_res = bearer_get(
            srv.addr,
            &format!(
                "/api/workspaces/{}/files/raw?root=inputs&path={name}",
                fx.ws_id
            ),
            &srv.token,
        )
        .await;
        assert_eq!(raw_res.status, 200, "body: {}", raw_res.text());
        assert_eq!(raw_res.header("content-type"), Some(mime));
        assert_eq!(raw_res.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(raw_res.body, *bytes, "raw bytes mismatch for {name}");
    }

    // Copy a single file (both `move` alias and `move_source` supported).
    fs::write(work.join("artifacts/cover.png"), &png_bytes).unwrap();
    let copy_res = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/files/promote-to-docs", fx.ws_id),
        &srv.token,
        &json!({"rel_path": "cover.png", "move": false}),
    )
    .await;
    assert_eq!(copy_res.status, 200, "body: {}", copy_res.text());
    let cj = copy_res.json();
    assert_eq!(cj["file_count"], 1);
    assert_eq!(cj["moved"], false);
    assert_eq!(cj["is_dir"], false);
    assert!(work.join("artifacts/cover.png").exists());
    assert_eq!(fs::read(work.join("docs/cover.png")).unwrap(), png_bytes);

    // Move whole folder via `move_source: true`.
    fs::write(work.join("artifacts/kit/a.mp3"), &mp3_bytes).unwrap();
    fs::write(work.join("artifacts/kit/sub/b.mp4"), &mp4_bytes).unwrap();
    fs::write(work.join("artifacts/kit/doc.pdf"), &pdf_bytes).unwrap();
    let move_res = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/files/promote-to-docs", fx.ws_id),
        &srv.token,
        &json!({"rel_path": "kit", "move_source": true}),
    )
    .await;
    assert_eq!(move_res.status, 200, "body: {}", move_res.text());
    let mj = move_res.json();
    assert_eq!(mj["is_dir"], true);
    assert_eq!(mj["moved"], true);
    assert_eq!(mj["file_count"], 3);
    assert!(!work.join("artifacts/kit").exists());
    assert!(work.join("artifacts").exists());
    assert_eq!(fs::read(work.join("docs/kit/a.mp3")).unwrap(), mp3_bytes);
    assert_eq!(fs::read(work.join("docs/kit/sub/b.mp4")).unwrap(), mp4_bytes);

    // Promoted media is immediately readable from docs via /files/content and /files/raw.
    let promoted_raw = bearer_get(
        srv.addr,
        &format!(
            "/api/workspaces/{}/files/raw?root=docs&path=kit/sub/b.mp4",
            fx.ws_id
        ),
        &srv.token,
    )
    .await;
    assert_eq!(promoted_raw.status, 200);
    assert_eq!(promoted_raw.header("content-type"), Some("video/mp4"));
    assert_eq!(promoted_raw.body, mp4_bytes);

    // Path escape rejected (403 for PATH_ESCAPE, or 409 if generic refusal).
    for bad in ["../secret.txt", "../../hello.txt", "/etc/passwd", "kit/../../secret"] {
        let esc = bearer_post(
            srv.addr,
            &format!("/api/workspaces/{}/files/promote-to-docs", fx.ws_id),
            &srv.token,
            &json!({"rel_path": bad, "move": true}),
        )
        .await;
        assert!(
            esc.status == 403 || esc.status == 409,
            "expected 403/409 for `{bad}`, got {} body: {}",
            esc.status,
            esc.text()
        );
    }

    // Missing artifact returns 404.
    let missing = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/files/promote-to-docs", fx.ws_id),
        &srv.token,
        &json!({"rel_path": "does-not-exist.png"}),
    )
    .await;
    assert_eq!(missing.status, 404, "body: {}", missing.text());

    srv.stop().await;
}

#[tokio::test]
async fn test_21_inputs_import_delete_and_pick_files() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(
        fx.home.clone(),
        Some("0123456789abcdef0123456789abcdef".to_string()),
    )
    .await;

    let no_auth = bearer_post(srv.addr, "/api/pick-files", "wrong-token", &json!({})).await;
    assert_eq!(no_auth.status, 401);

    let pick_dir = _tmp_dir(&fx);
    let picked_a = pick_dir.join("a raw.bin");
    let picked_b = pick_dir.join("b.png");
    fs::create_dir_all(pick_dir.join("folder/sub")).unwrap();
    fs::write(&picked_a, [1u8, 2, 3]).unwrap();
    fs::write(&picked_b, b"\x89PNG\r\n\x1a\nbytes").unwrap();
    fs::write(pick_dir.join("folder/sub/inner.txt"), b"inner").unwrap();

    let json_arr = serde_json::to_string(&vec![
        picked_a.to_string_lossy().to_string(),
        picked_b.to_string_lossy().to_string(),
    ])
    .unwrap();
    unsafe { std::env::set_var("AETHERFS_TEST_PICK_FILES_RESULT", &json_arr) };
    let _env_cleanup = EnvVarGuard("AETHERFS_TEST_PICK_FILES_RESULT");

    let picked = bearer_post(srv.addr, "/api/pick-files", &srv.token, &json!({ "prompt": "选择素材" })).await;
    assert_eq!(picked.status, 200, "body: {}", picked.text());
    let pj = picked.json();
    assert_eq!(pj["cancelled"], false);
    assert_eq!(
        pj["paths"],
        json!([picked_a.to_string_lossy().to_string(), picked_b.to_string_lossy().to_string()])
    );

    unsafe { std::env::set_var("AETHERFS_TEST_PICK_FILES_RESULT", "__CANCEL__") };
    let cancelled = bearer_post(srv.addr, "/api/pick-files", &srv.token, &json!({})).await;
    assert_eq!(cancelled.status, 200, "body: {}", cancelled.text());
    assert_eq!(cancelled.json()["cancelled"], true);
    assert_eq!(cancelled.json()["paths"], json!([]));

    // Import files + folder via JSON array from picker (plus folder).
    let import = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/inputs/import", fx.ws_id),
        &srv.token,
        &json!({
            "source_paths": [
                picked_a.to_string_lossy(),
                picked_b.to_string_lossy(),
                pick_dir.join("folder").to_string_lossy()
            ]
        }),
    )
    .await;
    assert_eq!(import.status, 200, "body: {}", import.text());
    let ij = import.json();
    assert_eq!(ij["file_count"], 3);
    assert_eq!(ij["imported"], json!(["a raw.bin", "b.png", "folder"]));

    // Sources untouched after import.
    assert_eq!(fs::read(&picked_a).unwrap(), [1u8, 2, 3]);
    assert_eq!(fs::read(pick_dir.join("folder/sub/inner.txt")).unwrap(), b"inner");

    // Visible in /files/tree?root=inputs.
    let tree_res = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{}/files/tree?root=inputs", fx.ws_id),
        &srv.token,
    )
    .await;
    assert_eq!(tree_res.status, 200, "body: {}", tree_res.text());
    let tree_json = tree_res.json();
    let rels: Vec<&str> = tree_json["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["rel_path"].as_str())
        .collect();
    assert!(rels.contains(&"a raw.bin"), "rels: {rels:?}");
    assert!(rels.contains(&"b.png"), "rels: {rels:?}");
    assert!(rels.contains(&"folder/sub/inner.txt"), "rels: {rels:?}");

    // Delete imported file and folder from inputs only.
    let del_file = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/inputs/delete", fx.ws_id),
        &srv.token,
        &json!({ "rel_path": "b.png" }),
    )
    .await;
    assert_eq!(del_file.status, 200, "body: {}", del_file.text());
    assert_eq!(del_file.json()["removed"], true);
    assert_eq!(del_file.json()["is_dir"], false);
    assert!(picked_b.exists(), "origin file must remain after input delete");

    let del_dir = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/inputs/delete", fx.ws_id),
        &srv.token,
        &json!({ "rel_path": "folder" }),
    )
    .await;
    assert_eq!(del_dir.status, 200, "body: {}", del_dir.text());
    assert_eq!(del_dir.json()["is_dir"], true);
    assert_eq!(
        fs::read(pick_dir.join("folder/sub/inner.txt")).unwrap(),
        b"inner"
    );

    let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
    let ws_paths = mgr.workspace_paths(&fx.ws_id).unwrap();
    assert!(!ws_paths.work.join("inputs/b.png").exists());
    assert!(!ws_paths.work.join("inputs/folder").exists());

    // Escape and non-absolute source validation.
    for bad in ["../origin", "..", "/etc/passwd", "."] {
        let esc = bearer_post(
            srv.addr,
            &format!("/api/workspaces/{}/inputs/delete", fx.ws_id),
            &srv.token,
            &json!({ "rel_path": bad }),
        )
        .await;
        assert_eq!(esc.status, 403, "expected 403 for `{bad}`, body: {}", esc.text());
        assert_eq!(esc.json()["code"], "PATH_ESCAPE");
    }

    let missing = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{}/inputs/import", fx.ws_id),
        &srv.token,
        &json!({ "source_paths": ["/definitely/missing/input.bin"] }),
    )
    .await;
    assert_eq!(missing.status, 404, "body: {}", missing.text());

    srv.stop().await;
}

fn _tmp_dir(fx: &Fixture) -> PathBuf {
    fx.home.root().parent().unwrap().join("picked-inputs-src")
}

fn extract_cookie_pair(set_cookie: &str) -> String {
    set_cookie
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

#[tokio::test]
async fn test_22_password_auth_cookie_persistence_and_rotation() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;
    let auth_path = fx.home.root().join("ui_auth.json");

    // 1. Initially unconfigured, unauthenticated; protected endpoints still require credentials.
    let status = raw_http(srv.addr, "GET", "/api/auth/status", &[], None).await;
    assert_eq!(status.status, 200, "body: {}", status.text());
    let body = status.json();
    assert_eq!(body["configured"], false);
    assert_eq!(body["authenticated"], false);
    assert!(body["auth_method"].is_null());
    assert!(body["username"].is_null());

    let unauth = raw_http(srv.addr, "GET", "/api/status", &[], None).await;
    assert_eq!(unauth.status, 401);
    assert_eq!(unauth.json()["error"], "unauthorized");

    let bad_host = raw_http(
        srv.addr,
        "GET",
        "/api/auth/status",
        &[("Host", "evil.example.com")],
        None,
    )
    .await;
    assert_eq!(bad_host.status, 403);
    assert_eq!(bad_host.json()["error"], "forbidden_host");

    let bad_setup_host = raw_http(
        srv.addr,
        "POST",
        "/api/auth/setup",
        &[("Host", "evil.example.com"), ("Content-Type", "application/json")],
        Some(br#"{"username":"wzy","password":"secret-pass"}"#),
    )
    .await;
    assert_eq!(bad_setup_host.status, 403);
    assert_eq!(bad_setup_host.json()["error"], "forbidden_host");

    let early_login = raw_http(
        srv.addr,
        "POST",
        "/api/auth/login",
        &[("Content-Type", "application/json")],
        Some(br#"{"username":"wzy","password":"secret-pass"}"#),
    )
    .await;
    assert_eq!(early_login.status, 400, "body: {}", early_login.text());
    assert_eq!(early_login.json()["error"], "AUTH_NOT_CONFIGURED");

    // Invalid setup validation: short password or blank username -> 400 INVALID_CREDENTIALS.
    let short_pw = raw_http(
        srv.addr,
        "POST",
        "/api/auth/setup",
        &[("Content-Type", "application/json")],
        Some(br#"{"username":"wzy","password":"abc"}"#),
    )
    .await;
    assert_eq!(short_pw.status, 400);
    assert_eq!(short_pw.json()["error"], "INVALID_CREDENTIALS");

    // 2. Setup creates credentials and returns a persistent HttpOnly SameSite=Strict cookie.
    let setup_body = json!({ "username": "wzy", "password": "secret-pass" });
    let setup_bytes = serde_json::to_vec(&setup_body).unwrap();
    let setup = raw_http(
        srv.addr,
        "POST",
        "/api/auth/setup",
        &[("Content-Type", "application/json")],
        Some(&setup_bytes),
    )
    .await;
    assert_eq!(setup.status, 200, "body: {}", setup.text());
    assert_eq!(setup.json()["ok"], true);
    assert_eq!(setup.json()["configured"], true);
    assert_eq!(setup.json()["authenticated"], true);
    assert_eq!(setup.json()["username"], "wzy");
    let set_cookie = setup.header("set-cookie").expect("Set-Cookie header").to_string();
    assert!(set_cookie.contains("HttpOnly"), "cookie: {set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "cookie: {set_cookie}");
    assert!(set_cookie.contains("Path=/"), "cookie: {set_cookie}");
    assert!(set_cookie.contains("Max-Age=2592000"), "cookie: {set_cookie}");
    let cookie_pair = extract_cookie_pair(&set_cookie);
    let expected_cookie = if cfg!(feature = "dev-instance") { "aetherfs_dev_session=" } else { "aetherfs_session=" };
    assert!(cookie_pair.starts_with(expected_cookie));
    assert_eq!(cookie_pair.len(), expected_cookie.len() + 64);

    let second_setup = raw_http(
        srv.addr,
        "POST",
        "/api/auth/setup",
        &[("Content-Type", "application/json")],
        Some(&setup_bytes),
    )
    .await;
    assert_eq!(second_setup.status, 409, "body: {}", second_setup.text());
    assert_eq!(second_setup.json()["error"], "AUTH_ALREADY_CONFIGURED");

    // 3. Cookie-only access works on protected routes and /api/auth/status.
    let cookie_status = raw_http(
        srv.addr,
        "GET",
        "/api/status",
        &[("Cookie", &cookie_pair)],
        None,
    )
    .await;
    assert_eq!(cookie_status.status, 200, "body: {}", cookie_status.text());

    let auth_state = raw_http(
        srv.addr,
        "GET",
        "/api/auth/status",
        &[("Cookie", &cookie_pair)],
        None,
    )
    .await;
    assert_eq!(auth_state.status, 200);
    assert_eq!(auth_state.json()["configured"], true);
    assert_eq!(auth_state.json()["authenticated"], true);
    assert_eq!(auth_state.json()["auth_method"], "cookie");
    assert_eq!(auth_state.json()["username"], "wzy");

    // Bearer token and query token auth still work and report auth_method=token.
    let token_state = bearer_get(srv.addr, "/api/auth/status", &srv.token).await;
    assert_eq!(token_state.status, 200);
    assert_eq!(token_state.json()["authenticated"], true);
    assert_eq!(token_state.json()["auth_method"], "token");
    let query_token_status = raw_http(
        srv.addr,
        "GET",
        &format!("/api/status?token={}", srv.token),
        &[],
        None,
    )
    .await;
    assert_eq!(query_token_status.status, 200);

    // 8. ui_auth.json is 0600, contains no plaintext password and no raw session token.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&auth_path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "expected 0600, got {mode:o}");
    }
    let raw_json = fs::read_to_string(&auth_path).unwrap();
    assert!(!raw_json.contains("secret-pass"), "plaintext password leaked on disk");
    let raw_token = cookie_pair.split('=').nth(1).unwrap_or("");
    assert!(!raw_json.contains(raw_token), "raw session token leaked on disk");
    let stored: Value = serde_json::from_str(&raw_json).unwrap();
    assert!(stored["sessions"].is_array());
    assert_eq!(stored["sessions"].as_array().unwrap().len(), 1);

    // 4. Simulate server restart: second BoundUiServer with a different token accepts the same cookie.
    let srv2 = start_server(
        fx.home.clone(),
        Some("fedcba9876543210fedcba9876543210".to_string()),
    )
    .await;
    assert_ne!(srv2.token, srv.token);
    let after_restart = raw_http(
        srv2.addr,
        "GET",
        "/api/status",
        &[("Cookie", &cookie_pair)],
        None,
    )
    .await;
    assert_eq!(after_restart.status, 200, "body: {}", after_restart.text());

    // 5. Wrong password fails with 401; right password issues a fresh valid session.
    let wrong_login = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/login",
        &[("Content-Type", "application/json")],
        Some(br#"{"username":"wzy","password":"wrong-password"}"#),
    )
    .await;
    assert_eq!(wrong_login.status, 401, "body: {}", wrong_login.text());
    assert_eq!(wrong_login.json()["error"], "INVALID_CREDENTIALS");

    let wrong_user = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/login",
        &[("Content-Type", "application/json")],
        Some(br#"{"username":"other","password":"secret-pass"}"#),
    )
    .await;
    assert_eq!(wrong_user.status, 401);

    let right_login = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/login",
        &[("Content-Type", "application/json")],
        Some(br#"{"username":"wzy","password":"secret-pass"}"#),
    )
    .await;
    assert_eq!(right_login.status, 200, "body: {}", right_login.text());
    assert_eq!(right_login.json()["ok"], true);
    assert_eq!(right_login.json()["username"], "wzy");
    let login_cookie = extract_cookie_pair(right_login.header("set-cookie").unwrap());
    assert_ne!(login_cookie, cookie_pair);

    let pw_change_unauth = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/password",
        &[("Content-Type", "application/json")],
        Some(br#"{"new_password":"brand-new-pass-123"}"#),
    )
    .await;
    assert_eq!(pw_change_unauth.status, 401);
    assert_eq!(pw_change_unauth.json()["error"], "unauthorized");

    let bad_pw_change = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/password",
        &[("Cookie", &cookie_pair), ("Content-Type", "application/json")],
        Some(br#"{"current_password":"nope","new_password":"brand-new-pass-123"}"#),
    )
    .await;
    assert_eq!(bad_pw_change.status, 401);
    assert_eq!(bad_pw_change.json()["error"], "INVALID_CREDENTIALS");

    let short_new_pw = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/password",
        &[("Cookie", &cookie_pair), ("Content-Type", "application/json")],
        Some(br#"{"current_password":"secret-pass","new_password":"abc"}"#),
    )
    .await;
    assert_eq!(short_new_pw.status, 400);
    assert_eq!(short_new_pw.json()["error"], "INVALID_CREDENTIALS");

    // Still valid before a real rotation.
    let still_valid = raw_http(
        srv2.addr,
        "GET",
        "/api/status",
        &[("Cookie", &cookie_pair)],
        None,
    )
    .await;
    assert_eq!(still_valid.status, 200);

    // 6. Rotate password via cookie auth: revokes old cookies and issues a fresh session.
    let rotate = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/password",
        &[("Cookie", &cookie_pair), ("Content-Type", "application/json")],
        Some(br#"{"current_password":"secret-pass","new_username":"wzy-renamed","new_password":"brand-new-pass-123"}"#),
    )
    .await;
    assert_eq!(rotate.status, 200, "body: {}", rotate.text());
    assert_eq!(rotate.json()["ok"], true);
    assert_eq!(rotate.json()["username"], "wzy-renamed");
    let rotated_cookie = extract_cookie_pair(rotate.header("set-cookie").unwrap());
    assert_ne!(rotated_cookie, cookie_pair);
    assert_ne!(rotated_cookie, login_cookie);

    let old_after_rotate = raw_http(
        srv2.addr,
        "GET",
        "/api/status",
        &[("Cookie", &cookie_pair)],
        None,
    )
    .await;
    assert_eq!(old_after_rotate.status, 401, "old cookie must be revoked");

    let login_cookie_after = raw_http(
        srv2.addr,
        "GET",
        "/api/status",
        &[("Cookie", &login_cookie)],
        None,
    )
    .await;
    assert_eq!(login_cookie_after.status, 401, "other sessions must be revoked too");

    let new_after_rotate = raw_http(
        srv2.addr,
        "GET",
        "/api/status",
        &[("Cookie", &rotated_cookie)],
        None,
    )
    .await;
    assert_eq!(new_after_rotate.status, 200);

    // Old password no longer logs in; new password does.
    let old_pw_login = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/login",
        &[("Content-Type", "application/json")],
        Some(br#"{"username":"wzy-renamed","password":"secret-pass"}"#),
    )
    .await;
    assert_eq!(old_pw_login.status, 401);
    let new_pw_login = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/login",
        &[("Content-Type", "application/json")],
        Some(br#"{"username":"wzy-renamed","password":"brand-new-pass-123"}"#),
    )
    .await;
    assert_eq!(new_pw_login.status, 200);
    let cookie_to_logout = extract_cookie_pair(new_pw_login.header("set-cookie").unwrap());

    // 7. Logout revokes the session on the server and clears the cookie.
    let logout = raw_http(
        srv2.addr,
        "POST",
        "/api/auth/logout",
        &[("Cookie", &cookie_to_logout)],
        None,
    )
    .await;
    assert_eq!(logout.status, 200);
    assert_eq!(logout.json()["ok"], true);
    let cleared = logout.header("set-cookie").unwrap();
    assert!(cleared.contains("Max-Age=0"), "expected Max-Age=0, got {cleared}");
    let after_logout = raw_http(
        srv2.addr,
        "GET",
        "/api/status",
        &[("Cookie", &cookie_to_logout)],
        None,
    )
    .await;
    assert_eq!(after_logout.status, 401);
    assert_eq!(after_logout.json()["error"], "unauthorized");

    // Shared CLI helpers take effect on the running server without a restart.
    let summary = aetherfs_view::auth::read_ui_auth_summary(&fx.home).unwrap();
    assert!(summary.configured);
    assert_eq!(summary.username.as_deref(), Some("wzy-renamed"));
    assert!(aetherfs_view::auth::reset_ui_credentials(&fx.home).unwrap());
    assert!(!auth_path.exists());
    let after_reset_status = raw_http(srv2.addr, "GET", "/api/auth/status", &[], None).await;
    assert_eq!(after_reset_status.json()["configured"], false);

    // The previously un-logged-out rotated cookie is now rejected because credentials were reset.
    let reset_invalidates_all = raw_http(
        srv2.addr,
        "GET",
        "/api/status",
        &[("Cookie", &rotated_cookie)],
        None,
    )
    .await;
    assert_eq!(reset_invalidates_all.status, 401);

    // Logout on an already-cleared session is still idempotent 200 + clearing cookie.
    let logout_again = raw_http(srv2.addr, "POST", "/api/auth/logout", &[], None).await;
    assert_eq!(logout_again.status, 200);
    assert_eq!(logout_again.json()["ok"], true);

    srv.stop().await;
    srv2.stop().await;
}

#[tokio::test]
async fn activity_refresh_and_parallel_snapshot_selection() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;
    let path = "/api/activity";
    assert_eq!(raw_http(srv.addr, "GET", path, &[], None).await.status, 401);
    let activity = bearer_get(srv.addr, path, &srv.token).await;
    assert_eq!(activity.status, 200);
    let value = activity.json();
    assert!(value.get("storage_stats").is_none());
    assert!(value["workspaces"][0]["revision"].is_string());
    let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
    let ws = mgr.spawn(Default::default()).unwrap();
    let id = ws.workspace.ws_id;
    fs::write(ws.paths.work.join("docs/change.md"), "before").unwrap();
    let snap = mgr.checkpoint(&id, None).unwrap().snapshot.snap_id;
    fs::write(ws.paths.work.join("docs/change.md"), "after").unwrap();
    let created = bearer_post(
        srv.addr,
        "/api/workspaces/spawn",
        &srv.token,
        &json!({"name":"Parallel","source_path":snap}),
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.text());
    let fork = created.json();
    let dest = Path::new(fork["spawn"]["paths"]["work"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(dest.join("docs/change.md")).unwrap(),
        "before"
    );
    let info = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{id}/delete-preflight"),
        &srv.token,
    )
    .await
    .json();
    assert_eq!(info["requires_force"], true);
    assert_eq!(info["unsaved_files"][0], "docs/change.md");
    srv.stop().await;
}

#[tokio::test]
async fn move_workspace_preview_and_reject_stale_requests() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;
    let create = bearer_post(srv.addr, "/api/projects", &srv.token,
        &json!({"name": "New home", "create_default_workspace": false})).await;
    let project = create.json()["project"]["project_id"].clone();
    let path = format!("/api/workspaces/{}/move", fx.ws_id);
    let mut body = json!({"to_project_id":project, "from_project_id":null, "dry_run":true});
    let preview = bearer_post(srv.addr, &path, &srv.token, &body).await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    assert_eq!(preview.json()["target_default_ws_id"], fx.ws_id);
    let mgr = WorkspaceManager::open(fx.home.clone()).unwrap();
    assert_eq!(mgr.get_workspace(&fx.ws_id).unwrap().project_id, None);
    body["dry_run"] = json!(false);
    let moved = bearer_post(srv.addr, &path, &srv.token, &body).await;
    assert_eq!(moved.status, 200, "{}", moved.text());
    assert_eq!(moved.json()["changed"], true);
    let stale = bearer_post(srv.addr, &path, &srv.token, &body).await;
    assert_eq!(stale.status, 409);
    assert_eq!(stale.json()["code"], "WORKSPACE_PROJECT_CHANGED");
    assert_eq!(mgr.get_workspace(&fx.ws_id).unwrap().project_id.as_deref(),project.as_str());
}

#[tokio::test]
async fn duplicate_and_revoked_delivery_endpoints_preserve_history() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;
    let endpoint = format!("/api/workspaces/{}/deliveries",fx.ws_id);
    let first = bearer_post(srv.addr,&endpoint,&srv.token,&json!({"title":"One"})).await;
    assert_eq!(first.status,200,"{}",first.text());
    let id=first.json()["delivery"]["delivery_id"].as_str().unwrap().to_owned();
    let second=bearer_post(srv.addr,&endpoint,&srv.token,&json!({"title":"Metadata only"})).await;
    assert_eq!(second.status,409,"{}",second.text());
    assert_eq!(second.json()["code"],"DELIVERY_UNCHANGED");
    let revoke=format!("/api/deliveries/{id}/revoke");
    let wrong=bearer_post(srv.addr,&revoke,&srv.token,&json!({"ws_id":"ws-other"})).await;
    assert_eq!(wrong.status,400);
    let answer=bearer_post(srv.addr,&revoke,&srv.token,&json!({"ws_id":fx.ws_id})).await;
    assert_eq!(answer.status,200,"{}",answer.text());
    assert_eq!(answer.json()["revoked"],true);
    let blocked=bearer_post(srv.addr,&format!("/api/deliveries/{id}/apply/preview"),&srv.token,&json!({})).await;
    assert_eq!(blocked.status,409);
    assert_eq!(blocked.json()["code"],"DELIVERY_REVOKED");
    let mgr=WorkspaceManager::open(fx.home.clone()).unwrap();
    assert_eq!(mgr.delivery_list(Some(&fx.ws_id)).unwrap().len(),1);
    assert!(mgr.delivery_show(&id).unwrap().delivery.is_revoked());
}

#[tokio::test]
async fn asset_display_name_edit_is_scoped_and_rejects_stale_requests() {
    let (_guard, fx) = setup_fixture().await;
    let srv = start_server(fx.home.clone(), None).await;
    let p = bearer_post(
        srv.addr,
        "/api/projects",
        &srv.token,
        &json!({"name":"Asset title test", "create_default_workspace":true}),
    )
    .await
    .json();
    let project = p["project"]["project_id"].as_str().unwrap();
    let ws = p["project"]["default_ws_id"].as_str().unwrap();
    let path = format!("/api/projects/{project}/assets");
    let source = fx.home.root().parent().unwrap().join("input.txt");
    fs::write(&source, b"test file").unwrap();
    let data = bearer_post(srv.addr, &path, &srv.token, &json!({"source_path":source})).await;
    assert_eq!(data.status, 200, "{}", data.text());
    let id = data.json()["asset_id"].as_str().unwrap().to_owned();
    let endpoint = format!("{path}/{id}/display-name");
    let create = bearer_post(
        srv.addr,
        &format!("/api/workspaces/{ws}/assets/{id}/mount"),
        &srv.token,
        &json!({}),
    )
    .await;
    assert_eq!(create.status, 200);
    let title = "日本語 / 画集 <5> & Friends";
    let body = json!({"display_name":title, "expected_display_name":"input.txt"});
    let reply = bearer_post(srv.addr, &endpoint, &srv.token, &body).await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(reply.json()["asset"]["display_name"], title);
    assert_eq!(reply.json()["mount_path"], "inputs/input.txt");
    assert_eq!(
        reply.json()["asset"]["digest"],
        data.json()["asset"]["digest"]
    );
    for invalid in [
        json!({}),
        json!({"display_name":"  "}),
        json!({"display_name":"A","reset":true}),
    ] {
        assert_eq!(
            bearer_post(srv.addr, &endpoint, &srv.token, &invalid)
                .await
                .status,
            400
        );
    }
    let stale = bearer_post(
        srv.addr,
        &endpoint,
        &srv.token,
        &json!({"reset":true,"expected_display_name":"input.txt"}),
    )
    .await;
    assert_eq!(stale.status, 409);
    assert_eq!(stale.json()["code"], "ASSET_DISPLAY_NAME_CHANGED");
    let reads = bearer_get(
        srv.addr,
        &format!("/api/workspaces/{ws}/assets"),
        &srv.token,
    )
    .await
    .json();
    assert_eq!(reads["assets"][0]["display_name"], title);
    assert_eq!(reads["assets"][0]["name"], "input.txt");
    let restored = bearer_post(srv.addr, &endpoint, &srv.token, &json!({"reset":true})).await;
    assert_eq!(restored.json()["asset"]["display_name"], "input.txt");
}

#[tokio::test]
async fn repo_status_separates_frozen_uncommitted_and_cumulative_changes() {
    use aetherfs_workspace::{DeliveryApplyDryRunRequest, DeliveryCreateRequest};
    let (_guard, fx) = setup_fixture().await;
    let m = WorkspaceManager::open(fx.home.clone()).unwrap();
    let id = &fx.ws_id;
    let root = m.workspace_paths(id).unwrap().work;
    let srv = start_server(fx.home.clone(), None).await;
    let url = format!("/api/workspaces/{id}");
    let status = || async {
        let detail = bearer_get(srv.addr, &url, &srv.token).await.json();
        detail["repo_changes"][0].clone()
    };
    let before = status().await;
    assert!(before["since_delivery_files"].is_null());
    assert_eq!(before["uncommitted_files"], 2);
    let d = m
        .delivery_create(DeliveryCreateRequest {
            ws_id: id.clone(),
            title: "Freeze dirty".into(),
            summary: None,
            commit_message: None,
            evidence: vec![],
            branch: None,
        })
        .unwrap();
    let did = &d.delivery.delivery_id;
    let preview = m
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: did.clone(),
            branch: Some("review/dirty".into()),
            target_dir: None,
        })
        .unwrap();
    let row = status().await;
    assert!(row["main_status"].is_null());
    assert_eq!(row["since_delivery_files"], 0);
    assert_eq!(row["delivery_id"], *did);
    assert_eq!(row["changed_files"], 2);
    assert_eq!(row["uncommitted_files"], 2);
    // Plans can be confirmed in a different order from their creation.
    let second = m
        .apply_delivery_dry_run(DeliveryApplyDryRunRequest {
            delivery_id: did.clone(),
            branch: Some("review/second".into()),
            target_dir: None,
        })
        .unwrap();
    m.apply_delivery_confirm(did, second.plan_id.as_deref().unwrap())
        .unwrap();
    m.apply_delivery_confirm(did, preview.plan_id.as_deref().unwrap())
        .unwrap();
    git_out(&fx.origin_path, &["branch", "-D", "review/second"]);
    let state = status().await;
    assert_eq!(state["target_branch"], "review/dirty");
    assert_eq!(state["branch_status"], "unchanged");
    assert_eq!(state["main_status"], "not_merged");
    git_out(&fx.origin_path, &["merge", "--ff-only", "review/dirty"]);
    git_out(&fx.origin_path, &["branch", "-d", "review/dirty"]);
    assert_eq!(status().await["main_status"], "merged");
    // The current Git index remains dirty, even though both changes were delivered.
    fs::write(root.join("hello.txt"), "later\n").unwrap();
    let row = status().await;
    assert_eq!(row["since_delivery_files"], 1);
    assert_eq!(row["main_status"], "merged");
    for (scope, count, old_line) in [
        ("cumulative", 2, "-line2"),
        ("uncommitted", 2, "-line2"),
        ("since_delivery", 1, "-line2 modified in workspace"),
    ] {
        let tree = bearer_get(
            srv.addr,
            &format!("{url}/code-view/tree?changed_only=1&compare={scope}"),
            &srv.token,
        )
        .await
        .json();
        assert_eq!(tree["changed_files"], count);
        let file = bearer_get(
            srv.addr,
            &format!("{url}/code-view/file?path=hello.txt&compare={scope}"),
            &srv.token,
        )
        .await
        .json();
        assert!(
            file["diff_hunks"][0]["lines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l == old_line)
        );
    }
    let bad = bearer_get(
        srv.addr,
        &format!("{url}/code-view/tree?compare=bogus"),
        &srv.token,
    )
    .await;
    assert_eq!(bad.status, 400);
    // Missing frozen data cannot masquerade as a clean or merged worktree.
    fs::remove_file(&d.repos[0].candidate_bundle_path).unwrap();
    let missing = status().await;
    assert_eq!(missing["comparison_unavailable"], true);
    assert!(missing["since_delivery_files"].is_null());
    srv.stop().await;
}
