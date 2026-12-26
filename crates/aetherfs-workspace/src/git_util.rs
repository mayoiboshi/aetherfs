use crate::types::DetectedGitRepo;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use rand::RngCore;

use crate::WorkspaceError;

pub(crate) fn random_hex(nbytes: usize) -> String {
    let mut buf = vec![0u8; nbytes];
    rand::rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

pub(crate) fn canonicalize_existing(path: &Path) -> Result<PathBuf, WorkspaceError> {
    path.canonicalize().map_err(|e| {
        WorkspaceError::Io(std::io::Error::new(
            e.kind(),
            format!("cannot canonicalize {}: {e}", path.display()),
        ))
    })
}

/// Validates that `ws_id` is a single safe path component.
pub(crate) fn validate_component(value: &str, label: &str) -> Result<(), WorkspaceError> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.contains('/')
        || value.contains('\\')
        || value.contains('\0')
    {
        return Err(WorkspaceError::UsageError(format!(
            "invalid {label}: `{value}`"
        )));
    }
    Ok(())
}

/// Validates a relative path for snapshot materialization (no absolute root or `..` escape).
pub(crate) fn safe_join_rel(base: &Path, rel: &str) -> Result<PathBuf, WorkspaceError> {
    let rel_path = Path::new(rel);
    if rel.is_empty() || rel_path.is_absolute() {
        return Err(WorkspaceError::UsageError(format!(
            "unsafe relative path `{rel}`"
        )));
    }
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => {
                return Err(WorkspaceError::UsageError(format!(
                    "unsafe path component in `{rel}`"
                )));
            }
        }
    }
    Ok(base.join(rel_path))
}

pub(crate) fn git_command(cwd: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for key in ["GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE",
                "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"] {
        cmd.env_remove(key);
    }
    cmd
}

fn external_git(path: &Path) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code: "GIT_NOT_SELF_CONTAINED",
        message: format!("Git metadata is not self-contained at {}", path.display()),
        recovery: "Use a standalone repository with a local .git directory and object store".into(),
        next_command: None,
    }
}

/// A directory clone must not retain pointers to another checkout's index or object store.
pub(crate) fn check_git_layout(root: &Path) -> Result<(), WorkspaceError> {
    for item in walkdir::WalkDir::new(root).follow_links(false) {
        let item = item.map_err(std::io::Error::other)?;
        let path = item.path();
        let in_git = path.strip_prefix(root).unwrap().iter()
            .any(|part| part.eq_ignore_ascii_case(".git"));
        if in_git && item.file_type().is_symlink() {
            return Err(external_git(path));
        }
        if item.file_name().eq_ignore_ascii_case(".gitmodules") {
            return Err(external_git(path));
        }
        if !item.file_name().eq_ignore_ascii_case(".git") { continue; }
        if !item.file_type().is_dir() || item.file_name() != ".git"
            || ["commondir", "objects/info/alternates", "objects/info/http-alternates",
                "modules", "worktrees"].iter().any(|p| path.join(p).symlink_metadata().is_ok()) {
            return Err(external_git(path));
        }
        for name in ["config", "config.worktree"] {
            let config = path.join(name);
            if !config.exists() { continue; }
            let status = git_command(path)
                .args(["config", "--no-includes", "--file"]).arg(&config)
                .args(["--get-regexp", r"^(core\.worktree|include(if)?\..*|extensions\.partialclone|remote\..*\.promisor)$"])
                .stdout(std::process::Stdio::null()).status()?;
            if status.code() != Some(1) { return Err(external_git(&config)); }
        }
    }
    Ok(())
}

/// NUL separation preserves whitespace, newlines and non-ASCII names without Git quoting.
pub(crate) fn git_paths(cwd: &Path, args: &[&str]) -> Result<Vec<String>, WorkspaceError> {
    let out = git_command(cwd).args(args).output()?;
    if !out.status.success() {
        return Err(WorkspaceError::GitFailed(String::from_utf8_lossy(&out.stderr).into_owned()));
    }
    out.stdout.split(|b| *b == 0).filter(|name| !name.is_empty())
        .map(|name| String::from_utf8(name.to_vec())
            .map_err(|_| WorkspaceError::GitFailed("Git path is not UTF-8".into())))
        .collect()
}

pub(crate) fn run_git(cwd: &Path, args: &[&str]) -> Result<String, WorkspaceError> {
    run_git_with_env(cwd, args, &[])
}

pub(crate) fn run_git_with_env(
    cwd: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> Result<String, WorkspaceError> {
    let mut cmd = git_command(cwd);
    cmd.args(args);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let output = cmd
        .output()
        .map_err(|e| WorkspaceError::GitFailed(format!("failed to spawn git: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Err(WorkspaceError::GitFailed(format!(
            "git {} (in {}) exited with {}: {stderr}{stdout}",
            args.join(" "),
            cwd.display(),
            output.status
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim_end_matches('\n').to_string())
}

pub(crate) fn git_success(cwd: &Path, args: &[&str]) -> bool {
    git_command(cwd)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub(crate) fn run_git_commit(cwd: &Path, message: &str) -> Result<(), WorkspaceError> {
    let name_set = git_success(cwd, &["config", "user.name"]);
    let email_set = git_success(cwd, &["config", "user.email"]);
    let mut extra: Vec<(&str, &str)> = Vec::new();
    if !name_set {
        extra.push(("GIT_AUTHOR_NAME", "AetherFS Agent"));
        extra.push(("GIT_COMMITTER_NAME", "AetherFS Agent"));
    }
    if !email_set {
        extra.push(("GIT_AUTHOR_EMAIL", "agent@aetherfs.local"));
        extra.push(("GIT_COMMITTER_EMAIL", "agent@aetherfs.local"));
    }
    run_git_with_env(cwd, &["add", "-A"], &[])?;
    run_git_with_env(cwd, &["commit", "--no-gpg-sign", "-m", message], &extra)?;
    Ok(())
}

/// Points `HEAD` at `refs/heads/<branch>` at current HEAD commit without touching the worktree.
pub(crate) fn switch_branch_ref_no_worktree(cwd: &Path, branch: &str) -> Result<(), WorkspaceError> {
    let refname = format!("refs/heads/{branch}");
    run_git(cwd, &["update-ref", &refname, "HEAD"])?;
    run_git(cwd, &["symbolic-ref", "HEAD", &refname])?;
    Ok(())
}

/// Directories skipped while discovering nested Git repositories.
const DISCOVERY_SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", ".venv", "target", "dist", "build", ".next", ".aetherfs",
];

/// Discovers root or nested Git repositories (up to depth 3) inside `work_dir`.
pub fn discover_git_repos(work_dir: &Path, origin_path: Option<&Path>) -> Vec<DetectedGitRepo> {
    if std::fs::symlink_metadata(work_dir.join(".git")).is_ok() {
        return vec![inspect_git_repo(work_dir, ".", origin_path)];
    }
    let mut found = Vec::new();
    discover_walk(work_dir, work_dir, 0, origin_path, &mut found);
    found.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    found
}

fn discover_walk(
    root: &Path,
    current: &Path,
    depth: usize,
    origin_path: Option<&Path>,
    out: &mut Vec<DetectedGitRepo>,
) {
    if depth >= 3 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(current) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    for item in rd.flatten() {
        let p = item.path();
        let name = match item.file_name().to_str() {
            Some(n) => n.to_string(),
            None => continue,
        };
        if DISCOVERY_SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        if std::fs::symlink_metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
            dirs.push(p);
        }
    }
    dirs.sort();

    for dir in dirs {
        if std::fs::symlink_metadata(dir.join(".git")).is_ok() {
            let rel = dir
                .strip_prefix(root)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            out.push(inspect_git_repo(&dir, &rel, origin_path));
            // Do not descend into an already-discovered repository subtree.
        } else {
            discover_walk(root, &dir, depth + 1, origin_path, out);
        }
    }
}

fn inspect_git_repo(repo_dir: &Path, rel_path: &str, origin_path: Option<&Path>) -> DetectedGitRepo {
    let branch = run_git(repo_dir, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let head_short = run_git(repo_dir, &["rev-parse", "--short", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let dirty = run_git(repo_dir, &["status", "--porcelain"])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let has_origin_counterpart = origin_path
        .map(|o| {
            let target = if rel_path == "." {
                o.join(".git")
            } else {
                o.join(rel_path).join(".git")
            };
            std::fs::symlink_metadata(target).is_ok()
        })
        .unwrap_or(false);
    DetectedGitRepo {
        rel_path: rel_path.to_string(),
        branch,
        head_short,
        dirty,
        has_origin_counterpart,
    }
}

