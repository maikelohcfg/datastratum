//! Bounded review of a selected saved pair. Every read uses its verified transaction.
use super::{
    Cached, Connection, Kind, OptionalExtension, Result, SnapshotReceipt, Snapshots, error,
    invalid, read_content, read_receipt, unavailable, uuid,
};
use datastratum_application::comparison::migration::MigrationPlan;
use datastratum_core::{
    MigrationPlanPage, MigrationPlanState as State, MigrationSection, MigrationSqlPage,
};
use sha2::{Digest, Sha256};

const ROWS: usize = 32;
const CHUNK: usize = 32 * 1024;

pub(super) struct BoundPlan {
    plan: MigrationPlan,
    fingerprint: String,
}

fn saved_origin(db: &Connection, id: &str) -> Result<(u32, String)> {
    db.query_row(
        "SELECT seq,origin FROM captures WHERE id=?1 AND length(CAST(origin AS BLOB))<=8192
         AND json_array_length(origin)=11 AND json_extract(origin,'$[0]')=1
         AND json_type(origin,'$[3]')='text'
         AND json_type(origin,'$[4]')='integer' AND json_extract(origin,'$[4]') BETWEEN 1 AND 65535
         AND json_type(origin,'$[6]')='integer' AND json_extract(origin,'$[6]') BETWEEN 1 AND 4294967295",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).map_err(|_| unavailable())
}

fn newest_changed_target(
    db: &Connection,
    target: &SnapshotReceipt,
) -> Result<Option<SnapshotReceipt>> {
    let (current, origin) = saved_origin(db, &target.id)?;
    // Sequence is per exact origin, including coverage. Compare the newest
    // head of both indexed coverage groups using the global insertion seq.
    let mut latest = (current, target.id.clone());
    for coverage in ["captured_scope", "limited"] {
        let head: Option<(u32, String)> = db.query_row(
            "SELECT seq,id FROM captures WHERE origin=json_set(?1,'$[10]',?2) ORDER BY sequence DESC LIMIT 1",
            [&origin, coverage], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(|_| unavailable())?;
        if let Some(head) = head.filter(|h| h.0 > latest.0) {
            latest = head;
        }
    }
    if latest.0 == current {
        return Ok(None);
    }
    let receipt = read_receipt(db, uuid(&latest.1)?)?;
    read_content(db, &receipt)?;
    Ok((receipt.fingerprint != target.fingerprint).then_some(receipt))
}

impl Cached {
    fn newer_target(&self, db: &Connection) -> Result<Option<&SnapshotReceipt>> {
        self.newer
            .get_or_init(|| newest_changed_target(db, &self.target))
            .as_ref()
            .map(Option::as_ref)
            .map_err(Clone::clone)
    }
    fn bound_plan(&self, db: &Connection) -> Result<&BoundPlan> {
        self.plan
            .get_or_init(|| {
                let plan = self
                    .comparison
                    .migration_plan()
                    .ok_or_else(|| invalid("The capture pair lacks complete planning coverage."))?;
                if plan.sql.len() > datastratum_postgres::snapshot::BYTE_LIMIT {
                    return Err(error(
                        Kind::Limit,
                        "The generated transaction exceeds the review size limit.",
                    ));
                }
                let mut hash = Sha256::new();
                serde_json::to_writer(
                    &mut hash,
                    &(
                        "postgresql-migration-plan-v1",
                        &self.reference,
                        saved_origin(db, &self.reference.id)?.1,
                        &self.target,
                        saved_origin(db, &self.target.id)?.1,
                        &plan.steps,
                        &plan.omissions,
                        &plan.sql,
                    ),
                )
                .map_err(|_| unavailable())?;
                Ok(BoundPlan {
                    plan,
                    fingerprint: format!("{:x}", hash.finalize()),
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    pub(super) fn external_plan_fingerprint(&self, db: &Connection) -> Result<Option<String>> {
        if self.state(db)? != State::Ready {
            return Ok(None);
        }
        let bound = self.bound_plan(db)?;
        Ok((!bound.plan.steps.is_empty()).then(|| bound.fingerprint.clone()))
    }

    fn state(&self, db: &Connection) -> Result<State> {
        if self.newer_target(db)?.is_some() {
            return Ok(State::Stale);
        }
        if self.comparison.planning_limited() {
            return Ok(State::Limited);
        }
        let plan = &self.bound_plan(db)?.plan;
        if plan.steps.is_empty() && plan.omissions.is_empty() {
            Ok(State::Matching)
        } else {
            Ok(State::Ready)
        }
    }
}

/// Step numbers that remove a target object. Applying requires confirming exactly these.
pub(in crate::workbench::snapshots) fn destructive_steps(
    steps: &[datastratum_core::MigrationStep],
) -> Vec<u32> {
    steps
        .iter()
        .filter(|s| s.risk.destructive)
        .map(|s| s.number)
        .collect()
}

fn rows<T: Clone + serde::Serialize>(items: &[T], offset: u32) -> Result<(Vec<T>, Option<u32>)> {
    let start = offset as usize;
    let tail = items
        .get(start..)
        .ok_or_else(|| invalid("The requested plan page is outside this section."))?;
    let mut count = 0;
    let mut bytes = 0;
    for row in tail.iter().take(ROWS) {
        bytes += serde_json::to_vec(row).map_err(|_| unavailable())?.len() + 1;
        if bytes > 48 * 1024 {
            break;
        }
        count += 1;
    }
    if count == 0 && !tail.is_empty() {
        return Err(error(
            Kind::Limit,
            "A plan item exceeds the review page size limit.",
        ));
    }
    Ok((
        tail[..count].to_vec(),
        (count < tail.len()).then_some(offset + count as u32),
    ))
}

#[tauri::command]
pub(crate) async fn migration_plan_page(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
    section: MigrationSection,
    offset: u32,
) -> Result<MigrationPlanPage> {
    crate::usage_statistics::feature(
        datastratum_core::UsageFeature::Migration,
        datastratum_core::UsageEngine::Postgresql,
    );
    snapshots
        .with_saved_pair(reference_id, target_id, move |pair, db| {
            let state = pair.state(db)?;
            let mut page = MigrationPlanPage {
                reference_id: pair.reference.id.clone(),
                target_id: pair.target.id.clone(),
                reference_fingerprint: pair.reference.fingerprint.clone(),
                target_fingerprint: pair.target.fingerprint.clone(),
                plan_fingerprint: None,
                state,
                newer_target: pair.newer_target(db)?.cloned(),
                step_count: 0,
                omission_count: 0,
                uncertain_count: pair.comparison.uncertain_count(),
                destructive_steps: vec![],
                transaction_count: 0,
                section,
                offset,
                steps: vec![],
                omissions: vec![],
                next_offset: None,
            };
            if state == State::Ready {
                let bound = pair.bound_plan(db)?;
                page.plan_fingerprint = Some(bound.fingerprint.clone());
                page.step_count = bound.plan.steps.len() as u32;
                page.omission_count = bound.plan.omissions.len() as u32;
                page.destructive_steps = destructive_steps(&bound.plan.steps);
                page.transaction_count = bound
                    .plan
                    .steps
                    .iter()
                    .map(|s| s.transaction)
                    .max()
                    .unwrap_or(0);
                match section {
                    MigrationSection::Steps => {
                        (page.steps, page.next_offset) = rows(&bound.plan.steps, offset)?
                    }
                    MigrationSection::Omissions => {
                        (page.omissions, page.next_offset) = rows(&bound.plan.omissions, offset)?
                    }
                }
            }
            Ok(page)
        })
        .await
}

#[tauri::command]
pub(crate) async fn migration_plan_sql(
    snapshots: tauri::State<'_, Snapshots>,
    reference_id: String,
    target_id: String,
    plan_fingerprint: String,
    offset: u32,
) -> Result<MigrationSqlPage> {
    if plan_fingerprint.len() != 64 {
        return Err(invalid("Choose a current plan fingerprint."));
    }
    snapshots
        .with_saved_pair(reference_id, target_id, move |pair, db| {
            if pair.state(db)? != State::Ready {
                return Err(error(
                    Kind::Stale,
                    "Full SQL requires a current plan with supported steps.",
                ));
            }
            let bound = pair.bound_plan(db)?;
            if plan_fingerprint != bound.fingerprint {
                return Err(error(
                    Kind::Stale,
                    "This fingerprint does not belong to the selected capture pair and plan.",
                ));
            }
            let sql = &bound.plan.sql;
            let start = offset as usize;
            if start >= sql.len() || !sql.is_char_boundary(start) {
                return Err(invalid("There is no SQL at this byte offset."));
            }
            let mut end = sql.len().min(start + CHUNK);
            while !sql.is_char_boundary(end) {
                end -= 1;
            }
            Ok(MigrationSqlPage {
                reference_id: pair.reference.id.clone(),
                target_id: pair.target.id.clone(),
                plan_fingerprint,
                offset,
                text: sql[start..end].to_owned(),
                next_offset: (end < sql.len()).then_some(end as u32),
            })
        })
        .await
}

pub(in crate::workbench::snapshots) fn application_plan(
    pair: &Cached,
    db: &Connection,
    expected: &str,
) -> Result<super::super::apply::Reviewed> {
    if pair.state(db)? != State::Ready {
        return Err(error(
            Kind::Stale,
            "The reviewed plan is no longer current. Review its comparison again.",
        ));
    }
    let bound = pair.bound_plan(db)?;
    if bound.fingerprint != expected || bound.plan.steps.is_empty() {
        return Err(invalid("Choose the current reviewed transaction."));
    }
    let (_, encoded) = saved_origin(db, &pair.target.id)?;
    let (_, _, _, host, port, server, database_oid, database, role, schema, _): (
        u32,
        String,
        u32,
        String,
        u16,
        String,
        u32,
        String,
        String,
        String,
        datastratum_core::SnapshotCoverage,
    ) = serde_json::from_str(&encoded).map_err(|_| unavailable())?;
    let schema_oid = db
        .query_row(
            "SELECT schema_oid FROM captures WHERE id=?1",
            [&pair.target.id],
            |r| r.get(0),
        )
        .map_err(|_| unavailable())?;
    Ok(super::super::apply::Reviewed {
        reference: pair.reference.clone(),
        target: pair.target.clone(),
        fingerprint: bound.fingerprint.clone(),
        host,
        port,
        route: None,
        authority: None,
        native: datastratum_postgres::migration::Target {
            database,
            schema,
            role,
            server,
            database_oid,
            schema_oid,
            fingerprint: pair.target.fingerprint.clone(),
        },
        steps: bound.plan.steps.clone(),
        omissions: bound.plan.omissions.clone(),
        statement_bound: Default::default(),
        sql: bound.plan.sql.clone(),
    })
}

pub(in crate::workbench::snapshots) fn still_current(
    db: &Connection,
    receipt: &SnapshotReceipt,
) -> Result<()> {
    if &read_receipt(db, uuid(&receipt.id)?)? != receipt
        || newest_changed_target(db, receipt)?.is_some()
    {
        return Err(error(
            Kind::Stale,
            "A newer target capture differs. Review the current comparison.",
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(in crate::workbench::snapshots) fn test_plan(
    pair: &Cached,
    db: &Connection,
) -> Result<super::super::apply::Reviewed> {
    application_plan(pair, db, &pair.bound_plan(db)?.fingerprint)
}
