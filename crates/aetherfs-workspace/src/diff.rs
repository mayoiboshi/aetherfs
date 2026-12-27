use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aetherfs_apfs::remove_tree_force;
use similar::{ChangeTag, TextDiff};
use walkdir::WalkDir;

use crate::WorkspaceError;
use crate::WorkspaceManager;
use crate::git_util::random_hex;
use crate::types::{DiffFileChange, DiffHunk, DiffKind, DiffReport};

const MAX_TEXT_DIFF_BYTES: u64 = 1024 * 1024;

struct DiffItem {
    kind: String,
    mode: i64,
    size: u64,
    symlink_target: Option<String>,
    // Content equality and the storage address differ for env references.
    known_hash: Option<String>,
    blob_ref: Option<String>,
    path: Option<PathBuf>,
    preloaded: Option<Vec<u8>>,
}

impl DiffItem {
    fn read_bytes(&self, mgr: &WorkspaceManager) -> Result<Vec<u8>, WorkspaceError> {
        if let Some(bytes) = &self.preloaded {
            Ok(bytes.clone())
        } else if let Some(p) = &self.path {
            fs::read(p).map_err(|e| WorkspaceError::Io(std::io::Error::new(e.kind(), format!("read_bytes {}: {e}", p.display()))))
        } else if let Some(h) = &self.blob_ref {
            Ok(mgr.store.read_blob_bytes(h)?)
        } else {
            Ok(Vec::new())
        }
    }
}

fn load_snapshot_items(
    mgr: &WorkspaceManager,
    snap_id: &str,
) -> Result<BTreeMap<(String, String), DiffItem>, WorkspaceError> {
    let snap = mgr.store.db().get_snapshot(snap_id)?.ok_or_else(|| {
        WorkspaceError::NotFound(format!("snapshot `{snap_id}` not found"))
    })?;
    let mut map = BTreeMap::new();
    for e in mgr.store.db().list_snapshot_entries(&snap.snap_id, None)? {
        let known_hash = match e.blob_hash.clone() {
            Some(h) if h.starts_with("env:") => {
                let (id, path) = aetherfs_cas::parse_env_blob_ref(&h)
                    .ok_or_else(|| WorkspaceError::UsageError("invalid env reference".into()))?;
                Some(mgr.store.verify_env_file(&id, &path)?)
            }
            other => other,
        };
        map.insert(
            (e.scope, e.rel_path),
            DiffItem {
                kind: e.kind,
                mode: e.mode,
                size: e.size_bytes.max(0) as u64,
                symlink_target: e.symlink_target,
                known_hash,
                blob_ref: e.blob_hash,
                path: None,
                preloaded: None,
            },
        );
    }
    Ok(map)
}

fn scan_tree_into(
    map: &mut BTreeMap<(String, String), DiffItem>,
    scope: &str,
    base_dir: &Path,
    skip_scratch: bool,
) -> Result<(), WorkspaceError> {
    if !base_dir.exists() {
        return Ok(());
    }
    let walker = WalkDir::new(base_dir).follow_links(false).into_iter();
    let filtered = walker.filter_entry(|e| {
        if e.depth() == 0 {
            return true;
        }
        let rel = match e.path().strip_prefix(base_dir) {
            Ok(r) => r.to_string_lossy().replace('\\', "/"),
            Err(_) => return false,
        };
        if scope == "work" {
            if e.file_name() == ".git"
                || rel == ".git"
                || rel.starts_with(".git/")
                || (skip_scratch && e.depth() == 1 && e.file_name() == "scratch")
            {
                return false;
            }
        }
        true
    });
    for item in filtered {
        let entry = item.map_err(|err| {
            WorkspaceError::Io(
                err.into_io_error()
                    .unwrap_or_else(|| std::io::Error::other("walkdir error")),
            )
        })?;
        if entry.depth() == 0 {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(base_dir)
            .map_err(|_| WorkspaceError::UsageError("strip_prefix failed".into()))?
            .to_string_lossy()
            .replace('\\', "/");
        let meta = fs::symlink_metadata(entry.path()).map_err(|e| WorkspaceError::Io(std::io::Error::new(e.kind(), format!("symlink_metadata {}: {e}", entry.path().display()))))?;
        let mode = meta.permissions().mode() & 0o7777;
        let kind = if meta.file_type().is_symlink() {
            "symlink"
        } else if meta.is_file() {
            "file"
        } else {
            "dir"
        };
        let symlink_target = if kind == "symlink" {
            fs::read_link(entry.path())
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
        } else {
            None
        };
        let diff_item = DiffItem {
            kind: kind.to_string(),
            mode: mode as i64,
            size: meta.len(),
            symlink_target,
            known_hash: None,
            blob_ref: None,
            path: Some(entry.path().to_path_buf()),
            preloaded: None,
        };
        map.insert((scope.to_string(), rel), diff_item);
    }
    Ok(())
}

impl WorkspaceManager {
    /// Computes diff between snapshots, snapshot..live, or `base_commit..live` fallback.
    pub fn diff(
        &self,
        ws_id: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<DiffReport, WorkspaceError> {
        let ws = self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;

        let (to_map, to_label) = match to.unwrap_or("live") {
            "live" => {
                let mut m = BTreeMap::new();
                scan_tree_into(&mut m, "work", &paths.work, self.managed_scratch(ws_id, &paths.work)?)?;
                scan_tree_into(&mut m, "outputs", &paths.outputs, false)?;
                (m, "live".to_string())
            }
            snap_id => (load_snapshot_items(self, snap_id)?, snap_id.to_string()),
        };

        let (from_map, from_label) = if let Some(from_ref) = from {
            (load_snapshot_items(self, from_ref)?, from_ref.to_string())
        } else {
            self.default_baseline_items(&ws, &paths.work)?
        };

        let all_keys: Vec<(String, String)> = from_map
            .keys()
            .chain(to_map.keys())
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let mut files = Vec::new();
        let mut patch = String::new();
        let mut added_files = 0usize;
        let mut removed_files = 0usize;
        let mut modified_files = 0usize;
        let mut total_added_lines = 0usize;
        let mut total_removed_lines = 0usize;

        for (scope, rel_path) in all_keys {
            let old = from_map.get(&(scope.clone(), rel_path.clone()));
            let new = to_map.get(&(scope.clone(), rel_path.clone()));

            if old.map(|o| o.kind.as_str()) == Some("dir")
                && new.map(|n| n.kind.as_str()) == Some("dir")
            {
                continue;
            }

            let (kind, old_bytes, new_bytes): (DiffKind, Vec<u8>, Vec<u8>) = match (old, new) {
                (None, Some(n)) => {
                    if n.kind == "dir" {
                        continue;
                    }
                    added_files += 1;
                    (
                        DiffKind::Added,
                        Vec::new(),
                        if n.kind == "symlink" {
                            n.symlink_target.clone().unwrap_or_default().into_bytes()
                        } else {
                            n.read_bytes(self)?
                        },
                    )
                }
                (Some(o), None) => {
                    if o.kind == "dir" {
                        continue;
                    }
                    removed_files += 1;
                    (
                        DiffKind::Removed,
                        if o.kind == "symlink" {
                            o.symlink_target.clone().unwrap_or_default().into_bytes()
                        } else {
                            o.read_bytes(self)?
                        },
                        Vec::new(),
                    )
                }
                (Some(o), Some(n)) => {
                    if o.kind != n.kind {
                        modified_files += 1;
                        (DiffKind::TypeChanged, o.read_bytes(self)?, n.read_bytes(self)?)
                    } else if n.kind == "dir" {
                        continue;
                    } else if n.kind == "symlink" {
                        if o.symlink_target == n.symlink_target {
                            continue;
                        }
                        modified_files += 1;
                        (
                            DiffKind::Modified,
                            o.symlink_target.clone().unwrap_or_default().into_bytes(),
                            n.symlink_target.clone().unwrap_or_default().into_bytes(),
                        )
                    } else {
                        if o.mode == n.mode && o.known_hash.is_some() && o.known_hash == n.known_hash {
                            continue;
                        }
                        let ob = o.read_bytes(self)?;
                        let nb = n.read_bytes(self)?;
                        if ob == nb && o.mode == n.mode {
                            continue;
                        }
                        modified_files += 1;
                        (DiffKind::Modified, ob, nb)
                    }
                }
                (None, None) => continue,
            };

            let old_size = old.map(|o| o.size).filter(|_| kind != DiffKind::Added);
            let new_size = new.map(|n| n.size).filter(|_| kind != DiffKind::Removed);
            let is_binary = is_binary_payload(&old_bytes)
                || is_binary_payload(&new_bytes)
                || old_bytes.len() as u64 > MAX_TEXT_DIFF_BYTES
                || new_bytes.len() as u64 > MAX_TEXT_DIFF_BYTES;

            let mut change = DiffFileChange {
                scope,
                rel_path: rel_path.clone(),
                kind,
                added_lines: 0,
                removed_lines: 0,
                binary: is_binary,
                old_size,
                new_size,
                old_hash: old.and_then(|o| o.known_hash.clone()),
                new_hash: new.and_then(|n| n.known_hash.clone()),
                hunks: Vec::new(),
            };

            if is_binary {
                if change.old_hash.is_none() && !old_bytes.is_empty() {
                    change.old_hash = Some(blake3::hash(&old_bytes).to_hex().to_string());
                }
                if change.new_hash.is_none() && !new_bytes.is_empty() {
                    change.new_hash = Some(blake3::hash(&new_bytes).to_hex().to_string());
                }
            } else if let (Ok(old_text), Ok(new_text)) =
                (std::str::from_utf8(&old_bytes), std::str::from_utf8(&new_bytes))
            {
                let (hunks, added, removed) = compute_text_hunks(old_text, new_text);
                change.added_lines = added;
                change.removed_lines = removed;
                total_added_lines += added;
                total_removed_lines += removed;
                for h in &hunks {
                    patch.push_str(&format!("--- a/{rel_path}\n+++ b/{rel_path}\n{}\n", h.header));
                    for line in &h.lines {
                        patch.push_str(line);
                        patch.push('\n');
                    }
                }
                change.hunks = hunks;
            }
            files.push(change);
        }

        Ok(DiffReport {
            ws_id: ws_id.to_string(),
            from: from_label,
            to: to_label,
            files,
            added_files,
            removed_files,
            modified_files,
            total_added_lines,
            total_removed_lines,
            patch,
        })
    }

    fn load_git_tree_items(
        &self,
        work_dir: &Path,
        commit: &str,
    ) -> Result<BTreeMap<(String, String), DiffItem>, WorkspaceError> {
        let tmp = self
            .home()
            .tmp_dir()
            .join(format!("git-diff-base-{}", random_hex(4)));
        fs::create_dir_all(&tmp)?;

        let result = (|| -> Result<BTreeMap<(String, String), DiffItem>, WorkspaceError> {
            let mut archive_child = Command::new("git")
                .current_dir(work_dir)
                .args(["archive", "--format=tar", commit])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| WorkspaceError::GitFailed(format!("spawn git archive: {e}")))?;

            let stdout = archive_child
                .stdout
                .take()
                .ok_or_else(|| WorkspaceError::GitFailed("missing git archive stdout".into()))?;
            let tar_status = Command::new("tar")
                .arg("-x")
                .arg("-f")
                .arg("-")
                .arg("-C")
                .arg(&tmp)
                .stdin(Stdio::from(stdout))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| WorkspaceError::GitFailed(format!("run tar: {e}")))?;
            let git_status = archive_child
                .wait()
                .map_err(|e| WorkspaceError::GitFailed(format!("wait git archive: {e}")))?;
            // bsdtar closes stdin once extraction finishes, so `git archive` may get SIGPIPE
            // while writing trailing tar zero blocks even though extraction succeeded.
            let git_ok = git_status.success() || git_status.signal() == Some(13);
            if !tar_status.success() || !git_ok {
                return Err(WorkspaceError::GitFailed(format!(
                    "git archive/tar failed for commit {commit}"
                )));
            }

            let mut map = BTreeMap::new();
            scan_tree_into(&mut map, "work", &tmp, false)?;
            for item in map.values_mut() {
                if item.kind != "dir" {
                    if let Some(ref p) = item.path {
                        item.preloaded = Some(fs::read(p)?);
                    }
                }
            }
            Ok(map)
        })();

        let _ = remove_tree_force(&tmp);
        result
    }

    /// Baseline map when `from` is omitted: fixed `workspace_repos.base_commit` (or `ws.base_commit`)
    /// across all bound repositories takes precedence; otherwise `head_snapshot_id` or empty.
    fn default_baseline_items(
        &self,
        ws: &aetherfs_cas::WorkspaceRecord,
        work_dir: &Path,
    ) -> Result<(BTreeMap<(String, String), DiffItem>, String), WorkspaceError> {
        let mut bound = self.store.db().list_workspace_repos(&ws.ws_id)?;
        if bound.is_empty() {
            if let (Some(base), true) = (ws.base_commit.as_deref().filter(|b| !b.is_empty()), work_dir.join(".git").exists()) {
                bound.push(aetherfs_cas::WorkspaceRepoRecord {
                    ws_id: ws.ws_id.clone(),
                    rel_path: ".".to_string(),
                    origin_path: ws.origin_path.clone(),
                    origin_git_dir: ws.origin_git_dir.clone(),
                    base_commit: base.to_string(),
                    base_ref: None,
                    inherited_local: false,
                    env_id: None,
                    created_at: String::new(),
                    updated_at: String::new(),
                });
            }
        }

        let has_any_base = bound.iter().any(|r| !r.base_commit.is_empty());
        if !has_any_base {
            if let Some(head) = ws.head_snapshot_id.as_deref() {
                return Ok((load_snapshot_items(self, head)?, head.to_string()));
            }
            return Ok((BTreeMap::new(), "empty".to_string()));
        }

        let mut merged: BTreeMap<(String, String), DiffItem> = BTreeMap::new();
        let mut labels = Vec::new();
        for r in &bound {
            if r.base_commit.is_empty() {
                continue;
            }
            let repo_dir = if r.rel_path == "." {
                work_dir.to_path_buf()
            } else {
                work_dir.join(&r.rel_path)
            };
            let archive_repo = if repo_dir.join(".git").exists() {
                repo_dir.clone()
            } else if !r.origin_path.is_empty() && Path::new(&r.origin_path).join(".git").exists() {
                PathBuf::from(&r.origin_path)
            } else {
                continue;
            };
            let items = self.load_git_tree_items(&archive_repo, &r.base_commit)?;
            for ((scope, rel), mut item) in items {
                let rel_to_work = if r.rel_path == "." {
                    rel
                } else {
                    format!("{}/{}", r.rel_path, rel)
                };
                merged.insert((scope, rel_to_work), {
                    item.preloaded = item.preloaded.take();
                    item
                });
            }
            if r.rel_path == "." {
                labels.push(format!("git:{}", r.base_commit));
            } else {
                labels.push(format!("git:{}:{}", r.rel_path, r.base_commit));
            }
        }
        let label = if labels.len() == 1 {
            labels.pop().unwrap_or_else(|| "git:base".into())
        } else {
            format!("git:base({})", labels.len())
        };
        Ok((merged, label))
    }
}

pub(crate) fn compute_text_hunks(
    old_text: &str,
    new_text: &str,
) -> (Vec<DiffHunk>, usize, usize) {
    let text_diff = TextDiff::from_lines(old_text, new_text);
    let mut added = 0usize;
    let mut removed = 0usize;
    for change_item in text_diff.iter_all_changes() {
        match change_item.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let mut hunks = Vec::new();
    for group in text_diff.grouped_ops(3) {
        if group.is_empty() {
            continue;
        }
        let first = &group[0];
        let last = &group[group.len() - 1];
        let old_start = first.old_range().start + 1;
        let new_start = first.new_range().start + 1;
        let old_lines = last.old_range().end - first.old_range().start;
        let new_lines = last.new_range().end - first.new_range().start;
        let header = format!("@@ -{old_start},{old_lines} +{new_start},{new_lines} @@");
        let mut lines = Vec::new();
        for op in &group {
            for c in text_diff.iter_changes(op) {
                let prefix = match c.tag() {
                    ChangeTag::Equal => ' ',
                    ChangeTag::Delete => '-',
                    ChangeTag::Insert => '+',
                };
                let val = c.value().trim_end_matches('\n');
                lines.push(format!("{prefix}{val}"));
            }
        }
        hunks.push(DiffHunk {
            header,
            old_start: old_start as u32,
            old_lines: old_lines as u32,
            new_start: new_start as u32,
            new_lines: new_lines as u32,
            lines,
        });
    }
    (hunks, added, removed)
}

fn is_binary_payload(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|&b| b == 0)
}
