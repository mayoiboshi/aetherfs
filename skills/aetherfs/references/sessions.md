# Agent launch and managed sessions

Storage-aware clients can request `afs storage review --ws "$WS" --json` for the current managed workspace. History pruning and offline backup stay on the host. See [storage guidance](storage.md).

## Human Quick Start: Shortcut Links, Multi-Agent Launcher & Folder Views

- **Shortcut links (`~/AetherFS/<name>`)**: on the default home (`$HOME/.aetherfs`, when `AETHERFS_HOME` is unset and `--home` is not overridden), AetherFS maintains symlinks in `~/AetherFS/<sanitized-name>` (and internal `<home>/links/<sanitized-name>`) pointing to each active workspace's `work/` directory. Duplicate names automatically get a `-<short-ws-id>` suffix; existing non-symlink files/dirs or symlinks to other targets are never overwritten. Links are removed on `dehydrate`/delete, restored on `rehydrate`/`fork`/`spawn`, and reconciled by `afs repair` (JSON receipt includes `synced_links` and `shortcuts_dir`). With an isolated `AETHERFS_HOME` (e.g. trials/tests), only `<home>/links` is written unless `AETHERFS_SHORTCUTS_DIR` is explicitly set.
- **Custom shortcuts directory (`afs config`)**: stored per-home in `<home>/config.json`. `afs config` / `afs config show` prints `{ home, config_path, shortcuts_dir, effective_shortcuts_dir, default_shortcuts_dir, env_override }`; `afs config set shortcuts-dir <dir>` persists an absolute (or `~/...`) external shortcuts directory, creates it, reconciles workspace symlinks into it, and cleans old symlinks pointing into this `<home>/workspaces` from the previous directory (never touching regular files or unrelated links, and refusing paths inside `<home>`); `afs config unset shortcuts-dir` removes the override. Precedence: `AETHERFS_SHORTCUTS_DIR` env > `config.json` `shortcuts_dir` > default `~/AetherFS` (default home only) > none. Host-only inside managed sandboxes. Web API: `GET /api/config` and `POST /api/config` (`{"shortcuts_dir": "/abs/path" | null}`, whitespace/null unsets); `/api/status` also returns `shortcuts_dir` and `effective_shortcuts_dir`.
- **Ultra-short agent commands** (`agy` has alias `antigravity`, profile `antigravity`):
  - `afs codex [WORKSPACE] [--ws ID_OR_NAME] [--isolated-home] [--build-cache] [--allow-write PATH]... [-- <extra-args>...]`
  - `afs claude [WORKSPACE] [--ws ID_OR_NAME] [--isolated-home] [--build-cache] [--allow-write PATH]... [-- <extra-args>...]`
  - `afs agy [WORKSPACE] [--ws ID_OR_NAME] [--isolated-home] [--build-cache] [--allow-write PATH]... [-- <extra-args>...]`
  - Workspace resolution order when omitted: `AETHERFS_WS` → current directory inside an active workspace's `work/` (or root) → sole active workspace. Otherwise a friendly usage error lists active workspace names/IDs (or suggests `afs spawn --from .` if none exist).
  - Name/ID resolution with explicit `WORKSPACE` or `--ws`: exact `ws_id` (including dehydrated ones so `cmd_run` returns `WORKSPACE_DEHYDRATED` with recovery hint) → exact active `name` (ambiguous names return matching `ws_id`s) → unique case-insensitive active `name`.
  - All three delegate to `afs run --ws <ws_id> --profile codex|claude|antigravity -- <resolved-binary> ...` with full Seatbelt + host-session protection, resolving binaries from PATH, desktop-app bundles, `~/.local/bin`, Homebrew and nvm (`agy` for antigravity) and passing nested-sandbox-disabling flags automatically. Refused (`FORBIDDEN_OPERATION`) inside a managed sandbox.
- **DeepSeek Harness Desktop**. Run `afs dsh --ws "$WS"` (aliases `deepseek` and `deepseek-harness`) on the host to open the macOS application and print the working folder. The web launcher offers an explicit copy-and-open action. The user must select the folder in Harness with Add Workspace and ⇧⌘G. Check the exact `workspaces/<ws_id>/work` suffix before editing. `dsh://open` only raises the window. Do not assume the current session moved to that directory. This desktop action has no managed sandbox, CLI mode or session-resume link.
- **Agent discovery (`GET /api/agents`)**: returns `{ agents: [...] }` for `codex`, `claude`, `antigravity` and `deepseek` with `desktop_app_installed`, `desktop_app_path`, `desktop_version`, `scheme`, `supports_cwd_deeplink`, `supports_resume_deeplink`, `default_mode`, and `cli_binaries` (each with `path`, `resolved_path`, `version`, `origin` = `desktop_bundled` | `standalone_cli`, `source_app`). Read-only.
- **Multi-mode launch API (`POST /api/workspaces/{id}/launch-agent`)**: optional JSON body:
  - `agent`: `"codex"` | `"claude"` | `"antigravity"` | `"deepseek"`. Aliases include `"agy"` and `"dsh"`. Defaults to `"codex"`.
  - `mode`: `"sandbox_cli"` or `"desktop"`. DeepSeek Harness only accepts `"desktop"` and defaults to it. The other agents default to `"sandbox_cli"`.
  - `session_action`: `"new"` (default) | `"resume"`, plus `session_id` (required for `resume`, validated `[A-Za-z0-9._-]` 1–128 chars not starting with `-`; Codex desktop resume additionally requires UUID `8-4-4-4-12`).
  - `binary_path`: optional explicit CLI path — must match an entry in `detect_installed_agents()` `cli_binaries` for that agent (`400 INVALID_BINARY_PATH` otherwise).
  - `isolated_home` (bool), `allow_write` (array of non-empty strings).
  - `mode="desktop"`: checks `desktop_app_installed` (`400 DESKTOP_APP_NOT_INSTALLED` if missing) and calls `/usr/bin/open -b <bundle_id> [deeplink]`. Codex uses `codex://threads/new?path=<work_dir>&mode=codex` or `codex://threads/<session_id>` for resume; Claude uses `claude://code/new?folder=<work_dir>` (resume returns `400 DESKTOP_RESUME_UNSUPPORTED`); Antigravity has no cwd deeplink (opens app bundle and returns `hint` telling user to open `work_dir` / shortcut). Response includes `mode:"desktop"`, `deeplink`, `cwd_deeplink_supported`, `work_dir`, `shortcut_path`.
  - `mode="sandbox_cli"` (default): launches Terminal via `/usr/bin/osascript` `on run argv` running `<current_exe> --home <home> run --ws <id> --profile <agent> [--isolated-home] [--build-cache] [--allow-write ...] -- <selected_binary> <agent-specific-args>` (disables inner sandbox for Codex/Claude and appends native resume flags: Codex `resume <id>`, Claude `--resume <id>`, Antigravity `-r <id>`). Response `200`: `{ ok, launched, mode:"sandbox_cli", agent, agent_binary, binary_origin, binary_version, session_action, session_id, command, short_command, work_dir, shortcut_path }`.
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

A resumed desktop conversation may retain its title but open a different folder. Compare `afs whereami --expect "$WS" --json --json-errors` against the intended task before editing. The probe reports `managed` for the authenticated caller and `managed_writer_active` for any live managed writer. An identity check does not lock the directory for subsequent commands.

### 3. Run commands inside the Seatbelt sandbox

```bash
afs run --ws <id> [--profile codex|claude|antigravity|generic] [--isolated-home] [--build-cache] [--allow-write <path>]... -- <cmd...>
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
afs whereami --expect "$WS" --json --json-errors
afs context [--ws <id>] --json                  # --ws is optional inside `afs run` (session pins its workspace)
afs status --ws <id> --json
afs checkpoint --ws <id> -m "milestone" --json
afs publish report.md --ws <id> --title "Report" --kind doc --json
afs diff --ws <id> --json
afs delivery create --ws <id> --title "Milestone" --summary "..." --json
```

- `afs context --ws "$WS" --json` returns `WorkspaceContext`: `ws_id`, `name`, `state`, `managed` (a live session exists for this workspace, which can belong to a different process), `session_id`, `project`, `goal`, `progress`, `next_steps`, `status_md` (parsed from `work/STATUS.md` headings `## 当前目标`/`## Goal`, `## 进度`/`## Progress`, `## 阻塞与下一步`/`## Next Steps`), `baselines`, `git_repos`, `inherited_changes`, `latest_checkpoint`, `latest_delivery`, `published_artifacts`.
- **Forbidden inside managed sandbox** (exit `3`, code `FORBIDDEN_OPERATION`, category `policy`): `afs apply` (even `--confirm` or `--ws`), `afs gc`, `afs repair`, `afs rollback`, `afs dehydrate`, `afs rehydrate`, `afs spawn`, `afs fork`, `afs run`, `afs project`, `afs repo`, `afs asset`, `afs dsh`, and raw socket ops other than the operations listed above. Reflow and cleanup happen only on the host after human review.
- **No direct DB/CAS writes**: Seatbelt denies writes to `<home>/meta.db` and `<home>/cas/` (`EPERM`). Never attempt to write them or forge tokens/cross-workspace `ws_id` (`UNAUTHORIZED` / `CROSS_WORKSPACE_FORBIDDEN`).
- **Cleanup**: when `afs run` exits, its socket and `<ws>/.aetherfs/session.json` are deleted immediately. Persisted tokens/socket paths do not survive session exit. During a live `afs run` (which holds a shared lock), host-side `checkpoint` succeeds while concurrent `rollback`/`dehydrate`/`rehydrate` fail with `WORKSPACE_BUSY`.
- HTTP status endpoints for the UI: `WorkspaceSummary` and `GET /api/workspaces/{id}` include `managed` and `active_session`; `GET /api/workspaces/{id}/context` returns `WorkspaceContext`.
- `aetherfs-host` is the dedicated crate owning this boundary (allowlisted Unix socket server/client with `getpeereid` UID check + constant-time token comparison; allowlisted ops: `whereami`, `context`, `status`, `checkpoint`, `publish`, `diff`, `delivery_create`; never proxy `apply`, `gc`, or arbitrary host commands).
