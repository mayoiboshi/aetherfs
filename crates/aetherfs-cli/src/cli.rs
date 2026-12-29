use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

pub const DEFAULT_UI_PORT: u16 = if cfg!(feature = "dev-instance") { 4889 } else { 4739 };

/// AetherFS command-line interface.
#[derive(Debug, Parser)]
#[cfg_attr(feature = "dev-instance", command(name = "afs-dev", about = "AetherFS development instance (isolated data and UI)"))]
#[cfg_attr(not(feature = "dev-instance"), command(name = "afs", about = "APFS copy-on-write isolated workspaces, sandboxes, and CAS storage"))]
#[command(version)]
#[command(args_override_self = true)]
pub struct Cli {
    /// AetherFS home directory (overrides AETHERFS_HOME; default $HOME/.aetherfs).
    #[cfg_attr(feature = "dev-instance", arg(help = "Development data directory (default $HOME/.aetherfs-dev)"))]
    #[arg(long, global = true, value_name = "PATH")]
    pub home: Option<PathBuf>,

    /// Emit machine-readable JSON on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    /// Emit structured JSON error receipts on stdout when a command fails.
    #[arg(long, global = true)]
    pub json_errors: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show the running build and database compatibility without initialization or migration.
    Version {
        /// Do not inspect any data directory.
        #[arg(long)]
        build_only: bool,
    },

    /// Spawn a new copy-on-write workspace.
    Spawn(SpawnArgs),

    /// Permanently delete an AetherFS workspace copy (never touches origin repositories).
    #[command(visible_alias = "rm")]
    Remove(RemoveArgs),

    /// Share read-only project assets via inputs/ without snapshotting their contents.
    #[command(visible_alias = "assets", subcommand)]
    Asset(AssetCommand),

    /// Manage lockfile dependency environment bases.
    Env(EnvArgs),

    /// Manage long-lived projects and their registered repositories.
    Project(ProjectArgs),

    /// Bind additional repositories to an existing workspace.
    Repo(RepoArgs),

    /// Run a command inside a macOS Seatbelt sandbox for a workspace.
    Run(RunArgs),

    /// Launch Codex in a managed sandbox for an active workspace (auto-detects workspace if omitted).
    Codex(QuickAgentArgs),

    /// Launch Claude in a managed sandbox for an active workspace (auto-detects workspace if omitted).
    Claude(QuickAgentArgs),

    /// Launch Antigravity (agy) in a managed sandbox for an active workspace (auto-detects workspace if omitted).
    #[command(alias = "antigravity")]
    Agy(QuickAgentArgs),

    /// Open DeepSeek Harness Desktop and print the working folder to select in the app.
    #[command(visible_aliases = ["deepseek", "deepseek-harness"])]
    Dsh {
        /// Workspace ID or name (defaults to the current or sole active workspace).
        #[arg(value_name = "WORKSPACE")]
        workspace: Option<String>,
        /// Explicit workspace ID or name.
        #[arg(long, value_name = "ID_OR_NAME", conflicts_with = "workspace")]
        ws: Option<String>,
    },

    /// Snapshot work/ and outputs/ into the CAS.
    Checkpoint(CheckpointArgs),

    /// Roll back a workspace to a snapshot.
    Rollback(RollbackArgs),

    /// Fork a new independent workspace from a snapshot.
    Fork(ForkArgs),

    /// Show diff between snapshots, or snapshot/base and live tree.
    Diff(DiffArgs),

    /// Publish a deliverable from work/artifacts/ (with legacy outputs/ fallback) into CAS and INDEX.md.
    Publish(PublishArgs),

    /// Inspect external views of a workspace (e.g. read-only code view).
    View(ViewArgs),

    /// Apply results back to origin git branch or a target directory.
    Apply(ApplyArgs),

    /// Manage immutable deliveries frozen from a workspace.
    Delivery(DeliveryArgs),

    /// Start the local token-authenticated web dashboard.
    Ui(UiArgs),

    /// Manage persistent local username/password login for the web dashboard.
    Auth(AuthArgs),

    /// Show workspace or overall AetherFS status.
    Status(StatusArgs),

    /// Identify the active workspace containing this physical working directory.
    Whereami {
        /// Require the full expected workspace ID. A mismatch exits with status 3.
        #[arg(long, visible_alias = "ws", value_name = "WS_ID")]
        expect: Option<String>,
    },

    /// Show structured task context (goal, progress, baselines, checkpoint, delivery, next steps).
    Context(ContextArgs),

    /// Archive live work/ and outputs/ after taking a final snapshot.
    Dehydrate(DehydrateArgs),

    /// Restore a dehydrated workspace from its head snapshot.
    Rehydrate(RehydrateArgs),

    /// Review recoverability and manage checkpoint retention on demand.
    #[command(subcommand)]
    Storage(crate::storage::StorageCommand),

    /// Dry-run or apply garbage collection of unreferenced storage.
    Gc(GcArgs),

    /// Recover interrupted operations from journals and clean orphaned tmp/.
    Repair(RepairArgs),

    /// Show or update persistent per-home AetherFS configuration.
    Config(ConfigArgs),
}

#[derive(Debug, clap::Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub subcommand: Option<ConfigSubcommand>,
}

#[derive(Debug, Subcommand)]
pub enum ConfigSubcommand {
    /// Show current configuration and effective shortcuts directory.
    Show,
    /// Set a configuration value (supported key: shortcuts-dir).
    Set {
        #[arg(value_name = "KEY")]
        key: String,
        #[arg(value_name = "VALUE")]
        value: String,
    },
    /// Unset a configuration value and restore default behavior (supported key: shortcuts-dir).
    Unset {
        #[arg(value_name = "KEY")]
        key: String,
    },
}

#[derive(Debug, clap::Args)]
pub struct RepairArgs {
    /// Also evaluate and safely migrate legacy file-only snapshots on active workspaces.
    #[arg(long)]
    pub migrate_legacy: bool,
    /// Review legacy volume identities only. No journal repair or cleanup.
    #[arg(long, conflicts_with = "migrate_legacy")]
    pub identities: bool,
    /// Review this workspace's mounted assets and managed scratch.
    #[arg(long, requires = "identities", conflicts_with = "project", value_name = "ID")]
    pub ws: Option<String>,
    /// Review only this project's shared assets, including unmounted ones.
    #[arg(long, requires = "identities", value_name = "ID")]
    pub project: Option<String>,
    /// Inspect metadata only (the default for --identities).
    #[arg(long, requires = "identities", conflicts_with = "confirm")]
    pub dry_run: bool,
    /// Verify the reviewed assets in full and commit the approved identity updates.
    #[arg(long, requires = "identities", value_name = "CONFIRMATION")]
    pub confirm: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct SpawnArgs {
    /// Git repository path to clone into work/ (backwards-compatible; supports --ref).
    #[arg(long, value_name = "REPO")]
    pub git: Option<PathBuf>,

    /// Remote Git URL to clone from (repeatable for multi-repo workspaces; supports --ref).
    #[arg(long = "git-url", value_name = "URL")]
    pub git_url: Vec<String>,

    /// Git revision to spawn at (used together with --git or --git-url; defaults to HEAD).
    #[arg(long = "ref", value_name = "REV")]
    pub rev: Option<String>,

    /// Source directory (auto-detects single Git repo, multi-repo parent directory, or plain folder) or snapshot ID (`snap-...`).
    #[arg(long, value_name = "DIR_OR_SNAP")]
    pub from: Option<String>,

    /// Dependency env mount mode: `auto`, `none`, or an explicit env base ID.
    #[arg(long, value_name = "auto|none|ENV_ID", default_value = "auto")]
    pub env: String,

    /// Workspace name (defaults to source directory basename for --git/--from dir, inherited name for snapshot, or workspace ID).
    #[arg(long)]
    pub name: Option<String>,

    /// Metadata label in KEY=VALUE form (repeatable).
    #[arg(long = "label", value_name = "K=V")]
    pub labels: Vec<String>,

    /// Time-to-live in days for retention policies.
    #[arg(long, value_name = "N")]
    pub ttl_days: Option<i64>,

    /// Skip auto-scaffolding the standard workspace layout (AGENTS.md, STATUS.md, inputs/, docs/, repos/, artifacts/, scratch/) for non-root-Git workspaces.
    #[arg(long = "no-scaffold")]
    pub no_scaffold: bool,

    /// Spawn a workspace from a registered project's repository baselines (with no `--from`/`--git`, uses project root + repos).
    #[arg(long = "project", value_name = "PROJECT_ID")]
    pub project: Option<String>,

    /// Inherit local uncommitted/untracked changes from source repositories (default spawns clean committed HEAD).
    #[arg(long = "include-local")]
    pub include_local: bool,
}

#[derive(Debug, clap::Args)]
pub struct ProjectArgs {
    #[command(subcommand)]
    pub command: ProjectCommand,
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Create a project and optionally its default primary workspace.
    Create(ProjectCreateArgs),
    /// List all projects.
    List,
    /// Show a project with its repos and workspaces.
    Show(ProjectShowArgs),
    /// Register a Git repository baseline in a project.
    AddRepo(ProjectAddRepoArgs),
    /// Rename a template directory and/or change the default Git ref for future workspaces.
    #[command(visible_alias = "rename-repo")]
    UpdateRepo {
        #[arg(value_name = "PROJECT_ID")]
        project_id: String,
        /// Current directory in the project template (use . for the repository at the root).
        #[arg(long, value_name = "REL")]
        rel: String,
        #[arg(long, visible_alias = "to", value_name = "REL", required_unless_present = "rev")]
        new_rel: Option<String>,
        /// Branch, tag, commit, or HEAD. Omit to keep the current baseline.
        #[arg(long = "ref", value_name = "REV")]
        rev: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Unregister a template only. Preserve the source and all existing workspaces.
    RemoveRepo {
        #[arg(value_name = "PROJECT_ID")]
        project_id: String,
        #[arg(long, value_name = "REL")]
        rel: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Move a workspace to another project without copying or rebinding its files.
    MoveWorkspace {
        #[arg(long, value_name = "WORKSPACE_ID")]
        ws: String,
        #[arg(long, value_name = "PROJECT_ID")]
        to: String,
        /// Abort if the current project differs (use an empty string for ungrouped).
        #[arg(long, value_name = "PROJECT_ID")]
        from: Option<String>,
        /// Check eligibility and preview the resulting defaults without changes.
        #[arg(long)]
        dry_run: bool,
    },
    /// Inspect project deletion batches, including interrupted operations.
    Deletions {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        pending: bool,
    },

    /// Delete a project grouping (optionally deleting its workspaces too).
    #[command(visible_alias = "rm")]
    Delete(ProjectDeleteArgs),
}

#[derive(Debug, clap::Args)]
pub struct RemoveArgs {
    /// Target workspace ID.
    #[arg(long, value_name = "ID")]
    pub ws: String,

    /// Inspect retention risks without deleting the workspace.
    #[arg(long)]
    pub dry_run: bool,

    /// Require the exact contents reviewed by --dry-run.
    #[arg(long, conflicts_with = "dry_run", value_name = "PREVIEW")]
    pub confirm: Option<String>,

    /// Delete even if the workspace has unsaved changes.
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, clap::Args)]
pub struct ProjectDeleteArgs {
    #[arg(value_name = "PROJECT_ID")]
    pub project_id: String,

    /// Also delete all workspaces belonging to this project.
    #[arg(long = "delete-workspaces")]
    pub delete_workspaces: bool,

    /// Show child workspaces and retention risks without deleting anything.
    #[arg(long)]
    pub dry_run: bool,

    /// Require the exact membership and contents reviewed by --dry-run.
    #[arg(
        long,
        requires = "delete_workspaces",
        conflicts_with = "dry_run",
        value_name = "PREVIEW"
    )]
    pub confirm: Option<String>,

    /// Delete workspaces even if they have unsaved changes.
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, clap::Args)]
pub struct ProjectCreateArgs {
    #[arg(value_name = "NAME")]
    pub name: String,

    #[arg(long, value_name = "DIR")]
    pub root: Option<PathBuf>,

    #[arg(long, value_name = "TEXT")]
    pub description: Option<String>,

    #[arg(long = "no-default-ws")]
    pub no_default_ws: bool,
}

#[derive(Debug, clap::Args)]
pub struct ProjectShowArgs {
    #[arg(value_name = "PROJECT_ID")]
    pub project_id: String,
}

#[derive(Debug, clap::Args)]
pub struct ProjectAddRepoArgs {
    #[arg(value_name = "PROJECT_ID")]
    pub project_id: String,

    #[arg(long, value_name = "REL")]
    pub rel: Option<String>,

    #[arg(long, value_name = "PATH")]
    pub origin: Option<PathBuf>,

    #[arg(long = "url", value_name = "URL")]
    pub url: Option<String>,

    #[arg(long = "ref", value_name = "REV")]
    pub rev: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct RepoArgs {
    #[command(subcommand)]
    pub command: RepoCommand,
}

#[derive(Debug, Subcommand)]
pub enum RepoCommand {
    /// Bind a repository to a workspace (clones committed `rev`/`HEAD`, or live tree with `--include-local`).
    Add(RepoAddArgs),
}

#[derive(Debug, clap::Args)]
pub struct RepoAddArgs {
    #[arg(long, value_name = "ID")]
    pub ws: String,

    #[arg(long, value_name = "REL")]
    pub rel: Option<String>,

    #[arg(long, value_name = "PATH")]
    pub origin: Option<PathBuf>,

    #[arg(long = "url", value_name = "URL")]
    pub url: Option<String>,

    #[arg(long = "ref", value_name = "REV")]
    pub rev: Option<String>,

    #[arg(long = "include-local")]
    pub include_local: bool,
}

#[derive(Debug, clap::Args)]
pub struct EnvArgs {
    #[command(subcommand)]
    pub command: EnvCommand,
}

#[derive(Debug, Subcommand)]
pub enum EnvCommand {
    /// Build (or reuse) a dependency env base.
    Build(EnvBuildArgs),
    /// List known env bases.
    List,
    /// Garbage-collect unreferenced env bases.
    Gc(EnvGcArgs),
}

#[derive(Debug, clap::Args)]
pub struct EnvBuildArgs {
    /// Repository directory from which lockfile and default source are auto-detected.
    #[arg(long, value_name = "REPO")]
    pub dir: Option<PathBuf>,

    /// Dependency ecosystem kind (e.g. pnpm, npm, uv, poetry).
    #[arg(long)]
    pub kind: Option<String>,

    /// Explicit lockfile path.
    #[arg(long, value_name = "PATH")]
    pub lockfile: Option<PathBuf>,

    /// Dependency directory to clone (defaults to `<repo>/<mount_relpath>`).
    #[arg(long, value_name = "DIR")]
    pub source: Option<PathBuf>,

    /// Relative mount path inside workspaces (e.g. `node_modules` or `.venv`).
    #[arg(long, value_name = "RELPATH")]
    pub mount: Option<String>,

    /// Custom cache key to hash instead of the lockfile bytes.
    #[arg(long = "key", value_name = "KEY")]
    pub custom_key: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct EnvGcArgs {
    /// Actually perform deletion (default is dry-run).
    #[arg(long)]
    pub apply: bool,
}

#[derive(Debug, clap::Args)]
pub struct RunArgs {
    /// Target workspace ID.
    #[arg(long, value_name = "ID")]
    pub ws: String,

    /// Agent sandbox profile: codex, claude, antigravity, or generic.
    #[arg(long, default_value = "generic", value_name = "codex|claude|antigravity|generic")]
    pub profile: String,

    /// Isolate HOME to `<ws>/.agent-home`.
    #[arg(long)]
    pub isolated_home: bool,

    /// Route Cargo target files to disposable, workspace-local storage outside snapshots.
    #[arg(long)]
    pub build_cache: bool,

    /// Additional path allowed to be written inside the sandbox (repeatable).
    #[arg(long = "allow-write", value_name = "PATH")]
    pub allow_write: Vec<PathBuf>,

    /// Command and arguments to execute (pass after `--`).
    #[arg(last = true, required = true, value_name = "CMD...")]
    pub command: Vec<String>,
}

#[derive(Args, Debug)]
pub struct QuickAgentArgs {
    /// Workspace ID or name (optional: auto-detects current or sole active workspace)
    #[arg(value_name = "WORKSPACE")]
    pub workspace: Option<String>,

    /// Explicit workspace ID or name
    #[arg(long = "ws", value_name = "ID_OR_NAME")]
    pub ws: Option<String>,

    /// Isolate HOME to `<ws>/.agent-home`
    #[arg(long)]
    pub isolated_home: bool,

    /// Route Cargo target files to disposable, workspace-local storage outside snapshots.
    #[arg(long)]
    pub build_cache: bool,

    /// Additional path allowed to be written inside the sandbox (repeatable)
    #[arg(long = "allow-write", value_name = "PATH")]
    pub allow_write: Vec<PathBuf>,

    /// Extra arguments passed to the agent binary after `--`
    #[arg(last = true)]
    pub args: Vec<String>,
}

#[derive(Debug, clap::Args)]
pub struct CheckpointArgs {
    #[arg(long, value_name = "ID")]
    pub ws: String,

    #[arg(short = 'm', long = "message", value_name = "NOTE")]
    pub message: String,
}

#[derive(Debug, clap::Args)]
pub struct RollbackArgs {
    #[arg(long, value_name = "ID")]
    pub ws: String,

    #[arg(
        long = "to",
        value_name = "SNAP_ID",
        required_unless_present = "history"
    )]
    pub to: Option<String>,

    /// Show what will be replaced, without saving or restoring anything.
    #[arg(long, conflicts_with_all = ["history", "confirm"])]
    pub dry_run: bool,

    /// Apply only the exact preview previously reviewed.
    #[arg(long, value_name = "PREVIEW", conflicts_with = "history")]
    pub confirm: Option<String>,

    /// List rollback receipts and their recovery checkpoints.
    #[arg(long, conflicts_with = "to")]
    pub history: bool,
}

#[derive(Debug, clap::Args)]
pub struct ForkArgs {
    #[arg(long, value_name = "SNAP_ID")]
    pub from: String,

    #[arg(long)]
    pub name: Option<String>,

    #[arg(long = "label", value_name = "K=V")]
    pub labels: Vec<String>,
}

#[derive(Debug, clap::Args)]
pub struct DiffArgs {
    #[arg(long, value_name = "ID")]
    pub ws: String,

    #[arg(long, value_name = "SNAP_ID")]
    pub from: Option<String>,

    #[arg(long, value_name = "SNAP_OR_LIVE")]
    pub to: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct PublishArgs {
    #[arg(long, value_name = "ID")]
    pub ws: String,

    /// Relative deliverable path resolved from `<ws>/work/artifacts/` first (legacy `<ws>/outputs/` fallback); `artifacts/<sub>` is also accepted.
    #[arg(value_name = "PATH")]
    pub path: String,

    #[arg(long, value_name = "TITLE")]
    pub title: String,

    #[arg(long, value_name = "doc|code|data|media|other")]
    pub kind: Option<String>,

    #[arg(long, value_name = "TEXT")]
    pub summary: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct ViewArgs {
    #[command(subcommand)]
    pub command: ViewCommand,
}

#[derive(Debug, Subcommand)]
pub enum ViewCommand {
    /// Materialize an external read-only code view of the workspace at `<home>/views/<ws_id>-code/`.
    Code(ViewCodeArgs),
}

#[derive(Debug, clap::Args)]
pub struct ViewCodeArgs {
    /// Target workspace ID (mutually exclusive with --delivery).
    #[arg(long, value_name = "ID")]
    pub ws: Option<String>,

    /// Frozen delivery ID (mutually exclusive with --ws).
    #[arg(long, value_name = "DELIVERY_ID")]
    pub delivery: Option<String>,

    /// Reveal the materialized read-only code directory in Finder (`open`).
    #[arg(long)]
    pub open: bool,
}

#[derive(Debug, clap::Args)]
pub struct ApplyArgs {
    /// Mutable workspace ID (preview with --dry-run or export with --patch only).
    #[arg(long, value_name = "ID", conflicts_with = "delivery")]
    pub ws: Option<String>,

    /// Frozen delivery ID (preview with --dry-run, execute with --confirm).
    #[arg(long, value_name = "DELIVERY_ID")]
    pub delivery: Option<String>,

    #[arg(long, conflicts_with = "confirm")]
    pub dry_run: bool,

    /// Confirm and execute a frozen delivery plan ID (requires --delivery).
    #[arg(long, value_name = "PLAN_ID", requires = "delivery")]
    pub confirm: Option<String>,

    #[arg(long, value_name = "NAME")]
    pub branch: Option<String>,

    #[arg(long, value_name = "DIR")]
    pub target: Option<PathBuf>,

    #[arg(long, value_name = "MSG")]
    pub commit_message: Option<String>,

    /// Export a patch from a single root Git workspace, without updating refs.
    #[arg(long, value_name = "FILE", requires = "ws", conflicts_with_all = ["target", "delivery", "confirm"])]
    pub patch: Option<PathBuf>,

    #[arg(long)]
    pub allow_dirty: bool,

    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, clap::Args)]
pub struct DeliveryArgs {
    #[command(subcommand)]
    pub command: DeliveryCommand,
}

#[derive(Debug, Subcommand)]
pub enum DeliveryCommand {
    /// Freeze a checkpoint, repo candidate bundles, and published artifact versions into an immutable delivery.
    Create(DeliveryCreateArgs),
    /// List immutable deliveries (optionally filtered by workspace).
    List(DeliveryListArgs),
    /// Show an immutable delivery's frozen repos, artifacts, and apply plans.
    Show(DeliveryShowArgs),
    /// Revoke an unapplied delivery and invalidate its previews. Keep its checkpoint and history.
    Revoke {
        #[arg(value_name = "DELIVERY_ID")]
        delivery_id: String,
        /// Require the delivery to belong to this workspace.
        #[arg(long, value_name = "WORKSPACE_ID")]
        ws: Option<String>,
    },
}

#[derive(Debug, clap::Args)]
pub struct DeliveryCreateArgs {
    #[arg(long, value_name = "ID")]
    pub ws: String,

    #[arg(long, value_name = "TITLE")]
    pub title: String,

    #[arg(long, value_name = "SUMMARY")]
    pub summary: Option<String>,

    #[arg(long = "evidence", value_name = "EVIDENCE")]
    pub evidence: Vec<String>,

    #[arg(long = "commit-message", value_name = "MSG")]
    pub commit_message: Option<String>,

    #[arg(long, value_name = "BRANCH")]
    pub branch: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct DeliveryListArgs {
    #[arg(long, value_name = "ID")]
    pub ws: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct DeliveryShowArgs {
    #[arg(value_name = "DELIVERY_ID")]
    pub delivery_id: String,
}

#[derive(Debug, clap::Args)]
pub struct UiArgs {
    #[arg(long, default_value_t = crate::cli::DEFAULT_UI_PORT)]
    pub port: u16,

    #[arg(long, value_name = "TOK")]
    pub token: Option<String>,

    #[arg(long)]
    pub open: bool,
}

#[derive(Debug, clap::Args)]
pub struct AuthArgs {
    #[command(subcommand)]
    pub command: AuthCommand,
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Show whether a local UI username/password account is configured.
    Status,
    /// Set or update the local UI username and password (rotates all sessions).
    SetPassword {
        #[arg(long, value_name = "NAME")]
        username: Option<String>,
        #[arg(long, value_name = "PW")]
        password: Option<String>,
    },
    /// Delete stored local UI credentials so a new password can be set on the login screen.
    Reset,
}

#[derive(Debug, clap::Args)]
pub struct StatusArgs {
    /// List workspace metadata without scanning files or computing disk usage.
    #[arg(long, conflicts_with = "ws")]
    pub quick: bool,
    #[arg(long, value_name = "ID")]
    pub ws: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct ContextArgs {
    /// Target workspace ID (optional inside a managed `afs run` session, which pins its own workspace).
    #[arg(long, value_name = "ID")]
    pub ws: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct DehydrateArgs {
    #[arg(long, value_name = "ID")]
    pub ws: String,
}

#[derive(Debug, clap::Args)]
pub struct RehydrateArgs {
    #[arg(long, value_name = "ID")]
    pub ws: String,
}

#[derive(Debug, clap::Args)]
pub struct GcArgs {
    #[arg(long)]
    pub apply: bool,

    #[arg(long)]
    pub include_env: bool,
}

#[derive(Debug, Subcommand)]
pub enum AssetCommand {
    /// Import a self-contained folder or file once into a project.
    Import {
        #[arg(long)] project: String,
        source: PathBuf,
        #[arg(long)] name: Option<String>,
    },
    /// List the library of a project or mounts of a workspace.
    List {
        #[arg(long, required_unless_present = "ws", conflicts_with = "ws")] project: Option<String>,
        #[arg(long, required_unless_present = "project")] ws: Option<String>,
    },
    /// Edit the catalog title only. The mount name and all references are unchanged.
    #[command(visible_alias = "rename")]
    SetDisplayName {
        #[arg(long)] project: String,
        asset_id: String,
        /// Human-readable title. Use --reset to show the original name again.
        #[arg(long, required_unless_present = "reset", conflicts_with = "reset")]
        display_name: Option<String>,
        #[arg(long)] reset: bool,
        /// Refuse an edit based on a stale display name.
        #[arg(long)] if_current: Option<String>,
    },
    /// Mount under inputs/<asset name> in one active workspace.
    Mount {
        #[arg(long)] ws: String,
        asset_id: String,
    },
    /// Remove only the workspace link, preserving history.
    Unmount {
        #[arg(long)] ws: String,
        asset_id: String,
    },
    /// Explicitly read and verify every byte against the original digest.
    Verify {
        #[arg(long)] project: String,
        asset_id: String,
        /// After an offline restore at the original path, accept a new file identity only on full digest match.
        #[arg(long)] rebind: bool,
    },
    /// Permanently remove an unreferenced library copy.
    #[command(visible_alias = "rm")]
    Remove {
        #[arg(long)] project: String,
        asset_id: String,
        #[arg(long)] confirm: bool,
    },
}
