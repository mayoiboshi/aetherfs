//! Current local Git facts are separate from the immutable delivery receipt.
use super::{FrozenPlanBody, PlanGitRepoItem, TargetAnchor};
use crate::DeliveryDetail;
use crate::git_util::git_command;
use aetherfs_cas::ApplyPlanRecord;
use serde::Serialize;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Serialize)]
pub struct GitDestination {
    pub rel_path: String,
    pub origin_path: String,
    pub target_branch: String,
    pub candidate_commit: String,
    pub branch_commit: Option<String>,
    pub main_commit: Option<String>,
    pub branch_status: &'static str,
    pub main_status: &'static str,
    pub tree_status: &'static str,
    pub candidate_tree: Option<String>,
    pub main_tree: Option<String>,
    pub checked_at: Option<String>,
}

fn local_git(origin: &Path) -> Command {
    let mut cmd = git_command(origin);
    cmd.arg("--git-dir=.git")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn is_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

impl GitDestination {
    fn check(&mut self, item: &PlanGitRepoItem) {
        self.checked_at = Some(crate::git_util::now_rfc3339());
        let path = Path::new(&self.origin_path);
        let git = path.join(".git");
        if !path.is_absolute()
            || !is_oid(&self.candidate_commit)
            || !git.symlink_metadata().is_ok_and(|m| m.is_dir())
            || !TargetAnchor::matches(&item.git_anchor, &git)
        {
            return;
        }
        // Inspect explicit local heads, including packed refs. Never switch
        // branches, consult a remote, or use the caller's current checkout.
        let Ok(out) = local_git(path)
            .args([
                "for-each-ref",
                "--format=%(refname)%00%(objectname)",
                "refs/heads/main",
                &item.target_ref,
            ])
            .stderr(Stdio::piped())
            .output()
        else {
            return;
        };
        if !out.status.success() || !out.stderr.is_empty() {
            return;
        }
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let Some((name, oid)) = line.split_once('\0') else {
                return;
            };
            if !is_oid(oid) {
                return;
            }
            if name == "refs/heads/main" {
                self.main_commit = Some(oid.to_owned());
            }
            if name == item.target_ref {
                self.branch_commit = Some(oid.to_owned());
            }
        }
        self.branch_status = match self.branch_commit.as_deref() {
            None => "missing",
            Some(oid) if oid == self.candidate_commit => "unchanged",
            Some(_) => "moved",
        };
        let Some(main) = self.main_commit.as_deref() else {
            self.main_status = "no_main";
            return;
        };
        // A squash or rebase can produce the exact tree with different parents.
        // Resolve immutable OIDs from the observation above. Never compare a
        // changing branch name or infer commit reachability from equal trees.
        if let Ok(trees) = local_git(path)
            .args([
                "rev-parse",
                &format!("{}^{{tree}}", self.candidate_commit),
                &format!("{main}^{{tree}}"),
            ])
            .stderr(Stdio::piped())
            .output()
            && trees.status.success()
            && trees.stderr.is_empty()
            && let Ok(lines) = std::str::from_utf8(&trees.stdout)
            && let [candidate, current] = lines.lines().collect::<Vec<_>>().as_slice()
            && is_oid(candidate)
            && is_oid(current)
        {
            self.candidate_tree = Some((*candidate).into());
            self.main_tree = Some((*current).into());
            self.tree_status = if candidate == current {
                "identical"
            } else {
                "different"
            };
        }
        // A review branch can advance, be reset or disappear after a merge.
        // Always check the frozen candidate against the observed main tip.
        let result = local_git(path)
            .args(["merge-base", "--is-ancestor", &self.candidate_commit, main])
            .stdout(Stdio::null())
            .status();
        self.main_status = match result.ok().and_then(|s| s.code()) {
            Some(0) => "merged",
            Some(1) if !git.join("shallow").exists() => "not_merged",
            _ => "unknown",
        };
    }
}

impl DeliveryDetail {
    /// Use the plan's actual per-repository targets. The default branch on
    /// DeliveryRepoRecord can be overridden at preview time.
    pub fn git_destinations(&self, plan: &ApplyPlanRecord) -> Vec<GitDestination> {
        if plan.delivery_id != self.delivery.delivery_id
            || plan.ws_id != self.delivery.ws_id
            || plan.mode != "git"
        {
            return Vec::new();
        }
        let Ok(body) = serde_json::from_str::<FrozenPlanBody>(&plan.plan_json) else {
            return Vec::new();
        };
        if body.mode != "git" {
            return Vec::new();
        }
        body.repos
            .iter()
            .filter_map(|item| {
                let branch = item.target_ref.strip_prefix("refs/heads/")?;
                let mut result = GitDestination {
                    rel_path: item.rel_path.clone(),
                    origin_path: item.origin_path.clone(),
                    target_branch: branch.into(),
                    candidate_commit: item.candidate_commit.clone(),
                    branch_commit: None,
                    main_commit: None,
                    branch_status: "unknown",
                    main_status: "unknown",
                    tree_status: "unknown",
                    candidate_tree: None,
                    main_tree: None,
                    checked_at: None,
                };
                if matches!(plan.status.as_str(), "applied" | "completed")
                    && self.repos.iter().any(|repo| {
                        repo.rel_path == item.rel_path
                            && repo.origin_path == item.origin_path
                            && repo.candidate_commit == item.candidate_commit
                    })
                {
                    result.check(item);
                }
                Some(result)
            })
            .collect()
    }
}

impl DeliveryDetail {
    /// A preview, a revoked delivery and a local publication are never proof
    /// that the destination still contains these bytes.
    pub(crate) fn verified_exports(
        &self,
        home: &Path,
        exports: &mut std::collections::BTreeSet<(String, String)>,
    ) {
        if self.delivery.is_revoked() {
            return;
        }
        for plan in &self.plans {
            if plan.mode != "directory"
                || !matches!(plan.status.as_str(), "applied" | "completed")
                || plan.ws_id != self.delivery.ws_id
                || plan.delivery_id != self.delivery.delivery_id
            {
                continue;
            }
            let Ok(body) = serde_json::from_str::<FrozenPlanBody>(&plan.plan_json) else {
                continue;
            };
            let Some(target) = plan.target_dir.as_deref().map(Path::new) else {
                continue;
            };
            let Some(anchor) = &body.directory_anchor else {
                continue;
            };
            // A previously nonexistent destination was pinned to its existing parent.
            if body.mode != "directory"
                || plan.target_dir != body.target_dir
                || !target.is_absolute()
                || target.starts_with(home)
                || !target.starts_with(&anchor.path)
                || !TargetAnchor::matches(&body.directory_anchor, &anchor.path)
                || target.canonicalize().ok().as_deref() != Some(target)
            {
                continue;
            }
            for file in body.files {
                if !self.artifacts.iter().any(|v| {
                    v.rel_path == file.rel_path
                        && v.version_id == file.version_id
                        && v.blob_hash == file.blob_hash
                }) {
                    continue;
                }
                let Ok(p) = crate::git_util::safe_join_rel(target, &file.rel_path) else {
                    continue;
                };
                if p.symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() as i64 == file.size_bytes)
                    && p.canonicalize().ok().as_ref() == Some(&p)
                    && aetherfs_cas::hash_file(&p).is_ok_and(|h| h == file.blob_hash)
                {
                    exports.insert((file.rel_path, file.blob_hash));
                }
            }
        }
    }
}
