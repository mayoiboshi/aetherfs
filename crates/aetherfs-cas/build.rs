use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let p = entry.path();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            collect(&p, files);
        } else if kind.is_file()
            && matches!(
                p.extension().and_then(|x| x.to_str()),
                Some("toml" | "rs" | "css" | "html" | "js")
            )
        {
            files.push(p);
        }
    }
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn revision(root: &Path, digest: &str) -> Option<String> {
    // A released source tree can be extracted inside an unrelated checkout.
    if !root.join(".git").exists() {
        let path = root.join("SOURCE_REVISION");
        if !path.is_file() {
            return None;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let saved = fs::read_to_string(path).ok()?;
        let (rev, expected) = saved.trim().split_once(' ')?;
        return (digest == expected).then(|| rev.to_owned());
    }
    let mut refs = vec!["HEAD".to_owned(), "packed-refs".to_owned()];
    if let Some(branch) = git(root, &["symbolic-ref", "-q", "HEAD"]) {
        refs.push(branch);
    }
    for r in refs {
        if let Some(p) = git(root, &["rev-parse", "--git-path", &r]) {
            let path = root.join(p);
            if path.is_file() {
                println!("cargo:rerun-if-changed={}", path.display());
            } else if r.starts_with("refs/") {
                // A packed branch has no loose file until the next commit.
                // Watch its nearest existing parent, including nested branches.
                if let Some(parent) = path.ancestors().skip(1).find(|p| p.is_dir()) {
                    println!("cargo:rerun-if-changed={}", parent.display());
                }
            }
        }
    }
    git(root, &["rev-parse", "--verify", "HEAD"])
}

fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    for item in ["crates", "Cargo.toml", "Cargo.lock"] {
        println!("cargo:rerun-if-changed={}", root.join(item).display());
    }
    let mut files = vec![root.join("Cargo.toml"), root.join("Cargo.lock")];
    collect(&root.join("crates"), &mut files);
    files.sort_unstable();
    let mut hash = blake3::Hasher::new();
    for path in files {
        let name = path
            .strip_prefix(&root)
            .unwrap()
            .as_os_str()
            .as_encoded_bytes();
        let bytes = fs::read(&path).unwrap();
        hash.update(name)
            .update(&[0])
            .update(blake3::hash(&bytes).as_bytes());
    }
    let id = hash.finalize().to_hex().to_string();
    let rev = revision(&root, &id)
        .filter(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=AFS_SOURCE_COMMIT={rev}");
    println!("cargo:rustc-env=AFS_SOURCE_ID={id}");
}
