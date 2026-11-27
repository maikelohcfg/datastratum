//! End-to-end row-limit regression using the disposable development schema.
#![cfg(feature = "fixtures")]

#[path = "support/table_fixture.rs"]
mod table_fixture;

use datastratum_core::ExportFormat;
use datastratum_import::{MAX_ROWS, decode};
use datastratum_postgres::table::{
    Table,
    import::{self, Original, Outcome, Target},
};
use std::{fmt::Write, future::ready, time::Instant};
use table_fixture::{rows, session, with_schema};

#[tokio::test]
#[ignore = "appends and verifies 100,000 synthetic rows in the local PostgreSQL development fixture"]
async fn every_row_at_the_import_limit_is_inserted_and_compared() {
    with_schema(check_capacity).await;
}

async fn check_capacity(schema: String) {
    let mut observer = session().await;
    let qualified = format!("{schema}.capacity");
    rows(
        &mut observer,
        &format!("CREATE TABLE {qualified} (id bigint PRIMARY KEY, amount numeric(18,2) NOT NULL)"),
    )
    .await;
    let table = Table::describe(&mut observer, &schema, "capacity")
        .await
        .unwrap();
    let target = Target::inspect(&mut observer, &table).await.unwrap();
    let mut csv = String::from("id,amount\n");
    for i in 1..=MAX_ROWS {
        writeln!(csv, "{i},{i}.02").unwrap();
    }
    let decoded = decode(ExportFormat::Csv, csv.as_bytes()).unwrap();
    let prepared = target.prepare(&decoded, &[Some(1), Some(2)]).unwrap();
    assert_eq!(prepared.row_count, MAX_ROWS);
    assert_eq!(prepared.preview.len(), 20);
    let mut writer = session().await;
    let original = Original::capture(&mut writer).await.unwrap();
    let started = Instant::now();
    assert_eq!(
        import::append(&mut writer, &target, &prepared, |_| ready(true)).await,
        Outcome::Committed
    );
    let append_seconds = started.elapsed().as_secs_f64();
    writer.close().await.unwrap();
    let started = Instant::now();
    let verified = import::verify(&mut observer, &target, &prepared, &original)
        .await
        .unwrap();
    assert!(!verified.original_active);
    assert_eq!(
        (verified.matched, verified.absent, verified.different),
        (MAX_ROWS, 0, 0)
    );
    assert_eq!(verified.observations.len(), 20);
    eprintln!(
        "{MAX_ROWS} rows appended in {append_seconds:.2} s and independently verified in {:.2} s",
        started.elapsed().as_secs_f64()
    );
}
