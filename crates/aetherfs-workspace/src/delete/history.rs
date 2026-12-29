//! Local snapshots, published versions and delivery records all disappear
//! together. They cannot serve as one another's independent copy.
use super::{ImportBaseline, PREFLIGHT_FILE_LIMIT};
use crate::git_util::safe_join_rel;
use crate::retention::Sources;
use crate::{RetentionRisk, WorkspaceError, WorkspaceManager, WorkspacePaths};
use aetherfs_cas::{SnapshotEntry, WorkspaceRecord};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use walkdir::WalkDir;

#[derive(Default)]
pub(super) struct Exports(BTreeSet<(String, String)>);
impl Exports {
    pub(super) fn contains(&self, path: &str, hash: &str) -> bool {
        self.0.contains(&(path.to_owned(), hash.to_owned()))
    }
    pub(super) fn covers_file(&self, work: &Path, rel: &str) -> bool {
        let Some(name) = rel.strip_prefix("artifacts/") else {
            return false;
        };
        let Ok(p) = safe_join_rel(work, rel) else {
            return false;
        };
        p.symlink_metadata().is_ok_and(|m| m.is_file())
            && aetherfs_cas::hash_file(&p).is_ok_and(|hash| self.contains(name, &hash))
    }
}

impl WorkspaceManager {
    pub(super) fn verified_exports(&self, id: &str) -> Result<Exports, WorkspaceError> {
        let mut out = Exports::default();
        for d in self.store.db().list_deliveries(Some(id))? {
            self.delivery_show(&d.delivery_id)?
                .verified_exports(self.home().root(), &mut out.0);
        }
        Ok(out)
    }

    pub(super) fn check_outputs(
        &self,
        id: &str,
        paths: &WorkspacePaths,
        exports: &Exports,
        unpublished: &mut Vec<String>,
        risks: &mut Vec<RetentionRisk>,
    ) -> Result<(), WorkspaceError> {
        let mut local = BTreeSet::new();
        for v in self.store.db().list_artifact_versions(id, None)? {
            if !exports.contains(&v.rel_path, &v.blob_hash)
                && local.insert((v.rel_path.clone(), v.blob_hash))
            {
                risks.push(RetentionRisk::local(
                    "local_publication",
                    None,
                    &format!("{} · v{}", v.rel_path, v.version_num),
                    "verify_export",
                ));
            }
        }
        // Never merge outputs and artifacts by path. A second draft with
        // the same name can have completely different bytes.
        if !paths.outputs.symlink_metadata()?.is_dir() {
            return Err(WorkspaceError::UsageError("Missing outputs".into()));
        }
        for item in WalkDir::new(&paths.outputs)
            .min_depth(1)
            .follow_links(false)
        {
            let item = item.map_err(std::io::Error::other)?;
            if item.file_type().is_dir() {
                continue;
            }
            let rel = item
                .path()
                .strip_prefix(&paths.outputs)
                .unwrap()
                .to_str()
                .ok_or_else(|| WorkspaceError::UsageError("Invalid output name".into()))?;
            if item.file_type().is_file() {
                let hash = aetherfs_cas::hash_file(item.path())?;
                if exports.contains(rel, &hash) || local.contains(&(rel.to_owned(), hash)) {
                    continue;
                }
            }
            let name = format!("outputs/{rel}");
            unpublished.push(name.clone());
            risks.push(RetentionRisk::local(
                "unpublished_output",
                None,
                &name,
                "verify_export",
            ));
        }
        Ok(())
    }

    pub(super) fn check_local_history(
        &self,
        ws: &WorkspaceRecord,
        current: &[SnapshotEntry],
        baseline: Option<&ImportBaseline>,
        exports: &Exports,
        sources: &mut Sources,
        risks: &mut Vec<RetentionRisk>,
    ) -> Result<(), WorkspaceError> {
        let db = self.store.db();
        let snaps = db.list_snapshots_for_workspace(&ws.ws_id)?;
        if snaps.is_empty() {
            return Ok(());
        }
        let live: BTreeMap<_, _> = current
            .iter()
            .map(|e| ((e.scope.as_str(), e.rel_path.as_str()), e))
            .collect();
        let mut checked = BTreeSet::new();
        for snap in snaps {
            let id = &snap.snap_id;
            if !checked.insert(db.manifest_owner(id)?) {
                continue;
            }
            let entries = self.complete_entries(id)?;
            let assets = db.snapshot_assets(id)?;
            self.validate_asset_entries(&assets, &entries)?;
            let mut record = ws.clone();
            let repos = db.restore_binding(&mut record, id)?;
            let mut git_changed = BTreeSet::new();
            let names = entries
                .iter()
                .filter(|e| e.scope == "work")
                .map(|e| e.rel_path.as_str())
                .collect::<BTreeSet<_>>();
            // A removed path is itself a change, even if every remaining byte
            // is identical. Compare ordinary imports and Git paths both ways.
            let mut missing = baseline.and_then(|b| {
                b.files
                    .keys()
                    .find(|name| {
                        !names.contains(name.as_str())
                            && !repos.iter().any(|r| {
                                r.rel_path == "." || Path::new(name).starts_with(&r.rel_path)
                            })
                    })
                    .map(|name| format!("removed work/{name}"))
            });
            for e in current
                .iter()
                .filter(|e| e.scope == "work" && !names.contains(e.rel_path.as_str()))
            {
                if let Some(r) = repos
                    .iter()
                    .find(|r| r.rel_path == "." || Path::new(&e.rel_path).starts_with(&r.rel_path))
                {
                    git_changed.insert(r.rel_path.clone());
                }
            }
            for e in &entries {
                if e.kind == "dir"
                    || (e.scope == "work"
                        && assets
                            .iter()
                            .any(|a| e.rel_path == format!("inputs/{}", a.name)))
                {
                    continue;
                }
                let hash = e
                    .blob_hash
                    .as_deref()
                    .map(|h| self.expected_content_hash(h))
                    .transpose()?;
                if live
                    .get(&(e.scope.as_str(), e.rel_path.as_str()))
                    .is_some_and(|v| {
                        v.kind == e.kind
                            && v.mode == e.mode
                            && v.blob_hash == hash
                            && v.symlink_target == e.symlink_target
                    })
                {
                    continue;
                }
                let rel = if e.scope == "outputs" {
                    Some(e.rel_path.as_str())
                } else {
                    e.rel_path.strip_prefix("artifacts/")
                };
                if let (Some(name), Some(h)) = (rel, &hash)
                    && exports.contains(name, h)
                {
                    continue;
                }
                if e.scope == "work" {
                    if let Some(repo) = repos.iter().find(|r| {
                        r.rel_path == "." || Path::new(&e.rel_path).starts_with(&r.rel_path)
                    }) {
                        git_changed.insert(repo.rel_path.clone());
                        continue;
                    }
                    if let Some(old) = baseline.and_then(|b| b.files.get(&e.rel_path))
                        && original_signature(e, hash.as_deref()).as_ref() == Some(old)
                    {
                        continue;
                    }
                    if e.blob_hash
                        .as_deref()
                        .is_some_and(|h| h.starts_with("env:"))
                    {
                        continue;
                    }
                }
                missing = Some(format!("{}/{}", e.scope, e.rel_path));
                break;
            }
            if missing.is_none() && !git_changed.is_empty() {
                // Only divergent Git snapshots require a separate index and ref
                // check. All aliases of an unchanged manifest are checked once.
                let tmp = tempfile::Builder::new()
                    .prefix("retention-")
                    .tempdir_in(self.home().tmp_dir())?;
                let work = tmp.path().join("work");
                self.materialize_snapshot_entries(id, &work, &tmp.path().join("outputs"))?;
                for repo in repos.iter().filter(|r| git_changed.contains(&r.rel_path)) {
                    let rel = &repo.rel_path;
                    let dir = safe_join_rel(&work, rel)?;
                    let refs = sources.check_refs(
                        &dir,
                        rel,
                        &repo.base_commit,
                        baseline.and_then(|b| b.repositories.get(rel)),
                        Some(repo),
                        self.home().root(),
                    )?;
                    let mounts = assets
                        .iter()
                        .map(|a| format!("inputs/{}", a.name))
                        .collect();
                    let files = self.inspect_repo_files(
                        &work,
                        rel,
                        repo.env_id.as_deref(),
                        &mounts,
                        exports,
                    )?;
                    if let Some(risk) = refs.first().or_else(|| files.first()) {
                        missing = Some(format!("{} · {}", rel, risk.path));
                        break;
                    }
                }
            }
            if let Some(file) = missing {
                risks.push(RetentionRisk::local(
                    "history_only",
                    None,
                    &format!("{id} · {file}"),
                    "review_history",
                ));
                if risks.len() >= PREFLIGHT_FILE_LIMIT {
                    break;
                }
            }
        }
        Ok(())
    }
}

fn original_signature(e: &SnapshotEntry, hash: Option<&str>) -> Option<String> {
    match e.kind.as_str() {
        "file" => Some(format!("file:{}:{}", e.mode, hash?)),
        "symlink" => Some(format!(
            "link:{}",
            aetherfs_cas::hash_bytes(e.symlink_target.as_deref()?.as_bytes())
        )),
        _ => None,
    }
}
