//! Reference accounting for an explicit history preview. No polling, no walks of mounted inputs.
use crate::{CasError, MetaDb, validate_hash};
use rusqlite::{Transaction, params};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct HistoryContent {
    pub allocated: u64,
    /// One owner per manifest, even when a blob is used by many paths in that manifest.
    pub owners: BTreeSet<String>,
    pub other_workspaces: BTreeSet<String>,
    pub example: String,
    pub published: bool,
}
#[derive(Default)]
pub struct HistoryUsage {
    pub blobs: BTreeMap<String, HistoryContent>,
    pub scratch: BTreeMap<String, (u64, u64)>,
    pub protected: BTreeMap<String, &'static str>,
    pub aliases: BTreeMap<String, String>,
}

impl MetaDb {
    pub fn history_usage(&self, ws: &str) -> Result<HistoryUsage, CasError> {
        let db = self.connection();
        let mut out = HistoryUsage::default();
        let mut aliases=db.prepare("SELECT a.snap_id,a.owner,p.ws_id FROM snapshot_aliases a
            JOIN snapshots s ON s.snap_id=a.snap_id JOIN snapshots p ON p.snap_id=a.owner WHERE s.ws_id=?1")?;
        for row in aliases.query_map([ws], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (id, owner, w) = row?;
            if w != ws {
                return Err(CasError::InvalidInput("Inconsistent manifest owner".into()));
            }
            out.aliases.insert(id, owner);
        }
        let mut guard=db.prepare("SELECT parent_snap_id,'fork' FROM snapshots WHERE ws_id<>?1 AND parent_snap_id IS NOT NULL
            UNION ALL SELECT head_snapshot_id,'head' FROM workspaces WHERE head_snapshot_id IS NOT NULL
            UNION ALL SELECT s.parent_snap_id,'delivery_parent' FROM snapshots s JOIN deliveries d ON d.snapshot_id=s.snap_id
                WHERE s.ws_id=?1 AND s.parent_snap_id IS NOT NULL
            UNION ALL SELECT snapshot_id,'delivery' FROM deliveries")?;
        for row in guard.query_map([ws], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (key, reason) = row?;
            out.protected.insert(
                key,
                match reason.as_str() {
                    "delivery" => "delivery",
                    "delivery_parent" => "delivery_parent",
                    "head" => "head",
                    _ => "fork",
                },
            );
        }
        let mut scratch = db.prepare(
            "SELECT e.snap_id,count(*),sum(e.size_bytes) FROM snapshot_entries e
          JOIN snapshots s ON e.snap_id=s.snap_id WHERE s.ws_id=?1 AND e.scope='work'
          AND e.kind='file' AND e.rel_path GLOB 'scratch/*' GROUP BY e.snap_id",
        )?;
        for pair in scratch.query_map([ws], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))? {
            let (k, v) = pair?;
            out.scratch.insert(k, v);
        }
        // Match GC's file, Git, published-version and delivery roots. Shared assets and
        // env: entries have their own storage pools and go through separate release flows.
        let mut local=db.prepare("WITH wanted(id,hash,path) AS (
            SELECT e.snap_id,e.blob_hash,e.rel_path FROM snapshots s JOIN snapshot_entries e ON e.snap_id=s.snap_id WHERE s.ws_id=?1
            UNION ALL SELECT g.snap_id,json_extract(j.value,'$.blob_hash'),json_extract(j.value,'$.rel_path') FROM snapshots s JOIN snapshot_git g
            ON s.snap_id=g.snap_id, json_each(g.manifest) j WHERE s.ws_id=?1)
            SELECT id,w.hash,b.allocated_bytes,w.path FROM wanted w LEFT JOIN blobs b ON b.hash=w.hash
            WHERE w.hash IS NOT NULL AND w.hash NOT LIKE 'env:%'")?;
        let mut rows = local.query([ws])?;
        while let Some(r) = rows.next()? {
            let hash: String = r.get(1)?;
            validate_hash(&hash)?;
            let size = r
                .get::<_, Option<u64>>(2)?
                .ok_or_else(|| CasError::NotFound(format!("missing blob metadata: {hash}")))?;
            let entry = out.blobs.entry(hash).or_default();
            entry.allocated = size;
            let path: String = r.get(3)?;
            if entry.example.is_empty() || path < entry.example {
                entry.example = path
            }
            entry.owners.insert(r.get(0)?);
        }
        if out.blobs.is_empty() {
            return Ok(out);
        }
        let mut others=db.prepare("SELECT e.blob_hash,s.ws_id FROM snapshot_entries e JOIN snapshots s ON e.snap_id=s.snap_id WHERE s.ws_id<>?1
            UNION ALL SELECT json_extract(j.value,'$.blob_hash'),s.ws_id FROM snapshot_git g JOIN snapshots s ON g.snap_id=s.snap_id,
                json_each(g.manifest) j WHERE s.ws_id<>?1
            UNION ALL SELECT blob_hash,NULL FROM artifacts
            UNION ALL SELECT blob_hash,NULL FROM artifact_versions
            UNION ALL SELECT blob_hash,NULL FROM delivery_artifacts")?;
        let mut rows = others.query([ws])?;
        while let Some(r) = rows.next()? {
            if let Some(k) = r.get::<_, Option<String>>(0)?
                && let Some(blob) = out.blobs.get_mut(&k)
            {
                if let Some(id) = r.get::<_, Option<String>>(1)? {
                    blob.other_workspaces.insert(id);
                } else {
                    blob.published = true
                }
            }
        }
        Ok(out)
    }

    /// Called inside the transaction in which the confirmation was rechecked.
    /// Reconnect surviving children to their nearest surviving ancestor, never
    /// change a frozen delivery or a different workspace's lineage.
    pub fn prune_history_tx(
        tx: &Transaction<'_>,
        ws: &str,
        ids: &[String],
    ) -> Result<(), CasError> {
        for id in ids {
            let (owner,parent,protected):(String,Option<String>,bool)=tx.query_row(
                "SELECT s.ws_id,s.parent_snap_id,
                    EXISTS(SELECT 1 FROM deliveries WHERE snapshot_id=s.snap_id)
                    OR EXISTS(SELECT 1 FROM workspaces WHERE head_snapshot_id=s.snap_id)
                    OR EXISTS(SELECT 1 FROM snapshots child WHERE child.parent_snap_id=s.snap_id AND
                        (child.ws_id<>s.ws_id OR EXISTS (SELECT 1 FROM deliveries WHERE snapshot_id=child.snap_id)))
                 FROM snapshots s WHERE s.snap_id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
            if owner != ws || protected {
                return Err(CasError::InvalidInput(
                    "A protected snapshot cannot expire".into(),
                ));
            }
            tx.execute(
                "UPDATE snapshots SET parent_snap_id=?1 WHERE ws_id=?2 AND parent_snap_id=?3",
                params![parent, ws, id],
            )?;
            if !Self::delete_snapshot_tx(tx, id)? {
                return Err(CasError::NotFound(id.clone()));
            }
        }
        Ok(())
    }
}
