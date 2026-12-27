use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::WorkspaceError;
use crate::WorkspaceManager;
use crate::git_util::safe_join_rel;

const MAX_FOLDER_FILES: usize = 1000;
const SCAN_CAP_PER_SCOPE: usize = 2000;
const MAX_FILE_PREVIEW_BYTES: usize = 512 * 1024;

const FOLDER_SCOPES: [&str; 5] = ["docs", "inputs", "artifacts", "scratch", "root"];
const SKIP_DIRS: [&str; 3] = [".git", "node_modules", ".DS_Store"];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFolderCounts {
    pub docs: usize,
    pub inputs: usize,
    pub artifacts: usize,
    pub scratch: usize,
    pub root: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileEntry {
    pub rel_path: String,
    pub name: String,
    pub size_bytes: u64,
    pub modified_at: Option<String>,
    pub kind: String,
    pub ext: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileTree {
    pub ws_id: String,
    pub root: String,
    pub root_abs_path: PathBuf,
    pub exists: bool,
    pub files: Vec<WorkspaceFileEntry>,
    pub truncated: bool,
    pub total_count: usize,
    pub counts: WorkspaceFolderCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceFileContent {
    pub ws_id: String,
    pub root: String,
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub name: String,
    pub kind: String,
    pub mime: String,
    pub size_bytes: u64,
    pub modified_at: Option<String>,
    pub is_binary: bool,
    pub truncated: bool,
    pub text: Option<String>,
    pub line_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromoteToDocsResult {
    pub ws_id: String,
    pub source_rel_path: String,
    pub target_rel_path: String,
    pub is_dir: bool,
    pub file_count: usize,
    pub moved: bool,
    pub target_abs_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportInputsResult {
    pub ws_id: String,
    pub imported: Vec<String>,
    pub file_count: usize,
    pub target_dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteInputResult {
    pub ws_id: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub removed: bool,
}

fn path_escape_error(detail: impl Into<String>) -> WorkspaceError {
    WorkspaceError::PolicyRefusal {
        code: "PATH_ESCAPE",
        message: detail.into(),
        recovery: "Pass a clean relative file path from the workspace folder tree without `..`, leading `/`, or symlinks escaping the selected folder".into(),
        next_command: None,
    }
}

fn validate_scope(root: &str) -> Result<(), WorkspaceError> {
    if FOLDER_SCOPES.contains(&root) {
        Ok(())
    } else {
        Err(WorkspaceError::UsageError(format!(
            "invalid workspace folder root `{root}`; expected one of docs, inputs, artifacts, scratch, root"
        )))
    }
}

fn scope_dir(work: &Path, root: &str) -> PathBuf {
    match root {
        "root" => work.to_path_buf(),
        scope => work.join(scope),
    }
}

fn validate_rel_syntax(rel_path: &str) -> Result<&Path, WorkspaceError> {
    let rel = Path::new(rel_path);
    if rel_path.is_empty()
        || rel_path.trim().is_empty()
        || rel_path.contains('\0')
        || rel_path.contains('\\')
        || rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(path_escape_error(format!(
            "invalid relative path `{rel_path}`"
        )));
    }
    Ok(rel)
}

fn extension_of(rel_path: &str) -> String {
    Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_root_doc(rel_path: &str) -> bool {
    if rel_path == "INDEX.md" {
        return true;
    }
    if rel_path.contains('/') {
        return false;
    }
    matches!(
        extension_of(rel_path).as_str(),
        "md" | "markdown" | "txt" | "rst" | "adoc"
    )
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "json" => "application/json",
        "jsonl" => "application/x-ndjson",
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "ts" | "tsx" => "text/typescript; charset=utf-8",
        "rs" => "text/x-rust; charset=utf-8",
        "py" => "text/x-python; charset=utf-8",
        "sh" | "bash" => "text/x-shellscript; charset=utf-8",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "pdf" => "application/pdf",
        "csv" => "text/csv; charset=utf-8",
        "txt" | "log" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn static_kind_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "md" | "markdown" => Some("markdown"),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif" => Some("image"),
        "mp3" | "wav" | "ogg" | "m4a" | "flac" | "aac" => Some("audio"),
        "mp4" | "webm" | "mov" | "m4v" => Some("video"),
        "pdf" => Some("pdf"),
        "json" | "jsonl" => Some("json"),
        "rs" | "ts" | "tsx" | "js" | "py" | "go" | "java" | "sh" | "yaml" | "yml" | "toml"
        | "sql" | "html" | "css" => Some("code"),
        "txt" | "text" | "log" | "csv" | "rst" | "adoc" => Some("text"),
        _ => None,
    }
}

fn modified_at_rfc3339(meta: &fs::Metadata) -> Option<String> {
    let secs = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    chrono::DateTime::from_timestamp(secs.as_secs() as i64, secs.subsec_nanos())
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

fn is_ignored_name(name: &std::ffi::OsStr) -> bool {
    let s = name.to_string_lossy();
    SKIP_DIRS.contains(&s.as_ref())
}

/// Collects `(rel_path, abs_path)` pairs under `base`, skipping `.git`, `node_modules`,
/// `.DS_Store`, symlinks, and non-regular files. `stop_after` bounds returned entries;
/// `count_all` keeps counting beyond that bound (still bounded by `hard_cap`).
fn collect_scope_files(
    base: &Path,
    root: &str,
    stop_after: Option<usize>,
    hard_cap: usize,
) -> (Vec<(String, PathBuf)>, usize) {
    if !base.is_dir() {
        return (Vec::new(), 0);
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut total = 0usize;

    if root == "root" {
        if let Ok(rd) = fs::read_dir(base) {
            for entry in rd.flatten() {
                let Ok(ft) = entry.file_type() else { continue };
                if !ft.is_file() || ft.is_symlink() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') && !is_root_doc(&name) {
                    continue;
                }
                if !is_root_doc(&name) {
                    continue;
                }
                if seen.insert(name.clone()) {
                    total += 1;
                    out.push((name, entry.path()));
                }
            }
        }
        // `<ws>/INDEX.md` sits one level above `work/` and is included read-only.
    if let Some(ws_root) = base.parent()
        && let Ok(meta) = fs::symlink_metadata(ws_root.join("INDEX.md"))
        && meta.is_file()
        && !meta.file_type().is_symlink()
        && seen.insert("INDEX.md".to_string())
    {
        total += 1;
        out.push(("INDEX.md".to_string(), ws_root.join("INDEX.md")));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some(max) = stop_after {
            out.truncate(max);
        }
        total = total.min(hard_cap);
        return (out, total);
    }

    let mut stack = vec![(base.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        if total >= hard_cap {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if total >= hard_cap {
                break;
            }
            let name_os = entry.file_name();
            if is_ignored_name(&name_os) {
                continue;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = name_os.to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if ft.is_dir() {
                stack.push((entry.path(), rel));
            } else if ft.is_file() && seen.insert(rel.clone()) {
                total += 1;
                out.push((rel, entry.path()));
            }
        }
    }

    out.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(max) = stop_after {
        out.truncate(max);
    }
    (out, total)
}

impl WorkspaceManager {
    /// Lists files in one predefined workspace folder (`docs`, `inputs`, `artifacts`, `scratch`, or `root`).
    pub fn workspace_folder_tree(
        &self,
        ws_id: &str,
        root: &str,
    ) -> Result<WorkspaceFileTree, WorkspaceError> {
        validate_scope(root)?;
        self.get_workspace(ws_id)?;
        let work = self.ensure_work_dir_present(ws_id)?;

        let docs_count = collect_scope_files(&work.join("docs"), "docs", None, SCAN_CAP_PER_SCOPE).1;
        let inputs_count =
            collect_scope_files(&work.join("inputs"), "inputs", None, SCAN_CAP_PER_SCOPE).1;
        let artifacts_count =
            collect_scope_files(&work.join("artifacts"), "artifacts", None, SCAN_CAP_PER_SCOPE).1;
        let scratch_count =
            collect_scope_files(&work.join("scratch"), "scratch", None, SCAN_CAP_PER_SCOPE).1;
        let root_files = collect_scope_files(&work, "root", None, SCAN_CAP_PER_SCOPE);
        let root_count = root_files.1;

        let counts = WorkspaceFolderCounts {
            docs: docs_count,
            inputs: inputs_count,
            artifacts: artifacts_count,
            scratch: scratch_count,
            root: root_count,
        };

        let root_abs_path = scope_dir(&work, root);
        let exists = if root == "root" {
            true
        } else {
            root_abs_path.is_dir()
        };

        let (raw_files, _) = if root == "root" {
            (root_files.0, root_count)
        } else {
            collect_scope_files(&root_abs_path, root, Some(SCAN_CAP_PER_SCOPE), SCAN_CAP_PER_SCOPE)
        };

        let total_count = raw_files.len();
        let truncated = total_count > MAX_FOLDER_FILES;
        let mut files = Vec::with_capacity(total_count.min(MAX_FOLDER_FILES));
        for (rel_path, abs_path) in raw_files.into_iter().take(MAX_FOLDER_FILES) {
            let Ok(meta) = fs::metadata(&abs_path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let name = abs_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let ext = extension_of(&rel_path);
            let kind = static_kind_for_ext(&ext).unwrap_or_else(|| {
                // Peek only small unknown files so binary blobs aren't classified as text.
                classify_unknown_file(&abs_path)
            });
            files.push(WorkspaceFileEntry {
                rel_path,
                name,
                size_bytes: meta.len(),
                modified_at: modified_at_rfc3339(&meta),
                kind: kind.to_string(),
                ext,
            });
        }

        Ok(WorkspaceFileTree {
            ws_id: ws_id.to_string(),
            root: root.to_string(),
            root_abs_path,
            exists,
            files,
            truncated,
            total_count,
            counts,
        })
    }

    /// Reads one file inside a predefined folder, jailed strictly to `<ws>/work/<root>` (or `<ws>/INDEX.md`).
    pub fn workspace_folder_file(
        &self,
        ws_id: &str,
        root: &str,
        rel_path: &str,
    ) -> Result<WorkspaceFileContent, WorkspaceError> {
        let (abs_path, ext, rel_norm) = self.resolve_folder_target(ws_id, root, rel_path)?;
        let meta = fs::metadata(&abs_path)?;
        let size_bytes = meta.len();
        let name = abs_path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let modified_at = modified_at_rfc3339(&meta);

        let mut kind = static_kind_for_ext(&ext)
            .unwrap_or("text")
            .to_string();
        let mut is_binary = matches!(kind.as_str(), "image" | "audio" | "video" | "pdf");
        let mut truncated = false;
        let mut text: Option<String> = None;
        let mut line_count = 0usize;

        if !is_binary {
            let mut file = fs::File::open(&abs_path)?;
            let mut buf = Vec::with_capacity((size_bytes as usize).min(MAX_FILE_PREVIEW_BYTES));
            (&mut file).take((MAX_FILE_PREVIEW_BYTES as u64) + 1).read_to_end(&mut buf)?;
            if buf.len() > MAX_FILE_PREVIEW_BYTES {
                buf.truncate(MAX_FILE_PREVIEW_BYTES);
                truncated = true;
            }
            if buf.iter().take(8192).any(|b| *b == 0) {
                is_binary = true;
                kind = "binary".to_string();
            } else {
                match std::str::from_utf8(&buf) {
                    Ok(s) => {
                        line_count = if s.is_empty() { 0 } else { s.lines().count() };
                        text = Some(s.to_string());
                    }
                    Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 && truncated => {
                        let valid = &buf[..e.valid_up_to()];
                        if let Ok(s) = std::str::from_utf8(valid) {
                            line_count = if s.is_empty() { 0 } else { s.lines().count() };
                            text = Some(s.to_string());
                        }
                    }
                    Err(_) => {
                        if size_bytes <= MAX_FILE_PREVIEW_BYTES as u64 {
                            is_binary = true;
                            kind = "binary".to_string();
                        } else {
                            let lossy = String::from_utf8_lossy(&buf);
                            line_count = lossy.lines().count();
                            text = Some(lossy.into_owned());
                        }
                    }
                }
            }
        }

        let mime = if is_binary && !matches!(kind.as_str(), "image" | "audio" | "video" | "pdf") {
            "application/octet-stream".to_string()
        } else {
            let base_mime = mime_for_ext(&ext);
            if base_mime == "application/octet-stream" && !is_binary {
                "text/plain; charset=utf-8".to_string()
            } else {
                base_mime.to_string()
            }
        };

        Ok(WorkspaceFileContent {
            ws_id: ws_id.to_string(),
            root: root.to_string(),
            rel_path: rel_norm,
            abs_path,
            name,
            kind,
            mime,
            size_bytes,
            modified_at,
            is_binary,
            truncated,
            text,
            line_count,
        })
    }

    /// Resolves a jailed canonical path and MIME type for raw asset streaming (e.g. Markdown images).
    pub fn resolve_workspace_folder_raw_path(
        &self,
        ws_id: &str,
        root: &str,
        rel_path: &str,
    ) -> Result<(PathBuf, String), WorkspaceError> {
        let (abs_path, ext, _) = self.resolve_folder_target(ws_id, root, rel_path)?;
        Ok((abs_path, mime_for_ext(&ext).to_string()))
    }

    fn resolve_folder_target(
        &self,
        ws_id: &str,
        root: &str,
        rel_path: &str,
    ) -> Result<(PathBuf, String, String), WorkspaceError> {
        validate_scope(root)?;
        self.get_workspace(ws_id)?;
        let work = self.ensure_work_dir_present(ws_id)?;

        if root == "root" && rel_path == "INDEX.md" {
            return self.resolve_root_index(ws_id);
        }
        validate_rel_syntax(rel_path)?;
        let joined = safe_join_rel(&scope_dir(&work, root), rel_path).map_err(|_| {
            path_escape_error(format!("unsafe relative path `{rel_path}`"))
        })?;
        if root == "root" && rel_path.contains('/') {
            return Err(path_escape_error(format!(
                "root scope only allows top-level files, got `{rel_path}`"
            )));
        }

        if fs::symlink_metadata(&joined).is_err() {
            return Err(WorkspaceError::NotFound(format!(
                "file `{rel_path}` not found in workspace folder `{root}`"
            )));
        }
        let canon_base = fs::canonicalize(scope_dir(&work, root))?;
        let canon_file = fs::canonicalize(&joined).map_err(|e| {
            WorkspaceError::Io(std::io::Error::new(
                e.kind(),
                format!("cannot canonicalize {}: {e}", joined.display()),
            ))
        })?;
        if !canon_file.starts_with(&canon_base) || canon_file == canon_base {
            return Err(path_escape_error(format!(
                "path `{rel_path}` resolves outside `{root}/`"
            )));
        }
        if !fs::metadata(&canon_file)?.is_file() {
            return Err(WorkspaceError::UsageError(format!(
                "`{rel_path}` is not a regular file"
            )));
        }
        if root != "root" {
            for comp in canon_file.strip_prefix(&canon_base).unwrap_or(Path::new("")).components() {
                    if let Component::Normal(name) = comp
                        && is_ignored_name(name)
                {
                    return Err(path_escape_error(format!(
                            "access to `{}` inside folder view is not allowed",
                            name.to_string_lossy()
                    )));
                }
            }
        }
        let ext = extension_of(rel_path);
        Ok((canon_file, ext, rel_path.replace('\\', "/")))
    }

    fn resolve_root_index(
        &self,
        ws_id: &str,
    ) -> Result<(PathBuf, String, String), WorkspaceError> {
        let paths = self.workspace_paths(ws_id)?;
        let candidate = paths.index_md;
        if fs::symlink_metadata(&candidate).is_err() {
            return Err(WorkspaceError::NotFound(format!(
                "INDEX.md not found for workspace `{ws_id}`"
            )));
        }
        let canon_root = fs::canonicalize(&paths.root)?;
        let canon_file = fs::canonicalize(&candidate)?;
        if canon_file.parent() != Some(canon_root.as_path()) || !fs::metadata(&canon_file)?.is_file() {
            return Err(path_escape_error("INDEX.md resolves outside workspace root"));
        }
        Ok((canon_file, "md".to_string(), "INDEX.md".to_string()))
    }

    /// Copies (or moves) an artifact from `work/artifacts` into `work/docs` under the same relative path.
    pub fn promote_artifact_to_docs(
        &self,
        ws_id: &str,
        rel_path: &str,
        move_source: bool,
    ) -> Result<PromoteToDocsResult, WorkspaceError> {
        let _guard = self.workspace_guard(ws_id, false)?;
        self.get_workspace(ws_id)?;
        let work = self.ensure_work_dir_present(ws_id)?;
        validate_rel_syntax(rel_path)?;
        let rel = Path::new(rel_path);

        let artifacts_dir = work.join("artifacts");
        let docs_dir = work.join("docs");
        fs::create_dir_all(&artifacts_dir)?;
        fs::create_dir_all(&docs_dir)?;
        let canon_artifacts = fs::canonicalize(&artifacts_dir)?;
        let canon_docs = fs::canonicalize(&docs_dir)?;

        let src = artifacts_dir.join(rel);
        let symlink_meta = fs::symlink_metadata(&src).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                WorkspaceError::NotFound(format!(
                    "artifact `{rel_path}` not found in workspace `{ws_id}`"
                ))
            } else {
                WorkspaceError::Io(e)
            }
        })?;
        if symlink_meta.file_type().is_symlink() {
            return Err(path_escape_error(format!(
                "refusing to promote symlink `{rel_path}` from artifacts"
            )));
        }
        let canon_src = fs::canonicalize(&src).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                WorkspaceError::NotFound(format!(
                    "artifact `{rel_path}` not found in workspace `{ws_id}`"
                ))
            } else {
                WorkspaceError::Io(e)
            }
        })?;
        if canon_src == canon_artifacts || !canon_src.starts_with(&canon_artifacts) {
            return Err(path_escape_error(format!(
                "artifact path `{rel_path}` resolves outside `artifacts/`"
            )));
        }

        let is_dir = symlink_meta.is_dir();
        if !is_dir && !symlink_meta.is_file() {
            return Err(WorkspaceError::UsageError(format!(
                "`{rel_path}` is not a regular file or directory"
            )));
        }

        let dst = docs_dir.join(rel);
        let parent = dst.parent().unwrap_or(&docs_dir);
        ensure_jailed_dirs(&docs_dir, &canon_docs, parent)?;

        let mut file_count = 0usize;
        if is_dir {
            copy_dir_tree(&canon_src, &dst, &mut file_count)?;
        } else {
            copy_file_clone(&canon_src, &dst)?;
            file_count = 1;
        }

        if move_source {
            if is_dir {
                fs::remove_dir_all(&canon_src)?;
            } else {
                fs::remove_file(&canon_src)?;
            }
        }

        Ok(PromoteToDocsResult {
            ws_id: ws_id.to_string(),
            source_rel_path: rel_path.to_string(),
            target_rel_path: rel_path.to_string(),
            is_dir,
            file_count,
            moved: move_source,
            target_abs_path: dst,
        })
    }

    /// Clones arbitrary files or folders into `work/inputs` without modifying sources.
    pub fn import_to_inputs(
        &self,
        ws_id: &str,
        source_paths: &[PathBuf],
        target_subdir: Option<&str>,
    ) -> Result<ImportInputsResult, WorkspaceError> {
        let _guard = self.workspace_guard(ws_id, false)?;
        self.get_workspace(ws_id)?;
        let work = self.ensure_work_dir_present(ws_id)?;
        if source_paths.is_empty() {
            return Err(WorkspaceError::UsageError(
                "source_paths must not be empty".into(),
            ));
        }

        let inputs_dir = work.join("inputs");
        if inputs_dir.symlink_metadata().is_ok_and(|m|!m.is_dir()) {
            return Err(path_escape_error("inputs must be a real directory"));
        }
        fs::create_dir_all(&inputs_dir)?;
        let canon_inputs = fs::canonicalize(&inputs_dir)?;

        let dest_dir = match target_subdir.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sub) => {
                validate_rel_syntax(sub)?;
                self.guard_input_change(ws_id, Path::new(sub))?;
                let dir = inputs_dir.join(sub);
                ensure_jailed_dirs(&inputs_dir, &canon_inputs, &dir)?;
                dir
            }
            None => inputs_dir.clone(),
        };

        let home = self.home();
        let meta_db = fs::canonicalize(home.meta_db_path()).ok();
        let canon_cas = fs::canonicalize(home.cas_dir()).unwrap_or_else(|_| home.cas_dir());

        let mut imported = Vec::new();
        let mut file_count = 0usize;

        for src in source_paths {
            if !src.is_absolute() || src.as_os_str().is_empty() {
                return Err(WorkspaceError::UsageError(format!(
                    "source path `{}` must be absolute",
                    src.display()
                )));
            }
            if src.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(path_escape_error(format!(
                    "source path `{}` must not contain `..`",
                    src.display()
                )));
            }
            let src_meta = fs::symlink_metadata(src).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    WorkspaceError::NotFound(format!("source `{}` does not exist", src.display()))
                } else {
                    WorkspaceError::Io(e)
                }
            })?;
            if src_meta.file_type().is_symlink() {
                return Err(path_escape_error(format!(
                    "refusing to import symlink `{}`",
                    src.display()
                )));
            }
            let canon_src = fs::canonicalize(src).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    WorkspaceError::NotFound(format!("source `{}` does not exist", src.display()))
                } else {
                    WorkspaceError::Io(e)
                }
            })?;
            if canon_src.starts_with(home.assets_dir()) {
                return Err(path_escape_error("Use the project asset mount action for shared inputs"));
            }
            if canon_src.starts_with(&canon_inputs) {
                return Err(path_escape_error(format!(
                    "source `{}` is already inside `work/inputs`",
                    src.display()
                )));
            }
            if canon_src.starts_with(&canon_cas) || meta_db.as_ref() == Some(&canon_src) {
                return Err(path_escape_error(format!(
                    "refusing to import internal AetherFS storage `{}`",
                    src.display()
                )));
            }
            let name = canon_src
                .file_name()
                .filter(|n| !n.is_empty() && *n != "." && *n != "..")
                .ok_or_else(|| {
                    WorkspaceError::UsageError(format!(
                        "source `{}` has no valid file name",
                        src.display()
                    ))
                })?;
            let dst = unique_input_destination(&dest_dir, name);
            let is_dir = src_meta.is_dir();
            if !is_dir && !src_meta.is_file() {
                return Err(WorkspaceError::UsageError(format!(
                    "source `{}` is not a regular file or directory",
                    src.display()
                )));
            }
            if is_dir {
                clone_or_copy_input_dir(&canon_src, &dst, &mut file_count, 0)?;
            } else {
                clone_or_copy_input_file(&canon_src, &dst)?;
                file_count += 1;
            }
            let rel = dst
                .strip_prefix(&inputs_dir)
                .map_err(|_| path_escape_error("imported destination escaped inputs"))?
                .to_string_lossy()
                .replace('\\', "/");
            imported.push(rel);
        }

        Ok(ImportInputsResult {
            ws_id: ws_id.to_string(),
            imported,
            file_count,
            target_dir: dest_dir.to_string_lossy().into_owned(),
        })
    }

    /// Deletes only a file or folder inside `work/inputs`, never following symlinks out.
    pub fn delete_from_inputs(
        &self,
        ws_id: &str,
        rel_path: &str,
    ) -> Result<DeleteInputResult, WorkspaceError> {
        let _guard = self.workspace_guard(ws_id, false)?;
        self.get_workspace(ws_id)?;
        let work = self.ensure_work_dir_present(ws_id)?;
        validate_rel_syntax(rel_path)?;

        let inputs_dir = work.join("inputs");
        if fs::symlink_metadata(&inputs_dir).is_err() {
            return Err(WorkspaceError::NotFound(format!(
                "inputs directory not found for workspace `{ws_id}`"
            )));
        }
        if !inputs_dir.symlink_metadata()?.is_dir() {
            return Err(path_escape_error("inputs must be a real directory"));
        }
        self.guard_input_change(ws_id, Path::new(rel_path))?;
        let canon_inputs = fs::canonicalize(&inputs_dir)?;
        let target = inputs_dir.join(rel_path);
        if !target.parent().is_some_and(|p| p.canonicalize().is_ok_and(|d| d.starts_with(&canon_inputs))) {
            return Err(path_escape_error("input parent is outside inputs"));
        }
        let meta = fs::symlink_metadata(&target).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                WorkspaceError::NotFound(format!("input `{rel_path}` not found"))
            } else {
                WorkspaceError::Io(e)
            }
        })?;

        if meta.file_type().is_symlink() {
            fs::remove_file(&target)?;
            return Ok(DeleteInputResult {
                ws_id: ws_id.to_string(),
                rel_path: rel_path.to_string(),
                is_dir: false,
                removed: true,
            });
        }

        let canon_target = fs::canonicalize(&target)?;
        if canon_target == canon_inputs || !canon_target.starts_with(&canon_inputs) {
            return Err(path_escape_error(format!(
                "input path `{rel_path}` resolves outside `inputs/`"
            )));
        }
        let is_dir = meta.is_dir();
        if is_dir {
            fs::remove_dir_all(&canon_target)?;
        } else {
            fs::remove_file(&canon_target)?;
        }
        Ok(DeleteInputResult {
            ws_id: ws_id.to_string(),
            rel_path: rel_path.to_string(),
            is_dir,
            removed: true,
        })
    }
}

fn unique_input_destination(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let first = dir.join(name);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let name_str = name.to_string_lossy();
    let (stem, ext) = match name_str.rfind('.') {
        Some(pos) if pos > 0 => (&name_str[..pos], &name_str[pos..]),
        _ => (name_str.as_ref(), ""),
    };
    for n in 2..=10_000u32 {
        let candidate = dir.join(format!("{stem}-{n}{ext}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
    dir.join(format!(
        "{stem}-{}{ext}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ))
}

fn clone_or_copy_input_file(src: &Path, dst: &Path) -> Result<(), WorkspaceError> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    if aetherfs_apfs::clone_path(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst)?;
    Ok(())
}

fn clone_or_copy_input_dir(
    src: &Path,
    dst: &Path,
    file_count: &mut usize,
    depth: usize,
) -> Result<(), WorkspaceError> {
    if depth > 64 {
        return Err(WorkspaceError::UsageError(
            "input directory nesting exceeds maximum depth (64)".into(),
        ));
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            fs::create_dir_all(&to)?;
            clone_or_copy_input_dir(&from, &to, file_count, depth + 1)?;
        } else if ft.is_file() {
            clone_or_copy_input_file(&from, &to)?;
            *file_count += 1;
        }
    }
    Ok(())
}

static PROMOTE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn ensure_jailed_dirs(base: &Path, canon_base: &Path, target_dir: &Path) -> Result<(), WorkspaceError> {
    let rel = target_dir
        .strip_prefix(base)
        .map_err(|_| path_escape_error("target parent outside docs"))?;
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        if let Component::Normal(name) = comp {
            cur.push(name);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(path_escape_error(format!(
                            "docs subdirectory `{}` is a symlink or non-directory",
                            cur.display()
                        )));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&cur)?;
                }
                Err(e) => return Err(WorkspaceError::Io(e)),
            }
        }
    }
    let canon_cur = fs::canonicalize(&cur)?;
    if !canon_cur.starts_with(canon_base) {
        return Err(path_escape_error("docs target parent escapes docs root"));
    }
    Ok(())
}

fn copy_dir_tree(src: &Path, dst: &Path, file_count: &mut usize) -> Result<(), WorkspaceError> {
    // Staging next to the destination avoids partially overwriting an existing docs folder on failure.
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let file_name = dst.file_name().unwrap_or_default().to_string_lossy();
    let mut attempt = 0u32;
    let staging = loop {
        let n = PROMOTE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".promote-staging-{file_name}-{}-{n}",
            std::process::id()
        ));
        if fs::symlink_metadata(&candidate).is_err() {
            break candidate;
        }
        attempt += 1;
        if attempt > 64 {
            return Err(WorkspaceError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "cannot allocate staging directory for promote",
            )));
        }
    };

    let copy_res = (|| -> Result<(), WorkspaceError> {
        copy_dir_contents_inner(src, &staging, file_count, 0)?;
        Ok(())
    })();
    if let Err(e) = copy_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }

    if fs::symlink_metadata(dst).is_ok() {
        if dst.is_dir() && !dst.is_symlink() {
            merge_staging_into_dir(&staging, dst)?;
            fs::remove_dir_all(&staging)?;
        } else {
            let _ = fs::remove_dir_all(&staging);
            return Err(WorkspaceError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("destination `{}` is not a directory", dst.display()),
            )));
        }
    } else {
        fs::rename(&staging, dst)?;
    }
    Ok(())
}

fn copy_dir_contents_inner(
    src: &Path,
    staging: &Path,
    file_count: &mut usize,
    depth: usize,
) -> Result<(), WorkspaceError> {
    if depth > 64 {
        return Err(WorkspaceError::UsageError(
            "artifact directory nesting exceeds maximum depth (64)".into(),
        ));
    }
    fs::create_dir_all(staging)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(".promote-staging-") {
            continue;
        }
        let ft = entry.file_type()?;
        let from = entry.path();
        let to = staging.join(&name);
        if ft.is_symlink() {
            return Err(path_escape_error(format!(
                "refusing to promote directory containing symlink `{}`",
                from.display()
            )));
        }
        if ft.is_dir() {
            copy_dir_contents_inner(&from, &to, file_count, depth + 1)?;
        } else if ft.is_file() {
            copy_file_clone(&from, &to)?;
            *file_count += 1;
        }
    }
    Ok(())
}

fn merge_staging_into_dir(staging: &Path, dst: &Path) -> Result<(), WorkspaceError> {
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ft = entry.file_type()?;
        if ft.is_dir() {
            if to.exists() {
                if !to.is_dir() || to.is_symlink() {
                    return Err(WorkspaceError::Io(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        format!("cannot merge directory into non-directory `{}`", to.display()),
                    )));
                }
                merge_staging_into_dir(&from, &to)?;
            } else {
                fs::rename(&from, &to)?;
            }
        } else {
            if fs::symlink_metadata(&to).is_ok() {
                if to.is_dir() {
                    return Err(WorkspaceError::Io(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        format!("cannot overwrite directory `{}` with file", to.display()),
                    )));
                }
                fs::remove_file(&to)?;
            }
            fs::rename(&from, &to)?;
        }
    }
    Ok(())
}

fn copy_file_clone(src: &Path, dst: &Path) -> Result<(), WorkspaceError> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let n = PROMOTE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".promote-tmp-{}-{n}", std::process::id()));
    let _ = fs::remove_file(&tmp);

    if aetherfs_apfs::clone_path(src, &tmp).is_err() {
        let _ = fs::remove_file(&tmp);
        if let Err(e) = fs::copy(src, &tmp) {
            let _ = fs::remove_file(&tmp);
            return Err(WorkspaceError::Io(e));
        }
    }

    if let Ok(meta) = fs::symlink_metadata(dst) {
        if meta.is_dir() {
            let _ = fs::remove_file(&tmp);
            return Err(WorkspaceError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("destination `{}` is a directory", dst.display()),
            )));
        }
        fs::remove_file(dst)?;
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(WorkspaceError::Io(e));
    }
    Ok(())
}

fn classify_unknown_file(path: &Path) -> &'static str {
    let Ok(mut file) = fs::File::open(path) else {
        return "binary";
    };
    let mut buf = vec![0u8; 8192];
    let Ok(n) = file.read(&mut buf) else {
        return "binary";
    };
    let slice = &buf[..n];
    if slice.contains(&0) || std::str::from_utf8(slice).is_err() {
        "binary"
    } else {
        "text"
    }
}
