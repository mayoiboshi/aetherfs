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
        "此工作区新建的临时目录。内容不进入快照和 diff，回滚或脱水后会清空。"
    } else {
        "已有的用户路径。按普通数据保存，切勿按临时区清理。"
    };

    let agents_path = work_dir.join("AGENTS.md");
    if fs::symlink_metadata(&agents_path).is_err() {
        let content = format!(
            r#"# AetherFS 工作区指南 — {ws_name}

本目录是一个基于 APFS COW 的隔离工作区（非根 Git 工作树）。请遵守以下布局与边界：

## 目录与文件约定
- `AGENTS.md`：本工作区说明与协作规则（非破坏生成，可按需补充团队约定）。
- `STATUS.md`：交接状态卡，记录当前目标、进度、涉及仓库与分支、阻塞与下一步；阶段推进时及时更新。
- `inputs/`：外部提供的只读输入资料。请视为只读参考，不要修改或覆盖原始输入。
- `docs/`：设计文档、调研笔记、方案说明与过程文档。
- `repos/`：放置克隆或关联的代码仓库（每个子目录可是独立 Git 仓库；AetherFS 会自动发现它们）。
- `artifacts/`：面向人类的最终交付物目录（报告、补丁、导出数据、图表等）。完成后用 `afs publish --ws <ID> --title <标题> <相对路径>` 发布并登记。
- `<ws_root>/outputs/`：兼容保留的旧版交付物目录；新交付优先放在 `work/artifacts/`（发布时优先读取 `artifacts/`，找不到再回退 `outputs/`）。
- `scratch/`  {scratch_note}

## 安全边界
- 严格在沙箱允许的工作区目录内工作；**绝不编辑或写入沙箱外路径**，包括原始源仓库、`origin` 工作树、其他工作区或 AetherFS 内部 CAS/数据库。
- 交付代码修改时优先在对应子仓库内提交 commit，使用 `afs apply` 安全回推分支或交付 `artifacts/`，不要直接改动原始仓库工作区。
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
