use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn version(home: &Path) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_afs"))
        .args(["--home"])
        .arg(home)
        .args(["version", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn inspect_version_never_creates_migrates_or_assumes_compatibility() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("uninitialized");
    let first = version(&root);
    assert_eq!(first["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(first["source_id"].as_str().unwrap().len(), 64);
    assert_eq!(
        first["channel"],
        if cfg!(feature = "dev-instance") {
            "development"
        } else {
            "stable"
        }
    );
    assert_eq!(first["database_state"], "missing");
    assert!(!root.exists());
    fs::create_dir(&root).unwrap();
    let path = root.join("meta.db");
    fs::write(&path, b"not a registry").unwrap();
    assert_eq!(version(&root)["database_state"], "unreadable");
    assert_eq!(fs::read(&path).unwrap(), b"not a registry");
    fs::remove_file(&path).unwrap();
    let db = aetherfs_cas::MetaDb::open(&path).unwrap();
    assert_eq!(version(&root)["database_state"], "ready");
    for (schema, expected) in [(3, "upgrade_required"), (999, "unsupported")] {
        db.connection()
            .pragma_update(None, "user_version", schema)
            .unwrap();
        let info = version(&root);
        assert_eq!(info["database_schema"], schema);
        assert_eq!(info["database_state"], expected);
        assert_eq!(db.schema_version().unwrap(), schema);
        assert!(!root.join("backups").exists());
    }
}

#[test]
fn build_only_does_not_require_access_to_any_selected_home() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join(".aetherfs");
    let out = Command::new(env!("CARGO_BIN_EXE_afs"))
        .env("HOME", tmp.path())
        .env("AETHERFS_HOME", &root)
        .args(["version", "--build-only", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let build: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(build["database_state"], "unchecked");
    assert!(!root.exists());
}
