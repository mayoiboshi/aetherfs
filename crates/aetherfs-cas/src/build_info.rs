use crate::{CURRENT_SCHEMA_VERSION, MetaDb};
use serde::Serialize;
use std::path::Path;

/// The migration range is distinct from what a read-only client can open.
#[derive(Debug, Serialize)]
pub struct BuildInfo {
    pub version: &'static str,
    pub commit: &'static str,
    pub source_id: &'static str,
    pub channel: &'static str,
    pub schema_min: i32,
    pub schema_max: i32,
    pub migrates_from: [i32; 2],
    pub database_schema: Option<i32>,
    pub database_state: &'static str,
}

impl BuildInfo {
    pub fn new(dev: bool, schema: Option<i32>) -> Self {
        let database_state = match schema {
            None => "unchecked",
            Some(CURRENT_SCHEMA_VERSION) => "ready",
            Some(v) if (0..CURRENT_SCHEMA_VERSION).contains(&v) => "upgrade_required",
            Some(_) => "unsupported",
        };
        Self {
            version: env!("CARGO_PKG_VERSION"),
            commit: env!("AFS_SOURCE_COMMIT"),
            source_id: env!("AFS_SOURCE_ID"),
            channel: if dev { "development" } else { "stable" },
            schema_min: CURRENT_SCHEMA_VERSION,
            schema_max: CURRENT_SCHEMA_VERSION,
            migrates_from: [0, CURRENT_SCHEMA_VERSION - 1],
            database_schema: schema,
            database_state,
        }
    }

    pub fn probe(dev: bool, root: &Path) -> Self {
        let path = root.join("meta.db");
        let mut info = Self::new(dev, None);
        info.database_state = match path.try_exists() {
            Ok(false) => "missing",
            Ok(true) if path.is_file() => match MetaDb::probe_version(&path) {
                Ok(version) => return Self::new(dev, Some(version)),
                Err(_) => "unreadable",
            },
            _ => "unreadable",
        };
        info
    }
}
