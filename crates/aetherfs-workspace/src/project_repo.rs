//! Template edits affect future spawns only. Workspace bindings and snapshot
//! metadata are deliberately never derived again from a changed template.
use std::path::Path;

use aetherfs_cas::{CasError, ProjectRepoRecord};
use serde::Serialize;

use crate::git_util::{now_rfc3339, validate_component};
use crate::project::{normalize_repo_rel_path, resolve_commit, validate_repo_origin};
use crate::remote::resolve_remote_commit;
use crate::{WorkspaceError, WorkspaceManager};

pub enum ProjectRepoAction {
    Update {
        new_rel_path: Option<String>,
        default_ref: Option<String>,
    },
    Remove,
}

#[derive(Debug, Serialize)]
pub struct ProjectRepoChange {
    pub before: ProjectRepoRecord,
    pub after: Option<ProjectRepoRecord>,
    pub resolved_commit: Option<String>,
    pub changed: bool,
    pub dry_run: bool,
}

fn stale() -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code: "PROJECT_REPO_CHANGED",
        message: "This template repository has changed or been removed.".into(),
        recovery: "Refresh the project template and review the current entry.".into(),
        next_command: None,
    }
}

pub(crate) fn check_destination(
    entries: &[ProjectRepoRecord],
    old: Option<&str>,
    dest: &str,
) -> Result<(), WorkspaceError> {
    // A root repository can have separately registered children. For other
    // entries avoid ambiguous ownership, including on case-insensitive APFS.
    let target = dest.to_lowercase();
    for entry in entries {
        if Some(entry.rel_path.as_str()) == old {
            continue;
        }
        let key = entry.rel_path.to_lowercase();
        if key == target
            || (key != "."
                && target != "."
                && (Path::new(&key).starts_with(&target) || Path::new(&target).starts_with(&key)))
        {
            return Err(WorkspaceError::PolicyRefusal {
                code: "PROJECT_REPO_CONFLICT",
                message: format!("Template path {dest} conflicts with {}", entry.rel_path),
                recovery: "Choose a separate directory or edit the registered template.".into(),
                next_command: None,
            });
        }
    }
    Ok(())
}

impl WorkspaceManager {
    pub(crate) fn register_project_repo(
        &self,
        record: ProjectRepoRecord,
    ) -> Result<ProjectRepoRecord, WorkspaceError> {
        let _maintenance = self.home().maintenance_guard(false)?;
        let id = &record.project_id;
        let _project = self.asset_lock(id)?;
        let db = self.store.db();
        let tx = db.write_transaction()?;
        let mut project = db
            .get_project(id)?
            .ok_or_else(|| WorkspaceError::NotFound(format!("project {id}")))?;
        let entries = db.list_project_repos(id)?;
        // Retrying a successful add is idempotent, but adding is not editing.
        if let Some(prior) = entries.iter().find(|r| {
            r.rel_path == record.rel_path
                && r.origin_path == record.origin_path
                && r.default_ref == record.default_ref
        }) {
            return Ok(prior.clone());
        }
        check_destination(&entries, None, &record.rel_path)?;
        db.insert_project_repo(&record)?;
        project.updated_at = now_rfc3339();
        db.update_project(&project)?;
        tx.commit().map_err(CasError::from)?;
        Ok(record)
    }

    pub fn project_change_repo(
        &self,
        project_id: &str,
        rel_path: &str,
        action: ProjectRepoAction,
        expected: Option<&ProjectRepoRecord>,
        dry_run: bool,
    ) -> Result<ProjectRepoChange, WorkspaceError> {
        validate_component(project_id, "project_id")?;
        let _maintenance = self.home().maintenance_guard(false)?;
        let db = self.store.db();
        // Older versions could register keys such as "repos//api". Prefer
        // the exact persisted key so those entries can still be repaired.
        let stored = match db.get_project_repo(project_id, rel_path)? {
            Some(row) => Some(row),
            None => {
                let normalized = normalize_repo_rel_path(rel_path, true)?;
                if normalized == rel_path {
                    None
                } else {
                    db.get_project_repo(project_id, &normalized)?
                }
            }
        };
        let before = stored.ok_or_else(|| {
            if expected.is_some() {
                stale()
            } else {
                WorkspaceError::NotFound(format!(
                    "template repository {rel_path} in project {project_id}"
                ))
            }
        })?;
        if expected.is_some_and(|e| e != &before) {
            return Err(stale());
        }
        let key = &before.rel_path;

        // Do not scan or fetch an origin to rename or detach a stale entry.
        // Validate a requested revision before taking SQLite's write lock.
        let mut resolved_commit = None;
        let after = match action {
            ProjectRepoAction::Remove => None,
            ProjectRepoAction::Update {
                new_rel_path,
                default_ref,
            } => {
                if new_rel_path.is_none() && default_ref.is_none() {
                    return Err(WorkspaceError::UsageError(
                        "Supply a new repository path or a default ref.".into(),
                    ));
                }
                let mut row = before.clone();
                if let Some(path) = new_rel_path {
                    row.rel_path = normalize_repo_rel_path(&path, true)?;
                }
                if let Some(rev) = default_ref {
                    let (label, oid) = self.template_baseline(&before, rev.trim())?;
                    row.default_ref = label;
                    resolved_commit = Some(oid);
                }
                Some(row)
            }
        };

        // Serialize with project deletion and recheck the exact entry, including
        // creation time, so stale dialogs cannot change a replacement.
        let _project = self.asset_lock(project_id)?;
        let tx = if dry_run {
            db.unchecked_transaction()?
        } else {
            db.write_transaction()?
        };
        if db.get_project_repo(project_id, key)?.as_ref() != Some(&before) {
            return Err(stale());
        }
        if let Some(next) = &after
            && next.rel_path != *key
        {
            check_destination(
                &db.list_project_repos(project_id)?,
                Some(key),
                &next.rel_path,
            )?;
        }
        let changed = after.as_ref() != Some(&before);
        if changed && !dry_run {
            let applied = match &after {
                Some(next) => {
                    db.edit_project_repo(project_id, key, &next.rel_path, &next.default_ref)?
                }
                None => db.delete_project_repo(project_id, key)?,
            };
            if !applied {
                return Err(stale());
            }
            let mut project = db.get_project(project_id)?.ok_or_else(stale)?;
            project.updated_at = now_rfc3339();
            db.update_project(&project)?;
        }
        tx.commit().map_err(CasError::from)?;
        Ok(ProjectRepoChange {
            before,
            after,
            resolved_commit,
            changed,
            dry_run,
        })
    }

    pub(crate) fn template_baseline(
        &self,
        entry: &ProjectRepoRecord,
        rev: &str,
    ) -> Result<(String, String), WorkspaceError> {
        if rev.is_empty()
            || rev.starts_with('-')
            || rev.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(WorkspaceError::InvalidTemplateRef);
        }
        let origin = validate_repo_origin(Path::new(&entry.origin_path), self.home().root())
            .map_err(|_| WorkspaceError::PolicyRefusal {
                code: "PROJECT_REPO_UNAVAILABLE",
                message: "Cannot verify the registered source repository.".into(),
                recovery: "Check the source before changing its ref. Renaming or removing this entry is still possible.".into(),
                next_command: None,
            })?;
        let mirror = origin.starts_with(self.home().bases_dir().join("git-remotes"));
        // Match add-repo's pinned URL semantics, without moving a shared
        // mirror's HEAD or contacting the network during a template edit.
        let pin = mirror && rev != "HEAD";
        let oid = if pin {
            resolve_remote_commit(&origin, Some(rev))
        } else {
            resolve_commit(&origin, Some(rev))
        }
        .map_err(|_| WorkspaceError::InvalidTemplateRef)?;
        Ok((if pin { oid.clone() } else { rev.to_owned() }, oid))
    }
}
