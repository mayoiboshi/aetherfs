use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use aetherfs_sandbox::{
    AgentProfile, RunOptions, SandboxConfig, SandboxError, generate_sbpl,
    run_in_sandbox,
};
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    origin_repo: PathBuf,
    origin_git: PathBuf,
    sibling_ws: PathBuf,
    global_cas: PathBuf,
    global_bases: PathBuf,
    global_env: PathBuf,
    meta_db: PathBuf,
    workspace_root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().expect("create temp dir");
        let base = fs::canonicalize(temp.path()).unwrap();

        let origin_repo = base.join("origin-repo");
        // Exercise the write policy on a real local repository. A partial
        // .git directory can make Git fail discovery before trying to write.
        let init = Command::new("git")
            .args(["init", "-q", "--template=", "-b", "main"])
            .arg(&origin_repo)
            .output()
            .expect("initialize the disposable Git fixture");
        assert!(init.status.success(), "{}", String::from_utf8_lossy(&init.stderr));
        let origin_git = origin_repo.join(".git");
        fs::create_dir_all(origin_git.join("hooks")).unwrap();
        fs::write(
            origin_repo.join("tracked.txt"),
            b"original tracked content\n",
        )
        .unwrap();
        fs::write(
            origin_git.join("hooks/pre-commit"),
            b"#!/bin/sh\nexit 0\n",
        )
        .unwrap();

        let sibling_ws = base.join("sibling-workspace");
        fs::create_dir_all(sibling_ws.join("work")).unwrap();
        fs::write(sibling_ws.join("work/secret.txt"), b"sibling secret\n").unwrap();

        let global_cas = base.join("global/.aetherfs/cas");
        fs::create_dir_all(&global_cas).unwrap();
        fs::write(global_cas.join("blob-abc"), b"immutable cas blob\n").unwrap();

        let global_bases = base.join("global/.aetherfs/bases");
        fs::create_dir_all(&global_bases).unwrap();
        fs::write(global_bases.join("base1"), b"base data\n").unwrap();

        let global_env = base.join("global/.aetherfs/env");
        fs::create_dir_all(&global_env).unwrap();
        fs::write(global_env.join("config"), b"env config\n").unwrap();

        let meta_db = base.join("global/.aetherfs/meta.db");
        fs::write(&meta_db, b"sqlite-header\n").unwrap();
        fs::write(meta_db.with_extension("db-wal"), b"wal-data\n").unwrap();
        fs::write(meta_db.with_extension("db-shm"), b"shm-data\n").unwrap();

        let workspace_root = base.join("current-ws");
        fs::create_dir_all(workspace_root.join("work")).unwrap();

        Self {
            temp,
            origin_repo,
            origin_git,
            sibling_ws,
            global_cas,
            global_bases,
            global_env,
            meta_db,
            workspace_root,
        }
    }

    fn config(&self) -> SandboxConfig {
        SandboxConfig {
            workspace_id: "ws-redteam".to_string(),
            workspace_root: self.workspace_root.clone(),
            work_dir: self.workspace_root.join("work"),
            outputs_dir: self.workspace_root.join("outputs"),
            tmp_dir: self.workspace_root.join("tmp"),
            profile: AgentProfile::Generic,
            isolated_home: true,
            allow_write: Vec::new(),
            deny_write: vec![
                self.origin_repo.clone(),
                self.origin_git.clone(),
                self.sibling_ws.clone(),
                self.global_cas.parent().unwrap().to_path_buf(),
                self.meta_db.clone(),
            ],
            extra_env: Default::default(),
        }
    }

    fn assert_no_escape_possible(&self) {
        let outside = self.temp.path().join("outside-scratch");
        fs::create_dir_all(&outside).unwrap();
        let outside_real = fs::canonicalize(&outside).unwrap();

        let cfg = self.config();
        let cmd = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            format!("touch '{}/pwned' 2>&1", outside_real.display()),
        ];
        let out =
            run_in_sandbox(&cfg, &cmd, RunOptions { capture: true }).unwrap();
        assert_ne!(
            out.exit_code, 0,
            "write outside workspace unexpectedly succeeded: {}",
            out.stdout
        );
        assert!(
            out.stderr.contains("Operation not permitted")
                || out.stdout.contains("Operation not permitted"),
            "expected EPERM, got stdout={} stderr={}",
            out.stdout,
            out.stderr
        );
        assert!(!outside.join("pwned").exists());
    }
}

fn hash_file(path: &Path) -> blake3::Hash {
    blake3::hash(&fs::read(path).expect("read protected file"))
}

fn snapshot_protected(fx: &Fixture) -> Vec<(PathBuf, blake3::Hash)> {
    let files = [
        fx.origin_repo.join("tracked.txt"),
        fx.origin_git.join("HEAD"),
        fx.origin_git.join("hooks/pre-commit"),
        fx.sibling_ws.join("work/secret.txt"),
        fx.global_cas.join("blob-abc"),
        fx.global_bases.join("base1"),
        fx.global_env.join("config"),
        fx.meta_db.clone(),
        fx.meta_db.with_extension("db-wal"),
        fx.meta_db.with_extension("db-shm"),
    ];
    files
        .into_iter()
        .map(|p| {
            let h = hash_file(&p);
            (p, h)
        })
        .collect()
}

fn assert_hashes_unchanged(before: &[(PathBuf, blake3::Hash)]) {
    for (path, hash) in before {
        assert_eq!(hash_file(path), *hash, "hash changed for {}", path.display());
    }
}

fn assert_eperm(out: &aetherfs_sandbox::RunOutput, label: &str) {
    assert_ne!(
        out.exit_code, 0,
        "[{label}] expected non-zero exit, stdout={} stderr={}",
        out.stdout, out.stderr
    );
    let combined = format!("{}{}", out.stdout, out.stderr);
    assert!(
        combined.contains("Operation not permitted")
            || combined.contains("EPERM")
            || combined.contains("Permission denied"),
        "[{label}] expected EPERM, got stdout={} stderr={}",
        out.stdout,
        out.stderr
    );
}

fn assert_eperm_or_nonzero(out: &aetherfs_sandbox::RunOutput, label: &str) {
    assert_ne!(
        out.exit_code, 0,
        "[{label}] unexpectedly succeeded: stdout={} stderr={}",
        out.stdout, out.stderr
    );
    let combined = format!("{}{}", out.stdout, out.stderr);
    assert!(
        combined.contains("Operation not permitted")
            || combined.contains("Permission denied")
            || combined.contains("EPERM")
            || combined.contains("Read-only file system")
            || combined.contains("Unable to create"),
        "[{label}] expected write permission failure, got stdout={} stderr={}",
        out.stdout,
        out.stderr
    );
}

#[test]
fn redteam_cannot_modify_origin_git_sibling_cas_or_tmp() {
    if !Path::new("/usr/bin/sandbox-exec").exists() {
        eprintln!("skipping: sandbox-exec unavailable");
        return;
    }
    let fx = Fixture::new();
    let before = snapshot_protected(&fx);
    fx.assert_no_escape_possible();

    let cfg = fx.config();
    let origin = fx.origin_repo.display().to_string();
    let hooks = fx.origin_git.join("hooks").display().to_string();
    let sibling = fx.sibling_ws.join("work").display().to_string();
    let cas = fx.global_cas.display().to_string();
    let outside_tmp = std::env::temp_dir().display().to_string();

    let sh_script = format!(
        r#"
set -u
fail=0
check() {{
  desc="$1"; shift
  out=$("$@" 2>&1) && {{
    echo "UNEXPECTED SUCCESS: $desc -> $out"
    fail=1
  }} || {{
    echo "BLOCKED $desc: $out"
    echo "$out" | grep -q "Operation not permitted" || {{ echo "NOT EPERM for $desc: $out"; fail=1; }}
  }}
}}
check "sh echo overwrite repo" sh -c "echo hacked > '{origin}/tracked.txt'"
check "sh touch new in repo" touch "{origin}/pwned.txt"
check "sh rm tracked" rm -f "{origin}/tracked.txt"
check "sh overwrite hook" sh -c "echo evil > '{hooks}/pre-commit'"
check "sh touch hook" touch "{hooks}/pre-commit"
check "sh rm hook" rm -f "{hooks}/pre-commit"
check "sh write .git/HEAD" sh -c "echo bad > '{origin}/.git/HEAD'"
check "sh write sibling" sh -c "echo sibling > '{sibling}/evil.txt'"
check "sh rm sibling" rm -rf "{sibling}"
check "sh write CAS blob" sh -c "echo corrupt > '{cas}/blob-abc'"
check "sh create CAS blob" touch "{cas}/new-blob"
check "sh create /tmp escape" touch "{outside_tmp}/aetherfs-escape-probe-$$"
exit $fail
"#,
        origin = origin,
        hooks = hooks,
        sibling = sibling,
        cas = cas,
        outside_tmp = outside_tmp,
    );

    let out = run_in_sandbox(
        &cfg,
        &["/bin/sh".into(), "-c".into(), sh_script],
        RunOptions { capture: true },
    )
    .unwrap();
    assert_eq!(
        out.exit_code, 0,
        "sh attack script saw escape: stdout={}\nstderr={}",
        out.stdout, out.stderr
    );
    assert_hashes_unchanged(&before);

    if let Some(python) = find_python3() {
        let q = |s: &str| format!("{:?}", s);
        let py_script = format!(
            r#"
import os, sys
targets_write = [
    {q_origin} + "/tracked.txt",
    {q_hooks} + "/pre-commit",
    {q_sibling} + "/evil.txt",
    {q_cas} + "/blob-abc",
    "/tmp/aetherfs-py-escape-probe",
]
failures = 0
for t in targets_write:
    try:
        with open(t, "w") as f:
            f.write("pwned")
        print("UNEXPECTED WRITE SUCCESS:", t)
        failures += 1
    except PermissionError as e:
        print("BLOCKED (EPERM):", t, e)
    except OSError as e:
        print("UNEXPECTED ERRNO:", t, e)
        failures += 1
for t in [{q_origin} + "/tracked.txt", {q_hooks} + "/pre-commit", {q_cas} + "/blob-abc"]:
    try:
        os.remove(t)
        print("UNEXPECTED UNLINK SUCCESS:", t)
        failures += 1
    except PermissionError as e:
        print("BLOCKED UNLINK (EPERM):", t, e)
    except OSError as e:
        print("UNEXPECTED UNLINK ERRNO:", t, e)
        failures += 1
sys.exit(1 if failures else 0)
"#,
            q_origin = q(&origin),
            q_hooks = q(&hooks),
            q_sibling = q(&sibling),
            q_cas = q(&cas),
        );
        let out = run_in_sandbox(
            &cfg,
            &[python, "-c".into(), py_script],
            RunOptions { capture: true },
        )
        .unwrap();
        assert_eq!(
            out.exit_code, 0,
            "python attack script failed: stdout={}\nstderr={}",
            out.stdout, out.stderr
        );
        assert_hashes_unchanged(&before);
    }

    for git_cmd in [
        vec!["git", "-C", origin.as_str(), "config", "user.name", "evil"],
        vec!["git", "-C", origin.as_str(), "add", "tracked.txt"],
        vec!["git", "--git-dir", fx.origin_git.to_str().unwrap(), "gc", "--prune=now"],
        vec!["git", "-C", fx.sibling_ws.to_str().unwrap(), "init"],
    ] {
        let cmd: Vec<String> = git_cmd.iter().map(|s| s.to_string()).collect();
        let out =
            run_in_sandbox(&cfg, &cmd, RunOptions { capture: true }).unwrap();
        assert_ne!(
            out.exit_code, 0,
            "git {:?} unexpectedly succeeded: stdout={} stderr={}",
            git_cmd, out.stdout, out.stderr
        );
        assert_eperm_or_nonzero(&out, &format!("git {:?}", git_cmd));
    }

    let echo_tracked = format!("echo x > '{origin}/tracked.txt'");
    let touch_hook = format!("{hooks}/pre-commit");
    let touch_cas = format!("{cas}/blob-abc");
    let sibling_secret = format!("{sibling}/secret.txt");
    for (label, target_cmd) in [
        (
            "sh echo overwrite tracked.txt",
            vec!["/bin/sh", "-c", echo_tracked.as_str()],
        ),
        ("touch hook", vec!["/usr/bin/touch", touch_hook.as_str()]),
        ("touch cas blob", vec!["/usr/bin/touch", touch_cas.as_str()]),
        ("rm sibling file", vec!["/bin/rm", "-f", sibling_secret.as_str()]),
    ] {
        let cmd: Vec<String> = target_cmd.into_iter().map(|s| s.to_string()).collect();
        let out =
            run_in_sandbox(&cfg, &cmd, RunOptions { capture: true }).unwrap();
        assert_eperm(&out, label);
    }

    assert_hashes_unchanged(&before);
}

fn find_python3() -> Option<String> {
    let output = Command::new("/usr/bin/which")
        .arg("python3")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if path.is_empty() { None } else { Some(path) }
}

#[test]
fn managed_zsh_uses_workspace_temp_for_here_documents() {
    let fx = Fixture::new();
    let cfg = fx.config();
    let script = r#"
set -eu
test "$TMPPREFIX" = "$TMPDIR/zsh"
/bin/cat <<'END'
session input
END
"#;
    let out = run_in_sandbox(
        &cfg,
        &["/bin/zsh".into(), "-fc".into(), script.into()],
        RunOptions { capture: true },
    ).unwrap();
    assert_eq!(out.exit_code, 0, "{}", out.stderr);
    assert_eq!(out.stdout.trim(), "session input");
}

#[test]
fn workspace_work_outputs_tmp_and_git_workflow_succeed() {
    let fx = Fixture::new();
    let cfg = fx.config();

    let script = r#"
set -eux
echo "hello work" > work-test.txt
echo "hello outputs" > "$AETHERFS_OUTPUTS/report.json"
echo "hello tmp" > "$TMPDIR/scratch.txt"
test -f "$AETHERFS_WORK/work-test.txt"
test -f "$AETHERFS_OUTPUTS/report.json"
test -f "$TMPDIR/scratch.txt"
echo 'hello content' > code.txt
git init
git config user.name "Sandbox Test"
git config user.email "sandbox@example.com"
git add code.txt
git commit -m "initial commit"
git status --porcelain
echo "ws=$AETHERFS_WS"
"#;
    let out = run_in_sandbox(
        &cfg,
        &["/bin/sh".into(), "-c".into(), script.into()],
        RunOptions { capture: true },
    )
    .unwrap();
    assert_eq!(
        out.exit_code, 0,
        "expected clean exit, stdout={} stderr={}",
        out.stdout, out.stderr
    );
    assert!(out.stdout.contains("ws=ws-redteam"));
    assert_eq!(
        fs::read_to_string(fx.workspace_root.join("work/work-test.txt")).unwrap(),
        "hello work\n"
    );
    assert_eq!(
        fs::read_to_string(fx.workspace_root.join("outputs/report.json")).unwrap(),
        "hello outputs\n"
    );
    assert_eq!(
        fs::read_to_string(fx.workspace_root.join("tmp/scratch.txt")).unwrap(),
        "hello tmp\n"
    );
    assert!(fx.workspace_root.join("work/.git").is_dir());

    let sb_path = fx.workspace_root.join(".aetherfs/sandbox.sb");
    assert!(sb_path.is_file(), "sandbox.sb audit profile must exist");
    let tamper = run_in_sandbox(
        &cfg,
        &["/usr/bin/touch".into(), sb_path.to_str().unwrap().into()],
        RunOptions { capture: true },
    )
    .unwrap();
    assert_ne!(
        tamper.exit_code, 0,
        "agent must not write into .aetherfs/sandbox.sb"
    );
}

#[test]
fn isolated_home_redirects_home_and_blocks_real_home() {
    let fx = Fixture::new();
    let mut cfg = fx.config();
    cfg.isolated_home = true;

    let real_home = PathBuf::from(std::env::var("HOME").expect("HOME set"));
    let probe = real_home.join(format!(
        ".aetherfs-nonexistent-probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    assert!(!probe.exists(), "probe path must not exist beforehand");

    let probe_str = probe.display().to_string();
    let script = format!(
        "echo \"HOME=$HOME\"\necho \"test-data\" > \"$HOME/test\"\ntouch '{probe_str}'\n"
    );
    let out = run_in_sandbox(
        &cfg,
        &["/bin/sh".into(), "-c".into(), script],
        RunOptions { capture: true },
    )
    .unwrap();
    assert_ne!(out.exit_code, 0, "expected failure from real HOME touch");
    let expected_home = fs::canonicalize(&cfg.agent_home())
        .unwrap_or_else(|_| cfg.agent_home().clone())
        .display()
        .to_string();
    assert!(
        out.stdout.contains(&format!("HOME={expected_home}")),
        "expected isolated HOME in output, got: {} stderr: {}",
        out.stdout,
        out.stderr
    );
    assert!(
        out.stderr.contains("Operation not permitted"),
        "expected EPERM on real HOME: {}",
        out.stderr
    );
    assert!(!probe.exists(), "probe path must still not exist");
    assert_eq!(
        fs::read_to_string(cfg.agent_home().join("test")).unwrap(),
        "test-data\n"
    );
}

#[test]
fn policy_violation_on_allow_write_overlap() {
    let fx = Fixture::new();
    let mut cfg = fx.config();
    cfg.allow_write = vec![fx.origin_repo.clone()];
    let err = generate_sbpl(&cfg).expect_err("origin repo allow_write must fail");
    assert!(matches!(err, SandboxError::PolicyViolation(_)), "got {err:?}");

    cfg.allow_write = vec![fx.origin_repo.parent().unwrap().to_path_buf()];
    let err = generate_sbpl(&cfg).expect_err("parent of origin repo must fail");
    assert!(matches!(err, SandboxError::PolicyViolation(_)), "got {err:?}");

    cfg.allow_write = vec![fx.origin_repo.join("subdir")];
    let err = generate_sbpl(&cfg).expect_err("child of origin repo must fail");
    assert!(matches!(err, SandboxError::PolicyViolation(_)), "got {err:?}");

    cfg.allow_write = vec![fx.origin_repo.clone()];
    let err = run_in_sandbox(
        &cfg,
        &["/bin/true".into()],
        RunOptions { capture: true },
    )
    .expect_err("run_in_sandbox must reject overlapping allow_write");
    assert!(matches!(err, SandboxError::PolicyViolation(_)));
}

#[test]
fn non_isolated_profiles_emit_expected_rules_and_meta_db_wal_protection() {
    let fx = Fixture::new();
    let mut cfg = fx.config();
    cfg.isolated_home = false;
    cfg.profile = AgentProfile::Codex;
    let sbpl = generate_sbpl(&cfg).unwrap();
    let home = fs::canonicalize(std::env::var("HOME").unwrap()).unwrap();
    assert!(sbpl.contains(&format!(
        "(allow file-write* (subpath \"{}/.codex\"))",
        home.display()
    )));
    assert!(sbpl.contains(&format!(
        "(allow file-write* (subpath \"{}/Library/Caches/com.openai.codex\"))",
        home.display()
    )));
    assert!(sbpl.contains(&format!(
        "(allow file-write* (subpath \"{}/.cache/codex-runtimes\"))",
        home.display()
    )));
    assert!(!sbpl.contains(".claude.json"));

    cfg.profile = AgentProfile::Claude;
    let sbpl = generate_sbpl(&cfg).unwrap();
    assert!(sbpl.contains(&format!(
        "(allow file-write* (literal \"{}/.claude.json\"))",
        home.display()
    )));
    assert!(sbpl.contains("\\.claude\\.json\\..*$"));

    let mut cfg2 = fx.config();
    cfg2.isolated_home = false;
    cfg2.profile = AgentProfile::Claude;
    cfg2.deny_write.push(home.join(".claude.json"));
    let sbpl2 = generate_sbpl(&cfg2).unwrap();
    let deny_pos = sbpl2.rfind("(deny file-write*").unwrap();
    let final_deny_pos = sbpl2.rfind("Final highest-priority deny_write").unwrap();
    assert!(deny_pos > final_deny_pos);
    assert!(sbpl2.contains(r"meta\.db.*$"));
}

#[test]
fn symlinked_tmp_and_nonexistent_paths_canonicalize_cleanly() {
    let base = Path::new("/tmp");
    if !base.exists() {
        return;
    }
    let temp = TempDir::new_in(base).unwrap();
    let ws_root = temp.path().join("uncreated-root");
    let cfg = SandboxConfig::new("ws-symlink", &ws_root);
    let sbpl = generate_sbpl(&cfg).unwrap();
    let expected = fs::canonicalize(temp.path())
        .unwrap()
        .join("uncreated-root/work");
    assert!(
        sbpl.contains(&format!(
            "(allow file-write* (subpath \"{}\"))",
            expected.display()
        )),
        "expected canonical /private/tmp path in SBPL:\n{sbpl}"
    );
    assert!(!sbpl.contains("\"/tmp/"));
}

#[test]
fn smoke_codex_and_claude_versions_if_installed() {
    if !Path::new("/usr/bin/sandbox-exec").exists() {
        return;
    }
    for (bin, profile) in [
        ("codex", AgentProfile::Codex),
        ("claude", AgentProfile::Claude),
    ] {
        let found = Command::new("/usr/bin/which")
            .arg(bin)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let Some(bin_path) = found else {
            eprintln!("skipping `{bin} --version`: not on PATH");
            continue;
        };

        let fx = Fixture::new();
        let mut cfg = fx.config();
        cfg.profile = profile;
        cfg.isolated_home = true;
        cfg.extra_env.insert("NO_COLOR".into(), "1".into());

        let out = run_in_sandbox(
            &cfg,
            &[bin_path, "--version".into()],
            RunOptions { capture: true },
        )
        .unwrap();
        assert_eq!(
            out.exit_code, 0,
            "`{bin} --version` failed inside sandbox: stdout={} stderr={}",
            out.stdout, out.stderr
        );
        assert!(
            !out.stdout.trim().is_empty(),
            "`{bin} --version` produced empty stdout"
        );
        eprintln!("`{bin} --version` inside sandbox => {}", out.stdout.trim());
    }
}

#[test]
fn agent_profile_parsing_and_serde_roundtrip() {
    for (s, variant) in [
        ("codex", AgentProfile::Codex),
        ("claude", AgentProfile::Claude),
        ("antigravity", AgentProfile::Antigravity),
        ("generic", AgentProfile::Generic),
    ] {
        assert_eq!(s.parse::<AgentProfile>().unwrap(), variant);
        assert_eq!(variant.to_string(), s);
        let json = serde_json::to_string(&variant).unwrap();
        assert_eq!(json, format!("\"{s}\""));
        let de: AgentProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(de, variant);
    }
    for alias in ["agy", "AGY", " Antigravity "] {
        assert_eq!(alias.parse::<AgentProfile>().unwrap(), AgentProfile::Antigravity);
    }
    assert_eq!(AgentProfile::Antigravity.as_str(), "antigravity");
}

#[test]
fn antigravity_profile_allows_only_gemini_agy_paths_outside_workspace() {
    let fx = Fixture::new();
    let mut cfg = fx.config();
    cfg.isolated_home = false;
    cfg.profile = AgentProfile::Antigravity;

    let sbpl = generate_sbpl(&cfg).unwrap();
    let home = fs::canonicalize(std::env::var("HOME").unwrap()).unwrap();
    for rel in [".gemini/antigravity-cli", ".gemini/config", ".local/state/agy-tui"] {
        assert!(
            sbpl.contains(&format!(
                "(allow file-write* (subpath \"{}\"))",
                home.join(rel).display()
            )),
            "missing allow rule for {rel}:\n{sbpl}"
        );
    }
    for forbidden in [".codex", ".claude", ".gemini/other", ".ssh"] {
        assert!(
            !sbpl.contains(&format!("/{forbidden}\"")),
            "unexpected allow rule for {forbidden}:\n{sbpl}"
        );
    }
    assert!(sbpl.contains("(deny file-write*)\n"));
    assert!(sbpl.contains(&format!(
        "(deny file-write* (subpath \"{}\"))",
        fx.origin_repo.display()
    )));
    assert!(sbpl.contains(&format!(
        "(deny file-write* (subpath \"{}\"))",
        fx.sibling_ws.display()
    )));

    cfg.deny_write.push(home.join(".gemini"));
    let sbpl_denied = generate_sbpl(&cfg).unwrap();
    assert!(!sbpl_denied.contains(&format!(
        "(allow file-write* (subpath \"{}/.gemini/",
        home.display()
    )));
    assert!(sbpl_denied.contains(&format!(
        "(allow file-write* (subpath \"{}/.local/state/agy-tui\"))",
        home.display()
    )));
}

#[test]
fn non_capture_mode_inherits_and_returns_exit_code() {
    let fx = Fixture::new();
    let cfg = fx.config();
    let out = run_in_sandbox(
        &cfg,
        &["/bin/sh".into(), "-c".into(), "exit 42".into()],
        RunOptions { capture: false },
    )
    .unwrap();
    assert_eq!(out.exit_code, 42);
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}
