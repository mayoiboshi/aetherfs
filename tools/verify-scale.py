"""APFS acceptance benchmark. Python 3, one disposable home per scenario."""
import argparse
import json
import os
from pathlib import Path
import sqlite3
import statistics
import subprocess
import tempfile
import time


def measure(fn, *args, **kwargs):
    started = time.monotonic()
    value = fn(*args, **kwargs)
    return round((time.monotonic() - started) * 1000, 2), value


def distribution(samples):
    return dict(n=len(samples), median=statistics.median(samples),
                p95=sorted(samples)[(len(samples)*95-1)//100])


def files(root, count):
    for i in range(count):
        parent = root / f"dir{i//100:03}"
        if i % 100 == 0:
            parent.mkdir(parents=True)
        (parent / f"data{i:05}.txt").write_bytes(f"{i:08}".encode() * 128)


def exercise(binary, scenario, base, baseline):
    home = base / "home"
    env = {k: v for k, v in os.environ.items() if not k.startswith("AETHERFS_")}
    env.update(HOME=str(base), AETHERFS_HOME=str(home), GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1")

    def command(*args):
        return [binary, "--json", "--json-errors", *args]

    def run(*args):
        result = subprocess.run(command(*args), env=env, capture_output=True, cwd=base, timeout=360)
        if result.returncode:
            raise RuntimeError((args, result.stdout[:500], result.stderr[:500]))
        return json.loads(result.stdout)

    def checkpoint(ws):
        return run("checkpoint", "--ws", ws, "-m", "bench")

    def report(**data):
        print(json.dumps(dict(scenario=scenario, baseline=baseline, **data)), flush=True)

    if scenario == "repeat":
        source = base / "sample"
        files(source, 10000)
        snapshots, locks = [], []
        for n in range(1, 11):
            elapsed, result = measure(run, "spawn", "--from", source, "--no-scaffold")
            if n not in (1, 10):
                continue
            if n == 1:
                ws = result["workspace"]["ws_id"]
                sa = run("status", "--ws", ws)["space_accounting"]
                assert sa["private_bytes"] == 0, sa
                for i in range(1, 21):
                    duration, ck = measure(checkpoint, ws)
                    if i > 1:
                        snapshots.append(duration)
                        if not baseline:
                            assert ck["shared_manifest"]
                            locks.append(ck["write_lock_us"])
                    if i in (1, 20):
                        db = home / "meta.db"
                        with sqlite3.connect(db) as con:
                            con.execute("PRAGMA query_only=ON")
                            entries, blobs = con.execute("SELECT (SELECT COUNT(*) FROM snapshot_entries), (SELECT COUNT(*) FROM blobs)").fetchone()
                        con.close()
                        report(i=i, duration_ms=duration, entries=entries, blobs=blobs, db_bytes=db.stat().st_size)
                        assert blobs == 10000 and (baseline or entries == 10100)
                report(repeat_ms=distribution(snapshots), write_lock_us=distribution(locks) if locks else None)
            data = dict(workspaces=n, spawn_ms=elapsed,
                        status_ms=distribution([measure(run, "status")[0] for _ in range(5)]),
                        checkpoint_ms=distribution([measure(checkpoint, ws)[0] for _ in range(5)]))
            if not baseline:
                data["quick_ms"] = distribution([measure(run, "status", "--quick")[0] for _ in range(5)])
                assert run("status")["space_accounting"]["snapshot_logical_reused_bytes"] >= 19*10240000
            report(**data)
    elif scenario == "assets":
        source = base / "Sample"
        files(source, 10000)
        with (source / "large.dat").open("wb") as out:
            chunk = bytes(range(256)) * 4096
            for _ in range(256):
                out.write(chunk)
        project = run("project", "create", "Shared", "--no-default-ws")["project"]["project_id"]
        tasks = [run("spawn", "--project", project, "--name", f"Task {i}") for i in range(5)]
        ids = [t["workspace"]["ws_id"] for t in tasks]
        for ws in ids:
            checkpoint(ws)
        before = run("status")["storage"]["blob_count"]
        elapsed, record = measure(run, "asset", "import", "--project", project, source)
        aid = record["asset_id"]
        assert record["asset"]["file_count"] == 10001
        mounts = [measure(run, "asset", "mount", "--ws", ws, aid)[0] for ws in ids]
        links = [Path(t["paths"]["work"]) / record["mount_path"] for t in tasks]
        assert all(link.is_symlink() for link in links) and len({link.resolve() for link in links}) == 1
        # Seatbelt also prevents same-account chmod via the symlink target.
        run("run", "--ws", ids[0], "--", "/bin/sh", "-c",
            'test -r inputs/Sample/large.dat && ! chmod u+w inputs/Sample/large.dat 2>/dev/null')
        nested = links[0] / "dir000"
        nested.chmod(0)
        try:
            assert not os.access(nested, os.R_OK)
            timings = []
            for i in range(4):
                for ws in ids:
                    ms, snap = measure(checkpoint, ws)
                    assert snap["asset_ids"] == [aid] and snap["new_blobs"] == 0, snap
                    assert not i or snap["shared_manifest"]
                    timings.append(ms)
            stats = run("status")["storage"]
            assert stats["blob_count"] == before, stats
            assert (stats["asset_count"], stats["asset_mount_count"]) == (1, 5)
            assert stats["assets_logical_bytes"] == record["asset"]["logical_bytes"]
            assert run("asset", "list", "--project", project)["assets"][0]["snapshot_count"] == 20
            report(files=10001, bytes=stats["assets_logical_bytes"], import_ms=elapsed,
                   mount_ms=distribution(mounts), checkpoint_ms=distribution(timings),
                   workspaces=5, checkpoints=20, new_blobs=stats["blob_count"]-before)
        finally:
            nested.chmod(0o500)
        for ws in ids:
            run("remove", "--ws", ws, "--force")
        run("asset", "remove", "--project", project, aid, "--confirm")
        assert (source / "large.dat").stat().st_size == 256 * 1024 * 1024
    elif scenario == "parallel":
        big, small = [run("spawn", "--no-scaffold") for _ in range(2)]
        files(Path(big["paths"]["work"]), 25000)
        (Path(small["paths"]["work"]) / "small").write_text("small")
        started = time.monotonic()
        with subprocess.Popen(command("checkpoint", "--ws", big["workspace"]["ws_id"], "-m", "large"),
                              env=env, cwd=base, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            while not list((home / "tmp").glob("capture-*")):
                assert proc.poll() is None and time.monotonic()-started < 30
                time.sleep(.005)
            duration, result = measure(subprocess.run,
                command("checkpoint", "--ws", small["workspace"]["ws_id"], "-m", "small"),
                env=env, cwd=base, capture_output=True, timeout=60)
            overlap = proc.poll() is None
            out, err = proc.communicate(timeout=180)
            assert proc.returncode == 0, (out, err)
            report(small_ms=duration, small_exit=result.returncode, overlap=overlap,
                   large_ms=round((time.monotonic()-started)*1000, 2),
                   large_write_us=json.loads(out).get("write_lock_us"))
            assert baseline or (result.returncode == 0 and overlap)
    else:
        deps, project = base / "deps", base / "project"
        project.mkdir()
        (project/"package-lock.json").write_text("{}")
        files(deps, 100000)
        elapsed, rec = measure(run, "env", "build", "--dir", project, "--source", deps)
        spawn_ms, ws = measure(run, "spawn", "--from", project, "--env", "auto", "--no-scaffold")
        assert ws["workspace"]["env_id"] == rec["env_id"]
        duration, ck = measure(checkpoint, ws["workspace"]["ws_id"])
        assert ck["snapshot"]["file_count"] == 100001
        stats = run("status")
        assert stats["storage"]["blob_count"] == 1
        report(build_ms=elapsed, spawn_ms=spawn_ms, capture_ms=duration, write_us=ck.get("write_lock_us"),
               blobs=stats["storage"]["blob_count"], private=stats["space_accounting"]["sum_workspace_private_bytes"])
        assert not stats["space_accounting"].get("unknown_private_workspaces")


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("binary", type=Path)
    cli.add_argument("--baseline", action="store_true")
    cli.add_argument("--scenario", choices=["repeat", "parallel", "deps", "assets"])
    options = cli.parse_args()
    for case in ([options.scenario] if options.scenario else ["repeat", "parallel", "deps"]):
        with tempfile.TemporaryDirectory(prefix="afs-scale-") as tmp:
            exercise(options.binary.resolve(), case, Path(tmp).resolve(), options.baseline)
