use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use aetherfs_apfs::{fsync_dir, remove_tree_force, try_operation_lock};
use aetherfs_cas::{JournalEntry, JournalOp, JournalPhase, WorkspaceRecord};

use crate::delivery::commits_ahead_count;
use crate::git_util::{discover_git_repos, git_command, random_hex, run_git, safe_join_rel};
use crate::project::normalize_repo_rel_path;
use crate::types::{
    DeleteProjectResult, DeleteWorkspacePreflight, DeleteWorkspaceResult, WorkspacePaths,
};
use crate::{WorkspaceError, WorkspaceManager};

const PREFLIGHT_FILE_LIMIT: usize = 50;

fn workspace_busy_error(ws_id: &str) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code: "WORKSPACE_BUSY",
        message: format!("Workspace '{ws_id}' is in use by a running session or operation"),
        recovery: "Wait until the running agent or workspace operation finishes, then retry".into(),
        next_command: None,
    }
}

fn is_safe_id(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl WorkspaceManager {
    fn workspace_view_paths(&self, ws_id: &str) -> Result<Vec<PathBuf>, WorkspaceError> {
        let known_ids: Vec<String> = self
            .store
            .db()
            .list_workspaces()?
            .into_iter()
            .map(|w| w.ws_id)
            .filter(|id| id != ws_id)
            .collect();
        let mut out = Vec::new();
        let prefix = format!("{ws_id}-");
        for item in fs::read_dir(self.home().views_dir())?.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if !name.starts_with(&prefix) {
                continue;
            }
            let belongs_to_other = known_ids.iter().any(|other| {
                other.len() > ws_id.len()
                    && name.starts_with(&format!("{other}-"))
                    && is_safe_id(other)
            });
            if !belongs_to_other {
                out.push(item.path());
            }
        }
        Ok(out)
    }

    fn unsaved_changes_summary(
        &self,
        ws: &WorkspaceRecord,
        paths: &WorkspacePaths,
    ) -> Result<Vec<String>, WorkspaceError> {
        let mut reasons = Vec::new();
        let bound = self.store.db().list_workspace_repos(&ws.ws_id)?;
        let origin_hint = if ws.origin_path.is_empty() {
            None
        } else {
            Some(std::path::Path::new(&ws.origin_path))
        };

        let mut repos: BTreeMap<String, String> = BTreeMap::new();
        for b in &bound {
            repos.insert(b.rel_path.clone(), b.base_commit.clone());
        }
        if paths.work.join(".git").exists() {
            repos.entry(".".to_string()).or_insert_with(|| {
                ws.base_commit.clone().unwrap_or_default()
            });
        }
        for detected in discover_git_repos(&paths.work, origin_hint) {
            if let Ok(rel) = normalize_repo_rel_path(&detected.rel_path, true) {
                repos.entry(rel.clone()).or_insert_with(|| {
                    if rel == "." {
                        ws.base_commit.clone().unwrap_or_default()
                    } else {
                        String::new()
                    }
                });
            }
        }

        let mut frozen_commits: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for d in self.store.db().list_deliveries(Some(&ws.ws_id))? {
            for r in self.store.db().list_delivery_repos(&d.delivery_id)? {
                let set = frozen_commits.entry(r.rel_path).or_default();
                if !r.head_commit.is_empty() {
                    set.insert(r.head_commit);
                }
                if !r.candidate_commit.is_empty() {
                    set.insert(r.candidate_commit);
                }
            }
        }
        let empty_set = BTreeSet::new();

        for (rel, base_commit) in &repos {
            let repo_dir = match safe_join_rel(&paths.work, rel) {
                Ok(p) => p,
                Err(_) => continue,
            };
            if !repo_dir.join(".git").is_dir() {
                continue;
            }
            let label = if rel == "." { "root repo" } else { rel.as_str() };
            let status = run_git(&repo_dir, &["status", "--porcelain"])?;
            let changed: Vec<&str> = status
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(4)
                .collect();
            if !changed.is_empty() {
                reasons.push(format!(
                    "{label} has uncommitted files ({})",
                    changed.join(", ")
                ));
            }

            let Ok(head) = run_git(&repo_dir, &["rev-parse", "HEAD"]) else {
                continue;
            };
            let head = head.trim().to_string();
            let ahead = if base_commit.is_empty() {
                commits_ahead_count(&repo_dir, "", &head).unwrap_or(0)
            } else if !base_commit.is_empty()
                && crate::git_util::git_success(
                    &repo_dir,
                    &["cat-file", "-e", &format!("{base_commit}^{{commit}}")],
                )
            {
                commits_ahead_count(&repo_dir, base_commit, &head).unwrap_or(0)
            } else if head != *base_commit {
                1
            } else {
                0
            };
            if ahead > 0 {
                let frozen = frozen_commits.get(rel).unwrap_or(&empty_set);
                if !frozen.contains(&head) {
                    reasons.push(format!(
                        "{label} has {ahead} commit(s) ahead of base not frozen in a delivery"
                    ));
                }
            }
        }

        for file in self.list_deliverable_files(&ws.ws_id)? {
            if !file.published {
                reasons.push(format!(
                    "unpublished deliverable {}/{}",
                    file.source_dir, file.rel_path
                ));
            }
        }
        Ok(reasons)
    }

    pub fn workspace_delete_preflight(
        &self,
        ws_id: &str,
    ) -> Result<DeleteWorkspacePreflight, WorkspaceError> {
        let ws = self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;
        let lock_file = self.home().workspaces_dir().join(format!(".{ws_id}.lock"));

        let mut busy = false;
        if paths.root.is_dir() {
            match try_operation_lock(&lock_file, true) {
                Ok(lock) => drop(lock),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => busy = true,
                Err(err) => return Err(WorkspaceError::Io(err)),
            }
        }

        let mut dirty_repos = Vec::new();
        let mut unsaved_files = Vec::new();
        let mut unsaved_file_total = 0usize;
        let mut unfrozen_commits = Vec::new();
        let mut unpublished_files = Vec::new();

        if ws.state == "active" && paths.work.exists() {
            let bound = self.store.db().list_workspace_repos(&ws.ws_id)?;
            let origin_hint = if ws.origin_path.is_empty() {
                None
            } else {
                Some(std::path::Path::new(&ws.origin_path))
            };

            let mut repos: BTreeMap<String, String> = BTreeMap::new();
            for repo in &bound {
                repos.insert(repo.rel_path.clone(), repo.base_commit.clone());
            }
            if paths.work.join(".git").exists() {
                repos
                    .entry(".".to_string())
                    .or_insert_with(|| ws.base_commit.clone().unwrap_or_default());
            }
            for detected in discover_git_repos(&paths.work, origin_hint) {
                if let Ok(rel) = normalize_repo_rel_path(&detected.rel_path, true) {
                    repos.entry(rel.clone()).or_insert_with(|| {
                        if rel == "." {
                            ws.base_commit.clone().unwrap_or_default()
                        } else {
                            String::new()
                        }
                    });
                }
            }

            let mut frozen_commits: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for delivery in self.store.db().list_deliveries(Some(&ws.ws_id))? {
                for repo in self.store.db().list_delivery_repos(&delivery.delivery_id)? {
                    let set = frozen_commits.entry(repo.rel_path).or_default();
                    if !repo.head_commit.is_empty() {
                        set.insert(repo.head_commit);
                    }
                    if !repo.candidate_commit.is_empty() {
                        set.insert(repo.candidate_commit);
                    }
                }
            }
            let empty_set = BTreeSet::new();
            let mut dirty_repo_set = BTreeSet::new();

            for (rel, base_commit) in &repos {
                let Ok(repo_dir) = safe_join_rel(&paths.work, rel) else {
                    continue;
                };
                if !repo_dir.join(".git").exists() {
                    continue;
                }
                let label = if rel == "." { "root repo" } else { rel.as_str() };

                let status = git_command(&repo_dir)
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .args(["status", "--porcelain=v1", "-z"])
                    .output();
                if let Some(output) = status.ok().filter(|out| out.status.success()) {
                    let tokens: Vec<&[u8]> = output
                        .stdout
                        .split(|byte| *byte == 0)
                        .filter(|token| !token.is_empty())
                        .collect();
                    let mut idx = 0usize;
                    let mut repo_has_changes = false;
                    while idx < tokens.len() {
                        let entry = tokens[idx];
                        idx += 1;
                        if entry.len() < 4 {
                            continue;
                        }
                        let x = entry[0] as char;
                        let y = entry[1] as char;
                        if x == 'R' || y == 'R' || x == 'C' || y == 'C' {
                            idx += 1;
                        }
                        let file_rel = String::from_utf8_lossy(&entry[3..]).into_owned();
                        let full_path = if rel == "." {
                            file_rel
                        } else {
                            format!("{rel}/{file_rel}")
                        };
                        repo_has_changes = true;
                        unsaved_file_total += 1;
                        if unsaved_files.len() < PREFLIGHT_FILE_LIMIT {
                            unsaved_files.push(full_path);
                        }
                    }
                    if repo_has_changes {
                        dirty_repo_set.insert(label.to_string());
                    }
                }

                if let Ok(head) = run_git(&repo_dir, &["rev-parse", "HEAD"]) {
                    let head = head.trim().to_string();
                    let ahead = if base_commit.is_empty() {
                        commits_ahead_count(&repo_dir, "", &head).unwrap_or(0)
                    } else if crate::git_util::git_success(
                        &repo_dir,
                        &["cat-file", "-e", &format!("{base_commit}^{{commit}}")],
                    ) {
                        commits_ahead_count(&repo_dir, base_commit, &head).unwrap_or(0)
                    } else if head != *base_commit {
                        1
                    } else {
                        0
                    };
                    if ahead > 0 {
                        let frozen = frozen_commits.get(rel).unwrap_or(&empty_set);
                        if !frozen.contains(&head) {
                            unfrozen_commits.push(format!("{label} (+{ahead})"));
                            dirty_repo_set.insert(label.to_string());
                        }
                    }
                }
            }
            dirty_repos = dirty_repo_set.into_iter().collect();

            for file in self.list_deliverable_files(&ws.ws_id)? {
                if !file.published {
                    unpublished_files.push(format!("{}/{}", file.source_dir, file.rel_path));
                }
            }
        }

        let snapshot_count = self
            .store
            .db()
            .list_snapshots_for_workspace(ws_id)?
            .len();
        let delivery_count = self
            .store
            .db()
            .list_delivery_ids_for_workspace(ws_id)?
            .len();

        let has_unsaved = !dirty_repos.is_empty()
            || !unsaved_files.is_empty()
            || !unfrozen_commits.is_empty()
            || !unpublished_files.is_empty();
        let blocked_reason = if busy {
            Some("WORKSPACE_BUSY".to_string())
        } else if has_unsaved {
            Some("WORKSPACE_HAS_UNSAVED_CHANGES".to_string())
        } else {
            None
        };
        let origin_path = if ws.origin_path.is_empty() {
            None
        } else {
            Some(ws.origin_path.clone())
        };

        Ok(DeleteWorkspacePreflight {
            ws_id: ws.ws_id,
            name: ws.name,
            state: ws.state,
            origin_path,
            can_delete_directly: !busy && !has_unsaved,
            requires_force: !busy && has_unsaved,
            busy,
            blocked_reason,
            dirty_repos,
            unsaved_files,
            unsaved_file_total,
            unfrozen_commits,
            unpublished_files,
            will_delete_snapshots: snapshot_count > 0,
            will_delete_deliveries: delivery_count > 0,
            snapshot_count,
            delivery_count,
            source_untouched: true,
        })
    }

    fn unsaved_refusal(&self, ws: &WorkspaceRecord, reasons: &[String]) -> WorkspaceError {
        let summary = if reasons.len() > 6 {
            format!("{}; ... (+{} more)", reasons[..6].join("; "), reasons.len() - 6)
        } else {
            reasons.join("; ")
        };
        WorkspaceError::PolicyRefusal {
            code: "WORKSPACE_HAS_UNSAVED_CHANGES",
            message: format!("Workspace '{}' has unsaved changes ({summary})", ws.name),
            recovery: "Create a checkpoint/delivery first, or re-run with --force to permanently delete this workspace copy (original repos are never touched).".into(),
            next_command: Some(format!("afs remove --ws {} --force", ws.ws_id)),
        }
    }

    pub fn workspace_delete(
        &self,
        ws_id: &str,
        force: bool,
    ) -> Result<DeleteWorkspaceResult, WorkspaceError> {
        self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;
        let home = self.home().clone();
        let lock_file = home.workspaces_dir().join(format!(".{ws_id}.lock"));

        let guard = if paths.root.is_dir() {
            self.workspace_guard(ws_id, true)?
        } else {
            let maintenance = home.maintenance_guard(false)?;
            let lease = try_operation_lock(&lock_file, true).map_err(|e| {
                if e.kind() == std::io::ErrorKind::WouldBlock {
                    workspace_busy_error(ws_id)
                } else {
                    WorkspaceError::Io(e)
                }
            })?;
            (maintenance, lease)
        };

        let ws = self.get_workspace(ws_id)?;
        if !force && ws.state == "active" && paths.work.exists() {
            let reasons = self.unsaved_changes_summary(&ws, &paths)?;
            if !reasons.is_empty() {
                drop(guard);
                return Err(self.unsaved_refusal(&ws, &reasons));
            }
        }

        let delivery_ids = self.store.db().list_delivery_ids_for_workspace(ws_id)?;
        let view_paths = self.workspace_view_paths(ws_id)?;
        let journals = self.store.journals()?;
        let op_id = format!("del-ws-{ws_id}-{}", random_hex(4));
        let q_path = home
            .quarantine_dir()
            .join(format!("del-ws-{ws_id}-{}", random_hex(4)));

        let mut journal = JournalEntry::new(JournalOp::DeleteWorkspace, &op_id);
        journal.target_path = Some(paths.root.clone());
        journal.db_table = Some("workspaces".to_string());
        journal.db_row_id = Some(ws_id.to_string());
        journal.detail = serde_json::to_string(&delivery_ids).ok();
        journals.write(&mut journal)?;

        let moved = if paths.root.symlink_metadata().is_ok() {
            fs::create_dir_all(home.quarantine_dir())?;
            fs::rename(&paths.root, &q_path)?;
            true
        } else {
            false
        };
        journal.quarantine_path = Some(q_path.clone());
        journal.phase = JournalPhase::Prepared;
        journals.write(&mut journal)?;
        fsync_dir(&home.workspaces_dir())?;
        fsync_dir(&home.quarantine_dir())?;

        if let Err(err) = self.store.db().delete_workspace(ws_id) {
            if moved && q_path.symlink_metadata().is_ok() {
                let _ = fs::rename(&q_path, &paths.root);
            }
            journal.phase = JournalPhase::RolledBack;
            let _ = journals.write(&mut journal);
            drop(guard);
            return Err(err.into());
        }

        journal.phase = JournalPhase::Committed;
        journals.write(&mut journal)?;

        remove_tree_force(&q_path)?;
        if home.quarantine_dir().exists() {
            fsync_dir(&home.quarantine_dir())?;
        }

        for delivery_id in &delivery_ids {
            if is_safe_id(delivery_id) {
                remove_tree_force(&home.delivery_dir(delivery_id))?;
            }
        }
        if home.deliveries_dir().exists() {
            fsync_dir(&home.deliveries_dir())?;
        }

        let mut removed_views = 0usize;
        for view_path in &view_paths {
            if view_path.symlink_metadata().is_ok() {
                remove_tree_force(view_path)?;
                removed_views += 1;
            }
        }
        if home.views_dir().exists() {
            fsync_dir(&home.views_dir())?;
        }

        journal.phase = JournalPhase::Completed;
        journals.write(&mut journal)?;
        crate::links::remove_workspace_link(&home, &ws_id);
        drop(guard);
        let _ = fs::remove_file(&lock_file);

        Ok(DeleteWorkspaceResult {
            ws_id: ws_id.to_string(),
            name: ws.name,
            removed_dir: moved,
            removed_views,
            removed_deliveries: delivery_ids.len(),
        })
    }

    pub fn project_delete(
        &self,
        project_id: &str,
        delete_workspaces: bool,
        force: bool,
    ) -> Result<DeleteProjectResult, WorkspaceError> {
        let detail = self.project_show(project_id)?;
        let mut deleted_workspaces = Vec::new();

        if delete_workspaces {
            for child in &detail.workspaces {
                let paths = self.workspace_paths(&child.ws_id)?;
                if !force && child.state == "active" && paths.work.exists() {
                    let reasons = self.unsaved_changes_summary(child, &paths)?;
                    if !reasons.is_empty() {
                        return Err(self.unsaved_refusal(child, &reasons));
                    }
                }
                if paths.root.is_dir() {
                    match self.workspace_guard(&child.ws_id, true) {
                        Ok(g) => drop(g),
                        Err(e) => return Err(e),
                    }
                }
            }
            for child in &detail.workspaces {
                self.workspace_delete(&child.ws_id, force)?;
                deleted_workspaces.push(child.ws_id.clone());
            }
        }

        let detached_workspaces = self.store.db().delete_project(project_id)?;
        Ok(DeleteProjectResult {
            project_id: project_id.to_string(),
            name: detail.project.name,
            detached_workspaces,
            deleted_workspaces,
        })
    }
}
