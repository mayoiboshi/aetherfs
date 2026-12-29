# Projects, workspace creation and storage layout

## Prerequisites

- macOS on an APFS volume (the workspace source and `$AETHERFS_HOME` must share an APFS volume).
- `afs` binary on `PATH` (or run via `cargo run -p aetherfs-cli -- ...` from the AetherFS repo).
- State home: `$AETHERFS_HOME` if set, otherwise `$HOME/.aetherfs`. Workspaces live under `<home>/workspaces/<ws_id>/`.

## Workspace Layout, Standard Scaffold, and Deliverables Discipline

Each workspace `<ws_root>` (reported as `paths.root` in `afs spawn --json`) has:

| Path | Purpose | Writable in sandbox |
|---|---|:---:|
| `work/` | Working directory (`cwd` for `afs run`). For single Git repos it holds the root checkout and `.git`. | Yes |
| `work/AGENTS.md` | Workspace rules & layout guide (standard scaffold; non-destructive — never overwritten). | Yes |
| `work/STATUS.md` | Handoff status card: goal, progress, repos/branches, blockers, next steps (standard scaffold). | Yes |
| `work/inputs/` | External input materials (read-only reference, never overwrite). | No writes to mounted assets |
| `work/docs/` | Design docs, research notes, plans. | Yes |
| `work/repos/` | Place cloned/associated code repositories here (each subdir can be a Git repo; AetherFS auto-discovers them). | Yes |
| `work/artifacts/` | Primary deliverables directory for humans (`$AETHERFS_ARTIFACTS` points here). | Yes |
| `work/state/` | Optional ordinary checkpoint data in scaffolded workspaces. Keep private progress and non-rebuildable intermediates outside temporary paths. | Yes |
| `work/scratch/` | Only a scaffold-created and identity-verified directory is disposable. User-owned paths and old workspaces without a trusted record are preserved. | Yes |
| `<ws_root>/outputs/` | Legacy deliverables directory (`$AETHERFS_OUTPUTS`); kept for backwards compatibility. `publish` falls back to it. | Yes |
| `tmp/` | Ephemeral scratch excluded from snapshots. `TMPDIR`, `TEMP`, `TMP` and the zsh `TMPPREFIX` use this directory. Set explicit temporary output paths for tools that ignore them. | Yes |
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
4. Always place final human-facing deliverables in `work/artifacts/` (`$AETHERFS_ARTIFACTS`) and register only intended, authorized versions using `afs publish`. Publishing stores a compressed CAS copy, registers the artifact, and refreshes `INDEX.md` so humans can find it on disk and in `afs ui`.
5. `publish` resolves `<rel-path>` in `work/artifacts/<rel-path>` first, falling back to `<ws>/outputs/<rel-path>`. Passing `artifacts/<subpath>` also works (normalized to `work/artifacts/<subpath>`). Paths must be clean relative paths (no leading `/`, no `..`, no symlinks escaping either root) pointing to a regular file.
6. Use `tmp/` for disposable experiments. Only a verified scaffold `work/scratch/` is excluded from snapshots and diffs. Its contents are discarded on rollback and dehydrate. Never assume an existing path is disposable based on its name.
7. Maintain `work/STATUS.md` as you reach milestones so the next agent (or human) can pick up context immediately.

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
  - Preview a move on the host with `afs project move-workspace --ws <ID> --from <SOURCE> --to <TARGET> --dry-run`. Use an empty source for an ungrouped workspace. Check the requested destination, then omit `--dry-run` to perform an authorized move. Verify both defaults and rerun `afs whereami --expect <ID> --json --json-errors` and `afs context --ws <ID> --json`. Membership changes without moving files, retargeting repositories or dropping history. Busy workspaces and live or historical shared-asset references block a move.
  - `afs project add-repo <PROJECT_ID> --rel <REL> --origin <PATH> [--ref <REV>]`: registers a repo baseline on a project.
  - On the host, use `afs project show <PROJECT_ID> --json` to identify the template path. Run `afs project update-repo <PROJECT_ID> --rel <REL> [--new-rel <NEW_REL>] [--ref <REV>] --dry-run --json` with at least one change. Check `before`, `after` and `resolved_commit`. Omit `--dry-run` to apply an authorized edit. Use `.` for a root repository. Local refs are resolved on each clean spawn. Explicit non-HEAD refs for URL templates are pinned to commits in the cached mirror.
  - `afs project remove-repo <PROJECT_ID> --rel <REL> [--dry-run]` unregisters a template entry. Check the resulting project with `afs project show`. Edits and removals affect future template spawns only. Existing workspaces, sources, checkpoints and deliveries retain their bindings.
  - `afs repo add --ws <ID> --rel <REL> --origin <PATH> [--ref <REV>] [--include-local]`: binds a repo added later into `work/<REL>` (clean committed baseline by default; never overwrites existing files) and auto-mounts its matching `env_base` by lockfile.
  - `afs project add-repo <PROJECT_ID> --url <URL> [--rel <REL>] [--ref <REV>]` and `afs repo add --ws <ID> --url <URL> [--rel <REL>] [--ref <REV>]`: bind a repo from a Git URL via the cached mirror (omit `--rel` to auto-derive `repos/<repo-name>`; `--origin <URL>` also works). `--include-local` is not allowed with URLs. In the Web UI, both Create Workspace and Bind Repo dialogs provide a `本地目录` / `Git 链接克隆` segmented switch.
- Workspace name (`--name`): defaults to the source directory basename for `--from <dir>` and `--git <repo>` (inherited name for `--from <snap>`), so `afs spawn --from ~/work/adc-cross-domain` is named `adc-cross-domain` unless `--name` overrides it.
- `--env <auto|none|id>` (default `auto`): `--env auto` auto-detects a lockfile (`pnpm-lock.yaml` -> `node_modules`, `package-lock.json` -> `node_modules`, `uv.lock` -> `.venv`, `poetry.lock` -> `.venv`) and mounts the shared dependency base if one exists (skips if `node_modules`/mount path already exists); `--env none` disables mounting; `--env <id>` mounts a specific env base (replacing any existing mount path inside fresh `work/`).
- `--ttl-days <N>`: optional retention TTL metadata recorded on the workspace.
- `--name <n>`: optional human-readable name override; `--label k=v`: repeatable metadata label.
- `--no-scaffold`: skip auto-scaffolding `AGENTS.md`, `STATUS.md`, `inputs/`, `docs/`, `repos/`, `artifacts/`, `scratch/` for non-root-Git workspaces (default `false` = scaffold).
- Output JSON includes `workspace.ws_id`, `paths.work`, `paths.outputs`, `paths.index_md`, etc. Capture `ws_id` for subsequent commands.

### 1b. Project assets

For a game, dataset or other large immutable input, check the project's existing library before importing. Hosts run the following commands outside an active managed session.

```sh
afs asset list --project "$PROJECT" --json
afs asset import --project "$PROJECT" ./SampleGame --name SampleGame --json
afs asset mount --ws "$WS" "$ASSET_ID"
afs asset list --ws "$WS" --json
afs asset unmount --ws "$WS" "$ASSET_ID"
```

- Inside a verified workspace, use `afs context --ws "$WS" --json` and inspect `mounted_assets`. Read `inputs/<name>` directly. Never copy shared trees into a repository, change their permissions, write through their links, stage their paths or distribute the input. Put generated data in `scratch/` or `artifacts/`.
- Mounts are per workspace. Checkpoints include `asset_ids` and link metadata only. History and cold workspaces retain references. Restore and fork within the original project. Ordinary local inputs still enter the snapshot.
- Use `asset_id` as the identity and `name` as the stable path component. Use `display_name` for people, falling back to `name` on older hosts. Titles can be duplicated and can contain slashes. On the host, edit the project-wide title with `afs asset set-display-name --project "$PROJECT" "$ASSET_ID" --display-name "$TITLE"` or use `--reset` to restore the default. Pass `--if-current "$OLD_TITLE"` to guard against concurrent edits. A title edit needs no import, remount or checkpoint.
- Use `afs asset verify --project "$PROJECT" "$ASSET_ID"` to check every byte. A checkpoint does not certify content integrity. A confirmed legacy identity migration also verifies the full content of each affected asset. For trusted offline restores, see the release notes before rebinding a changed file identity.
- Unmounting keeps the library copy and all historical references. Library deletion requires explicit human authorization and zero references. Include the whole library in offline backups.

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
