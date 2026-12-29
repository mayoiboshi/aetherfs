# JSON errors, maintenance and schema upgrades

## Machine Contract (`--json`, `--json-errors`, and Exit Codes)

Global flags (`--home <PATH>`, `--json`, `--json-errors`) can be placed before or after subcommands.
- **`--json`**: emits the command's JSON receipt (pretty JSON object/array) to `stdout` on success.
- **`--json-errors`**: emits structured JSON errors to `stdout` (compact single-line JSON object, flushed cleanly for `jq` / stdout parsers with no mixed plain text), even when `--json` is not passed. When `--json-errors` is **not** passed, errors are printed as human-readable text to `stderr` (with `stdout` left empty on failure).
- Usage errors from flag parsing (including Clap parser errors) always exit with code `2`; passing `--json-errors` makes those parser errors emit the JSON error receipt too. `afs --help`, subcommand `--help`, and `afs --version` exit with code `0` on `stdout`.

### Workspace identity

Use `afs whereami --json --json-errors` from the actual folder. If an independent task ID is known, pass `--expect "$WS"`. This is an assertion, never a request to switch folders. `inside: false` is a normal result outside an active work tree when no task is asserted. `WORKSPACE_MISMATCH` exits 3. Check the physical work directory, the expected ID and any inherited session. Never change the expectation merely to make the check pass. A previously selected conversation may belong to another workspace.

### Exit codes

| Exit code | Meaning | `error.category` | Action |
|---:|---|---|---|
| `0` | Success | - | Parse JSON (if `--json`) and continue. |
| `1` | Operational error (`NOT_FOUND`, `GIT_FAILED`, `IO_ERROR`, `CAS_ERROR`, etc.) | `operational` | Inspect message; fix inputs, paths, or environment before retrying. |
| `2` | Usage error (`USAGE_ERROR`, invalid flags/profile/kind) | `usage` | Fix invalid flags, unknown profile/kind, or malformed arguments. |
| `3` | Policy refusal (safety boundary hit) | `policy` | Do not force or bypass blindly; read `error.code`, `error.recovery`, and `error.next_command`. |

### Error receipt schema (`--json-errors`)

All JSON error receipts share one envelope on `stdout`:

```json
{
  "ok": false,
  "exit_code": 3,
  "error": {
    "code": "WORKSPACE_DEHYDRATED",
    "category": "policy",
    "message": "cannot checkpoint workspace in `dehydrated` state",
    "recovery": "Run `afs rehydrate --ws <ws_id>` to make the workspace active again",
    "next_command": "afs rehydrate --ws <ws_id>"
  }
}
```

(`error.next_command` is `null` when there is no specific follow-up command.)

Common `code` values:

- `WORKSPACE_DEHYDRATED`: workspace is archived; run `next_command` (`afs rehydrate --ws <ws_id>`) before `run`, `apply`, `checkpoint`, etc.
- `WORKTREE_DIRTY`: `work/` has uncommitted changes during legacy `apply --ws --dry-run` without `commit_message`; pass `--commit-message <msg>` or commit manually.
- `DELIVERY_CONFIRM_REQUIRED`: direct mutable workspace `apply --ws` without `--dry-run`/`--patch` is disabled; follow `next_command` to run `afs delivery create` then `apply --delivery --dry-run` then `--confirm <plan_id>`.
- `TARGET_STATE_CHANGED`: target branch or files appeared/changed after dry-run; plan is marked `failed` with zero mutations — run a fresh `--dry-run` preview.
- `PLAN_NOT_EXECUTABLE`: plan is not in `planned` state (already `compensated`/`failed`, or `applying` after a crash); run `afs repair` if `applying`, then preview a new plan.
- `BRANCH_EXISTS`: target branch already exists in origin; pick a fresh `--branch <name>` and preview again.
- `PATH_ESCAPE`: `publish` path escapes `work/artifacts/` and `outputs/` (absolute path, `..`, or symlink out); move the file physically under `work/artifacts/` and pass a clean relative path.
- `NO_OUTPUTS` means no files have been published. Publish each intended artifact before directory delivery.
- `GIT_NOT_SELF_CONTAINED` requires an independent clone. Never rewrite a linked checkout to work around this.
- `WORKSPACE_BUSY` means a managed command or lifecycle operation still holds a lease. Wait for completion before rollback or dehydration.
- `LEGACY_FILE_SNAPSHOT` allows read-only file retrieval. Do not attempt to reconstruct the Git state from a live origin.
- `APPLY_CONFLICT`: target directory has conflicting changes; choose a new destination and preview again. Never overwrite an existing file.
- `CROSS_VOLUME`: source and `$AETHERFS_HOME` are on different filesystems/volumes; place `$AETHERFS_HOME` on the same APFS volume.
- `FORBIDDEN_OPERATION`: operation is not allowed inside a managed `afs run` sandbox (e.g. `apply`, `gc`, `repair`, `rollback`, `dehydrate`, `rehydrate`, `spawn`, `project`, `exec`). Do NOT try to bypass via raw socket calls or environment tweaks; exit the sandbox and ask the human/host to run it.
- `UNAUTHORIZED` / `CROSS_WORKSPACE_FORBIDDEN`: host session token mismatch/expired or attempt to target another workspace. Never forge `AETHERFS_HOST_TOKEN` or pass a sibling `ws_id`.
- `ALLOW_WRITE_DENIED` / `SANDBOX_POLICY_VIOLATION`: `run --allow-write` path overlaps protected `deny_write` boundaries; choose a directory under `work/`, `outputs/`, or `tmp/`.

### 9. Inspection, storage lifecycle, and maintenance

```bash
afs status [--quick | --ws <id>] --json
afs ui [--port 4739] [--token <tok>] [--open]
afs view code --ws <id> [--open] [--json]
afs view code --delivery <delivery_id> [--open] [--json]
afs dehydrate --ws <id> --json
afs rehydrate --ws <id> --json
afs gc [--apply] [--include-env] --json
afs repair --json
afs repair --migrate-legacy --json
```

- `afs status --json`: overview JSON `{ "home", "storage", "space_accounting", "workspace_count", "workspaces", "env_bases" }` (`space_accounting` is also returned by `GET /api/status` and rendered in human `afs status`). `afs status --ws <id> --json` returns `WorkspaceDetail` for one workspace (record, paths, live `TreeUsageSummary`, snapshots, `snapshot_meta`, `health`, `space_accounting`, artifacts, apply_events, env_base, and `git_repos`). `git_repos` lists every Git repo discovered in `work/` (`rel_path` (`.` for root repo, relative path for nested repos), `branch`, `head_short`, `dirty`, `has_origin_counterpart`) and is also shown in human-readable `afs status --ws <id>` output.
- **Honest space accounting**: `space_accounting` separates private unshared bytes from COW-shared bytes. Only `sum_workspace_private_bytes` is additive across workspaces; `cow_shared_bytes` and `allocated_bytes` are shared with env/git bases or CAS and are never summed into physical footprint. `estimated_physical_footprint_bytes = cas_allocated_bytes + env_bases_allocated_bytes + git_bases_allocated_bytes + deliveries_allocated_bytes + sum_workspace_private_bytes`. `0 B` private bytes means zero private delta, NOT zero total disk usage. Automatic background GC is NOT run in v2; reclamation requires explicit `afs gc --apply`.
- `afs ui --port 4739 [--token <tok>] [--open]`: binds and immediately prints `http://127.0.0.1:<port>/?token=<tok>` (first line of stdout, flushed immediately before serving). With `--json`, emits a single JSON startup line `{ "url": ..., "addr": ..., "token": ... }` on stdout and flushes before serving. `--token` sets a fixed auth token (default: random 32-hex token); `--open` opens the URL in the default browser. Serves until Ctrl-C. Includes the 「代码视图」 tab backed by the same code view logic as `afs view code`.
- **Persistent local account/password auth & cross-restart cookies (`afs ui`)**:
  - Credentials live in `<home>/ui_auth.json` (Unix mode `0600`, atomic temp-write + `fsync` + rename + `0600` chmod): `username`, 16-byte random `salt_hex`, `password_hash_hex` (100,000 rounds of BLAKE3 keyed hash), and `sessions` (BLAKE3 hashes of session tokens only; max 20 live sessions, expired pruned). Validation: username 1–64 non-empty chars, password >= 4 bytes. Failed password checks sleep 250ms and use constant-time comparison.
  - On setup/login/password change, server sets cookie `aetherfs_session=<64hex>; HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000` (30 days). Because session hashes are persisted in `ui_auth.json` (not memory), **cookies stay valid across `afs ui` restarts even when the per-boot startup token changes**. Changing password (`set-password` / `/api/auth/password`) or `afs auth reset` invalidates ALL sessions.
  - API auth (`/api/*`): accepts EITHER startup token (`Authorization: Bearer <token>` or `?token=`) OR a valid `aetherfs_session` cookie (`401` otherwise). All requests must have `Host: 127.0.0.1...` or `localhost...` (`403 forbidden_host` otherwise). Public auth endpoints (no auth required): `GET /api/auth/status` (`{ configured, authenticated, auth_method: "cookie"|"token"|null, username }`), `POST /api/auth/setup` (`{username, password}` — first-time only, `409 AUTH_ALREADY_CONFIGURED` if already set, `400 INVALID_CREDENTIALS` if invalid), `POST /api/auth/login` (`{username, password}` — `200` + cookie, `401 INVALID_CREDENTIALS` wrong password, `400 AUTH_NOT_CONFIGURED` if unset), `POST /api/auth/logout` (revokes current cookie session and clears cookie).
  - `POST /api/auth/password` (requires cookie or startup token auth): body `{ new_password, current_password?, new_username? }`. When authenticated via cookie, `current_password` is required and verified (`401` otherwise); when authenticated via startup Bearer token, `current_password` is optional (local recovery). On success all old sessions are invalidated and a fresh cookie is set.
  - **CLI `afs auth`** (honors global `--home` / `AETHERFS_HOME`, supports `--json`):
    - `afs auth status [--json]`: returns `{ configured, username, auth_file }`.
    - `afs auth set-password [--username <NAME>] [--password <PW>] [--json]`: sets/replaces credentials (`--username` defaults to existing username or `admin`; `--password` omitted prompts on stdin with echo disabled via `stty -echo`). Rotates all sessions (logs out existing browsers). Never log or persist plaintext passwords.
    - `afs auth reset [--json]`: deletes `<home>/ui_auth.json` and returns `{ ok, removed, configured: false }`. Note: a running `afs ui` reads `ui_auth.json` per request for cookie/summary checks, so after `reset` the login page shows setup mode (or restart `afs ui` to be clean). **Never call `setup`, `login`, `set-password`, or `reset` against the user's real `~/.aetherfs` during automated smoke checks unless explicitly requested** — let the user choose their own password.
- `afs dehydrate --ws <id>`: takes a final snapshot and removes live `work/`/`outputs/` files to reclaim disk space while preserving CAS blobs and artifacts. Run `afs rehydrate --ws <id>` to restore `work/` from the head snapshot before running or applying again.
  - `rehydrate` is protected by a `JournalOp::Rehydrate` journal (`Started` → `Prepared` → `Committed` → `Completed`) with staging + atomic root swap; `afs repair` recovers interrupted rehydrates without leaving half-restored trees.
  - If external entries exist in `work/` or `outputs/` while dehydrated (ignoring `.DS_Store` and `.metadata_never_index`), `rehydrate` refuses with `EXTERNAL_FILES_DETECTED` (exit 3): `Inspect or move external files in work/ or outputs/ before rehydrating.`
- **Workspace health and graceful degradation**: `WorkspaceDetail.health` (`healthy` | `warning` | `degraded`) exposes `degraded`, `external_writes_detected` (unmanaged live edits outside `afs run`), `external_files_while_dehydrated`, `dir_missing`, `corrupt_metadata`, `legacy_snapshot_count`, and `warnings`. If `work/` or the workspace root is deleted externally, or `labels_json`/`inherited_changes_json` is corrupt, `workspace_detail()` and `afs status --ws` degrade gracefully (zeroed `TreeUsageSummary`, empty labels/changes defaults, clear warnings) instead of failing.
- Legacy file-only snapshots are always read-only. `afs repair --migrate-legacy` creates a new verified checkpoint from the live workspace only when the current head is legacy. It cannot recover missing history. `afs repair` also reconciles pending operations and may clean up uncommitted changes, so retain a backup before recovery.
- `afs gc` without `--apply`: dry-run garbage collection plan; with `--apply`: actually deletes unreferenced CAS blobs (not referenced by snapshot entries, `artifacts`, `artifact_versions` historical versions, or `delivery_artifacts`), unreferenced `git_bases`, stale `views/` entries (not matching active workspaces), and orphaned `quarantine/` entries via a journaled quarantine-then-delete cycle. `--include-env` also reclaims unreferenced `env_bases`. Unmodified mounted `env_base` files stored as `env:<env_id>:<subpath>` snapshot references protect their `env_base` from GC even if the live workspace unbinds `env_id`; locally modified, added, or chmodded dependency files are always stored losslessly in CAS as normal BLAKE3 blobs.

### 10. Workbench and schema migration

`afs ui` serves one self-contained page with Overview, Code, Docs, Inputs, Deliveries, History and Settings. Activity polling uses `GET /api/activity`. Full global measurements are on demand. Refresh before final review when other tools have edited nested files. Overlap hints match repository origins and baselines, without predicting merge conflicts.

- `CURRENT_SCHEMA_VERSION = 7`. Older nonempty databases receive a metadata backup. Retain a verified offline copy and previous executable. Review exclusions using [storage guidance](storage.md). Restore the paired data and executable at the original location only after stopping writers.
- For `ASSET_DEVICE_CHANGED` or `SCRATCH_DEVICE_CHANGED`, use the host after the schema upgrade. Preview `afs repair --identities --ws "$WS" --dry-run --json`. Inspect the mounts, verification size and scratch disposition. Only for an authorized scope, repeat with `--confirm "$CONFIRMATION"` in place of `--dry-run`. All candidate assets are fully verified before the transaction. `--project "$PROJECT"` instead of `--ws` scopes the action to the library and never migrates scratch. A replaced folder, changed volume UUID, writable asset or digest mismatch needs separate review. Never infer disposable scratch from the directory name.
- Older dependency trees need a matching trusted source and explicit `env build` before they can be verified. An older import without a baseline blocks unforced removal. Inspect the work and export first.
- `latest_checkpoint` is the active HEAD, including after rollback. `operation_origins` identifies the host or managed session that initiated an operation. Do not infer authorship from that field.
- `APPLY_BUSY` means a plan or destination is busy. Wait for the other operation to complete, then retry only the already reviewed plan. Changing a target requires a new preview.
- For trials always pass an isolated `AETHERFS_HOME` and non-default `--port` (e.g. `4742` instead of `4739`). Never overwrite `~/.local/bin/afs` or touch `~/.aetherfs` unless the human explicitly asks for formal migration.

### Reviewed removal

- Use `afs version --json` to check the build, channel and database compatibility without upgrading. A metadata backup alone cannot restore an entire home.
- Inspect `afs remove --ws <id> --dry-run --json` or `afs project delete <id> --delete-workspaces --dry-run --json`. Check the full membership and all risks, especially ignored files, other branches, stashes and local-only history. Verify independent copies. Retain the returned confirmation and pass `--confirm <confirmation>` only for authorized work. Recheck stale previews. Never infer permission to use `--force` from an earlier request to save a checkpoint.
- After interruption inspect `afs project deletions --pending --json`. A committed batch can still require cleanup. Preserve both paths on an identity conflict, stop writers and review the recorded state before repair.

When repair exits 3, review every item in `errors`. With `--json-errors`, `REPAIR_INCOMPLETE` includes the detailed report. Do not retry a committed operation. Before cleanup, verify the retained paths, especially any `.uncommitted` conflict. An external application with an open file handle can continue writing after the final check.
