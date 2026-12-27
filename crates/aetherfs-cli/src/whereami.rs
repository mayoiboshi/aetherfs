use std::env;
use std::path::{Path, PathBuf};

use aetherfs_cas::{AetherHome, MetaDb};
use aetherfs_host::context::{WorkspaceIdentity, workspace_identity};
use aetherfs_host::{ENV_HOST_SOCK, ENV_HOST_TOKEN, ENV_MANAGED, HostClient};
use aetherfs_workspace::WorkspaceError;
use serde_json::json;

use crate::output::CommandOutput;

fn mismatch(message: impl Into<String>) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code: "WORKSPACE_MISMATCH",
        message: message.into(),
        recovery: "Check the task ID and reopen its AFS work directory before writing.".into(),
        next_command: None,
    }
}

// Only the configured home is trusted. Do not search parent directories for
// databases, use a guessed workspace, or follow a link back out of work/.
fn from_directory(
    cwd: &Path,
    home: Option<PathBuf>,
) -> Result<Option<WorkspaceIdentity>, WorkspaceError> {
    let base = match home {
        Some(path) => path,
        None => AetherHome::default_path()?,
    };
    let base = match base.canonicalize() {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let Ok(relative) = cwd.strip_prefix(base.join("workspaces")) else {
        return Ok(None);
    };
    let mut parts = relative.iter();
    let Some(id) = parts.next().and_then(|s| s.to_str()) else {
        return Ok(None);
    };
    if parts.next() != Some("work".as_ref()) {
        return Ok(None);
    }
    let file = base.join("meta.db");
    if !file.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(mismatch("No regular AFS registry for this work directory"));
    }
    let db = MetaDb::open_read_only(&file)?;
    Ok(Some(workspace_identity(&db, &base, id, false)?))
}

pub fn probe(home: Option<PathBuf>, expect: Option<&str>) -> Result<CommandOutput, WorkspaceError> {
    let cwd = env::current_dir()?.canonicalize()?;
    let mut expected = vec![];
    if let Some(id) = expect {
        if id.trim().is_empty() {
            return Err(WorkspaceError::UsageError("Expected a workspace ID".into()));
        }
        expected.push(id.to_owned());
    }
    if let Some(id) = env::var_os("AETHERFS_WS").filter(|v| !v.is_empty()) {
        expected.push(id.to_string_lossy().into_owned());
    }
    let identity = if let Some(client) = HostClient::from_env() {
        let reply = client
            .call("whereami", json!({}))
            .map_err(WorkspaceError::from)?;
        if let Some(err) = &reply.error {
            return Ok(CommandOutput::host_failure(reply.exit_code, err));
        }
        let identity: WorkspaceIdentity = serde_json::from_value(reply.data.unwrap_or_default())?;
        if let Some(base) = home {
            let work = base
                .canonicalize()?
                .join("workspaces")
                .join(&identity.ws_id)
                .join("work");
            if work != identity.work_dir {
                return Err(mismatch("Explicit home conflicts with the managed session"));
            }
        }
        Some(identity)
    } else {
        if [ENV_MANAGED, ENV_HOST_SOCK, ENV_HOST_TOKEN]
            .iter()
            .any(|key| env::var_os(key).is_some_and(|v| !v.is_empty()))
        {
            return Err(mismatch("Incomplete managed session credentials"));
        }
        from_directory(&cwd, home)?
    };
    let work_hint = env::var_os("AETHERFS_WORK").filter(|v| !v.is_empty());
    let Some(identity) = identity else {
        if !expected.is_empty() || work_hint.is_some() {
            return Err(mismatch(
                "Current directory is outside the expected AFS workspace",
            ));
        }
        return Ok(CommandOutput::ok(
            json!({"inside":false,"ws_id":null,"managed":false,"cwd":cwd}),
            "Outside an active AFS work directory.\n".into(),
        ));
    };
    let id = &identity.ws_id;
    if let Some(other) = expected.iter().find(|other| *other != id) {
        return Err(mismatch(format!(
            "Expected {other}, current workspace is {id}"
        )));
    }
    if let Some(path) = work_hint {
        if Path::new(&path).canonicalize().ok().as_ref() != Some(&identity.work_dir) {
            return Err(mismatch(
                "AETHERFS_WORK conflicts with the registered directory",
            ));
        }
    }
    let relative = cwd
        .strip_prefix(&identity.work_dir)
        .map_err(|_| mismatch(format!("Current directory does not belong to {id}")))?;
    let relative = if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    };
    let mut data = serde_json::to_value(&identity)?;
    data["inside"] = json!(true);
    data["cwd"] = json!(cwd);
    data["relative_path"] = json!(relative);
    let role = if identity.managed {
        "managed"
    } else if identity.managed_writer_active {
        "another managed writer is active"
    } else {
        "local"
    };
    let human = format!(
        "{} ({id}) · {role}\n  project: {}\n  work: {}\n  current: {}\n  checkpoint: {}\n",
        identity.name,
        identity.project_name.as_deref().unwrap_or("-"),
        identity.work_dir.display(),
        relative.display(),
        identity.head_snapshot_id.as_deref().unwrap_or("-")
    );
    Ok(CommandOutput::ok(data, human))
}
