use super::{
    adapter::{BatchWrite, Column, DataType, ReadError, Relational, Schema, Table},
    batch,
    journal::{Boundary, Journal},
    mapping, review_relational,
};
use datastratum_core::{
    DiagramObjectRef, MovementEndpoint, MovementEndpointId, MovementEngine, MovementHistory,
    MovementMode, MovementObjects, MovementPhase, MovementReceipt, MovementRequest, MovementReview,
    MovementTableAction, MovementTableRequest, Row,
};
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

struct Catalog {
    endpoint: MovementEndpoint,
    table: Table,
    file_identity: Option<[u8; 24]>,
    estimate: Option<u64>,
    estimate_read: EstimateRead,
    keeps_estimates: bool,
}

/// How the fake source answers a statistics read.
#[derive(Clone, Copy, Default)]
enum EstimateRead {
    #[default]
    Answers,
    Fails,
    NeverAnswers,
}

#[async_trait::async_trait]
impl Relational for Catalog {
    fn endpoint(&self) -> &MovementEndpoint {
        &self.endpoint
    }

    fn local_file_identity(&self) -> Option<[u8; 24]> {
        self.file_identity
    }

    async fn check_current(&self) -> Result<(), String> {
        Ok(())
    }

    fn keeps_row_estimates(&self) -> bool {
        self.keeps_estimates
    }

    async fn estimated_rows(&self, _: &Table) -> Result<Option<u64>, String> {
        match self.estimate_read {
            EstimateRead::Answers => Ok(self.estimate),
            EstimateRead::Fails => Err("The source's statistics could not be read.".into()),
            EstimateRead::NeverAnswers => std::future::pending().await,
        }
    }

    async fn list(&self, _: Option<DiagramObjectRef>) -> Result<MovementObjects, String> {
        unreachable!("review inspects the exact names")
    }

    async fn inspect(&self, table: &DiagramObjectRef) -> Result<Option<Table>, String> {
        Ok((table == &self.table.object).then(|| self.table.clone()))
    }

    async fn stream(&self, _: &Table, _: mpsc::Sender<Vec<Row>>) -> Result<(), ReadError> {
        unreachable!("review does not read rows")
    }

    async fn append(&self, _: &Table, _: &[String], _: &[Row]) -> Result<BatchWrite, String> {
        unreachable!("review does not write")
    }

    async fn verify(
        &self,
        _: &Table,
        _: &[String],
        _: &[Row],
        _: &serde_json::Value,
    ) -> Result<u64, String> {
        unreachable!("review does not write")
    }

    fn can_observe_destination(&self) -> bool {
        true
    }

    async fn schema(&self, table: &Table) -> Result<Schema, String> {
        Ok(Schema {
            table: table.clone(),
            defaults: vec![],
            indexes: vec![],
            foreign_keys: vec![],
            issues: vec![],
        })
    }
}

fn catalog(database_identity: &str, revision: &str, primary: bool) -> Arc<Catalog> {
    Arc::new(Catalog {
        file_identity: None,
        estimate: None,
        estimate_read: EstimateRead::Answers,
        keeps_estimates: false,
        endpoint: MovementEndpoint {
            id: MovementEndpointId {
                workspace_id: Uuid::new_v4().to_string(),
                session_id: Uuid::new_v4().to_string(),
            },
            engine: MovementEngine::Postgres,
            name: "Development".into(),
            database: "customers".into(),
            environment: "Development".into(),
            write_blocker: None,
            setup_binding: None,
        },
        table: Table {
            object: DiagramObjectRef::new("public", "contacts"),
            physical_identity: format!("{database_identity}.oid=32768"),
            revision: revision.into(),
            setup_revision: None,
            columns: vec![Column {
                name: "id".into(),
                native_type: "bigint".into(),
                data_type: DataType::Integer {
                    bits: 64,
                    signed: true,
                },
                nullable: false,
                writable: true,
                updatable: true,
                defaulted: false,
                changes_itself: false,
            }],
            primary_key: if primary { vec!["id".into()] } else { vec![] },
            unique_keys: vec![],
            write_blocker: None,
            update_references: vec![],
            source_notice: None,
        },
    })
}

/// The same source with a statistics read that answers, for building a review.
fn answering(source: &Catalog) -> Arc<Catalog> {
    Arc::new(Catalog {
        endpoint: source.endpoint.clone(),
        table: source.table.clone(),
        file_identity: source.file_identity,
        estimate: source.estimate,
        estimate_read: EstimateRead::Answers,
        keeps_estimates: source.keeps_estimates,
    })
}

async fn preview(source: Arc<Catalog>, destination: Arc<Catalog>) -> MovementReview {
    let mut review = MovementReview {
        id: Uuid::new_v4().to_string(),
        request: MovementRequest {
            mode: MovementMode::Copy,
            source: source.endpoint.id.clone(),
            source_objects: vec![source.table.object.clone()],
            destination: destination.endpoint.id.clone(),
            destination_object: Some(destination.table.object.clone()),
            destination_namespace: None,
            mappings: None,
            tables: None,
            resume_from: None,
        },
        source: source.endpoint.clone(),
        destination: destination.endpoint.clone(),
        source_columns: vec![],
        destination_columns: vec![],
        mappings: vec![],
        steps: vec![],
        issues: vec![],
        tables: None,
        setup_available: None,
    };
    review_relational(source, destination, &mut review)
        .await
        .unwrap();
    review
}

#[tokio::test]
async fn physical_scope_distinguishes_identical_table_names_and_native_object_ids() {
    let left = catalog("cluster1.database42", "reader", true);
    let other_database = catalog("cluster1.database43", "writer", true);
    let other_cluster = catalog("cluster2.database42", "writer", true);
    assert!(
        preview(left.clone(), other_database)
            .await
            .issues
            .is_empty()
    );
    assert!(preview(left.clone(), other_cluster).await.issues.is_empty());
    let alias = catalog("cluster1.database42", "writer", true);
    let rejected = preview(left, alias).await;
    assert!(
        rejected
            .issues
            .iter()
            .any(|issue| issue.contains("same native table"))
    );
}

#[tokio::test]
async fn unprovable_source_reads_are_stated_without_blocking_the_review() {
    let mut source = catalog("cluster1.database42", "reader", true);
    Arc::get_mut(&mut source).unwrap().table.source_notice =
        Some("This login cannot see SQL Server security policies.".into());
    let destination = catalog("cluster1.database43", "writer", true);
    let review = preview(source, destination).await;
    assert!(review.issues.is_empty(), "{:?}", review.issues);
    assert_eq!(
        review.steps[0].description,
        "This login cannot see SQL Server security policies."
    );
}

const WARNING: &str = "Warning: the source's statistics estimate";
const MISSING: &str = "No row estimate for public.contacts";

/// The review's statistics notes, which are listed in its steps.
fn notes<'a>(review: &'a MovementReview, start: &str) -> Vec<&'a str> {
    review
        .steps
        .iter()
        .map(|step| step.description.as_str())
        .filter(|description| description.starts_with(start))
        .collect()
}

/// A batch review of the fake's one table, copied into the destination's.
async fn batch_review(source: Arc<Catalog>, destination: Arc<Catalog>) -> (MovementReview, bool) {
    let mut review = preview(answering(&source), destination.clone()).await;
    review.issues.clear();
    review.steps.clear();
    review.request.tables = Some(vec![MovementTableRequest {
        source: source.table.object.clone(),
        destination: Some(destination.table.object.clone()),
        action: MovementTableAction::Copy,
        mappings: None,
        write_mode: Default::default(),
        match_columns: None,
    }]);
    let (plan, _) = batch::review(source, destination, &mut review)
        .await
        .unwrap();
    (review, plan.is_some())
}

#[tokio::test]
async fn a_source_beyond_the_snapshot_is_warned_from_statistics_without_reading_it() {
    // One 64-bit column takes at least 28 snapshot bytes a row, so 2 GiB holds
    // fewer than 77 million rows. Statistics only warn: an estimate can be out
    // of date, and the snapshot's own stop at 2 GiB, before any write, is the
    // refusal. The fake source panics if review reads rows.
    let destination = catalog("cluster1.database43", "writer", true);
    for (estimate, warned) in [
        (None, false),
        (Some(10_000_000), false),
        (Some(76_000_000), false),
        (Some(77_000_000), true),
        (Some(154_000_000), true),
        (Some(u64::MAX), true),
    ] {
        let mut source = catalog("cluster1.database42", "reader", true);
        Arc::get_mut(&mut source).unwrap().estimate = estimate;
        let mut review = preview(answering(&source), destination.clone()).await;
        assert!(
            review.issues.is_empty(),
            "{estimate:?}: {:?}",
            review.issues
        );
        let warnings = notes(&review, WARNING);
        assert_eq!(
            warnings.len(),
            usize::from(warned),
            "{estimate:?}: {:?}",
            review.steps
        );
        if estimate == Some(154_000_000) {
            assert!(warnings[0].starts_with(
                "Warning: the source's statistics estimate about 154,000,000 rows in public.contacts. These rows need at least 4.0 GiB"
            ), "{}", warnings[0]);
            assert!(
                warnings[0].contains("will probably stop at that limit before it writes anything (on a resumed batch, anything more)")
            );
            assert!(warnings[0].ends_with(
                "Statistics can be out of date; ANALYZE TABLE refreshes them where the account may run it."
            ));
            assert_eq!(
                review.steps[0].description, warnings[0],
                "the warning comes first"
            );
        }
        // A warned review can still be started.
        review.steps.clear();
        let plan = review_relational(source, destination.clone(), &mut review)
            .await
            .unwrap();
        assert!(plan.is_some() && review.issues.is_empty(), "{estimate:?}");
    }
}

#[tokio::test]
async fn a_migration_states_the_estimate_warning_and_a_missing_estimate() {
    let destination = catalog("cluster1.database43", "writer", true);
    for (estimate, note) in [(Some(154_000_000), WARNING), (None, MISSING)] {
        let mut source = catalog("cluster1.database42", "reader", true);
        let fake = Arc::get_mut(&mut source).unwrap();
        fake.estimate = estimate;
        fake.keeps_estimates = true;
        let mut review = preview(answering(&source), destination.clone()).await;
        review.steps.clear();
        review.issues.clear();
        review.request.mode = MovementMode::Migrate;
        review.request.destination_object = None;
        review_relational(source, destination.clone(), &mut review)
            .await
            .unwrap();
        assert_eq!(
            notes(&review, note).len(),
            1,
            "{estimate:?}: {:?}",
            review.steps
        );
        // The notes never block: whatever the review lists as issues comes
        // from the fake destination, not from the statistics.
        assert!(
            review
                .issues
                .iter()
                .all(|issue| !issue.contains("statistics")),
            "{:?}",
            review.issues
        );
    }
}

#[tokio::test]
async fn a_table_batch_beyond_the_snapshot_is_warned_from_statistics() {
    let destination = catalog("cluster1.database43", "writer", true);
    for (estimate, warned) in [(Some(76_000_000), false), (Some(154_000_000), true)] {
        let mut source = catalog("cluster1.database42", "reader", true);
        Arc::get_mut(&mut source).unwrap().estimate = estimate;
        let (review, startable) = batch_review(source, destination.clone()).await;
        assert!(
            review.issues.is_empty(),
            "{estimate:?}: {:?}",
            review.issues
        );
        assert!(startable, "a warned batch can still be started");
        assert_eq!(
            notes(&review, WARNING).len(),
            usize::from(warned),
            "{estimate:?}: {:?}",
            review.steps
        );
        if warned {
            assert!(review.steps[0].description.starts_with(WARNING));
        }
    }
}

#[tokio::test]
async fn the_single_table_warning_counts_every_source_column() {
    // The single-table snapshot keeps unmapped source columns too. With a
    // second source column that no destination column takes, each row needs
    // at least 44 bytes, so 60 million rows are warned about although the one
    // mapped column alone (28 bytes a row) would fit.
    let destination = catalog("cluster1.database43", "writer", true);
    let mut source = catalog("cluster1.database42", "reader", true);
    let catalog = Arc::get_mut(&mut source).unwrap();
    let mut extra = catalog.table.columns[0].clone();
    extra.name = "unmapped".into();
    catalog.table.columns.push(extra);
    catalog.estimate = Some(60_000_000);
    let review = preview(source, destination).await;
    assert!(review.issues.is_empty(), "{:?}", review.issues);
    assert_eq!(notes(&review, WARNING).len(), 1, "{:?}", review.steps);
}

#[tokio::test]
async fn a_missing_estimate_is_stated_and_a_failed_read_blocks() {
    let destination = catalog("cluster1.database43", "writer", true);
    // Single table, on a source that keeps row statistics: no statistics and a
    // read that never answers both give no estimate, which the review states
    // without blocking. A failed read fails the review.
    for read in [EstimateRead::Answers, EstimateRead::NeverAnswers] {
        let mut source = catalog("cluster1.database42", "reader", true);
        let fake = Arc::get_mut(&mut source).unwrap();
        fake.estimate_read = read;
        fake.keeps_estimates = true;
        let review = preview(source, destination.clone()).await;
        assert!(review.issues.is_empty(), "{:?}", review.issues);
        assert_eq!(
            notes(&review, MISSING),
            [
                "No row estimate for public.contacts: the source has no statistics for it, or they did not arrive in time. The transfer still stops at the 2 GiB snapshot limit before it writes anything (on a resumed batch, anything more)."
            ]
        );
    }
    // An engine that keeps no row statistics says nothing about them.
    let source = catalog("cluster1.database42", "reader", true);
    let review = preview(source, destination.clone()).await;
    assert!(notes(&review, MISSING).is_empty(), "{:?}", review.steps);
    let mut source = catalog("cluster1.database42", "reader", true);
    let mut review = preview(answering(&source), destination.clone()).await;
    Arc::get_mut(&mut source).unwrap().estimate_read = EstimateRead::Fails;
    let Err(error) = review_relational(source, destination.clone(), &mut review).await else {
        panic!("a failed statistics read must fail the review");
    };
    assert_eq!(error, "The source's statistics could not be read.");
    // Table batch: the same, with the failure listed as an issue.
    for (read, blocked) in [
        (EstimateRead::NeverAnswers, false),
        (EstimateRead::Fails, true),
    ] {
        let mut source = catalog("cluster1.database42", "reader", true);
        let fake = Arc::get_mut(&mut source).unwrap();
        fake.estimate_read = read;
        fake.keeps_estimates = true;
        let (review, startable) = batch_review(source, destination.clone()).await;
        assert_eq!(
            review
                .issues
                .iter()
                .any(|issue| issue == "The source's statistics could not be read."),
            blocked,
            "{:?}",
            review.issues
        );
        assert_eq!(startable, !blocked);
        if !blocked {
            assert!(review.issues.is_empty(), "{:?}", review.issues);
            assert_eq!(notes(&review, MISSING).len(), 1, "{:?}", review.steps);
        }
    }
}

#[tokio::test]
async fn keyless_destination_is_blocked_before_dispatch() {
    let left = catalog("cluster1.database42", "reader", true);
    let keyless = catalog("cluster1.database43", "writer", false);
    let review = preview(left, keyless).await;
    assert!(
        review
            .issues
            .iter()
            .any(|issue| issue.contains("stable primary key"))
    );
}

#[tokio::test]
async fn local_file_alias_is_detected_independently_of_labels_and_table_names() {
    let mut source = catalog("cluster1.database42", "reader", true);
    let mut destination = catalog("cluster1.database43", "writer", true);
    let first = Arc::get_mut(&mut source).unwrap();
    first.endpoint.name = "original.sqlite3".into();
    first.endpoint.engine = MovementEngine::Sqlite;
    first.file_identity = Some([48; 24]);
    let second = Arc::get_mut(&mut destination).unwrap();
    second.endpoint.name = "renamed.sqlite3".into();
    second.endpoint.engine = MovementEngine::Sqlite;
    second.table.object.name = "separate".into();
    second.file_identity = Some([48; 24]);
    assert!(
        preview(source.clone(), destination.clone())
            .await
            .issues
            .iter()
            .any(|issue| issue.contains("different destination file"))
    );
    Arc::get_mut(&mut destination).unwrap().file_identity = Some([49; 24]);
    assert!(preview(source, destination).await.issues.is_empty());
}

#[test]
fn bounded_unicode_and_temporal_types_have_distinct_meaning() {
    assert!(!mapping::lossless(
        &DataType::Text { limit: Some(10) },
        &DataType::Utf16Text { limit: 10 }
    ));
    assert!(mapping::lossless(
        &DataType::Text { limit: Some(10) },
        &DataType::Utf16Text { limit: 20 }
    ));
    assert!(!mapping::lossless(
        &DataType::Timestamp {
            fraction: 3,
            zoned: true
        },
        &DataType::TimestampOffset { fraction: 7 }
    ));
}

#[test]
fn reopened_receipt_keeps_safe_source_limits_and_redacts_native_diagnostics() {
    use super::{
        adapter::{ReadLimit, SourceLimit},
        journal::Detail,
    };
    use datastratum_core::{MovementTablePhase, MovementTableReceipt};

    let directory = tempfile::tempdir().unwrap();
    let private = "Native diagnostic containing a private sample value";
    let source = DiagramObjectRef::new("quality", "files");
    let table = |object, phase| MovementTableReceipt {
        source: object,
        destination: None,
        phase,
        rows_inserted: "0".into(),
        rows_updated: "0".into(),
        rows_skipped: "0".into(),
        rows_verified: "0".into(),
        message: private.into(),
    };
    let record = MovementHistory {
        started_at_ms: None,
        mode: MovementMode::Copy,
        source: "Source quality".into(),
        destination: "Target orders_staging".into(),
        receipt: MovementReceipt {
            id: Uuid::new_v4().to_string(),
            phase: MovementPhase::Failed,
            rows_committed: "0".into(),
            rows_verified: "0".into(),
            steps_committed: 0,
            steps_verified: 0,
            message: private.into(),
            tables: Some(vec![
                table(source.clone(), MovementTablePhase::Failed),
                table(
                    DiagramObjectRef::new("quality", "unread"),
                    MovementTablePhase::Pending,
                ),
            ]),
            resumable: Some(false),
            verification_target: None,
            destination_observation: None,
        },
        request: None,
    };
    let journal = Journal::open(directory.path()).unwrap();
    journal.begin("main", &record).unwrap();
    let limit = SourceLimit {
        table: source,
        database: "quality".into(),
        limit: ReadLimit::Cell {
            column: "payload".into(),
            bytes: 16 * 1024,
        },
    };
    journal
        .save_with_batch(
            &record,
            Boundary::Terminal,
            None,
            None,
            Some(Detail::SourceLimit(&limit)),
        )
        .unwrap();
    drop(journal);
    let reopened = Journal::open(directory.path()).unwrap();
    let saved = reopened
        .read("main", &record.receipt.id)
        .unwrap()
        .unwrap()
        .receipt;
    assert_eq!(saved.message, limit.message());
    assert!(
        saved
            .message
            .contains("column \"payload\" of \"quality\".\"files\"")
    );
    assert!(saved.message.contains("16 KiB per-value transfer limit"));
    assert!(!serde_json::to_string(&saved).unwrap().contains(private));
    let tables = saved.tables.unwrap();
    assert_eq!(tables[0].message, limit.message());
    assert_eq!(tables[1].message, "Waiting to transfer.");
}

#[test]
fn reopened_private_receipt_preserves_unconfirmed_dispatch() {
    use datastratum_core::{MovementDestinationObservation, MovementWriteMode, Value};

    let directory = tempfile::tempdir().unwrap();
    let adapter = catalog("bound database", "bound definition", true);
    let evidence = super::recovery::Evidence::capture(
        adapter.as_ref(),
        &adapter.table,
        &["id".into()],
        &["id".into(), "label".into()],
        &[vec![
            Value::Int64("1".into()),
            Value::Text("private mapped value".into()),
        ]],
        MovementWriteMode::Append,
    )
    .unwrap();
    assert!(
        !serde_json::to_string(&evidence)
            .unwrap()
            .contains("private mapped value")
    );
    let record = MovementHistory {
        started_at_ms: Some(1_700_000_000_000),
        mode: MovementMode::Copy,
        source: "Source customers".into(),
        destination: "Target archive".into(),
        receipt: MovementReceipt {
            id: Uuid::new_v4().to_string(),
            phase: MovementPhase::Running,
            rows_committed: "100".into(),
            rows_verified: "100".into(),
            steps_committed: 0,
            steps_verified: 0,
            message: "Native diagnostic might contain a private value.".into(),
            tables: None,
            resumable: None,
            verification_target: Some(evidence.target()),
            destination_observation: None,
        },
        request: None,
    };
    let journal = Journal::open(directory.path()).unwrap();
    journal.begin("main", &record).unwrap();
    journal
        .save_with_batch(
            &record,
            Boundary::Dispatch,
            None,
            None,
            Some(super::journal::Detail::Recovery(&evidence)),
        )
        .unwrap();
    let persisted = journal.read("main", &record.receipt.id).unwrap().unwrap();
    assert!(!persisted.receipt.message.contains("private value"));
    drop(journal);
    let reopened = Journal::open(directory.path()).unwrap();
    let saved = reopened.read("main", &record.receipt.id).unwrap().unwrap();
    assert_eq!(saved.receipt.phase, MovementPhase::OutcomeUnknown);
    assert_eq!(saved.source, record.source);
    assert_eq!(saved.destination, record.destination);
    assert_eq!(saved.receipt.rows_verified, "100");
    assert_eq!(
        saved.receipt.verification_target,
        record.receipt.verification_target
    );
    assert!(reopened.recovery("other", &record.receipt.id).is_err());
    let retained = reopened.recovery("main", &record.receipt.id).unwrap();
    assert_eq!(retained.keys, evidence.keys);
    assert!(
        reopened
            .read("other", &record.receipt.id)
            .unwrap()
            .is_none()
    );
    let observation = MovementDestinationObservation {
        matched: 0,
        different: 0,
        missing: 1,
        observed_at: "2026-12-10T12:30:00Z".into(),
    };
    let checked = reopened
        .record_observation("main", &record.receipt.id, observation.clone())
        .unwrap();
    assert_eq!(checked.phase, MovementPhase::OutcomeUnknown);
    assert_eq!(checked.rows_committed, "100");
    drop(reopened);
    let saved = Journal::open(directory.path())
        .unwrap()
        .read("main", &record.receipt.id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.receipt.destination_observation, Some(observation));

    // Many later receipts prune finished ones, never the unconfirmed write.
    let journal = Journal::open(directory.path()).unwrap();
    let mut finished = record.clone();
    finished.receipt.verification_target = None;
    let mut first = None;
    for _ in 0..130 {
        finished.receipt.id = Uuid::new_v4().to_string();
        finished.receipt.phase = MovementPhase::Running;
        journal.begin("main", &finished).unwrap();
        finished.receipt.phase = MovementPhase::Verified;
        journal
            .save_with_batch(&finished, Boundary::Terminal, None, None, None)
            .unwrap();
        first.get_or_insert_with(|| finished.receipt.id.clone());
    }
    assert!(
        journal
            .read("main", first.as_ref().unwrap())
            .unwrap()
            .is_none()
    );
    assert!(journal.recovery("main", &record.receipt.id).is_ok());
    // History lists the unconfirmed write first, ahead of newer receipts.
    let listed = journal.history("main", record.mode).unwrap();
    assert_eq!(listed.len(), 30);
    assert_eq!(listed[0].receipt.id, record.receipt.id);
    assert_eq!(listed[1].receipt.id, finished.receipt.id);
    assert_eq!(
        journal
            .read("main", &record.receipt.id)
            .unwrap()
            .unwrap()
            .receipt
            .phase,
        MovementPhase::OutcomeUnknown
    );
}

#[test]
fn sqlite_copy_and_dependency_migration_use_window_scoped_native_commands() {
    use crate::{
        data_movement, desktop_context,
        profiles::Profiles,
        sqlserver::SqlServer,
        workbench_windows::{WorkbenchWindows, authorize},
        workspaces::{Shared, Workspaces, launch_pair, tests::call},
    };
    use datastratum_core::SqliteFileIntent;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::{
        path::Path,
        thread,
        time::{Duration, Instant},
    };
    use tauri::{Manager, WebviewWindowBuilder, test::mock_builder};

    let private = tempfile::tempdir().unwrap();
    let fixtures = tempfile::tempdir().unwrap();
    let from = fixtures.path().join("dev.sqlite3");
    let to = fixtures.path().join("archive.sqlite3");
    Connection::open(&from).unwrap().execute_batch(
        "CREATE TABLE contacts(id INTEGER NOT NULL PRIMARY KEY, name TEXT NOT NULL, picture BLOB);
         INSERT INTO contacts VALUES (9007199254740993,'Jun',x'00ff'),(2,'Taylor',NULL);
         CREATE TABLE teams(id INTEGER NOT NULL PRIMARY KEY, label TEXT NOT NULL);
         CREATE TABLE members(id INTEGER NOT NULL PRIMARY KEY, team INTEGER NOT NULL REFERENCES teams(id), note TEXT);
         CREATE INDEX members_team ON members(team);
         INSERT INTO teams VALUES (17,'Planning');
         INSERT INTO members VALUES (33,17,'Analyst');
         CREATE TABLE staging(id INTEGER NOT NULL PRIMARY KEY, label TEXT NOT NULL);
         CREATE TABLE incoming(id INTEGER NOT NULL PRIMARY KEY, token TEXT NOT NULL);
         INSERT INTO staging VALUES (1,'Approved');
         INSERT INTO incoming VALUES (9,'unique-token');
         CREATE TABLE staging_repair(id INTEGER NOT NULL PRIMARY KEY, label TEXT NOT NULL);
         CREATE TABLE incoming_repair(id INTEGER NOT NULL PRIMARY KEY, token TEXT NOT NULL);
         INSERT INTO staging_repair VALUES (7,'Retained');
         INSERT INTO incoming_repair VALUES (11,'blocked-token');
         CREATE TABLE imported_labels(id INTEGER NOT NULL PRIMARY KEY, region INTEGER NOT NULL, code INTEGER NOT NULL, label TEXT NOT NULL);
         INSERT INTO imported_labels VALUES (90,4,5,'Updated'),(92,4,6,'Absent');
         CREATE TABLE recovery_incoming(code TEXT NOT NULL PRIMARY KEY, label TEXT NOT NULL);
         INSERT INTO recovery_incoming VALUES ('ACME','Preserved'),('OTHER','Proposed'),('THIRD','New');
         CREATE TABLE recovery_archive(code TEXT NOT NULL PRIMARY KEY COLLATE NOCASE, label TEXT NOT NULL);
         CREATE TABLE cascade_source(id INTEGER NOT NULL PRIMARY KEY, code TEXT NOT NULL, note TEXT NOT NULL);
         INSERT INTO cascade_source VALUES (1,'B','new');
         CREATE TABLE generated_source(id INTEGER NOT NULL PRIMARY KEY, a INTEGER NOT NULL, note TEXT NOT NULL);
         INSERT INTO generated_source VALUES (1,5,'new');"
    ).unwrap();
    Connection::open(&to).unwrap().execute_batch(
        "CREATE TABLE contacts(id INTEGER NOT NULL PRIMARY KEY, name TEXT NOT NULL, picture BLOB);
         INSERT INTO contacts VALUES (500,'Existing',NULL);
         CREATE TABLE archive(id INTEGER NOT NULL PRIMARY KEY, label TEXT NOT NULL);
         CREATE TABLE token_store(id INTEGER NOT NULL PRIMARY KEY, token TEXT NOT NULL UNIQUE);
         INSERT INTO token_store VALUES (8,'unique-token');
         CREATE TABLE archive_repair(id INTEGER NOT NULL PRIMARY KEY, label TEXT NOT NULL);
         CREATE TABLE repair_blocked(id INTEGER NOT NULL PRIMARY KEY, token TEXT NOT NULL UNIQUE);
         CREATE TABLE repaired_tokens(id INTEGER NOT NULL PRIMARY KEY, token TEXT NOT NULL);
         INSERT INTO repair_blocked VALUES (10,'blocked-token');
         CREATE TABLE known_labels(id INTEGER NOT NULL PRIMARY KEY, region INTEGER NOT NULL, code INTEGER NOT NULL,
           label TEXT NOT NULL, notes TEXT NOT NULL, UNIQUE(region,code));
         INSERT INTO known_labels VALUES (91,4,5,'Old','Preserved');
         CREATE TABLE recovery_archive(code TEXT NOT NULL PRIMARY KEY COLLATE NOCASE, label TEXT NOT NULL);
         INSERT INTO recovery_archive VALUES ('acme','Preserved'),('OTHER','Earlier');
         CREATE TABLE cascade_parent(id INTEGER NOT NULL PRIMARY KEY, code TEXT NOT NULL UNIQUE, note TEXT NOT NULL);
         CREATE TABLE cascade_child(id INTEGER NOT NULL PRIMARY KEY, parent_code TEXT REFERENCES cascade_parent(code) ON UPDATE CASCADE);
         CREATE TABLE cleared_child(id INTEGER NOT NULL PRIMARY KEY, parent_code TEXT REFERENCES cascade_parent(code) ON UPDATE SET NULL);
         INSERT INTO cascade_parent VALUES (1,'A','old');
         INSERT INTO cascade_child VALUES (10,'A');
         INSERT INTO cleared_child VALUES (20,'A');
         CREATE TABLE generated_parent(id INTEGER NOT NULL PRIMARY KEY, a INTEGER NOT NULL,
           b INTEGER GENERATED ALWAYS AS (a*2) STORED UNIQUE, note TEXT);
         CREATE TABLE generated_child(id INTEGER NOT NULL PRIMARY KEY, b2 INTEGER REFERENCES generated_parent(b) ON UPDATE CASCADE);
         INSERT INTO generated_parent(id,a,note) VALUES (1,1,'old');
         INSERT INTO generated_child VALUES (10,2);"
    ).unwrap();

    let shared = Shared::default();
    let first = launch_pair(&shared, None, None);
    let app = mock_builder()
        .manage(Profiles::new(private.path().to_owned()))
        .manage(Workspaces::new(shared, first))
        .manage(WorkbenchWindows::default())
        .manage(SqlServer::new(false))
        .manage(data_movement::DataMovement::open(private.path()))
        .invoke_handler(authorize(tauri::generate_handler![
            crate::workspaces::workspaces_list,
            crate::workspaces::workspace_open,
            crate::workbench::sqlite_files::sqlite_file_admit,
            data_movement::data_movement_endpoints,
            data_movement::data_movement_objects,
            data_movement::data_movement_review,
            data_movement::data_movement_start,
            data_movement::data_movement_status,
            data_movement::data_movement_verify,
            data_movement::data_movement_history,
            data_movement::setups::data_movement_setups_list,
            data_movement::setups::data_movement_setups_save,
            data_movement::setups::data_movement_setups_load,
            data_movement::setups::data_movement_setups_remove,
        ]))
        .build(desktop_context())
        .unwrap();
    let window = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    crate::workbench_windows::page_loaded(app.handle(), "main");
    let invoke = |command, args| call(&window, None, command, args).unwrap();
    let list = invoke("workspaces_list", json!({}));
    let origin_scope = list["keys"][0].as_str().unwrap();
    let archive_scope = invoke("workspace_open", json!({}));
    let archive_scope = archive_scope.as_str().unwrap();
    let admit = |scope: &str, path: &Path, access: &str| {
        let workspace = app
            .state::<Workspaces>()
            .get_for("main", Uuid::parse_str(scope).unwrap())
            .unwrap();
        let selected = tauri::async_runtime::block_on(workspace.workbench.capture_sqlite_file(
            path.to_owned(),
            private.path().to_owned(),
            SqliteFileIntent::Open,
        ))
        .unwrap();
        let result = call(&window, Some(scope), "sqlite_file_admit", json!({
            "selectionId": selected.selection_id, "requestId": Uuid::new_v4().to_string(), "access": access,
        })).unwrap();
        json!({"workspaceId":scope,"sessionId":result["receipt"]["sessionId"]})
    };
    let source = admit(origin_scope, &from, "read_only");
    let destination = admit(archive_scope, &to, "read_write");
    let endpoints = invoke("data_movement_endpoints", json!({}));
    assert_eq!(endpoints.as_array().unwrap().len(), 2);
    assert!(endpoints[0]["writeBlocker"].is_string());
    assert!(endpoints[1]["writeBlocker"].is_null());
    let tables = invoke(
        "data_movement_objects",
        json!({"endpoint":source,"after":null}),
    );
    assert!(
        tables["objects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|table| table["name"] == "contacts")
    );
    let begin = |review: &Value| {
        assert_eq!(review["issues"], json!([]), "{review:?}");
        let args = json!({"reviewId":review["id"]});
        invoke("data_movement_start", args.clone());
        // Re-delivering the same decision must address the same running receipt.
        assert_eq!(
            invoke("data_movement_start", args.clone())["id"],
            review["id"]
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = invoke("data_movement_status", args.clone());
            if status["phase"] != "running" {
                break status;
            }
            assert!(Instant::now() < deadline, "movement did not finish");
            thread::sleep(Duration::from_millis(10));
        }
    };
    let copied = begin(&invoke(
        "data_movement_review",
        json!({"request":{
            "mode":"copy","source":source,"sourceObjects":[{"schema":"main","name":"contacts"}],
            "destination":destination,"destinationObject":{"schema":"main","name":"contacts"},
            "destinationNamespace":null,"mappings":null,
        }}),
    ));
    assert_eq!(copied["phase"], "verified", "{copied:?}");
    assert_eq!(copied["rowsVerified"], "2");
    let fresh =
        Connection::open_with_flags(&to, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let actual: (i64, String, Vec<u8>) = fresh
        .query_row(
            "SELECT id,name,picture FROM contacts WHERE name='Jun'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(actual, (9_007_199_254_740_993, "Jun".into(), vec![0, 255]));
    let existing: u32 = fresh
        .query_row("SELECT count(*) FROM contacts WHERE id=500", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(existing, 1);

    let batch_review = |tables: Value, resume: Option<&Value>| {
        invoke(
            "data_movement_review",
            json!({"request":{
                "mode":"copy","source":source,"sourceObjects":[],
                "destination":destination,"destinationObject":null,"destinationNamespace":null,"mappings":null,
                "tables":tables,"resumeFrom":resume,
            }}),
        )
    };
    let batch = json!([
        {"source":{"schema":"main","name":"contacts"},"destination":{"schema":"main","name":"contacts"},
         "action":"copy","mappings":null,"writeMode":"insert_missing"},
        {"source":{"schema":"main","name":"teams"},"destination":{"schema":"main","name":"business_teams"},
         "action":"create","mappings":null,"writeMode":"append"},
        {"source":{"schema":"main","name":"members"},"destination":null,"action":"skip","mappings":null,
         "writeMode":"append"}
    ]);
    let reviewed = batch_review(batch, None);
    assert_eq!(reviewed["tables"][0]["matchColumns"], json!(["id"]));
    assert!(reviewed["tables"][1]["steps"][0]["statement"].is_string());
    let copied_batch = begin(&reviewed);
    assert_eq!(copied_batch["phase"], "verified", "{copied_batch:?}");
    assert_eq!(copied_batch["tables"][0]["rowsInserted"], "0");
    assert_eq!(copied_batch["tables"][0]["rowsSkipped"], "2");
    assert_eq!(copied_batch["tables"][1]["rowsInserted"], "1");
    assert_eq!(copied_batch["tables"][2]["phase"], "skipped");

    let secondary = batch_review(
        json!([
            {"source":{"schema":"main","name":"imported_labels"},"destination":{"schema":"main","name":"known_labels"},
             "action":"copy","mappings":null,"writeMode":"update_only","matchColumns":["region","code"]}
        ]),
        None,
    );
    assert_eq!(
        secondary["tables"][0]["matchColumns"],
        json!(["region", "code"])
    );
    let updated = begin(&secondary);
    assert_eq!(updated["phase"], "verified", "{updated:?}");
    assert_eq!(updated["tables"][0]["rowsUpdated"], "1");
    assert_eq!(updated["tables"][0]["rowsSkipped"], "1");
    let retained: (u32, String, String) = fresh
        .query_row(
            "SELECT id,label,notes FROM known_labels WHERE region=4 AND code=5",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(retained, (91, "Updated".into(), "Preserved".into()));

    // Updating a referenced column would rewrite unreviewed child tables through
    // ON UPDATE CASCADE and SET NULL. Update only without that column is allowed.
    for mode in ["upsert", "update_only"] {
        let cascading = batch_review(
            json!([
                {"source":{"schema":"main","name":"cascade_source"},"destination":{"schema":"main","name":"cascade_parent"},
                 "action":"copy","mappings":null,"writeMode":mode}
            ]),
            None,
        );
        let issues = cascading["tables"][0]["issues"].as_array().unwrap();
        assert_eq!(issues.len(), 2, "{cascading}");
        for (issue, child, action) in [
            (&issues[0], "cascade_child", "CASCADE"),
            (&issues[1], "cleared_child", "SET NULL"),
        ] {
            let issue = issue.as_str().unwrap();
            assert!(
                issue.starts_with("Updating \"code\" could change rows in other tables")
                    && issue.contains(&format!("{child:?} (ON UPDATE {action})"))
                    && issue.contains("leave \"code\" out of the mapping and choose Update only"),
                "{issue}"
            );
        }
    }
    // A referenced generated column changes with its base columns, so every
    // assigned column can cascade through it, even one the expression skips.
    for (mode, mapped) in [("upsert", "a"), ("update_only", "note")] {
        let generated = batch_review(
            json!([
                {"source":{"schema":"main","name":"generated_source"},"destination":{"schema":"main","name":"generated_parent"},
                 "action":"copy","writeMode":mode,
                 "mappings":[{"source":"id","destination":"id"},{"source":mapped,"destination":mapped}]}
            ]),
            None,
        );
        let issues = generated["tables"][0]["issues"].as_array().unwrap();
        assert_eq!(issues.len(), 1, "{generated}");
        let issue = issues[0].as_str().unwrap();
        assert!(
            issue.starts_with(&format!(
                "Updating {mapped:?} could change \"b\", a column the database updates itself"
            )) && issue.contains("\"generated_child\" (ON UPDATE CASCADE)"),
            "{issue}"
        );
    }
    let appended = batch_review(
        json!([
            {"source":{"schema":"main","name":"cascade_source"},"destination":{"schema":"main","name":"cascade_parent"},
             "action":"copy","mappings":null,"writeMode":"insert_missing"}
        ]),
        None,
    );
    assert_eq!(appended["issues"], json!([]), "{appended}");
    let narrowed = begin(&batch_review(
        json!([
            {"source":{"schema":"main","name":"cascade_source"},"destination":{"schema":"main","name":"cascade_parent"},
             "action":"copy","writeMode":"update_only",
             "mappings":[{"source":"id","destination":"id"},{"source":"note","destination":"note"}]}
        ]),
        None,
    ));
    assert_eq!(narrowed["phase"], "verified", "{narrowed:?}");
    assert_eq!(narrowed["tables"][0]["rowsUpdated"], "1");
    let children: (String, String, Option<String>) = fresh
        .query_row(
            "SELECT p.code||':'||p.note, c.parent_code, n.parent_code FROM cascade_parent p, cascade_child c, cleared_child n",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(children, ("A:new".into(), "A".into(), Some("A".into())));

    let reusable = batch_review(
        json!([
            {"source":{"schema":"main","name":"contacts"},"destination":{"schema":"main","name":"contacts"},
             "action":"copy","mappings":null,"writeMode":"insert_missing"},
            {"source":{"schema":"main","name":"imported_labels"},"destination":{"schema":"main","name":"known_labels"},
             "action":"copy","mappings":null,"writeMode":"update_only","matchColumns":["region","code"]}
        ]),
        None,
    );
    assert_eq!(reusable["issues"], json!([]), "{reusable}");
    assert_eq!(reusable["setupAvailable"], true);
    let saved = invoke(
        "data_movement_setups_save",
        json!({"reviewId":reusable["id"],"name":"Refresh orders_staging"}),
    );
    assert_eq!(saved["tableCount"], 2);
    assert_eq!(saved["revision"], 1);
    assert_eq!(
        invoke("data_movement_setups_list", json!({})),
        json!([saved])
    );
    assert!(
        call(
            &window,
            None,
            "data_movement_setups_load",
            json!({
                "setupId":saved["id"], "source":destination, "destination":source,
            })
        )
        .is_err()
    );

    let load = || {
        invoke(
            "data_movement_setups_load",
            json!({
                "setupId":saved["id"], "source":source, "destination":destination,
            }),
        )
    };
    let loaded = load();
    assert_eq!(loaded["changedTables"], json!([]), "{loaded}");
    assert_eq!(
        loaded["review"]["request"]["tables"][0]["matchColumns"],
        json!(["id"])
    );
    assert_eq!(
        loaded["review"]["request"]["tables"][0]["mappings"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(
        call(
            &window,
            None,
            "data_movement_start",
            json!({"reviewId":loaded["review"]["id"]})
        )
        .is_err()
    );
    let stored: String = Connection::open_with_flags(
        private.path().join("movement-setups/setups.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .query_row("SELECT definition FROM setup", [], |row| row.get(0))
    .unwrap();
    for secret in [
        "9007199254740993",
        "Updated",
        source["sessionId"].as_str().unwrap(),
        destination["sessionId"].as_str().unwrap(),
    ] {
        assert!(!stored.contains(secret));
    }

    Connection::open(&to)
        .unwrap()
        .execute_batch(
            "ALTER TABLE known_labels RENAME TO old_known_labels;
         CREATE TABLE known_labels(id INTEGER NOT NULL PRIMARY KEY, region INTEGER NOT NULL,
           code INTEGER NOT NULL, label TEXT NOT NULL, notes TEXT NOT NULL);",
        )
        .unwrap();
    let drifted = load();
    assert_eq!(
        drifted["changedTables"],
        json!([{"schema":"main","name":"imported_labels"}]),
        "{drifted}"
    );
    assert!(
        drifted["review"]["tables"][0]["issues"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        drifted["review"]["tables"][1]["issues"]
            .to_string()
            .contains("unique key")
    );
    let mut repaired = drifted["review"]["request"]["tables"].clone();
    repaired[1]["matchColumns"] = json!(["id"]);
    repaired[1]["mappings"]
        .as_array_mut()
        .unwrap()
        .push(json!({"source":"id","destination":"id"}));
    let reviewed_again = batch_review(repaired, None);
    assert_eq!(reviewed_again["issues"], json!([]), "{reviewed_again}");
    let replace = json!({"reviewId":reviewed_again["id"],"name":saved["name"],"setupId":saved["id"],"setupRevision":saved["revision"]});
    let updated_setup = invoke("data_movement_setups_save", replace.clone());
    assert_eq!(updated_setup["id"], saved["id"]);
    assert_eq!(updated_setup["revision"], 2);
    assert!(call(&window, None, "data_movement_setups_save", replace).is_err());
    assert_eq!(load()["changedTables"], json!([]));
    assert!(
        call(
            &window,
            None,
            "data_movement_setups_remove",
            json!({"setupId":saved["id"],"setupRevision":saved["revision"]})
        )
        .is_err()
    );
    invoke(
        "data_movement_setups_remove",
        json!({"setupId":saved["id"],"setupRevision":updated_setup["revision"]}),
    );
    assert_eq!(invoke("data_movement_setups_list", json!({})), json!([]));

    let pending = json!([
        {"source":{"schema":"main","name":"staging"},"destination":{"schema":"main","name":"archive"},
         "action":"copy","mappings":null,"writeMode":"append"},
        {"source":{"schema":"main","name":"incoming"},"destination":{"schema":"main","name":"token_store"},
         "action":"copy","mappings":null,"writeMode":"insert_missing"}
    ]);
    let partial = begin(&batch_review(pending.clone(), None));
    assert_eq!(partial["phase"], "partial", "{partial:?}");
    assert_eq!(partial["resumable"], true);
    assert_eq!(partial["tables"][0]["phase"], "verified");
    assert_eq!(partial["tables"][1]["phase"], "failed");
    let writer = Connection::open(&to).unwrap();
    writer
        .execute_batch(
            "UPDATE archive SET label='Intervening edit' WHERE id=1;
         DELETE FROM token_store WHERE id=8;",
        )
        .unwrap();
    let blocked = begin(&batch_review(pending.clone(), Some(&partial["id"])));
    assert_eq!(blocked["phase"], "partial", "{blocked:?}");
    assert!(
        blocked["message"]
            .as_str()
            .unwrap()
            .contains("previously verified destination row")
    );
    let unsent: u32 = fresh
        .query_row("SELECT count(*) FROM token_store", [], |row| row.get(0))
        .unwrap();
    assert_eq!(unsent, 0);
    writer
        .execute("UPDATE archive SET label='Approved' WHERE id=1", [])
        .unwrap();
    let resumed = begin(&batch_review(pending, Some(&blocked["id"])));
    assert_eq!(resumed["phase"], "verified", "{resumed:?}");
    assert_eq!(resumed["rowsCommitted"], "2");
    assert_eq!(resumed["tables"][0]["rowsInserted"], "1");
    assert_eq!(resumed["tables"][1]["rowsInserted"], "1");

    let repair_tables = json!([
        {"source":{"schema":"main","name":"staging_repair"},"destination":{"schema":"main","name":"archive_repair"},
         "action":"copy","mappings":[{"source":"id","destination":"id"},{"source":"label","destination":"label"}],"writeMode":"append"},
        {"source":{"schema":"main","name":"incoming_repair"},"destination":{"schema":"main","name":"repair_blocked"},
         "action":"copy","mappings":null,"writeMode":"append"}
    ]);
    let original = begin(&batch_review(repair_tables.clone(), None));
    assert_eq!(original["tables"][0]["phase"], "verified");
    assert_eq!(original["tables"][1]["phase"], "failed");
    assert_eq!(original["resumable"], true);
    let original_id = original["id"].as_str().unwrap();
    let journal_file = private.path().join("data-movement/receipts.sqlite");
    // Model a receipt saved before endpoint bindings were recorded.
    Connection::open(journal_file)
        .unwrap()
        .execute(
            "UPDATE movement_batch SET state=json_remove(state, '$.routes') WHERE job=?1",
            [original_id],
        )
        .unwrap();
    let source_scope = invoke("workspace_open", json!({}));
    let target_scope = invoke("workspace_open", json!({}));
    let reopened_source = admit(source_scope.as_str().unwrap(), &from, "read_only");
    let reopened_destination = admit(target_scope.as_str().unwrap(), &to, "read_write");
    let repair_review = |tables: Value| {
        invoke(
            "data_movement_review",
            json!({"request":{
                "mode":"copy", "source":reopened_source, "sourceObjects":[], "destination":reopened_destination,
                "destinationObject":null, "destinationNamespace":null, "mappings":null,
                "tables":tables, "resumeFrom":original_id
            }}),
        )
    };
    let mut replay = repair_tables.clone();
    replay[0]["writeMode"] = json!("upsert");
    assert!(
        repair_review(replay)["issues"]
            .to_string()
            .contains("no completed or uncertain writes")
    );

    let mut skip = repair_tables.clone();
    skip[1]["action"] = json!("skip");
    skip[1]["destination"] = Value::Null;
    let skip_review = repair_review(skip);
    assert_eq!(skip_review["issues"], json!([]), "{skip_review}");

    let mut repaired = repair_tables.clone();
    repaired[1]["destination"]["name"] = json!("repaired_tokens");
    let review = repair_review(repaired.clone());
    assert_eq!(review["request"]["tables"], repaired);
    assert_eq!(
        fresh
            .query_row("SELECT COUNT(*) FROM repaired_tokens", [], |row| row
                .get::<_, u32>(0))
            .unwrap(),
        0
    );
    let continued = begin(&review);
    assert_eq!(continued["phase"], "verified", "{continued}");
    assert_eq!(continued["rowsCommitted"], "2");
    assert_eq!(continued["tables"][0], original["tables"][0]);
    assert_eq!(
        continued["tables"][1]["destination"]["name"],
        "repaired_tokens"
    );
    assert_eq!(
        fresh
            .query_row("SELECT token FROM repaired_tokens WHERE id=11", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap(),
        "blocked-token"
    );
    assert!(
        call(
            &window,
            None,
            "data_movement_start",
            json!({"reviewId":skip_review["id"]})
        )
        .is_err()
    );
    let earlier = invoke("data_movement_status", json!({"reviewId":original_id}));
    assert_eq!(earlier["phase"], "partial");
    assert_eq!(earlier["tables"], original["tables"]);
    assert_eq!(earlier["resumable"], false);

    let alone = begin(&batch_review(json!([repair_tables[1]]), None));
    assert_eq!(alone["phase"], "failed");
    let mut excluded = repair_tables[1].clone();
    excluded["action"] = json!("skip");
    excluded["destination"] = Value::Null;
    let skipped = begin(&batch_review(json!([excluded]), Some(&alone["id"])));
    assert_eq!(skipped["phase"], "verified");
    assert_eq!(skipped["rowsCommitted"], "0");
    assert_eq!(skipped["tables"][0]["phase"], "skipped");

    let review = invoke(
        "data_movement_review",
        json!({"request":{
            "mode":"migrate","source":source,"sourceObjects":[{"schema":"main","name":"members"}],
            "destination":destination,"destinationObject":null,"destinationNamespace":"main","mappings":null,
        }}),
    );
    let descriptions: Vec<_> = review["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["description"].as_str().unwrap())
        .collect();
    assert_eq!(descriptions[0], "Create table main.teams");
    assert_eq!(descriptions[1], "Create table main.members");
    let migrated = begin(&review);
    assert_eq!(migrated["phase"], "verified", "{migrated:?}");
    assert_eq!(migrated["rowsVerified"], "2");
    assert_eq!(migrated["stepsVerified"], 3);
    let joined: (String, String) = fresh
        .query_row(
            "SELECT teams.label,members.note FROM members JOIN teams ON team=teams.id",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(joined, ("Planning".into(), "Analyst".into()));
    let invalid = fresh
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .exists([])
        .unwrap();
    assert!(!invalid);
    let receipts = invoke("data_movement_history", json!({"mode":"migrate"}));
    assert_eq!(receipts[0]["receipt"], migrated);

    let reviewed = batch_review(
        json!([
            {"source":{"schema":"main","name":"recovery_incoming"},"destination":{"schema":"main","name":"recovery_archive"},
             "action":"copy","mappings":null,"writeMode":"insert_missing"}
        ]),
        None,
    );
    let review_id = reviewed["id"].as_str().unwrap();
    app.state::<data_movement::DataMovement>()
        .lose_acknowledgement_for(Uuid::parse_str(review_id).unwrap());
    let uncertain = begin(&reviewed);
    assert_eq!(uncertain["phase"], "outcome_unknown", "{uncertain:?}");
    assert_eq!(uncertain["resumable"], false);
    assert_eq!(uncertain["rowsCommitted"], "0");
    assert_eq!(uncertain["rowsVerified"], "0");
    assert!(uncertain["destinationObservation"].is_null());
    let mut uncertain_scope = reviewed["request"]["tables"].clone();
    uncertain_scope[0]["action"] = json!("skip");
    uncertain_scope[0]["destination"] = Value::Null;
    assert!(
        !batch_review(uncertain_scope, Some(&uncertain["id"]))["issues"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        uncertain["verificationTarget"]["object"]["name"],
        "recovery_archive"
    );
    let inserted: String = fresh
        .query_row(
            "SELECT label FROM recovery_archive WHERE code='THIRD'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(inserted, "New");
    writer
        .execute("DELETE FROM recovery_archive WHERE code='THIRD'", [])
        .unwrap();

    assert!(
        call(
            &window,
            None,
            "data_movement_verify",
            json!({"reviewId":review_id, "destination":source})
        )
        .is_err()
    );
    let checked = invoke(
        "data_movement_verify",
        json!({"reviewId":review_id, "destination":destination}),
    );
    assert_eq!(checked["phase"], "outcome_unknown");
    assert_eq!(checked["resumable"], false);
    assert_eq!(checked["rowsCommitted"], "0");
    assert_eq!(checked["rowsVerified"], "0");
    let observed = &checked["destinationObservation"];
    assert_eq!(
        (
            observed["matched"].as_u64(),
            observed["different"].as_u64(),
            observed["missing"].as_u64()
        ),
        (Some(1), Some(1), Some(1))
    );
    assert!(observed["observedAt"].is_string());
    let persisted = invoke("data_movement_history", json!({"mode":"copy"}));
    assert_eq!(persisted[0]["receipt"]["destinationObservation"], *observed);
    let values: Vec<(String, String)> = fresh
        .prepare("SELECT code,label FROM recovery_archive ORDER BY code")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        values,
        vec![
            ("acme".into(), "Preserved".into()),
            ("OTHER".into(), "Earlier".into())
        ]
    );
}

#[test]
fn movement_spool_validates_chunked_text_and_shares_the_snapshot_budget() {
    use datastratum_core::{MOVEMENT_BLOB_MAX_BYTES, MovementBlobKind, MovementSpool};
    let spool = MovementSpool::new(tempfile::tempfile().unwrap(), 17);
    let mut text = spool.start(MovementBlobKind::Text, 7).unwrap();
    text.push(&[b'X', 0xf0, 0x9f]).unwrap();
    text.push(&[0x93]).unwrap();
    text.push(&[0xa6, 0xc2, 0xa3]).unwrap();
    let text = text.finish().unwrap();
    assert_eq!((text.chars, text.utf16_units), (3, 4));
    let mut read = [0; 7];
    assert_eq!(spool.read(&text, 0, &mut read).unwrap(), 7);
    assert_eq!(&read, "X📦£".as_bytes());

    let mut incomplete = spool.start(MovementBlobKind::Text, 2).unwrap();
    incomplete.push(&[0xf0, 0x9f]).unwrap();
    assert!(incomplete.finish().is_err());
    assert!(
        spool
            .start(MovementBlobKind::Bytes, MOVEMENT_BLOB_MAX_BYTES as u64 + 1)
            .is_err()
    );
    assert!(!spool.limit_reached());
    spool.reserve_inline(8).unwrap();
    assert_eq!(spool.bytes().unwrap(), 17);
    assert!(spool.reserve_inline(1).is_err());
    assert!(spool.limit_reached());
}

#[test]
fn postgres_start_time_identities_are_reported_as_legacy() {
    use super::adapter::{legacy_postgres_identity, same_object_issue, same_physical_identity};
    use datastratum_postgres::table::{START_IDENTITY, SYSTEM_IDENTITY};
    let old = "4f".repeat(32);
    let current = format!("{SYSTEM_IDENTITY}{}", "a1".repeat(32));
    let start = format!("{START_IDENTITY}{}", "b2".repeat(32));
    for now in [&current, &start] {
        assert!(legacy_postgres_identity(
            MovementEngine::Postgres,
            &old,
            now
        ));
        assert!(!legacy_postgres_identity(
            MovementEngine::Postgres,
            now,
            now
        ));
        assert!(!legacy_postgres_identity(MovementEngine::Mysql, &old, now));
        assert!(!legacy_postgres_identity(MovementEngine::Postgres, "", now));
    }
    assert!(!legacy_postgres_identity(
        MovementEngine::Postgres,
        &old,
        &old
    ));
    assert!(!legacy_postgres_identity(
        MovementEngine::Postgres,
        &current,
        &start
    ));
    // A role that may not read the system identifier cannot rule out the same table.
    assert!(same_physical_identity(&current, &start));
    assert!(same_physical_identity(&start, &current));
    assert!(!same_physical_identity(&current, &old));
    assert!(!same_physical_identity(
        &current,
        &format!("{SYSTEM_IDENTITY}{old}")
    ));
    // Anchoring a created table needs proof, which a mixed identity is not.
    assert!(super::worker::still_created(&current, &current));
    assert!(!super::worker::still_created(&current, &start));
    assert!(!super::worker::still_created(&start, &current));
    assert!(
        same_object_issue(&start, &current, "same")
            .starts_with("DataStratum cannot tell whether the source and destination")
    );
    assert_eq!(same_object_issue(&current, &current, "same"), "same");
}

#[test]
fn assigning_a_base_column_of_a_referenced_generated_column_is_blocked() {
    use super::adapter::UpdateReference;
    use datastratum_core::MovementWriteMode;
    let mut table = catalog("cluster", "r1", true).table.clone();
    let column = |name: &str, generated: bool| Column {
        name: name.into(),
        native_type: "integer".into(),
        data_type: DataType::Integer {
            bits: 32,
            signed: true,
        },
        nullable: true,
        writable: !generated,
        updatable: !generated,
        defaulted: generated,
        changes_itself: generated,
    };
    table
        .columns
        .extend([column("a", false), column("note", false), column("b", true)]);
    table.update_references = vec![UpdateReference {
        columns: vec!["b".into()],
        through: "foreign key \"gc_b\" on public.gc (ON UPDATE CASCADE)".into(),
    }];
    let keys = ["id".to_owned()];
    let mapped = ["id".to_owned(), "a".into(), "note".into()];
    for mode in [MovementWriteMode::Upsert, MovementWriteMode::UpdateOnly] {
        let issues = table.update_reference_issues(mode, &keys, &mapped);
        // Every assigned column may feed the generated column.
        assert_eq!(issues.len(), 2, "{issues:?}");
        assert!(
            issues
                .iter()
                .all(|issue| issue.contains("\"b\", a column the database updates itself"))
        );
    }
    assert!(
        table
            .update_reference_issues(MovementWriteMode::InsertMissing, &keys, &mapped)
            .is_empty()
    );
    // A plain referenced column blocks only its own assignment.
    table.columns.last_mut().unwrap().changes_itself = false;
    assert!(
        table
            .update_reference_issues(MovementWriteMode::Upsert, &keys, &mapped)
            .is_empty()
    );
    // A referenced column the table does not list counts as generated.
    table.update_references[0].columns = vec!["hidden".into()];
    assert_eq!(
        table
            .update_reference_issues(MovementWriteMode::Upsert, &keys, &mapped)
            .len(),
        2
    );
}
