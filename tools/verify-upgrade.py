"""Disposable original-path upgrade and rollback, using trusted v3, v5 and optional v6 executables."""
from pathlib import Path
from contextlib import closing
import hashlib
import json
import os
import sqlite3
import subprocess as sp
import sys
import tempfile


def query(home, sql):
    db = home / "meta.db"
    assert db.is_file()
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as con:
        return con.execute(sql).fetchall()


def inventory(root):
    records = {}
    for p in root.rglob("*"):
        k = p.relative_to(root).as_posix()
        if p.is_symlink():
            body = os.readlink(p)
        elif p.is_file():
            body = hashlib.sha256(p.read_bytes()).hexdigest()
        else:
            body = "directory"
        records[k] = p.lstat().st_mode, body
    return records


def exercise(root, current, old, schema):
    home, backup, newer = [root / x for x in ("home", "offline", "newer")]
    env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "AETHERFS_"))}
    env.update(HOME=str(root), AETHERFS_HOME=str(home), GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1",
               GIT_AUTHOR_NAME="Fixture", GIT_COMMITTER_NAME="Fixture", GIT_AUTHOR_EMAIL="test@example.invalid",
               GIT_COMMITTER_EMAIL="test@example.invalid", TMPDIR=str(root), GIT_OPTIONAL_LOCKS="0")

    def call(exe, *args):
        p = sp.run([exe, "--json", "--json-errors", *args], cwd=root, env=env, capture_output=True, timeout=60)
        assert p.returncode == 0, (args, p.stdout[:360], p.stderr[:360])
        return json.loads(p.stdout)

    def git(path, *args):
        return sp.check_output(["git", *args], cwd=path, env=env).decode().strip()

    def version():
        return query(home, "PRAGMA user_version")[0][0]

    source = root / "origin"
    source.mkdir()
    git(source, "init", "-qb", "main")
    (source / "file").write_text("import")
    git(source, "add", "file")
    git(source, "commit", "-qm", "base")
    pid = call(old, "project", "create", "Fixture", "--no-default-ws")["project"]["project_id"]
    task = call(old, "spawn", "--git", source, "--project", pid)
    ws = task["workspace"]["ws_id"]
    work = Path(task["paths"]["work"])
    assert work.is_relative_to(home)
    (work / "file").write_text("work")
    git(work, "commit", "-qam", "saved")
    head = git(work, "rev-parse", "HEAD")
    (Path(task["paths"]["outputs"]) / "note").write_text("published")
    call(old, "publish", "--ws", ws, "note", "--title", "Note")
    asset = None
    if schema >= 5:
        game = root / "FixtureGame"
        game.mkdir()
        (game / "media").write_bytes(b"frozen")
        asset = call(old, "asset", "import", "--project", pid, game)["asset"]
        call(old, "asset", "set-display-name", "--project", pid, asset["asset_id"], "--display-name", "Demo")
        call(old, "asset", "mount", "--ws", ws, asset["asset_id"])
    snap = call(old, "checkpoint", "--ws", ws, "-m", "original")["snapshot"]["snap_id"]
    release = call(old, "delivery", "create", "--ws", ws, "--title", "Old")["delivery"]["delivery_id"]
    dest = root / "export"
    plan = call(old, "apply", "--delivery", release, "--target", dest, "--dry-run")["plan_id"]
    call(old, "apply", "--delivery", release, "--confirm", plan)
    assert (dest / "note").read_text() == "published"
    if schema == 4:
        # No historical v4 binary is assumed. Remove only the v5 structures
        # from this new, empty-library v5 fixture before exercising the upgrade.
        assert version() == 5
        with closing(sqlite3.connect(home / "meta.db")) as con:
            con.executescript("""
            DROP TABLE IF EXISTS asset_display_names;
            DROP TABLE snapshot_assets;
            DROP TABLE workspace_assets;
            DROP TABLE project_assets;
            DELETE FROM schema_migrations WHERE version=5;
            PRAGMA user_version=4;
            """)
    assert version() == schema
    sp.run(["/bin/cp", "-Rp", home, backup], cwd=root, env=env, check=True)
    saved = inventory(backup)
    assert inventory(home) == saved
    before = list((home / "backups").glob("meta-*.db"))
    info = call(current, "version")
    assert info["database_schema"] == schema and info["database_state"] == "upgrade_required"
    assert version() == schema and before == list((home / "backups").glob("meta-*.db"))
    call(current, "status", "--quick")
    assert version() == info["schema_max"] == 7
    backups = list((home / "backups").glob(f"meta-v{schema}-*.db"))
    assert len(backups) == 1
    with closing(sqlite3.connect(backups[0].as_uri() + "?mode=ro", uri=True)) as con:
        assert con.execute("PRAGMA user_version").fetchone()[0] == schema
    rejected = sp.run([old, "status", "--json", "--json-errors"], env=env, cwd=root, capture_output=True, timeout=20)
    assert rejected.returncode and b"unsupported metadata schema" in rejected.stdout + rejected.stderr
    assert version() == 7
    if asset:
        cmd = ["repair", "--identities", "--project", pid]
        preview = call(current, *cmd)
        assert [i["asset_id"] for i in preview["assets"]] == [asset["asset_id"]]
        assert preview["scratch"] == "not_in_scope" and not preview["applied"]
        assert call(current, *cmd, "--confirm", preview["confirmation"])["applied"]
        assert call(current, *cmd)["confirmation"] is None

    def verify(exe, rebound=False):
        assert query(home, "PRAGMA integrity_check") == [("ok",)]
        assert query(home, "PRAGMA foreign_key_check") == []
        assert git(work, "rev-parse", "HEAD") == head
        git(work, "fsck", "--connectivity-only", "--no-dangling")
        assert (work / "file").read_text() == "work"
        if asset:
            args = ["asset", "verify", "--project", pid, asset["asset_id"]]
            if rebound:
                call(exe, *args, "--rebind")
            checked = call(exe, *args)["asset"]
            assert checked["digest"] == asset["digest"] and checked["display_name"] == "Demo"
            assert (work / "inputs/FixtureGame/media").read_bytes() == b"frozen"
        detail = call(exe, "delivery", "show", release)
        assert any(p["plan_id"] == plan and p["status"] in ("applied", "completed") for p in detail["plans"])
        child = call(exe, "fork", "--from", snap)
        copy = Path(child["paths"]["work"])
        assert git(copy, "rev-parse", "HEAD") == head and (copy / "file").read_text() == "work"
        assert (Path(child["paths"]["outputs"]) / "note").read_text() == "published"
        if asset:
            assert (copy / "inputs/FixtureGame/media").read_bytes() == b"frozen"

    verify(current)
    (work / "post-upgrade.txt").write_text("new work")
    new_head = call(current, "checkpoint", "--ws", ws, "-m", "new")["snapshot"]["snap_id"]
    assert inventory(backup) == saved
    home.rename(newer)
    backup.rename(home)
    assert version() == schema
    assert not (work / "post-upgrade.txt").exists()
    verify(old, True)
    # v4 uses the v5 reader and explicitly records that it then upgrades to v5.
    assert version() == (5 if schema == 4 else schema)
    home.rename(root / "recovered")
    newer.rename(home)
    assert version() == 7
    assert (work / "post-upgrade.txt").read_text() == "new work"
    assert call(current, "status", "--ws", ws)["workspace"]["head_snapshot_id"] == new_head
    print(json.dumps(dict(prior=schema, synthetic=schema == 4, schema=version(), channel=info["channel"],
                          older_refused=True, metadata_backup=True, full_restore=True, upgraded_work_preserved=True,
                          git=True, fork=True, delivery=True, assets=bool(asset))), flush=True)


if __name__ == "__main__":
    candidate, v3, v5, *v6 = [Path(p).resolve(strict=True) for p in sys.argv[1:]]
    for schema, predecessor in [(3, v3), (4, v5), (5, v5), *((6, path) for path in v6)]:
        with tempfile.TemporaryDirectory(prefix="afs-upgrade-") as root:
            exercise(Path(root).resolve(), candidate, predecessor, schema)
