use super::{Capture, QueryOrigin, worker};
use crate::sqlserver::SqlServer;
use datastratum_core::{
    ExportFormat, ExportJob, ExportPhase, QueryExportEngine, QueryResultPage, QueryResultSource,
    QueryRunSource,
};
use datastratum_export_jobs::{Admission, Destination, Store, now_ms};
use datastratum_sqlserver::{Connect, Session};
use std::{env, fs, path::Path, sync::Arc};
use uuid::Uuid;

const WINDOW: &str = "sqlserver-test";
const ROWS: usize = 51_025;
const CREATE: &str =
    "CREATE TABLE #ds_export(id int NOT NULL PRIMARY KEY, amount decimal(38,4) NOT NULL);
    WITH digits(n) AS (SELECT n FROM (VALUES(0),(1),(2),(3),(4),(5),(6),(7),(8),(9)) d(n))
    INSERT #ds_export SELECT TOP (51025) ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS row_id,
        CONVERT(decimal(38,4),'9007199254740993.0100')
    FROM digits a CROSS JOIN digits b CROSS JOIN digits c CROSS JOIN digits d CROSS JOIN digits e ORDER BY row_id;";
const OUTPUT: &str = "UPDATE #ds_export SET amount = amount + 1
    OUTPUT inserted.id, inserted.amount;
    SELECT COUNT(*) AS remaining FROM #ds_export;";

fn connection() -> Connect {
    assert_eq!(env::var("DS_SQLSERVER_FIXTURE").as_deref(), Ok("1"));
    let file = |key: &str, max: u64| {
        let path = env::var_os(key).expect(key);
        assert!(fs::metadata(&path).unwrap().len() <= max);
        fs::read(path).unwrap()
    };
    Connect {
        host: "localhost".into(),
        port: env::var("DS_SQLSERVER_FIXTURE_PORT")
            .unwrap()
            .parse()
            .unwrap(),
        database: "datastratum_driver_fixture".into(),
        user: env::var("DS_SQLSERVER_FIXTURE_USER").unwrap(),
        password: String::from_utf8(file("DS_SQLSERVER_FIXTURE_PASSWORD_FILE", 4096))
            .unwrap()
            .trim_end_matches(['\r', '\n'])
            .to_owned(),
        ca_pem: Some(file("DS_SQLSERVER_FIXTURE_CA_FILE", 256 * 1024)),
    }
}

fn destination(
    store: &Store,
    path: &Path,
    id: Uuid,
    origin: &QueryOrigin,
) -> Arc<datastratum_export_jobs::Run> {
    let format = ExportFormat::Csv;
    let destination = Destination::capture(path, format).unwrap();
    let job = ExportJob {
        id: id.to_string(),
        format,
        phase: ExportPhase::Queued,
        connection_id: origin.connection_id.clone(),
        connection_revision: origin.connection_revision,
        database: origin.database.clone(),
        schema: String::new(),
        table: "Query result".into(),
        role: origin.role.clone(),
        source_tab_id: origin.editor_id.clone(),
        session_id: None,
        scope: "Fixture".into(),
        destination: destination.path().display().to_string(),
        rows: "0".into(),
        bytes: None,
        started_at_ms: now_ms(),
        elapsed_ms: 0,
        message: None,
    };
    let Admission::New(run) = store.admit(id, &[0; 32], job, destination).unwrap() else {
        panic!("new job expected");
    };
    Arc::new(run)
}

fn result_source(id: Uuid, run: String, result: u32, index: u32, size: u32) -> QueryResultSource {
    QueryResultSource {
        engine: QueryExportEngine::Sqlserver,
        session_id: id.to_string(),
        editor_id: id.to_string(),
        run_id: run,
        statement: 0,
        result,
        page: QueryResultPage {
            index,
            size: Some(size),
        },
    }
}

#[tokio::test]
#[ignore = "requires the project-owned TLS SQL Server fixture"]
async fn sqlserver_exports_retained_files_and_acknowledges_explicit_tds_batch_before_publish() {
    let server = SqlServer::new(true);
    let session = Session::connect(connection()).await.unwrap();
    eprintln!(
        "SQL Server {} {}, {} {}",
        session.identity().version,
        session.identity().edition,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let id = server.fixture_editor(WINDOW, session);
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let query = format!(
        "{CREATE} UPDATE #ds_export SET amount=amount+1
        OUTPUT inserted.id, inserted.amount WHERE id<=1050;"
    );
    let first = server
        .execute_editor(id, WINDOW, Uuid::new_v4(), 1, &query)
        .await
        .unwrap();
    let source = result_source(id, first.run_id, 0, 1, 1000);
    assert!(
        server
            .capture_result(&source, "wrong-window")
            .await
            .is_err()
    );
    for is_page in [false, true] {
        let result = server.capture_result(&source, WINDOW).await.unwrap();
        assert_eq!(result.rows, 1050);
        assert!(result.entire_unavailable.is_none());
        let page = if is_page {
            Some((result.read)(source.page).await.unwrap())
        } else {
            None
        };
        let file = directory
            .path()
            .join(if is_page { "page.csv" } else { "entire.csv" });
        let job = Uuid::new_v4();
        let run = destination(&store, &file, job, &result.origin);
        worker::write(&run, Capture::Result(result), page, ExportFormat::Csv, job)
            .await
            .unwrap();
        let file = fs::read_to_string(file).unwrap();
        assert_eq!(file.lines().next(), Some("id,amount"));
        assert_eq!(file.lines().count(), if is_page { 51 } else { 1051 });
        assert!(
            file.lines()
                .skip(1)
                .all(|line| line.ends_with(",9007199254740994.0100"))
        );
        assert_eq!(
            store.get(job).unwrap().unwrap().phase,
            ExportPhase::Published
        );
    }

    let run_source = QueryRunSource {
        engine: QueryExportEngine::Sqlserver,
        session_id: id.to_string(),
        editor_id: id.to_string(),
        previous_run_id: Some(source.run_id.clone()),
        sql: OUTPUT.into(),
        start: 0,
        end: OUTPUT.encode_utf16().count() as u32,
        bindings: Vec::new(),
        sequence: Some(2),
    };
    let capture = server.capture_run(&run_source, WINDOW).await.unwrap();
    assert_eq!(capture.review_sql, OUTPUT);
    let file = directory.path().join("stream.csv");
    let job = Uuid::new_v4();
    let run = destination(&store, &file, job, &capture.origin);
    worker::write(&run, Capture::Run(capture), None, ExportFormat::Csv, job)
        .await
        .unwrap();
    assert!(server.capture_run(&run_source, WINDOW).await.is_err());
    assert!(server.capture_result(&source, WINDOW).await.is_err());
    let streamed = fs::read_to_string(file).unwrap();
    let mut seen = vec![false; ROWS + 1];
    for line in streamed.lines().skip(1) {
        let (n, amount) = line.split_once(',').unwrap();
        let n: usize = n.parse().unwrap();
        assert!((1..=ROWS).contains(&n));
        assert!(!std::mem::replace(&mut seen[n], true));
        // The original UPDATE ran exactly once whether or not its result was exported.
        assert_eq!(
            amount,
            if n <= 1050 {
                "9007199254740995.0100"
            } else {
                "9007199254740994.0100"
            }
        );
    }
    assert!(seen[1..].iter().all(|found| *found));
    let receipt = store.get(job).unwrap().unwrap();
    assert_eq!(receipt.rows, ROWS.to_string());
    assert_eq!(
        receipt.bytes.as_deref(),
        Some(streamed.len().to_string().as_str())
    );
    assert_eq!(receipt.phase, ExportPhase::Published);
    let first_run = result_source(id, job.to_string(), 0, 0, 50);
    assert!(
        server
            .capture_result(&first_run, WINDOW)
            .await
            .unwrap()
            .entire_unavailable
            .is_some()
    );
    let later_set = result_source(id, job.to_string(), 1, 0, 50);
    assert_eq!(
        server
            .capture_result(&later_set, WINDOW)
            .await
            .unwrap()
            .rows,
        1
    );

    let failure_sql = "SELECT 1 AS sent; THROW 51000, 'controlled failure after output', 1;";
    let failed = QueryRunSource {
        previous_run_id: Some(job.to_string()),
        sql: failure_sql.into(),
        start: 0,
        end: failure_sql.encode_utf16().count() as u32,
        sequence: Some(3),
        ..run_source
    };
    let capture = server.capture_run(&failed, WINDOW).await.unwrap();
    let file = directory.path().join("preserved.csv");
    fs::write(&file, b"previous output\n").unwrap();
    let job = Uuid::new_v4();
    let run = destination(&store, &file, job, &capture.origin);
    let error = worker::write(&run, Capture::Run(capture), None, ExportFormat::Csv, job)
        .await
        .unwrap_err();
    assert!(error.contains("51000"));
    run.abort(error).unwrap();
    assert_eq!(store.get(job).unwrap().unwrap().phase, ExportPhase::Failed);
    assert_eq!(fs::read(&file).unwrap(), b"previous output\n");
}
