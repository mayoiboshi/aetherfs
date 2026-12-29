use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use aetherfs_apfs::{fsync_dir, remove_tree_force};
use aetherfs_cas::AetherHome;

use crate::WorkspaceError;
use crate::git_util::{check_git_layout, git_command, random_hex, run_git};
use crate::project::resolve_commit;

const ALLOWED_SCHEMES: &[&str] = &["https://", "http://", "ssh://", "file://"];

/// Returns true if `raw` (after trimming) looks like a supported remote Git URL.
pub fn is_git_url(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.starts_with('-') {
        return false;
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    if ALLOWED_SCHEMES.iter().any(|scheme| lower.starts_with(scheme)) {
        return true;
    }
    is_scp_style(s)
}

fn is_scp_style(s: &str) -> bool {
    if s.contains("://") {
        return false;
    }
    let Some((user_host, path)) = s.split_once(':') else {
        return false;
    };
    if path.is_empty() {
        return false;
    }
    let Some((user, host)) = user_host.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && !host.is_empty()
        && user.chars().all(is_scp_user_char)
        && host.chars().all(is_scp_host_char)
}

fn is_scp_user_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

fn is_scp_host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// Validates a Git URL and returns its trimmed canonical form.
pub fn validate_git_url(raw: &str) -> Result<String, WorkspaceError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(WorkspaceError::UsageError("Git URL must not be empty".into()));
    }
    if s.starts_with('-') {
        return Err(WorkspaceError::UsageError(format!(
            "invalid Git URL `{s}`: must not start with `-`"
        )));
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(WorkspaceError::UsageError(
            "Git URL must not contain whitespace or control characters".into(),
        ));
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("ext::") || lower.starts_with("fd::") {
        return Err(WorkspaceError::UsageError(format!(
            "disallowed Git transport helper in URL: {s}"
        )));
    }

    if let Some(scheme) = ALLOWED_SCHEMES.iter().find(|sc| lower.starts_with(**sc)) {
        let rest = &s[scheme.len()..];
        if *scheme == "file://" {
            if !rest.starts_with('/') {
                return Err(WorkspaceError::UsageError(format!(
                    "file:// Git URL must specify an absolute local path: {s}"
                )));
            }
            let path_part = rest.split(['?', '#']).next().unwrap_or(rest);
            if path_part.trim_matches('/').is_empty() {
                return Err(WorkspaceError::UsageError(format!(
                    "file:// Git URL is missing repository path: {s}"
                )));
            }
            return Ok(s.to_string());
        }

        let authority_end = rest.find('/').unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let repo_path = if authority_end < rest.len() {
            &rest[authority_end + 1..]
        } else {
            ""
        };
        if authority.is_empty()
            || authority.starts_with('@')
            || repo_path.trim_matches('/').is_empty()
        {
            return Err(WorkspaceError::UsageError(format!(
                "Git URL is missing host or repository path: {s}"
            )));
        }
        if let Some((_, host_port)) = authority.rsplit_once('@')
            && (host_port.is_empty() || host_port.starts_with(':'))
        {
            return Err(WorkspaceError::UsageError(format!(
                "Git URL is missing host: {s}"
            )));
        }
        return Ok(s.to_string());
    }

    if is_scp_style(s) {
        return Ok(s.to_string());
    }

    Err(WorkspaceError::UsageError(format!(
        "unsupported Git URL `{s}` (expected https://, http://, ssh://, file://, or user@host:path)"
    )))
}

/// Extracts a safe repository display name from a Git URL (without `.git` suffix).
pub fn repo_name_from_git_url(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let tail = trimmed
        .rsplit(['/', ':'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    let without_git = tail.strip_suffix(".git").unwrap_or(tail);
    let cleaned: String = without_git
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(['.', '-', '_']);
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "repo".to_string()
    } else {
        cleaned.to_string()
    }
}

fn remote_git_command(repo: Option<&Path>) -> Command {
    let mut cmd = if let Some(dir) = repo {
        git_command(dir)
    } else {
        let mut c = Command::new("git");
        c.args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"]);
        c
    };
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

fn run_remote_git(repo: Option<&Path>, args: &[&str]) -> Result<String, WorkspaceError> {
    let mut cmd = remote_git_command(repo);
    cmd.arg("-c").arg("protocol.ext.allow=never").args(args);
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| WorkspaceError::GitFailed(format!("failed to spawn git: {e}")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Err(WorkspaceError::GitFailed(format!(
            "git {} exited with {}: {stderr}{stdout}",
            args.join(" "),
            out.status
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

struct RemoteLockGuard {
    path: PathBuf,
}

impl Drop for RemoteLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.path);
    }
}

fn acquire_remote_lock(lock_path: &Path, timeout: Duration) -> Result<RemoteLockGuard, WorkspaceError> {
    let deadline = Instant::now() + timeout;
    loop {
        match fs::create_dir(lock_path) {
            Ok(()) => {
                return Ok(RemoteLockGuard {
                    path: lock_path.to_path_buf(),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let stale = fs::metadata(lock_path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|age| age > Duration::from_secs(600))
                    .unwrap_or(false);
                if stale {
                    let _ = fs::remove_dir(lock_path);
                    continue;
                }
                if Instant::now() >= deadline {
                    return Err(WorkspaceError::UsageError(format!(
                        "timed out waiting for remote Git mirror lock {}",
                        lock_path.display()
                    )));
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(e) => return Err(WorkspaceError::Io(e)),
        }
    }
}

pub(crate) fn resolve_remote_commit(
    mirror: &Path,
    rev: Option<&str>,
) -> Result<String, WorkspaceError> {
    if let Some(r) = rev.map(str::trim).filter(|s| !s.is_empty()) {
        if r.starts_with('-') {
            return Err(WorkspaceError::UsageError(format!(
                "invalid Git revision `{r}`"
            )));
        }
        let origin_ref = format!("origin/{r}");
        if crate::git_util::git_success(
            mirror,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/remotes/origin/{r}"),
            ],
        ) && let Ok(oid) = resolve_commit(mirror, Some(&origin_ref))
        {
            return Ok(oid);
        }
        if let Ok(oid) = resolve_commit(mirror, Some(r)) {
            return Ok(oid);
        }
        return resolve_commit(mirror, Some(&origin_ref));
    }
    if let Ok(oid) = resolve_commit(mirror, Some("origin/HEAD")) {
        return Ok(oid);
    }
    resolve_commit(mirror, Some("HEAD"))
}

fn sync_mirror_head(mirror: &Path, target_oid: &str) {
    let _ = run_remote_git(Some(mirror), &["remote", "set-head", "origin", "-a"]);
    let _ = run_git(mirror, &["checkout", "--force", "--detach", target_oid]);
    let _ = run_git(mirror, &["clean", "-fd"]);
}

pub(crate) fn remote_key(url: &str) -> String {
    blake3::hash(url.as_bytes()).to_hex().to_string()[..24].to_string()
}

/// Ensures a cached standalone mirror of `url` exists under `bases/git-remotes/`
/// and returns `(canonical_mirror_path, resolved_commit_oid)`.
pub fn ensure_remote_mirror(
    home: &AetherHome,
    url: &str,
    rev: Option<&str>,
) -> Result<(PathBuf, String), WorkspaceError> {
    let canonical_url = validate_git_url(url)?;
    let remote_key = remote_key(&canonical_url);

    let remotes_root = home.bases_dir().join("git-remotes");
    let locks_dir = remotes_root.join(".locks");
    let staging_root = remotes_root.join(".staging");
    let mirror_dir = remotes_root.join(&remote_key);
    let mirror_repo = mirror_dir.join("repo");

    fs::create_dir_all(&locks_dir)?;
    fs::create_dir_all(&staging_root)?;
    let _lock = acquire_remote_lock(&locks_dir.join(&remote_key), Duration::from_secs(180))?;

    if mirror_repo.join(".git").is_dir() {
        run_remote_git(
            Some(&mirror_repo),
            &[
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "fetch",
                "--prune",
                "--tags",
                "origin",
            ],
        )?;
    } else {
        if mirror_dir.exists() {
            remove_tree_force(&mirror_dir)?;
        }
        let stage_dir = staging_root.join(format!("clone-{}-{}", remote_key, random_hex(4)));
        fs::create_dir_all(&stage_dir)?;
        let staged_repo = stage_dir.join("repo");

        let clone_result = (|| -> Result<(), WorkspaceError> {
            let mut clone_cmd = remote_git_command(None);
            clone_cmd
                .arg("-c")
                .arg("protocol.ext.allow=never")
                .arg("clone")
                .arg("--no-hardlinks")
                .arg("--no-recurse-submodules")
                .arg("--")
                .arg(&canonical_url)
                .arg(&staged_repo)
                .stdin(Stdio::null());
            let out = clone_cmd
                .output()
                .map_err(|e| WorkspaceError::GitFailed(format!("failed to spawn git clone: {e}")))?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return Err(WorkspaceError::GitFailed(format!(
                    "git clone {canonical_url} failed: {stderr}{stdout}"
                )));
            }
            check_git_layout(&staged_repo)?;
            let _ = run_git(&staged_repo, &["clean", "-fd"]);
            Ok(())
        })();
        if let Err(e) = clone_result {
            let _ = remove_tree_force(&stage_dir);
            return Err(e);
        }

        fs::create_dir_all(&mirror_dir)?;
        fs::rename(&staged_repo, &mirror_repo)?;
        let _ = remove_tree_force(&stage_dir);
        fsync_dir(&mirror_dir)?;
        fsync_dir(&remotes_root)?;
    }

    check_git_layout(&mirror_repo)?;
    let commit_oid = resolve_remote_commit(&mirror_repo, rev)?;
    sync_mirror_head(&mirror_repo, &commit_oid);
    check_git_layout(&mirror_repo)?;

    let canonical_mirror = mirror_repo.canonicalize().map_err(|e| {
        WorkspaceError::Io(std::io::Error::new(
            e.kind(),
            format!("cannot canonicalize {}: {e}", mirror_repo.display()),
        ))
    })?;
    Ok((canonical_mirror, commit_oid))
}
