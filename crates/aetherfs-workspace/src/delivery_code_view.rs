use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};
use aetherfs_apfs::{atomic_write_file, fsync_dir, remove_tree_force};
use crate::frozen_git::FrozenGit;

use crate::code_view::{is_ignored_component, language_for_path};
use crate::diff::compute_text_hunks;
use crate::git_util::{now_rfc3339, random_hex, safe_join_rel};
use crate::{
    CodeViewEntry, CodeViewFile, CodeViewRepoSummary, CodeViewTree, DeliveryDetail, MaterializedCodeView,
    WorkspaceError, WorkspaceManager,
};

const MAX_CODE_BYTES: usize = 1024 * 1024;

impl WorkspaceManager {
    /// Builds a frozen code view tree from the delivery's immutable checkpoint snapshot and frozen repo records.
    pub fn code_view_tree_for_delivery(
        &self,
        delivery_id: &str,
        changed_only: bool,
    ) -> Result<CodeViewTree, WorkspaceError> {
        let detail = self.delivery_show(delivery_id)?;
        let _lease = self.home().maintenance_guard(false)?;
        let git = FrozenGit::open(self, &detail)?;
        let entries_map = self.frozen_code_view_entries(&detail, &git)?;

        let mut repo_summaries: Vec<CodeViewRepoSummary> = Vec::new();
        for r in &detail.repos {
            let mut file_count = 0usize;
            let mut changed_count = 0usize;
            for (rel_work, e) in &entries_map {
                let rw = e.repo_rel.clone().unwrap_or_else(|| rel_work.clone());
                if !rel_belongs_to_repo(&rw, &r.rel_path) {
                    continue;
                }
                // Skip plain files belonging to a nested repo when counting the root repo summary.
                if r.rel_path == "."
                    && detail.repos.iter().any(|other| {
                        other.rel_path != "." && rel_belongs_to_repo(&rw, &other.rel_path)
                    })
                {
                    continue;
                }
                if e.change_status.as_deref() != Some("D") {
                    file_count += 1;
                }
                if e.change_status.is_some() {
                    changed_count += 1;
                }
            }
            let branch = Some(r.target_branch.clone());
            let head_short = short_oid(&r.candidate_commit);
            repo_summaries.push(CodeViewRepoSummary {
                rel_path: r.rel_path.clone(),
                branch,
                head_short,
                dirty: changed_count > 0,
                file_count,
                changed_count,
            });
        }
        repo_summaries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

        let unfiltered_files = entries_map.len();
        let changed_files = entries_map
            .values()
            .filter(|e| e.change_status.is_some())
            .count();
        let mut entries: Vec<CodeViewEntry> = entries_map.into_values().collect();
        if changed_only {
            entries.retain(|e| e.change_status.is_some());
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let total_files = entries.len();
        let root_kind = if detail.repos.iter().any(|r| r.rel_path == ".") {
            "single-git".to_string()
        } else if !detail.repos.is_empty() {
            "multi-repo".to_string()
        } else {
            "plain".to_string()
        };
        Ok(CodeViewTree {
            ws_id: detail.delivery.ws_id.clone(),
            root_kind,
            unfiltered_files,
            total_files,
            changed_files,
            repos: repo_summaries,
            entries,
        })
    }

    fn frozen_code_view_entries(
        &self,
        detail: &DeliveryDetail,
        git: &FrozenGit,
    ) -> Result<BTreeMap<String, CodeViewEntry>, WorkspaceError> {
        let mut map = BTreeMap::new();
        if detail.repos.is_empty() {
            for entry in self.store.db().list_snapshot_entries(&detail.delivery.snapshot_id, Some("work"))? {
                if entry.kind != "file" || is_ignored_component(Path::new(&entry.rel_path), false) {
                    continue;
                }
                let path = entry.rel_path;
                map.insert(path.clone(), CodeViewEntry {
                    language: language_for_path(&path),
                    path: path.clone(), repo_rel: Some(path), branch: None,
                    size_bytes: entry.size_bytes.max(0) as u64, change_status: None,
                });
            }
            return Ok(map);
        }
        for (work_path, file) in &git.files {
            let path = frozen_view_path(work_path, &detail.repos);
            if map.contains_key(&path) {
                return Err(WorkspaceError::UsageError(format!("ambiguous projection {path}")));
            }
            map.insert(path.clone(), CodeViewEntry {
                language: language_for_path(&path),
                path, repo_rel: Some(work_path.clone()),
                branch: Some(detail.repos[file.repo].target_branch.clone()),
                size_bytes: file.after.as_ref().map_or(0, |b| b.size),
                change_status: file.status(),
            });
        }
        Ok(map)
    }


    /// File membership and bytes are both derived from the commit chosen at freeze time.
    pub fn code_view_file_for_delivery(
        &self,
        delivery_id: &str,
        view_path: &str,
    ) -> Result<CodeViewFile, WorkspaceError> {
        let detail = self.delivery_show(delivery_id)?;
        validate_view_path(view_path)?;

        let _lease = self.home().maintenance_guard(false)?;
        let git = FrozenGit::open(self, &detail)?;
        let mut map = self.frozen_code_view_entries(&detail, &git)?;
        let entry = map.remove(view_path)
            .ok_or_else(|| WorkspaceError::NotFound(format!("not in frozen tree: {view_path}")))?;
        let rel_to_work = entry.repo_rel.unwrap_or_else(|| view_path.to_owned());
        let change_status = entry.change_status;
        let size_bytes = entry.size_bytes;
        let (current, baseline_bytes) = if let Some(file) = git.files.get(&rel_to_work) {
            let bytes = git.bytes(file, false)?;
            let before = if change_status.is_none() { bytes.clone() } else { git.bytes(file, true)? };
            (bytes, before)
        } else {
            let hash = self.store.db().get_snapshot_entry(&detail.delivery.snapshot_id, "work", &rel_to_work)?
                .and_then(|e| e.blob_hash)
                .ok_or_else(|| WorkspaceError::NotFound(rel_to_work.clone()))?;
            (Some(self.store.read_blob_bytes(&hash)?), None)
        };
        let exists = current.is_some();
        let raw_live = current.unwrap_or_default();

        let mut truncated = false;
        let mut display_bytes = raw_live.clone();
        if display_bytes.len() > MAX_CODE_BYTES {
            display_bytes.truncate(MAX_CODE_BYTES);
            truncated = true;
        }
        let is_binary = display_bytes.iter().take(8192).any(|b| *b == 0)
            || std::str::from_utf8(&display_bytes).is_err();
        let content = if exists && !is_binary {
            Some(String::from_utf8_lossy(&display_bytes).into_owned())
        } else {
            None
        };
        let line_count = content
            .as_deref()
            .map(|t| if t.is_empty() { 0 } else { t.lines().count() })
            .unwrap_or(0);

        let mut diff_hunks = None;
        let mut added_lines = 0usize;
        let mut removed_lines = 0usize;
        if !is_binary {
            let old_str = baseline_bytes
                .as_deref()
                .and_then(|b| std::str::from_utf8(b).ok())
                .unwrap_or("");
            let new_str = if exists {
                std::str::from_utf8(&raw_live).unwrap_or("")
            } else {
                ""
            };
            if change_status.is_some() || old_str != new_str {
                let (hunks, a, rm) = compute_text_hunks(old_str, new_str);
                diff_hunks = Some(hunks);
                added_lines = a;
                removed_lines = rm;
            } else {
                diff_hunks = Some(Vec::new());
            }
        }

        Ok(CodeViewFile {
            path: view_path.to_string(),
            abs_path: format!("delivery://{}/{}", detail.delivery.delivery_id, rel_to_work),
            repo_rel: Some(rel_to_work),
            branch: entry.branch,
            change_status,
            language: entry.language,
            size_bytes,
            is_binary,
            truncated,
            line_count,
            content,
            diff_hunks,
            added_lines,
            removed_lines,
        })
    }

    /// Materializes a frozen read-only APFS clone code view (`0o444`) for a delivery.
    pub fn materialize_code_view_for_delivery(
        &self,
        delivery_id: &str,
    ) -> Result<MaterializedCodeView, WorkspaceError> {
        let detail = self.delivery_show(delivery_id)?;
        let ws_id = detail.delivery.ws_id.clone();
        let _lease = self.home().maintenance_guard(false)?;
        let git = FrozenGit::open(self, &detail)?;
        let entries = self.frozen_code_view_entries(&detail, &git)?;
        let home = self.store.home();
        let final_dir = home
            .views_dir()
            .join(format!("{ws_id}-delivery-{delivery_id}-code"));
        let stage = home
            .tmp_dir()
            .join(format!("delivery-code-view-{}-{}", delivery_id, random_hex(4)));
        fs::create_dir_all(&stage)?;

        let result = (|| -> Result<usize, WorkspaceError> {
            let mut file_count = 0usize;
            let mut readers = BTreeMap::new();
            let mut dirs_to_chmod = Vec::new();
            for entry in entries.values() {
                if entry.change_status.as_deref() == Some("D") {
                    continue;
                }
                let rel = entry.repo_rel.as_deref().unwrap_or(&entry.path);
                let dst = safe_join_rel(&stage, &entry.path)?;
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                    dirs_to_chmod.push(parent.to_owned());
                }
                if let Some(file) = git.files.get(rel) {
                    let Some(blob) = &file.after else { continue };
                    if let std::collections::btree_map::Entry::Vacant(slot) = readers.entry(file.repo) {
                        slot.insert(git.reader(file.repo)?);
                    }
                    let mut output = fs::File::create_new(&dst)?;
                    readers.get_mut(&file.repo).unwrap().copy(blob, &mut output)?;
                    fs::set_permissions(&dst, fs::Permissions::from_mode(0o444))?;
                } else {
                    let hash = self.store.db().get_snapshot_entry(&detail.delivery.snapshot_id, "work", rel)?
                        .and_then(|e| e.blob_hash)
                        .ok_or_else(|| WorkspaceError::NotFound(rel.into()))?;
                    self.store.materialize_blob(&hash, &dst, 0o444)?;
                }
                file_count += 1;
            }
            for d in &dirs_to_chmod {
                fs::set_permissions(d, fs::Permissions::from_mode(0o755))?;
            }

            let marker = format!(
                "AetherFS read-only delivery code view\nws_id: {ws_id}\ndelivery_id: {delivery_id}\nsnapshot_id: {}\nfile_count: {file_count}\ncreated_at: {}\n",
                detail.delivery.snapshot_id,
                now_rfc3339()
            );
            atomic_write_file(&stage.join(".READONLY_CODE_VIEW"), marker.as_bytes())?;
            fs::set_permissions(
                stage.join(".READONLY_CODE_VIEW"),
                fs::Permissions::from_mode(0o444),
            )?;
            fs::set_permissions(&stage, fs::Permissions::from_mode(0o755))?;
            Ok(file_count)
        })();

        let file_count = match result {
            Ok(n) => n,
            Err(e) => {
                let _ = remove_tree_force(&stage);
                return Err(e);
            }
        };

        if fs::symlink_metadata(&final_dir).is_ok() {
            let q_path = home.quarantine_dir().join(format!(
                "delivery-code-view-old-{}-{}",
                delivery_id,
                random_hex(4)
            ));
            fs::create_dir_all(home.quarantine_dir())?;
            fs::rename(&final_dir, &q_path)?;
            remove_tree_force(&q_path)?;
        }
        fs::rename(&stage, &final_dir)?;
        fsync_dir(&home.views_dir())?;

        Ok(MaterializedCodeView {
            ws_id,
            path: final_dir,
            file_count,
        })
    }
}

fn short_oid(oid: &str) -> Option<String> {
    if oid.is_empty() {
        None
    } else {
        Some(oid[..oid.len().min(8)].to_string())
    }
}

fn rel_belongs_to_repo(rel_to_work: &str, repo_rel: &str) -> bool {
    if repo_rel == "." {
        return true;
    }
    rel_to_work.starts_with(&format!("{repo_rel}/"))
}

fn strip_repo_prefix(rel_to_work: &str, repo_rel: &str) -> String {
    if repo_rel == "." || repo_rel.is_empty() {
        return rel_to_work.to_string();
    }
    rel_to_work
        .strip_prefix(&format!("{repo_rel}/"))
        .unwrap_or(rel_to_work)
        .to_string()
}

fn frozen_view_path(rel_to_work: &str, repos: &[aetherfs_cas::DeliveryRepoRecord]) -> String {
    let owner = repos
        .iter()
        .filter(|r| r.rel_path != "." && rel_belongs_to_repo(rel_to_work, &r.rel_path))
        .max_by_key(|r| r.rel_path.len());
    match owner {
        Some(r) => {
            let prefix = r.rel_path.strip_prefix("repos/").unwrap_or(&r.rel_path);
            let rest = strip_repo_prefix(rel_to_work, &r.rel_path);
            format!("{prefix}/{rest}")
        }
        None => rel_to_work.to_string(),
    }
}

fn validate_view_path(view_path: &str) -> Result<(), WorkspaceError> {
    let rel = Path::new(view_path);
    if view_path.trim().is_empty()
        || rel.is_absolute()
        || rel.components().any(|c| match c {
            Component::Normal(name) => name == ".git",
            Component::CurDir => true,
            _ => true,
        })
    {
        return Err(WorkspaceError::PolicyRefusal {
            code: "PATH_ESCAPE",
            message: format!("invalid or escaping code_view path `{view_path}`"),
            recovery: "Pass a clean file path from `code_view_tree` entries".into(),
            next_command: None,
        });
    }
    Ok(())
}

