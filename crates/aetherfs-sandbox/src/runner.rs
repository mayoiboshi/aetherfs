use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use aetherfs_apfs::atomic_write_file;
use serde::Serialize;

use crate::error::SandboxError;
use crate::profile::{SandboxConfig, generate_sbpl};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOptions {
    pub capture: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self { capture: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub profile_path: PathBuf,
}

pub fn run_in_sandbox(
    cfg: &SandboxConfig,
    command: &[String],
    opts: RunOptions,
) -> Result<RunOutput, SandboxError> {
    let profile_text = generate_sbpl(cfg)?;

    let sandbox_exec = PathBuf::from("/usr/bin/sandbox-exec");
    if !sandbox_exec.is_file() {
        return Err(SandboxError::SandboxExecNotFound);
    }
    if command.is_empty() || command[0].is_empty() {
        return Err(SandboxError::ProcessFailed(
            "command must not be empty".to_string(),
        ));
    }

    let meta_dir = cfg.aetherfs_dir();
    for dir in [
        &cfg.work_dir,
        &cfg.outputs_dir,
        &cfg.tmp_dir,
        &meta_dir,
    ] {
        fs::create_dir_all(dir)?;
    }
    if cfg.isolated_home {
        fs::create_dir_all(cfg.agent_home())?;
    }

    let profile_path = meta_dir.join("sandbox.sb");
    atomic_write_file(&profile_path, profile_text.as_bytes()).map_err(|err| {
        SandboxError::ProcessFailed(format!(
            "failed to write sandbox profile {}: {err}",
            profile_path.display()
        ))
    })?;

    #[derive(Serialize)]
    struct PolicyAudit<'a> {
        workspace_id: &'a str,
        profile: crate::AgentProfile,
        isolated_home: bool,
        profile_file: &'static str,
    }
    let audit_json = serde_json::to_string_pretty(&PolicyAudit {
        workspace_id: &cfg.workspace_id,
        profile: cfg.profile,
        isolated_home: cfg.isolated_home,
        profile_file: "sandbox.sb",
    })
    .map_err(|err| SandboxError::ProcessFailed(format!("serialize audit json: {err}")))?;
    atomic_write_file(&meta_dir.join("sandbox.json"), format!("{audit_json}\n").as_bytes())
        .map_err(|err| SandboxError::ProcessFailed(format!("write sandbox.json: {err}")))?;

    let mut proc = Command::new(&sandbox_exec);
    proc.arg("-f")
        .arg(&profile_path)
        .arg("--")
        .args(command)
        .current_dir(&cfg.work_dir)
        .env("TMPDIR", &cfg.tmp_dir)
        .env("TEMP", &cfg.tmp_dir)
        .env("TMP", &cfg.tmp_dir)
        // zsh uses TMPPREFIX for here-documents even when TMPDIR is set.
        .env("TMPPREFIX", cfg.tmp_dir.join("zsh"))
        .env("AETHERFS_WS", &cfg.workspace_id)
        .env("AETHERFS_WORK", &cfg.work_dir)
        .env("AETHERFS_OUTPUTS", &cfg.outputs_dir);

    if cfg.isolated_home {
        proc.env("HOME", cfg.agent_home());
    } else if let Ok(home) = std::env::var("HOME") {
        proc.env("HOME", home);
    }

    for (key, value) in &cfg.extra_env {
        proc.env(key, value);
    }

    if opts.capture {
        proc.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    } else {
        proc.stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
    }

    let output = proc.output().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            SandboxError::ProcessFailed(format!(
                "command not found: {}",
                command[0]
            ))
        } else {
            SandboxError::Io(err)
        }
    })?;

    let exit_code = output.status.code().unwrap_or_else(|| {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            output.status.signal().map(|s| 128 + s).unwrap_or(1)
        }
        #[cfg(not(unix))]
        {
            1
        }
    });

    Ok(RunOutput {
        exit_code,
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        profile_path,
    })
}
