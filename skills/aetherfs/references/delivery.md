# Checkpoint, compare and deliver

Before checkpoint or finalization, review [directory dependencies](storage.md). A checkpoint omits verified temporary trees. A successful freeze alone does not prove the product can be rebuilt.

### 4. Checkpoint, rollback, and fork

```bash
afs checkpoint --ws <id> -m <note> --json
afs rollback --ws <id> --to <snap> --json
afs fork --from <snap> [--name <n>] --json
```

- `checkpoint` captures a verified content manifest and separate Git recovery data, including local commits, index and stash. Mounted dependency contents are preserved. Only verified, scaffold-owned `work/scratch/` is excluded. Keep this version on a separate AETHERFS_HOME because older GC cannot see the Git references.
- Preview with `afs rollback --ws <id> --to <snap> --dry-run --json`. Check the affected files, Git refs, index and excluded paths. Only restore an authorized target. Pass `--confirm <confirmation>` to reject changes after review. The result keeps `previous_head_snapshot_id` separate from the verified `safety_snapshot_id`. Inspect `afs rollback --ws <id> --history --json` after interruption. Both snapshots remain local to the workspace.
- A delivery receipt is historical. Inspect `plans[].git_targets` on `afs delivery show` to distinguish original commit ancestry, the current local main tree, the review branch and observation time. Identical trees alone cannot establish retained history or a remote push.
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
- On the host, use `afs delivery revoke <delivery_id> --ws <id> --json` for an authorized revocation. Only an unapplied delivery with no unresolved apply can be revoked. Its checkpoint, files and review history remain. Status `superseded` indicates a revoked record. All its previews are historical and cannot be confirmed. `afs context` selects the most recent active delivery.
- `delivery create`:
  - `DELIVERY_UNCHANGED` (exit 3, HTTP 409) means the verified contents and latest published outputs match the last active delivery. No checkpoint, bundle or delivery was created. Use the existing delivery ID from the error receipt for a new preview. Titles, commit messages, timestamps and publication sequence numbers alone do not produce a new delivery.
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
  - Re-verifies ALL target refs/files immediately before writing under a shared maintenance lease plus ordered per-plan and destination locks. If state changed since dry-run (branch now exists, bundle missing, file now present), marks plan `failed` and refuses with `TARGET_STATE_CHANGED` with **zero mutations**.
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
