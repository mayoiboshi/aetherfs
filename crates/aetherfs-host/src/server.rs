use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use aetherfs_apfs::atomic_write_file;
use aetherfs_cas::AetherHome;
use aetherfs_workspace::{DeliveryCreateRequest, PublishRequest, WorkspaceError, WorkspaceManager};
use chrono::Utc;
use rand::{RngCore, rng};
use serde_json::{Value, json};

use crate::context::{SessionMarker, build_workspace_context};
use crate::protocol::{
    ENV_HOST_SOCK, ENV_HOST_TOKEN, ENV_MANAGED, HostRequest, HostResponse, MAX_REQUEST_BYTES,
};
use crate::{HostError, client::connect_path};

const SESSION_FILE_NAME: &str = "session.json";
const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(5);

pub struct ManagedHostSession {
    _writer: aetherfs_apfs::OperationLock,
    _lease: (aetherfs_apfs::OperationLock, aetherfs_apfs::OperationLock),
    ws_id: String,
    ws_root: PathBuf,
    sock_path: PathBuf,
    client_sock_path: PathBuf,
    tmp_link_dir: Option<PathBuf>,
    session_id: String,
    session_token: String,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl std::fmt::Debug for ManagedHostSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedHostSession")
            .field("ws_id", &self.ws_id)
            .field("sock_path", &self.sock_path)
            .field("client_sock_path", &self.client_sock_path)
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

impl ManagedHostSession {
    pub fn start(home: AetherHome, ws_id: String, profile: String) -> Result<Self, HostError> {
        let mgr = WorkspaceManager::open(home.clone())?;
        let lease = mgr.workspace_guard(&ws_id, false)?;
        mgr.ensure_work_dir_present(&ws_id)?;
        let writer = mgr.writer_guard(&ws_id)?;
        let ws_paths = mgr.workspace_paths(&ws_id)?;
        if !ws_paths.root.is_dir() {
            return Err(HostError::Workspace(WorkspaceError::NotFound(format!(
                "workspace {ws_id} directory does not exist"
            ))));
        }

        let mut hex8 = [0u8; 4];
        rng().fill_bytes(&mut hex8);
        let hex8_str = hex::encode(hex8);
        let mut token_bytes = [0u8; 32];
        rng().fill_bytes(&mut token_bytes);
        let session_token = hex::encode(token_bytes);

        let mut sid_bytes = [0u8; 8];
        rng().fill_bytes(&mut sid_bytes);
        let session_id = format!("sess-{}", hex::encode(sid_bytes));

        fs::create_dir_all(&ws_paths.tmp)?;
        fs::create_dir_all(&ws_paths.meta)?;

        let sock_path = ws_paths.tmp.join(format!("aetherfs-host-{hex8_str}.sock"));
        let _ = fs::remove_file(&sock_path);

        let (listener, client_sock_path, tmp_link_dir) =
            bind_listener(&sock_path, &ws_paths.tmp, &hex8_str)?;
        if let Err(err) = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)) {
            cleanup_socket_files(&sock_path, &client_sock_path, tmp_link_dir.as_deref());
            return Err(HostError::Io(err));
        }
        if let Err(err) = listener.set_nonblocking(true) {
            cleanup_socket_files(&sock_path, &client_sock_path, tmp_link_dir.as_deref());
            return Err(HostError::Io(err));
        }

        let marker = SessionMarker {
            session_id: session_id.clone(),
            ws_id: ws_id.clone(),
            pid: std::process::id(),
            profile,
            started_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
        };
        let marker_path = ws_paths.meta.join(SESSION_FILE_NAME);
        let marker_bytes = match serde_json::to_vec_pretty(&marker) {
            Ok(mut b) => {
                b.push(b'\n');
                b
            }
            Err(err) => {
                cleanup_socket_files(&sock_path, &client_sock_path, tmp_link_dir.as_deref());
                return Err(HostError::Json(err));
            }
        };
        if let Err(err) = atomic_write_file(&marker_path, &marker_bytes) {
            cleanup_socket_files(&sock_path, &client_sock_path, tmp_link_dir.as_deref());
            return Err(HostError::Apfs(err));
        }

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_thread = Arc::clone(&shutdown);
        let session_token_thread = session_token.clone();
        let ws_id_thread = ws_id.clone();
        let home_thread = home.clone();

        let handle = match thread::Builder::new()
            .name(format!("aetherfs-host-{hex8_str}"))
            .spawn(move || {
                run_accept_loop(
                    listener,
                    home_thread,
                    ws_id_thread,
                    session_token_thread,
                    session_id,
                    shutdown_thread,
                );
            }) {
            Ok(h) => h,
            Err(err) => {
                let _ = fs::remove_file(&marker_path);
                cleanup_socket_files(&sock_path, &client_sock_path, tmp_link_dir.as_deref());
                return Err(HostError::Io(err));
            }
        };

        Ok(Self {
            _writer: writer,
            _lease: lease,
            ws_id,
            ws_root: ws_paths.root,
            sock_path,
            client_sock_path,
            tmp_link_dir,
            session_id: marker.session_id,
            session_token,
            shutdown,
            handle: Some(handle),
        })
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn ws_id(&self) -> &str {
        &self.ws_id
    }

    pub fn sock_path(&self) -> &Path {
        &self.sock_path
    }

    pub fn client_sock_path(&self) -> &Path {
        &self.client_sock_path
    }

    pub fn token(&self) -> &str {
        &self.session_token
    }

    pub fn env_vars(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            (
                ENV_HOST_SOCK.to_string(),
                self.client_sock_path.to_string_lossy().into_owned(),
            ),
            (ENV_HOST_TOKEN.to_string(), self.session_token.clone()),
            (ENV_MANAGED.to_string(), "1".to_string()),
        ])
    }

    pub fn close(mut self) {
        self.shutdown_and_cleanup();
    }

    fn shutdown_and_cleanup(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Ok(stream) = connect_path(&self.client_sock_path) {
            drop(stream);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        cleanup_socket_files(
            &self.sock_path,
            &self.client_sock_path,
            self.tmp_link_dir.as_deref(),
        );

        let marker_path = self.ws_root.join(".aetherfs").join(SESSION_FILE_NAME);
        let owned_by_us = fs::read_to_string(&marker_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<SessionMarker>(&raw).ok())
            .map(|m| m.session_id == self.session_id)
            .unwrap_or(false);
        if owned_by_us {
            let _ = fs::remove_file(&marker_path);
        }
    }
}

impl Drop for ManagedHostSession {
    fn drop(&mut self) {
        self.shutdown_and_cleanup();
    }
}

fn cleanup_socket_files(sock_path: &Path, client_sock_path: &Path, tmp_link_dir: Option<&Path>) {
    let _ = fs::remove_file(sock_path);
    if client_sock_path != sock_path {
        let _ = fs::remove_file(client_sock_path);
    }
    if let Some(dir) = tmp_link_dir {
        let _ = fs::remove_dir_all(dir);
    }
}

/// Binds `<ws>/tmp/aetherfs-host-<8hex>.sock`.
///
/// macOS `sockaddr_un.sun_path` is limited to 104 bytes including NUL. When a
/// deep `AETHERFS_HOME` makes the direct path exceed that limit, bind through a
/// short symlinked directory under `/tmp` so the socket inode itself still lives
/// at `<ws>/tmp/aetherfs-host-<8hex>.sock` while clients connect via the short path.
fn bind_listener(
    sock_path: &Path,
    ws_tmp: &Path,
    hex8: &str,
) -> Result<(UnixListener, PathBuf, Option<PathBuf>), HostError> {
    if sock_path.as_os_str().len() <= 100 {
        let listener = UnixListener::bind(sock_path)?;
        return Ok((listener, sock_path.to_path_buf(), None));
    }

    let link_dir = PathBuf::from(format!("/tmp/afs-h-{hex8}"));
    let _ = fs::remove_file(&link_dir);
    symlink(ws_tmp, &link_dir)?;
    let short_path = link_dir.join(format!("aetherfs-host-{hex8}.sock"));
    match UnixListener::bind(&short_path) {
        Ok(listener) => Ok((listener, short_path, Some(link_dir))),
        Err(err) => {
            let _ = fs::remove_file(&link_dir);
            Err(HostError::Io(err))
        }
    }
}

fn run_accept_loop(
    listener: UnixListener,
    home: AetherHome,
    ws_id: String,
    session_token: String,
    session_id: String,
    shutdown: Arc<AtomicBool>,
) {
    let mut workers = Vec::new();
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _addr)) => {
                if shutdown.load(Ordering::SeqCst) {
                    break;
                }
                let home_c = home.clone();
                let ws_id_c = ws_id.clone();
                let token_c = session_token.clone();
                let sid = session_id.clone();
                let shutdown_c = Arc::clone(&shutdown);
                if let Ok(h) = thread::Builder::new()
                    .name("aetherfs-host-conn".into())
                    .spawn(move || {
                        let _ = handle_connection(
                            stream,
                            &home_c,
                            &ws_id_c,
                            &token_c,
                            &sid,
                            &shutdown_c,
                        );
                    })
                {
                    workers.push(h);
                }
                workers.retain(|w| !w.is_finished());
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    let drain_deadline = Instant::now() + Duration::from_secs(2);
    while workers.iter().any(|w| !w.is_finished()) && Instant::now() < drain_deadline {
        thread::sleep(Duration::from_millis(5));
    }
    for w in workers.into_iter().filter(|w| w.is_finished()) {
        let _ = w.join();
    }
}

fn peer_uid_ok(fd: RawFd) -> bool {
    let mut euid: libc::uid_t = 0;
    let mut egid: libc::gid_t = 0;
    let rc = unsafe { libc::getpeereid(fd, &mut euid, &mut egid) };
    if rc != 0 {
        return false;
    }
    euid == unsafe { libc::geteuid() }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn handle_connection(
    mut stream: UnixStream,
    home: &AetherHome,
    session_ws_id: &str,
    session_token: &str,
    session_id: &str,
    shutdown: &AtomicBool,
) -> Result<(), HostError> {
    if !peer_uid_ok(stream.as_raw_fd()) {
        let resp = HostResponse::policy(
            "UNAUTHORIZED",
            "peer UID does not match host session owner",
            "Connect from the same macOS user account that started `afs run`",
        );
        write_response_nonblocking(&mut stream, &resp, shutdown);
        return Ok(());
    }

    stream.set_nonblocking(true)?;
    let mut buf = Vec::with_capacity(8192);
    let mut chunk = [0u8; 8192];
    let deadline = Instant::now() + READ_IDLE_TIMEOUT;
    let mut got_newline = false;

    while !shutdown.load(Ordering::SeqCst) && Instant::now() < deadline {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_REQUEST_BYTES {
                    let resp = HostResponse::error(
                        2,
                        "REQUEST_TOO_LARGE",
                        "usage",
                        "request exceeds 1 MiB limit",
                        None,
                        None,
                    );
                    write_response_nonblocking(&mut stream, &resp, shutdown);
                    return Ok(());
                }
                if buf.contains(&b'\n') {
                    got_newline = true;
                    break;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(3));
            }
            Err(err) => return Err(HostError::Io(err)),
        }
    }

    if !got_newline && buf.is_empty() {
        if shutdown.load(Ordering::SeqCst) {
            return Ok(());
        }
        let resp = HostResponse::error(
            2,
            "BAD_REQUEST",
            "usage",
            "empty request (expected single-line JSON)",
            None,
            None,
        );
        write_response_nonblocking(&mut stream, &resp, shutdown);
        return Ok(());
    }

    if let Some(pos) = buf.iter().position(|b| *b == b'\n') {
        buf.truncate(pos);
    }

    let req: HostRequest = match serde_json::from_slice(&buf) {
        Ok(r) => r,
        Err(err) => {
            let resp = HostResponse::error(
                2,
                "BAD_JSON",
                "usage",
                format!("invalid JSON request: {err}"),
                None,
                None,
            );
            write_response_nonblocking(&mut stream, &resp, shutdown);
            return Ok(());
        }
    };

    let resp = dispatch_request(home, session_ws_id, session_token, session_id, &req);
    write_response_nonblocking(&mut stream, &resp, shutdown);
    Ok(())
}

fn write_response_nonblocking(stream: &mut UnixStream, resp: &HostResponse, shutdown: &AtomicBool) {
    let Ok(mut bytes) = serde_json::to_vec(resp) else {
        return;
    };
    bytes.push(b'\n');
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut written = 0;
    while written < bytes.len() && !shutdown.load(Ordering::SeqCst) && Instant::now() < deadline {
        match stream.write(&bytes[written..]) {
            Ok(0) => break,
            Ok(n) => written += n,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => break,
        }
    }
    let _ = stream.flush();
}

fn extract_opt_string(params: &Value, key: &str) -> Option<String> {
    params.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

fn require_string(params: &Value, key: &str) -> Result<String, HostResponse> {
    match extract_opt_string(params, key) {
        Some(s) if !s.trim().is_empty() => Ok(s),
        _ => Err(HostResponse::error(
            2,
            "USAGE_ERROR",
            "usage",
            format!("missing required string parameter `{key}`"),
            Some(format!("Provide `{key}` in request params")),
            None,
        )),
    }
}

fn map_ws_err(err: &WorkspaceError) -> HostResponse {
    HostResponse::error(
        err.exit_code(),
        err.error_code(),
        if err.exit_code() == 3 { "policy" } else { err.category() },
        err.to_string(),
        err.recovery().map(str::to_string),
        err.next_command().map(str::to_string),
    )
}

fn dispatch_request(
    home: &AetherHome,
    session_ws_id: &str,
    session_token: &str,
    session_id: &str,
    req: &HostRequest,
) -> HostResponse {
    if !constant_time_eq(req.token.as_bytes(), session_token.as_bytes()) {
        return HostResponse::policy(
            "UNAUTHORIZED",
            "invalid host session token",
            "Use the current `afs run` session credentials; do not forge `AETHERFS_HOST_TOKEN`",
        );
    }

    if let Some(target_ws) = extract_opt_string(&req.params, "ws_id") {
        if target_ws != session_ws_id {
            return HostResponse::policy(
                "CROSS_WORKSPACE_FORBIDDEN",
                format!("managed session is bound to workspace `{session_ws_id}`, not `{target_ws}`"),
                "Omit `ws_id` (or pass the session's own workspace ID) inside the managed sandbox",
            );
        }
    }

    match req.op.as_str() {
        "whereami" | "context" | "status" | "storage_review" | "checkpoint" | "publish" | "diff" | "delivery_create" => {}
        _ => {
            return HostResponse::policy(
                "FORBIDDEN_OPERATION",
                format!(
                    "operation `{}` is not permitted inside a managed `afs run` session",
                    req.op
                ),
                "Run apply/rollback/GC/lifecycle operations on the host outside the sandbox",
            );
        }
    }

    let mgr = match aetherfs_cas::CasStore::open(home.clone()) {
        Ok(store) => WorkspaceManager::from_store(store.for_managed_request(session_id)),
        Err(err) => return map_ws_err(&err.into()),
    };
    let p = &req.params;

    let result: Result<Value, HostResponse> = (|| match req.op.as_str() {
        "whereami" => {
            // Only this connection's pinned identity. The client compares it
            // with its own physical cwd. Do not resolve caller-supplied paths.
            let identity = crate::context::workspace_identity(
                mgr.store().db(), home.root(), session_ws_id, true,
            ).map_err(|e| map_ws_err(&e))?;
            serde_json::to_value(identity).map_err(|e| internal_json_err(&e))
        }
        "context" => {
            let ctx = build_workspace_context(&mgr, session_ws_id, Some((session_id,))).map_err(|e| map_host_error(&e))?;
            serde_json::to_value(ctx).map_err(|e| internal_json_err(&e))
        }
        "storage_review" => {
            let r=mgr.storage_review(session_ws_id).map_err(|e|map_ws_err(&e))?;
            serde_json::to_value(r).map_err(|e|internal_json_err(&e))
        }
        "status" if p.get("quick").and_then(|v| v.as_bool()) == Some(true) => {
            let ws = mgr.get_workspace(session_ws_id).map_err(|e| map_ws_err(&e))?;
            Ok(json!({"quick":true,"workspace_count":1,"workspaces":[ws]}))
        }
        "status" => {
            let detail = mgr.workspace_detail(session_ws_id).map_err(|e| map_ws_err(&e))?;
            serde_json::to_value(detail).map_err(|e| internal_json_err(&e))
        }
        "checkpoint" => {
            let message = require_string(p, "message")?;
            let res = mgr
                .checkpoint(session_ws_id, Some(message))
                .map_err(|e| map_ws_err(&e))?;
            serde_json::to_value(res).map_err(|e| internal_json_err(&e))
        }
        "publish" => {
            let rel_path = require_string(p, "rel_path")?;
            let title = extract_opt_string(p, "title");
            let kind = extract_opt_string(p, "kind");
            if let Some(ref k) = kind {
                if !matches!(k.as_str(), "doc" | "code" | "data" | "media" | "other") {
                    return Err(HostResponse::error(
                        2,
                        "USAGE_ERROR",
                        "usage",
                        format!("invalid publish kind `{k}`"),
                        None,
                        None,
                    ));
                }
            }
            let summary = extract_opt_string(p, "summary");
            let art = mgr
                .publish(PublishRequest {
                    ws_id: session_ws_id.to_string(),
                    rel_path,
                    title,
                    kind,
                    summary,
                })
                .map_err(|e| map_ws_err(&e))?;
            serde_json::to_value(art).map_err(|e| internal_json_err(&e))
        }
        "diff" => {
            let from = extract_opt_string(p, "from");
            let to = extract_opt_string(p, "to");
            let report = mgr
                .diff(session_ws_id, from.as_deref(), to.as_deref())
                .map_err(|e| map_ws_err(&e))?;
            serde_json::to_value(report).map_err(|e| internal_json_err(&e))
        }
        "delivery_create" => {
            let title = require_string(p, "title")?;
            let summary = extract_opt_string(p, "summary");
            let evidence = p
                .get("evidence")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let commit_message = extract_opt_string(p, "commit_message");
            let branch = extract_opt_string(p, "branch");
            let detail = mgr
                .delivery_create(DeliveryCreateRequest {
                    ws_id: session_ws_id.to_string(),
                    title,
                    summary,
                    evidence,
                    commit_message,
                    branch,
                })
                .map_err(|e| map_ws_err(&e))?;
            serde_json::to_value(detail).map_err(|e| internal_json_err(&e))
        }
        _ => unreachable!("allowlist enforced above"),
    })();

    match result {
        Ok(val) => HostResponse::ok(val),
        Err(resp) => resp,
    }
}

fn internal_json_err(err: &serde_json::Error) -> HostResponse {
    HostResponse::error(1, "JSON_ERROR", "serialization", err.to_string(), None, None)
}

fn map_host_error(err: &HostError) -> HostResponse {
    HostResponse::error(
        err.exit_code(),
        err.code(),
        err.category(),
        err.to_string(),
        err.recovery(),
        err.next_command(),
    )
}

mod hex {
    pub fn encode(bytes: impl AsRef<[u8]>) -> String {
        const TABLE: &[u8; 16] = b"0123456789abcdef";
        let b = bytes.as_ref();
        let mut s = String::with_capacity(b.len() * 2);
        for byte in b {
            s.push(TABLE[(byte >> 4) as usize] as char);
            s.push(TABLE[(byte & 0x0f) as usize] as char);
        }
        s
    }
}
