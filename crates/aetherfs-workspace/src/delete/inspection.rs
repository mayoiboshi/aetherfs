//! Walk only for explicit removal. Git supplies its ignore semantics; no
//! directory name by itself is evidence that a file can be rebuilt.
use super::history::Exports;
use crate::git_util::safe_join_rel;
use crate::retention::verified_git;
use crate::{RetentionRisk, WorkspaceError, WorkspaceManager};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

struct Pristine {
    manifest: BTreeMap<String, String>,
    backing: PathBuf,
    prefix: String,
}

impl Pristine {
    fn matches(&self, path: &Path, name: &str) -> Result<bool, WorkspaceError> {
        let Some(sub) = name.strip_prefix(&self.prefix) else {
            return Ok(false);
        };
        let Some(sig) = self.manifest.get(sub) else {
            return Ok(false);
        };
        let signature = |p: &Path| -> Result<String, WorkspaceError> {
            let meta = p.symlink_metadata()?;
            if meta.is_file() {
                Ok(format!(
                    "file:{}:{}",
                    meta.permissions().mode() & 0o7777,
                    aetherfs_cas::hash_file(p)?
                ))
            } else if meta.is_symlink() {
                Ok(format!(
                    "link:{}",
                    aetherfs_cas::hash_bytes(fs::read_link(p)?.as_os_str().as_encoded_bytes())
                ))
            } else {
                Ok(String::new())
            }
        };
        Ok(&signature(path)? == sig && &signature(&safe_join_rel(&self.backing, sub)?)? == sig)
    }
}

impl WorkspaceManager {
    pub(super) fn inspect_repo_files(
        &self,
        work: &Path,
        rel: &str,
        env_id: Option<&str>,
        mounts: &BTreeSet<String>,
        exports: &Exports,
    ) -> Result<Vec<RetentionRisk>, WorkspaceError> {
        let dir = safe_join_rel(work, rel)?;
        if dir.canonicalize()?
            != (if rel == "." {
                work.to_owned()
            } else {
                dir.clone()
            })
        {
            return Err(WorkspaceError::UsageError(
                "Repository directory changed".into(),
            ));
        }
        let env = if let Some(id) = env_id {
            let db = self.store.db();
            let base = db
                .get_env_base(id)?
                .ok_or_else(|| WorkspaceError::NotFound("dependency base".into()))?;
            Some(Pristine {
                manifest: db.imported_env_files(id)?.into_iter().collect(),
                backing: self.home().env_base_tree(id),
                prefix: format!("{}/", base.mount_relpath.trim_end_matches('/')),
            })
        } else {
            None
        };
        let mut issues = Vec::new();
        let full = |name: &str| {
            if rel == "." {
                name.to_owned()
            } else {
                format!("{rel}/{name}")
            }
        };
        let status = verified_git(
            &dir,
            &[
                "-c",
                "core.untrackedCache=false",
                "status",
                "--porcelain=v1",
                "--ignored",
                "--untracked-files=all",
                "--no-renames",
                "-z",
            ],
        )?;
        let invalid = || WorkspaceError::GitFailed("Cannot verify repository paths".into());
        for entry in status.split('\0').filter(|s| !s.is_empty()) {
            let name = entry.get(3..).ok_or_else(invalid)?;
            let ignored = entry.starts_with("!! ");
            if !ignored && !entry.starts_with("?? ") {
                issues.push(RetentionRisk::local(
                    "working_tree",
                    Some(rel),
                    &full(name),
                    "preserve_changes",
                ));
                continue;
            }
            let path = safe_join_rel(&dir, name.trim_end_matches('/'))?;
            for item in WalkDir::new(&path)
                .follow_links(false)
                .follow_root_links(false)
            {
                let item = item.map_err(std::io::Error::other)?;
                if item.file_type().is_dir() {
                    continue;
                }
                let name = item
                    .path()
                    .strip_prefix(&dir)
                    .map_err(|_| invalid())?
                    .to_str()
                    .ok_or_else(invalid)?;
                let file = full(name);
                if mounts.contains(&file) || exports.covers_file(work, &file) {
                    continue;
                }
                if let Some(base) = &env
                    && base.matches(item.path(), name)?
                {
                    continue;
                }
                let mut issue = RetentionRisk::local(
                    if ignored {
                        "ignored_file"
                    } else {
                        "untracked_file"
                    },
                    Some(rel),
                    &file,
                    "preserve_changes",
                );
                issue.bytes = Some(item.path().symlink_metadata()?.len());
                issues.push(issue);
            }
        }
        // Changes hidden from status by index flags cannot safely be called clean.
        for row in verified_git(&dir, &["ls-files", "-v", "-z"])?
            .split('\0')
            .filter(|s| !s.is_empty())
        {
            if row.as_bytes()[0].is_ascii_lowercase() || row.starts_with("S ") {
                let file = full(row.get(2..).ok_or_else(invalid)?);
                issues.push(RetentionRisk::local(
                    "unchecked_index",
                    Some(rel),
                    &file,
                    "verify_repository",
                ));
            }
        }
        Ok(issues)
    }
}
