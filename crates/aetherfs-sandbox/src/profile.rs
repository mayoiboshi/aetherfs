use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::SandboxError;
use crate::{canonicalize_lenient, paths_overlap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentProfile {
    Codex,
    Claude,
    Antigravity,
    Generic,
}

impl FromStr for AgentProfile {
    type Err = SandboxError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "codex" => Ok(Self::Codex),
            "claude" => Ok(Self::Claude),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            "generic" => Ok(Self::Generic),
            other => Err(SandboxError::PolicyViolation(format!(
                "unknown agent profile `{other}` (expected codex, claude, antigravity, or generic)"
            ))),
        }
    }
}

impl fmt::Display for AgentProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::Generic => "generic",
        };
        f.write_str(name)
    }
}

impl AgentProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::Generic => "generic",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SandboxConfig {
    pub workspace_id: String,
    pub workspace_root: PathBuf,
    pub work_dir: PathBuf,
    pub outputs_dir: PathBuf,
    pub tmp_dir: PathBuf,
    pub profile: AgentProfile,
    pub isolated_home: bool,
    pub allow_write: Vec<PathBuf>,
    pub deny_write: Vec<PathBuf>,
    pub extra_env: BTreeMap<String, String>,
}

impl SandboxConfig {
    pub fn new(
        workspace_id: impl Into<String>,
        workspace_root: impl Into<PathBuf>,
    ) -> Self {
        let root = workspace_root.into();
        Self {
            workspace_id: workspace_id.into(),
            work_dir: root.join("work"),
            outputs_dir: root.join("outputs"),
            tmp_dir: root.join("tmp"),
            workspace_root: root,
            profile: AgentProfile::Generic,
            isolated_home: true,
            allow_write: Vec::new(),
            deny_write: Vec::new(),
            extra_env: BTreeMap::new(),
        }
    }

    pub fn agent_home(&self) -> PathBuf {
        self.workspace_root.join(".agent-home")
    }

    pub fn aetherfs_dir(&self) -> PathBuf {
        self.workspace_root.join(".aetherfs")
    }
}

const DEVICE_PATHS: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/tty",
    "/dev/dtracehelper",
    "/dev/urandom",
];

const DEVICE_REGEXES: &[&str] = &[
    r"^/dev/ttys[0-9]+$",
    r"^/dev/pty.*$",
    r"^/dev/fd/.*$",
];

pub fn generate_sbpl(cfg: &SandboxConfig) -> Result<String, SandboxError> {
    let workspace_root = canonicalize_lenient(&cfg.workspace_root)?;
    let work_dir = canonicalize_lenient(&cfg.work_dir)?;
    let outputs_dir = canonicalize_lenient(&cfg.outputs_dir)?;
    let tmp_dir = canonicalize_lenient(&cfg.tmp_dir)?;
    let agent_home = canonicalize_lenient(&cfg.agent_home())?;

    for (label, path) in [
        ("work_dir", &work_dir),
        ("outputs_dir", &outputs_dir),
        ("tmp_dir", &tmp_dir),
        (".agent-home", &agent_home),
    ] {
        validate_child_of_workspace(&workspace_root, label, path)?;
    }

    let deny_paths = resolve_deny_paths(&cfg.deny_write)?;

    for (label, path) in [
        ("work_dir", &work_dir),
        ("outputs_dir", &outputs_dir),
        ("tmp_dir", &tmp_dir),
    ] {
        ensure_not_overlapping(label, path, &deny_paths)?;
    }
    if cfg.isolated_home {
        ensure_not_overlapping(".agent-home", &agent_home, &deny_paths)?;
    }

    let mut allowed_paths: Vec<(PathBuf, bool)> = Vec::new();
    for raw in &cfg.allow_write {
        let resolved = canonicalize_lenient(raw)?;
        ensure_not_overlapping("allow_write", &resolved, &deny_paths)?;
        let is_file = fs::symlink_metadata(&resolved)
            .map(|meta| meta.file_type().is_file())
            .unwrap_or(false);
        allowed_paths.push((resolved, is_file));
    }

    let mut out = String::new();
    out.push_str("(version 1)\n");
    out.push_str("(allow default)\n");
    out.push_str("(deny file-write*)\n\n");

    out.push_str("; Standard device writes\n");
    for dev in DEVICE_PATHS {
        out.push_str(&format!(
            "(allow file-write* (literal \"{}\"))\n",
            escape_sbpl_string(dev)?
        ));
    }
    for regex in DEVICE_REGEXES {
        out.push_str(&format!(
            "(allow file-write* (regex #\"{}\"))\n",
            escape_sbpl_regex(regex)?
        ));
    }
    out.push('\n');

    out.push_str("; Workspace writable directories\n");
    for dir in [&work_dir, &outputs_dir, &tmp_dir] {
        out.push_str(&format_subpath(dir)?);
    }
    out.push('\n');

    if cfg.isolated_home {
        out.push_str("; Isolated agent HOME\n");
        out.push_str(&format_subpath(&agent_home)?);
    } else {
        out.push_str("; Agent profile writable paths (non-isolated HOME)\n");
        let real_home = real_home_dir()?;
        match cfg.profile {
            AgentProfile::Codex => {
                push_profile_path(
                    &mut out,
                    &real_home.join(".codex"),
                    false,
                    &deny_paths,
                )?;
                push_profile_path(
                    &mut out,
                    &real_home.join("Library/Caches/com.openai.codex"),
                    false,
                    &deny_paths,
                )?;
                push_profile_path(
                    &mut out,
                    &real_home.join(".cache/codex-runtimes"),
                    false,
                    &deny_paths,
                )?;
            }
            AgentProfile::Claude => {
                push_profile_path(
                    &mut out,
                    &real_home.join(".claude"),
                    false,
                    &deny_paths,
                )?;
                let claude_json =
                    canonicalize_lenient(&real_home.join(".claude.json"))?;
                if !deny_paths.iter().any(|d| paths_overlap(&claude_json, d)) {
                    out.push_str(&format!(
                        "(allow file-write* (literal \"{}\"))\n",
                        escape_sbpl_string(path_to_str(&claude_json)?)?
                    ));
                    let mut pattern = String::from("^");
                    pattern.push_str(&escape_sbpl_regex_literal(path_to_str(&claude_json)?)?);
                    pattern.push_str("\\..*$");
                    out.push_str(&format!(
                        "(allow file-write* (regex #\"{}\"))\n",
                        pattern
                    ));
                }
            }
            AgentProfile::Antigravity => {
                for rel in [
                    ".gemini/antigravity-cli",
                    ".gemini/config",
                    ".local/state/agy-tui",
                ] {
                    push_profile_path(&mut out, &real_home.join(rel), false, &deny_paths)?;
                }
            }
            AgentProfile::Generic => {}
        }
    }

    if !allowed_paths.is_empty() {
        out.push_str("; Explicit allow_write paths\n");
        for (path, is_file) in &allowed_paths {
            if *is_file {
                out.push_str(&format!(
                    "(allow file-write* (literal \"{}\"))\n",
                    escape_sbpl_string(path_to_str(path)?)?
                ));
            } else {
                out.push_str(&format_subpath(path)?);
            }
        }
    }

    out.push_str(
        "\n; Final highest-priority deny_write boundaries (last match wins)\n",
    );
    // A top-level inputs directory belongs to the scaffold, never to a root Git project.
    if !work_dir.join(".git").exists() {
        let inputs = work_dir.join("inputs");
        out.push_str(&format!(
            "(deny file-write* (subpath \"{}\"))\n",
            escape_sbpl_string(path_to_str(&inputs)?)?
        ));
    }
    for deny in &deny_paths {
        if deny.file_name().and_then(|n| n.to_str()) == Some("meta.db") {
            out.push_str(&format!(
                "(deny file-write* (literal \"{}\"))\n",
                escape_sbpl_string(path_to_str(deny)?)?
            ));
            let mut prefix = String::from("^");
            prefix.push_str(&escape_sbpl_regex_literal(path_to_str(deny)?)?);
            prefix.push_str(".*$");
            out.push_str(&format!(
                "(deny file-write* (regex #\"{}\"))\n",
                prefix
            ));
        }
        out.push_str(&format!(
            "(deny file-write* (subpath \"{}\"))\n",
            escape_sbpl_string(path_to_str(deny)?)?
        ));
    }

    Ok(out)
}

fn push_profile_path(
    out: &mut String,
    path: &Path,
    literal: bool,
    deny_paths: &[PathBuf],
) -> Result<(), SandboxError> {
    let resolved = canonicalize_lenient(path)?;
    if deny_paths.iter().any(|d| paths_overlap(&resolved, d)) {
        return Ok(());
    }
    if literal {
        out.push_str(&format!(
            "(allow file-write* (literal \"{}\"))\n",
            escape_sbpl_string(path_to_str(&resolved)?)?
        ));
    } else {
        out.push_str(&format_subpath(&resolved)?);
    }
    Ok(())
}

fn validate_child_of_workspace(
    workspace_root: &Path,
    label: &str,
    path: &Path,
) -> Result<(), SandboxError> {
    if path == workspace_root || !path.starts_with(workspace_root) {
        return Err(SandboxError::InvalidPath(format!(
            "{label} ({}) must be a strict subdirectory of workspace_root ({})",
            path.display(),
            workspace_root.display()
        )));
    }
    let protected_meta = workspace_root.join(".aetherfs");
    if paths_overlap(path, &protected_meta) {
        return Err(SandboxError::PolicyViolation(format!(
            "{label} ({}) overlaps protected .aetherfs metadata directory",
            path.display()
        )));
    }
    Ok(())
}

fn resolve_deny_paths(raw: &[PathBuf]) -> Result<Vec<PathBuf>, SandboxError> {
    let mut resolved = Vec::with_capacity(raw.len());
    for p in raw {
        let canon = canonicalize_lenient(p)?;
        if canon.parent().is_none() {
            return Err(SandboxError::PolicyViolation(format!(
                "refusing to deny root filesystem path `{}`",
                canon.display()
            )));
        }
        resolved.push(canon);
    }
    Ok(resolved)
}

fn ensure_not_overlapping(
    label: &str,
    candidate: &Path,
    deny_paths: &[PathBuf],
) -> Result<(), SandboxError> {
    for deny in deny_paths {
        if paths_overlap(candidate, deny) {
            return Err(SandboxError::PolicyViolation(format!(
                "{label} path `{}` overlaps deny_write path `{}`",
                candidate.display(),
                deny.display()
            )));
        }
    }
    Ok(())
}

fn real_home_dir() -> Result<PathBuf, SandboxError> {
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return canonicalize_lenient(Path::new(&home));
        }
    }
    Err(SandboxError::InvalidPath(
        "cannot determine real HOME directory".to_string(),
    ))
}

fn path_to_str(path: &Path) -> Result<&str, SandboxError> {
    path.to_str().ok_or_else(|| {
        SandboxError::InvalidPath(format!(
            "path contains non-UTF-8 bytes: {:?}",
            path.as_os_str()
        ))
    })
}

pub(crate) fn escape_sbpl_string(value: &str) -> Result<String, SandboxError> {
    if value.contains('\0') {
        return Err(SandboxError::InvalidPath(
            "path contains NUL byte".to_string(),
        ));
    }
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    Ok(out)
}

pub(crate) fn escape_sbpl_regex(pattern: &str) -> Result<String, SandboxError> {
    escape_sbpl_string(pattern)
}

pub(crate) fn escape_sbpl_regex_literal(value: &str) -> Result<String, SandboxError> {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\\\\\"),
            '"' => out.push_str("\\\""),
            '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|' => {
                out.push('\\');
                out.push(ch);
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

fn format_subpath(path: &Path) -> Result<String, SandboxError> {
    Ok(format!(
        "(allow file-write* (subpath \"{}\"))\n",
        escape_sbpl_string(path_to_str(path)?)?
    ))
}
