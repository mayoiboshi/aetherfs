use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_afs")
}

fn run_afs(home: &Path, extra_env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut full = vec!["--home", home.to_str().unwrap()];
    full.extend_from_slice(args);
    let mut cmd = Command::new(bin());
    cmd.args(&full)
        .env_remove("AETHERFS_HOST_SOCK")
        .env_remove("AETHERFS_HOST_TOKEN")
        .env_remove("AETHERFS_WS")
        .stdin(Stdio::null());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("run afs")
}

fn run_afs_json(home: &Path, args: &[&str]) -> serde_json::Value {
    let out = run_afs(home, &[], args);
    assert!(
        out.status.success(),
        "afs {:?} failed: stderr={} stdout={}",
        args,
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    serde_json::from_slice(&out.stdout).expect("valid JSON stdout")
}

#[test]
fn auth_cli_status_set_password_and_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");

    let initial = run_afs_json(&home, &["--json", "auth", "status"]);
    assert_eq!(initial["configured"], false);
    assert!(initial["username"].is_null());

    // Explicit flags set username + password; no plaintext password in file or output.
    let set_out = run_afs(
        &home,
        &[],
        &[
            "--json",
            "auth",
            "set-password",
            "--username",
            "alice",
            "--password",
            "s3cret-passphrase",
        ],
    );
    assert!(set_out.status.success(), "stderr: {}", String::from_utf8_lossy(&set_out.stderr));
    let set_json: serde_json::Value = serde_json::from_slice(&set_out.stdout).unwrap();
    assert_eq!(set_json["username"], "alice");
    assert!(!String::from_utf8_lossy(&set_out.stdout).contains("s3cret-passphrase"));

    let auth_file: PathBuf = home.join("ui_auth.json");
    assert!(auth_file.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&auth_file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let raw = fs::read_to_string(&auth_file).unwrap();
    assert!(!raw.contains("s3cret-passphrase"));

    let status = run_afs_json(&home, &["auth", "status", "--json"]);
    assert_eq!(status["configured"], true);
    assert_eq!(status["username"], "alice");

    // Omitted username reuses the existing username; password read from piped stdin.
    let mut child = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "auth", "set-password"])
        .env_remove("AETHERFS_HOST_SOCK")
        .env_remove("AETHERFS_HOST_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn afs auth set-password");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"new-piped-password\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let status = run_afs_json(&home, &["--json", "auth", "status"]);
    assert_eq!(status["username"], "alice");

    // Non-TTY without password input returns a clear usage error (exit code 2).
    let missing_pw = run_afs(&home, &[], &["--json-errors", "auth", "set-password"]);
    assert_eq!(missing_pw.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&missing_pw.stderr);
    let stdout = String::from_utf8_lossy(&missing_pw.stdout);
    assert!(
        stderr.contains("--password") || stdout.contains("--password"),
        "stderr={stderr} stdout={stdout}"
    );

    // Short password is rejected with usage error.
    let short_pw = run_afs(&home, &[], &["auth", "set-password", "--password", "ab"]);
    assert_eq!(short_pw.status.code(), Some(2));

    // Reset deletes ui_auth.json cleanly and is idempotent.
    let reset = run_afs_json(&home, &["--json", "auth", "reset"]);
    assert_eq!(reset["ok"], true);
    assert_eq!(reset["removed"], true);
    assert!(!auth_file.exists());
    let status = run_afs_json(&home, &["--json", "auth", "status"]);
    assert_eq!(status["configured"], false);

    let reset_again = run_afs_json(&home, &["--json", "auth", "reset"]);
    assert_eq!(reset_again["removed"], false);

    // Default username when none exists is admin.
    let default_user = run_afs(
        &home,
        &[],
        &["--json", "auth", "set-password", "--password", "abcd1234"],
    );
    assert!(default_user.status.success());
    let status = run_afs_json(&home, &["--json", "auth", "status"]);
    assert_eq!(status["username"], "admin");
}

#[test]
fn auth_command_refused_inside_managed_session() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let out = run_afs(
        &home,
        &[
            ("AETHERFS_HOST_SOCK", "/tmp/nonexistent-aetherfs-test.sock"),
            ("AETHERFS_HOST_TOKEN", "test-token"),
        ],
        &["--json-errors", "auth", "reset"],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "managed auth must be refused: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains("FORBIDDEN_OPERATION") || stderr.contains("FORBIDDEN_OPERATION"),
        "expected FORBIDDEN_OPERATION, got stdout={stdout} stderr={stderr}"
    );
}

#[test]
fn ui_prints_clean_url_when_local_account_configured() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let setup = run_afs(
        &home,
        &[],
        &["auth", "set-password", "--username", "admin", "--password", "pass1234"],
    );
    assert!(setup.status.success());

    let mut child = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "ui", "--port", "0"])
        .env_remove("AETHERFS_HOST_SOCK")
        .env_remove("AETHERFS_HOST_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn afs ui");
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let _ = child.kill();
    let _ = child.wait();

    let url = line.trim();
    assert!(url.starts_with("http://127.0.0.1:"), "unexpected URL: {url}");
    assert!(!url.contains("token="), "expected clean URL without token, got {url}");
}
