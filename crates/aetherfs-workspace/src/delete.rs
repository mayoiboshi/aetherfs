use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::os::unix::fs::PermissionsExt;
use walkdir::WalkDir;

use aetherfs_apfs::{fsync_dir, remove_tree_force, try_operation_lock};
use aetherfs_cas::{JournalEntry, JournalOp, JournalPhase};

use crate::retention::{check_refs, RepoImport};
use crate::RetentionRisk;
use crate::git_util::{discover_git_repos, git_command, random_hex, safe_join_rel};
use crate::project::normalize_repo_rel_path;
use crate::types::{
    DeleteProjectResult, DeleteWorkspacePreflight, DeleteWorkspaceResult,
};
use crate::{WorkspaceError, WorkspaceManager};

const PREFLIGHT_FILE_LIMIT: usize = 50;
mod history;
use history::Exports;

#[derive(serde::Serialize, serde::Deserialize)]
struct ImportBaseline {
    #[serde(default)]
    repositories: BTreeMap<String, RepoImport>,
    files: BTreeMap<String, String>,
    // Immutable dependency entries are already stored once in env_manifests.
    mount: Option<(String, String)>,
}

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

    // A checkpoint is owned by the workspace and will disappear along with it.
    // Always compare ordinary files to import, never to the latest checkpoint.
    fn ordinary_files(
        &self,
        ws_id: &str,
        skip_mount: Option<&Path>,
    ) -> Result<BTreeMap<String, String>, WorkspaceError> {
        let work = self.workspace_paths(ws_id)?.work;
        if !work.symlink_metadata()?.is_dir() {
            return Err(WorkspaceError::UsageError("invalid work directory".into()));
        }
        let mut files = BTreeMap::new();
        let repos = self.store.db().list_workspace_repos(ws_id)?;
        if repos.iter().any(|r| r.rel_path == ".") {
            return Ok(files);
        }
        let skip_scratch = self.managed_scratch(ws_id, &work)?;
        let walk = WalkDir::new(&work)
            .min_depth(1)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                let rel = e.path().strip_prefix(&work).unwrap();
                Some(rel) != skip_mount
                    && !(skip_scratch && rel == Path::new("scratch"))
                    && !repos.iter().any(|r| rel == Path::new(&r.rel_path))
            });
        for item in walk {
            let item = item.map_err(std::io::Error::other)?;
            let path = item.path();
            let rel = path.strip_prefix(&work).unwrap();
            let name = rel.to_str().ok_or_else(|| {
                WorkspaceError::UsageError(format!("unsupported filename: {}", rel.display()))
            })?;
            let meta = path.symlink_metadata()?;
            let mode = meta.permissions().mode() & 0o7777;
            let value = if meta.is_file() {
                if crate::health::is_ignored_fs_noise(item.file_name()) {
                    continue;
                }
                format!("file:{mode}:{}", aetherfs_cas::hash_file(path)?)
            } else if meta.is_symlink() {
                format!(
                    "link:{}",
                    blake3::hash(fs::read_link(path)?.as_os_str().as_encoded_bytes())
                )
            } else if meta.is_dir() {
                format!("dir:{mode}")
            } else {
                return Err(WorkspaceError::UsageError(format!(
                    "unsupported entry: {name}"
                )));
            };
            files.insert(name.to_owned(), value);
        }
        Ok(files)
    }

    pub(crate) fn record_import(
        &self,
        id: &str,
        source: Option<&str>,
    ) -> Result<(), WorkspaceError> {
        let files = if let Some(parent) = source {
            self.store.db().workspace_baseline(parent)?
        } else {
            // An unreadable import must not make later deletion look safe.
            let ws = self.get_workspace(id)?;
            let mount = if ws.mode != "git" {
                ws.env_id
                    .as_deref()
                    .map(|env| self.store.db().get_env_base(env))
                    .transpose()?
                    .flatten()
                    .map(|e| (e.mount_relpath, e.env_id))
            } else {
                None
            };
            let skip = mount.as_ref().map(|(p, _)| Path::new(p));
            match self.ordinary_files(id, skip) {
                Ok(mut files) => {
                    if let Some((path, _)) = &mount {
                        let meta = self
                            .workspace_paths(id)?
                            .work
                            .join(path)
                            .symlink_metadata()?;
                        files.insert(
                            path.clone(),
                            format!("dir:{}", meta.permissions().mode() & 0o7777),
                        );
                    }
                    let work = self.workspace_paths(id)?.work;
                    let mut repositories = BTreeMap::new();
                    for repo in self.store.db().list_workspace_repos(id)? {
                        let dir = safe_join_rel(&work, &repo.rel_path)?;
                        repositories.insert(repo.rel_path.clone(), RepoImport::capture(&dir, &repo)?);
                    }
                    Some(serde_json::to_string(&ImportBaseline { files, mount, repositories })?)
                }
                Err(_) => None,
            }
        };
        if let Some(files) = files {
            let managed = match source {
                Some(parent) => self.store.db().managed_artifacts(parent)?,
                None => self
                    .workspace_paths(id)?
                    .artifacts_dir
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            };
            self.store
                .db()
                .save_workspace_baseline(id, &files, managed)?;
        }
        Ok(())
    }

    pub(crate) fn record_added_repo(
        &self, repo: &aetherfs_cas::WorkspaceRepoRecord, dir: &Path,
    ) -> Result<(), WorkspaceError> {
        let db = self.store.db();
        let Some(old) = db.workspace_baseline(&repo.ws_id)? else { return Ok(()); };
        let mut baseline: ImportBaseline = serde_json::from_str(&old)?;
        // Never refresh another repository or the ordinary files to today's state.
        baseline.repositories.insert(repo.rel_path.clone(), RepoImport::capture(dir,repo)?);
        db.replace_import_manifest(&repo.ws_id, &old, &serde_json::to_string(&baseline)?)?;
        Ok(())
    }

    fn ordinary_changes(&self, id: &str, exports: &Exports) -> Result<Vec<String>, WorkspaceError> {
        let Some(baseline) = self.store.db().workspace_baseline(id)? else {
            return Ok(vec!["[missing import baseline]".into()]);
        };
        let ImportBaseline {
            files: mut old,
            mount,
            ..
        } = serde_json::from_str(&baseline)?;
        if let Some((path, env)) = mount {
            for (name, signature) in self.store.db().imported_env_files(&env)? {
                if !crate::health::is_ignored_fs_noise(
                    Path::new(&name).file_name().unwrap_or_default(),
                ) {
                    old.insert(format!("{path}/{name}"), signature);
                }
            }
        }
        let mut live = self.ordinary_files(id, None)?;
        for a in self.store.db().workspace_assets(id)? {
            let path = format!("inputs/{}",a.name);
            if fs::read_link(self.workspace_paths(id)?.work.join(&path)).ok().as_ref()==Some(&self.asset_path(&a)?) {
                live.remove(&path);
            }
        }
        let mut changes = Vec::new();
        for (name, sig) in live {
            let prior = old.remove(&name);
            if prior.as_ref() != Some(&sig) {
                if prior.is_none() && let Some(sub) = name.strip_prefix("artifacts/")
                    && sig.starts_with("file:") && exports.contains(sub, sig.rsplit(':').next().unwrap_or_default()) {
                    continue;
                }
                changes.push(name);
            }
        }
        changes.extend(old.into_keys());
        Ok(changes)
    }

    pub fn workspace_delete_preflight(
        &self,
        ws_id: &str,
    ) -> Result<DeleteWorkspacePreflight, WorkspaceError> {
        self.deletion_check(ws_id, false)
    }

    fn deletion_check(&self, ws_id: &str, locked: bool) -> Result<DeleteWorkspacePreflight, WorkspaceError> {
        let ws = self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;
        let lock_file = self.home().workspaces_dir().join(format!(".{ws_id}.lock"));

        let mut busy = false;
        if !locked && paths.root.is_dir() {
            match try_operation_lock(&lock_file, true) {
                Ok(lock) => drop(lock),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => busy = true,
                Err(err) => return Err(WorkspaceError::Io(err)),
            }
        }

        let mut risks = Vec::new();
        let mut dirty_repos = Vec::new();
        let mut unsaved_files = Vec::new();
        let mut unsaved_file_total = 0usize;
        let mut unfrozen_commits = Vec::new();
        let mut unpublished_files = Vec::new();

        if ws.state == "active" && paths.work.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            let exports = self.verified_exports(ws_id)?;
            let changes = self.ordinary_changes(ws_id,&exports)
                .unwrap_or_else(|e| vec![format!("[cannot verify files: {e}]")]);
            unsaved_file_total += changes.len();
            unsaved_files.extend(changes.into_iter().take(PREFLIGHT_FILE_LIMIT));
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

            let baseline = self.store.db().workspace_baseline(ws_id)?
                .and_then(|s| serde_json::from_str::<ImportBaseline>(&s).ok());
            let mut dirty_repo_set = BTreeSet::new();

            for (rel, base_commit) in &repos {
                let repo_dir = safe_join_rel(&paths.work, rel)?;
                if !repo_dir.join(".git").symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    dirty_repo_set.insert(format!("{rel} (missing repository)"));
                    continue;
                }
                let label = if rel == "." { "root repo" } else { rel.as_str() };

                let status = git_command(&repo_dir)
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .args(["status", "--porcelain=v1", "--untracked-files=all", "-z"])
                    .output();
                if let Some(output) = status.ok().filter(|out| out.status.success() && out.stderr.is_empty()) {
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
                        if x == '?' && full_path.starts_with("artifacts/")
                            && exports.covers_file(&paths.work,&full_path) {
                            continue;
                        }
                        repo_has_changes = true;
                        unsaved_file_total += 1;
                        if unsaved_files.len() < PREFLIGHT_FILE_LIMIT {
                            unsaved_files.push(full_path);
                        }
                    }
                    if repo_has_changes {
                        dirty_repo_set.insert(label.to_string());
                    }
                } else {
                    dirty_repo_set.insert(format!("{label} (status unavailable)"));
                }

                let imported = baseline.as_ref().and_then(|b| b.repositories.get(rel));
                let binding = bound.iter().find(|r| &r.rel_path == rel);
                let issues = check_refs(&repo_dir, rel, base_commit, imported, binding, self.home().root())
                    .unwrap_or_else(|_| vec![RetentionRisk::local("unverifiable_git",Some(rel),
                        ".git","verify_repository")]);
                for risk in issues {
                    unfrozen_commits.push(format!("{label} · {}", risk.path));
                    dirty_repo_set.insert(label.to_string());
                    risks.push(risk);
                }
            }
            dirty_repos = dirty_repo_set.into_iter().collect();

            self.check_outputs(&ws.ws_id, &paths, &exports, &mut unpublished_files, &mut risks)
                .unwrap_or_else(|_| risks.push(RetentionRisk::local("unverified_output",None,"outputs","verify_files")));
            if self.check_local_history(&ws, baseline.as_ref(), &exports, &mut risks).is_err() {
                risks.push(RetentionRisk::local("unverified_history",None,"snapshots","review_history"));
            }
        } else {
            unsaved_files.push("[offline or missing workspace, verify its contents first]".into());
            unsaved_file_total += 1;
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

        let has_unsaved = !risks.is_empty() || !dirty_repos.is_empty()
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
            risks,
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

    fn require_clean(&self, id: &str) -> Result<(), WorkspaceError> {
        let check = self.deletion_check(id, true)?;
        if check.can_delete_directly {
            return Ok(());
        }
        let reasons: Vec<_> = check.risks.iter().map(|r| &r.path)
            .chain(&check.unsaved_files)
            .chain(&check.dirty_repos)
            .chain(&check.unfrozen_commits)
            .chain(&check.unpublished_files)
            .take(6)
            .cloned()
            .collect();
        Err(WorkspaceError::PolicyRefusal {
            code: "WORKSPACE_HAS_UNSAVED_CHANGES",
            message: format!("Workspace '{}' has unsaved changes ({})", check.name, reasons.join("; ")),
            recovery: "Export and verify an independent copy first. Removing with --force permanently deletes local snapshots and deliveries too.".into(),
            next_command: Some(format!("afs status --ws {id}")),
        })
    }

    fn delete_guard(
        &self,
        ws_id: &str,
    ) -> Result<(aetherfs_apfs::OperationLock, aetherfs_apfs::OperationLock), WorkspaceError> {
        self.get_workspace(ws_id)?;
        let maintenance = self.home().maintenance_guard(false)?;
        let path = self.home().workspaces_dir().join(format!(".{ws_id}.lock"));
        let lease = try_operation_lock(&path, true).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                workspace_busy_error(ws_id)
            } else {
                WorkspaceError::Io(e)
            }
        })?;
        Ok((maintenance, lease))
    }

    pub fn workspace_delete(
        &self,
        ws_id: &str,
        force: bool,
    ) -> Result<DeleteWorkspaceResult, WorkspaceError> {
        let _guard = self.delete_guard(ws_id)?;
        if !force {
            self.require_clean(ws_id)?;
        }
        self.delete_locked(ws_id)
    }

    fn delete_locked(&self, ws_id: &str) -> Result<DeleteWorkspaceResult, WorkspaceError> {
        let paths = self.workspace_paths(ws_id)?;
        let home = self.home().clone();
        let lock_file = home.workspaces_dir().join(format!(".{ws_id}.lock"));
        let ws = self.get_workspace(ws_id)?;
        let delivery_ids = self.store.db().list_delivery_ids_for_workspace(ws_id)?;
        let view_paths = self.workspace_view_paths(ws_id)?;
        let journals = self.store.journals()?;
        let op_id = format!("del-ws-{ws_id}-{}", random_hex(8));
        let q_path = home.quarantine_dir().join(&op_id);
        let mut journal = JournalEntry::new(JournalOp::DeleteWorkspace, &op_id);
        journal.target_path = Some(paths.root.clone());
        journal.quarantine_path = Some(q_path.clone());
        journal.db_table = Some("workspaces".to_string());
        journal.db_row_id = Some(ws_id.to_string());
        journal.detail = Some(serde_json::to_string(&delivery_ids)?);
        journals.write(&mut journal)?;

        let moved = if paths.root.symlink_metadata().is_ok() {
            fs::create_dir_all(home.quarantine_dir())?;
            fs::rename(&paths.root, &q_path)?;
            true
        } else {
            false
        };
        journal.phase = JournalPhase::Prepared;
        journals.write(&mut journal)?;
        fsync_dir(&home.workspaces_dir())?;
        fsync_dir(&home.quarantine_dir())?;

        let db = self.store.db();
        if let Err(err) = db.delete_workspace_recorded(ws_id, Some(&op_id))
            && !db.deletion_committed(ws_id, &op_id)?
        {
            if moved { fs::rename(&q_path, &paths.root)?; }
            journal.phase = JournalPhase::RolledBack;
            journals.write(&mut journal)?;
            return Err(err.into());
        }
        journal.phase = JournalPhase::Committed;
        journals.write(&mut journal)?;
        db.finish_deletion(&op_id)?;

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
        let _library = self.asset_lock(project_id)?;
        let detail = self.project_show(project_id)?;
        if !self.store.db().project_assets(project_id)?.is_empty() {
            return Err(WorkspaceError::PolicyRefusal {
                code: "PROJECT_HAS_ASSETS",
                message: "Project still owns a shared asset library".into(),
                recovery: "Review all mounts and checkpoint references before removing assets and the project".into(),
                next_command: Some(format!("afs asset list --project {project_id}")),
            });
        }
        let mut deleted_workspaces = Vec::new();

        if delete_workspaces {
            let mut ids: Vec<_> = detail.workspaces.iter().map(|c| c.ws_id.as_str()).collect();
            ids.sort();
            // Hold all child leases through the final removal. A writer cannot enter
            // a later sibling after its preflight and cause a partial cascade.
            let _leases = ids
                .iter()
                .map(|id| self.delete_guard(id))
                .collect::<Result<Vec<_>, _>>()?;
            if !force {
                for id in &ids {
                    self.require_clean(id)?;
                }
            }
            for id in ids {
                self.delete_locked(id)?;
                deleted_workspaces.push(id.to_owned());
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
