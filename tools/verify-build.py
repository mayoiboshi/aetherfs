"""Exercise the actual build script in a disposable, minimal Git worktree."""
from pathlib import Path
import os
import shutil
import subprocess as sp
import tempfile

source = Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory(prefix="afs-identity-") as temp:
    root = Path(temp).resolve()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "AETHERFS_"))}
    env.update(GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1",
               GIT_AUTHOR_NAME="Build", GIT_AUTHOR_EMAIL="fixture@example.invalid",
               GIT_COMMITTER_NAME="Build", GIT_COMMITTER_EMAIL="fixture@example.invalid",
               CARGO_TARGET_DIR=str(root / "target"), CARGO_BUILD_BUILD_DIR=str(root / "intermediate"))

    def run(*cmd):
        return sp.check_output(cmd, cwd=root, env=env, text=True).strip()

    def build():
        run("cargo", "build", "--offline", "--locked", "--quiet")
        commit, digest = run(root / "target/debug/probe").split()
        assert commit == run("git", "rev-parse", "HEAD"), commit
        return commit, digest

    crate = root / "crates/probe"
    (crate / "src").mkdir(parents=True)
    (root / "Cargo.toml").write_text('[workspace]\nmembers=["crates/probe"]\nresolver="2"\n')
    (crate / "Cargo.toml").write_text('[package]\nname="probe"\nversion="0.1.0"\nedition="2024"\n[build-dependencies]\nblake3="1"\n')
    main = crate / "src/main.rs"
    main.write_text('fn main(){println!("{} {}",env!("AFS_SOURCE_COMMIT"),env!("AFS_SOURCE_ID"));}\n')
    shutil.copyfile(source / "crates/aetherfs-cas/build.rs", crate / "build.rs")
    run("cargo", "generate-lockfile", "--offline")
    run("git", "init", "-qb", "release/candidate")
    run("git", "add", "crates", "Cargo.lock", "Cargo.toml")
    run("git", "commit", "-qm", "initial")
    run("git", "pack-refs", "--all", "--prune")
    assert not (root / ".git/refs/heads/release/candidate").exists()
    initial, original = build()
    (root / "README.md").write_text("docs only\n")
    run("git", "add", "README.md")
    run("git", "commit", "-qm", "docs")
    revision, unchanged = build()
    assert revision != initial and unchanged == original
    main.write_text(main.read_text() + "// new source\n")
    current, dirty = build()
    assert current == revision and dirty != unchanged
    print("PASS  packed-to-loose, docs-only commit, source edits")
