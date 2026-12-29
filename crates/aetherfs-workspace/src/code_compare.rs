//! Read-only comparison points for a live Git checkout. The delivery commit
//! can belong solely to a bundle when a dirty worktree was frozen.
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::code_view::{git_change_status_map, git_raw_stdout};
use crate::git_util::git_command;
use crate::{DeliveryDetail, WorkspaceError, WorkspaceManager};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeComparison {
    #[default]
    Cumulative,
    Uncommitted,
    SinceDelivery,
}

impl WorkspaceManager {
    /// Checkpoints, preflights and revoked deliveries must not advance this cursor.
    /// Only load Git records and plans. Do not read the artifact review or
    /// scan the workspace snapshot (which may include large dependency trees).
    pub fn latest_code_delivery(
        &self,
        ws_id: &str,
    ) -> Result<Option<DeliveryDetail>, WorkspaceError> {
        let db = self.store.db();
        let Some(delivery) = db.latest_active_delivery(ws_id)? else {
            return Ok(None);
        };
        Ok(Some(DeliveryDetail {
            storage_review: None,
            repos: db.list_delivery_repos(&delivery.delivery_id)?,
            plans: db.list_apply_plans(Some(&delivery.delivery_id), None)?,
            delivery,
            artifacts: Vec::new(),
            artifact_review: Vec::new(),
        }))
    }

    pub(crate) fn comparison_delivery(
        &self,
        ws_id: &str,
        comparison: CodeComparison,
    ) -> Result<Option<DeliveryDetail>, WorkspaceError> {
        match comparison {
            CodeComparison::SinceDelivery => self.latest_code_delivery(ws_id),
            _ => Ok(None),
        }
    }

    /// Missing baselines must not be reported as a zero-change result.
    pub fn count_changes_since_delivery(
        &self,
        dir: &Path,
        rel: &str,
        delivery: &DeliveryDetail,
    ) -> Result<Option<usize>, WorkspaceError> {
        let compared = Comparison::load(
            self,
            dir,
            rel,
            None,
            CodeComparison::SinceDelivery,
            Some(delivery),
        )?;
        Ok(compared.has_base().then_some(compared.changes.len()))
    }
}

pub(crate) struct Comparison {
    pub changes: HashMap<String, char>,
    baseline: Option<String>,
    frozen: Option<FrozenBase>,
}

impl Comparison {
    pub fn load(
        mgr: &WorkspaceManager,
        dir: &Path,
        rel: &str,
        base: Option<&str>,
        comparison: CodeComparison,
        delivery: Option<&DeliveryDetail>,
    ) -> Result<Self, WorkspaceError> {
        if comparison == CodeComparison::SinceDelivery {
            if let Some(d) = delivery
                && let Some(repo) = d.repos.iter().find(|r| r.rel_path == rel)
            {
                let frozen = FrozenBase::open(mgr, dir, repo, &d.delivery.ws_id)?;
                return Ok(Self {
                    changes: frozen.changes(mgr, rel)?,
                    baseline: Some(repo.candidate_commit.clone()),
                    frozen: Some(frozen),
                });
            }
            // A repo added after the freeze has no meaningful comparison yet.
            return Ok(Self {
                changes: HashMap::new(),
                baseline: None,
                frozen: None,
            });
        }
        let fixed = base.filter(|s| !s.is_empty() && comparison == CodeComparison::Cumulative);
        Ok(Self {
            changes: git_change_status_map(dir, fixed),
            baseline: Some(fixed.unwrap_or("HEAD").to_owned()),
            frozen: None,
        })
    }

    pub fn has_base(&self) -> bool {
        self.baseline.is_some()
    }

    pub fn before(&self, dir: &Path, path: &str) -> Option<Vec<u8>> {
        let spec = format!("{}:{path}", self.baseline.as_ref()?);
        if let Some(g) = &self.frozen {
            return g.output(&["cat-file", "blob", &spec]).ok();
        }
        git_raw_stdout(dir, &["cat-file", "blob", &spec])
    }
}

fn invalid() -> WorkspaceError {
    WorkspaceError::GitFailed("Cannot compare this repository with its latest delivery".into())
}

struct FrozenBase {
    dir: std::path::PathBuf,
    commit: String,
    workspace: String,
    objects: Option<TempDir>,
}

impl FrozenBase {
    fn command(&self) -> Command {
        let mut cmd = git_command(&self.dir);
        cmd.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1");
        if let Some(stage) = &self.objects {
            cmd.env("GIT_OBJECT_DIRECTORY", stage.path()).env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                self.dir.join(".git/objects"),
            );
        }
        cmd
    }

    fn output(&self, args: &[&str]) -> Result<Vec<u8>, WorkspaceError> {
        let out = self.command().args(args).output()?;
        out.status
            .success()
            .then_some(out.stdout)
            .ok_or_else(invalid)
    }

    fn open(
        mgr: &WorkspaceManager,
        dir: &Path,
        repo: &aetherfs_cas::DeliveryRepoRecord,
        workspace: &str,
    ) -> Result<Self, WorkspaceError> {
        let oid = &repo.candidate_commit;
        if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let mut result = Self {
            dir: dir.to_path_buf(),
            commit: oid.clone(),
            workspace: workspace.into(),
            objects: None,
        };
        let check = format!("{oid}^{{commit}}");
        if result.output(&["cat-file", "-e", &check]).is_err() {
            // Never fetch into the workspace or change refs, its index, or HEAD.
            let bundle = Path::new(&repo.candidate_bundle_path);
            if !bundle.starts_with(mgr.home().delivery_dir(&repo.delivery_id))
                || !bundle.symlink_metadata().is_ok_and(|m| m.is_file())
            {
                return Err(invalid());
            }
            result.objects = Some(
                tempfile::Builder::new()
                    .prefix("compare-objects-")
                    .tempdir_in(mgr.home().tmp_dir())?,
            );
            result.output(&["bundle", "unbundle", &repo.candidate_bundle_path])?;
            result.output(&["cat-file", "-e", &check])?;
        }
        Ok(result)
    }

    fn changes(
        &self,
        mgr: &WorkspaceManager,
        rel: &str,
    ) -> Result<HashMap<String, char>, WorkspaceError> {
        let raw = self.output(&[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--name-status",
            "-z",
            &self.commit,
            "--",
        ])?;
        let mut map = parse_pairs(&raw)?;
        let mut unindexed = Vec::new();
        let others = self.output(&["ls-files", "--others", "--exclude-standard", "-z"])?;
        // Match delivery creation: root artifact drafts are published separately.
        let skip_artifacts = rel == "." && mgr.store().db().managed_artifacts(&self.workspace)?;
        for p in others.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            if skip_artifacts && p.starts_with(b"artifacts/") {
                continue;
            }
            let path = std::str::from_utf8(p).map_err(|_| invalid())?.to_owned();
            // A file frozen while untracked looks deleted to the live index
            // even when the exact frozen bytes are still on disk.
            if map.get(&path) == Some(&'D') {
                unindexed.push(path);
            } else {
                map.entry(path).or_insert('A');
            }
        }
        if !unindexed.is_empty() {
            let stage = tempfile::Builder::new()
                .prefix("compare-index-")
                .tempdir_in(mgr.home().tmp_dir())?;
            let git = || {
                let mut c = self.command();
                c.env("GIT_INDEX_FILE", stage.path().join("index"));
                c
            };
            if !git()
                .args(["read-tree", &self.commit])
                .output()?
                .status
                .success()
            {
                return Err(invalid());
            }
            for path in &unindexed {
                map.remove(path);
            }
            for paths in unindexed.chunks(64) {
                let output = git()
                    .args([
                        "--literal-pathspecs",
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--no-renames",
                        "--name-status",
                        "-z",
                        "--",
                    ])
                    .args(paths)
                    .output()?;
                if !output.status.success() {
                    return Err(invalid());
                }
                map.extend(parse_pairs(&output.stdout)?);
            }
        }
        Ok(map)
    }
}

fn parse_pairs(raw: &[u8]) -> Result<HashMap<String, char>, WorkspaceError> {
    let mut map = HashMap::new();
    let mut rows = raw.split(|b| *b == 0).filter(|p| !p.is_empty());
    while let Some(status) = rows.next() {
        let path = std::str::from_utf8(rows.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
        let kind = match status {
            b"A" => 'A',
            b"D" => 'D',
            b"T" => 'T',
            _ => 'M',
        };
        map.insert(path.to_owned(), kind);
    }
    Ok(map)
}
