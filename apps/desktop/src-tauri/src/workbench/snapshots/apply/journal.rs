//! The unique claim and commit intent survive process failure and concurrent desktop instances.
pub(super) use super::super::lease::WorkerLock;
use super::*;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

fn encode<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|_| storage())
}
fn decode<T: serde::de::DeserializeOwned>(value: String) -> Result<T> {
    serde_json::from_str(&value).map_err(|_| storage())
}

fn active(s: Phase) -> bool {
    matches!(
        s,
        Phase::Running | Phase::Cancelling | Phase::Committing | Phase::Validating
    )
}
fn write(db: &Connection, s: &Status) -> Result<()> {
    let terminal_proof = matches!(
        s.verification,
        Verification::Expected | Verification::Baseline | Verification::Different
    );
    // A new reviewed pair may proceed after a definite outcome. The original
    // pair is always single-use. Only a possibly dispatched COMMIT needs this
    // cross-plan exclusion until a fresh independent observation is complete.
    let open = active(s.phase) || (s.phase == Phase::Unknown && !terminal_proof);
    let outcome =
        (!active(s.phase) && s.verification == Verification::Unchecked).then_some(&s.message);
    let n = db
        .execute(
            "UPDATE migration_runs SET status=?1,open_scope=?2,outcome_message=coalesce(outcome_message,?4) WHERE id=?3",
            params![encode(s)?, open, s.run_id, outcome],
        )
        .map_err(|_| storage())?;
    if n != 1 {
        return Err(stale());
    }
    Ok(())
}

pub(super) fn status(db: &Connection, key: &Pair) -> Result<Option<Status>> {
    let body: Option<String> = db
        .query_row(
            "SELECT status FROM migration_runs WHERE reference_id=?1 AND target_id=?2",
            params![key.0, key.1],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| storage())?;
    let Some(mut s) = body.map(decode::<Status>).transpose()? else {
        return Ok(None);
    };
    upgrade(&mut s);
    Ok(Some(s))
}

/// Earlier builds counted a statement as completed once it ran and kept no
/// per-transaction outcome. Only a committed run had committed them all.
fn upgrade(s: &mut Status) {
    if s.transactions.is_empty() && s.executed_steps < s.completed_steps {
        s.executed_steps = s.completed_steps;
        if s.phase != Phase::Committed {
            s.completed_steps = 0;
        }
    }
}

pub(super) async fn recover(snaps: &Snapshots, key: Pair) -> Result<Option<Status>> {
    let directory = snaps.apply.directory.clone();
    snaps
        .local()?
        .call(move |db| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| storage())?;
            let Some(mut s) = status(&tx, &key)? else {
                return Ok(None);
            };
            let run = uuid(s.run_id.as_deref().ok_or_else(storage)?)?;
            if active(s.phase) && !WorkerLock::alive(&directory, "migration", run)? {
                stopped(&mut s);
                write(&tx, &s)?;
            }
            tx.commit().map_err(|_| storage())?;
            Ok(Some(s))
        })
        .await
}

/// The original writer is gone. Only a COMMIT that may have been dispatched
/// leaves an unknown outcome. The acknowledged main COMMIT was journaled
/// before validation started, so it is reported as committed. Never retried.
fn stopped(s: &mut Status) {
    if s.phase == Phase::Validating {
        // A validation transaction never received COMMIT, so the server aborted it.
        s.phase = Phase::Partial;
        settle(s, &[Tx::NotStarted, Tx::Open], Tx::NotCommitted);
        s.message = format!(
            "The original desktop stopped during validation, before its COMMIT. The first transaction committed and its steps are in place. {}",
            super::worker::PARTIAL_RECOVERY
        );
    } else if s.phase == Phase::Committing {
        s.phase = Phase::Unknown;
        let validation = s.transactions.get(1) == Some(&Tx::Committing);
        settle(s, &[Tx::Committing], Tx::Unknown);
        s.message = if validation {
            format!(
                "The original desktop stopped while awaiting PostgreSQL’s reply to the validation COMMIT. {} Verify from a fresh connection.",
                transaction_summary(&s.transactions)
            )
        } else {
            "The original desktop stopped while awaiting the commit reply. Verify from a fresh connection.".into()
        };
    } else {
        s.phase = Phase::Failed;
        settle(s, &[Tx::Open, Tx::Committing], Tx::NotCommitted);
        s.message = "The original desktop stopped before dispatching COMMIT. Verify the target from a fresh connection.".into();
    }
}

pub(super) async fn claim(
    snaps: &Snapshots,
    plan: Arc<Reviewed>,
    writer: Writer,
    s: Status,
) -> Result<(Status, bool)> {
    snaps.local()?.call(move |db| {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|_|storage())?;
        if let Some(existing) = status(&tx, &s.pair())? {
            return Ok((existing, false));
        }
        comparison::migration::still_current(&tx, &plan.target)?;
        let scope = encode(&(&plan.host, plan.port, &plan.native.database, &plan.route,
            &plan.native.server, plan.native.database_oid, &plan.native.schema))?;
        let busy = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM migration_runs WHERE physical_scope=?1 AND open_scope=1)",
            [&scope], |row| row.get::<_,bool>(0)
        ).map_err(|_| storage())?;
        if busy {
            return Err(error(Kind::Denied,"A previous migration on this target still needs a fresh verification. Open its reviewed capture pair."));
        }
        tx.execute(
            "INSERT INTO migration_runs(id,reference_id,target_id,plan_hash,physical_scope,open_scope,status,writer,plan,script)
             VALUES(?1,?2,?3,?4,?5,1,?6,?7,?8,?9)",
            params![s.run_id, s.reference_id, s.target_id, s.plan_fingerprint, scope,
                encode(&s)?, encode(&writer)?, encode(plan.as_ref())?, plan.sql.as_bytes()]
        ).map_err(|_| storage())?;
        tx.commit().map_err(|_| storage())?;
        Ok((s, true))
    }).await
}

pub(super) async fn payload(snaps: &Snapshots, key: Pair) -> Result<Option<(Reviewed, Writer)>> {
    snaps
        .local()?
        .call(move |db| {
            let row: Option<(String, String)> = db
                .query_row(
                    "SELECT plan,writer FROM migration_runs WHERE reference_id=?1 AND target_id=?2",
                    params![key.0, key.1],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|_| storage())?;
            row.map(|(p, w)| Ok((decode(p)?, decode(w)?))).transpose()
        })
        .await
}

pub(super) async fn update<F>(
    snaps: &Snapshots,
    key: Pair,
    run: String,
    change: F,
) -> Result<Status>
where
    F: FnOnce(&Connection, &mut Status) -> Result<()> + Send + 'static,
{
    snaps
        .local()?
        .call(move |db| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|_| storage())?;
            let mut s = status(&tx, &key)?.ok_or_else(stale)?;
            if s.run_id.as_deref() != Some(&run) {
                return Err(stale());
            }
            change(&tx, &mut s)?;
            write(&tx, &s)?;
            tx.commit().map_err(|_| storage())?;
            Ok(s)
        })
        .await
}

pub(super) fn put_proof(db: &Connection, run: &str, proof: &[(Section, Item)]) -> Result<()> {
    db.execute("DELETE FROM migration_observations WHERE run_id=?1", [run])
        .map_err(|_| storage())?;
    let mut counts = [0u32; 3];
    let mut statement = db
        .prepare_cached(
            "INSERT INTO migration_observations(run_id,section,ordinal,item) VALUES(?1,?2,?3,?4)",
        )
        .map_err(|_| storage())?;
    for (section, item) in proof {
        let (i, kind) = section_key(*section);
        statement
            .execute(params![run, kind, counts[i], encode(item)?])
            .map_err(|_| storage())?;
        counts[i] += 1;
    }
    Ok(())
}
fn section_key(s: Section) -> (usize, &'static str) {
    match s {
        Section::Steps => (0, "steps"),
        Section::Omissions => (1, "omissions"),
        Section::Unexpected => (2, "unexpected"),
    }
}
pub(super) async fn proof_page(
    snaps: &Snapshots,
    run: String,
    section: Section,
    offset: u32,
) -> Result<(Vec<Item>, Option<u32>)> {
    snaps
        .local()?
        .call(move |db| read_proof_page(db, &run, section, offset))
        .await
}

fn read_proof_page(
    db: &Connection,
    run: &str,
    section: Section,
    offset: u32,
) -> Result<(Vec<Item>, Option<u32>)> {
    // Several reviewed steps can produce the same final observation. Collapse
    // identical stored facts before paging, without altering the receipt.
    let mut query = db
        .prepare_cached(
            "SELECT item FROM migration_observations WHERE run_id=?1 AND section=?2
             GROUP BY item COLLATE BINARY ORDER BY min(ordinal) LIMIT 33 OFFSET ?3",
        )
        .map_err(|_| storage())?;
    let results = query
        .query_map(params![run, section_key(section).1, offset], |row| {
            row.get::<_, String>(0)
        })
        .map_err(|_| storage())?;
    let mut page = Vec::new();
    let mut bytes = 0;
    for item in results {
        let item = item.map_err(|_| storage())?;
        if page.len() == 32 || (bytes + item.len() > 512 * 1024 && !page.is_empty()) {
            let next = offset + page.len() as u32;
            return Ok((page, Some(next)));
        }
        bytes += item.len();
        page.push(decode(item)?);
    }
    Ok((page, None))
}

pub(super) async fn sql_page(
    snaps: &Snapshots,
    key: Pair,
    hash: String,
    offset: u32,
) -> Result<Option<MigrationSqlPage>> {
    snaps
        .local()?
        .call(move |db| {
            let row: Option<(String, u32, Vec<u8>)> = db
                .query_row(
                    "SELECT plan_hash,length(script),substr(script,?3,32768) FROM migration_runs
             WHERE reference_id=?1 AND target_id=?2",
                    params![key.0, key.1, i64::from(offset) + 1],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|_| storage())?;
            let Some((stored, len, bytes)) = row else {
                return Ok(None);
            };
            if stored != hash {
                return Err(stale());
            }
            if offset >= len {
                return Err(error(Kind::Invalid, "Invalid SQL byte offset."));
            }
            let chunk = match std::str::from_utf8(&bytes) {
                Ok(text) => text,
                Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => {
                    std::str::from_utf8(&bytes[..e.valid_up_to()]).map_err(|_| storage())?
                }
                _ => {
                    return Err(error(
                        Kind::Invalid,
                        "Choose a valid UTF-8 SQL byte offset.",
                    ));
                }
            };
            let end = offset + chunk.len() as u32;
            Ok(Some(MigrationSqlPage {
                reference_id: key.0,
                target_id: key.1,
                plan_fingerprint: hash,
                offset,
                text: chunk.into(),
                next_offset: (end < len).then_some(end),
            }))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::{
        ComparisonKind, ComparisonObject, MigrationBlocking, MigrationDataAccess, MigrationStepKind,
    };

    #[test]
    fn fresh_evidence_pages_keep_distinct_facts_in_first_observation_order() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE captures(id TEXT PRIMARY KEY);
             INSERT INTO captures VALUES('ref'),('target');",
        )
        .unwrap();
        db.execute_batch(include_str!("journal.sql")).unwrap();
        db.execute_batch(
            "INSERT INTO migration_runs(id,reference_id,target_id,plan_hash,physical_scope,open_scope,status,writer,script,plan)
             VALUES('run','ref','target','plan','fixture',0,'{}','{}',x'00','{}');",
        )
        .unwrap();
        let indexed = |name: String| Item {
            object: ComparisonObject {
                table: "orders".into(),
                kind: ComparisonKind::Index,
                name,
            },
            label: "Rebuild · Drop · Rename".into(),
            expected: "CREATE INDEX …".into(),
            observed: Some("CREATE INDEX …".into()),
            matches: Some(true),
        };
        let mut stored: Vec<_> = (0..32)
            .map(|n| (Section::Steps, indexed(format!("index_{n}"))))
            .collect();
        let original = stored[0].1.clone();
        let conflict = Item {
            observed: Some("Absent".into()),
            matches: Some(false),
            ..original.clone()
        };
        let last = indexed("final_index".into());
        stored.extend([
            (Section::Steps, original.clone()),
            (Section::Steps, conflict.clone()),
            (Section::Steps, last.clone()),
            (Section::Omissions, original.clone()),
        ]);
        put_proof(&db, "run", &stored).unwrap();

        let (first, cursor) = read_proof_page(&db, "run", Section::Steps, 0).unwrap();
        assert_eq!(
            first,
            stored[..32]
                .iter()
                .map(|(_, item)| item.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(cursor, Some(32));
        assert_eq!(
            read_proof_page(&db, "run", Section::Steps, cursor.unwrap()).unwrap(),
            (vec![conflict, last], None)
        );
        assert_eq!(
            read_proof_page(&db, "run", Section::Omissions, 0).unwrap(),
            (vec![original], None)
        );
        let count: i64 = db
            .query_row("SELECT count(*) FROM migration_observations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, stored.len() as i64);
    }

    /// A run stored by an earlier build must still decode, or its plan can no
    /// longer be verified and its open scope blocks later runs on the target.
    #[test]
    fn plans_and_writers_recorded_by_earlier_builds_still_decode() {
        let receipt = |id: &str| {
            serde_json::json!({
                "id": id, "connectionId": "00000000-0000-4000-8000-000000000001",
                "connectionRevision": 3, "connectionName": "Staging", "database": "app",
                "schema": "public", "role": "owner", "server": "db.internal:5432",
                "capturedAt": "2026-11-30T10:00:00Z", "formatVersion": 1,
                "fingerprint": "sha256:a", "coverage": "captured_scope", "tableCount": 1,
                "definitionCount": 3, "sequence": 1, "previousSequence": null,
                "previousFingerprint": null
            })
        };
        let step = |number: u32, kind: &str, name: &str, depends: &[u32]| {
            serde_json::json!({
                "number": number, "kind": kind,
                "object": {"table": "orders", "kind": "column", "name": name},
                "dependsOn": depends, "sql": "ALTER TABLE ONLY \"public\".\"orders\" ...",
                "effect": "Changes the column.", "lock": "ACCESS EXCLUSIVE on \"orders\".",
                "preconditions": []
            })
        };
        let plan = serde_json::json!({
            "reference": receipt("r"), "target": receipt("t"), "fingerprint": "sha256:plan",
            "host": "db.internal", "port": 5432,
            "native": {"database": "app", "schema": "public", "role": "owner",
                "server": "db.internal:5432", "database_oid": 16384, "schema_oid": 2200,
                "fingerprint": "sha256:native"},
            "route": null, "authority": null,
            "steps": [step(1, "add_column", "note", &[]), step(2, "set_default", "note", &[1])],
            "omissions": []
        })
        .to_string();
        let writer = serde_json::json!({"pid": 4242, "backend_start": "2026-11-30 10:00:01+00",
            "schema_oid": 2200, "object_fingerprint": "sha256:objects"})
        .to_string();
        let reviewed: Reviewed = decode(plan).unwrap();
        let writer: Writer = decode(writer).unwrap();
        assert_eq!(writer.pid, 4242);
        assert_eq!(reviewed.target.table_constraints, None);
        let kinds: Vec<_> = reviewed.steps.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [MigrationStepKind::AddColumn, MigrationStepKind::SetDefault]
        );
        for s in &reviewed.steps {
            assert_eq!(s.transaction, 1);
            assert_eq!(s.risk.blocking, MigrationBlocking::ReadsAndWrites);
            assert_eq!(s.risk.data, MigrationDataAccess::None);
            assert!(!s.risk.destructive);
        }
        // The decoded plan is stored again in the current shape and reads back unchanged.
        let again: Reviewed = decode(encode(&reviewed).unwrap()).unwrap();
        assert_eq!(again.steps, reviewed.steps);
        assert_eq!(again.fingerprint, "sha256:plan");
        assert_eq!(again.native, reviewed.native);
        assert!(comparison::migration::destructive_steps(&again.steps).is_empty());
        // Runs recorded before the operator chose a bound used 15 seconds.
        assert_eq!(reviewed.statement_bound, Bound::Seconds15);
        assert_eq!(again.statement_bound, Bound::Seconds15);
    }

    #[test]
    fn receipts_recorded_by_earlier_builds_report_no_uncommitted_statement_as_completed() {
        // The exact shape earlier builds stored, after a lost COMMIT reply.
        let recorded = |phase: &str| {
            serde_json::json!({
                "referenceId": "r", "targetId": "t", "planFingerprint": "a".repeat(64),
                "sqlHash": "b".repeat(64), "phase": phase, "verification": "unchecked",
                "runId": "00000000-0000-4000-8000-000000000002", "approvalId": null,
                "endpoint": "db.internal:5432", "lockSummary": "ACCESS EXCLUSIVE.",
                "stepCount": 3, "destructiveSteps": [], "completedSteps": 3,
                "omissionCount": 0, "unexpectedCount": 0, "message": "Unknown.",
                "sqlstate": null, "freshTarget": null
            })
            .to_string()
        };
        let mut unknown: Status = decode(recorded("unknown")).unwrap();
        assert!(unknown.transactions.is_empty());
        assert_eq!(unknown.statement_bound, Bound::Seconds15);
        upgrade(&mut unknown);
        assert_eq!((unknown.executed_steps, unknown.completed_steps), (3, 0));
        let mut committed: Status = decode(recorded("committed")).unwrap();
        upgrade(&mut committed);
        assert_eq!(
            (committed.executed_steps, committed.completed_steps),
            (3, 3)
        );
        // Current receipts are stored and read back unchanged.
        let mut current = committed.clone();
        current.transactions = vec![Tx::Committed];
        current.completed_steps = 3;
        let mut again: Status = decode(encode(&current).unwrap()).unwrap();
        upgrade(&mut again);
        assert_eq!(again, current);
    }
}
