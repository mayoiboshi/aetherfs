//! Workbench projection. A delivery stays immutable. An apply plan records
//! what was requested, and only a successful confirmation records delivery.
use aetherfs_cas::{ApplyPlanRecord, CasError, DeliveryRecord, MetaDb};
use aetherfs_workspace::DeliveryDetail;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Serialize)]
struct Step {
    plan_id: String,
    mode: String,
    target_branch: Option<String>,
    target_dir: Option<String>,
    status: String,
    updated_at: String,
}

impl From<&ApplyPlanRecord> for Step {
    fn from(p: &ApplyPlanRecord) -> Self {
        Self {
            plan_id: p.plan_id.clone(),
            mode: p.mode.clone(),
            target_branch: p.target_branch.clone(),
            target_dir: p.target_dir.clone(),
            status: p.status.clone(),
            updated_at: p.updated_at.clone(),
        }
    }
}

fn delivered(status: &str) -> bool {
    matches!(status, "applied" | "completed")
}

fn progress(record: &DeliveryRecord, steps: &[Step]) -> Value {
    if record.is_revoked() {
        return json!({
            "stage":"revoked", "applied_count":0, "primary":null,
            "latest_attempt":null, "can_revoke":false
        });
    }
    let by_time = |p: &&Step, q: &&Step| {
        p.updated_at
            .cmp(&q.updated_at)
            .then(p.plan_id.cmp(&q.plan_id))
    };
    let last = steps.iter().max_by(by_time);
    let successes = steps.iter().filter(|p| delivered(&p.status));
    let applied_count = successes.clone().count();
    let applied = successes.max_by(by_time);
    // A new preview or failed retry must never undo an earlier delivery.
    // Conversely, an old abandoned preview is not the latest result.
    let stage = if applied.is_some() || delivered(&record.status) {
        "applied"
    } else if last.is_some_and(|p| p.status == "planned") {
        "planned"
    } else {
        "frozen"
    };
    let primary = if stage == "applied" { applied } else { last };
    json!({
        "stage":stage, "applied_count":applied_count,"primary":primary,
        "can_revoke":stage != "applied" && !steps.iter().any(|p| p.status == "applying"),
        "latest_attempt":last.filter(|p| !delivered(&p.status)),
    })
}

/// Get the sidebar state in one query. Never load plan_json (it can contain
/// thousands of file names) or start Git for an entire workspace's history.
pub(crate) fn list(db: &MetaDb, ws: &str, records: &[DeliveryRecord]) -> Result<Value, CasError> {
    let mut plans = HashMap::<String, Vec<Step>>::new();
    if !records.is_empty() {
        let sql = "SELECT p.delivery_id, p.plan_id, p.mode, p.target_branch,
                          p.target_dir, p.status, p.updated_at
                     FROM deliveries d JOIN apply_plans p ON p.delivery_id = d.delivery_id
                    WHERE d.ws_id = ?1 AND p.ws_id = d.ws_id";
        let mut stmt = db.connection().prepare(sql)?;
        let rows = stmt.query_map([ws], |r| {
            Ok((
                r.get::<_, String>(0)?,
                Step {
                    plan_id: r.get(1)?,
                    mode: r.get(2)?,
                    target_branch: r.get(3)?,
                    target_dir: r.get(4)?,
                    status: r.get(5)?,
                    updated_at: r.get(6)?,
                },
            ))
        })?;
        for row in rows {
            let (did, step) = row?;
            plans.entry(did).or_default().push(step);
        }
    }
    let deliveries: Vec<_> = records
        .iter()
        .map(|record| {
            let mut value = json!(record);
            value["progress"] = progress(
                record,
                plans.get(&record.delivery_id).map_or(&[], Vec::as_slice),
            );
            value
        })
        .collect();
    Ok(json!({"count":records.len(),"deliveries":deliveries}))
}

/// Only the requested delivery gets live repository checks, on demand.
pub(crate) fn detail(detail: DeliveryDetail) -> Value {
    let steps: Vec<_> = detail.plans.iter().map(Step::from).collect();
    let projection = progress(&detail.delivery, &steps);
    let mut value = json!(detail);
    for (idx, plan) in detail.plans.iter().enumerate() {
        if plan.mode == "git"
            && (delivered(&plan.status)
                || projection["latest_attempt"]["plan_id"].as_str() == Some(plan.plan_id.as_str()))
        {
            value["plans"][idx]["git_targets"] = json!(detail.git_destinations(plan));
        }
    }
    value["delivery"]["progress"] = projection;
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(status: &str) -> DeliveryRecord {
        DeliveryRecord {
            delivery_id: "del-a".into(),
            ws_id: "ws-a".into(),
            snapshot_id: "snap-a".into(),
            title: "Release".into(),
            summary: String::new(),
            evidence_json: "[]".into(),
            status: status.into(),
            created_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    fn step(n: u32, status: &str) -> Step {
        Step {
            plan_id: format!("plan-{n}"),
            mode: "git".into(),
            target_branch: Some(format!("review/{n}")),
            target_dir: None,
            status: status.into(),
            updated_at: format!("2026-01-01T00:00:{n:02}Z"),
        }
    }

    #[test]
    fn preview_or_failure_cannot_relabel_an_earlier_success() {
        for status in ["planned", "failed", "compensated", "applying"] {
            let steps = [step(3, status), step(1, "applied"), step(2, "applied")];
            let p = progress(&record("applied"), &steps);
            assert_eq!(p["stage"], "applied");
            assert_eq!(p["applied_count"], 2);
            assert_eq!(p["primary"]["target_branch"], "review/2");
            assert_eq!(p["latest_attempt"]["status"], status);
        }
    }
    #[test]
    fn stale_or_interrupted_plan_is_not_a_completed_delivery() {
        let d = record("frozen");
        assert_eq!(progress(&d, &[])["stage"], "frozen");
        assert_eq!(progress(&d, &[step(1, "planned")])["stage"], "planned");
        for status in ["failed", "compensated", "applying"] {
            let p = progress(&d, &[step(1, "planned"), step(2, status)]);
            assert_eq!(p["stage"], "frozen");
            assert_eq!(p["latest_attempt"]["status"], status);
            assert_eq!(p["applied_count"], 0);
        }
        let old = progress(&record("applied"), &[]);
        assert_eq!(old["stage"], "applied");
        assert!(old["primary"].is_null());
    }
}
