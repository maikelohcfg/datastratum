//! Measures a whole-table export on the large editor table from
//! `scripts/fixtures/big/editor.py`. Run it under `/usr/bin/time -l` to read
//! the peak memory. DS_BIG_EXPORT_FORMAT picks csv (default), json or parquet
//! and DS_BIG_EXPORT_FILE the output path.

use datastratum_application::connection::{ConnectionMode, connect_from_environment};
use datastratum_core::{ExportFormat, Row, TableQuery};
use datastratum_export::{ExportColumn, ExportWriter};
use datastratum_postgres::table::Table;
use std::{env, fs::File, time::Instant};
use tokio::sync::mpsc;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the large editor table on the development PostgreSQL fixture"]
async fn measure_whole_table_export() {
    let Ok(path) = env::var("DS_BIG_EXPORT_FILE") else {
        return;
    };
    let format = match env::var("DS_BIG_EXPORT_FORMAT").as_deref() {
        Ok("parquet") => ExportFormat::Parquet,
        Ok("json") => ExportFormat::Json,
        _ => ExportFormat::Csv,
    };
    let (mut catalog, _) = connect_from_environment(ConnectionMode::LoopbackFixture)
        .await
        .unwrap();
    let (mut job, _) = connect_from_environment(ConnectionMode::LoopbackFixture)
        .await
        .unwrap();
    let table = Table::describe(&mut catalog, "public", "big_editor_numeric")
        .await
        .unwrap();
    let columns: Vec<_> = table
        .visible_columns()
        .map(|c| ExportColumn {
            name: c.name.clone(),
            type_oid: c.type_oid,
            type_modifier: c.type_modifier(),
            nullable: c.nullable,
        })
        .collect();
    let file = File::create(&path).unwrap();
    let started = Instant::now();
    // The same hand-off as the export worker: one page in flight, written on
    // a blocking thread before PostgreSQL is asked for the next one.
    let (send, mut receive) = mpsc::channel::<Vec<Row>>(1);
    let writer = tokio::task::spawn_blocking(move || {
        let mut writer = ExportWriter::new(file, format, columns).unwrap();
        while let Some(rows) = receive.blocking_recv() {
            writer.write_page(&rows).unwrap();
        }
        writer.finish().unwrap()
    });
    let rows = table
        .stream_export(&mut job, &TableQuery::default(), |rows| {
            let send = send.clone();
            async move { send.send(rows).await.map_err(|_| ()) }
        })
        .await
        .unwrap();
    drop(send);
    let progress = writer.await.unwrap();
    assert_eq!(rows, progress.rows);
    println!(
        "format={format:?} rows={rows} bytes={} elapsed={:?}",
        progress.bytes,
        started.elapsed()
    );
}
