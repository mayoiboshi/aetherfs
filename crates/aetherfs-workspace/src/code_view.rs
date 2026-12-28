use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use aetherfs_apfs::{atomic_write_file, clone_path, fsync_dir, remove_tree_force};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::WorkspaceError;
use crate::code_compare::Comparison;
use crate::{CodeComparison, WorkspaceManager};
use crate::diff::compute_text_hunks;
use crate::git_util::{now_rfc3339, random_hex, run_git, safe_join_rel};
use crate::types::DiffHunk;

const MAX_CODE_BYTES: usize = 1024 * 1024;
const MAX_CODE_TREE_FILES: usize = 20_000;

const VIEW_IGNORE_DIRS: &[&str] = &[
    ".git", "node_modules", ".venv", "venv", "__pycache__", "target", "dist", "build", ".next",
    ".DS_Store",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeViewEntry {
    pub path: String,
    pub repo_rel: Option<String>,
    pub branch: Option<String>,
    pub size_bytes: u64,
    pub change_status: Option<String>,
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeViewRepoSummary {
    pub rel_path: String,
    pub branch: Option<String>,
    pub head_short: Option<String>,
    pub dirty: bool,
    pub file_count: usize,
    pub changed_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeViewTree {
    pub ws_id: String,
    pub root_kind: String,
    pub total_files: usize,
    #[serde(default)]
    pub unfiltered_files: usize,
    pub changed_files: usize,
    pub repos: Vec<CodeViewRepoSummary>,
    pub entries: Vec<CodeViewEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeViewFile {
    pub path: String,
    pub abs_path: String,
    pub repo_rel: Option<String>,
    pub branch: Option<String>,
    pub change_status: Option<String>,
    pub language: String,
    pub size_bytes: u64,
    pub is_binary: bool,
    pub truncated: bool,
    pub line_count: usize,
    pub content: Option<String>,
    pub diff_hunks: Option<Vec<DiffHunk>>,
    pub added_lines: usize,
    pub removed_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterializedCodeView {
    pub ws_id: String,
    pub path: PathBuf,
    pub file_count: usize,
}

pub(crate) fn language_for_path(rel_path: &str) -> String {
    let name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    if name == "Dockerfile" || name.starts_with("Dockerfile.") {
        return "dockerfile".to_string();
    }
    if name == "Makefile" || name == "GNUmakefile" || name == "makefile" {
        return "makefile".to_string();
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let lang = match ext.as_str() {
        "rs" => "rs",
        "ts" | "mts" | "cts" => "ts",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "js",
        "jsx" => "jsx",
        "py" => "py",
        "go" => "go",
        "java" => "java",
        "kt" | "kts" => "kt",
        "swift" => "swift",
        "c" => "c",
        "cpp" | "cc" | "cxx" => "cpp",
        "h" | "hpp" | "hh" => "h",
        "md" | "markdown" => "md",
        "json" | "json5" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" | "sass" => "scss",
        "sql" => "sql",
        "sh" => "sh",
        "bash" => "bash",
        "zsh" => "zsh",
        "xml" | "svg" => "xml",
        _ => "text",
    };
    lang.to_string()
}

pub(crate) fn git_raw_stdout(repo_dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = Command::new("git");
    cmd
        .current_dir(repo_dir)
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
    let out = cmd.output().ok()?;
    if out.status.success() { Some(out.stdout) } else { None }
}

/// Computes change status map relative to fixed `base_commit` when provided:
/// combines `git diff --name-status -z <base_commit>` (committed + uncommitted changes vs base)
/// with untracked files from `git ls-files --others --exclude-standard -z`.
pub fn git_change_status_map(repo_dir: &Path, base_commit: Option<&str>) -> HashMap<String, char> {
    if let Some(base) = base_commit.filter(|b| !b.trim().is_empty()) {
        if !crate::git_util::git_success(
            repo_dir,
            &["cat-file", "-e", &format!("{base}^{{commit}}")],
        ) {
            return git_change_status_map(repo_dir, None);
        }
        let mut map = HashMap::new();
        let base_s = base.to_string();
        if let Some(raw) = git_raw_stdout(repo_dir, &["diff", "--name-status", "-z", &base_s]) {
            let parts: Vec<&[u8]> = raw.split(|b| *b == 0).filter(|s| !s.is_empty()).collect();
            let mut i = 0usize;
            while i < parts.len() {
                let code = String::from_utf8_lossy(parts[i]);
                let first = code.chars().next().unwrap_or('M');
                if matches!(first, 'R' | 'C') {
                    if i + 2 < parts.len() {
                        let dst = String::from_utf8_lossy(parts[i + 2]).into_owned();
                        map.insert(dst, if first == 'R' { 'M' } else { 'A' });
                    }
                    i += 3;
                    continue;
                }
                if i + 1 < parts.len() {
                    let rel = String::from_utf8_lossy(parts[i + 1]).into_owned();
                    let st = match first {
                        'A' => 'A',
                        'D' => 'D',
                        'T' => 'T',
                        _ => 'M',
                    };
                    map.insert(rel, st);
                }
                i += 2;
            }
        }
        if let Some(untracked) = git_raw_stdout(
            repo_dir,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        ) {
            for p in untracked.split(|b| *b == 0).filter(|s| !s.is_empty()) {
                let rel = String::from_utf8_lossy(p).into_owned();
                map.entry(rel).or_insert('A');
            }
        }
        return map;
    }

    let mut map = HashMap::new();
    let Some(raw) = git_raw_stdout(repo_dir, &["status", "--porcelain=v1", "-z", "-uall"]) else {
        return map;
    };
    let parts: Vec<&[u8]> = raw.split(|b| *b == 0).filter(|s| !s.is_empty()).collect();
    let mut i = 0usize;
    while i < parts.len() {
        let rec = parts[i];
        if rec.len() >= 4 {
            let x = rec[0] as char;
            let y = rec[1] as char;
            let rel = String::from_utf8_lossy(&rec[3..]).into_owned();
            let status_char = if x == '?' && y == '?' {
                'A'
            } else if x == 'D' || y == 'D' {
                'D'
            } else if x == 'R' || y == 'R' {
                // Porcelain v1 -z rename emits next NUL field as the original path.
                i += 1;
                'R'
            } else if x == 'A' || y == 'A' || x == 'C' || y == 'C' {
                'A'
            } else {
                'M'
            };
            map.insert(rel, status_char);
        }
        i += 1;
    }
    map
}

fn list_git_tracked_and_untracked(repo_dir: &Path) -> Vec<String> {
    let Some(raw) = git_raw_stdout(
        repo_dir,
        &["ls-files", "--cached", "--others", "--exclude-standard", "-z"],
    ) else {
        return Vec::new();
    };
    let mut set: Vec<String> = raw
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    set.sort();
    set.dedup();
    set
}

pub(crate) fn is_ignored_component(rel: &Path, skip_scratch: bool) -> bool {
    if skip_scratch && rel.starts_with("scratch") {
        return true;
    }
    rel.components().any(|c| {
        let Component::Normal(name) = c else {
            return false;
        };
        let s = name.to_string_lossy();
        VIEW_IGNORE_DIRS.contains(&s.as_ref())
    })
}

impl WorkspaceManager {
    /// Builds the unified read-only code tree (`single-git`, `multi-repo`, or `plain`).
    pub fn code_view_tree(
        &self,
        ws_id: &str,
        changed_only: bool,
    ) -> Result<CodeViewTree, WorkspaceError> {
        self.code_view_tree_compared(ws_id, changed_only, CodeComparison::Cumulative)
    }

    pub fn code_view_tree_compared(
        &self,
        ws_id: &str,
        changed_only: bool,
        comparison: CodeComparison,
    ) -> Result<CodeViewTree, WorkspaceError> {
        let delivery = self.comparison_delivery(ws_id, comparison)?;
        let _work = self.ensure_work_dir_present(ws_id)?;
        let ws = self.get_workspace(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;
        let work = paths.work;
        let bound = self.store.db().list_workspace_repos(ws_id)?;
        let origin_ref = if ws.origin_path.is_empty() {
            None
        } else {
            Some(Path::new(&ws.origin_path))
        };

        let mut entries_map: BTreeMap<String, CodeViewEntry> = BTreeMap::new();
        let mut repo_summaries = Vec::new();

        let (root_kind, discovered) = if work.join(".git").exists() {
            ("single-git".to_string(), Vec::new())
        } else {
            let d = crate::git_util::discover_git_repos(&work, origin_ref);
            if d.is_empty() {
                ("plain".to_string(), Vec::new())
            } else {
                ("multi-repo".to_string(), d)
            }
        };

        if root_kind == "single-git" {
            let base_commit = bound
                .iter()
                .find(|r| r.rel_path == ".")
                .map(|r| r.base_commit.as_str())
                .filter(|s| !s.is_empty())
                .or(ws.base_commit.as_deref());
            let status_map = Comparison::load(
                self, &work, ".", base_commit, comparison, delivery.as_ref(),
            )?.changes;
            let files = list_git_tracked_and_untracked(&work);
            let branch = run_git(&work, &["rev-parse", "--abbrev-ref", "HEAD"])
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let head_short = run_git(&work, &["rev-parse", "--short", "HEAD"])
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let mut changed_count = 0usize;
            let mut non_deleted_count = 0usize;

            let mut all_paths = files;
            for (p, st) in &status_map {
                if *st == 'D' {
                    all_paths.push(p.clone());
                }
            }
            all_paths.sort();
            all_paths.dedup();

            for rel_file in all_paths {
                let st = status_map.get(&rel_file).map(|c| c.to_string());
                if st.is_some() {
                    changed_count += 1;
                }
                let abs = work.join(&rel_file);
                let exists = abs.is_file();
                if exists {
                    non_deleted_count += 1;
                }
                let size = if exists {
                    fs::metadata(&abs).map(|m| m.len()).unwrap_or(0)
                } else {
                    0
                };
                entries_map.insert(
                    rel_file.clone(),
                    CodeViewEntry {
                        path: rel_file.clone(),
                        repo_rel: Some(rel_file.clone()),
                        branch: branch.clone(),
                        size_bytes: size,
                        change_status: st,
                        language: language_for_path(&rel_file),
                    },
                );
            }
            repo_summaries.push(CodeViewRepoSummary {
                rel_path: ".".to_string(),
                branch,
                head_short,
                dirty: !git_change_status_map(&work, None).is_empty(),
                file_count: non_deleted_count,
                changed_count,
            });
        } else if root_kind == "multi-repo" {
            for r in &discovered {
                let repo_abs = work.join(&r.rel_path);
                let bound_base = bound
                    .iter()
                    .find(|b| b.rel_path == r.rel_path)
                    .map(|b| b.base_commit.as_str())
                    .filter(|s| !s.is_empty());
                let display_prefix = r
                    .rel_path
                    .strip_prefix("repos/")
                    .unwrap_or(&r.rel_path)
                    .to_string();
                let status_map = Comparison::load(
                    self, &repo_abs, &r.rel_path, bound_base, comparison, delivery.as_ref(),
                )?.changes;
                let files = list_git_tracked_and_untracked(&repo_abs);
                let mut all_paths: Vec<String> = files;
                for (p, st) in &status_map {
                    if *st == 'D' {
                        all_paths.push(p.clone());
                    }
                }
                all_paths.sort();
                all_paths.dedup();

                let mut changed_count = 0usize;
                let mut non_deleted_count = 0usize;
                for f in all_paths {
                    let st = status_map.get(&f).map(|c| c.to_string());
                    if st.is_some() {
                        changed_count += 1;
                    }
                    let rel_to_work = format!("{}/{}", r.rel_path, f);
                    let abs = work.join(&rel_to_work);
                    let exists = abs.is_file();
                    if exists {
                        non_deleted_count += 1;
                    }
                    let size = if exists {
                        fs::metadata(&abs).map(|m| m.len()).unwrap_or(0)
                    } else {
                        0
                    };
                    let view_path = format!("{display_prefix}/{f}");
                    entries_map.insert(
                        view_path.clone(),
                        CodeViewEntry {
                            path: view_path,
                            repo_rel: Some(rel_to_work),
                            branch: r.branch.clone(),
                            size_bytes: size,
                            change_status: st,
                            language: language_for_path(&f),
                        },
                    );
                }

                repo_summaries.push(CodeViewRepoSummary {
                    rel_path: r.rel_path.clone(),
                    branch: r.branch.clone(),
                    head_short: r.head_short.clone(),
                    dirty: r.dirty,
                    file_count: non_deleted_count,
                    changed_count,
                });
            }

            // Also include plain non-Git files sitting directly inside work/repos/.
            let repos_root = work.join("repos");
            if repos_root.is_dir() {
                for p in scan_plain_tree(&repos_root, false) {
                    let rel_to_work = format!("repos/{p}");
                    let abs = work.join(&rel_to_work);
                    if !abs.is_file() {
                        continue;
                    }
                    let size = fs::metadata(&abs).map(|m| m.len()).unwrap_or(0);
                    let view_path = p.clone();
                    entries_map.entry(view_path.clone()).or_insert(CodeViewEntry {
                        path: view_path,
                        repo_rel: Some(rel_to_work),
                        branch: None,
                        size_bytes: size,
                        change_status: None,
                        language: language_for_path(&p),
                    });
                }
            }
            repo_summaries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        } else {
            // Case 3: no Git repos — scan work/repos/ if non-empty, else work/.
            let repos_dir = work.join("repos");
            let scan_repos = repos_dir.is_dir() && has_any_plain_file(&repos_dir);
            if scan_repos {
                for p in scan_plain_tree(&repos_dir, false) {
                    let rel_to_work = format!("repos/{p}");
                    let abs = work.join(&rel_to_work);
                    let size = fs::metadata(&abs).map(|m| m.len()).unwrap_or(0);
                    entries_map.insert(
                        p.clone(),
                        CodeViewEntry {
                            path: p.clone(),
                            repo_rel: Some(rel_to_work),
                            branch: None,
                            size_bytes: size,
                            change_status: None,
                            language: language_for_path(&p),
                        },
                    );
                }
            } else {
                for p in scan_plain_tree(&work, self.managed_scratch(ws_id, &work)?) {
                    let abs = work.join(&p);
                    let size = fs::metadata(&abs).map(|m| m.len()).unwrap_or(0);
                    entries_map.insert(
                        p.clone(),
                        CodeViewEntry {
                            path: p.clone(),
                            repo_rel: Some(p.clone()),
                            branch: None,
                            size_bytes: size,
                            change_status: None,
                            language: language_for_path(&p),
                        },
                    );
                }
            }
        }

        let unfiltered_files = entries_map.len();
        let changed_files = entries_map.values().filter(|e| e.change_status.is_some()).count();
        let mut entries: Vec<CodeViewEntry> = entries_map.into_values().collect();
        if changed_only {
            entries.retain(|e| e.change_status.is_some());
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        entries.truncate(MAX_CODE_TREE_FILES);
        let total_files = entries.len();

        Ok(CodeViewTree {
            ws_id: ws_id.to_string(),
            root_kind,
            unfiltered_files,
            total_files,
            changed_files,
            repos: repo_summaries,
            entries,
        })
    }

    /// Reads one code file (jailed inside `work/` and free of `.git` components) with fixed `base_commit` diff.
    pub fn code_view_file(
        &self,
        ws_id: &str,
        view_path: &str,
    ) -> Result<CodeViewFile, WorkspaceError> {
        self.code_view_file_compared(ws_id, view_path, CodeComparison::Cumulative)
    }

    pub fn code_view_file_compared(
        &self,
        ws_id: &str,
        view_path: &str,
        comparison: CodeComparison,
    ) -> Result<CodeViewFile, WorkspaceError> {
        self.ensure_work_dir_present(ws_id)?;
        let paths = self.workspace_paths(ws_id)?;
        let work = paths.work;
        let ws = self.get_workspace(ws_id)?;

        let rel = Path::new(view_path);
        if view_path.trim().is_empty()
            || rel.is_absolute()
            || rel.components().any(|c| match c {
                Component::Normal(name) => name == ".git",
                Component::CurDir => true,
                _ => true,
            })
        {
            return Err(WorkspaceError::PolicyRefusal {
                code: "PATH_ESCAPE",
                message: format!("invalid or escaping code_view path `{view_path}` (or `.git` component)"),
                recovery: "Pass a clean file path from `code_view_tree` entries".into(),
                next_command: None,
            });
        }

        let rel_str_norm = rel.to_string_lossy().replace('\\', "/");
        let bound = self.store.db().list_workspace_repos(ws_id)?;
        let origin_ref_for_lookup = if ws.origin_path.is_empty() {
            None
        } else {
            Some(Path::new(&ws.origin_path))
        };
        let repo_candidates = code_repo_mappings(&work, &ws, &bound, origin_ref_for_lookup.as_deref());
        // Prefer the longest matching repo display prefix (handles `repos/` stripping and non-stripped paths).
        let chosen_path = repo_candidates
            .iter()
            .filter_map(|m| {
                if m.view_prefix == "." {
                    rel_str_norm
                        .strip_prefix("")
                        .map(|rest| (0usize, work.join(rest)))
                } else {
                    let prefix = format!("{}/", m.view_prefix);
                    rel_str_norm.strip_prefix(&prefix).and_then(|rest| {
                        if rest.is_empty() {
                            None
                        } else {
                            Some((m.view_prefix.len(), work.join(&m.work_rel).join(rest)))
                        }
                    })
                }
            })
            .max_by_key(|(plen, _)| *plen)
            .map(|(_, p)| p)
            .filter(|p| fs::symlink_metadata(p).is_ok())
            .or_else(|| {
                let cand_direct = work.join(rel);
                let cand_repos = work.join("repos").join(rel);
                if fs::symlink_metadata(&cand_direct).is_ok() {
                    Some(cand_direct)
                } else if fs::symlink_metadata(&cand_repos).is_ok() {
                    Some(cand_repos)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| work.join(rel));
        let chosen_path = if fs::symlink_metadata(&chosen_path).is_err() {
            self.resolve_logical_code_path(&work, ws_id, rel)?
        } else {
            chosen_path
        };

        let canon_work = fs::canonicalize(&work)?;
        let file_exists = fs::symlink_metadata(&chosen_path)
            .map(|m| m.is_file() || m.file_type().is_symlink())
            .unwrap_or(false);
        if fs::symlink_metadata(&chosen_path).is_ok() {
            let canon_file = fs::canonicalize(&chosen_path)?;
            if !canon_file.starts_with(&canon_work) || canon_file == canon_work {
                return Err(WorkspaceError::PolicyRefusal {
                    code: "PATH_ESCAPE",
                    message: format!("path `{view_path}` resolves outside workspace `work/`"),
                    recovery: "Choose a file physically inside `work/` without escaping symlinks".into(),
                    next_command: None,
                });
            }
        }
        let rel_to_work = chosen_path
            .strip_prefix(&work)
            .map_err(|_| WorkspaceError::UsageError("failed to relativize work path".into()))?
            .to_string_lossy()
            .replace('\\', "/");

        let language = language_for_path(&rel_to_work);
        let mut size_bytes = 0u64;
        let mut is_binary = false;
        let mut truncated = false;
        let mut content: Option<String> = None;
        let mut raw_live: Vec<u8> = Vec::new();

        if file_exists {
            let meta = fs::metadata(&chosen_path)?;
            if meta.is_file() {
                size_bytes = meta.len();
                let mut f = fs::File::open(&chosen_path)?;
                let mut buf = Vec::with_capacity(MAX_CODE_BYTES.min(size_bytes as usize));
                (&mut f)
                    .take((MAX_CODE_BYTES as u64) + 1)
                    .read_to_end(&mut buf)?;
                if buf.len() > MAX_CODE_BYTES {
                    buf.truncate(MAX_CODE_BYTES);
                    truncated = true;
                }
                is_binary = buf.iter().take(8192).any(|b| *b == 0)
                    || std::str::from_utf8(&buf).is_err();
                if !is_binary {
                    if let Ok(text) = std::str::from_utf8(&buf) {
                        content = Some(text.to_string());
                    }
                }
                raw_live = buf;
            }
        }

        let line_count = content
            .as_deref()
            .map(|t| if t.is_empty() { 0 } else { t.lines().count() })
            .unwrap_or(0);

        // Use the same repository bindings and comparison point as the tree.
        let delivery = self.comparison_delivery(ws_id, comparison)?;
        let mut discovered = repo_candidates;
        discovered.sort_by_key(|m| std::cmp::Reverse(m.work_rel.len()));

        let mut repo_rel_out: Option<String> = Some(rel_to_work.clone());
        let mut branch: Option<String> = None;
        let mut change_status: Option<String> = None;
        let mut diff_hunks: Option<Vec<DiffHunk>> = None;
        let mut added_lines = 0usize;
        let mut removed_lines = 0usize;

        for mapping in &discovered {
            let repo_rel_dir = &mapping.work_rel;
            let repo_abs = work.join(&mapping.work_rel);
            let rel_in_repo = if repo_rel_dir == "." {
                rel_to_work.clone()
            } else if let Some(rest) = rel_to_work.strip_prefix(&format!("{repo_rel_dir}/")) {
                rest.to_string()
            } else {
                continue;
            };
            branch = mapping.branch.clone().or_else(|| {
                run_git(&repo_abs, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .ok()
                    .map(|s| s.trim().to_string())
            });
            repo_rel_out = Some(rel_to_work.clone());

            let base_commit = mapping.base_commit.as_deref().filter(|b| !b.is_empty());
            let compared = Comparison::load(
                self, &repo_abs, repo_rel_dir, base_commit, comparison, delivery.as_ref(),
            )?;
            if !compared.has_base() {
                break;
            }
            change_status = compared.changes.get(&rel_in_repo).map(|c| c.to_string());
            if !file_exists && change_status.is_none() && comparison == CodeComparison::Cumulative {
                change_status = Some("D".to_string());
            }

            if !is_binary && change_status.is_some() {
                let baseline_bytes = compared.before(&repo_abs, &rel_in_repo);
                let old_str = baseline_bytes
                    .as_deref()
                    .and_then(|b| std::str::from_utf8(b).ok())
                    .unwrap_or("");
                let new_str = std::str::from_utf8(&raw_live).unwrap_or("");
                let (hunks, added, removed) = compute_text_hunks(old_str, new_str);
                diff_hunks = Some(hunks);
                added_lines = added;
                removed_lines = removed;
            } else {
                diff_hunks = Some(Vec::new());
            }
            break;
        }

        Ok(CodeViewFile {
            path: view_path.to_string(),
            abs_path: chosen_path.to_string_lossy().into_owned(),
            repo_rel: repo_rel_out,
            branch,
            change_status,
            language,
            size_bytes,
            is_binary,
            truncated,
            line_count,
            content,
            diff_hunks,
            added_lines,
            removed_lines,
        })
    }

    fn resolve_logical_code_path(
        &self,
        work: &Path,
        ws_id: &str,
        rel: &Path,
    ) -> Result<PathBuf, WorkspaceError> {
        let ws = self.get_workspace(ws_id)?;
        let origin_ref = if ws.origin_path.is_empty() {
            None
        } else {
            Some(Path::new(&ws.origin_path))
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let repos = if work.join(".git").exists() {
            Vec::new()
        } else {
            crate::git_util::discover_git_repos(work, origin_ref)
        };
        for r in &repos {
            let display_prefix = r.rel_path.strip_prefix("repos/").unwrap_or(&r.rel_path);
            if rel_str.starts_with(&format!("{display_prefix}/")) {
                let rest = &rel_str[display_prefix.len() + 1..];
                return Ok(work.join(&r.rel_path).join(rest));
            }
        }
        // Also try git repo prefix stripping without display strip.
        for r in &repos {
            if rel_str.starts_with(&format!("{}/", r.rel_path)) {
                return Ok(work.join(&rel_str));
            }
        }
        Ok(work.join(rel))
    }

    /// Materializes an external read-only APFS clone tree of the live code view at `<home>/views/<ws_id>-code/`.
    pub fn materialize_code_view_readonly(
        &self,
        ws_id: &str,
    ) -> Result<MaterializedCodeView, WorkspaceError> {
        let tree = self.code_view_tree(ws_id, false)?;
        let paths = self.workspace_paths(ws_id)?;
        let home = self.store.home();
        let final_dir = home.views_dir().join(format!("{}-code", ws_id));
        let stage = home
            .tmp_dir()
            .join(format!("code-view-stage-{}-{}", ws_id, random_hex(4)));
        fs::create_dir_all(&stage)?;

        let result = (|| -> Result<usize, WorkspaceError> {
            let mut file_count = 0usize;
            let mut dirs_to_chmod = vec![stage.clone()];

            for entry in &tree.entries {
                let rel_in_work = entry.repo_rel.as_deref().unwrap_or(&entry.path);
                let src = safe_join_rel(&paths.work, rel_in_work)?;
                if !src.is_file() {
                    continue;
                }
                let dst = safe_join_rel(&stage, &entry.path)?;
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                    dirs_to_chmod.push(parent.to_path_buf());
                }
                clone_path(&src, &dst)?;
                fs::set_permissions(&dst, fs::Permissions::from_mode(0o444))?;
                file_count += 1;
            }

            for d in &dirs_to_chmod {
                fs::set_permissions(d, fs::Permissions::from_mode(0o755))?;
            }

            let marker = format!(
                "AetherFS read-only code view\nws_id: {ws_id}\nfile_count: {file_count}\ncreated_at: {}\n",
                now_rfc3339()
            );
            atomic_write_file(&stage.join(".READONLY_CODE_VIEW"), marker.as_bytes())?;
            fs::set_permissions(
                stage.join(".READONLY_CODE_VIEW"),
                fs::Permissions::from_mode(0o444),
            )?;
            fs::set_permissions(&stage, fs::Permissions::from_mode(0o755))?;
            Ok(file_count)
        })();

        let file_count = match result {
            Ok(n) => n,
            Err(e) => {
                let _ = remove_tree_force(&stage);
                return Err(e);
            }
        };

        // Swap staged directory into place (old view moved to quarantine then removed).
        if final_dir.exists() || fs::symlink_metadata(&final_dir).is_ok() {
            let q_path = home.quarantine_dir().join(format!(
                "code-view-old-{}-{}",
                ws_id,
                random_hex(4)
            ));
            fs::create_dir_all(home.quarantine_dir())?;
            fs::rename(&final_dir, &q_path)?;
            remove_tree_force(&q_path)?;
        }
        fs::rename(&stage, &final_dir)?;
        fsync_dir(&home.views_dir())?;

        Ok(MaterializedCodeView {
            ws_id: ws_id.to_string(),
            path: final_dir,
            file_count,
        })
    }
}

fn scan_plain_tree(base_dir: &Path, skip_work_extra: bool) -> Vec<String> {
    let mut out = Vec::new();
    let walker = WalkDir::new(base_dir).follow_links(false).into_iter();
    let filtered = walker.filter_entry(|e| {
        if e.depth() == 0 {
            return true;
        }
        let rel = match e.path().strip_prefix(base_dir) {
            Ok(r) => r,
            Err(_) => return false,
        };
        if is_ignored_component(rel, skip_work_extra) {
            return false;
        }
        // Never descend into nested git metadata or sub-repo directories handled separately.
        if e.file_type().is_dir() && e.path().join(".git").exists() {
            return false;
        }
        true
    });

    for item in filtered.flatten() {
        if item.depth() == 0 || !item.file_type().is_file() {
            continue;
        }
        if let Ok(rel) = item.path().strip_prefix(base_dir) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    out.sort();
    out
}

fn has_any_plain_file(dir: &Path) -> bool {
    !scan_plain_tree(dir, false).is_empty()
}

pub(crate) struct CodeRepoMapping {
    pub work_rel: String,
    pub view_prefix: String,
    pub base_commit: Option<String>,
    pub branch: Option<String>,
}

pub(crate) fn code_repo_mappings(
    work: &Path,
    ws: &aetherfs_cas::WorkspaceRecord,
    bound: &[aetherfs_cas::WorkspaceRepoRecord],
    origin_hint: Option<&Path>,
) -> Vec<CodeRepoMapping> {
    if work.join(".git").exists() {
        let base = bound
            .iter()
            .find(|r| r.rel_path == ".")
            .map(|r| r.base_commit.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| ws.base_commit.clone());
        let branch = run_git(work, &["rev-parse", "--abbrev-ref", "HEAD"]).ok();
        return vec![CodeRepoMapping {
            work_rel: ".".to_string(),
            view_prefix: ".".to_string(),
            base_commit: base,
            branch,
        }];
    }
    let mut out = Vec::new();
    for r in crate::git_util::discover_git_repos(work, origin_hint) {
        let base = bound
            .iter()
            .find(|b| b.rel_path == r.rel_path)
            .map(|b| b.base_commit.clone())
            .filter(|s| !s.is_empty());
        let view_prefix = r
            .rel_path
            .strip_prefix("repos/")
            .unwrap_or(&r.rel_path)
            .to_string();
        out.push(CodeRepoMapping {
            work_rel: r.rel_path,
            view_prefix,
            base_commit: base,
            branch: r.branch,
        });
    }
    out
}
