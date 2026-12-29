# Recoverable work and storage

## Decide what must survive

Use this test before handing off a milestone. Could another session rebuild and resume from a clean restore with empty temporary directories? If that has not been verified, say what remains uncertain.

| Content | Destination | What to verify |
|---|---|---|
| Source, build recipes, reusable tools and lockfiles | Existing source repository, often under `repos/` | Use relative paths or configuration. Preserve local edits and the index. |
| Immutable shared originals and reusable prepared inputs | Project asset mounted read-only under `inputs/` | Check `mounted_assets`, asset ID and digest. Reuse an existing asset. Obtain authority before importing or changing mounts. |
| Workspace-specific durable state, maps and irreplaceable intermediates | Project-designated durable location, or `state/` under `work/` in a scaffolded workspace | Ordinary checkpoint data. Keep private files outside public repositories. Verify restore or a separate approved copy. |
| Reproduction steps and handoff | `docs/` and `STATUS.md` | Record versions, inputs, rebuild command, output location and missing steps. |
| Human-facing results, reports and accepted builds | `artifacts/` or an approved export location | Verify the deliverable itself. Register only intended versions. An artifact draft and a published version have separate retention. |
| Replaceable builds, experiments, test work trees | Verified managed `scratch/`, `TMPDIR` or `AETHERFS_CACHE` when supplied | Rebuild with a fresh temporary destination. Keep unique results elsewhere before cleanup. |

A root Git checkout may have no scaffold. Follow its existing layout. A directory named `scratch` may be ordinary data. Never add a new directory inside a repository and assume it is excluded from AFS because Git ignores it. Do not use a symlink into temporary storage as the only durable copy. Avoid embedding user-specific paths in recipes.

## Before checkpoint, finalization, archive or cleanup

1. Check `afs storage --help` on the **actual client**. If it lists `review`, run `afs storage review --ws "$WS" --json --json-errors`. It is also available inside a matching managed session. Inspect flags and locations, including large files, cache directories, temporary references and the scratch policy. For older clients perform the same checks manually. Never switch a production home to a development binary just to access a new command.
2. Review build, startup and test paths. A static scan can miss dynamic paths. If an experiment became necessary, keep the reproducible recipe and its unique inputs in durable storage. Update references and verify a cold build or launch in isolation before declaring the old copy redundant. Do not clear real work, fork, import, publish, change registration or overwrite user data merely to run this check.
3. A managed scratch directory is excluded from checkpoints. `preserve_as_data` and `user_data` are ordinary data. `identity_review` requires the host identity preview described in [operations.md](operations.md). Do not silently adopt, rename or delete it. With storage-aware versions, `.afs-keep` inside an otherwise managed scratch tree blocks bulk scratch cleanup and keeps temporary content in the offline backup. It does **not** make a checkpoint include temporary files or protect against rollback or dehydration. Older clients may ignore this marker.
4. For an authorized cleanup, inventory active writers, irreplaceable files and exact paths first. Review the current preview, avoid active files, and keep questionable data. Do not expand cleanup to other workspaces, rollback copies or history when free space barely changes. Verify the retained launch/build path and compare free space on the same volume before and after.

## Host-only operations

Check command availability before use. Each preview is read-only. Use a fresh preview for each new selection. Separate permission is required for permanent deletion or an upgrade.

- `afs storage history --ws "$WS" --json` shows checkpoint and shared content references. Add `--keep-last 10 --keep-days 30` for an example preview. Recent count and age are both minimum guarantees. Optional `--max-bytes` stops expiry when the workspace's distinct CAS size fits. Repeat `--keep SNAP_ID` to spare specific checkpoints in this plan. No limits means inspection only. Apply only the reviewed policy with its `--confirm` value after authorization. A changed preview requires review again. `gc_pending` means history was already changed and collection is pending. Do not repeat the destructive step.
- Retained checkpoints, Git recovery data, published versions, other workspaces and APFS clones can share bytes. Report logical size, estimated private bytes and observed free space separately. AFS checkpoints, macOS snapshots and offline upgrade copies have distinct lifetimes. Never manually edit a registry, CAS, backup or verification manifest to release space.
- Before an authorized upgrade stop writers and use a compatible backup tool. `afs storage backup --destination "$NEW_DIR" --dry-run --json` proposes a same-volume offline copy. Review every excluded root for unique content. Use `--keep-temporary "$WS"` or `--full` and preview again if needed. For creation repeat the same options with `--confirm` in place of `--dry-run`. Retain the matching executable, service configuration and receipt separately. Check restore at the original path in an isolated rehearsal. A local clone cannot protect against loss of the disk.
- After restoring an approved backup, a replacement inode can leave a genuinely empty managed scratch directory unregistered. On a compatible client, preview `afs storage restore-scratch --ws "$WS" --dry-run --json` only if HEAD proves prior ownership. Verify provenance, obtain authorization and use the matching confirmation to re-register it. Do not empty files to satisfy the check or run a newer client against a rolled-back registry only for this operation.
