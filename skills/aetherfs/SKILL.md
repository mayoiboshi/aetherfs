---
name: aetherfs
description: Use AetherFS (`afs`) to spawn unified APFS copy-on-write agent workspaces on macOS (single Git repos, multi-repo parent directories, plain folders, snapshots, or empty workspaces), run commands or agents inside macOS Seatbelt sandboxes, checkpoint/rollback/fork, publish versioned deliverables, and safely deliver changes by freezing an immutable delivery (`afs delivery create`), previewing a plan (`afs apply --delivery <id> --dry-run`), and confirming it (`afs apply --delivery <id> --confirm <plan_id>`) to new local review branches per sub-repo or new files in a target directory.
---

# AetherFS Agent Skill

AetherFS (`afs`) is one unified Agent workspace engine for macOS: the same workspace model handles a single Git repository, a multi-repo parent directory (e.g. `adc-cross-domain` containing several nested Git repos), a plain non-Git folder, an existing snapshot, or an empty workspace. Under the hood it combines APFS copy-on-write (`clonefile`), content-addressed storage (CAS) with `UF_COMPRESSED` read-only blobs, lockfile-keyed dependency bases, macOS Seatbelt (`sandbox-exec`) write-isolation, human-visible deliverables (`INDEX.md` and `afs ui`), and non-destructive `git fetch`-based apply.

Use this skill when operating `afs` from `codex`, `claude`, or any shell-capable agent on macOS with APFS.

## Prerequisites

- macOS on an APFS volume (the workspace source and `$AETHERFS_HOME` must share an APFS volume).
- `afs` binary on `PATH` (or run via `cargo run -p aetherfs-cli -- ...` from the AetherFS repo).
- State home: `$AETHERFS_HOME` if set, otherwise `$HOME/.aetherfs`. Workspaces live under `<home>/workspaces/<ws_id>/`.

## Human Quick Start: Shortcut Links, Multi-Agent Launcher & Folder Views

- **Shortcut links (`~/AetherFS/<name>`)**: on the default home (`$HOME/.aetherfs`, when `AETHERFS_HOME` is unset and `--home` is not overridden), AetherFS maintains symlinks in `~/AetherFS/<sanitized-name>` (and internal `<home>/links/<sanitized-name>`) pointing to each active workspace's `work/` directory. Duplicate names automatically get a `-<short-ws-id>` suffix; existing non-symlink files/dirs or symlinks to other targets are never overwritten. Links are removed on `dehydrate`/delete, restored on `rehydrate`/`fork`/`spawn`, and reconciled by `afs repair` (JSON receipt includes `synced_links` and `shortcuts_dir`). With an isolated `AETHERFS_HOME` (e.g. trials/tests), only `<home>/links` is written unless `AETHERFS_SHORTCUTS_DIR` is explicitly set.
- **Custom shortcuts directory (`afs config`)**: stored per-home in `<home>/config.json`. `afs config` / `afs config show` prints `{ home, config_path, shortcuts_dir, effective_shortcuts_dir, default_shortcuts_dir, env_override }`; `afs config set shortcuts-dir <dir>` persists an absolute (or `~/...`) external shortcuts directory, creates it, reconciles workspace symlinks into it, and cleans old symlinks pointing into this `<home>/workspaces` from the previous directory (never touching regular files or unrelated links, and refusing paths inside `<home>`); `afs config unset shortcuts-dir` removes the override. Precedence: `AETHERFS_SHORTCUTS_DIR` env > `config.json` `shortcuts_dir` > default `~/AetherFS` (default home only) > none. Host-only inside managed sandboxes. Web API: `GET /api/config` and `POST /api/config` (`{"shortcuts_dir": "/abs/path" | null}`, whitespace/null unsets); `/api/status` also returns `shortcuts_dir` and `effective_shortcuts_dir`.
- **Ultra-short agent commands** (`agy` has alias `antigravity`, profile `antigravity`):
  - `afs codex [WORKSPACE] [--ws ID_OR_NAME] [--isolated-home] [--allow-write PATH]... [-- <extra-args>...]`
  - `afs claude [WORKSPACE] [--ws ID_OR_NAME] [--isolated-home] [--allow-write PATH]... [-- <extra-args>...]`
  - `afs agy [WORKSPACE] [--ws ID_OR_NAME] [--isolated-home] [--allow-write PATH]... [-- <extra-args>...]`
  - Workspace resolution order when omitted: `AETHERFS_WS` → current directory inside an active workspace's `work/` (or root) → sole active workspace. Otherwise a friendly usage error lists active workspace names/IDs (or suggests `afs spawn --from .` if none exist).
  - Name/ID resolution with explicit `WORKSPACE` or `--ws`: exact `ws_id` (including dehydrated ones so `cmd_run` returns `WORKSPACE_DEHYDRATED` with recovery hint) → exact active `name` (ambiguous names return matching `ws_id`s) → unique case-insensitive active `name`.
  - All three delegate to `afs run --ws <ws_id> --profile codex|claude|antigravity -- <resolved-binary> ...` with full Seatbelt + host-session protection, resolving binaries from PATH, desktop-app bundles, `~/.local/bin`, Homebrew and nvm (`agy` for antigravity) and passing nested-sandbox-disabling flags automatically. Refused (`FORBIDDEN_OPERATION`) inside a managed sandbox.
- **Agent discovery (`GET /api/agents`)**: returns `{ agents: [...] }` for `codex`, `claude`, `antigravity` with `desktop_app_installed`, `desktop_app_path`, `desktop_version`, `scheme`, `supports_cwd_deeplink`, `supports_resume_deeplink`, `default_mode`, and `cli_binaries` (each with `path`, `resolved_path`, `version`, `origin` = `desktop_bundled` | `standalone_cli`, `source_app`). Read-only.
- **Multi-mode launch API (`POST /api/workspaces/{id}/launch-agent`)**: optional JSON body:
  - `agent`: `"codex"` | `"claude"` | `"antigravity"` (`"agy"` also accepted; default `"codex"`; else `400 INVALID_AGENT`).
  - `mode`: `"sandbox_cli"` (default) | `"desktop"` (else `400 INVALID_MODE`).
  - `session_action`: `"new"` (default) | `"resume"`, plus `session_id` (required for `resume`, validated `[A-Za-z0-9._-]` 1–128 chars not starting with `-`; Codex desktop resume additionally requires UUID `8-4-4-4-12`).
  - `binary_path`: optional explicit CLI path — must match an entry in `detect_installed_agents()` `cli_binaries` for that agent (`400 INVALID_BINARY_PATH` otherwise).
  - `isolated_home` (bool), `allow_write` (array of non-empty strings).
  - `mode="desktop"`: checks `desktop_app_installed` (`400 DESKTOP_APP_NOT_INSTALLED` if missing) and calls `/usr/bin/open -b <bundle_id> [deeplink]`. Codex uses `codex://threads/new?path=<work_dir>&mode=codex` or `codex://threads/<session_id>` for resume; Claude uses `claude://code/new?folder=<work_dir>` (resume returns `400 DESKTOP_RESUME_UNSUPPORTED`); Antigravity has no cwd deeplink (opens app bundle and returns `hint` telling user to open `work_dir` / shortcut). Response includes `mode:"desktop"`, `deeplink`, `cwd_deeplink_supported`, `work_dir`, `shortcut_path`.
  - `mode="sandbox_cli"` (default): launches Terminal via `/usr/bin/osascript` `on run argv` running `<current_exe> --home <home> run --ws <id> --profile <agent> [--isolated-home] [--allow-write ...] -- <selected_binary> <agent-specific-args>` (disables inner sandbox for Codex/Claude and appends native resume flags: Codex `resume <id>`, Claude `--resume <id>`, Antigravity `-r <id>`). Response `200`: `{ ok, launched, mode:"sandbox_cli", agent, agent_binary, binary_origin, binary_version, session_action, session_id, command, short_command, work_dir, shortcut_path }`.
  - `WorkspaceSummary` and `WorkspaceDetail` both include `shortcut_path`, and `/api/open` accepts paths under `<home>/links` and the external shortcuts directory.
- **Workspace session discovery (`GET /api/workspaces/{id}/sessions`)**: read-only scan of Codex / Claude Code / Antigravity histories matching the workspace `work/` cwd; returns `{ ws_id, work_dir, sessions: [{ agent, session_id, title, updated_at_ms, cwd, resumable_desktop, resumable_cli, ... }] }` sorted newest first.
- **Predefined workspace folders, 7 peer workspace tabs & Docs/Inputs APIs**: workspaces have `work/docs` (documents), `work/inputs` (input material), `work/artifacts` (publishable deliverables), and `work/scratch` (temporary scratch, excluded from checkpoint/diff); root-level docs (`INDEX.md`, top-level `*.md`/`*.markdown`/`*.txt`/`*.rst`/`*.adoc`) belong to scope `root`. The Web UI workspace page has **7 peer short-label tabs** under hash routes `#/ws/<ws_id>/<tab>`: `概览` (`task`), `代码` (`code`), `文档` (`docs`), `素材` (`inputs`), `交付` (`deliveries`), `历史` (`history`), `设置` (`space`). Endpoints (all require `Authorization: Bearer <token>` or a valid `aetherfs_session` cookie):
  - `GET /api/workspaces/{id}/files/tree?root=docs|inputs|artifacts|scratch|root` (default `docs`): returns `{ ws_id, root, root_abs_path, exists, files: [{ rel_path, name, size_bytes, modified_at, kind, ext }], truncated, total_count, counts: { docs, inputs, artifacts, scratch, root } }`. Unknown `root` returns 400; `.git` and `node_modules` skipped.
  - `GET /api/workspaces/{id}/files/content?root=<scope>&path=<rel_path>`: returns `{ kind, mime, size_bytes, is_binary, truncated, text, line_count, ... }` (text capped at 512 KiB).
  - `GET /api/workspaces/{id}/files/raw?root=<scope>&path=<rel_path>`: raw bytes with proper `Content-Type`, `X-Content-Type-Options: nosniff` and restrictive CSP for SVG. All three reject traversal (`..`, leading `/`, backslash, escaping symlinks) with `PATH_ESCAPE`.
  - `POST /api/pick-files` (mutating UI side-effect: opens native dialog — do NOT call in unattended/read-only checks): body `{"prompt": "<optional prompt>"}` runs macOS `osascript` `choose file with multiple selections allowed` and returns `{ cancelled: bool, paths: ["/abs/..."] }`.
  - `POST /api/workspaces/{id}/inputs/import` (write): body `{"source_paths": ["/abs/a.pdf", "~/b.png"], "target_dir": "<optional subdir inside inputs>"}` (`target_dir` is a relative path inside `work/inputs/`). Clones (APFS `clonefile`, fallback copy) local files or directories into `work/inputs/` **without touching sources**; supports `~` expansion; auto-renames collisions (`name-1.ext`); rejects symlinks, paths already inside `work/inputs/`, AetherFS internal storage (`meta.db`/`cas`), and non-absolute/empty `source_paths` (400). Returns `{ ws_id, imported: [rel_path...], file_count, target_dir }`.
  - `POST /api/workspaces/{id}/inputs/delete` (destructive — user-confirmed UI action only): body `{"rel_path": "<rel path inside inputs>"}`. Deletes only the target inside `work/inputs/` (unlinks symlinks without following; refuses `inputs` root itself or escaping paths; missing target returns 404). Returns `{ ws_id, rel_path, is_dir, removed }`.
  - `POST /api/workspaces/{id}/files/promote-to-docs` (write): body `{"rel_path": "<rel file or dir inside artifacts>", "move_source": false}` (`move` is an alias for `move_source`). Clones/copies `work/artifacts/<rel_path>` to `work/docs/<rel_path>` atomically via APFS clone + temp rename (replaces same-name files; errors if destination is a same-name directory). `move_source=false` (default) keeps the original in `artifacts/` (copy); `true` removes the original after copy (move). Refuses symlinks and path escapes. Returns `{ ws_id, source_rel_path, target_rel_path, is_dir, file_count, moved, target_abs_path }`.

## Machine Contract (`--json`, `--json-errors`, and Exit Codes)

Global flags (`--home <PATH>`, `--json`, `--json-errors`) can be placed before or after subcommands.
- **`--json`**: emits the command's JSON receipt (pretty JSON object/array) to `stdout` on success.
- **`--json-errors`**: emits structured JSON errors to `stdout` (compact single-line JSON object, flushed cleanly for `jq` / stdout parsers with no mixed plain text), even when `--json` is not passed. When `--json-errors` is **not** passed, errors are printed as human-readable text to `stderr` (with `stdout` left empty on failure).
- Usage errors from flag parsing (including Clap parser errors) always exit with code `2`; passing `--json-errors` makes those parser errors emit the JSON error receipt too. `afs --help`, subcommand `--help`, and `afs --version` exit with code `0` on `stdout`.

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
    "recovery": "Run `afs rehydrate <ws_id>` to make the workspace active again",
    "next_command": "afs rehydrate <ws_id>"
  }
}
```

(`error.next_command` is `null` when there is no specific follow-up command.)

Common `code` values:

- `WORKSPACE_DEHYDRATED`: workspace is archived; run `next_command` (`afs rehydrate <ws_id>`) before `run`, `apply`, `checkpoint`, etc.
- `WORKTREE_DIRTY`: `work/` has uncommitted changes during legacy `apply --ws --dry-run` without `commit_message`; pass `--commit-message <msg>` or commit manually.
- `DELIVERY_CONFIRM_REQUIRED`: direct mutable workspace `apply --ws` without `--dry-run`/`--patch` is disabled; follow `next_command` to run `afs delivery create` then `apply --delivery --dry-run` then `--confirm <plan_id>`.
- `TARGET_STATE_CHANGED`: target branch or files appeared/changed after dry-run; plan is marked `failed` with zero mutations — run a fresh `--dry-run` preview.
- `PLAN_NOT_EXECUTABLE`: plan is not in `planned` state (already `compensated`/`failed`, or `applying` after a crash); run `afs repair` if `applying`, then preview a new plan.
- `BRANCH_EXISTS`: target branch already exists in origin; pick another `--branch <name>` or re-run with `--force` only if overwriting is intended.
- `PATH_ESCAPE`: `publish` path escapes `work/artifacts/` and `outputs/` (absolute path, `..`, or symlink out); move the file physically under `work/artifacts/` and pass a clean relative path.
- `NO_OUTPUTS` means no files have been published. Publish each intended artifact before directory delivery.
- `GIT_NOT_SELF_CONTAINED` requires an independent clone. Never rewrite a linked checkout to work around this.
- `WORKSPACE_BUSY` means a managed command or lifecycle operation still holds a lease. Wait for completion before rollback or dehydration.
- `LEGACY_FILE_SNAPSHOT` allows read-only file retrieval. Do not attempt to reconstruct the Git state from a live origin.
- `APPLY_CONFLICT`: target directory has conflicting changes; inspect conflicts and use `--force` only with explicit intent.
- `CROSS_VOLUME`: source and `$AETHERFS_HOME` are on different filesystems/volumes; place `$AETHERFS_HOME` on the same APFS volume.
- `FORBIDDEN_OPERATION`: operation is not allowed inside a managed `afs run` sandbox (e.g. `apply`, `gc`, `repair`, `rollback`, `dehydrate`, `rehydrate`, `spawn`, `project`, `exec`). Do NOT try to bypass via raw socket calls or environment tweaks; exit the sandbox and ask the human/host to run it.
- `UNAUTHORIZED` / `CROSS_WORKSPACE_FORBIDDEN`: host session token mismatch/expired or attempt to target another workspace. Never forge `AETHERFS_HOST_TOKEN` or pass a sibling `ws_id`.
- `ALLOW_WRITE_DENIED` / `SANDBOX_POLICY_VIOLATION`: `run --allow-write` path overlaps protected `deny_write` boundaries; choose a directory under `work/`, `outputs/`, or `tmp/`.

## Workspace Layout, Standard Scaffold, and Deliverables Discipline

Each workspace `<ws_root>` (reported as `paths.root` in `afs spawn --json`) has:

| Path | Purpose | Writable in sandbox |
|---|---|:---:|
| `work/` | Working directory (`cwd` for `afs run`). For single Git repos it holds the root checkout and `.git`. | Yes |
| `work/AGENTS.md` | Workspace rules & layout guide (standard scaffold; non-destructive — never overwritten). | Yes |
| `work/STATUS.md` | Handoff status card: goal, progress, repos/branches, blockers, next steps (standard scaffold). | Yes |
| `work/inputs/` | External input materials (treat as read-only reference; do not overwrite). | Yes |
| `work/docs/` | Design docs, research notes, plans. | Yes |
| `work/repos/` | Place cloned/associated code repositories here (each subdir can be a Git repo; AetherFS auto-discovers them). | Yes |
| `work/artifacts/` | Primary deliverables directory for humans (`$AETHERFS_ARTIFACTS` points here). | Yes |
| `work/scratch/` | Only a scaffold-created and identity-verified directory is disposable. User-owned paths and old workspaces without a trusted record are preserved. | Yes |
| `<ws_root>/outputs/` | Legacy deliverables directory (`$AETHERFS_OUTPUTS`); kept for backwards compatibility. `publish` falls back to it. | Yes |
| `tmp/` | Ephemeral scratch (`TMPDIR`, `TEMP`, `TMP` point here; excluded from snapshots). | Yes |
| `INDEX.md` | Human-readable summary: status, APFS disk ledger, deliverables, checkpoints, apply history. | No (host-managed) |
| `.aetherfs/` | Internal sandbox policy/audit metadata (`sandbox.sb`). Never modify. | No |
| `.agent-home/` | Isolated `$HOME` when running with `--isolated-home`. | With `--isolated-home` |

Standard scaffold rules (`afs spawn`):

- Non-root-Git workspaces (empty, plain directory, or multi-repo parent) automatically get the standard scaffold inside `work/`: `AGENTS.md`, `STATUS.md`, `inputs/`, `docs/`, `repos/`, `artifacts/`, `scratch/`. Existing files/directories are never overwritten.
- Root Git workspaces (`--git` or `--from` a repo with `.git` at root) do not scaffold (keeps the git checkout clean).
- Pass `--no-scaffold` to `afs spawn` to opt out of scaffolding.

Rules for sandboxed execution (`afs run`):

1. Only `work/`, `outputs/`, `tmp/` (and `.agent-home/` with `--isolated-home`) are writable inside Seatbelt. All other filesystem writes fail with `EPERM` (`Operation not permitted`).
2. Never try to write to the original repository, its `.git`, `$HOME/.aetherfs/cas`, `env/`, `bases/`, `meta.db`, or sibling workspaces. They are protected by both sandbox policy and `deny_write`.
3. Inside `afs run`, environment variables are set: `AETHERFS_WS`, `AETHERFS_WORK` (`work/`), `AETHERFS_ARTIFACTS` (`work/artifacts/`, primary deliverables), `AETHERFS_OUTPUTS` (legacy `<ws>/outputs/`), `TMPDIR`/`TEMP`/`TMP` (`tmp/`), plus managed host credentials `AETHERFS_HOST_SOCK`, `AETHERFS_HOST_TOKEN`, `AETHERFS_MANAGED=1` (valid only for the lifetime of that `afs run` process). Pass `--profile codex` or `--profile claude` if a nested agent needs host config/cache write access when not using `--isolated-home`.
4. Always place final human-facing deliverables in `work/artifacts/` (`$AETHERFS_ARTIFACTS`) and run `afs publish`. Publishing stores a compressed CAS copy, registers the artifact, and refreshes `INDEX.md` so humans can find it on disk and in `afs ui`.
5. `publish` resolves `<rel-path>` in `work/artifacts/<rel-path>` first, falling back to `<ws>/outputs/<rel-path>`. Passing `artifacts/<subpath>` also works (normalized to `work/artifacts/<subpath>`). Paths must be clean relative paths (no leading `/`, no `..`, no symlinks escaping either root) pointing to a regular file.
6. Use `tmp/` for disposable experiments. Only a verified scaffold `work/scratch/` is excluded from snapshots and diffs. Its contents are discarded on rollback and dehydrate. Never assume an existing path is disposable based on its name.
7. Maintain `work/STATUS.md` as you reach milestones so the next agent (or human) can pick up context immediately.

## CLI Reference

### 1. Spawn a workspace

```bash
afs spawn [--git <repo> [--ref <rev>] | --git-url <URL> [--git-url <URL2> ...] [--ref <rev>] | --from <dir|snap> | --project <project_id>] [--include-local] [--env <auto|none|id>] [--name <n>] [--label k=v] [--ttl-days <N>] [--no-scaffold] --json
```

- Unified `work/` initialization:
  - No source flags: creates an empty workspace (`work/` is empty); name defaults to `ws_id`.
  - `--from <dir>`: automatically detects what `<dir>` is and initializes `work/` via APFS COW (must share an APFS volume with `$AETHERFS_HOME`):
    - Single Git repo (`<dir>/.git` exists): full root-Git workspace (`mode = "git"`). **Clean by default**: uses the cached clean `git_base` at committed `HEAD` (or `--ref`), never carrying uncommitted dirty files unless `--include-local` is passed.
    - Multi-repo parent directory (nested `.git` repos, e.g. `adc-cross-domain`): preserves top-level non-Git files and replaces every nested Git repo with a clean COW clone from its committed `HEAD` (`mode = "generic"`, origin recorded in `origin_path`), recording baselines in `workspace_repos`. With `--include-local`, keeps live sub-repo working trees and records inherited dirty files in `inherited_changes`.
    - Plain directory (no Git repos): clones the folder COW into `work/` for general file work.
  - `--from <snap>`: spawns from a snapshot ID (`snap-...`), inheriting source mode and name (unless `--name` is given).
  - `--git <repo> [--ref <rev>]`: backwards-compatible explicit local Git spawn (defaults to `HEAD`).
  - `--git-url <URL> [--git-url <URL2> ...] [--ref <rev>]`: clone from remote/`file://` Git URLs (`https://`, `http://`, `ssh://`, `file://`, `user@host:path`; rejects option-injection/whitespace/`ext::`/`fd::`). Mirrors are cached and fetched under `bases/git-remotes/`. One URL creates a clean root Git workspace named after the URL basename; multiple URLs create a multi-repo workspace under `work/repos/<name>` (deduplicated `-2`/`-3`) with standard scaffold. Passing a Git URL to `--from <URL>` also routes here. Never combine with `--include-local`.
  - `--project <PROJECT_ID>`: associates the workspace with a project. With no `--from`/`--git`/`--git-url`, clones all `project_repos` baselines (at each repo's `default_ref` or `HEAD`) plus top-level non-Git docs (`AGENTS.md`, `STATUS.md`, `docs/`, `inputs/`) from the project root; with `--git-url`, project non-root repos are also populated alongside.
- `--include-local`: explicitly inherit live working trees (uncommitted/untracked changes included); inherited files are surfaced in `workspace.include_local`, `inherited_changes` (`repo_rel` + `files`), and `workspace_repos[].inherited_local`.
- Project & repo baseline commands:
  - `afs project create <NAME> [--root <DIR>] [--description <TEXT>] [--no-default-ws]`: creates a `proj-<8hex>` project, auto-discovers Git repos under `--root`, and spawns a default primary workspace unless `--no-default-ws` is given.
  - `afs project list`, `afs project show <PROJECT_ID>`.
  - `afs project add-repo <PROJECT_ID> --rel <REL> --origin <PATH> [--ref <REV>]`: registers a repo baseline on a project.
  - `afs repo add --ws <ID> --rel <REL> --origin <PATH> [--ref <REV>] [--include-local]`: binds a repo added later into `work/<REL>` (clean committed baseline by default; never overwrites existing files) and auto-mounts its matching `env_base` by lockfile.
  - `afs project add-repo <PROJECT_ID> --url <URL> [--rel <REL>] [--ref <REV>]` and `afs repo add --ws <ID> --url <URL> [--rel <REL>] [--ref <REV>]`: bind a repo from a Git URL via the cached mirror (omit `--rel` to auto-derive `repos/<repo-name>`; `--origin <URL>` also works). `--include-local` is not allowed with URLs. In the Web UI, both Create Workspace and Bind Repo dialogs provide a `本地目录` / `Git 链接克隆` segmented switch.
- Workspace name (`--name`): defaults to the source directory basename for `--from <dir>` and `--git <repo>` (inherited name for `--from <snap>`), so `afs spawn --from ~/work/adc-cross-domain` is named `adc-cross-domain` unless `--name` overrides it.
- `--env <auto|none|id>` (default `auto`): `--env auto` auto-detects a lockfile (`pnpm-lock.yaml` -> `node_modules`, `package-lock.json` -> `node_modules`, `uv.lock` -> `.venv`, `poetry.lock` -> `.venv`) and mounts the shared dependency base if one exists (skips if `node_modules`/mount path already exists); `--env none` disables mounting; `--env <id>` mounts a specific env base (replacing any existing mount path inside fresh `work/`).
- `--ttl-days <N>`: optional retention TTL metadata recorded on the workspace.
- `--name <n>`: optional human-readable name override; `--label k=v`: repeatable metadata label.
- `--no-scaffold`: skip auto-scaffolding `AGENTS.md`, `STATUS.md`, `inputs/`, `docs/`, `repos/`, `artifacts/`, `scratch/` for non-root-Git workspaces (default `false` = scaffold).
- Output JSON includes `workspace.ws_id`, `paths.work`, `paths.outputs`, `paths.index_md`, etc. Capture `ws_id` for subsequent commands.

### 2. Dependency environments (`env`)

```bash
afs env build [--dir <repo>] [--kind <kind>] [--lockfile <path>] [--source <dir>] [--mount <relpath>] [--key <key>] --json
afs env list --json
afs env gc [--apply] --json
```

- `afs env list --json`: list known lockfile env bases (JSON `{ "count", "env_bases" }`).
- `afs env build --dir /path/to/repo --json`: one-shot ergonomic build — auto-detects `pnpm-lock.yaml` / `package-lock.json` / `uv.lock` / `poetry.lock`, infers `kind` and `mount_relpath` (`node_modules` or `.venv`), and uses `<repo>/<mount_relpath>` (e.g. `<repo>/node_modules`) as `--source` when `--source` is omitted. Build/reuse is idempotent by `(kind, lockfile_hash, mount_relpath)`.
- Explicit overrides: `--lockfile <path>`, `--kind <pnpm|npm|uv|poetry>`, `--source <dir>`, `--mount <relpath>`, and `--key <key>` (hash custom key instead of lockfile bytes). Without `--dir` or detectable lockfile, `--kind` plus `--key` (or `--lockfile`) is required.
- `afs env gc --json` (dry-run by default) or `afs env gc --apply --json`: list or reclaim unreferenced env bases (those not referenced by any non-removed workspace).

### 3. Run commands inside the Seatbelt sandbox

```bash
afs run --ws <id> [--profile codex|claude|generic] [--isolated-home] [--allow-write <path>]... -- <cmd...>
```

- Executes `<cmd...>` with `cwd` = `<ws>/work`, `TMPDIR`/`TEMP`/`TMP` = `<ws>/tmp`, and `AETHERFS_WS`, `AETHERFS_WORK`, `AETHERFS_ARTIFACTS` (`<ws>/work/artifacts`), `AETHERFS_OUTPUTS` (legacy `<ws>/outputs`) set.
- `--profile generic` (default): no extra `$HOME` write permissions.
- `--profile codex`: additionally allows writing `<HOME>/.codex` and `<HOME>/Library/Caches/com.openai.codex`.
- `--profile claude`: additionally allows writing `<HOME>/.claude`, `<HOME>/.claude.json`, and `<HOME>/.claude.json.*` (atomic temp writes).
- `--isolated-home`: sets `HOME` to `<ws>/.agent-home` and does not allow writing real `$HOME` (recommended when isolation matters more than reusing host logins/configs).
- `--allow-write <path>`: explicitly allow an extra path; refused (exit `3`, code `ALLOW_WRITE_DENIED`) if it overlaps `deny_write` (origin repo, `.git`, CAS, env, bases, journals, `meta.db`).
- Running on a `dehydrated` or `removed` workspace is refused with `WORKSPACE_DEHYDRATED` (exit `3`) — run `afs rehydrate --ws <id>` first.
- Exit code reflects the child process exit code; Seatbelt denials surface `Operation not permitted`.
- Output behavior:
  - Default (no `--json`): inherits child `stdin`/`stdout`/`stderr` (`RunOptions { capture: false }`, suitable for interactive TUIs like `codex`/`claude`), emits no extra receipt text, and exits with the child exit code.
  - With `--json`: captures output (`RunOptions { capture: true }`), emits `{ "ok": <exit_code==0>, "exit_code": ..., "stdout": ..., "stderr": ..., "profile_path": ... }` on `stdout` and exits with the child exit code.

### 3b. Managed session inside `afs run` (context, scoped operations, and hard refusals)

Inside an `afs run` sandbox, the CLI transparently routes permitted operations over a short-lived, workspace-pinned Unix socket to the host (`AETHERFS_HOST_SOCK`). You do **not** need to call the socket manually — just use normal `afs` commands:

```bash
afs context [--ws <id>] --json                  # --ws is optional inside `afs run` (session pins its workspace)
afs status --ws <id> --json
afs checkpoint --ws <id> -m "milestone" --json
afs publish artifacts/report.md --ws <id> --title "Report" --kind doc --json
afs diff --ws <id> --json
afs delivery create --ws <id> --title "Milestone" --summary "..." --json
```

- `afs context --json` returns `WorkspaceContext`: `ws_id`, `name`, `state`, `managed` (`true` while a live managed session exists, `false` for a plain directory opened by an unmanaged desktop agent), `session_id`, `project`, `goal`, `progress`, `next_steps`, `status_md` (parsed from `work/STATUS.md` headings `## 当前目标`/`## Goal`, `## 进度`/`## Progress`, `## 阻塞与下一步`/`## Next Steps`), `baselines`, `git_repos`, `inherited_changes`, `latest_checkpoint`, `latest_delivery`, `published_artifacts`.
- **Forbidden inside managed sandbox** (exit `3`, code `FORBIDDEN_OPERATION`, category `policy`): `afs apply` (even `--confirm` or `--ws`), `afs gc`, `afs repair`, `afs rollback`, `afs dehydrate`, `afs rehydrate`, `afs spawn`, `afs fork`, `afs run`, `afs project`, `afs repo`, and raw socket ops other than the 6 allowlisted above. Reflow and cleanup happen only on the host after human review.
- **No direct DB/CAS writes**: Seatbelt denies writes to `<home>/meta.db` and `<home>/cas/` (`EPERM`). Never attempt to write them or forge tokens/cross-workspace `ws_id` (`UNAUTHORIZED` / `CROSS_WORKSPACE_FORBIDDEN`).
- **Cleanup**: when `afs run` exits, its socket and `<ws>/.aetherfs/session.json` are deleted immediately. Persisted tokens/socket paths do not survive session exit. During a live `afs run` (which holds a shared lock), host-side `checkpoint` succeeds while concurrent `rollback`/`dehydrate`/`rehydrate` fail with `WORKSPACE_BUSY`.
- HTTP status endpoints for the UI: `WorkspaceSummary` and `GET /api/workspaces/{id}` include `managed` and `active_session`; `GET /api/workspaces/{id}/context` returns `WorkspaceContext`.
- `aetherfs-host` is the dedicated crate owning this boundary (allowlisted Unix socket server/client with `getpeereid` UID check + constant-time token comparison; max 6 allowlisted ops: `context`, `status`, `checkpoint`, `publish`, `diff`, `delivery_create`; never proxy `apply`, `gc`, or arbitrary host commands).

### 4. Checkpoint, rollback, and fork

```bash
afs checkpoint --ws <id> -m <note> --json
afs rollback --ws <id> --to <snap> --json
afs fork --from <snap> [--name <n>] --json
```

- `checkpoint` captures a verified content manifest and separate Git recovery data, including local commits, index and stash. Mounted dependency contents are preserved. Only verified, scaffold-owned `work/scratch/` is excluded. Keep this version on a separate AETHERFS_HOME because older GC cannot see the Git references.
- `rollback`: restores `work/` from snapshot `--to <snap>` (previous head is tracked in the result).
- `fork`: creates a brand-new independent COW workspace from `<snap>`; returns a new `ws_id` under `paths` and `workspace`. Ideal for exploring alternative approaches in parallel.

### 5. Diff snapshots or live state

```bash
afs diff --ws <id> [--from <snap>] [--to <snap|live>] --json
```

- Omit `--from` to diff live `work/`/`outputs/` against each bound repository's fixed `base_commit` (from `workspace_repos`, falling back to `ws.base_commit` for root git workspaces; `head_snapshot_id` or `empty` only when no base commit is bound); omit `--to` (or pass `--to live`) to inspect current state including committed-ahead commits and uncommitted edits. Explicit `--from <snap_id>` compares `snap_id..to`. Only a verified scaffold `work/scratch/` is excluded from diffs.
- Output JSON (`DiffReport`) includes `files` (with per-file `kind`, line counts, and `hunks`), summary counts (`added_files`, `modified_files`, `removed_files`, `total_added_lines`, `total_removed_lines`), and unified `patch` text.

### 6. Publish deliverables (`artifacts/` first)

```bash
afs publish --ws <id> <rel-path-in-outputs> --title <t> [--kind doc|code|data|media|other] [--summary <s>] --json
```

- `<rel-path>` is resolved from `<ws>/work/artifacts/` first, with legacy `<ws>/outputs/` fallback (for example `report.md` resolves `<ws>/work/artifacts/report.md` before `<ws>/outputs/report.md`; `artifacts/report.md` is also accepted and normalized to `report.md`).
- `--kind` defaults to extension-based inference (`doc`, `code`, `data`, `media`, `other`).
- Each `publish` appends an immutable `artifact_versions` row (`version_id`, monotonically increasing `version_num`) and updates the latest pointer in `artifacts`. Historical version blobs are protected from `afs gc --apply` by CAS reference tracking. `published_file` and `GET /api/workspaces/{id}/artifact-content?path=artifacts/report.md&published=true` normalize `artifacts/` or `outputs/` prefixes to the canonical stored `rel_path`; every read verifies BLAKE3 integrity (`ARTIFACT_CORRUPT`, exit `3` on tampering). Later edits to `work/artifacts/` are unpublished drafts until republished.

### 7. Immutable deliveries and two-phase apply (single Git, multi-repo, directory, patch)

Direct mutable-workspace apply without `--dry-run` (or `--patch`) is disabled and returns `DELIVERY_CONFIRM_REQUIRED` (exit `3`, HTTP `409` on `/api/workspaces/{id}/apply/confirm`). Freeze an immutable delivery, preview a plan to obtain `plan_id`, and confirm that `plan_id`.

```bash
# 1) Freeze an immutable checkpoint, per-repo candidate commits/bundles, and latest published artifact versions:
afs delivery create --ws <id> --title <title> [--summary <s>] [--evidence <e>]... [--commit-message <msg>] [--branch <branch>] --json

# 2) Inspect deliveries:
afs delivery list [--ws <id>] --json
afs delivery show <delivery_id> --json

# 3) Preview and freeze an apply plan (zero mutations to origins/target files):
afs apply --delivery <delivery_id> --dry-run [--branch <branch> | --target <dir>] --json

# 4) Execute the frozen plan after human review:
afs apply --delivery <delivery_id> --confirm <plan_id> --json
```

Contract details:
- `delivery create`:
  - Requires an active workspace (`WORKSPACE_DEHYDRATED` if dehydrated/removed).
  - Takes a checkpoint (`snapshot_id`), resolves repos in `work/` from `workspace_repos` (`rel_path`, `origin_path`, fixed `base_commit`) plus any unbound Git repos discovered under `work/`.
  - **Freeze-once candidate preparation**: for a dirty repo, clones it to a private temp dir and runs `git add -A && git commit` there (preserving existing agent commits) to obtain `candidate_commit` — never mutating `work/`'s `.git` or index. Clean repos use `HEAD` as `candidate_commit`.
  - Repositories whose `candidate_commit` equals fixed `base_commit` are recorded with `commits_ahead = 0`, `changed_files_json = "[]"`, and `candidate_bundle_path = ""` (skipped during apply). Changed repos record `commits_ahead` (vs `base_commit`), `changed_files`, and a frozen self-contained Git bundle at `<home>/deliveries/<delivery_id>/repos/<slug>.bundle` containing ref `HEAD` at exact `candidate_commit`.
  - Freezes the latest published `ArtifactVersionRecord` for every published path into `delivery_artifacts` and stores `evidence_json` atomically.
- `afs apply --ws <id>` (legacy mutable entry):
  - Only preview operations and single-root Git patch exports are supported. Multi-repo patch attempts return `PATCH_UNSUPPORTED`. A patch cannot be combined with a target directory or a delivery ID.
- `afs apply --delivery <id> --dry-run` (`DeliveryApplyPlanReport`):
  - Git mode checks every changed candidate and its bundle. Empty or unbound changes do not produce a confirmable plan. Create a fresh plan if the origin, destination identity or bundle changes.
    - Zero conflicts: persists immutable `ApplyPlanRecord` (`plan-<8hex>`, `status: "planned"`) and returns `plan_id` + `confirmable: true`.
    - Conflicts found: returns `plan_id: null`, `confirmable: false`, and `conflicts` list (no dead plan persisted, no branches created).
  - Directory delivery records an absolute target and the nearest existing directory identity. No existing files are overwritten. Only explicitly frozen artifact versions are eligible.
- `afs apply --delivery <id> --confirm <plan_id>` (`DeliveryApplyResult`):
  - Idempotent retry: if `plan.status == "applied"`, immediately returns `already_applied: true` with zero re-mutation. Non-`planned` status (e.g. `applying` after a crash, `compensated`, `failed`) refuses with `PLAN_NOT_EXECUTABLE` (exit `3`; run `afs repair` if interrupted).
  - Re-verifies ALL target refs/files immediately before writing under exclusive maintenance lock. If state changed since dry-run (branch now exists, bundle missing, file now present), marks plan `failed` and refuses with `TARGET_STATE_CHANGED` with **zero mutations**.
  - Writes durable `JournalOp::DeliveryApply` journal (`Started` → `Prepared` with full JSON manifest fsynced) before mutating, marks `apply_plans.status = "applying"`, then:
    - Git mode: `git fetch --no-tags --no-write-fetch-head <bundle> HEAD` into `origin_path` (worktree and current branch untouched), verifies exact `candidate_commit` object, then atomically creates branch via `git update-ref <target_ref> <candidate_commit> 0000000000000000000000000000000000000000` (never force, merge, checkout, or push). Updates `updated: true` in journal manifest and fsyncs after EACH repo. Never overwrites existing branches (`--force` is not used on delivery apply).
    - Directory mode persists the staging inode identity and hash before publishing its name. Retrying from another working directory still uses the originally approved path.
  - Pre-commit interruption allows conditional compensation only. Keep externally edited or replaced files, unverified legacy files and advanced branches. Inspect warnings and resolve any failed cleanup before retrying.
  - After `Committed`, `afs repair` only completes metadata and event recording. It never undoes the branch or delivered file. Repeat confirmation of an applied plan is idempotent.
  - Full success: marks journal `committed`/`completed`, `apply_plans.status = "applied"`, `deliveries.status = "applied"`, inserts `apply_events`, and refreshes `INDEX.md`.
- HTTP API routes for deliveries:
  - `GET /api/workspaces/{id}/artifact-versions?path=<rel>`
  - `GET` / `POST /api/workspaces/{id}/deliveries`
  - `GET /api/deliveries/{delivery_id}`
  - `POST /api/deliveries/{delivery_id}/apply/preview` body `{"branch": "...", "target_dir": null}`
  - `POST /api/deliveries/{delivery_id}/apply/confirm` body `{"plan_id": "plan-..."}`
  - `GET /api/deliveries/{delivery_id}/code-view/tree?changed_only=true`, `GET /api/deliveries/{delivery_id}/code-view/file?path=...`, `POST /api/deliveries/{delivery_id}/code-view/materialize`

### 8. Read-only code view (`afs view code`) and `afs ui`

Code views compare live repos against fixed `base_commit` (both committed changes ahead of `base_commit` and uncommitted edits/untracked files, with 0 changes for untouched repos); file `diff_hunks` are computed against `<base_commit>:<file>` rather than `HEAD:<file>`.

1. `afs ui` 「代码视图」 tab and `/api/workspaces/{id}/code-view/*` endpoints for live views; `/api/deliveries/{delivery_id}/code-view/*` for frozen delivery views.
2. `afs view code` CLI (`--ws` and `--delivery` are mutually exclusive; one is required):

```bash
afs view code --ws <ID> [--open] --json
afs view code --delivery <DELIVERY_ID> [--open] --json
```

- `--ws <ID>` materializes live `<home>/views/<ws_id>-code/`.
- `--delivery <DELIVERY_ID>` materializes the frozen delivery checkpoint at `<home>/views/<ws_id>-delivery-<delivery_id>-code/` via `0o444` APFS `clone_path` files plus `.READONLY_CODE_VIEW` marker. Subsequent edits in `work/` never change an already-frozen delivery's code view.
- `--open` reveals the materialized directory in macOS Finder. JSON returns `{ "ws_id", "delivery_id", "path", "file_count" }`.

### 9. Inspection, storage lifecycle, and maintenance

```bash
afs status [--ws <id>] --json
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

### 10. Human Workbench (`afs ui` 5 tabs) and schema migration

`afs ui [--port <PORT>] [--token <tok>] [--open]` serves the Chinese/English, light/dark Human Workbench with native folder picker (`/api/pick-directory`) and left sidebar Project → Task Workspace tree (plus standalone workspaces and `+ 任务` quick task buttons). It always opens on the project's default workspace (`default_ws_id`) and has exactly five tabs in order:

1. `当前任务` (`task`): `STATUS.md` brief (goal / progress / next steps), `managed` vs `unmanaged` badge + active session, `--include-local` inherited-changes banner, per-repo live baseline cards vs fixed `base_commit` (`已提交` / `仅改文件未提交` / `干净未动`), quick actions, latest checkpoint and latest frozen delivery.
2. `交付成果` (`deliveries`): separates **Frozen Deliveries (immutable, appliable)** from **Live Drafts (`work/artifacts/`)**. Artifact preview defaults to published/frozen CAS content (`published=true`) with an explicit toggle for live drafts (`published=false`). Two-phase apply modal runs `apply --delivery <id> --dry-run` first, shows per-repo branches/conflicts/skipped clean repos, and only sends `plan_id` to `--confirm` after human click. Legacy `apply --ws` is preview/patch only (`DELIVERY_CONFIRM_REQUIRED` otherwise).
3. `代码视图` (`code`): switches source between **Live workspace** and **any Frozen Delivery** (`/api/workspaces/{id}/code-view/*` vs `/api/deliveries/{id}/code-view/*`), shows diff hunks vs fixed `base_commit`, compares frozen vs live draft, and materializes read-only `0o444` projections via `afs view code --ws` or `afs view code --delivery <id>`.
4. `历史版本` (`history`): checkpoint timeline (`complete` vs `legacy` snapshot badges), `artifact_versions` history (view any immutable published version), and `apply_events` audit trail.
5. `空间与管理` (`space`): honest space accounting (CAS, env/git bases, deliveries, private workspace bytes — COW shared bytes never double-counted), dehydrate/rehydrate, repair + `--migrate-legacy`, workspace health / external-write warnings, explicit repo binding (`repo add` for workspace, `project add-repo` for project), env bases and manual `afs gc`.

Schema migration & trial safety:
- `CURRENT_SCHEMA_VERSION = 3` for 2.0.0-rc.1. Non-empty v0/v1/v2 databases are backed up before migration. Keep a full offline copy of the entire home and restore at the original absolute path for downgrade. Never open an upgraded home with an older binary. See `RELEASE.md`.
- For trials always pass an isolated `AETHERFS_HOME` and non-default `--port` (e.g. `4742` instead of `4739`). Never overwrite `~/.local/bin/afs` or touch `~/.aetherfs` unless the human explicitly asks for formal migration.

## Unified Agent Workspace Workflow

There is one workspace primitive for all task types. Put code in `work/` (or `work/repos/`), docs in `work/docs/`, disposable experiments in `tmp/`, and human-facing deliverables in `work/artifacts/` (`$AETHERFS_ARTIFACTS`).

1. Spawn from whatever source fits the task (`--from` auto-detects):

```bash
# Single Git repo (name defaults to repo folder basename, e.g. "trip-product"):
WS_JSON=$(afs spawn --from /path/to/trip-product --env auto --json)

# Multi-repo parent directory (e.g. ~/adc-cross-domain containing several nested repos):
# WS_JSON=$(afs spawn --from ~/adc-cross-domain --env auto --json)

# Plain folder or empty workspace (auto-scaffolds standard layout unless --no-scaffold is passed):
# WS_JSON=$(afs spawn --from /path/to/folder --json)
# WS_JSON=$(afs spawn --name scratch-work --json)

WS_ID=$(echo "$WS_JSON" | python3 -c 'import sys,json; print(json.load(sys.stdin)["workspace"]["ws_id"])')
```

2. Inspect `git_repos` (nested repos are listed with branch/HEAD/dirty state), run work inside the Seatbelt sandbox, and checkpoint before risky steps:

```bash
afs status --ws "$WS_ID" --json
afs run --ws "$WS_ID" --profile codex -- <cmd...>
afs checkpoint --ws "$WS_ID" -m "baseline after step 1" --json
```

3. Review changes against fixed base commits, publish deliverables, then freeze an immutable delivery and apply it in two phases:

```bash
afs diff --ws "$WS_ID" --to live --json
afs view code --ws "$WS_ID" --json

# Freeze immutable delivery (preserves agent commits, commits dirty files only on a private temp clone):
DEL_ID=$(afs delivery create --ws "$WS_ID" --title "agent update" --branch agent/update --commit-message "agent wip" --json | python3 -c 'import sys,json; print(json.load(sys.stdin)["delivery"]["delivery_id"])')

# Preview plan (checks all branch conflicts, never overwrites existing branches):
PLAN_JSON=$(afs apply --delivery "$DEL_ID" --dry-run --json)
PLAN_ID=$(echo "$PLAN_JSON" | python3 -c 'import sys,json; d=json.load(sys.stdin); assert d["confirmable"], d["conflicts"]; print(d["plan_id"])')

# Confirm only after human review (creates new local review branches via conditional update-ref; never touches origin worktrees):
afs apply --delivery "$DEL_ID" --confirm "$PLAN_ID" --json

# Or deliver only frozen published artifacts to a brand-new directory (never overwrites existing files):
# DPLAN=$(afs apply --delivery "$DEL_ID" --target /path/to/new-dest --dry-run --json | python3 -c 'import sys,json; print(json.load(sys.stdin)["plan_id"])')
# afs apply --delivery "$DEL_ID" --confirm "$DPLAN" --json
```

4. Publish human-facing deliverables from `work/artifacts/` so they appear in `INDEX.md` and `afs ui`, and inspect code via the read-only view:

```bash
afs run --ws "$WS_ID" -- python3 -c 'import os, pathlib; pathlib.Path(os.environ["AETHERFS_ARTIFACTS"], "report.md").write_text("# Report\n")'
afs publish --ws "$WS_ID" report.md --title "交付报告" --kind doc --summary "本次变更与验证摘要" --json

# Optional: materialize the external read-only code view (and open in Finder with --open)
afs view code --ws "$WS_ID" --json
```

For multi-repo delivery apply, inspect `repo_results` and `conflicts` in the JSON output and report each `rel_path`, `target_branch`, `commits_ahead`, `candidate_commit`, and `applied` to the human so they can review and merge the newly created local review branches in each origin sub-repo individually. Never bypass `DELIVERY_CONFIRM_REQUIRED` by manually fetching into origin branches.

If an experiment goes wrong: `afs rollback --ws "$WS_ID" --to <snap> --json`.
To branch an idea without losing the main line: `afs fork --from <snap> --name alt-hypothesis --json`.
When idle for a long time: `afs dehydrate --ws "$WS_ID" --json` (reactivate later with `afs rehydrate --ws "$WS_ID" --json`).

## Guardrails Checklist

- Prefer `afs` primitives over ad-hoc `cp -R` of workspaces or manual edits inside `$AETHERFS_HOME`.
- Always keep `$AETHERFS_HOME` on the same APFS volume as `--git`/`--from` sources.
- Treat exit code `3` (`policy_refusal`) as a safety feature: read `code`, `recovery`, and `next_command` rather than retrying blindly or trying to escape Seatbelt.
- Never edit `<ws>/.aetherfs/` or `INDEX.md` directly; they are managed by `afs`.
- Publish each final artifact from the host (or via the managed host session inside `afs run`) and verify its version before directory delivery.
- Inside `afs run`, rely on the transparent host-socket routing for `context`/`status`/`checkpoint`/`publish`/`diff`/`delivery create`; leave `apply` and destructive/GC commands to the human on the host.
