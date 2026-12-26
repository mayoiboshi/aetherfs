use std::fs;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use aetherfs_host::read_live_session;
use serde_json::{Value, json};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_afs")
}

fn afs_raw(home: &Path, args: &[&str]) -> Output {
    Command::new(bin())
        .arg("--home")
        .arg(home)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("AETHERFS_HOST_SOCK")
        .env_remove("AETHERFS_HOST_TOKEN")
        .env_remove("AETHERFS_MANAGED")
        .stdin(Stdio::null())
        .output()
        .expect("run afs")
}

fn afs_json(home: &Path, args: &[&str]) -> Value {
    let mut full = args.to_vec();
    full.push("--json");
    let out = afs_raw(home, &full);
    assert_eq!(
        out.status.code(),
        Some(0),
        "afs {:?} failed: stdout={} stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON from afs")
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

struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    ws_id: String,
    sibling_ws_id: String,
    ws_root: PathBuf,
    work: PathBuf,
    origin: PathBuf,
}

fn setup() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("afs-home");
    let origin = tmp.path().join("origin-repo");
    fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-b", "main"]);
    git(&origin, &["config", "user.name", "Stage3"]);
    git(&origin, &["config", "user.email", "stage3@example.com"]);
    fs::write(origin.join("code.txt"), b"base line\n").unwrap();
    git(&origin, &["add", "-A"]);
    git(&origin, &["commit", "-m", "init"]);

    let spawn = afs_json(
        &home,
        &["spawn", "--git", origin.to_str().unwrap(), "--name", "stage3-main"],
    );
    let ws_id = spawn["workspace"]["ws_id"].as_str().unwrap().to_string();
    let ws_root = PathBuf::from(spawn["paths"]["root"].as_str().unwrap());
    let work = PathBuf::from(spawn["paths"]["work"].as_str().unwrap());

    let sib = afs_json(
        &home,
        &["spawn", "--git", origin.to_str().unwrap(), "--name", "stage3-sibling"],
    );
    let sibling_ws_id = sib["workspace"]["ws_id"].as_str().unwrap().to_string();

    Fixture {
        _tmp: tmp,
        home,
        ws_id,
        sibling_ws_id,
        ws_root,
        work,
        origin,
    }
}

fn run_python_in_sandbox(home: &Path, ws_id: &str, script: &str) -> (i32, Value) {
    let afs_bin = bin().to_string();
    let out = afs_raw(
        home,
        &[
            "run",
            "--ws",
            ws_id,
            "--json",
            "--",
            "python3",
            "-c",
            script,
        ],
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "afs run --json parse failed: {e}\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    let child_exit = v["exit_code"].as_i64().unwrap_or(-1) as i32;
    let child_stdout = v["stdout"].as_str().unwrap_or("");
    let parsed = serde_json::from_str::<Value>(child_stdout.trim()).unwrap_or_else(|e| {
        json!({
            "_parse_error": e.to_string(),
            "_raw_stdout": child_stdout,
            "_stderr": v["stderr"],
            "_afs_bin": afs_bin,
        })
    });
    (child_exit, parsed)
}

#[test]
fn test1_sandbox_child_routes_six_commands_via_host_socket() {
    let fx = setup();
    let snap0 = afs_json(
        &fx.home,
        &["checkpoint", "--ws", &fx.ws_id, "-m", "base"],
    )["snapshot"]["snap_id"]
        .as_str()
        .unwrap()
        .to_string();

    fs::write(
        fx.work.join("STATUS.md"),
        "# 任务状态\n\n## 当前目标\n完成沙箱内托管联调\n\n## 进度\n- 已初始化\n\n## 阻塞与下一步\n- 继续验证交付\n",
    )
    .unwrap();

    let script = format!(
        r##"
import json, subprocess

AFS = {afs:?}
HOME = {home:?}
WS = {ws:?}
SNAP0 = {snap0:?}

results = {{}}
def run(name, args):
    p = subprocess.run([AFS, "--home", HOME, "--json"] + args, capture_output=True, text=True)
    try:
        body = json.loads(p.stdout)
    except Exception:
        body = {{"raw": p.stdout}}
    results[name] = {{"rc": p.returncode, "body": body, "stderr": p.stderr}}

# Modify tracked file and create a deliverable inside work/artifacts.
with open("code.txt", "w") as f:
    f.write("base line\nmodified inside sandbox\n")
import os
os.makedirs("artifacts", exist_ok=True)
with open("artifacts/sb-report.md", "w") as f:
    f.write("# Sandbox Report\nproduced inside managed sandbox\n")

# context without --ws relies on session-pinned workspace.
run("context_no_ws", ["context"])
run("context_with_ws", ["context", "--ws", WS])
run("status", ["status", "--ws", WS])
run("checkpoint", ["checkpoint", "--ws", WS, "-m", "from sandbox"])
run("publish", ["publish", "artifacts/sb-report.md", "--ws", WS, "--title", "Sandbox Report", "--kind", "doc", "--summary", "via host socket"])
run("diff", ["diff", "--ws", WS])
run("diff_vs_snap0", ["diff", "--ws", WS, "--from", SNAP0])
run("delivery_create", ["delivery", "create", "--ws", WS, "--title", "Sandbox Delivery", "--summary", "frozen in sandbox", "--evidence", "pytest-like: ok"])

print(json.dumps(results))
"##,
        afs = bin(),
        home = fx.home.to_str().unwrap(),
        ws = fx.ws_id,
        snap0 = snap0,
    );

    let (rc, res) = run_python_in_sandbox(&fx.home, &fx.ws_id, &script);
    assert_eq!(rc, 0, "sandbox script failed: {res:?}");

    for key in [
        "context_no_ws",
        "context_with_ws",
        "status",
        "checkpoint",
        "publish",
        "diff",
        "diff_vs_snap0",
        "delivery_create",
    ] {
        assert_eq!(
            res[key]["rc"],
            json!(0),
            "{key} failed inside sandbox: {:?}",
            res[key]
        );
    }

    assert_eq!(res["context_no_ws"]["body"]["ws_id"], json!(fx.ws_id));
    assert_eq!(res["context_no_ws"]["body"]["managed"], json!(true));
    assert_eq!(
        res["context_no_ws"]["body"]["goal"],
        json!("完成沙箱内托管联调")
    );
    assert_eq!(
        res["context_no_ws"]["body"]["next_steps"],
        json!(["继续验证交付"])
    );
    assert_eq!(
        res["context_with_ws"]["body"]["latest_checkpoint"]["message"],
        json!("base")
    );
    assert_eq!(
        res["status"]["body"]["workspace"]["ws_id"],
        json!(fx.ws_id)
    );
    assert_eq!(
        res["checkpoint"]["body"]["snapshot"]["message"],
        json!("from sandbox")
    );
    assert!(res["publish"]["body"]["artifact_id"].is_string());
    assert!(
        res["diff"]["body"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["rel_path"] == json!("code.txt")),
        "diff must include modified code.txt: {:?}",
        res["diff"]["body"]
    );
    let del_id = res["delivery_create"]["body"]["delivery"]["delivery_id"]
        .as_str()
        .expect("delivery_id");
    assert!(del_id.starts_with("del-") || !del_id.is_empty());

    // Host sees the delivery and the checkpoint produced from inside the sandbox.
    let deliveries = afs_json(&fx.home, &["delivery", "list", "--ws", &fx.ws_id]);
    assert_eq!(deliveries["count"], json!(1));
    assert_eq!(deliveries["deliveries"][0]["delivery_id"], json!(del_id));

    // Outside a managed session, `afs context` on host works too.
    let host_ctx = afs_json(&fx.home, &["context", "--ws", &fx.ws_id]);
    assert_eq!(host_ctx["ws_id"], json!(fx.ws_id));
    assert_eq!(host_ctx["managed"], json!(false));
}

#[test]
fn test2_sandbox_seatbelt_and_policy_and_socket_security() {
    let fx = setup();
    let snap0 = afs_json(
        &fx.home,
        &["checkpoint", "--ws", &fx.ws_id, "-m", "base"],
    )["snapshot"]["snap_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Prepare a real frozen delivery and plan on the host so `--confirm <plan>` is realistic.
    fs::write(fx.work.join("code.txt"), b"host pre-change\n").unwrap();
    let delivery = afs_json(
        &fx.home,
        &["delivery", "create", "--ws", &fx.ws_id, "--title", "pre-del"],
    );
    let delivery_id = delivery["delivery"]["delivery_id"].as_str().unwrap().to_string();
    let preview = afs_json(
        &fx.home,
        &["apply", "--delivery", &delivery_id, "--dry-run"],
    );
    let plan_id = preview["plan_id"].as_str().unwrap_or("plan-nonexistent").to_string();

    let script = format!(
        r#"
import errno, json, os, socket, subprocess

AFS = {afs:?}
HOME = {home:?}
WS = {ws:?}
SIB = {sib:?}
SNAP0 = {snap0:?}
DELIVERY = {delivery:?}
PLAN = {plan:?}
META_DB = {meta_db:?}
CAS_DIR = {cas_dir:?}

out = {{}}

# 1) Seatbelt physically denies writes to meta.db and cas/.
out["seatbelt"] = {{}}
try:
    with open(META_DB, "ab") as f:
        f.write(b"")
    out["seatbelt"]["meta_db_write"] = "allowed"
except OSError as e:
    out["seatbelt"]["meta_db_write"] = {{"errno": e.errno, "is_eperm": e.errno == errno.EPERM}}

try:
    probe = os.path.join(CAS_DIR, "sandbox-forbidden-probe")
    with open(probe, "wb") as f:
        f.write(b"bad")
    out["seatbelt"]["cas_write"] = "allowed"
except OSError as e:
    out["seatbelt"]["cas_write"] = {{"errno": e.errno, "is_eperm": e.errno == errno.EPERM}}

# Also try creating a new file directly inside <home>/cas/.
try:
    probe2 = os.path.join(CAS_DIR, "sandbox-forbidden-probe-2")
    with open(probe2, "wb") as f:
        f.write(b"bad")
    out["seatbelt"]["cas_dir_create"] = "allowed"
except OSError as e:
    out["seatbelt"]["cas_dir_create"] = {{"errno": e.errno, "is_eperm": e.errno == errno.EPERM}}

# 2) Forbidden CLI commands inside managed sandbox.
def cli_check(name, args):
    p = subprocess.run([AFS, "--home", HOME, "--json-errors"] + args, capture_output=True, text=True)
    text = p.stdout + p.stderr
    out[name] = {{"rc": p.returncode, "has_code": "FORBIDDEN_OPERATION" in text, "text": text[:300]}}

cli_check("apply", ["apply", "--delivery", DELIVERY, "--confirm", PLAN])
cli_check("apply_ws", ["apply", "--ws", WS])
cli_check("gc", ["gc", "--apply"])
cli_check("rollback", ["rollback", "--ws", WS, "--to", SNAP0])
cli_check("repair", ["repair"])
cli_check("dehydrate", ["dehydrate", "--ws", WS])
cli_check("rehydrate", ["rehydrate", "--ws", WS])
cli_check("spawn", ["spawn", "--git", {origin:?}])
cli_check("project", ["project", "list"])
cli_check("remove", ["remove", "--ws", WS])
cli_check("project_delete", ["project", "delete", "proj-any"])

# 3) Raw Unix socket calls from inside sandbox.
SOCK = os.environ["AETHERFS_HOST_SOCK"]
TOKEN = os.environ["AETHERFS_HOST_TOKEN"]
out["env_managed"] = os.environ.get("AETHERFS_MANAGED")

def raw(req):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(15)
    s.connect(SOCK)
    s.sendall((json.dumps(req) + "\n").encode())
    buf = b""
    while b"\n" not in buf:
        chunk = s.recv(65536)
        if not chunk:
            break
        buf += chunk
    s.close()
    return json.loads(buf.decode())

out["raw_forged_token"] = raw({{"token": "f" * 64, "op": "context", "params": {{}}}})
out["raw_cross_ws"] = raw({{"token": TOKEN, "op": "context", "params": {{"ws_id": SIB}}}})
out["raw_op_apply"] = raw({{"token": TOKEN, "op": "apply", "params": {{"delivery_id": DELIVERY}}}})
out["raw_op_gc"] = raw({{"token": TOKEN, "op": "gc", "params": {{}}}})
out["raw_op_exec"] = raw({{"token": TOKEN, "op": "exec", "params": {{"cmd": "id"}}}})

print(json.dumps(out))
"#,
        afs = bin(),
        home = fx.home.to_str().unwrap(),
        ws = fx.ws_id,
        sib = fx.sibling_ws_id,
        snap0 = snap0,
        delivery = delivery_id,
        plan = plan_id,
        meta_db = fx.home.join("meta.db").to_str().unwrap(),
        cas_dir = fx.home.join("cas").to_str().unwrap(),
        origin = fx.origin.to_str().unwrap(),
    );

    let (rc, res) = run_python_in_sandbox(&fx.home, &fx.ws_id, &script);
    assert_eq!(rc, 0, "sandbox script failed: {res:?}");

    assert_eq!(res["env_managed"], json!("1"));
    assert_eq!(
        res["seatbelt"]["meta_db_write"]["is_eperm"],
        json!(true),
        "meta.db write must fail with EPERM: {}",
        res["seatbelt"]
    );
    assert_eq!(
        res["seatbelt"]["cas_write"]["is_eperm"],
        json!(true),
        "cas write must fail with EPERM: {}",
        res["seatbelt"]
    );
    assert_eq!(
        res["seatbelt"]["cas_dir_create"]["is_eperm"],
        json!(true),
        "creating in cas/ must fail with EPERM: {}",
        res["seatbelt"]
    );

    for key in [
        "apply",
        "apply_ws",
        "gc",
        "rollback",
        "repair",
        "dehydrate",
        "rehydrate",
        "spawn",
        "project",
        "remove",
        "project_delete",
    ] {
        assert_eq!(res[key]["rc"], json!(3), "{key} must exit 3: {:?}", res[key]);
        assert_eq!(
            res[key]["has_code"],
            json!(true),
            "{key} must report FORBIDDEN_OPERATION: {:?}",
            res[key]
        );
    }

    let forged = &res["raw_forged_token"];
    assert_eq!(forged["ok"], json!(false));
    assert_eq!(forged["exit_code"], json!(3));
    assert_eq!(forged["error"]["code"], json!("UNAUTHORIZED"));

    let cross = &res["raw_cross_ws"];
    assert_eq!(cross["ok"], json!(false));
    assert_eq!(cross["exit_code"], json!(3));
    assert_eq!(cross["error"]["code"], json!("CROSS_WORKSPACE_FORBIDDEN"));

    for key in ["raw_op_apply", "raw_op_gc", "raw_op_exec"] {
        assert_eq!(res[key]["ok"], json!(false), "{key}");
        assert_eq!(res[key]["exit_code"], json!(3), "{key}");
        assert_eq!(res[key]["error"]["code"], json!("FORBIDDEN_OPERATION"), "{key}");
        assert_eq!(res[key]["error"]["category"], json!("policy"), "{key}");
    }
}

#[test]
fn test3_live_session_marker_locks_and_concurrent_checkpoint() {
    let fx = setup();
    let snap0 = afs_json(
        &fx.home,
        &["checkpoint", "--ws", &fx.ws_id, "-m", "pre-run"],
    )["snapshot"]["snap_id"]
        .as_str()
        .unwrap()
        .to_string();

    let ready_path = fx.work.join("run-ready.marker");
    let stop_path = fx.work.join("run-stop.marker");
    let sh_cmd = format!(
        "touch '{}'; while [ ! -f '{}' ]; do sleep 0.05; done",
        ready_path.display(),
        stop_path.display()
    );

    let mut run_child: Child = Command::new(bin())
        .arg("--home")
        .arg(&fx.home)
        .args(["run", "--ws", &fx.ws_id, "--", "sh", "-c", &sh_cmd])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn afs run");

    let ws_root = fx.ws_root.clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    let marker = loop {
        if let Some(m) = read_live_session(&ws_root) {
            if ready_path.exists() {
                break m;
            }
        }
        if Instant::now() > deadline {
            let _ = fs::write(&stop_path, b"stop");
            let _ = run_child.kill();
            let _ = run_child.wait();
            panic!("timed out waiting for live session marker and ready file");
        }
        thread::sleep(Duration::from_millis(30));
    };

    assert_eq!(marker.ws_id, fx.ws_id);
    assert_eq!(marker.pid, run_child.id());
    assert_eq!(marker.profile, "generic");
    assert!(marker.session_id.starts_with("sess-"));

    // Concurrent destructive host operations are rejected with WORKSPACE_BUSY (exit 3).
    for args in [
        vec!["rollback", "--ws", fx.ws_id.as_str(), "--to", snap0.as_str(), "--json-errors"],
        vec!["dehydrate", "--ws", fx.ws_id.as_str(), "--json-errors"],
        vec!["rehydrate", "--ws", fx.ws_id.as_str(), "--json-errors"],
    ] {
        let out = afs_raw(&fx.home, &args);
        assert_eq!(
            out.status.code(),
            Some(3),
            "expected exit 3 for {:?}: stdout={} stderr={}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
            json!({"raw": String::from_utf8_lossy(&out.stdout).to_string()})
        });
        assert_eq!(
            v["error"]["code"],
            json!("WORKSPACE_BUSY"),
            "args {:?} got: {}",
            args,
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // Concurrent checkpoint from host succeeds while `afs run` holds SH lock.
    let cp = afs_json(
        &fx.home,
        &["checkpoint", "--ws", &fx.ws_id, "-m", "host concurrent checkpoint"],
    );
    assert_eq!(
        cp["snapshot"]["message"],
        json!("host concurrent checkpoint")
    );

    // Host `afs context` sees managed=true with the active session ID.
    let ctx = afs_json(&fx.home, &["context", "--ws", &fx.ws_id]);
    assert_eq!(ctx["managed"], json!(true));
    assert_eq!(ctx["session_id"], json!(marker.session_id));

    // Release the sandboxed child cleanly and wait for `afs run` to exit.
    fs::write(&stop_path, b"stop").unwrap();
    let status = run_child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "afs run exited non-zero: {status}");

    assert!(
        !ws_root.join(".aetherfs").join("session.json").exists(),
        "session.json must be removed right after afs run exits"
    );
    assert!(read_live_session(&ws_root).is_none());
    let remaining_socks: Vec<_> = fs::read_dir(ws_root.join("tmp"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("aetherfs-host-"))
        .collect();
    assert!(
        remaining_socks.is_empty(),
        "no host socket files may remain: {remaining_socks:?}"
    );

    let ctx_after = afs_json(&fx.home, &["context", "--ws", &fx.ws_id]);
    assert_eq!(ctx_after["managed"], json!(false));
    assert_eq!(ctx_after["session_id"], Value::Null);
}

#[test]
fn test4_socket_and_credentials_destroyed_immediately_after_exit() {
    let fx = setup();
    let script = r#"
import json, os, socket

sock = os.environ.get("AETHERFS_HOST_SOCK")
tok = os.environ.get("AETHERFS_HOST_TOKEN")
managed = os.environ.get("AETHERFS_MANAGED")
ws_tmp = os.path.join(os.path.dirname(os.environ["AETHERFS_WORK"]), "tmp")
socks_in_tmp = sorted(f for f in os.listdir(ws_tmp) if f.startswith("aetherfs-host-") and f.endswith(".sock"))

s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(5)
s.connect(sock)
s.close()

print(json.dumps({
    "sock": sock,
    "token": tok,
    "token_len": len(tok),
    "managed": managed,
    "real_sock_paths": [os.path.join(ws_tmp, f) for f in socks_in_tmp],
    "session_json_existed": os.path.isfile(os.path.join(os.path.dirname(os.environ["AETHERFS_WORK"]), ".aetherfs", "session.json")),
}))
"#;

    let (rc, v) = run_python_in_sandbox(&fx.home, &fx.ws_id, script);
    assert_eq!(rc, 0, "child failed: {v:?}");
    assert_eq!(v["managed"], json!("1"));
    assert_eq!(v["token_len"], json!(64));
    assert_eq!(v["session_json_existed"], json!(true));
    let real_socks = v["real_sock_paths"].as_array().unwrap();
    assert_eq!(real_socks.len(), 1, "one host socket in <ws>/tmp during run");

    let client_sock = PathBuf::from(v["sock"].as_str().unwrap());
    let real_sock = PathBuf::from(real_socks[0].as_str().unwrap());

    assert!(
        !fx.ws_root.join(".aetherfs").join("session.json").exists(),
        "session.json still present after exit"
    );
    assert!(
        !client_sock.exists(),
        "client socket path {} still exists after exit",
        client_sock.display()
    );
    assert!(
        !real_sock.exists(),
        "real socket path {} still exists after exit",
        real_sock.display()
    );
    assert!(UnixStream::connect(&client_sock).is_err());
    assert!(UnixStream::connect(&real_sock).is_err());

    // Even if a hostile child tries to persist env vars for later use outside afs run, they are dead.
    let stale_out = Command::new(bin())
        .arg("--home")
        .arg(&fx.home)
        .args(["context", "--ws", &fx.ws_id, "--json"])
        .env("AETHERFS_HOST_SOCK", &client_sock)
        .env("AETHERFS_HOST_TOKEN", v["token"].as_str().unwrap())
        .env("AETHERFS_MANAGED", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_ne!(
        stale_out.status.code(),
        Some(0),
        "stale host socket credentials must not work after session exit"
    );
}
