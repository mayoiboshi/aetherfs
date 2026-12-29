//! Evidence used only by destructive operations. Never ask a remote for missing objects.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use aetherfs_cas::WorkspaceRepoRecord;
use serde::{Deserialize, Serialize};

use crate::git_util::git_command;
use crate::{RetentionRisk, WorkspaceError};

impl RetentionRisk {
    pub(crate) fn local(kind: &str, repo: Option<&str>, path: &str, action: &str) -> Self {
        Self {
            kind: kind.into(),
            repo: repo.map(str::to_owned),
            path: path.into(),
            bytes: None,
            independent_copy: false,
            action: action.into(),
        }
    }
}

fn local(dir: &Path) -> Command {
    let mut cmd = git_command(dir);
    cmd.arg("--git-dir=.git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    cmd
}

pub(crate) fn verified_git(dir: &Path, args: &[&str]) -> Result<String, WorkspaceError> {
    let out = local(dir).args(args).output()?;
    // Git can exit successfully while warning it skipped a broken reference.
    if !out.status.success() || !out.stderr.is_empty() {
        return Err(WorkspaceError::GitFailed(format!(
            "Cannot verify git {}",
            args[0]
        )));
    }
    String::from_utf8(out.stdout)
        .map_err(|_| WorkspaceError::GitFailed("Non-UTF-8 Git metadata".into()))
}

fn oid(value: &str) -> Result<String, WorkspaceError> {
    if matches!(value.len(), 40 | 64) && value.bytes().all(|x| x.is_ascii_hexdigit()) {
        Ok(value.to_owned())
    } else {
        Err(WorkspaceError::GitFailed(
            "Invalid Git object identity".into(),
        ))
    }
}

/// Include all stash entries, not just the tip exposed by for-each-ref. Keep
/// the references separate from the reflog so a reset cannot hide new work.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GitRefs {
    pub refs: BTreeMap<String, String>,
    pub log: BTreeSet<String>,
}

impl GitRefs {
    pub fn read(dir: &Path) -> Result<Self, WorkspaceError> {
        let mut refs = BTreeMap::new();
        refs.insert(
            "HEAD".into(),
            oid(verified_git(dir, &["rev-parse", "--verify", "HEAD^{commit}"])?.trim())?,
        );
        let listing = verified_git(
            dir,
            &[
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(objecttype)",
            ],
        )?;
        for row in listing.lines() {
            let mut fields = row.split('\0');
            let name = fields.next().unwrap_or_default();
            let hash = oid(fields.next().unwrap_or_default())?;
            if !name.starts_with("refs/") || fields.next().unwrap_or_default().is_empty() {
                return Err(WorkspaceError::GitFailed(
                    "Unresolved local reference".into(),
                ));
            }
            refs.insert(name.to_string(), hash);
        }
        if refs.contains_key("refs/stash") {
            let stashes = verified_git(dir, &["stash", "list", "--format=%H"])?;
            for (i, hash) in stashes.lines().enumerate() {
                refs.insert(format!("stash@{{{i}}}"), oid(hash)?);
            }
        }
        let log = verified_git(dir, &["reflog", "show", "--all", "--format=%H"])?
            .lines()
            .map(oid)
            .collect::<Result<_, _>>()?;
        Ok(Self { refs, log })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RepoImport {
    original: GitRefs,
    origin: Option<(u64, u64)>,
    base: String,
}

fn identity(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::symlink_metadata(path.join(".git")).ok()?;
    meta.is_dir().then_some((meta.dev(), meta.ino()))
}

impl RepoImport {
    pub fn capture(dir: &Path, repo: &WorkspaceRepoRecord) -> Result<Self, WorkspaceError> {
        Ok(Self {
            original: GitRefs::read(dir)?,
            origin: identity(Path::new(&repo.origin_path)),
            base: repo.base_commit.clone(),
        })
    }
}

/// One observation per independent source and deletion check. Traverse
/// commit ancestry at most once, even when many snapshots share a reflog.
#[derive(Default)]
pub(crate) struct Sources(BTreeMap<std::path::PathBuf, Evidence>);

struct Evidence {
    identity: Option<(u64, u64)>,
    direct: BTreeSet<String>,
    stashes: BTreeSet<String>,
    history: Option<BTreeSet<String>>,
}

impl Evidence {
    fn signature(&self) -> Result<String, WorkspaceError> {
        Ok(aetherfs_cas::hash_bytes(&serde_json::to_vec(&(
            self.identity,
            &self.direct,
            &self.stashes,
        ))?))
    }
    fn read(path: &Path) -> Result<Self, WorkspaceError> {
        if !path.is_absolute()
            || identity(path).is_none()
            || path.join(".git/objects/info/alternates").try_exists()?
            || path.join(".git/commondir").try_exists()?
        {
            return Err(WorkspaceError::GitFailed(
                "No independent Git source".into(),
            ));
        }
        let listing = verified_git(
            path,
            &[
                "for-each-ref",
                "--format=%(objectname)%00%(objecttype)",
                "refs/heads",
                "refs/tags",
            ],
        )?;
        let direct = listing
            .lines()
            .map(|s| oid(s.split('\0').next().unwrap_or("")))
            .collect::<Result<_, _>>()?;
        let stashes = verified_git(path, &["stash", "list", "--format=%H"])?
            .lines()
            .map(oid)
            .collect::<Result<_, _>>()?;
        Ok(Self {
            identity: identity(path),
            direct,
            stashes,
            history: None,
        })
    }

    fn contains(&mut self, path: &Path, object: &str) -> bool {
        if self.direct.contains(object) || self.stashes.contains(object) {
            return true;
        }
        // Only branch/tag ancestry, not unreachable objects, reflogs or remote guesses.
        self.history
            .get_or_insert_with(|| {
                verified_git(path, &["rev-list", "--branches", "--tags"])
                    .map(|list| list.lines().map(str::to_owned).collect())
                    .unwrap_or_default()
            })
            .contains(object)
    }
}

impl Sources {
    pub(crate) fn observations(
        &self,
    ) -> Result<BTreeMap<std::path::PathBuf, String>, WorkspaceError> {
        self.0
            .iter()
            .map(|(path, e)| Ok((path.clone(), e.signature()?)))
            .collect()
    }
    pub(crate) fn check_refs(
        &mut self,
        dir: &Path,
        rel: &str,
        base: &str,
        imported: Option<&RepoImport>,
        binding: Option<&WorkspaceRepoRecord>,
        data: &Path,
    ) -> Result<Vec<RetentionRisk>, WorkspaceError> {
        let live = GitRefs::read(dir)?;
        let imported = imported.filter(|import| import.base == base);
        let origin = binding.and_then(|record| {
            let p = Path::new(&record.origin_path);
            let canonical = p.canonicalize().ok()?;
            if canonical.starts_with(data) || canonical == dir || !p.is_absolute() {
                return None;
            }
            let id = identity(p)?;
            if let Some(old) = imported
                && old.origin != Some(id)
            {
                return None;
            }
            Some(canonical)
        });
        let mut proof = if let Some(path) = &origin {
            if !self.0.contains_key(path) {
                self.0.insert(path.clone(), Evidence::read(path)?);
            }
            self.0.get_mut(path).map(|e| (path, e))
        } else {
            None
        };
        let mut known = BTreeSet::new();
        if !base.is_empty() {
            let found = verified_git(
                dir,
                &[
                    "rev-parse",
                    "--verify",
                    &format!("{}^{{commit}}", oid(base)?),
                ],
            )?;
            if found.trim() != base {
                return Err(WorkspaceError::GitFailed("Unknown baseline".into()));
            }
        }
        let mut risks = Vec::new();
        // Report the useful branch/tag or stash label rather than duplicating
        // HEAD, refs/stash and reflog aliases for the very same work.
        let mut review = |name: &str, hash: &str| {
            if !known.insert(hash.to_owned()) {
                return;
            }
            if proof
                .as_mut()
                .is_some_and(|(path, e)| e.contains(path, hash))
            {
                return;
            }
            let kind = if name.starts_with("stash@") {
                "stash"
            } else if imported.is_some_and(|i| i.original.refs.values().any(|h| h == hash)) {
                "inherited_ref"
            } else {
                "git_ref"
            };
            risks.push(RetentionRisk::local(
                kind,
                Some(rel),
                &format!("{name} ({})", &hash[..12]),
                "preserve_git_history",
            ));
        };
        for (name, hash) in &live.refs {
            if name != "HEAD" && name != "refs/stash" {
                review(name, hash);
            }
        }
        for (name, hash) in &live.refs {
            review(name, hash);
        }
        // Inherited historical log entries are not new work. Live inherited
        // references above must still exist independently at removal time.
        for hash in &live.log {
            if !imported.is_some_and(|i| i.original.log.contains(hash)) {
                review("reflog", hash);
            }
        }
        Ok(risks)
    }
}

pub(crate) fn recheck(path: &Path, signature: &str) -> bool {
    Evidence::read(path)
        .and_then(|e| e.signature())
        .is_ok_and(|hash| hash == signature)
}
