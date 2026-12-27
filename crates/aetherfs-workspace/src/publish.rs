use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use aetherfs_cas::{ArtifactRecord, ArtifactVersionRecord};
use walkdir::WalkDir;

use crate::WorkspaceError;
use crate::WorkspaceManager;
use crate::git_util::{now_rfc3339, random_hex};
use crate::types::{DeliverableFileInfo, PublishRequest};

fn path_escape_error(ws_id: &str, detail: impl Into<String>) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code: "PATH_ESCAPE",
        message: detail.into(),
        recovery: "Pass a clean relative path under work/artifacts/ or outputs/ without `..`, leading `/`, or symlinks escaping the directory".into(),
        next_command: Some(format!("afs publish --ws {ws_id} --title <title> <relative-path>")),
    }
}

fn validate_rel_syntax(ws_id: &str, rel: &Path) -> Result<(), WorkspaceError> {
    if rel.as_os_str().is_empty()
        || rel.to_string_lossy().trim().is_empty()
        || rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(path_escape_error(
            ws_id,
            format!("deliverable rel_path `{}` must be a clean relative path", rel.display()),
        ));
    }
    Ok(())
}

fn canonical_jail_check(ws_id: &str, base_dir: &Path, candidate: &Path) -> Result<Option<PathBuf>, WorkspaceError> {
    if fs::symlink_metadata(candidate).is_err() {
        return Ok(None);
    }
    let canon_base = fs::canonicalize(base_dir).map_err(WorkspaceError::Io)?;
    let canon_file = fs::canonicalize(candidate).map_err(|e| {
        WorkspaceError::Io(std::io::Error::new(
            e.kind(),
            format!("cannot canonicalize {}: {e}", candidate.display()),
        ))
    })?;
    if !canon_file.starts_with(&canon_base) || canon_file == canon_base {
        return Err(path_escape_error(
            ws_id,
            format!("deliverable `{}` resolves outside its allowed deliverables root", candidate.display()),
        ));
    }
    Ok(Some(canon_file))
}

impl WorkspaceManager {
    /// Resolves a deliverable `rel_path` strictly inside `work/artifacts/` (preferred) or `<ws>/outputs/`.
    ///
    /// - `work/artifacts/<rel>` takes precedence over `<ws>/outputs/<rel>`.
    /// - `artifacts/<subpath>` is normalized to `work/artifacts/<subpath>` (falling back to `outputs/<subpath>`).
    /// - Rejects `..`, leading `/`, and symlinks escaping either root with `PATH_ESCAPE` (exit 3).
    pub fn resolve_deliverable_path(
        &self,
        ws_id: &str,
        rel_path: &str,
    ) -> Result<PathBuf, WorkspaceError> {
        let paths = self.workspace_paths(ws_id)?;
        let rel = Path::new(rel_path);
        validate_rel_syntax(ws_id, rel)?;

        let artifacts_root = &paths.artifacts_dir;
        let outputs_root = &paths.outputs_dir;

        if let Some(stripped) = rel_path.strip_prefix("artifacts/") {
            if stripped.is_empty() {
                return Err(path_escape_error(ws_id, "`artifacts/` must name a file"));
            }
            let inner = Path::new(stripped);
            validate_rel_syntax(ws_id, inner)?;
            if let Some(found) = canonical_jail_check(ws_id, artifacts_root, &artifacts_root.join(inner))? {
                return Ok(found);
            }
            if let Some(found) = canonical_jail_check(ws_id, outputs_root, &outputs_root.join(inner))? {
                return Ok(found);
            }
            return Err(WorkspaceError::NotFound(format!(
                "deliverable `{rel_path}` not found in work/artifacts/ or outputs/"
            )));
        }

        if let Some(found) = canonical_jail_check(ws_id, artifacts_root, &artifacts_root.join(rel))? {
            return Ok(found);
        }
        if let Some(found) = canonical_jail_check(ws_id, outputs_root, &outputs_root.join(rel))? {
            return Ok(found);
        }

        if let Some(stripped) = rel_path.strip_prefix("outputs/") {
            let inner = Path::new(stripped);
            validate_rel_syntax(ws_id, inner)?;
            if let Some(found) = canonical_jail_check(ws_id, outputs_root, &outputs_root.join(inner))? {
                return Ok(found);
            }
        }

        Err(WorkspaceError::NotFound(format!(
            "deliverable `{rel_path}` not found in work/artifacts/ or outputs/"
        )))
    }

    /// Resolve an accepted version independently of the current draft on disk.
    pub fn published_file(&self, ws_id: &str, rel: &str) -> Result<Option<PathBuf>, WorkspaceError> {
        validate_rel_syntax(ws_id, Path::new(rel))?;
        let norm_rel = normalize_published_rel(rel);
        let mut rec = self.store.db().get_artifact_by_path(ws_id, &norm_rel)?;
        if rec.is_none() && norm_rel != rel {
            rec = self.store.db().get_artifact_by_path(ws_id, rel)?;
        }
        let Some(a) = rec else {
            return Ok(None);
        };
        let hash = a.blob_hash.ok_or_else(|| WorkspaceError::NotFound(format!("unversioned artifact {rel}")))?;
        self.verify_published_blob(&hash)?;
        Ok(Some(self.store.blob_path(&hash)))
    }

    /// Lists immutable published artifact versions for a workspace, optionally filtered by normalized path.
    pub fn list_artifact_versions(
        &self,
        ws_id: &str,
        rel_path: Option<&str>,
    ) -> Result<Vec<ArtifactVersionRecord>, WorkspaceError> {
        self.get_workspace(ws_id)?;
        let norm = match rel_path {
            Some(r) => {
                validate_rel_syntax(ws_id, Path::new(r))?;
                Some(normalize_published_rel(r))
            }
            None => None,
        };
        Ok(self.store.db().list_artifact_versions(ws_id, norm.as_deref())?)
    }

    /// Resolves an immutable artifact version blob after verifying BLAKE3 integrity.
    pub fn published_version_file(
        &self,
        ws_id: &str,
        version_id: &str,
    ) -> Result<PathBuf, WorkspaceError> {
        self.get_workspace(ws_id)?;
        let rec = self
            .store
            .db()
            .get_artifact_version(version_id)?
            .filter(|v| v.ws_id == ws_id)
            .ok_or_else(|| {
                WorkspaceError::NotFound(format!(
                    "artifact version `{version_id}` not found in workspace `{ws_id}`"
                ))
            })?;
        self.verify_published_blob(&rec.blob_hash)?;
        Ok(self.store.blob_path(&rec.blob_hash))
    }

    pub(crate) fn verify_published_blob(&self, hash: &str) -> Result<(), WorkspaceError> {
        aetherfs_cas::validate_hash(&hash)?;
        let file = self.store.blob_path(&hash);
        if !file.symlink_metadata().map(|m| m.is_file()).unwrap_or(false)
            || aetherfs_cas::hash_file(&file)? != hash
        {
            return Err(WorkspaceError::PolicyRefusal {
                code: "ARTIFACT_CORRUPT",
                message: format!("Published content does not match {hash}"),
                recovery: "Verify the original and publish a valid copy".into(),
                next_command: None,
            });
        }
        Ok(())
    }

    /// Lists deliverable files from both `work/artifacts/` and `<ws>/outputs/` (artifacts wins on duplicates).
    pub fn list_deliverable_files(
        &self,
        ws_id: &str,
    ) -> Result<Vec<DeliverableFileInfo>, WorkspaceError> {
        self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;
        let published_records = self.store.db().list_artifacts(Some(ws_id))?;
        let published_paths: BTreeMap<_, _> = published_records.iter()
            .filter_map(|a| Some((a.rel_path.as_str(), a.blob_hash.as_deref()?)))
            .collect();

        let mut merged: BTreeMap<String, DeliverableFileInfo> = BTreeMap::new();

        for (label, base) in [("artifacts", &paths.artifacts_dir), ("outputs", &paths.outputs_dir)] {
            if !base.is_dir() {
                continue;
            }
            let canon_base = fs::canonicalize(base).map_err(WorkspaceError::Io)?;
            for entry in WalkDir::new(base).follow_links(false).into_iter().flatten() {
                if !entry.file_type().is_file() {
                    continue;
                }
                let Ok(rel) = entry.path().strip_prefix(base) else {
                    continue;
                };
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let Ok(canon_entry) = fs::canonicalize(entry.path()) else {
                    continue;
                };
                if !canon_entry.starts_with(&canon_base) {
                    continue;
                }
                let size = fs::metadata(&canon_entry).map(|m| m.len()).unwrap_or(0);
                let expected = published_paths.get(rel_str.as_str());
                let checked_hash = expected.map(|_| aetherfs_cas::hash_file(&canon_entry)).transpose()?;
                let info = DeliverableFileInfo {
                    rel_path: rel_str.clone(),
                    published: expected.is_some() && checked_hash.as_deref() == expected.copied(),
                    checked_hash,
                    abs_path: canon_entry,
                    source_dir: label.to_string(),
                    size_bytes: size,
                };
                merged.entry(rel_str).or_insert(info);
            }
        }

        Ok(merged.into_values().collect())
    }

    /// Publishes a deliverable from `work/artifacts/` or `<ws>/outputs/` into CAS and `ArtifactRecord`.
    pub fn publish(&self, req: PublishRequest) -> Result<ArtifactRecord, WorkspaceError> {
        let _lease = self.workspace_guard(&req.ws_id, false)?;
        self.get_workspace(&req.ws_id)?;
        let paths = self.workspace_paths(&req.ws_id)?;
        let src = self.resolve_deliverable_path(&req.ws_id, &req.rel_path)?;
        let meta = fs::metadata(&src)?;
        if !meta.is_file() {
            return Err(WorkspaceError::UsageError(format!(
                "deliverable path is not a regular file: {}",
                req.rel_path
            )));
        }

        let canon_artifacts = paths.artifacts_dir.canonicalize().ok();
        let canon_outputs = paths.outputs.canonicalize().ok();
        let norm_rel = if let Some(ref ca) = canon_artifacts {
            if let Ok(stripped) = src.strip_prefix(ca) {
                stripped.to_string_lossy().replace('\\', "/")
            } else if let Some(ref co) = canon_outputs {
                src.strip_prefix(co)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| req.rel_path.clone())
            } else {
                req.rel_path.clone()
            }
        } else if let Some(ref co) = canon_outputs {
            src.strip_prefix(co)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| req.rel_path.clone())
        } else {
            req.rel_path.clone()
        };

        let tmp = tempfile::Builder::new().prefix("publish-").tempdir_in(self.home().tmp_dir())?;
        let frozen = tmp.path().join("file");
        aetherfs_apfs::clone_path(&src, &frozen)?;
        let blob = self.store.put_file(&frozen)?;
        let kind = resolve_artifact_kind(req.kind.as_deref(), &src)?;

        let tx = self.store.db().write_transaction()?;
        let existing = self
            .store
            .db()
            .get_artifact_by_path(&req.ws_id, &norm_rel)?;
        let now = now_rfc3339();
        let rec = ArtifactRecord {
            artifact_id: existing
                .as_ref()
                .map(|a| a.artifact_id.clone())
                .unwrap_or_else(|| format!("art-{}", random_hex(6))),
            ws_id: req.ws_id.clone(),
            rel_path: norm_rel.clone(),
            title: req.title.or_else(|| {
                PathBuf::from(&req.rel_path)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
            }),
            kind,
            summary: req.summary,
            blob_hash: Some(blob.hash.clone()),
            size_bytes: blob.logical_bytes,
            created_at: existing
                .map(|a| a.created_at)
                .unwrap_or_else(|| now.clone()),
            updated_at: now.clone(),
        };
        let version_num = self
            .store
            .db()
            .next_artifact_version_num(&req.ws_id, &norm_rel)?;
        let version = ArtifactVersionRecord {
            version_id: format!("ver-{}", random_hex(4)),
            ws_id: req.ws_id.clone(),
            rel_path: norm_rel.clone(),
            version_num,
            title: rec.title.clone().unwrap_or_else(|| norm_rel.clone()),
            kind: rec.kind.clone(),
            summary: rec.summary.clone().unwrap_or_default(),
            blob_hash: blob.hash,
            size_bytes: blob.logical_bytes,
            created_at: now.clone(),
        };
        self.store.db().insert_artifact_version(&version)?;
        self.store.db().upsert_artifact(&rec)?;
        tx.commit().map_err(aetherfs_cas::CasError::from)?;
        self.refresh_index_md(&req.ws_id)?;
        Ok(rec)
    }
}

/// Normalizes `artifacts/<rel>` or `outputs/<rel>` prefixes to the canonical stored artifact `rel_path`.
pub(crate) fn normalize_published_rel(rel: &str) -> String {
    let trimmed = rel.trim_start_matches("./");
    for prefix in ["artifacts/", "outputs/"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    trimmed.to_string()
}

fn resolve_artifact_kind(requested: Option<&str>, path: &Path) -> Result<String, WorkspaceError> {
    if let Some(k) = requested {
        let norm = k.trim().to_ascii_lowercase();
        if matches!(norm.as_str(), "doc" | "code" | "data" | "media" | "other") {
            return Ok(norm);
        }
        return Err(WorkspaceError::UsageError(format!(
            "invalid artifact kind `{k}` (expected doc, code, data, media, or other)"
        )));
    }
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let kind = match ext.as_str() {
        "md" | "markdown" | "txt" | "pdf" | "doc" | "docx" | "html" => "doc",
        "rs" | "py" | "ts" | "tsx" | "js" | "jsx" | "go" | "java" | "kt" | "c" | "cpp" | "h"
        | "sh" => "code",
        "json" | "yaml" | "yml" | "toml" | "csv" | "tsv" | "xml" | "parquet" | "db" => "data",
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "mp4" | "mov" | "mp3" | "wav" => "media",
        _ => "other",
    };
    Ok(kind.to_string())
}
