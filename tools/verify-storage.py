"""Isolated APFS storage and recovery exercise. Never open a caller's real home."""
from pathlib import Path
import hashlib
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
from contextlib import closing


def digest(file):
    return hashlib.sha256(file.read_bytes()).hexdigest()


def exercise(base, current, prior):
    home = base / "home"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("AETHERFS_", "GIT_"))}
    env.update(HOME=str(base), TMPDIR=str(base), AETHERFS_HOME=str(home),
               GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1",
               GIT_AUTHOR_NAME="Demo", GIT_COMMITTER_NAME="Demo",
               GIT_AUTHOR_EMAIL="demo@example.invalid", GIT_COMMITTER_EMAIL="demo@example.invalid")

    def call(binary, *args, code=0):
        r = subprocess.run([binary, "--home", home, "--json", "--json-errors", *args], cwd=base,
                           env=env, capture_output=True, timeout=90)
        assert r.returncode == code, (args, r.returncode, r.stdout[:360], r.stderr[:360])
        return json.loads(r.stdout)

    start = call(prior, "spawn", "--name", "Cold build")
    work = Path(start["paths"]["work"])
    assert work.is_relative_to(home)
    ws = start["workspace"]["ws_id"]
    state = work / "state"
    state.mkdir(exist_ok=True)
    (state / "recipe.txt").write_text("durable input")
    (work / "rebuild.py").write_text(
        "from pathlib import Path\nimport sys\n"
        "Path(sys.argv[1]).write_text(Path('state/recipe.txt').read_text().upper())\n")
    (work / "scratch/transient").write_bytes(os.urandom(65536))
    cache = work.parent / "tmp/build-cache"
    cache.mkdir(exist_ok=True)
    (cache / "transient").write_bytes(os.urandom(65536))
    snap = call(prior, "checkpoint", "--ws", ws, "-m", "clean baseline")["snapshot"]["snap_id"]
    reg = home / "meta.db"
    with closing(sqlite3.connect(reg.as_uri()+"?immutable=1&mode=ro",uri=True)) as db:
        old_schema = db.execute("pragma user_version").fetchone()[0]
    old_hash = digest(reg)
    backup = base / "offline copy"
    args = ["storage", "backup", "--destination", backup]
    preview = call(current, *args, "--dry-run")
    assert not backup.exists() and preview["schema"] == old_schema and digest(reg) == old_hash
    assert preview["excluded_bytes"] == 131072, preview["workspaces"]
    (cache / "transient").write_bytes(os.urandom(65536))
    refused = call(current, *args, "--confirm", preview["confirmation"], code=3)
    assert refused["error"]["code"] == "BACKUP_PREVIEW_CHANGED"
    assert not backup.exists()
    kept = call(current, *args, "--keep-temporary", ws)
    assert kept["excluded_bytes"] == 0
    preview = call(current, *args)
    saved = call(current, *args, "--confirm", preview["confirmation"])
    assert saved["applied"] and saved["confirmation"] is None and digest(reg) == old_hash
    assert digest(backup / "home/meta.db") == old_hash
    assert (work / "scratch/transient").exists() and (cache / "transient").exists()
    copy = backup / "home" / work.relative_to(home)
    assert not any((copy / "scratch").iterdir()) and not any((copy.parent / "tmp/build-cache").iterdir())
    assert (copy / "state/recipe.txt").read_text() == "durable input"
    call(current, "status", "--quick")
    info = call(current, "storage", "review", "--ws", ws)
    assert info["temporary_references"] == 0
    (work / "rebuild.py").write_text("PRODUCT = SCRATCH / 'local-only'\n")
    review = call(current, "storage", "review", "--ws", ws)
    assert review["temporary_references"] == 1 and review["findings"][0]["path"] == "rebuild.py"

    def managed(*option, expected=0):
        cmd = [current, "--home", home, "run", "--ws", ws, "--", current,
               "storage", *option, "--json", "--json-errors"]
        proc = subprocess.run(cmd, cwd=base, env=env, capture_output=True, timeout=60)
        assert proc.returncode == expected, (option, proc.stderr[:280], proc.stdout[:280])
        return proc.stdout + proc.stderr

    assert b"rebuild.py" in managed("review", "--ws", ws)
    assert b"CROSS_WORKSPACE_FORBIDDEN" in managed("review", "--ws", "ws-deadbeef", expected=3)
    for args in [("history", "--ws", ws), ("backup", "--destination", base / "blocked"),
                 ("restore-scratch", "--ws", ws)]:
        assert b"FORBIDDEN_OPERATION" in managed(*args, expected=3)
    assert not (base / "blocked").exists()
    assert call(current, "storage", "backup", "--destination", base/"protected")["excluded_bytes"] == 0
    if current == prior:
        # A clone of historical CAS content pins the disk blocks even after
        # the live registry forgets it. Do not confuse the two measurements.
        payload = work / "prior.bin"
        payload.write_bytes(os.urandom(4 * 1024 * 1024))
        before = call(current, "checkpoint", "--ws", ws, "-m", "unique")["snapshot"]["snap_id"]
        payload.unlink()
        call(current, "checkpoint", "--ws", ws, "-m", "later")
        backup_args = ["storage", "backup", "--destination", base / "held", "--full"]
        copied = call(current, *backup_args)
        call(current, *backup_args, "--confirm", copied["confirmation"])
        retain_args = ["storage", "history", "--ws", ws, "--keep-last", "1", "--keep", snap]
        retention = call(current, *retain_args)
        assert retention["selected"] == 1 and retention["orphan_bytes"] >= 4 * 1024 * 1024
        assert retention["private_bytes"] == 0, retention["private_bytes"]
        collected = call(current, *retain_args, "--confirm", retention["confirmation"])
        assert collected["collected_blobs"] == collected["orphan_blobs"] > 0
        assert before not in [r["snapshot"]["snap_id"] for r in
                              call(current, "storage", "history", "--ws", ws)["snapshots"]]
        print(json.dumps(dict(clone_pinned=True, orphan_bytes=retention["orphan_bytes"],
                              estimated_release=retention["private_bytes"])))
    # Preserve the upgraded copy and restore to the *same* absolute path.
    home.rename(base / "post-upgrade")
    (backup / "home").rename(home)
    assert call(prior, "status", "--ws", ws)["workspace"]["head_snapshot_id"] == snap
    with closing(sqlite3.connect(reg.as_uri()+"?immutable=1&mode=ro",uri=True)) as db:
        assert db.execute("pragma integrity_check").fetchone()==("ok",)
        assert not db.execute("pragma foreign_key_check").fetchall()
    fork = call(prior, "fork", "--from", snap, "--name", "Empty caches")
    # Verify the old reader first. Registration of the new, empty inode is a
    # separate host operation, tested here after opening the upgraded reader.
    repair = ["storage", "restore-scratch", "--ws", ws]
    reviewed = call(current, *repair, "--dry-run")
    assert call(current, *repair, "--confirm", reviewed["confirmation"])["applied"]
    assert call(current, "storage", "review", "--ws", ws)["scratch"] == "managed"
    for location in [work, Path(fork["paths"]["work"])]:
        assert location.is_relative_to(home) and not any((location / "scratch").iterdir())
        result = location / "scratch/rebuilt"
        subprocess.run([sys.executable, "-B", "rebuild.py", result], check=True, cwd=location, env=env)
        assert result.read_text() == "DURABLE INPUT"
    print(json.dumps(dict(prior_schema=old_schema, old_program=prior.name, candidate=current.name,
                          stale_refused=True, source_unchanged_by_backup=True, dependencies_preserved=True,
                          original_path_restored=True, restored_cold_build=True, fork_cold_build=True, empty_registered=True,
                          managed_scope=True)))


if __name__ == "__main__":
    exe, *predecessors = [Path(name).resolve(strict=True) for name in sys.argv[1:]]
    for previous in predecessors + [exe]:
        with tempfile.TemporaryDirectory(prefix="afs-storage-") as temp:
            exercise(Path(temp).resolve(), exe, previous)
