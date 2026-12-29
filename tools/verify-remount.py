"""Exercise real APFS remounts using only two disposable sparse images.

Run on macOS with the new executable followed by one or more older (schema
5 or 6) executables. No edits to SQLite or simulated identities are used.
"""
from contextlib import contextmanager
from pathlib import Path
import json
import os
import plistlib
import shutil
import subprocess as sp
import sys
import tempfile


@contextmanager
def mounted(image, point):
    point.mkdir(exist_ok=True)
    assert not point.is_mount() and not any(point.iterdir())
    try:
        raw = sp.check_output(["hdiutil", "attach", "-nobrowse", "-noautoopen", "-owners", "on",
                               "-mountpoint", point, "-plist", image])
        assert point.is_mount()
        assert any(d.get("mount-point") == str(point) for d in plistlib.loads(raw)["system-entities"])
        yield point.stat().st_dev
    finally:
        if point.is_mount():
            sp.run(["hdiutil", "detach", point], check=True, stdout=sp.DEVNULL)


def exercise(root, current, predecessors):
    data, spacer = root / "data", root / "spacer"
    images = [root / (d.name + ".sparseimage") for d in (data, spacer)]
    for disk in images:
        sp.run(["hdiutil", "create", "-quiet", "-type", "SPARSE", "-size", "512m",
                "-fs", "APFS", "-volname", "AFS-" + root.name + disk.stem, disk], check=True)

    def run(binary, home, *args, fail=False):
        assert data.is_mount() and home.parent == data and home.resolve() == home
        env = {k: v for k, v in os.environ.items() if not k.startswith(("AETHERFS_", "GIT_"))}
        env.update(HOME=str(root), TMPDIR=str(root), AETHERFS_HOME=str(home),
                   GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1")
        res = sp.run([binary, "--home", home, "--json", "--json-errors", *args],
                     env=env, cwd=root, capture_output=True, timeout=90)
        assert bool(res.returncode) == fail, (res.returncode, res.stdout[:400], res.stderr[:200])
        return json.loads(res.stdout)

    targets = []
    with mounted(images[0], data) as first:
        src = data / "TestGame"
        src.mkdir()
        for i in range(27):
            (src / str(i)).write_bytes(bytes([i]) * 4096)
        for i, binary in enumerate([current, *predecessors]):
            home = data / f"fixture-{i}"
            p = run(binary, home, "project", "create", f"Demo {i}")["project"]
            pid, ws = p["project_id"], p["default_ws_id"]
            asset = run(binary, home, "asset", "import", "--project", pid, src)["asset"]
            run(binary, home, "asset", "mount", "--ws", ws, asset["asset_id"])
            work = home / "workspaces" / ws / "work"
            (work / "scratch" / "cache").write_bytes(b"disposable")
            snap = run(binary, home, "checkpoint", "--ws", ws, "-m", "before")["snapshot"]["snap_id"]
            targets.append((binary, home, pid, ws, asset, snap, work))

    # Reuse the first available device slot, then put the data volume back
    # at its original absolute path. Both the UUID and files must survive.
    with mounted(images[1], spacer), mounted(images[0], data) as second:
        assert first != second, "The OS reused the same device number. Remount test inconclusive."
        for binary, home, pid, ws, asset, snap, work in targets:
            cmd = ("repair", "--identities", "--ws", ws)
            if binary != current:
                error = run(binary, home, "asset", "verify", "--project", pid,
                            asset["asset_id"], fail=True)["error"]
                assert error["code"] == "ASSET_UNAVAILABLE"
                assert run(current, home, "version")["database_state"] == "upgrade_required"
                preview = run(current, home, *cmd)
                assert preview["scratch"] == "device_changed" and preview["assets"][0]["device_changed"]
                assert run(current, home, *cmd, "--confirm", preview["confirmation"])["applied"]
            assert run(current, home, *cmd)["confirmation"] is None
            assert run(current, home, "diff", "--ws", ws, "--from", snap, "--to", "live")["files"] == []
            assert run(current, home, "checkpoint", "--ws", ws, "-m", "after")["asset_ids"] == [asset["asset_id"]]

    with mounted(images[0], data) as third:
        assert second != third, "Second device renumbering not observed"
        for _, home, pid, ws, asset, snap, work in targets:
            checked = run(current, home, "asset", "verify", "--project", pid, asset["asset_id"])["asset"]
            assert checked["digest"] == asset["digest"] and checked["file_count"] == 27
            assert not run(current, home, "status", "--ws", ws)["health"]["degraded"]
            assert run(current, home, "diff", "--ws", ws, "--from", snap, "--to", "live")["files"] == []
            assert (work / "scratch" / "cache").read_bytes() == b"disposable"
            assert (work / "inputs" / "TestGame" / "0").read_bytes() == bytes(4096)
            assert run(current, home, "checkpoint", "--ws", ws, "-m", "again")["asset_ids"] == [asset["asset_id"]]
            copy = Path(run(current, home, "fork", "--from", snap)["paths"]["work"])
            assert not (copy / "scratch" / "cache").exists()
            assert (copy / "inputs/TestGame/0").read_bytes() == bytes(4096)
    print(json.dumps(dict(homes=len(targets), devices=[first, second, third], legacy=len(predecessors),
                          checkpoints=True, references=True, scratch=True, fork=True)))


if __name__ == "__main__":
    new, *old = [Path(v).resolve(strict=True) for v in sys.argv[1:]]
    root = Path(tempfile.mkdtemp(prefix="afs-remount-")).resolve()
    try:
        exercise(root, new, old)
    finally:
        if not any(p.is_mount() for p in (root / "data", root / "spacer")):
            shutil.rmtree(root)
