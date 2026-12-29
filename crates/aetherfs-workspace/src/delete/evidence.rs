//! Recheck the ordinary files, repository metadata and export receipts
//! that an approved removal relies on, independently of the working tree.
use super::history::Exports;
use super::{ImportBaseline, PREFLIGHT_FILE_LIMIT, history};
use crate::git_util::safe_join_rel;
use crate::{RetentionRisk, WorkspaceError, WorkspaceManager};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, serde::Serialize)]
pub(crate) struct Copies {
    pub(super) git: BTreeMap<PathBuf, String>,
    files: BTreeMap<PathBuf, String>,
    pub(super) exports: Option<String>,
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
    pub(super) fn inspect_git_files(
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
                        "config"
                            | "config.worktree"
                            | "description"
                            | "info/exclude"
                            | "info/attributes"
                            | "info/sparse-checkout"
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

    pub(super) fn inspect_import(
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
    pub(super) fn still_present(&self, mgr: &WorkspaceManager, id: &str) -> bool {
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
