use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use aetherfs_apfs::{fsync_dir, remove_tree_force, try_operation_lock};
use aetherfs_cas::{JournalEntry, JournalOp, JournalPhase};

use crate::RetentionRisk;
use crate::git_util::{discover_git_repos, random_hex, safe_join_rel};
use crate::project::normalize_repo_rel_path;
use crate::retention::{RepoImport, Sources};
use crate::types::{
    DeleteProjectPreflight, DeleteProjectResult, DeleteWorkspacePreflight, DeleteWorkspaceResult,
};
use crate::{WorkspaceError, WorkspaceManager};

const PREFLIGHT_FILE_LIMIT: usize = 50;
mod history;
mod inspection;
use history::Exports;

#[derive(serde::Serialize, serde::Deserialize)]
struct ImportBaseline {
    #[serde(default)]
    ordinary_source: Option<(PathBuf, Vec<String>)>,
    #[serde(default)]
    source_recorded: bool,
    #[serde(default)]
    repositories: BTreeMap<String, RepoImport>,
    files: BTreeMap<String, String>,
    // Immutable dependency entries are already stored once in env_manifests.
    mount: Option<(String, String)>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub(crate) struct Copies {
    git: BTreeMap<PathBuf, String>,
    files: BTreeMap<PathBuf, String>,
    exports: Option<String>,
}

fn source_matches(path: &Path, sig: &str) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    if parent.canonicalize().ok().as_deref() != Some(parent) {
        return false;
    }
    let Ok(m) = path.symlink_metadata() else {
        return false;
    };
    if m.is_file() {
        let mode = m.permissions().mode() & 0o7777;
        return aetherfs_cas::hash_file(path)
            .is_ok_and(|hash| sig == format!("file:{mode}:{hash}"));
    }
    m.is_symlink()
        && fs::read_link(path).is_ok_and(|dest| {
            sig == format!(
                "link:{}",
                aetherfs_cas::hash_bytes(dest.as_os_str().as_encoded_bytes())
            )
        })
}

impl Copies {
    // Git status intentionally ignores hook scripts and private ignore rules.
    // Keep them if no independent source still carries their exact bytes.
    fn inspect_git_files(
        &mut self,
        entries: &[aetherfs_cas::SnapshotEntry],
        repos: &[aetherfs_cas::WorkspaceRepoRecord],
        home: &Path,
        risks: &mut Vec<RetentionRisk>,
    ) {
        for e in entries {
            if e.scope != "work" || e.kind == "dir" {
                continue;
            }
            let Some((parent, sub)) = e.rel_path.rsplit_once(".git/") else {
                continue;
            };
            if !(parent.is_empty() || parent.ends_with('/'))
                || !(sub.starts_with("hooks/")
                    || matches!(
                        sub,
                        "info/exclude" | "info/attributes" | "info/sparse-checkout"
                    ))
            {
                continue;
            }
            let rel = if parent.is_empty() {
                "."
            } else {
                parent.trim_end_matches('/')
            };
            let Some(repo) = repos.iter().find(|r| r.rel_path == rel) else {
                continue;
            };
            let file = Path::new(&repo.origin_path).join(".git").join(sub);
            if file.is_absolute()
                && !file.starts_with(home)
                && let Some(sig) = history::original_signature(e, e.blob_hash.as_deref())
                && source_matches(&file, &sig)
            {
                self.files.insert(file, sig);
                continue;
            }
            risks.push(RetentionRisk::local(
                "git_local_file",
                Some(rel),
                &e.rel_path,
                "preserve_changes",
            ));
            if risks.len() >= PREFLIGHT_FILE_LIMIT {
                break;
            }
        }
    }

    fn inspect_import(
        &mut self,
        home: &Path,
        ws: &aetherfs_cas::WorkspaceRecord,
        base: &ImportBaseline,
        exports: &Exports,
        risks: &mut Vec<RetentionRisk>,
    ) -> Result<(), WorkspaceError> {
        let (root, generated): (&Path, &[String]) = match &base.ordinary_source {
            Some((dir, generated)) => (dir, generated),
            // An older import cannot prove that a same-named file was generated.
            None if !base.source_recorded && !ws.origin_path.is_empty() && ws.mode != "git" => {
                (Path::new(&ws.origin_path), &[])
            }
            _ => return Ok(()),
        };
        let independent = root.is_absolute()
            && !root.starts_with(home)
            && root.canonicalize().ok().as_deref() == Some(root);
        for (name, sig) in &base.files {
            if sig.starts_with("dir:") || generated.contains(name) {
                continue;
            }
            let file = safe_join_rel(root, name)?;
            if independent && source_matches(&file, sig) {
                self.files.insert(file, sig.clone());
            } else if !(sig.starts_with("file:")
                && name.strip_prefix("artifacts/").is_some_and(|p| {
                    exports.contains(p, sig.rsplit(':').next().unwrap_or_default())
                }))
            {
                risks.push(RetentionRisk::local(
                    "source_changed",
                    None,
                    name,
                    "preserve_changes",
                ));
                if risks.len() >= PREFLIGHT_FILE_LIMIT {
                    break;
                }
            }
        }
        Ok(())
    }
    fn still_present(&self, mgr: &WorkspaceManager, id: &str) -> bool {
        self.files.iter().all(|(p, sig)| source_matches(p, sig))
            && self
                .git
                .iter()
                .all(|(p, sig)| crate::retention::recheck(p, sig))
            && self.exports.as_ref().is_none_or(|expected| {
                mgr.verified_exports(id)
                    .and_then(|e| e.fingerprint())
                    .is_ok_and(|s| s == *expected)
            })
    }
}

fn confirm_current(expected: Option<&str>, actual: &str) -> Result<(), WorkspaceError> {
    if expected.is_some_and(|token| token.is_empty() || token != actual) {
        return Err(WorkspaceError::PolicyRefusal {
            code: "DELETE_PREFLIGHT_STALE",
            message: "The reviewed contents or list of workspaces has changed".into(),
            recovery: "Review a new deletion preview and confirm its exact scope".into(),
            next_command: None,
        });
    }
    Ok(())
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
        ordinary_source: Option<(PathBuf, Vec<String>)>,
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
                        repositories
                            .insert(repo.rel_path.clone(), RepoImport::capture(&dir, &repo)?);
                    }
                    Some(serde_json::to_string(&ImportBaseline {
                        source_recorded: true,
                        ordinary_source,
                        files,
                        mount,
                        repositories,
                    })?)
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
        &self,
        repo: &aetherfs_cas::WorkspaceRepoRecord,
        dir: &Path,
    ) -> Result<(), WorkspaceError> {
        let db = self.store.db();
        let Some(old) = db.workspace_baseline(&repo.ws_id)? else {
            return Ok(());
        };
        let mut baseline: ImportBaseline = serde_json::from_str(&old)?;
        // Never refresh another repository or the ordinary files to today's state.
        baseline
            .repositories
            .insert(repo.rel_path.clone(), RepoImport::capture(dir, repo)?);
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
            let path = format!("inputs/{}", a.name);
            if fs::read_link(self.workspace_paths(id)?.work.join(&path))
                .ok()
                .as_ref()
                == Some(&self.asset_path(&a)?)
            {
                live.remove(&path);
            }
        }
        let mut exported_dirs = BTreeSet::new();
        for (name, sig) in &live {
            if sig.starts_with("file:")
                && let Some(sub) = name.strip_prefix("artifacts/")
                && exports.contains(sub, sig.rsplit(':').next().unwrap_or_default())
            {
                exported_dirs.extend(Path::new(name).ancestors().skip(1).map(Path::to_owned));
            }
        }
        let mut changes = Vec::new();
        for (name, sig) in live {
            let prior = old.remove(&name);
            if prior.as_ref() != Some(&sig) {
                if prior.is_none()
                    && sig.starts_with("dir:")
                    && exported_dirs.contains(Path::new(&name))
                {
                    continue;
                }
                if prior.is_none()
                    && let Some(sub) = name.strip_prefix("artifacts/")
                    && sig.starts_with("file:")
                    && exports.contains(sub, sig.rsplit(':').next().unwrap_or_default())
                {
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
        let _maintenance = self.home().maintenance_guard(false)?;
        self.deletion_check(ws_id, false)
    }

    fn deletion_check(
        &self,
        ws_id: &str,
        locked: bool,
    ) -> Result<DeleteWorkspacePreflight, WorkspaceError> {
        let ws = self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;
        let lock_file = self.home().workspaces_dir().join(format!(".{ws_id}.lock"));

        let mut busy = false;
        let mut _lease = None;
        if !locked && paths.root.is_dir() {
            match try_operation_lock(&lock_file, true) {
                Ok(lock) => _lease = Some(lock),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => busy = true,
                Err(err) => return Err(WorkspaceError::Io(err)),
            }
        }

        if !busy {
            self.check_unfinished(ws_id)?;
        }
        let mut copies = Copies::default();
        if !busy && let Some(project) = &ws.project_id {
            self.check_pending_deletion(project)?;
        }
        let mut seal = None;
        let mut risks = Vec::new();
        let mut fingerprint = blake3::Hasher::new();
        fingerprint.update(&serde_json::to_vec(&ws)?);
        if let Ok(meta) = paths.root.symlink_metadata() {
            use std::os::unix::fs::MetadataExt;
            fingerprint
                .update(&meta.dev().to_le_bytes())
                .update(&meta.ino().to_le_bytes());
        }
        let removes_scratch = self.managed_scratch(ws_id, &paths.work)?;
        let mut dirty_repos = Vec::new();
        let mut unsaved_files = Vec::new();
        let mut unsaved_file_total = 0usize;
        let mut ignored_file_total = 0usize;
        let mut ignored_bytes = 0u64;
        let mut ignored_files = Vec::new();
        let mut unfrozen_commits = Vec::new();
        let mut unpublished_files = Vec::new();

        if ws.state == "active" && paths.work.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            // Establish the data boundary before invoking any slow history checks.
            let observed = self.live_entries(ws_id);
            let exports = self.verified_exports(ws_id)?;
            let mounts = match self.check_live_assets(ws_id) {
                Ok(assets) => assets
                    .into_iter()
                    .map(|a| format!("inputs/{}", a.name))
                    .collect(),
                Err(_) => {
                    risks.push(RetentionRisk::local(
                        "unverified_mount",
                        None,
                        "inputs",
                        "verify_files",
                    ));
                    BTreeSet::new()
                }
            };
            let changes = self
                .ordinary_changes(ws_id, &exports)
                .unwrap_or_else(|e| vec![format!("[cannot verify files: {e}]")]);
            unsaved_file_total += changes.len();
            for path in changes.iter().take(PREFLIGHT_FILE_LIMIT) {
                risks.push(RetentionRisk::local(
                    "ordinary_file",
                    None,
                    path,
                    "preserve_changes",
                ));
            }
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

            let baseline = self
                .store
                .db()
                .workspace_baseline(ws_id)?
                .and_then(|s| serde_json::from_str::<ImportBaseline>(&s).ok());
            if let Some(base) = &baseline {
                copies.inspect_import(self.home().root(), &ws, base, &exports, &mut risks)?;
            }
            copies.exports = Some(exports.fingerprint()?);
            let mut sources = Sources::default();
            let mut dirty_repo_set = BTreeSet::new();

            for (rel, base_commit) in &repos {
                let repo_dir = safe_join_rel(&paths.work, rel)?;
                if !repo_dir
                    .join(".git")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
                {
                    dirty_repo_set.insert(format!("{rel} (missing repository)"));
                    risks.push(RetentionRisk::local(
                        "unverifiable_git",
                        Some(rel),
                        ".git",
                        "verify_repository",
                    ));
                    continue;
                }
                let label = if rel == "." {
                    "root repo"
                } else {
                    rel.as_str()
                };

                let imported = baseline.as_ref().and_then(|b| b.repositories.get(rel));
                let binding = bound.iter().find(|r| &r.rel_path == rel);
                let files = self
                    .inspect_repo_files(
                        &paths.work,
                        rel,
                        binding.and_then(|b| b.env_id.as_deref()),
                        &mounts,
                        &exports,
                    )
                    .unwrap_or_else(|_| {
                        vec![RetentionRisk::local(
                            "unverifiable_git",
                            Some(rel),
                            ".git",
                            "verify_repository",
                        )]
                    });
                for risk in files {
                    dirty_repo_set.insert(label.to_owned());
                    if risk.kind == "ignored_file" {
                        ignored_file_total += 1;
                        ignored_bytes =
                            ignored_bytes.saturating_add(risk.bytes.unwrap_or_default());
                        if ignored_files.len() < PREFLIGHT_FILE_LIMIT {
                            ignored_files.push(risk.path.clone());
                            risks.push(risk);
                        }
                    } else {
                        unsaved_file_total += 1;
                        if unsaved_files.len() < PREFLIGHT_FILE_LIMIT {
                            unsaved_files.push(risk.path.clone());
                            risks.push(risk);
                        }
                    }
                }
                let issues = sources
                    .check_refs(
                        &repo_dir,
                        rel,
                        base_commit,
                        imported,
                        binding,
                        self.home().root(),
                    )
                    .unwrap_or_else(|_| {
                        vec![RetentionRisk::local(
                            "unverifiable_git",
                            Some(rel),
                            ".git",
                            "verify_repository",
                        )]
                    });
                for risk in issues {
                    unfrozen_commits.push(format!("{label} · {}", risk.path));
                    dirty_repo_set.insert(label.to_string());
                    risks.push(risk);
                }
            }
            dirty_repos = dirty_repo_set.into_iter().collect();

            self.check_outputs(
                &ws.ws_id,
                &paths,
                &exports,
                &mut unpublished_files,
                &mut risks,
            )
            .unwrap_or_else(|_| {
                risks.push(RetentionRisk::local(
                    "unverified_output",
                    None,
                    "outputs",
                    "verify_files",
                ))
            });
            match observed {
                Ok(live) => {
                    copies.inspect_git_files(&live, &bound, self.home().root(), &mut risks);
                    // Bind every reviewed byte, including ignored paths beyond the sample limit.
                    seal = Some(aetherfs_cas::TreeSeal::active(
                        &live,
                        removes_scratch
                            .then(|| aetherfs_cas::scratch_identity(&paths.work))
                            .flatten(),
                    )?);
                    fingerprint.update(&serde_json::to_vec(&seal)?);
                    if self
                        .check_local_history(
                            &ws,
                            &live,
                            baseline.as_ref(),
                            &exports,
                            &mut sources,
                            &mut copies,
                            &mut risks,
                        )
                        .is_err()
                    {
                        risks.push(RetentionRisk::local(
                            "unverified_history",
                            None,
                            "snapshots",
                            "review_history",
                        ));
                    }
                }
                Err(e) => {
                    if e.error_code() == "GIT_BUSY" {
                        busy = true;
                    }
                    let hint = match &e {
                        WorkspaceError::PolicyRefusal { message, .. } => message
                            .strip_prefix("Cannot safely capture ")
                            .map(Path::new),
                        WorkspaceError::Cas(aetherfs_cas::CasError::Io { path, .. }) => {
                            Some(path.as_path())
                        }
                        _ => None,
                    }
                    .and_then(|p| p.strip_prefix(&paths.root).ok())
                    .and_then(Path::to_str)
                    .unwrap_or("work");
                    risks.push(RetentionRisk::local(
                        "unverified_files",
                        None,
                        &format!("{hint} · {}", e.error_code()),
                        "verify_files",
                    ));
                }
            }
            copies.git = sources.observations()?;
        } else {
            if ws.state == "dehydrated"
                && paths.root.is_dir()
                && aetherfs_cas::TreeSeal::archived()
                    .matches(&paths.root)
                    .unwrap_or(false)
            {
                seal = Some(aetherfs_cas::TreeSeal::archived());
            }
            risks.push(RetentionRisk::local(
                "unavailable_workspace",
                None,
                "work",
                "verify_files",
            ));
            unsaved_files.push("[offline or missing workspace, verify its contents first]".into());
            unsaved_file_total += 1;
        }

        let snapshots = self.store.db().list_snapshots_for_workspace(ws_id)?;
        let deliveries = self.store.db().list_deliveries(Some(ws_id))?;
        let snapshot_count = snapshots.len();
        let delivery_count = deliveries.len();
        fingerprint.update(&serde_json::to_vec(&(snapshots, deliveries))?);

        let has_unsaved = !risks.is_empty()
            || !dirty_repos.is_empty()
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

        let verification_complete = seal.is_some();
        fingerprint.update(&serde_json::to_vec(&copies)?);
        let mut check = DeleteWorkspacePreflight {
            copies,
            verification_complete,
            seal,
            confirmation: String::new(),
            removes_scratch,
            risks,
            ignored_file_total,
            ignored_bytes,
            ignored_files,
            ws_id: ws.ws_id,
            name: ws.name,
            state: ws.state,
            origin_path,
            can_delete_directly: !busy && verification_complete && !has_unsaved,
            requires_force: !busy && verification_complete && has_unsaved,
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
        };
        fingerprint.update(&serde_json::to_vec(&check)?);
        if verification_complete && !busy {
            check.confirmation = fingerprint.finalize().to_hex().to_string();
        }
        Ok(check)
    }

    fn require_clean(check: &DeleteWorkspacePreflight, force: bool) -> Result<(), WorkspaceError> {
        let id = &check.ws_id;
        if check.busy {
            return Err(workspace_busy_error(id));
        }
        if !check.verification_complete {
            return Err(WorkspaceError::PolicyRefusal {
                code:"WORKSPACE_HAS_UNSAVED_CHANGES",
                message:"Cannot verify all workspace contents. Deletion is blocked.".into(),
                recovery:"Check unreadable or unsupported paths and any files added while archived. Rehydrate before retrying.".into(),
                next_command:Some(format!("afs remove --ws {id} --dry-run")),
            });
        }
        if force || check.can_delete_directly {
            return Ok(());
        }
        let reasons: Vec<_> = check
            .risks
            .iter()
            .map(|r| &r.path)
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
        let ws = self.get_workspace(ws_id)?;
        if let Some(project) = &ws.project_id {
            self.check_pending_deletion(project)?;
        }
        let maintenance = self.home().maintenance_guard(false)?;
        let path = self.home().workspaces_dir().join(format!(".{ws_id}.lock"));
        let lease = try_operation_lock(&path, true).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                workspace_busy_error(ws_id)
            } else {
                WorkspaceError::Io(e)
            }
        })?;
        self.check_unfinished(ws_id)?;
        Ok((maintenance, lease))
    }

    pub fn workspace_delete(
        &self,
        ws_id: &str,
        force: bool,
    ) -> Result<DeleteWorkspaceResult, WorkspaceError> {
        self.workspace_delete_checked(ws_id, force, None)
    }

    pub fn workspace_delete_checked(
        &self,
        ws_id: &str,
        force: bool,
        expected: Option<&str>,
    ) -> Result<DeleteWorkspaceResult, WorkspaceError> {
        let _guard = self.delete_guard(ws_id)?;
        let check = self.deletion_check(ws_id, true)?;
        confirm_current(expected, &check.confirmation)?;
        Self::require_clean(&check, force)?;
        self.delete_locked(ws_id, &check)
    }

    fn delete_locked(
        &self,
        ws_id: &str,
        check: &DeleteWorkspacePreflight,
    ) -> Result<DeleteWorkspaceResult, WorkspaceError> {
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
        journal.original_tree = check.seal.clone();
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

        if !moved
            || !check
                .seal
                .as_ref()
                .is_some_and(|seal| seal.matches(&q_path).unwrap_or(false))
            || !check.copies.still_present(self, ws_id)
        {
            if moved
                && paths
                    .root
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                fs::rename(&q_path, &paths.root)?;
                fsync_dir(&home.workspaces_dir())?;
                journal.phase = JournalPhase::RolledBack;
                journals.write(&mut journal)?;
            }
            return Err(WorkspaceError::PolicyRefusal {
                code: "DELETE_PREFLIGHT_STALE",
                message: "The workspace changed during removal".into(),
                recovery: "Review the workspace and any pending repair before retrying.".into(),
                next_command: None,
            });
        }
        let db = self.store.db();
        if let Err(err) = db.delete_workspace_recorded(ws_id, Some(&op_id))
            && !db.deletion_committed(ws_id, &op_id)?
        {
            if moved {
                fs::rename(&q_path, &paths.root)?;
            }
            journal.phase = JournalPhase::RolledBack;
            journals.write(&mut journal)?;
            return Err(err.into());
        }
        let cleanup = (|| -> Result<usize, WorkspaceError> {
            journal.phase = JournalPhase::Committed;
            journals.write(&mut journal)?;
            db.finish_deletion(&op_id)?;

            journal.preserved =
                aetherfs_cas::finish_saved_tree(&q_path, journal.original_tree.as_ref())?;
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
            Ok(removed_views)
        })();
        let removed_views = cleanup.map_err(|e| WorkspaceError::PolicyRefusal {
            code: "WORKSPACE_DELETE_COMMITTED",
            message: format!("Workspace {ws_id} removed. Cleanup is incomplete ({op_id}): {e}"),
            recovery: "Keep the quarantine and run afs repair to finish cleanup.".into(),
            next_command: Some("afs repair --json".into()),
        })?;
        crate::links::remove_workspace_link(&home, &ws_id);
        let _ = fs::remove_file(&lock_file);

        Ok(DeleteWorkspaceResult {
            ws_id: ws_id.to_string(),
            name: ws.name,
            removed_dir: moved,
            preserved: journal.preserved,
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
        self.project_delete_checked(project_id, delete_workspaces, force, None)
    }

    pub fn grouping_preflight(&self, id: &str) -> Result<crate::ProjectDetail, WorkspaceError> {
        self.check_pending_deletion(id)?;
        let detail = self.project_show(id)?;
        for ws in &detail.workspaces {
            self.check_unfinished(&ws.ws_id)?;
        }
        Ok(detail)
    }

    pub fn project_delete_preflight(
        &self,
        id: &str,
    ) -> Result<DeleteProjectPreflight, WorkspaceError> {
        let _maintenance = self.home().maintenance_guard(false)?;
        let detail = self.grouping_preflight(id)?;
        self.project_check(&detail, false)
    }

    fn project_check(
        &self,
        detail: &crate::ProjectDetail,
        locked: bool,
    ) -> Result<DeleteProjectPreflight, WorkspaceError> {
        let mut ids: Vec<_> = detail.workspaces.iter().map(|w| &w.ws_id).collect();
        ids.sort();
        let workspaces = ids
            .into_iter()
            .map(|id| self.deletion_check(id, locked))
            .collect::<Result<Vec<_>, _>>()?;
        let busy = workspaces.iter().any(|w| w.busy);
        let complete = workspaces.iter().all(|w| w.verification_complete);
        let mut report = DeleteProjectPreflight {
            repositories: detail.repos.clone(),
            delete_workspaces: true,
            project_id: detail.project.project_id.clone(),
            name: detail.project.name.clone(),
            asset_count: detail.assets.len(),
            busy,
            requires_force: complete
                && !busy
                && detail.assets.is_empty()
                && workspaces.iter().any(|w| w.requires_force),
            can_delete_directly: detail.assets.is_empty()
                && workspaces.iter().all(|w| w.can_delete_directly),
            workspaces,
            confirmation: String::new(),
        };
        if complete && !busy && detail.assets.is_empty() {
            report.confirmation =
                aetherfs_cas::hash_bytes(&serde_json::to_vec(&(&detail.project, &report))?);
        }
        Ok(report)
    }

    pub fn project_delete_checked(
        &self,
        project_id: &str,
        delete_workspaces: bool,
        force: bool,
        expected: Option<&str>,
    ) -> Result<DeleteProjectResult, WorkspaceError> {
        self.execute_project_deletion(
            project_id,
            delete_workspaces,
            force,
            expected,
            |_, _| Ok(()),
        )
    }

    pub(crate) fn execute_project_deletion(
        &self,
        project_id: &str,
        delete_workspaces: bool,
        force: bool,
        expected: Option<&str>,
        observe: impl Fn(&str, usize) -> Result<(), aetherfs_cas::CasError>,
    ) -> Result<DeleteProjectResult, WorkspaceError> {
        let _maintenance = self.home().maintenance_guard(false)?;
        let _library = self.asset_lock(project_id)?;
        let detail = self.grouping_preflight(project_id)?;
        if !self.store.db().project_assets(project_id)?.is_empty() {
            return Err(WorkspaceError::PolicyRefusal {
                code: "PROJECT_HAS_ASSETS",
                message: "Project still owns a shared asset library".into(),
                recovery: "Review all mounts and checkpoint references before removing assets and the project".into(),
                next_command: Some(format!("afs asset list --project {project_id}")),
            });
        }
        if delete_workspaces {
            let mut ids: Vec<_> = detail.workspaces.iter().map(|c| c.ws_id.as_str()).collect();
            ids.sort();
            // Hold all child leases through the final removal. A writer cannot enter
            // a later sibling after its preflight and cause a partial cascade.
            let _leases = ids
                .iter()
                .map(|id| self.delete_guard(id))
                .collect::<Result<Vec<_>, _>>()?;
            let check = self.project_check(&detail, true)?;
            confirm_current(expected, &check.confirmation)?;
            for w in &check.workspaces {
                Self::require_clean(w, force)?;
            }
            let db = self.store.db();
            let home = self.home();
            let members = ids
                .iter()
                .zip(&check.workspaces)
                .map(|(id, preview)| -> Result<_, WorkspaceError> {
                    let mut paths = self.workspace_view_paths(id)?;
                    paths.extend(
                        db.list_delivery_ids_for_workspace(id)?
                            .into_iter()
                            .map(|d| home.delivery_dir(&d)),
                    );
                    Ok(aetherfs_cas::DeletionMember::capture(
                        home,
                        id,
                        paths,
                        crate::links::deletion_links(home, id),
                        preview.seal.clone().ok_or_else(|| {
                            WorkspaceError::UsageError("Incomplete removal preview".into())
                        })?,
                    )?)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let batch_id = format!("del-project-{}", random_hex(12));
            let mut batch = db.start_project_deletion(
                home,
                &batch_id,
                &detail.project,
                detail.repos.clone(),
                members,
            )?;
            let attempted = (|| -> Result<(), aetherfs_cas::CasError> {
                for i in 0..ids.len() {
                    observe("before-move", i)?;
                    batch.stage(home, db, i)?;
                    observe("moved", i)?;
                }
                observe("before-commit", ids.len())?;
                batch.commit(home, db, || {
                    check
                        .workspaces
                        .iter()
                        .all(|w| w.copies.still_present(self, &w.ws_id))
                })?;
                observe("committed", ids.len())?;
                Ok(())
            })();
            let receipt = db
                .resolve_project_deletion(home, &batch_id, |i| observe("cleanup", i))
                .map_err(|e| WorkspaceError::PolicyRefusal {
                    code: "PROJECT_DELETE_RECOVERY_PENDING",
                    message: format!("Batch {batch_id} requires recovery: {e}"),
                    recovery: "Check the durable decision before running afs repair.".into(),
                    next_command: Some(format!("afs project deletions --id {batch_id}")),
                })?;
            if !receipt.committed {
                let restored = receipt.status == aetherfs_cas::BatchStatus::Restored;
                return Err(WorkspaceError::PolicyRefusal {
                    code: if restored {
                        "PROJECT_DELETE_RESTORED"
                    } else {
                        "PROJECT_DELETE_NEEDS_REVIEW"
                    },
                    message: format!(
                        "Batch {batch_id} did not commit ({:?}): {}",
                        receipt.status,
                        attempted.err().map(|e| e.to_string()).unwrap_or_default()
                    ),
                    recovery: if restored {
                        "All workspace directories were restored. Resolve the cause before retrying.".into()
                    } else {
                        "Preserve both paths and review the batch before running afs repair.".into()
                    },
                    next_command: Some(format!("afs project deletions --id {batch_id}")),
                });
            }
            return Ok(DeleteProjectResult {
                project_id: project_id.into(),
                name: detail.project.name,
                detached_workspaces: Vec::new(),
                deleted_workspaces: ids.into_iter().map(str::to_owned).collect(),
                batch: Some(receipt),
            });
        }
        let detached_workspaces = self.store.db().delete_project(project_id)?;
        Ok(DeleteProjectResult {
            project_id: project_id.into(),
            name: detail.project.name,
            detached_workspaces,
            deleted_workspaces: Vec::new(),
            batch: None,
        })
    }
}
