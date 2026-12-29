---
name: aetherfs
description: Use for AFS (AetherFS) tasks and work inside an AFS workspace, including resumed chats, shared inputs, checkpoints, and delivery. Check the actual working directory before editing.
---

# AetherFS

An AFS project is a long-lived baseline. A workspace is one task's isolated view. Use a separate workspace for each concurrent writer. Apply these instructions only to AFS work.

## Check the task before writing

Run the probe in the directory where commands will run. Recheck on resume, after switching folders, or when changing tasks. If the user or prior handoff specifies a workspace, use its **full ID** as the expected value. A project name, a chat title, or the current directory alone cannot establish which task the user meant.

```sh
afs whereami --json --json-errors
```

- If an expected ID is available, set `WS` to that independent value and run `afs whereami --expect "$WS" --json --json-errors`. Do not derive the expected ID from the answer you are checking.
- For `inside: true`, compare `ws_id`, `project_name`, `work_dir` and `head_snapshot_id` with the task. If no independent ID was provided, use the verified `ws_id` as `WS` once the project and task match. Run `afs context --ws "$WS" --json --json-errors`. Read local instructions and `STATUS.md` when present. Check repositories, mounted inputs and existing changes before editing.
- A failed probe, `WORKSPACE_MISMATCH` or an unexpected project means no writes there. On the host, resolve an unambiguous authorized target using `afs status --quick --json`, open its work directory and recheck. Ask only when the target remains ambiguous. A managed session stays pinned to its own workspace.
- For `inside: false`, ordinary non-AFS work needs no AFS action. For an AFS task, locate the intended workspace first. When given a custom home, consistently pass `--home` or set `AETHERFS_HOME`. If the GUI shell lacks `afs` on PATH, try `"$HOME/.local/bin/afs"`.
- `managed` identifies this caller. If `managed_writer_active` is true while `managed` is false, avoid concurrent edits. The desktop launcher does not guarantee the current folder, active conversation or writer isolation. Check symlink destinations and every tool's edit root.

## Protect the next session

Keep `scratch/`, `TMPDIR` and `AETHERFS_CACHE` disposable. Do not rely on them for the only copy of an input, tool, runtime or progress file. Before a checkpoint, final delivery, archive or cleanup, read [storage guidance](references/storage.md). Check that a cold restore can rebuild without the previous temporary tree. Use `afs storage review --ws "$WS" --json` when supported. Otherwise inspect the dependencies manually. Never test recoverability by clearing live data.

## Work and hand off

1. Edit only the authorized task's working tree. Respect its repository layout, existing user changes and ignore rules. Use `inputs/` read-only. Prefer an existing project asset over another import. Checkpoints record mounted references. Keep temporary builds in managed `scratch/` or the session temp directory when available.
2. Test the changes, update the task's `STATUS.md` at meaningful milestones, and keep human-facing results in `artifacts/`. Leave ordinary repositories' layout intact. Review `afs diff --ws "$WS" --json` against the correct baseline.
3. Recheck the ID, then save a requested or appropriate milestone with `afs checkpoint --ws "$WS" -m "Verified milestone" --json --json-errors`. Report the returned snapshot ID, tests and remaining gaps. Read-only questions need no checkpoint.
4. Keep publication, delivery creation and applying a delivery distinct. Obtain user authorization for the specific destination before confirming an apply, external publication or destructive action. A preview alone grants no permission. Never modify AFS metadata, CAS, shared assets or another task to get around a refusal.

## Reference by task

- [Storage, directory placement, temporary dependencies, retention and upgrade backups](references/storage.md)
- [Projects, spawn, asset and dependency setup](references/workspaces.md)
- [Desktop and terminal launch, managed commands, UI](references/sessions.md)
- [Checkpoints, forks, diffs, publication and reviewed delivery](references/delivery.md)
- [JSON errors, recovery, storage and schema upgrades](references/operations.md)

For exact flags, use the installed `afs <command> --help`. Check exit status before parsing a success receipt.
