use std::fs;
use std::path::Path;

use aetherfs_cas::{ArtifactRecord, DeliveryRecord, ProjectRecord, SnapshotRecord, WorkspaceRepoRecord};
use serde::{Deserialize, Serialize};

use aetherfs_workspace::{DetectedGitRepo, InheritedChange, WorkspaceManager};

use crate::HostError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceContext {
    pub ws_id: String,
    pub name: String,
    pub state: String,
    pub managed: bool,
    pub session_id: Option<String>,
    pub project: Option<ProjectRecord>,
    pub goal: Option<String>,
    pub progress: Vec<String>,
    pub next_steps: Vec<String>,
    pub status_md: Option<String>,
    pub baselines: Vec<WorkspaceRepoRecord>,
    pub git_repos: Vec<DetectedGitRepo>,
    pub inherited_changes: Vec<InheritedChange>,
    pub latest_checkpoint: Option<SnapshotRecord>,
    pub latest_delivery: Option<DeliveryRecord>,
    pub published_artifacts: Vec<ArtifactRecord>,
}

pub fn build_workspace_context(
    mgr: &WorkspaceManager,
    ws_id: &str,
    managed_override: Option<(&str,)>,
) -> Result<WorkspaceContext, HostError> {
    let detail = mgr.workspace_detail(ws_id)?;
    let paths = &detail.paths;
    let live_session = read_live_session(&paths.root).filter(|s| s.ws_id == ws_id);

    let (managed, session_id) = match managed_override {
        Some((sid,)) => (
            true,
            if sid.trim().is_empty() {
                live_session.as_ref().map(|s| s.session_id.clone())
            } else {
                Some(sid.to_string())
            },
        ),
        None => match &live_session {
            Some(marker) => (true, Some(marker.session_id.clone())),
            None => (false, None),
        },
    };

    let status_path = paths.work.join("STATUS.md");
    let status_md = fs::read_to_string(&status_path).ok().and_then(|raw| {
        const MAX_STATUS_BYTES: usize = 512 * 1024;
        if raw.len() > MAX_STATUS_BYTES {
            None
        } else {
            Some(raw)
        }
    });
    let parsed = status_md.as_deref().map(parse_status_md);

    let project = match detail.workspace.project_id.as_deref() {
        Some(pid) => mgr.store().db().get_project(pid)?,
        None => None,
    };

    let latest_checkpoint = detail
        .snapshots
        .last()
        .cloned()
        .or_else(|| {
            detail
                .workspace
                .head_snapshot_id
                .as_deref()
                .and_then(|id| mgr.store().db().get_snapshot(id).ok().flatten())
        });

    let latest_delivery = mgr
        .store()
        .db()
        .list_deliveries(Some(ws_id))?
        .into_iter()
        .filter(|d| d.status != "deleted" && d.status != "void")
        .last();

    Ok(WorkspaceContext {
        ws_id: detail.workspace.ws_id.clone(),
        name: detail.workspace.name.clone(),
        state: detail.workspace.state.clone(),
        managed,
        session_id,
        project,
        goal: parsed.as_ref().and_then(|p| p.goal.clone()),
        progress: parsed.as_ref().map(|p| p.progress.clone()).unwrap_or_default(),
        next_steps: parsed
            .as_ref()
            .map(|p| p.next_steps.clone())
            .unwrap_or_default(),
        status_md,
        baselines: detail.workspace_repos,
        git_repos: detail.git_repos,
        inherited_changes: detail.inherited_changes,
        latest_checkpoint,
        latest_delivery,
        published_artifacts: detail.artifacts,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMarker {
    pub session_id: String,
    pub ws_id: String,
    pub pid: u32,
    pub profile: String,
    pub started_at: String,
}

pub fn read_live_session(ws_root: &Path) -> Option<SessionMarker> {
    let raw = fs::read_to_string(ws_root.join(".aetherfs").join("session.json")).ok()?;
    let marker: SessionMarker = serde_json::from_str(&raw).ok()?;
    if marker.pid == 0 || marker.pid > i32::MAX as u32 {
        return None;
    }
    let rc = unsafe { libc::kill(marker.pid as i32, 0) };
    if rc == 0 {
        return Some(marker);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EPERM) {
        return Some(marker);
    }
    None
}

#[derive(Default)]
struct ParsedStatus {
    goal: Option<String>,
    progress: Vec<String>,
    next_steps: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Goal,
    Progress,
    NextSteps,
    Other,
}

fn classify_heading(line: &str) -> Option<Section> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('#') {
        return None;
    }
    let title = trimmed.trim_start_matches('#').trim().trim_end_matches('#').trim();
    let title_lower = title.to_lowercase();
    let normalized = title_lower.replace([' ', '_', '-'], "");
    if normalized == "当前目标" || normalized == "goal" || normalized.starts_with("goal(") || normalized.starts_with("goal（") {
        return Some(Section::Goal);
    }
    if normalized.starts_with("当前目标") {
        return Some(Section::Goal);
    }
    if normalized == "进度" || normalized == "progress" || normalized.starts_with("进度") {
        return Some(Section::Progress);
    }
    if normalized.starts_with("progress") {
        return Some(Section::Progress);
    }
    if normalized.starts_with("阻塞与下一步") || normalized.starts_with("nextsteps") {
        return Some(Section::NextSteps);
    }
    Some(Section::Other)
}

fn clean_item(line: &str) -> Option<String> {
    let mut s = line.trim();
    for prefix in ["- [ ]", "- [x]", "- [X]", "* [ ]", "* [x]"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim_start();
            break;
        }
    }
    if let Some(rest) = s.strip_prefix("- ").or_else(|| s.strip_prefix("* ")) {
        s = rest.trim_start();
    } else {
        let digit_len = s.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digit_len > 0 && digit_len < s.len() {
            let rest = &s[digit_len..];
            if let Some(after) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
                s = after.trim_start();
            }
        }
    }
    if s.is_empty() || s.starts_with("<!--") {
        return None;
    }
    Some(s.to_string())
}

fn parse_status_md(raw: &str) -> ParsedStatus {
    let mut out = ParsedStatus::default();
    let mut section = Section::Other;
    let mut goal_lines = Vec::new();

    for line in raw.lines() {
        if line.trim_start().starts_with('#') {
            section = classify_heading(line).unwrap_or(Section::Other);
            continue;
        }
        match section {
            Section::Goal => {
                if let Some(item) = clean_item(line) {
                    goal_lines.push(item);
                }
            }
            Section::Progress => {
                if let Some(item) = clean_item(line) {
                    out.progress.push(item);
                }
            }
            Section::NextSteps => {
                if let Some(item) = clean_item(line) {
                    out.next_steps.push(item);
                }
            }
            Section::Other => {}
        }
    }

    if !goal_lines.is_empty() {
        out.goal = Some(goal_lines.join("\n"));
    }
    out
}
