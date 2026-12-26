//! macOS Seatbelt (`sandbox-exec`) sandbox policy generation and execution.
//!
//! Policies follow Apple Seatbelt's "last matching rule wins" semantics:
//! broad deny rules come first, narrow allow rules come next, and hard
//! `deny_write` boundaries come last so nothing can override them.

mod error;
mod profile;
mod runner;

pub use error::SandboxError;
pub use profile::{AgentProfile, SandboxConfig, generate_sbpl};
pub use runner::{RunOptions, RunOutput, run_in_sandbox};

use std::fs;
use std::path::{Component, Path, PathBuf};

/// Resolves `/var` -> `/private/var` and `/tmp` -> `/private/tmp` symlinks even
/// when trailing components of `path` do not exist yet.
pub(crate) fn canonicalize_lenient(path: &Path) -> Result<PathBuf, SandboxError> {
    if path.as_os_str().is_empty() {
        return Err(SandboxError::InvalidPath("empty path".to_string()));
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let normalized = lexical_normalize(&absolute);

    let mut existing = normalized.as_path();
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(existing) {
            Ok(base) => {
                let mut result = base;
                for component in missing.iter().rev() {
                    result.push(component);
                }
                return Ok(lexical_normalize(&result));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                match existing.parent() {
                    Some(parent) if parent != existing => {
                        if let Some(name) = existing.file_name() {
                            missing.push(name.to_os_string());
                        }
                        existing = parent;
                    }
                    _ => {
                        return Err(SandboxError::InvalidPath(format!(
                            "cannot resolve ancestor of {}: {err}",
                            normalized.display()
                        )));
                    }
                }
            }
            Err(err) => return Err(SandboxError::Io(err)),
        }
    }
}

pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("/");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Returns true when `a` and `b` are equal or one is a descendant of the other.
pub(crate) fn paths_overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}
