//! Read delivery trees from checkpoint Git objects plus the exact candidate bundle.
//! The original repository, its filters and the live working directory are not consulted.
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use crate::git_util::{git_command, git_success, run_git, safe_join_rel};
use crate::{DeliveryDetail, WorkspaceError, WorkspaceManager};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Blob {
    pub(crate) oid: String,
    pub(crate) mode: String,
    pub size: u64,
}

pub(crate) struct GitFile {
    pub before: Option<Blob>,
    pub after: Option<Blob>,
    pub repo: usize,
}

impl GitFile {
    pub fn status(&self) -> Option<String> {
        match (&self.before, &self.after) {
            (None, Some(_)) => Some("A".into()),
            (Some(_), None) => Some("D".into()),
            (Some(old), Some(new)) if old != new => Some("M".into()),
            _ => None,
        }
    }
}

fn invalid(reason: &str) -> WorkspaceError {
    WorkspaceError::GitFailed(format!("Cannot read frozen Git tree: {reason}"))
}

pub(crate) fn git_tree(
    repo: &Path,
    commit: &str,
) -> Result<BTreeMap<String, Blob>, WorkspaceError> {
    let mut files = BTreeMap::new();
    if commit.is_empty() {
        return Ok(files);
    }
    let output = git_command(repo)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(["ls-tree", "-rlz", "--full-tree", commit])
        .output()?;
    if !output.status.success() {
        return Err(invalid(&String::from_utf8_lossy(&output.stderr)));
    }
    for raw in output.stdout.split(|b| *b == 0).filter(|v| !v.is_empty()) {
        let record = std::str::from_utf8(raw).map_err(|_| invalid("non UTF-8 path"))?;
        let (metadata, path) = record
            .split_once('\t')
            .ok_or_else(|| invalid("invalid ls-tree record"))?;
        let mut fields = metadata.split_ascii_whitespace();
        let mode = fields.next().ok_or_else(|| invalid("missing mode"))?;
        if fields.next() != Some("blob") {
            return Err(invalid("unsupported nested Git link"));
        }
        let oid = fields.next().ok_or_else(|| invalid("missing oid"))?;
        let size = fields
            .next()
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| invalid("missing size"))?;
        files.insert(
            path.into(),
            Blob {
                oid: oid.into(),
                mode: mode.into(),
                size,
            },
        );
    }
    Ok(files)
}

pub(crate) struct FrozenGit {
    pub files: BTreeMap<String, GitFile>,
    roots: Vec<PathBuf>,
    _stage: tempfile::TempDir,
}

impl FrozenGit {
    pub fn open(mgr: &WorkspaceManager, detail: &DeliveryDetail) -> Result<Self, WorkspaceError> {
        let stage = tempfile::Builder::new()
            .prefix("review-")
            .tempdir_in(mgr.home().tmp_dir())?;
        let mut roots = Vec::new();
        let mut files = BTreeMap::new();
        let git = mgr.git_entries(&detail.delivery.snapshot_id)?;
        for (i, r) in detail.repos.iter().enumerate() {
            let dir = stage.path().join(i.to_string());
            fs::create_dir(&dir)?;
            let format = if r.candidate_commit.len() == 64 {
                "sha256"
            } else {
                "sha1"
            };
            run_git(
                &dir,
                &["init", "-q", "--bare", &format!("--object-format={format}")],
            )?;
            let prefix = if r.rel_path == "." {
                String::new()
            } else {
                format!("{}/", r.rel_path)
            };
            let object_dir = format!("{prefix}.git/objects/");
            for entry in &git {
                let Some(rel) = entry.rel_path.strip_prefix(&object_dir) else {
                    continue;
                };
                if entry.kind != "file" || rel.starts_with("info/") {
                    continue;
                }
                let dst = safe_join_rel(&dir.join("objects"), rel)?;
                let hash = entry
                    .blob_hash
                    .as_deref()
                    .ok_or_else(|| invalid("missing object hash"))?;
                mgr.store().materialize_blob(hash, &dst, 0o444)?;
            }
            if !r.base_commit.is_empty() {
                run_git(&dir, &["update-ref", "refs/heads/base", &r.base_commit])?;
            }
            if !git_success(
                &dir,
                &[
                    "cat-file",
                    "-e",
                    &format!("{}^{{commit}}", r.candidate_commit),
                ],
            ) {
                if r.candidate_bundle_path.is_empty() {
                    return Err(invalid("missing candidate"));
                }
                run_git(&dir, &["bundle", "unbundle", &r.candidate_bundle_path])?;
            }
            let mut before = git_tree(&dir, &r.base_commit)?;
            for (path, blob) in git_tree(&dir, &r.candidate_commit)? {
                let file = GitFile {
                    before: before.remove(&path),
                    after: Some(blob),
                    repo: i,
                };
                files.insert(format!("{prefix}{path}"), file);
            }
            for (path, blob) in before {
                files.insert(
                    format!("{prefix}{path}"),
                    GitFile {
                        before: Some(blob),
                        after: None,
                        repo: i,
                    },
                );
            }
            roots.push(dir);
        }
        Ok(Self {
            files,
            roots,
            _stage: stage,
        })
    }

    pub fn reader(&self, repo: usize) -> Result<Reader, WorkspaceError> {
        Reader::new(&self.roots[repo])
    }

    pub fn bytes(&self, file: &GitFile, before: bool) -> Result<Option<Vec<u8>>, WorkspaceError> {
        let blob = if before { &file.before } else { &file.after };
        let Some(blob) = blob else {
            return Ok(None);
        };
        let mut buf = Vec::new();
        self.reader(file.repo)?.copy(blob, &mut buf)?;
        Ok(Some(buf))
    }
}

/// Keep one cat-file process per repository during full projection. Symlinks
/// are shown as their stored target text, never followed outside the view.
pub(crate) struct Reader {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Reader {
    pub(crate) fn new(dir: &Path) -> Result<Self, WorkspaceError> {
        let mut child = git_command(dir)
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Ok(Self {
            child,
            input,
            output,
        })
    }

    pub fn copy(&mut self, blob: &Blob, dest: &mut dyn Write) -> Result<(), WorkspaceError> {
        writeln!(self.input, "{}", blob.oid)?;
        self.input.flush()?;
        let mut header = String::new();
        self.output.read_line(&mut header)?;
        if header != format!("{} blob {}\n", blob.oid, blob.size) {
            return Err(invalid("object header mismatch"));
        }
        let mut data = self.output.by_ref().take(blob.size);
        if io::copy(&mut data, dest)? != blob.size {
            return Err(invalid("short blob"));
        }
        let mut newline = [0u8; 1];
        self.output.read_exact(&mut newline)?;
        if newline != [b'\n'] {
            return Err(invalid("bad object terminator"));
        }
        Ok(())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
