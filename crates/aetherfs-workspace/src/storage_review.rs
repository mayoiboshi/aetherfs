//! On-demand, bounded checks. A literal in source is evidence for review, never
//! permission to discard a directory or to rewrite a project.
use crate::{WorkspaceError, WorkspaceManager};
use aetherfs_apfs::IdentityMatch;
use aetherfs_cas::SnapshotEntry;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use walkdir::WalkDir;

const LARGE: u64 = 128 * 1024 * 1024;
const TEXT_LIMIT: u64 = 1024 * 1024;
const SCAN_LIMIT: u64 = 32 * TEXT_LIMIT;
const ENTRY_LIMIT: usize = 200_000;
const EXAMPLES: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct StorageReview {
    pub ws_id: String,
    pub scratch: String,
    pub large_files: u64,
    pub cache_paths: u64,
    pub temporary_references: u64,
    pub inspected_files: u64,
    pub incomplete: bool,
    pub findings: Vec<StorageFinding>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StorageFinding {
    pub kind: String,
    pub path: String,
    pub bytes: u64,
    pub line: Option<usize>,
}
impl StorageReview {
    fn add(&mut self, kind: &str, path: &str, bytes: u64, line: Option<usize>) {
        match kind {
            "large_file" => self.large_files += 1,
            "cache_path" => self.cache_paths += 1,
            "temp_reference" | "temp_link" => self.temporary_references += 1,
            _ => (),
        }
        // Cap each kind separately, so a long list of builds cannot hide a dependency.
        if self.findings.iter().filter(|x| x.kind == kind).count() < EXAMPLES {
            self.findings.push(StorageFinding {
                kind: kind.into(),
                path: path.into(),
                bytes,
                line,
            });
        }
    }
    pub fn needs_review(&self) -> bool {
        self.incomplete || !self.findings.is_empty()
    }
}
fn cache(name: &str) -> bool {
    matches!(
        name,
        ".build"
            | "node_modules"
            | "__pycache__"
            | "target"
            | "DerivedData"
            | ".gradle"
            | ".cache"
            | ".pytest_cache"
            | ".next"
            | ".venv"
    )
}
fn reads_source(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|s| s.to_str()),
        Some(
            "py" | "sh"
                | "fish"
                | "bash"
                | "zsh"
                | "swift"
                | "c"
                | "cc"
                | "h"
                | "hpp"
                | "cpp"
                | "m"
                | "mm"
                | "rs"
                | "js"
                | "jsx"
                | "ts"
                | "tsx"
                | "mjs"
                | "cjs"
                | "go"
                | "rb"
                | "toml"
                | "yaml"
                | "yml"
                | "json"
                | "cmake"
                | "plist"
                | "kt"
                | "java"
                | "gradle"
                | "xcconfig"
                | "pbxproj"
        )
    ) || matches!(
        p.file_name().and_then(|s| s.to_str()),
        Some("Makefile" | "CMakeLists.txt" | "Justfile" | "Dockerfile")
    )
}
fn temp_reference(line: &str) -> bool {
    let line = line.trim_start();
    if line.starts_with('#') || line.starts_with("//") {
        return false;
    }
    let v = line.to_ascii_lowercase().replace('\\', "/");
    v.contains("scratch/")
        || v.contains("tmp/build-cache")
        || v.contains("aetherfs_cache")
        || v.contains("scratch /")
        || v.contains(r#"/ "scratch""#)
        || v.contains("/ 'scratch'")
        || v.contains(r#"join("scratch""#)
        || v.contains("join('scratch'")
}
fn inspect_source(p: &Path, info: &fs::Metadata) -> std::io::Result<Option<usize>> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)?;
    let actual = f.metadata()?;
    if !actual.is_file()
        || info.ino() != actual.ino()
        || info.dev() != actual.dev()
        || actual.len() != info.len()
    {
        return Err(std::io::Error::other("Changed during inspection"));
    }
    let mut data = Vec::new();
    f.take(TEXT_LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 != info.len() {
        return Err(std::io::Error::other("Changed during inspection"));
    }
    if data.contains(&0) {
        return Ok(None);
    }
    Ok(String::from_utf8_lossy(&data)
        .lines()
        .position(temp_reference)
        .map(|i| i + 1))
}

impl WorkspaceManager {
    pub fn storage_review(&self, id: &str) -> Result<StorageReview, WorkspaceError> {
        let _lease = self.workspace_guard(id, false)?;
        self.inspect_storage(id)
    }

    pub(crate) fn scratch_policy(
        &self,
        id: &str,
        work: &Path,
    ) -> Result<&'static str, WorkspaceError> {
        let db = self.store.db();
        if let Err(e) = work.join("scratch").symlink_metadata() {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e.into());
            }
            return Ok(if db.scratch_identity(id)?.is_some() {
                "missing"
            } else {
                "absent"
            });
        }
        let Some((_, _, status)) = self.scratch_binding(id, work)? else {
            return Ok(if db.scratch_identity(id)?.is_some() {
                "preserve_as_data"
            } else {
                "user_data"
            });
        };
        Ok(match status {
            IdentityMatch::Current => "managed",
            IdentityMatch::Legacy
                if db.confirms_scratch_owner(id)?
                    || self.get_workspace(id)?.head_snapshot_id.is_none() =>
            {
                "managed"
            }
            IdentityMatch::DeviceChanged if db.confirms_scratch_owner(id)? => "identity_review",
            _ => "preserve_as_data",
        })
    }

    pub(crate) fn inspect_storage(&self, id: &str) -> Result<StorageReview, WorkspaceError> {
        let work = self.ensure_work_dir_present(id)?;
        let policy = self.scratch_policy(id, &work)?;
        review_tree(id, &work, policy)
    }
}

pub(crate) fn review_tree(
    id: &str,
    work: &Path,
    policy: &str,
) -> Result<StorageReview, WorkspaceError> {
    if !work.symlink_metadata()?.is_dir() || work.canonicalize()? != work {
        return Err(WorkspaceError::UsageError(
            "Review requires a local workspace directory".into(),
        ));
    }
    let mut report = StorageReview {
        ws_id: id.into(),
        scratch: policy.into(),
        ..Default::default()
    };
    if !matches!(report.scratch.as_str(), "absent" | "managed") {
        report.add("scratch_policy", "scratch", 0, None);
    }
    let mut budget = SCAN_LIMIT;
    let mut iter = WalkDir::new(&work)
        .min_depth(1)
        .follow_links(false)
        .follow_root_links(false)
        .sort_by_file_name()
        .into_iter();
    let mut count = 0;
    while let Some(next) = iter.next() {
        count += 1;
        if count > ENTRY_LIMIT {
            report.incomplete = true;
            break;
        }
        let Ok(entry) = next else {
            report.incomplete = true;
            continue;
        };
        let file = entry.path();
        let rel = file.strip_prefix(&work).expect("walk is rooted");
        let path = rel.to_string_lossy();
        let name = entry.file_name().to_string_lossy();
        if entry.file_type().is_dir() {
            if rel == Path::new("scratch") || name == ".git" {
                iter.skip_current_dir();
            } else if cache(&name) {
                report.add("cache_path", &path, 0, None);
                iter.skip_current_dir();
            }
            continue;
        }
        if entry.file_type().is_symlink() {
            match fs::read_link(file) {
                Ok(target)
                    if temp_reference(&target.to_string_lossy()) || target.ends_with("scratch") =>
                {
                    report.add("temp_link", &path, 0, None)
                }
                Err(_) => report.incomplete = true,
                _ => (),
            }
            continue;
        }
        if !entry.file_type().is_file() {
            report.incomplete = true;
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            report.incomplete = true;
            continue;
        };
        if meta.len() >= LARGE {
            report.add("large_file", &path, meta.len(), None)
        }
        if !reads_source(file)
            || rel.starts_with("inputs")
            || rel.starts_with("artifacts")
            || rel.starts_with("state")
            || rel.starts_with("docs")
        {
            continue;
        }
        if meta.len() > TEXT_LIMIT || meta.len() > budget {
            report.incomplete = true;
            continue;
        }
        budget -= meta.len();
        report.inspected_files += 1;
        match inspect_source(file, &meta) {
            Ok(Some(line)) => report.add("temp_reference", &path, 0, Some(line)),
            Err(_) => report.incomplete = true,
            Ok(None) => (),
        }
    }
    Ok(report)
}

/// Cheap warnings from the exact captured manifest. No second live tree walk.
pub(crate) fn captured_warnings(
    entries: &[SnapshotEntry],
    skip_scratch: bool,
) -> Vec<StorageFinding> {
    let mut report = StorageReview::default();
    for e in entries {
        if !skip_scratch && e.scope == "work" && e.rel_path == "scratch" {
            report.add("scratch_policy", "scratch", 0, None)
        }
        if e.kind == "dir" && e.rel_path.rsplit('/').next().is_some_and(cache) {
            report.add("cache_path", &e.rel_path, 0, None)
        }
        if e.kind == "file" && e.size_bytes >= LARGE as i64 {
            report.add("large_file", &e.rel_path, e.size_bytes as u64, None)
        }
        if e.symlink_target.as_deref().is_some_and(temp_reference) {
            report.add("temp_link", &e.rel_path, 0, None)
        }
    }
    report.findings
}

#[derive(Debug, Serialize)]
pub struct RestoredScratch {
    pub ws_id: String,
    pub head_snapshot_id: String,
    pub confirmation: Option<String>,
    pub applied: bool,
}

fn cannot_bind() -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code: "SCRATCH_RESTORE_UNVERIFIED",
        message:
            "Only an empty restored directory with a verified managed checkpoint can be registered"
                .into(),
        recovery:
            "Keep existing data intact. Review the restored workspace, mount and backup record."
                .into(),
        next_command: None,
    }
}
impl WorkspaceManager {
    /// A same-path offline restore creates a new inode. Do not repurpose
    /// device-change repair to adopt an arbitrary nonempty replacement.
    pub fn register_restored_scratch(
        &self,
        id: &str,
        confirm: Option<&str>,
    ) -> Result<RestoredScratch, WorkspaceError> {
        let _lease = self.workspace_guard(id, true)?;
        let _writer = self.writer_guard(id)?;
        let db = self.store.db();
        let inspect = || -> Result<_, WorkspaceError> {
            let ws = self.get_workspace(id)?;
            let head = ws.head_snapshot_id.ok_or_else(cannot_bind)?;
            let work = self.ensure_work_dir_present(id)?;
            let dir = work.join("scratch");
            if !db.confirms_scratch_owner(id)?
                || dir.canonicalize().ok().as_ref() != Some(&dir)
                || db
                    .list_workspace_repos(id)?
                    .iter()
                    .any(|r| Path::new(&r.rel_path.to_lowercase()).starts_with("scratch"))
            {
                return Err(cannot_bind());
            }
            let Some((previous, new, IdentityMatch::Replaced)) = self.scratch_binding(id, &work)?
            else {
                return Err(cannot_bind());
            };
            let meta = dir.symlink_metadata()?;
            if meta.dev() != self.home().root().metadata()?.dev()
                || !meta.is_dir()
                || fs::read_dir(&dir)?.next().is_some()
            {
                return Err(cannot_bind());
            }
            let key = new.key();
            let stamp = aetherfs_cas::hash_bytes(&serde_json::to_vec(&(
                "afs-restore-empty-1",
                id,
                &dir,
                &head,
                &previous,
                &key,
                meta.ctime(),
                meta.ctime_nsec(),
            ))?);
            Ok((head, key, stamp))
        };
        let (head, key, stamp) = inspect()?;
        let mut report = RestoredScratch {
            ws_id: id.into(),
            head_snapshot_id: head,
            confirmation: Some(stamp),
            applied: false,
        };
        if let Some(token) = confirm {
            let tx = db.write_transaction()?;
            if report.confirmation.as_deref() != Some(token) || inspect()?.2 != token {
                return Err(cannot_bind());
            }
            db.set_scratch_identity(id, Some(&key))?;
            tx.commit().map_err(aetherfs_cas::CasError::from)?;
            report.applied = true;
            report.confirmation = None
        }
        Ok(report)
    }
}
