use std::fs;
use std::io::Write;
use std::path::Path;

use crate::{WorkspaceError, WorkspaceManager};

use aetherfs_apfs::{FileIdentity, IdentityMatch};
use aetherfs_cas::{scratch_identity, scratch_object};

impl WorkspaceManager {
    pub(crate) fn scratch_binding(
        &self,
        id: &str,
        work: &Path,
    ) -> Result<Option<(String, FileIdentity, IdentityMatch)>, WorkspaceError> {
        let Some(saved) = self.store.db().scratch_identity(id)? else {
            return Ok(None);
        };
        let Some(current) = scratch_object(work) else {
            return Ok(None);
        };
        let state = current.compare(&saved);
        Ok(Some((saved, current, state)))
    }

    pub(crate) fn managed_scratch(&self, id: &str, work: &Path) -> Result<bool, WorkspaceError> {
        let Some((_, _, state)) = self.scratch_binding(id, work)? else {
            return Ok(false);
        };
        if state == IdentityMatch::DeviceChanged && self.store.db().confirms_scratch_owner(id)? {
            // Neither silently store several GB of caches nor discard data
            // before the caller has reviewed the old device-only binding.
            return Err(WorkspaceError::PolicyRefusal {
                code: "SCRATCH_DEVICE_CHANGED",
                message: format!("Legacy device number changed for {id}/scratch"),
                recovery:
                    "Review the workspace identity before excluding scratch from checkpoints."
                        .into(),
                next_command: Some(format!("afs repair --identities --ws {id} --json")),
            });
        }
        if state == IdentityMatch::Legacy && self.get_workspace(id)?.head_snapshot_id.is_some() {
            return Ok(self.store.db().confirms_scratch_owner(id)?);
        }
        Ok(state.trusted())
    }

    pub(crate) fn restore_scratch(
        &self,
        snap_id: &str,
        work: &Path,
    ) -> Result<Option<String>, WorkspaceError> {
        if !self.store.db().snapshot_has_scratch(snap_id)? {
            return Ok(None);
        }
        fs::create_dir(work.join("scratch"))?;
        Ok(scratch_identity(work))
    }
}

/// Non-destructively creates the standard non-Git workspace skeleton (`inputs/`, `docs/`,
/// `repos/`, `artifacts/`, `scratch/`) and starter `AGENTS.md` / `STATUS.md` (only when absent).
pub fn ensure_standard_workspace_layout(
    work_dir: &Path,
    ws_name: &str,
) -> Result<(), WorkspaceError> {
    create_layout(work_dir, ws_name).map(|_| ())
}

pub(crate) fn create_layout(
    work_dir: &Path, ws_name: &str,
) -> Result<Option<String>, WorkspaceError> {
    fs::create_dir_all(work_dir)?;
    let mut identity = None;
    for sub in ["inputs", "docs", "repos", "artifacts", "scratch"] {
        match fs::create_dir(work_dir.join(sub)) {
            Ok(()) if sub == "scratch" => identity = scratch_identity(work_dir),
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    let scratch_note = if identity.is_some() {
        "Managed temporary files. Excluded from checkpoints. Rollback and dehydration can discard all contents."
    } else {
        "User data saved in checkpoints. Never clear it as a cache."
    };

    let agents_path = work_dir.join("AGENTS.md");
    if fs::symlink_metadata(&agents_path).is_err() {
        let content = format!(
            r#"# AetherFS workspace — {ws_name}

Keep one writer per workspace. Verify `afs whereami --json --json-errors` in the actual working directory. Use `--expect` with a workspace ID supplied by the user or handoff. Check `afs context` and `STATUS.md` before editing.

- `inputs/` holds read-only references. Reuse project assets through their registered mounts.
- `repos/` holds source and rebuild tools. Keep private inputs, state and generated binaries out of public Git history.
- `docs/` holds instructions and reproducible recipes. Record current progress, dependencies and remaining gaps in `STATUS.md`.
- `state/` is an optional ordinary checkpoint directory for unique local inputs, mappings and progress.
- `artifacts/` holds human-facing results, verified releases and evidence. Only publish intended versions. `outputs/` outside this tree is a legacy fallback.
- `scratch/` {scratch_note}
- Use `TMPDIR` or `AETHERFS_CACHE` for disposable builds. A clean restore must not require any of these temporary paths.

Before checkpoint, finalization, archive or cleanup, inspect `afs storage review` when available. Check launch and rebuild paths in a fresh temporary location. Preserve unique inputs and promote useful outputs before clearing anything. Never test by deleting live files.

Stay in the authorized workspace. Never edit AFS metadata, CAS, original repositories, mounted inputs or neighboring workspaces directly. Require authorization for destructive actions, publication, delivery application, merges and deployment.
"#
        );
        write_if_absent(&agents_path, content.as_bytes())?;
    }

    let status_path = work_dir.join("STATUS.md");
    if fs::symlink_metadata(&status_path).is_err() {
        let content = format!(
            r#"# 工作状态交接 — {ws_name}

## 当前目标
- （填写本次任务要完成的目标与验收标准）

## 进度
- [ ] 已初始化工作区骨架
- [ ] （记录已完成步骤与关键发现）

## 涉及仓库与分支
- （列出 `repos/` 或子仓库名称、当前分支与关键 commit）

## 阻塞与下一步
- 阻塞：（无 / 描述阻塞项）
- 下一步：（下一棒 Agent 应执行的 1–3 个具体动作）
"#
        );
        write_if_absent(&status_path, content.as_bytes())?;
    }

    Ok(identity)
}

fn write_if_absent(path: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
    match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => {
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(WorkspaceError::Io(e)),
    }
}
