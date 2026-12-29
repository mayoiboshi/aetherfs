//! Import provenance is immutable across checkpoints and forks. Adding a
//! repository extends its own binding without resetting existing baselines.
use super::history::Exports;
use super::{ImportBaseline, RepoImport};
use crate::git_util::safe_join_rel;
use crate::{WorkspaceError, WorkspaceManager};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

impl WorkspaceManager {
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

    pub(super) fn ordinary_changes(
        &self,
        id: &str,
        exports: &Exports,
    ) -> Result<Vec<String>, WorkspaceError> {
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
}
