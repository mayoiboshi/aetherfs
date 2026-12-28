//! Verify channel defaults in a disposable home, without touching the installed AFS.
use std::fs;
use std::path::Path;
use std::process::Command;

fn isolated(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_afs"));
    c.current_dir(root).env("HOME", root);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("AETHERFS_") {
            c.env_remove(key);
        }
    }
    c
}

#[test]
fn profile_has_its_own_home_and_port() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let dev = cfg!(feature = "dev-instance");
    let (expected, other, port) = if dev {
        (".aetherfs-dev", ".aetherfs", "4889")
    } else {
        (".aetherfs", ".aetherfs-dev", "4739")
    };
    let help = isolated(root).args(["ui", "--help"]).output().unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains(&format!("[default: {port}]")));
    assert!(
        isolated(root)
            .args(["--json", "status", "--quick"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        fs::metadata(root.join(expected).join("meta.db"))
            .unwrap()
            .is_file()
    );
    assert!(!root.join(other).exists());
}

#[cfg(feature = "dev-instance")]
#[test]
fn dev_refuses_stable_paths_and_session_before_opening_storage() {
    use std::os::unix::fs::symlink;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let live = root.join(".aetherfs");
    fs::create_dir(&live).unwrap();
    symlink(&live, root.join("link")).unwrap();
    let refused = |c: &mut Command| {
        let r = c.args(["--json-errors", "--json"]).output().unwrap();
        assert_eq!(r.status.code(), Some(3), "{r:?}");
        let parsed: serde_json::Value = serde_json::from_slice(&r.stdout).unwrap();
        assert_eq!(parsed["error"]["code"], "INSTANCE_MISMATCH");
        assert_eq!(fs::read_dir(&live).unwrap().count(), 0);
    };
    for dir in [".aetherfs", "link", "link/sub", "./.aetherfs/../.aetherfs"] {
        refused(isolated(root).args(["--home", dir, "status", "--quick"]));
    }
    refused(
        isolated(root)
            .env("AETHERFS_HOME", &live)
            .arg("auth")
            .arg("status"),
    );
    let session = isolated(root)
        .env("AETHERFS_HOST_SOCK", "unused")
        .env("AETHERFS_HOST_TOKEN", "test")
        .args(["--json-errors", "whereami"])
        .output()
        .unwrap();
    assert_eq!(session.status.code(), Some(3));
    let err: serde_json::Value = serde_json::from_slice(&session.stdout).unwrap();
    assert_eq!(err["error"]["code"], "FORBIDDEN_OPERATION");
    // A file is never a valid data home. A regression cannot accidentally
    // start a real server, and the port check must precede opening storage.
    let invalid = root.join("file");
    fs::write(&invalid, "sentinel").unwrap();
    refused(
        isolated(root)
            .arg("--home")
            .arg(invalid)
            .args(["ui", "--port", "4888"]),
    );
}
