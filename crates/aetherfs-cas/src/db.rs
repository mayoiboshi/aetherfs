use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::CasError;

/// Latest supported SQLite metadata schema.
pub const CURRENT_SCHEMA_VERSION: i32 = 7;

fn default_json_array() -> String {
    "[]".to_string()
}

pub(crate) fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BlobRecord {
    pub hash: String,
    pub logical_bytes: i64,
    pub allocated_bytes: i64,
    pub compressed: bool,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EnvBaseRecord {
    pub env_id: String,
    pub kind: String,
    pub lockfile_hash: String,
    pub mount_relpath: String,
    pub source_lockfile: Option<String>,
    pub logical_bytes: i64,
    pub allocated_bytes: i64,
    pub file_count: i64,
    pub created_at: String,
    pub last_used_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GitBaseRecord {
    pub base_key: String,
    pub origin_path: String,
    pub commit_oid: String,
    pub logical_bytes: i64,
    pub allocated_bytes: i64,
    pub created_at: String,
    pub last_used_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRecord {
    pub ws_id: String,
    pub name: String,
    pub mode: String,  // 'git' | 'generic'
    pub state: String, // 'active' | 'dehydrated' | 'removed'
    pub origin_path: String,
    pub origin_git_dir: Option<String>,
    pub base_commit: Option<String>,
    pub current_branch: Option<String>,
    pub head_snapshot_id: Option<String>,
    pub env_id: Option<String>,
    pub labels_json: String,
    pub created_at: String,
    pub updated_at: String,
    pub ttl_days: Option<i64>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub include_local: bool,
    #[serde(default = "default_json_array")]
    pub inherited_changes_json: String,
}


#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SchemaMigrationRecord {
    pub version: i32,
    pub name: String,
    pub applied_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ProjectRecord {
    pub project_id: String,
    pub name: String,
    pub root_path: Option<String>,
    pub description: String,
    pub default_ws_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ProjectRepoRecord {
    pub project_id: String,
    pub rel_path: String,
    pub origin_path: String,
    pub default_ref: String,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRepoRecord {
    pub ws_id: String,
    pub rel_path: String,
    pub origin_path: String,
    pub origin_git_dir: Option<String>,
    pub base_commit: String,
    pub base_ref: Option<String>,
    pub inherited_local: bool,
    pub env_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Serialize, Deserialize)]
struct SnapshotBinding {
    mode: String,
    origin_path: String,
    origin_git_dir: Option<String>,
    base_commit: Option<String>,
    current_branch: Option<String>,
    env_id: Option<String>,
    include_local: bool,
    inherited_changes_json: String,
    repos: Vec<WorkspaceRepoRecord>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ArtifactVersionRecord {
    pub version_id: String,
    pub ws_id: String,
    pub rel_path: String,
    pub version_num: i64,
    pub title: String,
    pub kind: String,
    pub summary: String,
    pub blob_hash: String,
    pub size_bytes: i64,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DeliveryRecord {
    pub delivery_id: String,
    pub ws_id: String,
    pub snapshot_id: String,
    pub title: String,
    pub summary: String,
    pub evidence_json: String,
    pub status: String,
    pub created_at: String,
}

impl DeliveryRecord {
    // Schema 5 reserves "superseded" for a retired, retained delivery.
    pub fn is_revoked(&self) -> bool {
        self.status == "superseded"
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DeliveryRepoRecord {
    pub delivery_id: String,
    pub rel_path: String,
    pub origin_path: String,
    pub base_commit: String,
    pub head_commit: String,
    pub candidate_commit: String,
    pub candidate_bundle_path: String,
    pub had_uncommitted: bool,
    pub commits_ahead: i64,
    pub changed_files_json: String,
    pub target_branch: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DeliveryArtifactRecord {
    pub delivery_id: String,
    pub version_id: String,
    pub rel_path: String,
    pub blob_hash: String,
    pub title: String,
    pub kind: String,
    pub summary: String,
    pub size_bytes: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ApplyPlanRecord {
    pub plan_id: String,
    pub delivery_id: String,
    pub ws_id: String,
    pub mode: String,
    pub target_branch: Option<String>,
    pub target_dir: Option<String>,
    pub plan_json: String,
    pub status: String,
    pub idempotency_key: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SnapshotRecord {
    pub snap_id: String,
    pub ws_id: String,
    pub parent_snap_id: Option<String>,
    pub message: Option<String>,
    pub file_count: i64,
    pub total_logical_bytes: i64,
    pub created_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub snap_id: String,
    pub scope: String, // 'work' | 'outputs'
    pub rel_path: String,
    pub kind: String,  // 'file' | 'symlink' | 'dir'
    pub blob_hash: Option<String>,
    pub symlink_target: Option<String>,
    pub mode: i64,
    pub size_bytes: i64,
    pub mtime_secs: i64,
    pub mtime_nanos: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ArtifactRecord {
    pub artifact_id: String,
    pub ws_id: String,
    pub rel_path: String,
    pub title: Option<String>,
    pub kind: String, // 'doc' | 'code' | 'data' | 'media' | 'other'
    pub summary: Option<String>,
    pub blob_hash: Option<String>,
    pub size_bytes: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ApplyEventRecord {
    pub event_id: String,
    pub ws_id: String,
    pub kind: String,
    pub target: Option<String>,
    pub summary: Option<String>,
    pub dry_run: bool,
    pub created_at: String,
}


const V2_TABLES_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS projects (
    project_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_path TEXT,
    description TEXT NOT NULL DEFAULT '',
    default_ws_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project_repos (
    project_id TEXT NOT NULL REFERENCES projects(project_id) ON DELETE CASCADE,
    rel_path TEXT NOT NULL,
    origin_path TEXT NOT NULL,
    default_ref TEXT NOT NULL DEFAULT 'HEAD',
    created_at TEXT NOT NULL,
    PRIMARY KEY(project_id, rel_path)
);

CREATE TABLE IF NOT EXISTS workspace_repos (
    ws_id TEXT NOT NULL REFERENCES workspaces(ws_id) ON DELETE CASCADE,
    rel_path TEXT NOT NULL,
    origin_path TEXT NOT NULL,
    origin_git_dir TEXT,
    base_commit TEXT NOT NULL,
    base_ref TEXT,
    inherited_local INTEGER NOT NULL DEFAULT 0,
    env_id TEXT REFERENCES env_bases(env_id),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(ws_id, rel_path)
);

CREATE TABLE IF NOT EXISTS artifact_versions (
    version_id TEXT PRIMARY KEY,
    ws_id TEXT NOT NULL REFERENCES workspaces(ws_id) ON DELETE CASCADE,
    rel_path TEXT NOT NULL,
    version_num INTEGER NOT NULL,
    title TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('doc','code','data','media','other')),
    summary TEXT NOT NULL DEFAULT '',
    blob_hash TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(ws_id, rel_path, version_num)
);

CREATE TABLE IF NOT EXISTS deliveries (
    delivery_id TEXT PRIMARY KEY,
    ws_id TEXT NOT NULL REFERENCES workspaces(ws_id) ON DELETE CASCADE,
    snapshot_id TEXT NOT NULL REFERENCES snapshots(snap_id),
    title TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    evidence_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL CHECK(status IN ('frozen','applied','superseded')),
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS delivery_repos (
    delivery_id TEXT NOT NULL REFERENCES deliveries(delivery_id) ON DELETE CASCADE,
    rel_path TEXT NOT NULL,
    origin_path TEXT NOT NULL,
    base_commit TEXT NOT NULL,
    head_commit TEXT NOT NULL,
    candidate_commit TEXT NOT NULL,
    candidate_bundle_path TEXT NOT NULL,
    had_uncommitted INTEGER NOT NULL DEFAULT 0,
    commits_ahead INTEGER NOT NULL DEFAULT 0,
    changed_files_json TEXT NOT NULL DEFAULT '[]',
    target_branch TEXT NOT NULL,
    PRIMARY KEY(delivery_id, rel_path)
);

CREATE TABLE IF NOT EXISTS delivery_artifacts (
    delivery_id TEXT NOT NULL REFERENCES deliveries(delivery_id) ON DELETE CASCADE,
    version_id TEXT NOT NULL REFERENCES artifact_versions(version_id),
    rel_path TEXT NOT NULL,
    blob_hash TEXT NOT NULL,
    title TEXT NOT NULL,
    kind TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    size_bytes INTEGER NOT NULL,
    PRIMARY KEY(delivery_id, rel_path)
);

CREATE TABLE IF NOT EXISTS apply_plans (
    plan_id TEXT PRIMARY KEY,
    delivery_id TEXT NOT NULL REFERENCES deliveries(delivery_id) ON DELETE CASCADE,
    ws_id TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('git','directory')),
    target_branch TEXT,
    target_dir TEXT,
    plan_json TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('planned','applying','applied','compensated','failed')),
    idempotency_key TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#;

const V2_INDEXES_SQL: &str = r#"
CREATE INDEX IF NOT EXISTS idx_workspaces_project ON workspaces(project_id);
CREATE INDEX IF NOT EXISTS idx_workspace_repos_ws ON workspace_repos(ws_id);
CREATE INDEX IF NOT EXISTS idx_artifact_versions_ws_path ON artifact_versions(ws_id, rel_path);
CREATE INDEX IF NOT EXISTS idx_artifact_versions_blob ON artifact_versions(blob_hash);
CREATE INDEX IF NOT EXISTS idx_deliveries_ws ON deliveries(ws_id);
CREATE INDEX IF NOT EXISTS idx_delivery_artifacts_blob ON delivery_artifacts(blob_hash);
CREATE INDEX IF NOT EXISTS idx_apply_plans_delivery ON apply_plans(delivery_id);
"#;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS blobs (
    hash TEXT PRIMARY KEY,
    logical_bytes INTEGER NOT NULL,
    allocated_bytes INTEGER NOT NULL,
    compressed INTEGER NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS env_bases (
    env_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    lockfile_hash TEXT NOT NULL,
    mount_relpath TEXT NOT NULL,
    source_lockfile TEXT,
    logical_bytes INTEGER NOT NULL,
    allocated_bytes INTEGER NOT NULL,
    file_count INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    last_used_at TEXT NOT NULL,
    UNIQUE(kind, lockfile_hash, mount_relpath)
);

CREATE TABLE IF NOT EXISTS git_bases (
    base_key TEXT PRIMARY KEY,
    origin_path TEXT NOT NULL,
    commit_oid TEXT NOT NULL,
    logical_bytes INTEGER NOT NULL,
    allocated_bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    last_used_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workspaces (
    ws_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    mode TEXT NOT NULL CHECK(mode IN ('git', 'generic')),
    state TEXT NOT NULL CHECK(state IN ('active', 'dehydrated', 'removed')),
    origin_path TEXT NOT NULL,
    origin_git_dir TEXT,
    base_commit TEXT,
    current_branch TEXT,
    head_snapshot_id TEXT,
    env_id TEXT,
    labels_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    ttl_days INTEGER
);
CREATE INDEX IF NOT EXISTS idx_workspaces_state ON workspaces(state);

CREATE TABLE IF NOT EXISTS snapshots (
    snap_id TEXT PRIMARY KEY,
    ws_id TEXT NOT NULL,
    parent_snap_id TEXT,
    message TEXT,
    file_count INTEGER NOT NULL,
    total_logical_bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_snapshots_ws_id ON snapshots(ws_id);

CREATE TABLE IF NOT EXISTS snapshot_entries (
    snap_id TEXT NOT NULL,
    scope TEXT NOT NULL CHECK(scope IN ('work', 'outputs')),
    rel_path TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('file', 'symlink', 'dir')),
    blob_hash TEXT,
    symlink_target TEXT,
    mode INTEGER NOT NULL,
    size_bytes INTEGER NOT NULL,
    mtime_secs INTEGER NOT NULL,
    mtime_nanos INTEGER NOT NULL,
    PRIMARY KEY(snap_id, scope, rel_path)
);
CREATE INDEX IF NOT EXISTS idx_snapshot_entries_blob ON snapshot_entries(blob_hash);

CREATE TABLE IF NOT EXISTS snapshot_git (
    snap_id TEXT PRIMARY KEY REFERENCES snapshots(snap_id) ON DELETE CASCADE,
    manifest TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS artifacts (
    artifact_id TEXT PRIMARY KEY,
    ws_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    title TEXT,
    kind TEXT NOT NULL CHECK(kind IN ('doc', 'code', 'data', 'media', 'other')),
    summary TEXT,
    blob_hash TEXT,
    size_bytes INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(ws_id, rel_path)
);
CREATE INDEX IF NOT EXISTS idx_artifacts_blob ON artifacts(blob_hash);

CREATE TABLE IF NOT EXISTS apply_events (
    event_id TEXT PRIMARY KEY,
    ws_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    target TEXT,
    summary TEXT,
    dry_run INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_apply_events_ws_id ON apply_events(ws_id);
"#;

/// SQLite metadata store with WAL journaling and foreign key enforcement.
pub struct MetaDb {
    conn: Connection,
    session: Option<String>,
}

impl std::fmt::Debug for MetaDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetaDb").finish_non_exhaustive()
    }
}

impl MetaDb {
    /// A version probe must also work for older/newer metadata, without a migration.
    pub fn probe_version(path: &Path) -> Result<i32, CasError> {
        use rusqlite::OpenFlags;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(2))?;
        Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    /// Only for a quiescent, exclusively leased offline backup. SQLite must
    /// neither migrate the source nor create WAL sidecars while measuring it.
    pub fn offline_registry(path: &Path) -> Result<Self, CasError> {
        use rusqlite::OpenFlags;
        let dir = path
            .parent()
            .ok_or_else(|| CasError::InvalidInput("Missing registry directory".into()))?;
        for name in ["meta.db-journal", "meta.db-wal", "meta.db-shm"] {
            match dir.join(name).symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Ok(m) if m.is_file() && m.len() == 0 => (),
                _ => {
                    return Err(CasError::InvalidInput(
                        "Close all clients and checkpoint the WAL before offline backup".into(),
                    ));
                }
            }
        }
        if !path.is_absolute() || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err(CasError::InvalidInput(
                "Expected an existing regular registry".into(),
            ));
        }
        let escaped: String = path
            .as_os_str()
            .as_encoded_bytes()
            .iter()
            .map(|b| format!("%{b:02x}"))
            .collect();
        let conn = Connection::open_with_flags(
            format!("file:{escaped}?mode=ro&immutable=1"),
            OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let db = Self {
            conn,
            session: None,
        };
        if !(5..=CURRENT_SCHEMA_VERSION).contains(&db.schema_version()?)
            || db
                .conn
                .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))?
                != "ok"
            || db.conn.prepare("PRAGMA foreign_key_check")?.exists([])?
        {
            return Err(CasError::InvalidInput(
                "Unsupported or inconsistent offline registry".into(),
            ));
        }
        Ok(db)
    }

    /// Read the existing registry without creating a database or migrating it.
    pub fn open_read_only(path: &Path) -> Result<Self, CasError> {
        use rusqlite::OpenFlags;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(2))?;
        let db = Self { conn, session: None };
        let version = db.schema_version()?;
        if version != CURRENT_SCHEMA_VERSION {
            return Err(CasError::InvalidInput(format!(
                "workspace registry schema {version} differs from {CURRENT_SCHEMA_VERSION}; use the matching afs version"
            )));
        }
        Ok(db)
    }

    /// Opens (creating if necessary) a SQLite database at `path`, applying migrations up to
    /// `CURRENT_SCHEMA_VERSION` and backing up non-empty older databases via `VACUUM INTO`.
    pub fn open(path: &Path) -> Result<Self, CasError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| CasError::io(parent, e))?;
            }
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(30_000))?;
        let mut db = Self { conn, session: None };

        let user_version: i32 = db
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Self::check_supported_schema(user_version)?;
        let table_count: i64 = db.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )?;

        if user_version < CURRENT_SCHEMA_VERSION && (user_version > 0 || table_count > 0) {
            let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
            let backups_dir = parent.join("backups");
            std::fs::create_dir_all(&backups_dir).map_err(|e| CasError::io(&backups_dir, e))?;
            let ts = Utc::now().format("%Y%m%dT%H%M%S%9fZ");
            let backup_path = backups_dir.join(format!("meta-v{user_version}-{ts}-{}.db", std::process::id()));
            db.backup_to(&backup_path)?;
        }

        db.run_migrations()?;
        Ok(db)
    }

    /// Opens an isolated in-memory metadata database at the latest schema version.
    pub fn open_in_memory() -> Result<Self, CasError> {
        let conn = Connection::open_in_memory()?;
        let mut db = Self { conn, session: None };
        db.run_migrations()?;
        Ok(db)
    }

    fn base_pragmas(&self) -> Result<(), CasError> {
        // Long busy timeout ensures concurrent `afs` processes serialize short write transactions.
        self.conn.busy_timeout(Duration::from_millis(5_000))?;
        self.conn.pragma_update(None, "foreign_keys", "ON")?;
        let current_mode: String =
            self.conn
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        if !current_mode.eq_ignore_ascii_case("wal") {
            let _mode: String =
                self.conn
                    .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        }
        self.conn.pragma_update(None, "synchronous", "FULL")?;
        Ok(())
    }

    fn check_supported_schema(version: i32) -> Result<(), CasError> {
        if !(0..=CURRENT_SCHEMA_VERSION).contains(&version) {
            return Err(CasError::InvalidInput(format!(
                "unsupported metadata schema {version} (supported through {CURRENT_SCHEMA_VERSION}); use a matching afs binary"
            )));
        }
        Ok(())
    }

    fn run_migrations(&mut self) -> Result<(), CasError> {
        self.base_pragmas()?;

        // Fast path: already migrated databases perform NO write transaction at all (zero lock contention).
        let current_ver: i32 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Self::check_supported_schema(current_ver)?;
        if current_ver == CURRENT_SCHEMA_VERSION {
            return Ok(());
        }

        // BEGIN IMMEDIATE acquires the write lock up front via SQLite's busy handler (no deferred
        // read->write lock upgrade deadlock returning immediate SQLITE_BUSY).
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::run_migrations_in_tx(&tx)?;
        tx.commit()?;
        Ok(())
    }

    fn run_migrations_in_tx(tx: &rusqlite::Transaction<'_>) -> Result<(), CasError> {
        // Re-read user_version under the write lock (double-check after waiting).
        let user_version: i32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        Self::check_supported_schema(user_version)?;
        if user_version == CURRENT_SCHEMA_VERSION {
            return Ok(());
        }

        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (\
                version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at TEXT NOT NULL\
             )",
        )?;
        tx.execute_batch(SCHEMA_SQL)?;

        if user_version < 1 {
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version, name, applied_at) VALUES (1, 'base_v1_schema', ?1)",
                params![now_rfc3339()],
            )?;
        }
        if user_version < 2 {
            Self::migrate_v1_to_v2(tx)?;
            tx.execute(
                "INSERT OR REPLACE INTO schema_migrations (version, name, applied_at) VALUES (2, 'v2_projects_deliveries_plans', ?1)",
                params![now_rfc3339()],
            )?;
        }
        if user_version < 3 {
            // No backfill: names alone cannot establish ownership of an existing directory.
            tx.execute_batch(
                "CREATE TABLE workspace_scratch (
                    ws_id TEXT PRIMARY KEY REFERENCES workspaces(ws_id) ON DELETE CASCADE,
                    identity TEXT NOT NULL
                );
                CREATE TABLE snapshot_scratch (
                    snap_id TEXT PRIMARY KEY REFERENCES snapshots(snap_id) ON DELETE CASCADE,
                    managed INTEGER NOT NULL CHECK(managed IN (0,1))
                );
                CREATE TABLE rollback_commits (
                    ws_id TEXT PRIMARY KEY REFERENCES workspaces(ws_id) ON DELETE CASCADE,
                    op_id TEXT NOT NULL
                );",
            )?;
            tx.execute(
                "INSERT INTO schema_migrations (version, name, applied_at) VALUES (3, 'v3_scratch_and_rollback', ?1)",
                params![now_rfc3339()],
            )?;
        }
        if user_version < 4 {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS import_manifests (
                    digest TEXT PRIMARY KEY, files TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS workspace_baselines (
                    ws_id TEXT PRIMARY KEY REFERENCES workspaces(ws_id) ON DELETE CASCADE,
                    digest TEXT NOT NULL REFERENCES import_manifests(digest), managed_artifacts INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_workspace_import ON workspace_baselines(digest);
                CREATE TRIGGER IF NOT EXISTS release_import AFTER DELETE ON workspace_baselines
                BEGIN
                    DELETE FROM import_manifests WHERE digest=OLD.digest AND NOT EXISTS
                        (SELECT 1 FROM workspace_baselines WHERE digest=OLD.digest);
                END;
                CREATE TABLE IF NOT EXISTS operation_origins (
                    ws_id TEXT NOT NULL REFERENCES workspaces(ws_id) ON DELETE CASCADE,
                    object_id TEXT NOT NULL, session_id TEXT,
                    PRIMARY KEY (ws_id,object_id)
                ) WITHOUT ROWID;
                CREATE TABLE IF NOT EXISTS delivery_reviews (
                    delivery_id TEXT PRIMARY KEY REFERENCES deliveries(delivery_id) ON DELETE CASCADE,
                    review TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS deletion_commits (
                    op_id TEXT PRIMARY KEY, ws_id TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS snapshot_bindings (
                    snap_id TEXT PRIMARY KEY REFERENCES snapshots(snap_id) ON DELETE CASCADE,
                    binding TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS snapshot_aliases (
                    snap_id TEXT PRIMARY KEY REFERENCES snapshots(snap_id) ON DELETE CASCADE,
                    owner TEXT NOT NULL REFERENCES snapshots(snap_id) ON DELETE RESTRICT,
                    CHECK (snap_id != owner)
                );
                CREATE INDEX IF NOT EXISTS idx_alias_owner ON snapshot_aliases(owner);
                CREATE TABLE IF NOT EXISTS env_manifests (
                    env_id TEXT NOT NULL REFERENCES env_bases(env_id) ON DELETE CASCADE,
                    path TEXT NOT NULL, signature TEXT NOT NULL,
                    PRIMARY KEY(env_id, path)
                ) WITHOUT ROWID;"
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version, name, applied_at)
                 VALUES (4, 'v4_baselines_and_manifests', ?1)",
                [now_rfc3339()],
            )?;
        }
        if user_version < 5 {
            tx.execute_batch(crate::assets::SCHEMA)?;
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version,name,applied_at)
                 VALUES (5,'v5_project_assets',?1)", [now_rfc3339()],
            )?;
        }
        if user_version < 6 {
            tx.execute_batch(crate::project_deletion::SCHEMA)?;
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version,name,applied_at)
                 VALUES (6,'v6_project_deletion_batches',?1)",
                [now_rfc3339()],
            )?;
        }
        if user_version < 7 {
            // New identity strings cannot be interpreted by older readers.
            // Keep existing rows untouched until the host confirms a verified
            // migration. Opening the database must never scan the library.
            tx.execute(
                "INSERT OR IGNORE INTO schema_migrations (version,name,applied_at)
                 VALUES (7,'v7_persistent_file_identity',?1)",
                [now_rfc3339()],
            )?;
        }
        tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
        Ok(())
    }

    fn migrate_v1_to_v2(tx: &rusqlite::Transaction<'_>) -> Result<(), CasError> {
        tx.execute_batch(V2_TABLES_SQL)?;

        let mut existing_cols: std::collections::HashSet<String> = std::collections::HashSet::new();
        {
            let mut stmt = tx.prepare("PRAGMA table_info(workspaces)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            for c in rows {
                existing_cols.insert(c?);
            }
        }

        if !existing_cols.contains("project_id") {
            tx.execute_batch("ALTER TABLE workspaces ADD COLUMN project_id TEXT REFERENCES projects(project_id)")?;
        }
        if !existing_cols.contains("include_local") {
            tx.execute_batch("ALTER TABLE workspaces ADD COLUMN include_local INTEGER NOT NULL DEFAULT 0")?;
        }
        if !existing_cols.contains("inherited_changes_json") {
            tx.execute_batch("ALTER TABLE workspaces ADD COLUMN inherited_changes_json TEXT NOT NULL DEFAULT '[]'")?;
        }

        tx.execute_batch(V2_INDEXES_SQL)?;
        Ok(())
    }

    pub fn schema_version(&self) -> Result<i32, CasError> {
        Ok(self.conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    pub fn list_schema_migrations(&self) -> Result<Vec<SchemaMigrationRecord>, CasError> {
        let mut stmt = self
            .conn
            .prepare("SELECT version, name, applied_at FROM schema_migrations ORDER BY version")?;
        let rows = stmt.query_map([], |r| {
            Ok(SchemaMigrationRecord {
                version: r.get(0)?,
                name: r.get(1)?,
                applied_at: r.get(2)?,
            })
        })?;
        collect_rows(rows)
    }

    /// Backs up the database consistently into `dest` using SQLite `VACUUM INTO`.
    pub fn backup_to(&self, dest: &Path) -> Result<(), CasError> {
        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| CasError::io(parent, e))?;
            }
        }
        if dest.symlink_metadata().is_ok() {
            return Err(CasError::InvalidInput(format!("backup destination already exists: {}", dest.display())));
        }
        let dest_str = dest.to_string_lossy().to_string();
        self.conn.execute("VACUUM INTO ?1", params![dest_str])?;
        Ok(())
    }

    pub(crate) fn set_request_session(&mut self, session: &str) {
        self.session = Some(session.to_owned());
    }

    fn record_origin(&self, ws_id: &str, id: &str) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO operation_origins VALUES (?1,?2,?3)",
            params![ws_id, id, self.session],
        )?;
        Ok(())
    }

    /// Missing key = legacy/unknown, null = local host request. A session
    /// identifies the operation initiator only, never authorship of live files.
    pub fn operation_origins(
        &self,
        ws: &str,
    ) -> Result<std::collections::BTreeMap<String, Option<String>>, CasError> {
        let mut stmt = self
            .conn
            .prepare("SELECT object_id,session_id FROM operation_origins WHERE ws_id=?1")?;
        let rows = stmt.query_map([ws], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Exposes `unchecked_transaction` (takes `&self`) for multi-statement atomic mutations.
    pub fn unchecked_transaction(&self) -> Result<rusqlite::Transaction<'_>, CasError> {
        Ok(self.conn.unchecked_transaction()?)
    }

    pub fn write_transaction(&self) -> Result<rusqlite::Transaction<'_>, CasError> {
        Ok(rusqlite::Transaction::new_unchecked(
            &self.conn, rusqlite::TransactionBehavior::Immediate,
        )?)
    }

    pub fn snapshot_transaction(&self) -> Result<rusqlite::Transaction<'_>, CasError> {
        self.write_transaction()
    }

    pub fn insert_staged_blobs(
        &self,
        records: impl Iterator<Item = BlobRecord>,
    ) -> Result<(), CasError> {
        let mut stmt = self.conn.prepare(
            "INSERT INTO blobs (hash, logical_bytes, allocated_bytes, compressed, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(hash) DO NOTHING",
        )?;
        for row in records {
            stmt.execute(params![
                row.hash,
                row.logical_bytes,
                row.allocated_bytes,
                row.compressed,
                row.created_at
            ])?;
        }
        Ok(())
    }

    // ---- blobs ----

    pub fn insert_blob(&self, rec: &BlobRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO blobs (hash, logical_bytes, allocated_bytes, compressed, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(hash) DO UPDATE SET
                 logical_bytes = excluded.logical_bytes,
                 allocated_bytes = excluded.allocated_bytes,
                 compressed = excluded.compressed",
            params![rec.hash, rec.logical_bytes, rec.allocated_bytes, rec.compressed, rec.created_at],
        )?;
        Ok(())
    }

    pub fn get_blob(&self, hash: &str) -> Result<Option<BlobRecord>, CasError> {
        self.conn
            .query_row(
                "SELECT hash, logical_bytes, allocated_bytes, compressed, created_at FROM blobs WHERE hash = ?1",
                params![hash],
                row_to_blob,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_blobs(&self) -> Result<Vec<BlobRecord>, CasError> {
        let mut stmt = self
            .conn
            .prepare("SELECT hash, logical_bytes, allocated_bytes, compressed, created_at FROM blobs ORDER BY created_at, hash")?;
        let rows = stmt.query_map([], row_to_blob)?;
        collect_rows(rows)
    }

    pub fn delete_blob(&self, hash: &str) -> Result<bool, CasError> {
        Ok(self
            .conn
            .execute("DELETE FROM blobs WHERE hash = ?1", params![hash])?
            > 0)
    }

    // ---- env_bases ----

    pub(crate) fn env_signature(&self, id: &str, path: &str) -> Result<Option<String>, CasError> {
        Ok(self
            .conn
            .query_row(
                "SELECT signature FROM env_manifests WHERE env_id=?1 AND path=?2",
                [id, path],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(crate) fn seal_env(
        &self,
        rec: &EnvBaseRecord,
        fresh: bool,
        entries: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), CasError> {
        let tx = self.unchecked_transaction()?;
        if fresh {
            self.insert_env_base(rec)?;
        }
        {
            let mut stmt = tx.prepare("INSERT INTO env_manifests VALUES (?1,?2,?3)")?;
            for (path, signature) in entries {
                stmt.execute([&rec.env_id, path, signature])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn insert_env_base(&self, rec: &EnvBaseRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO env_bases (env_id, kind, lockfile_hash, mount_relpath, source_lockfile, logical_bytes, allocated_bytes, file_count, created_at, last_used_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                rec.env_id,
                rec.kind,
                rec.lockfile_hash,
                rec.mount_relpath,
                rec.source_lockfile,
                rec.logical_bytes,
                rec.allocated_bytes,
                rec.file_count,
                rec.created_at,
                rec.last_used_at
            ],
        )?;
        Ok(())
    }

    pub fn get_env_base(&self, env_id: &str) -> Result<Option<EnvBaseRecord>, CasError> {
        self.conn
            .query_row(
                "SELECT env_id, kind, lockfile_hash, mount_relpath, source_lockfile, logical_bytes, allocated_bytes, file_count, created_at, last_used_at FROM env_bases WHERE env_id = ?1",
                params![env_id],
                row_to_env_base,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn find_env_base_by_key(
        &self,
        kind: &str,
        lockfile_hash: &str,
        mount_relpath: &str,
    ) -> Result<Option<EnvBaseRecord>, CasError> {
        self.conn
            .query_row(
                "SELECT env_id, kind, lockfile_hash, mount_relpath, source_lockfile, logical_bytes, allocated_bytes, file_count, created_at, last_used_at
                 FROM env_bases WHERE kind = ?1 AND lockfile_hash = ?2 AND mount_relpath = ?3",
                params![kind, lockfile_hash, mount_relpath],
                row_to_env_base,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_env_bases(&self) -> Result<Vec<EnvBaseRecord>, CasError> {
        let mut stmt = self.conn.prepare(
            "SELECT env_id, kind, lockfile_hash, mount_relpath, source_lockfile, logical_bytes, allocated_bytes, file_count, created_at, last_used_at FROM env_bases ORDER BY created_at, env_id",
        )?;
        let rows = stmt.query_map([], row_to_env_base)?;
        collect_rows(rows)
    }

    pub fn touch_env_base(&self, env_id: &str, when: &str) -> Result<(), CasError> {
        self.conn.execute(
            "UPDATE env_bases SET last_used_at = ?2 WHERE env_id = ?1",
            params![env_id, when],
        )?;
        Ok(())
    }

    pub fn delete_env_base(&self, env_id: &str) -> Result<bool, CasError> {
        Ok(self
            .conn
            .execute("DELETE FROM env_bases WHERE env_id = ?1", params![env_id])?
            > 0)
    }

    // ---- git_bases ----

    pub fn insert_git_base(&self, rec: &GitBaseRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO git_bases (base_key, origin_path, commit_oid, logical_bytes, allocated_bytes, created_at, last_used_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(base_key) DO UPDATE SET
                 origin_path = excluded.origin_path,
                 commit_oid = excluded.commit_oid,
                 logical_bytes = excluded.logical_bytes,
                 allocated_bytes = excluded.allocated_bytes,
                 last_used_at = excluded.last_used_at",
            params![
                rec.base_key,
                rec.origin_path,
                rec.commit_oid,
                rec.logical_bytes,
                rec.allocated_bytes,
                rec.created_at,
                rec.last_used_at
            ],
        )?;
        Ok(())
    }

    pub fn get_git_base(&self, base_key: &str) -> Result<Option<GitBaseRecord>, CasError> {
        self.conn
            .query_row(
                "SELECT base_key, origin_path, commit_oid, logical_bytes, allocated_bytes, created_at, last_used_at FROM git_bases WHERE base_key = ?1",
                params![base_key],
                row_to_git_base,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_git_bases(&self) -> Result<Vec<GitBaseRecord>, CasError> {
        let mut stmt = self.conn.prepare(
            "SELECT base_key, origin_path, commit_oid, logical_bytes, allocated_bytes, created_at, last_used_at FROM git_bases ORDER BY created_at, base_key",
        )?;
        let rows = stmt.query_map([], row_to_git_base)?;
        collect_rows(rows)
    }

    pub fn touch_git_base(&self, base_key: &str, when: &str) -> Result<(), CasError> {
        self.conn.execute(
            "UPDATE git_bases SET last_used_at = ?2 WHERE base_key = ?1",
            params![base_key, when],
        )?;
        Ok(())
    }

    pub fn delete_git_base(&self, base_key: &str) -> Result<bool, CasError> {
        Ok(self
            .conn
            .execute("DELETE FROM git_bases WHERE base_key = ?1", params![base_key])?
            > 0)
    }

    // ---- workspaces ----

    pub fn insert_workspace(&self, rec: &WorkspaceRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO workspaces (ws_id, name, mode, state, origin_path, origin_git_dir, base_commit, current_branch, head_snapshot_id, env_id, labels_json, created_at, updated_at, ttl_days, project_id, include_local, inherited_changes_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                rec.ws_id,
                rec.name,
                rec.mode,
                rec.state,
                rec.origin_path,
                rec.origin_git_dir,
                rec.base_commit,
                rec.current_branch,
                rec.head_snapshot_id,
                rec.env_id,
                rec.labels_json,
                rec.created_at,
                rec.updated_at,
                rec.ttl_days,
                rec.project_id,
                rec.include_local,
                rec.inherited_changes_json
            ],
        )?;
        Ok(())
    }

    pub fn get_workspace(&self, ws_id: &str) -> Result<Option<WorkspaceRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{WORKSPACE_SELECT} WHERE ws_id = ?1"),
                params![ws_id],
                row_to_workspace,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_workspaces(&self) -> Result<Vec<WorkspaceRecord>, CasError> {
        self.query_workspaces(&format!("{WORKSPACE_SELECT} ORDER BY created_at, ws_id"), params![])
    }

    pub fn list_workspaces_by_state(&self, state: &str) -> Result<Vec<WorkspaceRecord>, CasError> {
        self.query_workspaces(
            &format!("{WORKSPACE_SELECT} WHERE state = ?1 ORDER BY created_at, ws_id"),
            params![state],
        )
    }

    fn query_workspaces(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<WorkspaceRecord>, CasError> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params, row_to_workspace)?;
        collect_rows(rows)
    }

    pub fn update_workspace(&self, rec: &WorkspaceRecord) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE workspaces SET
                name = ?2, mode = ?3, state = ?4, origin_path = ?5, origin_git_dir = ?6,
                base_commit = ?7, current_branch = ?8, head_snapshot_id = ?9, env_id = ?10,
                labels_json = ?11, updated_at = ?12, ttl_days = ?13,
                project_id = ?14, include_local = ?15, inherited_changes_json = ?16
             WHERE ws_id = ?1",
            params![
                rec.ws_id,
                rec.name,
                rec.mode,
                rec.state,
                rec.origin_path,
                rec.origin_git_dir,
                rec.base_commit,
                rec.current_branch,
                rec.head_snapshot_id,
                rec.env_id,
                rec.labels_json,
                rec.updated_at,
                rec.ttl_days,
                rec.project_id,
                rec.include_local,
                rec.inherited_changes_json
            ],
        )? > 0)
    }

    pub fn touch_workspace_head(
        &self,
        ws_id: &str,
        head_snapshot_id: Option<&str>,
        updated_at: &str,
    ) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE workspaces SET head_snapshot_id = ?2, updated_at = ?3 WHERE ws_id = ?1",
            params![ws_id, head_snapshot_id, updated_at],
        )? > 0)
    }

    pub fn managed_artifacts(&self, id: &str) -> Result<bool, CasError> {
        Ok(self
            .conn
            .query_row(
                "SELECT managed_artifacts FROM workspace_baselines WHERE ws_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(true))
    }

    pub fn save_workspace_baseline(
        &self,
        id: &str,
        files: &str,
        managed: bool,
    ) -> Result<(), CasError> {
        let digest = crate::hash_bytes(files.as_bytes());
        let tx = self.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO import_manifests VALUES (?1, ?2)",
            [digest.as_str(), files],
        )?;
        tx.execute(
            "INSERT INTO workspace_baselines VALUES (?1, ?2, ?3)",
            params![id, digest, managed],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Extend a single binding without changing manifests shared with forks.
    pub fn replace_import_manifest(&self, id: &str, old: &str, new: &str) -> Result<(), CasError> {
        let old_digest = crate::hash_bytes(old.as_bytes());
        let digest = crate::hash_bytes(new.as_bytes());
        let tx = self.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO import_manifests VALUES (?1, ?2)",
            params![digest, new],
        )?;
        if tx.execute(
            "UPDATE workspace_baselines SET digest=?1 WHERE ws_id=?2 AND digest=?3",
            params![digest, id, old_digest],
        )? != 1
        {
            return Err(CasError::InvalidInput("Import baseline changed".into()));
        }
        tx.execute(
            "DELETE FROM import_manifests WHERE digest=?1 AND NOT EXISTS
            (SELECT 1 FROM workspace_baselines WHERE digest=?1)",
            [&old_digest],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn workspace_baseline(&self, id: &str) -> Result<Option<String>, CasError> {
        Ok(self.conn.query_row("SELECT files FROM workspace_baselines JOIN import_manifests USING (digest) WHERE ws_id=?1",
            [id], |row| row.get(0)).optional()?)
    }

    pub fn imported_env_files(&self, id: &str) -> Result<Vec<(String, String)>, CasError> {
        if self.env_signature(id, "")?.is_none() {
            return Err(CasError::NotFound(format!("dependency manifest {id}")));
        }
        let mut stmt = self
            .conn
            .prepare("SELECT path,signature FROM env_manifests WHERE env_id=?1 AND path<>''")?;
        let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn deletion_committed(&self, ws_id: &str, op: &str) -> Result<bool, CasError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM deletion_commits WHERE op_id=?1 AND ws_id=?2)",
            [op, ws_id],
            |row| row.get(0),
        )?)
    }

    pub fn finish_deletion(&self, op: &str) -> Result<(), CasError> {
        self.conn
            .execute("DELETE FROM deletion_commits WHERE op_id=?1", [op])?;
        Ok(())
    }

    pub fn delete_workspace(&self, ws_id: &str) -> Result<bool, CasError> {
        self.delete_workspace_recorded(ws_id, None)
    }

    pub fn delete_workspace_recorded(&self, ws_id: &str, op: Option<&str>) -> Result<bool, CasError> {
        let tx = self.unchecked_transaction()?;
        let removed = Self::remove_workspace_rows(&tx, ws_id)?;
        if let Some(op) = op {
            tx.execute("INSERT INTO deletion_commits VALUES (?1,?2)", [op, ws_id])?;
        }
        tx.commit()?;
        Ok(removed)
    }

    pub(crate) fn remove_workspace_rows(
        tx: &rusqlite::Transaction<'_>,
        ws_id: &str,
    ) -> Result<bool, CasError> {
        tx.execute(
            "DELETE FROM apply_plans WHERE ws_id = ?1 OR delivery_id IN (SELECT delivery_id FROM deliveries WHERE ws_id = ?1)",
            params![ws_id],
        )?;
        tx.execute(
            "DELETE FROM delivery_artifacts WHERE delivery_id IN (SELECT delivery_id FROM deliveries WHERE ws_id = ?1)",
            params![ws_id],
        )?;
        tx.execute(
            "DELETE FROM delivery_repos WHERE delivery_id IN (SELECT delivery_id FROM deliveries WHERE ws_id = ?1)",
            params![ws_id],
        )?;
        tx.execute("DELETE FROM deliveries WHERE ws_id = ?1", params![ws_id])?;
        tx.execute("DELETE FROM artifact_versions WHERE ws_id = ?1", params![ws_id])?;
        tx.execute("DELETE FROM workspace_repos WHERE ws_id = ?1", params![ws_id])?;
        tx.execute(
            "DELETE FROM snapshot_git WHERE snap_id IN (SELECT snap_id FROM snapshots WHERE ws_id = ?1)",
            params![ws_id],
        )?;
        tx.execute(
            "DELETE FROM snapshot_entries WHERE snap_id IN (SELECT snap_id FROM snapshots WHERE ws_id = ?1)",
            params![ws_id],
        )?;
        tx.execute("DELETE FROM snapshot_aliases WHERE snap_id IN (SELECT snap_id FROM snapshots WHERE ws_id = ?1)", [ws_id])?;
        tx.execute("DELETE FROM snapshots WHERE ws_id = ?1", params![ws_id])?;
        tx.execute("DELETE FROM artifacts WHERE ws_id = ?1", params![ws_id])?;
        tx.execute("DELETE FROM apply_events WHERE ws_id = ?1", params![ws_id])?;
        tx.execute(
            "DELETE FROM workspace_scratch WHERE ws_id = ?1",
            params![ws_id],
        )?;
        tx.execute(
            "DELETE FROM rollback_commits WHERE ws_id = ?1",
            params![ws_id],
        )?;
        let removed =
            tx.execute("DELETE FROM workspaces WHERE ws_id = ?1", params![ws_id])? > 0;
        let fallback_ws_sql = "SELECT ws_id FROM workspaces \
             WHERE project_id = projects.project_id AND state != 'removed' \
             ORDER BY created_at, ws_id LIMIT 1";
        tx.execute(
            &format!(
                "UPDATE projects SET default_ws_id = ({fallback_ws_sql}), updated_at = ?2 WHERE default_ws_id = ?1"
            ),
            params![ws_id, now_rfc3339()],
        )?;
        Ok(removed)
    }

    pub fn list_delivery_ids_for_workspace(&self, ws_id: &str) -> Result<Vec<String>, CasError> {
        let mut stmt = self
            .conn
            .prepare("SELECT delivery_id FROM deliveries WHERE ws_id = ?1 ORDER BY created_at, delivery_id")?;
        let rows = stmt.query_map(params![ws_id], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Removes a partial DB row created by an interrupted Spawn / EnvBuild operation.
    /// `table` is validated against a strict allowlist before interpolating into SQL.
    pub fn delete_partial_row(&self, table: &str, row_id: &str) -> Result<bool, CasError> {
        match table {
            "workspaces" => self.delete_workspace(row_id),
            "env_bases" => self.delete_env_base(row_id),
            "git_bases" => self.delete_git_base(row_id),
            other => Err(CasError::InvalidInput(format!(
                "delete_partial_row not allowed for table `{other}`"
            ))),
        }
    }

    // ---- snapshots ----

    pub fn insert_snapshot(&self, rec: &SnapshotRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO snapshots (snap_id, ws_id, parent_snap_id, message, file_count, total_logical_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                rec.snap_id,
                rec.ws_id,
                rec.parent_snap_id,
                rec.message,
                rec.file_count,
                rec.total_logical_bytes,
                rec.created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_snapshot(&self, snap_id: &str) -> Result<Option<SnapshotRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{SNAPSHOT_SELECT} WHERE snap_id = ?1"),
                params![snap_id],
                row_to_snapshot,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_snapshots(&self) -> Result<Vec<SnapshotRecord>, CasError> {
        let mut stmt = self.conn.prepare(
            "SELECT snap_id, ws_id, parent_snap_id, message, file_count, total_logical_bytes, created_at FROM snapshots ORDER BY created_at, snap_id",
        )?;
        let rows = stmt.query_map([], row_to_snapshot)?;
        collect_rows(rows)
    }

    pub fn list_snapshots_for_workspace(&self, ws_id: &str) -> Result<Vec<SnapshotRecord>, CasError> {
        let mut stmt = self.conn.prepare(
            "SELECT snap_id, ws_id, parent_snap_id, message, file_count, total_logical_bytes, created_at FROM snapshots WHERE ws_id = ?1 ORDER BY created_at, snap_id",
        )?;
        let rows = stmt.query_map(params![ws_id], row_to_snapshot)?;
        collect_rows(rows)
    }

    // Only identical manifests within one workspace share storage. Aliases
    // point directly to an owner so reads never depend on a chain of ancestors.
    pub fn manifest_owner(&self, id: &str) -> Result<String, CasError> {
        Ok(self.conn.query_row(
            "SELECT COALESCE((SELECT owner FROM snapshot_aliases WHERE snap_id=?1),?1)",
            [id],
            |r| r.get(0),
        )?)
    }

    /// Even an empty Git manifest distinguishes a complete snapshot from a legacy file-only one.
    pub fn git_manifest(&self, snap_id: &str) -> Result<Option<Vec<SnapshotEntry>>, CasError> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT manifest FROM snapshot_git WHERE snap_id = ?1",
                [self.manifest_owner(snap_id)?],
                |row| row.get(0),
            )
            .optional()?;
        let mut entries: Option<Vec<SnapshotEntry>> =
            json.map(|v| serde_json::from_str(&v)).transpose()?;
        if let Some(rows) = entries.as_mut() {
            for row in rows {
                row.snap_id = snap_id.to_owned();
            }
        }
        Ok(entries)
    }

    pub fn scratch_identity(&self, ws_id: &str) -> Result<Option<String>, CasError> {
        Ok(self.conn.query_row(
            "SELECT identity FROM workspace_scratch WHERE ws_id = ?1",
            [ws_id], |row| row.get(0),
        ).optional()?)
    }

    pub fn set_scratch_identity(&self, ws_id: &str, identity: Option<&str>) -> Result<(), CasError> {
        if let Some(key) = identity {
            self.conn.execute(
                "INSERT OR REPLACE INTO workspace_scratch (ws_id, identity) VALUES (?1, ?2)",
                params![ws_id, key],
            )?;
        } else {
            self.conn.execute("DELETE FROM workspace_scratch WHERE ws_id = ?1", [ws_id])?;
        }
        Ok(())
    }

    pub fn snapshot_scratch_policy(&self, snap_id: &str) -> Result<Option<bool>, CasError> {
        Ok(self.conn.query_row(
            "SELECT managed FROM snapshot_scratch WHERE snap_id = ?1",
            [snap_id], |row| row.get(0),
        ).optional()?)
    }

    pub fn snapshot_has_scratch(&self, snap_id: &str) -> Result<bool, CasError> {
        Ok(self.snapshot_scratch_policy(snap_id)?.unwrap_or(false))
    }

    /// An old device number alone cannot prove scratch ownership. Require
    /// an explicit managed policy and no contradictory file entries in the
    /// same workspace's actual HEAD manifest (including an alias owner).
    pub fn confirms_scratch_owner(&self, id: &str) -> Result<bool, CasError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM workspaces w
                JOIN snapshots s ON s.snap_id=w.head_snapshot_id AND s.ws_id=w.ws_id
                JOIN snapshot_scratch p ON p.snap_id=s.snap_id AND p.managed=1
                LEFT JOIN snapshot_aliases a ON a.snap_id=s.snap_id
                JOIN snapshots owner ON owner.snap_id=COALESCE(a.owner,s.snap_id) AND owner.ws_id=w.ws_id
                WHERE w.ws_id=?1 AND NOT EXISTS(
                    SELECT 1 FROM snapshot_entries e WHERE e.snap_id=owner.snap_id
                    AND e.scope='work' AND (e.rel_path='scratch' OR e.rel_path GLOB 'scratch/*')
                ))",
            [id], |row| row.get(0),
        )?)
    }

    fn capture_binding(&self, rec: &SnapshotRecord) -> Result<(), CasError> {
        let ws = self
            .get_workspace(&rec.ws_id)?
            .ok_or_else(|| CasError::NotFound(format!("workspace {}", rec.ws_id)))?;
        self.conn.execute(
            "INSERT INTO snapshot_assets(snap_id,asset_id)
             SELECT ?1,asset_id FROM workspace_assets WHERE ws_id=?2", [&rec.snap_id,&rec.ws_id])?;
        let binding = SnapshotBinding {
            mode: ws.mode,
            origin_path: ws.origin_path,
            origin_git_dir: ws.origin_git_dir,
            base_commit: ws.base_commit,
            current_branch: ws.current_branch,
            env_id: ws.env_id,
            include_local: ws.include_local,
            inherited_changes_json: ws.inherited_changes_json,
            repos: self.list_workspace_repos(&rec.ws_id)?,
        };
        self.conn.execute(
            "INSERT INTO snapshot_bindings VALUES (?1,?2)",
            params![rec.snap_id, serde_json::to_string(&binding)?],
        )?;
        Ok(())
    }

    /// Apply only snapshot-owned fields. Names, project membership, TTL and
    /// workspace identity belong to the destination, not the archived tree.
    pub fn restore_binding(
        &self,
        ws: &mut WorkspaceRecord,
        id: &str,
    ) -> Result<Vec<WorkspaceRepoRecord>, CasError> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT binding FROM snapshot_bindings WHERE snap_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(json) = json else {
            // Pre-v4: the Git manifest proves membership but not new bindings.
            // Retain only bindings which predate the snapshot and have a HEAD.
            let snap = self
                .get_snapshot(id)?
                .ok_or_else(|| CasError::NotFound(id.to_owned()))?;
            let git = self.git_manifest(id)?.unwrap_or_default();
            let mut repos = self.list_workspace_repos(&ws.ws_id)?;
            repos.retain(|r| {
                let head = if r.rel_path == "." {
                    ".git/HEAD".to_owned()
                } else {
                    format!("{}/.git/HEAD", r.rel_path)
                };
                r.created_at <= snap.created_at && git.iter().any(|e| e.rel_path == head)
            });
            return Ok(repos);
        };
        let saved: SnapshotBinding = serde_json::from_str(&json)?;
        ws.mode = saved.mode;
        ws.origin_path = saved.origin_path;
        ws.origin_git_dir = saved.origin_git_dir;
        ws.base_commit = saved.base_commit;
        ws.current_branch = saved.current_branch;
        ws.env_id = saved.env_id;
        ws.include_local = saved.include_local;
        ws.inherited_changes_json = saved.inherited_changes_json;
        Ok(saved.repos)
    }

    pub fn save_restored_workspace(
        &self,
        ws: &WorkspaceRecord,
        identity: Option<&str>,
        rollback_op: Option<&str>,
    ) -> Result<(), CasError> {
        let tx = self.unchecked_transaction()?;
        let mut updated = ws.clone();
        if let Some(id) = ws.head_snapshot_id.as_deref() {
            let repos = self.restore_binding(&mut updated, id)?;
            self.restore_asset_bindings(&ws.ws_id, id)?;
            if updated.mode == "git" {
                updated.current_branch.clone_from(&ws.current_branch);
            }
            tx.execute("DELETE FROM workspace_repos WHERE ws_id=?1", [&ws.ws_id])?;
            for mut repo in repos {
                repo.ws_id.clone_from(&ws.ws_id);
                self.insert_workspace_repo(&repo)?;
            }
        }
        if !self.update_workspace(&updated)? {
            return Err(CasError::NotFound(format!("workspace {}", ws.ws_id)));
        }
        self.set_scratch_identity(&ws.ws_id, identity)?;
        if let Some(op) = rollback_op {
            tx.execute(
                "INSERT OR REPLACE INTO rollback_commits (ws_id, op_id) VALUES (?1, ?2)",
                params![ws.ws_id, op],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn rollback_committed(&self, ws_id: &str, op_id: &str) -> Result<bool, CasError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM rollback_commits WHERE ws_id = ?1 AND op_id = ?2)",
            params![ws_id, op_id], |row| row.get(0),
        )?)
    }

    pub fn commit_snapshot(
        &self,
        tx: rusqlite::Transaction<'_>,
        rec: &SnapshotRecord,
        entries: &[SnapshotEntry],
        git: &[SnapshotEntry],
    ) -> Result<(), CasError> {
        self.commit_snapshot_with_scratch(tx, rec, entries, git, Some(false))
    }

    pub fn commit_snapshot_with_scratch(
        &self,
        tx: rusqlite::Transaction<'_>,
        rec: &SnapshotRecord,
        entries: &[SnapshotEntry],
        git: &[SnapshotEntry],
        managed_scratch: Option<bool>,
    ) -> Result<(), CasError> {
        self.commit_manifest(tx, rec, entries, git, managed_scratch, None)
    }

    pub fn commit_manifest(
        &self,
        tx: rusqlite::Transaction<'_>,
        rec: &SnapshotRecord,
        entries: &[SnapshotEntry],
        git: &[SnapshotEntry],
        managed_scratch: Option<bool>,
        shared_parent: Option<&str>,
    ) -> Result<(), CasError> {
        self.commit_manifest_with_head(tx, rec, entries, git, managed_scratch, shared_parent, true)
    }

    /// Detached protection points are durable and GC roots, but an interrupted
    /// rollback must never advance the original working head.
    pub fn commit_manifest_with_head(
        &self,
        tx: rusqlite::Transaction<'_>,
        rec: &SnapshotRecord,
        entries: &[SnapshotEntry],
        git: &[SnapshotEntry],
        managed_scratch: Option<bool>,
        shared_parent: Option<&str>,
        advance_head: bool,
    ) -> Result<(), CasError> {
        tx.execute(
            "INSERT INTO snapshots (snap_id, ws_id, parent_snap_id, message, file_count, total_logical_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                rec.snap_id,
                rec.ws_id,
                rec.parent_snap_id,
                rec.message,
                rec.file_count,
                rec.total_logical_bytes,
                rec.created_at
            ],
        )?;
        if let Some(managed) = managed_scratch {
            if managed
                && entries.iter().chain(git).any(|e| {
                    e.scope == "work"
                        && (e.rel_path == "scratch" || e.rel_path.starts_with("scratch/"))
                })
            {
                return Err(CasError::InvalidInput(
                    "scratch conflicts with snapshot data".into(),
                ));
            }
            tx.execute(
                "INSERT INTO snapshot_scratch (snap_id, managed) VALUES (?1, ?2)",
                params![rec.snap_id, managed],
            )?;
        }
        self.capture_binding(rec)?;
        self.record_origin(&rec.ws_id, &rec.snap_id)?;
        if let Some(parent) = shared_parent {
            let owner = self.manifest_owner(parent)?;
            if rec.parent_snap_id.as_deref() != Some(parent)
                || !self.has_snapshot_git(&owner)?
                || self
                    .get_snapshot(&owner)?
                    .is_none_or(|s| s.ws_id != rec.ws_id)
            {
                return Err(CasError::InvalidInput(
                    "invalid shared snapshot parent".into(),
                ));
            }
            tx.execute(
                "INSERT INTO snapshot_aliases VALUES (?1, ?2)",
                [&rec.snap_id, &owner],
            )?;
        } else {
            self.write_entries(&tx, &rec.snap_id, entries)?;
            tx.execute(
                "INSERT INTO snapshot_git (snap_id, manifest) VALUES (?1, ?2)",
                params![rec.snap_id, serde_json::to_string(git)?],
            )?;
        }
        if advance_head {
            let updated = tx.execute(
                "UPDATE workspaces SET head_snapshot_id = ?2, updated_at = ?3 WHERE ws_id = ?1",
                params![rec.ws_id, rec.snap_id, rec.created_at],
            )?;
            if updated == 0 {
                return Err(CasError::NotFound(format!("workspace {}", rec.ws_id)));
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn has_snapshot_git(&self, snap_id: &str) -> Result<bool, CasError> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM snapshot_git WHERE snap_id = ?1", params![self.manifest_owner(snap_id)?], |_| Ok(()))
            .optional()?
            .is_some())
    }

    fn require_private_manifest(&self, id: &str) -> Result<(), CasError> {
        let shared: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM snapshot_aliases WHERE snap_id=?1 OR owner=?1)",
            [id],
            |row| row.get(0),
        )?;
        if shared {
            return Err(CasError::InvalidInput(format!(
                "shared snapshot {id} is immutable"
            )));
        }
        Ok(())
    }

    /// Inserts a `snapshot_git` manifest row for an existing snapshot without touching workspace HEAD.
    pub fn insert_snapshot_git_manifest(
        &self,
        snap_id: &str,
        manifest: &[SnapshotEntry],
    ) -> Result<(), CasError> {
        self.require_private_manifest(snap_id)?;
        self.conn.execute(
            "INSERT INTO snapshot_git (snap_id, manifest) VALUES (?1, ?2)
             ON CONFLICT(snap_id) DO UPDATE SET manifest = excluded.manifest",
            params![snap_id, serde_json::to_string(manifest)?],
        )?;
        Ok(())
    }

    pub fn list_legacy_snapshot_ids(&self, ws_id: &str) -> Result<Vec<String>, CasError> {
        let mut stmt = self.conn.prepare(
            "SELECT s.snap_id FROM snapshots s
             LEFT JOIN snapshot_aliases a ON a.snap_id=s.snap_id
             LEFT JOIN snapshot_git g ON g.snap_id = COALESCE(a.owner, s.snap_id)
             WHERE s.ws_id = ?1 AND g.snap_id IS NULL
             ORDER BY s.created_at, s.snap_id",
        )?;
        let rows = stmt.query_map(params![ws_id], |r| r.get::<_, String>(0))?;
        collect_rows(rows)
    }

    pub fn delete_snapshot(&self, snap_id: &str) -> Result<bool, CasError> {
        let tx = self.unchecked_transaction()?;
        let removed = Self::delete_snapshot_tx(&tx, snap_id)?;
        tx.commit()?;
        Ok(removed)
    }

    pub(crate) fn delete_snapshot_tx(
        tx: &rusqlite::Transaction<'_>,
        snap_id: &str,
    ) -> Result<bool, CasError> {
        let successor: Option<String> = tx
            .query_row(
                "SELECT snap_id FROM snapshot_aliases WHERE owner=?1 ORDER BY snap_id LIMIT 1",
                [snap_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(next) = successor {
            tx.execute("DELETE FROM snapshot_aliases WHERE snap_id=?1", [&next])?;
            tx.execute(
                "UPDATE snapshot_aliases SET owner=?1 WHERE owner=?2",
                [&next, snap_id],
            )?;
            tx.execute(
                "UPDATE snapshot_entries SET snap_id=?1 WHERE snap_id=?2",
                [&next, snap_id],
            )?;
            tx.execute(
                "UPDATE snapshot_git SET snap_id=?1 WHERE snap_id=?2",
                [&next, snap_id],
            )?;
        }
        tx.execute("DELETE FROM snapshot_git WHERE snap_id = ?1", [snap_id])?;
        tx.execute(
            "DELETE FROM snapshot_entries WHERE snap_id = ?1",
            params![snap_id],
        )?;
        tx.execute(
            "DELETE FROM operation_origins WHERE object_id=?1",
            [snap_id],
        )?;
        let removed = tx.execute("DELETE FROM snapshots WHERE snap_id = ?1", params![snap_id])? > 0;
        Ok(removed)
    }

    // ---- snapshot_entries ----

    pub fn insert_snapshot_entry(&self, entry: &SnapshotEntry) -> Result<(), CasError> {
        self.require_private_manifest(&entry.snap_id)?;
        self.conn.execute(
            "INSERT INTO snapshot_entries (snap_id, scope, rel_path, kind, blob_hash, symlink_target, mode, size_bytes, mtime_secs, mtime_nanos)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(snap_id, scope, rel_path) DO UPDATE SET
                kind = excluded.kind,
                blob_hash = excluded.blob_hash,
                symlink_target = excluded.symlink_target,
                mode = excluded.mode,
                size_bytes = excluded.size_bytes,
                mtime_secs = excluded.mtime_secs,
                mtime_nanos = excluded.mtime_nanos",
            params![
                entry.snap_id,
                entry.scope,
                entry.rel_path,
                entry.kind,
                entry.blob_hash,
                entry.symlink_target,
                entry.mode,
                entry.size_bytes,
                entry.mtime_secs,
                entry.mtime_nanos
            ],
        )?;
        Ok(())
    }

    pub fn replace_snapshot_entries(
        &self,
        snap_id: &str,
        entries: &[SnapshotEntry],
    ) -> Result<(), CasError> {
        let tx = self.unchecked_transaction()?;
        self.require_private_manifest(snap_id)?;
        self.write_entries(&tx, snap_id, entries)?;
        tx.commit()?;
        Ok(())
    }

    fn write_entries(
        &self, tx: &Connection, snap_id: &str, entries: &[SnapshotEntry],
    ) -> Result<(), CasError> {
        tx.execute(
            "DELETE FROM snapshot_entries WHERE snap_id = ?1",
            params![snap_id],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO snapshot_entries (snap_id, scope, rel_path, kind, blob_hash, symlink_target, mode, size_bytes, mtime_secs, mtime_nanos)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for e in entries {
                stmt.execute(params![
                    snap_id,
                    e.scope,
                    e.rel_path,
                    e.kind,
                    e.blob_hash,
                    e.symlink_target,
                    e.mode,
                    e.size_bytes,
                    e.mtime_secs,
                    e.mtime_nanos
                ])?;
            }
        }
        Ok(())
    }

    pub fn get_snapshot_entry(
        &self,
        snap_id: &str,
        scope: &str,
        rel_path: &str,
    ) -> Result<Option<SnapshotEntry>, CasError> {
        self.conn
            .query_row(
                &format!(
                    "{SNAPSHOT_ENTRY_SELECT} WHERE snap_id = ?1 AND scope = ?2 AND rel_path = ?3"
                ),
                params![self.manifest_owner(snap_id)?, scope, rel_path],
                row_to_snapshot_entry,
            )
            .optional()
            .map(|row| row.map(|mut e| { e.snap_id = snap_id.to_owned(); e }))
            .map_err(CasError::from)
    }

    pub fn list_snapshot_entries(
        &self,
        snap_id: &str,
        scope: Option<&str>,
    ) -> Result<Vec<SnapshotEntry>, CasError> {
        let sql = match scope {
            Some(_) => {
                format!(
                    "{SNAPSHOT_ENTRY_SELECT} WHERE snap_id = ?1 AND scope = ?2 ORDER BY scope, rel_path"
                )
            }
            None => format!("{SNAPSHOT_ENTRY_SELECT} WHERE snap_id = ?1 ORDER BY scope, rel_path"),
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let owner = self.manifest_owner(snap_id)?;
        let rows = match scope {
            Some(s) => stmt.query_map(params![owner, s], row_to_snapshot_entry)?,
            None => stmt.query_map(params![owner], row_to_snapshot_entry)?,
        };
        let mut records = collect_rows(rows)?;
        if owner != snap_id {
            for row in &mut records {
                row.snap_id = snap_id.to_owned();
            }
        }
        Ok(records)
    }

    pub fn delete_snapshot_entries(&self, snap_id: &str) -> Result<usize, CasError> {
        self.require_private_manifest(snap_id)?;
        Ok(self.conn.execute(
            "DELETE FROM snapshot_entries WHERE snap_id = ?1",
            params![snap_id],
        )?)
    }

    // ---- artifacts ----

    pub fn upsert_artifact(&self, rec: &ArtifactRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO artifacts (artifact_id, ws_id, rel_path, title, kind, summary, blob_hash, size_bytes, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(artifact_id) DO UPDATE SET
                ws_id = excluded.ws_id,
                rel_path = excluded.rel_path,
                title = excluded.title,
                kind = excluded.kind,
                summary = excluded.summary,
                blob_hash = excluded.blob_hash,
                size_bytes = excluded.size_bytes,
                updated_at = excluded.updated_at",
            params![
                rec.artifact_id,
                rec.ws_id,
                rec.rel_path,
                rec.title,
                rec.kind,
                rec.summary,
                rec.blob_hash,
                rec.size_bytes,
                rec.created_at,
                rec.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn get_artifact(&self, artifact_id: &str) -> Result<Option<ArtifactRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{ARTIFACT_SELECT} WHERE artifact_id = ?1"),
                params![artifact_id],
                row_to_artifact,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn get_artifact_by_path(
        &self,
        ws_id: &str,
        rel_path: &str,
    ) -> Result<Option<ArtifactRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{ARTIFACT_SELECT} WHERE ws_id = ?1 AND rel_path = ?2"),
                params![ws_id, rel_path],
                row_to_artifact,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_artifacts(&self, ws_id: Option<&str>) -> Result<Vec<ArtifactRecord>, CasError> {
        let sql = match ws_id {
            Some(_) => format!("{ARTIFACT_SELECT} WHERE ws_id = ?1 ORDER BY rel_path, artifact_id"),
            None => format!("{ARTIFACT_SELECT} ORDER BY rel_path, artifact_id"),
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = match ws_id {
            Some(w) => stmt.query_map(params![w], row_to_artifact)?,
            None => stmt.query_map([], row_to_artifact)?,
        };
        collect_rows(rows)
    }

    pub fn delete_artifact(&self, artifact_id: &str) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "DELETE FROM artifacts WHERE artifact_id = ?1",
            params![artifact_id],
        )? > 0)
    }

    // ---- apply_events ----

    pub fn insert_apply_event(&self, rec: &ApplyEventRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO apply_events (event_id, ws_id, kind, target, summary, dry_run, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                rec.event_id,
                rec.ws_id,
                rec.kind,
                rec.target,
                rec.summary,
                rec.dry_run,
                rec.created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_apply_event(&self, event_id: &str) -> Result<Option<ApplyEventRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{APPLY_EVENT_SELECT} WHERE event_id = ?1"),
                params![event_id],
                row_to_apply_event,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_apply_events(
        &self,
        ws_id: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<ApplyEventRecord>, CasError> {
        let mut sql = format!("{APPLY_EVENT_SELECT}");
        if ws_id.is_some() {
            sql.push_str(" WHERE ws_id = ?1");
        }
        sql.push_str(" ORDER BY created_at DESC, event_id DESC");
        if let Some(lim) = limit {
            sql.push_str(&format!(" LIMIT {lim}"));
        }
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = match ws_id {
            Some(w) => stmt.query_map(params![w], row_to_apply_event)?,
            None => stmt.query_map([], row_to_apply_event)?,
        };
        collect_rows(rows)
    }

    pub fn delete_apply_event(&self, event_id: &str) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "DELETE FROM apply_events WHERE event_id = ?1",
            params![event_id],
        )? > 0)
    }

    // ---- GC / stats helpers ----

    /// Returns all blob hashes referenced by `snapshot_entries` or `artifacts`.
    pub fn referenced_blob_hashes(&self) -> Result<HashSet<String>, CasError> {
        let mut set = HashSet::new();
        let mut stmt1 = self
            .conn
            .prepare("SELECT DISTINCT blob_hash FROM snapshot_entries WHERE blob_hash IS NOT NULL AND blob_hash NOT LIKE 'env:%'")?;
        let rows1 = stmt1.query_map([], |r| r.get::<_, String>(0))?;
        for h in rows1 {
            set.insert(h?);
        }
        let mut manifests = self.conn.prepare(
            "SELECT DISTINCT json_extract(e.value, '$.blob_hash')
             FROM snapshot_git, json_each(snapshot_git.manifest) AS e
             WHERE json_extract(e.value, '$.blob_hash') IS NOT NULL
               AND json_extract(e.value, '$.blob_hash') NOT LIKE 'env:%'",
        )?;
        for hash in manifests.query_map([], |row| row.get::<_, String>(0))? {
            set.insert(hash?);
        }
        let mut stmt2 = self
            .conn
            .prepare("SELECT DISTINCT blob_hash FROM artifacts WHERE blob_hash IS NOT NULL")?;
        let rows2 = stmt2.query_map([], |r| r.get::<_, String>(0))?;
        for h in rows2 {
            set.insert(h?);
        }
        for sql in [
            "SELECT DISTINCT blob_hash FROM artifact_versions WHERE blob_hash IS NOT NULL",
            "SELECT DISTINCT blob_hash FROM delivery_artifacts WHERE blob_hash IS NOT NULL",
        ] {
            let mut stmt = self.conn.prepare(sql)?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for h in rows {
                set.insert(h?);
            }
        }
        Ok(set)
    }

    /// Returns env_ids referenced by non-removed workspaces or by `env:<env_id>:...` snapshot refs.
    pub fn referenced_env_ids(&self) -> Result<HashSet<String>, CasError> {
        let mut set = HashSet::new();
        for sql in [
            "SELECT DISTINCT json_extract(binding, '$.env_id') FROM snapshot_bindings
             WHERE json_extract(binding, '$.env_id') IS NOT NULL",
            "SELECT DISTINCT json_extract(r.value, '$.env_id') FROM snapshot_bindings,
             json_each(binding,'$.repos') r WHERE json_extract(r.value, '$.env_id') IS NOT NULL",
            "SELECT DISTINCT env_id FROM workspaces WHERE env_id IS NOT NULL AND state != 'removed'",
            "SELECT DISTINCT wr.env_id FROM workspace_repos wr JOIN workspaces w ON w.ws_id = wr.ws_id WHERE wr.env_id IS NOT NULL AND w.state != 'removed'",
            "SELECT DISTINCT substr(blob_hash, 5, instr(substr(blob_hash, 5), ':') - 1)
             FROM snapshot_entries
             WHERE blob_hash LIKE 'env:%' AND instr(substr(blob_hash, 5), ':') > 1",
            "SELECT DISTINCT substr(json_extract(e.value, '$.blob_hash'), 5, instr(substr(json_extract(e.value, '$.blob_hash'), 5), ':') - 1)
             FROM snapshot_git, json_each(snapshot_git.manifest) AS e
             WHERE json_extract(e.value, '$.blob_hash') LIKE 'env:%'
               AND instr(substr(json_extract(e.value, '$.blob_hash'), 5), ':') > 1",
        ] {
            let mut stmt = self.conn.prepare(sql)?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for id in rows {
                set.insert(id?);
            }
        }
        Ok(set)
    }

    pub(crate) fn protected_base_commit_oids(&self) -> Result<HashSet<String>, CasError> {
        let mut set = HashSet::new();
        for sql in [
            "SELECT DISTINCT wr.base_commit FROM workspace_repos wr JOIN workspaces w ON w.ws_id = wr.ws_id WHERE w.state != 'removed'",
            "SELECT DISTINCT base_commit FROM delivery_repos",
            "SELECT DISTINCT json_extract(r.value, '$.base_commit') FROM snapshot_bindings,
             json_each(binding, '$.repos') r",
        ] {
            let mut stmt = self.conn.prepare(sql)?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for c in rows {
                set.insert(c?);
            }
        }
        Ok(set)
    }

    /// Returns ws_ids of non-removed workspaces (used for active view matching).
    pub fn active_workspace_ids(&self) -> Result<HashSet<String>, CasError> {
        let mut set = HashSet::new();
        let mut stmt = self
            .conn
            .prepare("SELECT ws_id FROM workspaces WHERE state != 'removed'")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for id in rows {
            set.insert(id?);
        }
        Ok(set)
    }

    pub(crate) fn count_table(&self, table: &str) -> Result<i64, CasError> {
        let sql = match table {
            "blobs" => "SELECT COUNT(*) FROM blobs",
            "env_bases" => "SELECT COUNT(*) FROM env_bases",
            "git_bases" => "SELECT COUNT(*) FROM git_bases",
            "workspaces" => "SELECT COUNT(*) FROM workspaces",
            "snapshots" => "SELECT COUNT(*) FROM snapshots",
            _ => {
                return Err(CasError::InvalidInput(format!(
                    "unsupported count table `{table}`"
                )));
            }
        };
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }

    pub(crate) fn sum_column(&self, table: &str, column: &str) -> Result<i64, CasError> {
        let allowed = match (table, column) {
            ("blobs", "logical_bytes")
            | ("blobs", "allocated_bytes")
            | ("env_bases", "logical_bytes")
            | ("env_bases", "allocated_bytes")
            | ("git_bases", "allocated_bytes") => true,
            _ => false,
        };
        if !allowed {
            return Err(CasError::InvalidInput(format!(
                "unsupported sum column `{table}.{column}`"
            )));
        }
        Ok(self.conn.query_row(
            &format!("SELECT COALESCE(SUM({column}), 0) FROM {table}"),
            [],
            |r| r.get(0),
        )?)
    }
}

const WORKSPACE_SELECT: &str =
    "SELECT ws_id, name, mode, state, origin_path, origin_git_dir, base_commit, current_branch, head_snapshot_id, env_id, labels_json, created_at, updated_at, ttl_days, project_id, include_local, inherited_changes_json FROM workspaces";
const SNAPSHOT_SELECT: &str =
    "SELECT snap_id, ws_id, parent_snap_id, message, file_count, total_logical_bytes, created_at FROM snapshots";
const SNAPSHOT_ENTRY_SELECT: &str =
    "SELECT snap_id, scope, rel_path, kind, blob_hash, symlink_target, mode, size_bytes, mtime_secs, mtime_nanos FROM snapshot_entries";
const ARTIFACT_SELECT: &str =
    "SELECT artifact_id, ws_id, rel_path, title, kind, summary, blob_hash, size_bytes, created_at, updated_at FROM artifacts";
const APPLY_EVENT_SELECT: &str =
    "SELECT event_id, ws_id, kind, target, summary, dry_run, created_at FROM apply_events";

fn collect_rows<T>(rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>) -> Result<Vec<T>, CasError> {
    rows.collect::<Result<Vec<_>, _>>().map_err(CasError::from)
}

fn row_to_blob(r: &rusqlite::Row<'_>) -> rusqlite::Result<BlobRecord> {
    Ok(BlobRecord {
        hash: r.get(0)?,
        logical_bytes: r.get(1)?,
        allocated_bytes: r.get(2)?,
        compressed: r.get(3)?,
        created_at: r.get(4)?,
    })
}

fn row_to_env_base(r: &rusqlite::Row<'_>) -> rusqlite::Result<EnvBaseRecord> {
    Ok(EnvBaseRecord {
        env_id: r.get(0)?,
        kind: r.get(1)?,
        lockfile_hash: r.get(2)?,
        mount_relpath: r.get(3)?,
        source_lockfile: r.get(4)?,
        logical_bytes: r.get(5)?,
        allocated_bytes: r.get(6)?,
        file_count: r.get(7)?,
        created_at: r.get(8)?,
        last_used_at: r.get(9)?,
    })
}

fn row_to_git_base(r: &rusqlite::Row<'_>) -> rusqlite::Result<GitBaseRecord> {
    Ok(GitBaseRecord {
        base_key: r.get(0)?,
        origin_path: r.get(1)?,
        commit_oid: r.get(2)?,
        logical_bytes: r.get(3)?,
        allocated_bytes: r.get(4)?,
        created_at: r.get(5)?,
        last_used_at: r.get(6)?,
    })
}

fn row_to_workspace(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkspaceRecord> {
    Ok(WorkspaceRecord {
        ws_id: r.get(0)?,
        name: r.get(1)?,
        mode: r.get(2)?,
        state: r.get(3)?,
        origin_path: r.get(4)?,
        origin_git_dir: r.get(5)?,
        base_commit: r.get(6)?,
        current_branch: r.get(7)?,
        head_snapshot_id: r.get(8)?,
        env_id: r.get(9)?,
        labels_json: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
        ttl_days: r.get(13)?,
        project_id: r.get(14)?,
        include_local: r.get(15)?,
        inherited_changes_json: r.get(16)?,
    })
}

fn row_to_snapshot(r: &rusqlite::Row<'_>) -> rusqlite::Result<SnapshotRecord> {
    Ok(SnapshotRecord {
        snap_id: r.get(0)?,
        ws_id: r.get(1)?,
        parent_snap_id: r.get(2)?,
        message: r.get(3)?,
        file_count: r.get(4)?,
        total_logical_bytes: r.get(5)?,
        created_at: r.get(6)?,
    })
}

fn row_to_snapshot_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<SnapshotEntry> {
    Ok(SnapshotEntry {
        snap_id: r.get(0)?,
        scope: r.get(1)?,
        rel_path: r.get(2)?,
        kind: r.get(3)?,
        blob_hash: r.get(4)?,
        symlink_target: r.get(5)?,
        mode: r.get(6)?,
        size_bytes: r.get(7)?,
        mtime_secs: r.get(8)?,
        mtime_nanos: r.get(9)?,
    })
}

fn row_to_artifact(r: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactRecord> {
    Ok(ArtifactRecord {
        artifact_id: r.get(0)?,
        ws_id: r.get(1)?,
        rel_path: r.get(2)?,
        title: r.get(3)?,
        kind: r.get(4)?,
        summary: r.get(5)?,
        blob_hash: r.get(6)?,
        size_bytes: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

fn row_to_apply_event(r: &rusqlite::Row<'_>) -> rusqlite::Result<ApplyEventRecord> {
    Ok(ApplyEventRecord {
        event_id: r.get(0)?,
        ws_id: r.get(1)?,
        kind: r.get(2)?,
        target: r.get(3)?,
        summary: r.get(4)?,
        dry_run: r.get(5)?,
        created_at: r.get(6)?,
    })
}

const PROJECT_SELECT: &str =
    "SELECT project_id, name, root_path, description, default_ws_id, created_at, updated_at FROM projects";
const PROJECT_REPO_SELECT: &str =
    "SELECT project_id, rel_path, origin_path, default_ref, created_at FROM project_repos";
const WORKSPACE_REPO_SELECT: &str =
    "SELECT ws_id, rel_path, origin_path, origin_git_dir, base_commit, base_ref, inherited_local, env_id, created_at, updated_at FROM workspace_repos";
const ARTIFACT_VERSION_SELECT: &str =
    "SELECT version_id, ws_id, rel_path, version_num, title, kind, summary, blob_hash, size_bytes, created_at FROM artifact_versions";
const DELIVERY_SELECT: &str =
    "SELECT delivery_id, ws_id, snapshot_id, title, summary, evidence_json, status, created_at FROM deliveries";
const DELIVERY_REPO_SELECT: &str =
    "SELECT delivery_id, rel_path, origin_path, base_commit, head_commit, candidate_commit, candidate_bundle_path, had_uncommitted, commits_ahead, changed_files_json, target_branch FROM delivery_repos";
const DELIVERY_ARTIFACT_SELECT: &str =
    "SELECT delivery_id, version_id, rel_path, blob_hash, title, kind, summary, size_bytes FROM delivery_artifacts";
const APPLY_PLAN_SELECT: &str =
    "SELECT plan_id, delivery_id, ws_id, mode, target_branch, target_dir, plan_json, status, idempotency_key, created_at, updated_at FROM apply_plans";

fn row_to_project(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRecord> {
    Ok(ProjectRecord {
        project_id: r.get(0)?,
        name: r.get(1)?,
        root_path: r.get(2)?,
        description: r.get(3)?,
        default_ws_id: r.get(4)?,
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

fn row_to_project_repo(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRepoRecord> {
    Ok(ProjectRepoRecord {
        project_id: r.get(0)?,
        rel_path: r.get(1)?,
        origin_path: r.get(2)?,
        default_ref: r.get(3)?,
        created_at: r.get(4)?,
    })
}

fn row_to_workspace_repo(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkspaceRepoRecord> {
    Ok(WorkspaceRepoRecord {
        ws_id: r.get(0)?,
        rel_path: r.get(1)?,
        origin_path: r.get(2)?,
        origin_git_dir: r.get(3)?,
        base_commit: r.get(4)?,
        base_ref: r.get(5)?,
        inherited_local: r.get(6)?,
        env_id: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

fn row_to_artifact_version(r: &rusqlite::Row<'_>) -> rusqlite::Result<ArtifactVersionRecord> {
    Ok(ArtifactVersionRecord {
        version_id: r.get(0)?,
        ws_id: r.get(1)?,
        rel_path: r.get(2)?,
        version_num: r.get(3)?,
        title: r.get(4)?,
        kind: r.get(5)?,
        summary: r.get(6)?,
        blob_hash: r.get(7)?,
        size_bytes: r.get(8)?,
        created_at: r.get(9)?,
    })
}

fn row_to_delivery(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryRecord> {
    Ok(DeliveryRecord {
        delivery_id: r.get(0)?,
        ws_id: r.get(1)?,
        snapshot_id: r.get(2)?,
        title: r.get(3)?,
        summary: r.get(4)?,
        evidence_json: r.get(5)?,
        status: r.get(6)?,
        created_at: r.get(7)?,
    })
}

fn row_to_delivery_repo(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryRepoRecord> {
    Ok(DeliveryRepoRecord {
        delivery_id: r.get(0)?,
        rel_path: r.get(1)?,
        origin_path: r.get(2)?,
        base_commit: r.get(3)?,
        head_commit: r.get(4)?,
        candidate_commit: r.get(5)?,
        candidate_bundle_path: r.get(6)?,
        had_uncommitted: r.get(7)?,
        commits_ahead: r.get(8)?,
        changed_files_json: r.get(9)?,
        target_branch: r.get(10)?,
    })
}

fn row_to_delivery_artifact(r: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryArtifactRecord> {
    Ok(DeliveryArtifactRecord {
        delivery_id: r.get(0)?,
        version_id: r.get(1)?,
        rel_path: r.get(2)?,
        blob_hash: r.get(3)?,
        title: r.get(4)?,
        kind: r.get(5)?,
        summary: r.get(6)?,
        size_bytes: r.get(7)?,
    })
}

fn row_to_apply_plan(r: &rusqlite::Row<'_>) -> rusqlite::Result<ApplyPlanRecord> {
    Ok(ApplyPlanRecord {
        plan_id: r.get(0)?,
        delivery_id: r.get(1)?,
        ws_id: r.get(2)?,
        mode: r.get(3)?,
        target_branch: r.get(4)?,
        target_dir: r.get(5)?,
        plan_json: r.get(6)?,
        status: r.get(7)?,
        idempotency_key: r.get(8)?,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

impl MetaDb {
    // ---- projects ----

    pub fn insert_project(&self, rec: &ProjectRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO projects (project_id, name, root_path, description, default_ws_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(project_id) DO UPDATE SET
                name = excluded.name,
                root_path = excluded.root_path,
                description = excluded.description,
                default_ws_id = excluded.default_ws_id,
                updated_at = excluded.updated_at",
            params![rec.project_id, rec.name, rec.root_path, rec.description, rec.default_ws_id, rec.created_at, rec.updated_at],
        )?;
        Ok(())
    }

    pub fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, CasError> {
        self.conn
            .query_row(&format!("{PROJECT_SELECT} WHERE project_id = ?1"), params![project_id], row_to_project)
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_projects(&self) -> Result<Vec<ProjectRecord>, CasError> {
        let mut stmt = self.conn.prepare(&format!("{PROJECT_SELECT} ORDER BY created_at, project_id"))?;
        let rows = stmt.query_map([], row_to_project)?;
        collect_rows(rows)
    }

    pub fn update_project(&self, rec: &ProjectRecord) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE projects SET name = ?2, root_path = ?3, description = ?4, default_ws_id = ?5, updated_at = ?6 WHERE project_id = ?1",
            params![rec.project_id, rec.name, rec.root_path, rec.description, rec.default_ws_id, rec.updated_at],
        )? > 0)
    }

    /// Match the default selection used by delete_workspace_recorded.
    pub fn next_project_workspace(&self, project: &str, excluding: &str) -> Result<Option<String>, CasError> {
        Ok(self.conn.query_row(
            "SELECT ws_id FROM workspaces WHERE project_id=?1 AND ws_id!=?2 AND state!='removed'
             ORDER BY created_at, ws_id LIMIT 1",
            [project, excluding], |r| r.get(0),
        ).optional()?)
    }

    pub fn delete_project(&self, project_id: &str) -> Result<Vec<String>, CasError> {
        let tx = self.unchecked_transaction()?;
        let mut stmt = tx.prepare("SELECT ws_id FROM workspaces WHERE project_id = ?1 ORDER BY created_at, ws_id")?;
        let detached: Vec<String> = stmt
            .query_map(params![project_id], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        tx.execute(
            "UPDATE workspaces SET project_id = NULL, updated_at = ?2 WHERE project_id = ?1",
            params![project_id, now_rfc3339()],
        )?;
        tx.execute("DELETE FROM project_repos WHERE project_id = ?1", params![project_id])?;
        tx.execute("DELETE FROM projects WHERE project_id = ?1", params![project_id])?;
        tx.commit()?;
        Ok(detached)
    }

    // ---- project_repos ----

    pub fn insert_project_repo(&self, rec: &ProjectRepoRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO project_repos (project_id, rel_path, origin_path, default_ref, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(project_id, rel_path) DO UPDATE SET
                origin_path = excluded.origin_path,
                default_ref = excluded.default_ref",
            params![rec.project_id, rec.rel_path, rec.origin_path, rec.default_ref, rec.created_at],
        )?;
        Ok(())
    }

    pub fn get_project_repo(&self, project_id: &str, rel_path: &str) -> Result<Option<ProjectRepoRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{PROJECT_REPO_SELECT} WHERE project_id = ?1 AND rel_path = ?2"),
                params![project_id, rel_path],
                row_to_project_repo,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_project_repos(&self, project_id: &str) -> Result<Vec<ProjectRepoRecord>, CasError> {
        let mut stmt = self.conn.prepare(
            &format!("{PROJECT_REPO_SELECT} WHERE project_id = ?1 ORDER BY rel_path"),
        )?;
        let rows = stmt.query_map(params![project_id], row_to_project_repo)?;
        collect_rows(rows)
    }

    pub fn update_project_repo(&self, rec: &ProjectRepoRecord) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE project_repos SET origin_path = ?3, default_ref = ?4 WHERE project_id = ?1 AND rel_path = ?2",
            params![rec.project_id, rec.rel_path, rec.origin_path, rec.default_ref],
        )? > 0)
    }

    /// Change the template key and ref in one statement. Existing workspaces
    /// retain their own bindings, and no conflicting template can be replaced.
    pub fn edit_project_repo(
        &self,
        project_id: &str,
        rel_path: &str,
        new_rel_path: &str,
        default_ref: &str,
    ) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE project_repos SET rel_path = ?3, default_ref = ?4
             WHERE project_id = ?1 AND rel_path = ?2",
            params![project_id, rel_path, new_rel_path, default_ref],
        )? == 1)
    }

    pub fn delete_project_repo(&self, project_id: &str, rel_path: &str) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "DELETE FROM project_repos WHERE project_id = ?1 AND rel_path = ?2",
            params![project_id, rel_path],
        )? > 0)
    }

    // ---- workspace_repos ----

    pub fn insert_workspace_repo(&self, rec: &WorkspaceRepoRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO workspace_repos (ws_id, rel_path, origin_path, origin_git_dir, base_commit, base_ref, inherited_local, env_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(ws_id, rel_path) DO UPDATE SET
                origin_path = excluded.origin_path,
                origin_git_dir = excluded.origin_git_dir,
                base_commit = excluded.base_commit,
                base_ref = excluded.base_ref,
                inherited_local = excluded.inherited_local,
                env_id = excluded.env_id,
                updated_at = excluded.updated_at",
            params![
                rec.ws_id, rec.rel_path, rec.origin_path, rec.origin_git_dir, rec.base_commit,
                rec.base_ref, rec.inherited_local, rec.env_id, rec.created_at, rec.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn get_workspace_repo(&self, ws_id: &str, rel_path: &str) -> Result<Option<WorkspaceRepoRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{WORKSPACE_REPO_SELECT} WHERE ws_id = ?1 AND rel_path = ?2"),
                params![ws_id, rel_path],
                row_to_workspace_repo,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_workspace_repos(&self, ws_id: &str) -> Result<Vec<WorkspaceRepoRecord>, CasError> {
        let mut stmt = self.conn.prepare(
            &format!("{WORKSPACE_REPO_SELECT} WHERE ws_id = ?1 ORDER BY rel_path"),
        )?;
        let rows = stmt.query_map(params![ws_id], row_to_workspace_repo)?;
        collect_rows(rows)
    }

    pub fn update_workspace_repo(&self, rec: &WorkspaceRepoRecord) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE workspace_repos SET origin_path = ?3, origin_git_dir = ?4, base_commit = ?5, base_ref = ?6, inherited_local = ?7, env_id = ?8, updated_at = ?9
             WHERE ws_id = ?1 AND rel_path = ?2",
            params![
                rec.ws_id, rec.rel_path, rec.origin_path, rec.origin_git_dir, rec.base_commit,
                rec.base_ref, rec.inherited_local, rec.env_id, rec.updated_at
            ],
        )? > 0)
    }

    pub fn delete_workspace_repo(&self, ws_id: &str, rel_path: &str) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "DELETE FROM workspace_repos WHERE ws_id = ?1 AND rel_path = ?2",
            params![ws_id, rel_path],
        )? > 0)
    }

    // ---- artifact_versions ----

    pub fn next_artifact_version_num(&self, ws_id: &str, rel_path: &str) -> Result<i64, CasError> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(MAX(version_num), 0) + 1 FROM artifact_versions WHERE ws_id = ?1 AND rel_path = ?2",
            params![ws_id, rel_path],
            |r| r.get(0),
        )?)
    }

    pub fn insert_artifact_version(&self, rec: &ArtifactVersionRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO artifact_versions (version_id, ws_id, rel_path, version_num, title, kind, summary, blob_hash, size_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                rec.version_id, rec.ws_id, rec.rel_path, rec.version_num, rec.title,
                rec.kind, rec.summary, rec.blob_hash, rec.size_bytes, rec.created_at
            ],
        )?;
        self.record_origin(&rec.ws_id, &rec.version_id)
    }

    pub fn get_artifact_version(&self, version_id: &str) -> Result<Option<ArtifactVersionRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{ARTIFACT_VERSION_SELECT} WHERE version_id = ?1"),
                params![version_id],
                row_to_artifact_version,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn get_artifact_version_by_num(
        &self,
        ws_id: &str,
        rel_path: &str,
        version_num: i64,
    ) -> Result<Option<ArtifactVersionRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{ARTIFACT_VERSION_SELECT} WHERE ws_id = ?1 AND rel_path = ?2 AND version_num = ?3"),
                params![ws_id, rel_path, version_num],
                row_to_artifact_version,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_artifact_versions(
        &self,
        ws_id: &str,
        rel_path: Option<&str>,
    ) -> Result<Vec<ArtifactVersionRecord>, CasError> {
        let sql = match rel_path {
            Some(_) => format!("{ARTIFACT_VERSION_SELECT} WHERE ws_id = ?1 AND rel_path = ?2 ORDER BY version_num"),
            None => format!("{ARTIFACT_VERSION_SELECT} WHERE ws_id = ?1 ORDER BY rel_path, version_num"),
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = match rel_path {
            Some(r) => stmt.query_map(params![ws_id, r], row_to_artifact_version)?,
            None => stmt.query_map(params![ws_id], row_to_artifact_version)?,
        };
        collect_rows(rows)
    }

    pub fn update_artifact_version(&self, rec: &ArtifactVersionRecord) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE artifact_versions SET title = ?2, kind = ?3, summary = ?4, blob_hash = ?5, size_bytes = ?6 WHERE version_id = ?1",
            params![rec.version_id, rec.title, rec.kind, rec.summary, rec.blob_hash, rec.size_bytes],
        )? > 0)
    }

    pub fn delete_artifact_version(&self, version_id: &str) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "DELETE FROM artifact_versions WHERE version_id = ?1",
            params![version_id],
        )? > 0)
    }

    // ---- deliveries (atomic aggregate insert + CRUD) ----

    pub fn insert_delivery_tx(
        &self,
        delivery: &DeliveryRecord,
        repos: &[DeliveryRepoRecord],
        artifacts: &[DeliveryArtifactRecord],
    ) -> Result<(), CasError> {
        self.insert_reviewed_delivery(delivery, repos, artifacts, "[]")
    }

    pub fn delivery_review(&self, id: &str) -> Result<Option<String>, CasError> {
        Ok(self
            .conn
            .query_row(
                "SELECT review FROM delivery_reviews WHERE delivery_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn insert_reviewed_delivery(&self, delivery: &DeliveryRecord, repos: &[DeliveryRepoRecord],
        artifacts: &[DeliveryArtifactRecord], review: &str) -> Result<(), CasError> {
        let tx = self.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO deliveries (delivery_id, ws_id, snapshot_id, title, summary, evidence_json, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                delivery.delivery_id, delivery.ws_id, delivery.snapshot_id, delivery.title,
                delivery.summary, delivery.evidence_json, delivery.status, delivery.created_at
            ],
        )?;
        self.record_origin(&delivery.ws_id, &delivery.delivery_id)?;
        tx.execute("INSERT INTO delivery_reviews VALUES (?1,?2)", [&delivery.delivery_id, review])?;
        for r in repos {
            tx.execute(
                "INSERT INTO delivery_repos (delivery_id, rel_path, origin_path, base_commit, head_commit, candidate_commit, candidate_bundle_path, had_uncommitted, commits_ahead, changed_files_json, target_branch)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    r.delivery_id, r.rel_path, r.origin_path, r.base_commit, r.head_commit,
                    r.candidate_commit, r.candidate_bundle_path, r.had_uncommitted, r.commits_ahead,
                    r.changed_files_json, r.target_branch
                ],
            )?;
        }
        for a in artifacts {
            tx.execute(
                "INSERT INTO delivery_artifacts (delivery_id, version_id, rel_path, blob_hash, title, kind, summary, size_bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    a.delivery_id, a.version_id, a.rel_path, a.blob_hash, a.title, a.kind, a.summary, a.size_bytes
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn insert_delivery(&self, rec: &DeliveryRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO deliveries (delivery_id, ws_id, snapshot_id, title, summary, evidence_json, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                rec.delivery_id, rec.ws_id, rec.snapshot_id, rec.title, rec.summary,
                rec.evidence_json, rec.status, rec.created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_delivery(&self, delivery_id: &str) -> Result<Option<DeliveryRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{DELIVERY_SELECT} WHERE delivery_id = ?1"),
                params![delivery_id],
                row_to_delivery,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn latest_active_delivery(&self, ws: &str) -> Result<Option<DeliveryRecord>, CasError> {
        Ok(self.conn.query_row(
            &format!("{DELIVERY_SELECT} WHERE ws_id=?1 AND status IN ('frozen','applied')
                       ORDER BY created_at DESC, delivery_id DESC LIMIT 1"),
            [ws], row_to_delivery,
        ).optional()?)
    }

    /// Retain the immutable plans as preview history. They cannot authorize
    /// applying a retired delivery. The caller holds the exclusive workspace lease.
    pub fn retire_delivery(&self, ws: &str, id: &str) -> Result<bool, CasError> {
        let tx = self.write_transaction()?;
        let changed = tx.execute(
            "UPDATE deliveries SET status='superseded'
               WHERE ws_id=?1 AND delivery_id=?2 AND status='frozen'
               AND NOT EXISTS(SELECT 1 FROM apply_plans WHERE delivery_id=?2
                              AND status IN ('applying','applied'))",
            [ws, id],
        )?;
        if changed == 1 {
            tx.execute("UPDATE workspaces SET updated_at=?2 WHERE ws_id=?1", [ws, &now_rfc3339()])?;
        }
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn list_deliveries(&self, ws_id: Option<&str>) -> Result<Vec<DeliveryRecord>, CasError> {
        let sql = match ws_id {
            Some(_) => format!("{DELIVERY_SELECT} WHERE ws_id = ?1 ORDER BY created_at, delivery_id"),
            None => format!("{DELIVERY_SELECT} ORDER BY created_at, delivery_id"),
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = match ws_id {
            Some(w) => stmt.query_map(params![w], row_to_delivery)?,
            None => stmt.query_map([], row_to_delivery)?,
        };
        collect_rows(rows)
    }

    pub fn update_delivery(&self, rec: &DeliveryRecord) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE deliveries SET title = ?2, summary = ?3, evidence_json = ?4, status = ?5 WHERE delivery_id = ?1",
            params![rec.delivery_id, rec.title, rec.summary, rec.evidence_json, rec.status],
        )? > 0)
    }

    pub fn update_delivery_status(&self, delivery_id: &str, status: &str) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE deliveries SET status = ?2 WHERE delivery_id = ?1",
            params![delivery_id, status],
        )? > 0)
    }

    pub fn delete_delivery(&self, delivery_id: &str) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "DELETE FROM deliveries WHERE delivery_id = ?1",
            params![delivery_id],
        )? > 0)
    }

    pub fn list_delivery_repos(&self, delivery_id: &str) -> Result<Vec<DeliveryRepoRecord>, CasError> {
        let mut stmt = self.conn.prepare(
            &format!("{DELIVERY_REPO_SELECT} WHERE delivery_id = ?1 ORDER BY rel_path"),
        )?;
        let rows = stmt.query_map(params![delivery_id], row_to_delivery_repo)?;
        collect_rows(rows)
    }

    pub fn list_delivery_artifacts(&self, delivery_id: &str) -> Result<Vec<DeliveryArtifactRecord>, CasError> {
        let mut stmt = self.conn.prepare(
            &format!("{DELIVERY_ARTIFACT_SELECT} WHERE delivery_id = ?1 ORDER BY rel_path"),
        )?;
        let rows = stmt.query_map(params![delivery_id], row_to_delivery_artifact)?;
        collect_rows(rows)
    }

    // ---- apply_plans ----

    pub fn insert_apply_plan(&self, rec: &ApplyPlanRecord) -> Result<(), CasError> {
        self.conn.execute(
            "INSERT INTO apply_plans (plan_id, delivery_id, ws_id, mode, target_branch, target_dir, plan_json, status, idempotency_key, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                rec.plan_id, rec.delivery_id, rec.ws_id, rec.mode, rec.target_branch,
                rec.target_dir, rec.plan_json, rec.status, rec.idempotency_key, rec.created_at, rec.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn get_apply_plan(&self, plan_id: &str) -> Result<Option<ApplyPlanRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{APPLY_PLAN_SELECT} WHERE plan_id = ?1"),
                params![plan_id],
                row_to_apply_plan,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn get_apply_plan_by_idempotency_key(&self, key: &str) -> Result<Option<ApplyPlanRecord>, CasError> {
        self.conn
            .query_row(
                &format!("{APPLY_PLAN_SELECT} WHERE idempotency_key = ?1 ORDER BY created_at DESC LIMIT 1"),
                params![key],
                row_to_apply_plan,
            )
            .optional()
            .map_err(CasError::from)
    }

    pub fn list_apply_plans(
        &self,
        delivery_id: Option<&str>,
        ws_id: Option<&str>,
    ) -> Result<Vec<ApplyPlanRecord>, CasError> {
        let sql = match (delivery_id.is_some(), ws_id.is_some()) {
            (true, _) => format!("{APPLY_PLAN_SELECT} WHERE delivery_id = ?1 ORDER BY created_at, plan_id"),
            (false, true) => format!("{APPLY_PLAN_SELECT} WHERE ws_id = ?1 ORDER BY created_at, plan_id"),
            (false, false) => format!("{APPLY_PLAN_SELECT} ORDER BY created_at, plan_id"),
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let param: Option<&str> = delivery_id.or(ws_id);
        let rows = match param {
            Some(v) => stmt.query_map(params![v], row_to_apply_plan)?,
            None => stmt.query_map([], row_to_apply_plan)?,
        };
        collect_rows(rows)
    }

    pub fn update_apply_plan(&self, rec: &ApplyPlanRecord) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE apply_plans SET mode = ?2, target_branch = ?3, target_dir = ?4, plan_json = ?5, status = ?6, idempotency_key = ?7, updated_at = ?8 WHERE plan_id = ?1",
            params![
                rec.plan_id, rec.mode, rec.target_branch, rec.target_dir, rec.plan_json,
                rec.status, rec.idempotency_key, rec.updated_at
            ],
        )? > 0)
    }

    /// A durable Committed journal is the point of no return. Normal confirmation
    /// and crash recovery finish exactly the same transaction.
    pub fn finish_delivery_plan(&self, plan_id: &str) -> Result<(), CasError> {
        let tx = self.unchecked_transaction()?;
        let plan = self.get_apply_plan(plan_id)?
            .ok_or_else(|| CasError::NotFound(format!("delivery plan {plan_id}")))?;
        if !matches!(plan.status.as_str(), "applying" | "applied") {
            return Err(CasError::Journal(format!("cannot finalize {plan_id} in state {}", plan.status)));
        }
        let event_id = format!("ev-{plan_id}");
        if plan.status != "applied" && self.get_apply_event(&event_id)?.is_none() {
            let git = plan.mode == "git";
            let target = if git { plan.target_branch.clone() } else { plan.target_dir.clone() };
            self.insert_apply_event(&ApplyEventRecord {
                event_id,
                ws_id: plan.ws_id,
                kind: if git { "delivery_apply_git" } else { "delivery_apply_directory" }.into(),
                target,
                summary: Some(format!("Applied delivery {} via plan {plan_id}", plan.delivery_id)),
                dry_run: false,
                created_at: now_rfc3339(),
            })?;
        }
        if !self.update_delivery_status(&plan.delivery_id, "applied")?
            || !self.update_apply_plan_status(plan_id, "applied")?
        {
            return Err(CasError::Journal(format!("incomplete references for plan {plan_id}")));
        }
        tx.commit()?;
        Ok(())
    }

    pub fn update_apply_plan_status(&self, plan_id: &str, status: &str) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "UPDATE apply_plans SET status = ?2, updated_at = ?3 WHERE plan_id = ?1",
            params![plan_id, status, now_rfc3339()],
        )? > 0)
    }

    pub fn delete_apply_plan(&self, plan_id: &str) -> Result<bool, CasError> {
        Ok(self.conn.execute(
            "DELETE FROM apply_plans WHERE plan_id = ?1",
            params![plan_id],
        )? > 0)
    }
}
