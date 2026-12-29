//! Human-friendly shortcut links for workspace `work/` directories.
//!
//! All helpers are pure filesystem operations and never acquire workspace or
//! maintenance locks, so they are safe to call from lifecycle methods that
//! already hold `workspace_guard` or `maintenance_guard`.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use aetherfs_apfs::atomic_write_file;
use aetherfs_cas::{AetherHome, WorkspaceRecord};
use serde::{Deserialize, Serialize};

use crate::WorkspaceError;

const MAX_LINK_NAME_CHARS: usize = 64;

/// Persistent per-home configuration stored in `<home>/config.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AetherConfig {
    #[serde(default)]
    pub shortcuts_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShortcutsDirUpdate {
    pub shortcuts_dir: Option<PathBuf>,
    pub effective_shortcuts_dir: Option<PathBuf>,
    pub previous_shortcuts_dir: Option<PathBuf>,
    pub synced_links: usize,
    pub cleaned_old_links: usize,
    pub config_path: PathBuf,
}

pub fn config_path(home: &AetherHome) -> PathBuf {
    home.root().join("config.json")
}

pub fn read_config(home: &AetherHome) -> AetherConfig {
    fs::read(config_path(home))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn write_config(home: &AetherHome, cfg: &AetherConfig) -> Result<(), WorkspaceError> {
    let path = config_path(home);
    let mut bytes = serde_json::to_vec_pretty(cfg)?;
    bytes.push(b'\n');
    atomic_write_file(&path, &bytes)
        .map_err(|err| WorkspaceError::Io(std::io::Error::other(err.to_string())))
}

pub fn expand_tilde(raw: &Path) -> PathBuf {
    let Some(raw_str) = raw.to_str() else {
        return raw.to_path_buf();
    };
    let trimmed = raw_str.trim();
    if trimmed != "~" && !trimmed.starts_with("~/") {
        return PathBuf::from(trimmed);
    }
    let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) else {
        return PathBuf::from(trimmed);
    };
    let home_path = PathBuf::from(home);
    if trimmed == "~" {
        home_path
    } else {
        home_path.join(trimmed.trim_start_matches("~/"))
    }
}

pub fn sanitize_link_name(raw: &str, ws_id: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(256));
    for ch in raw.trim().chars() {
        let mapped = if ch == '/' || ch == '\\' || ch == '\0' || ch.is_control() {
            '-'
        } else {
            ch
        };
        cleaned.push(mapped);
    }

    let mut collapsed = String::with_capacity(cleaned.len());
    let mut last_sep = false;
    for ch in cleaned.chars() {
        if ch == '-' || ch == ' ' {
            if !last_sep {
                collapsed.push(ch);
            }
            last_sep = true;
        } else {
            collapsed.push(ch);
            last_sep = false;
        }
    }

    let trimmed = collapsed.trim_matches(|c: char| c.is_whitespace() || c == '.' || c == '-');
    // Remove leading dots and collapse whitespace that may sit right after them.
    let without_leading_dots = trimmed.trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    let mut compact = String::with_capacity(without_leading_dots.len());
    let mut prev_sep = false;
    for ch in without_leading_dots.chars() {
        if ch == '-' || ch == ' ' {
            if !prev_sep {
                compact.push(ch);
            }
            prev_sep = true;
        } else {
            compact.push(ch);
            prev_sep = false;
        }
    }
    let result: String = compact
        .trim()
        .chars()
        .take(MAX_LINK_NAME_CHARS)
        .collect();
    let result = result.trim_end_matches([' ', '-', '.']).to_string();
    if result.is_empty() {
        ws_id.to_string()
    } else {
        result
    }
}

fn canonical_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn external_shortcuts_dir(home: &AetherHome) -> Option<PathBuf> {
    if let Some(val) = std::env::var_os("AETHERFS_SHORTCUTS_DIR") {
        if !val.is_empty() {
            let expanded = expand_tilde(&PathBuf::from(val));
            if !expanded.as_os_str().is_empty() {
                return Some(expanded);
            }
        }
    }
    if let Some(cfg_dir) = read_config(home).shortcuts_dir {
        let expanded = expand_tilde(&cfg_dir);
        if !expanded.as_os_str().is_empty() {
            return Some(expanded);
        }
    }
    default_external_shortcuts_dir(home)
}

pub fn default_external_shortcuts_dir(home: &AetherHome) -> Option<PathBuf> {
    let env_home_set = std::env::var_os("AETHERFS_HOME").is_some_and(|v| !v.is_empty());
    if env_home_set {
        return None;
    }
    let user_home = std::env::var_os("HOME").map(PathBuf::from)?;
    let default_root = user_home.join(".aetherfs");
    if home.root() == default_root || canonical_or_self(home.root()) == canonical_or_self(&default_root) {
        return Some(user_home.join("AetherFS"));
    }
    None
}

fn resolve_with_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut cursor = path;
    let mut suffix = Vec::new();
    loop {
        if let Ok(mut base) = fs::canonicalize(cursor) {
            for part in suffix.iter().rev() {
                base.push(part);
            }
            return Some(base);
        }
        let name = cursor.file_name()?;
        suffix.push(name.to_os_string());
        cursor = cursor.parent()?;
    }
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    if path.starts_with(root) {
        return true;
    }
    match (
        resolve_with_existing_ancestor(path),
        resolve_with_existing_ancestor(root),
    ) {
        (Some(p), Some(r)) => p.starts_with(r),
        _ => false,
    }
}

pub fn set_shortcuts_dir(
    home: &AetherHome,
    new_dir: Option<PathBuf>,
    workspaces: &[WorkspaceRecord],
) -> Result<ShortcutsDirUpdate, WorkspaceError> {
    let validated = match new_dir {
        Some(raw) => {
            if raw.as_os_str().is_empty() {
                return Err(WorkspaceError::UsageError(
                    "shortcuts_dir must not be empty".into(),
                ));
            }
            let dir = expand_tilde(&raw);
            if dir.as_os_str().is_empty() || !dir.is_absolute() {
                return Err(WorkspaceError::UsageError(format!(
                    "shortcuts_dir must be an absolute path (or ~/...): {}",
                    raw.display()
                )));
            }
            if dir == home.root()
                || dir.starts_with(home.root())
                || path_is_within(&dir, home.root())
            {
                return Err(WorkspaceError::UsageError(format!(
                    "shortcuts_dir must not be inside the AetherFS home directory ({})",
                    home.root().display()
                )));
            }
            fs::create_dir_all(&dir).map_err(|e| {
                WorkspaceError::Io(std::io::Error::new(
                    e.kind(),
                    format!("failed to create shortcuts directory {}: {e}", dir.display()),
                ))
            })?;
            Some(dir)
        }
        None => None,
    };

    let previous = external_shortcuts_dir(home);
    let cfg = AetherConfig {
        shortcuts_dir: validated,
    };
    write_config(home, &cfg)?;
    let effective = external_shortcuts_dir(home);

    let mut cleaned_old_links = 0usize;
    if let Some(prev_dir) = &previous {
        if Some(prev_dir) != effective.as_ref() {
            let workspaces_root = home.workspaces_dir();
            if let Ok(entries) = fs::read_dir(prev_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !is_symlink(&path) {
                        continue;
                    }
                    if symlink_belongs_to_ws(&path, &workspaces_root) {
                        if fs::remove_file(&path).is_ok() {
                            cleaned_old_links += 1;
                        }
                    }
                }
            }
        }
    }

    let (synced_links, _) = reconcile_all_links(home, workspaces);
    Ok(ShortcutsDirUpdate {
        shortcuts_dir: cfg.shortcuts_dir,
        effective_shortcuts_dir: effective,
        previous_shortcuts_dir: previous,
        synced_links,
        cleaned_old_links,
        config_path: config_path(home),
    })
}

fn internal_links_dir(home: &AetherHome) -> PathBuf {
    home.root().join("links")
}

fn ws_root(home: &AetherHome, ws_id: &str) -> PathBuf {
    home.workspaces_dir().join(ws_id)
}

fn candidate_names(ws: &WorkspaceRecord) -> Vec<String> {
    let base = sanitize_link_name(&ws.name, &ws.ws_id);
    let short: String = ws
        .ws_id
        .trim_start_matches("ws-")
        .chars()
        .take(6)
        .collect();
    let second = if short.is_empty() {
        format!("{base}-{}", ws.ws_id)
    } else {
        format!("{base}-{short}")
    };
    let mut out = vec![base, second, ws.ws_id.clone()];
    out.dedup();
    out
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

fn symlink_points_to(link: &Path, target: &Path) -> bool {
    match fs::read_link(link) {
        Ok(dest) => {
            if dest == target {
                return true;
            }
            if let (Ok(a), Ok(b)) = (fs::canonicalize(&dest), fs::canonicalize(target)) {
                if a == b {
                    return true;
                }
            }
            // Relative symlink resolution relative to parent directory.
            if let Some(parent) = link.parent() {
                let abs = if dest.is_absolute() { dest } else { parent.join(dest) };
                if abs == target {
                    return true;
                }
            }
            false
        }
        Err(_) => false,
    }
}

fn symlink_belongs_to_ws(link: &Path, ws_root: &Path) -> bool {
    let Ok(dest) = fs::read_link(link) else {
        return false;
    };
    let abs_dest = if dest.is_absolute() {
        dest
    } else {
        link.parent().unwrap_or_else(|| Path::new(".")).join(dest)
    };
    abs_dest == ws_root || abs_dest.starts_with(ws_root)
}

fn sync_link_in_dir(
    home: &AetherHome,
    dir: &Path,
    ws: &WorkspaceRecord,
    work_target: &Path,
) -> Option<PathBuf> {
    if fs::create_dir_all(dir).is_err() {
        return None;
    }
    let this_root = ws_root(home, &ws.ws_id);
    let mut stale_links: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_symlink(&path) {
                continue;
            }
            let points_to_work = symlink_points_to(&path, work_target);
            let points_to_ws = symlink_belongs_to_ws(&path, &this_root);
            if points_to_work || points_to_ws {
                stale_links.push(path);
            }
        }
    }

    let mut chosen: Option<PathBuf> = None;
    for candidate in candidate_names(ws) {
        let path = dir.join(candidate);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() && symlink_points_to(&path, work_target) {
                    chosen = Some(path);
                    break;
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if symlink(work_target, &path).is_ok() {
                    chosen = Some(path);
                    break;
                }
            }
            Err(_) => {}
        }
    }

    let chosen = chosen?;
    for stale in stale_links {
        if stale != chosen && is_symlink(&stale) {
            let _ = fs::remove_file(&stale);
        }
    }
    Some(chosen)
}

pub fn sync_workspace_link(home: &AetherHome, ws: &WorkspaceRecord) -> Option<PathBuf> {
    let work_target = home.workspaces_dir().join(&ws.ws_id).join("work");
    if ws.state != "active" || !work_target.exists() {
        remove_workspace_link(home, &ws.ws_id);
        return None;
    }

    let internal = sync_link_in_dir(home, &internal_links_dir(home), ws, &work_target);
    let external = external_shortcuts_dir(home)
        .and_then(|dir| sync_link_in_dir(home, &dir, ws, &work_target));
    external.or(internal)
}

pub(crate) fn deletion_links(home: &AetherHome, ws_id: &str) -> Vec<PathBuf> {
    let root = ws_root(home, ws_id);
    let mut paths = Vec::new();
    for dir in std::iter::once(internal_links_dir(home)).chain(external_shortcuts_dir(home)) {
        if let Ok(entries) = fs::read_dir(dir) {
            for path in entries.flatten().map(|e| e.path()) {
                if is_symlink(&path) && symlink_belongs_to_ws(&path, &root) {
                    paths.push(path);
                }
            }
        }
    }
    paths
}

pub fn remove_workspace_link(home: &AetherHome, ws_id: &str) {
    let target_root = ws_root(home, ws_id);
    let mut dirs = vec![internal_links_dir(home)];
    if let Some(ext) = external_shortcuts_dir(home) {
        dirs.push(ext);
    }
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_symlink(&path) && symlink_belongs_to_ws(&path, &target_root) {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

pub fn find_workspace_shortcut(home: &AetherHome, ws: &WorkspaceRecord) -> Option<PathBuf> {
    let work_target = home.workspaces_dir().join(&ws.ws_id).join("work");
    let mut dirs = Vec::new();
    if let Some(ext) = external_shortcuts_dir(home) {
        dirs.push(ext);
    }
    dirs.push(internal_links_dir(home));

    for dir in dirs {
        for name in candidate_names(ws) {
            let candidate = dir.join(name);
            if is_symlink(&candidate) && symlink_points_to(&candidate, &work_target) {
                return Some(candidate);
            }
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if is_symlink(&path) && symlink_points_to(&path, &work_target) {
                    return Some(path);
                }
            }
        }
    }
    None
}

pub fn reconcile_all_links(
    home: &AetherHome,
    workspaces: &[WorkspaceRecord],
) -> (usize, Option<PathBuf>) {
    let workspaces_root = home.workspaces_dir();
    let mut active_ids = std::collections::HashSet::new();
    let mut synced = 0usize;

    for ws in workspaces {
        if ws.state == "active" && home.workspaces_dir().join(&ws.ws_id).join("work").exists() {
            active_ids.insert(ws.ws_id.clone());
            if sync_workspace_link(home, ws).is_some() {
                synced += 1;
            }
        }
    }

    // Also reconcile links for workspaces missing from the passed slice when their
    // parent dir exists on disk, and prune dangling links into `<home>/workspaces`.
    let mut dirs = vec![internal_links_dir(home)];
    if let Some(ext) = external_shortcuts_dir(home) {
        dirs.push(ext);
    }
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_symlink(&path) {
                continue;
            }
            let Ok(dest) = fs::read_link(&path) else {
                continue;
            };
            let abs_dest = if dest.is_absolute() {
                dest
            } else {
                dir.join(dest)
            };
            if !abs_dest.starts_with(&workspaces_root) {
                continue;
            }
            let belongs_to_live = active_ids.iter().any(|id| {
                let root = workspaces_root.join(id);
                abs_dest == root || abs_dest.starts_with(&root)
            });
            let target_alive = path.exists()
                && workspaces
                    .iter()
                    .any(|w| w.state == "active" && symlink_points_to(&path, &workspaces_root.join(&w.ws_id).join("work")));
            if !belongs_to_live || !target_alive {
                let _ = fs::remove_file(&path);
            }
        }
    }

    (synced, external_shortcuts_dir(home))
}
