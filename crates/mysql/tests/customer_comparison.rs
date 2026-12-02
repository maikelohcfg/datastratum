//! The owner process controls independent writes and socket loss in two disposable TLS engines.
use datastratum_core::{TRANSFER_MAX_CHUNK_BYTES, TRANSFER_MAX_CHUNK_ROWS, TransferCustomer};
use datastratum_mysql::{Family, MysqlConnection, TableFailure, comparison as my};
use datastratum_postgres::{Config, Session, comparison as pg, table::Table};
use std::{env, fs, path::PathBuf, time::Duration};
use tokio::time::{sleep, timeout};

struct Fixture {
    root: PathBuf,
    ca: Vec<u8>,
    password: Vec<u8>,
    oid: u32,
}

impl Fixture {
    fn new() -> Self {
        let root = PathBuf::from(env::var_os("DS_COMPARE_TEST_DIR").unwrap());
        Self {
            ca: fs::read(root.join("ca.crt")).unwrap(),
            password: fs::read(root.join("reader.secret")).unwrap(),
            root,
            oid: env::var("DS_COMPARE_OID").unwrap().parse().unwrap(),
        }
    }

    async fn pg(&self, login: &str) -> Session {
        let mut cfg = Config::new();
        cfg.host("localhost")
            .port(env::var("DS_COMPARE_PG_PORT").unwrap().parse().unwrap())
            .dbname("postgres")
            .user(login)
            .password(&self.password);
        Session::connect(cfg, Some(&self.ca)).await.unwrap()
    }

    async fn source(
        &self,
        login: &str,
    ) -> Result<pg::Snapshot, datastratum_postgres::transfer::TransferError> {
        pg::Snapshot::begin(self.pg(login).await, "public", "customers", self.oid).await
    }

    async fn target(
        &self,
        login: &str,
        table: &str,
    ) -> Result<my::Snapshot, datastratum_mysql::TableError> {
        let connection = MysqlConnection::connect_for_editor(
            Family::Mysql,
            "localhost",
            env::var("DS_COMPARE_MY_PORT").unwrap().parse().unwrap(),
            "datastratum_fixture",
            login,
            &self.password,
            Some(&self.ca),
        )
        .await
        .unwrap();
        my::Snapshot::begin(connection, table).await
    }

    async fn owner(&self, change: &str) {
        fs::write(self.root.join(change), []).unwrap();
        timeout(Duration::from_secs(30), async {
            while !self.root.join(format!("{change}.done")).exists() {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
}

fn check_page(rows: &[TransferCustomer]) {
    assert!(rows.len() <= TRANSFER_MAX_CHUNK_ROWS);
    assert!(
        rows.iter()
            .map(|r| r.canonical_bytes().len())
            .sum::<usize>()
            <= TRANSFER_MAX_CHUNK_BYTES
    );
    assert!(rows.windows(2).all(|r| r[0].id < r[1].id));
}

fn check_first(row: &TransferCustomer, changed: bool) {
    assert_eq!(row.id, i64::MIN);
    assert!(row.name == if changed { "Later" } else { "東京 🍐" });
    assert!(row.credit_limit == "-9999999999999999.99999999");
    assert!(row.joined_at == "2024-03-10 05:00:00.123456");
    assert!(row.notes.is_none());
    assert!(row.phone.as_deref() == Some(""));
}

#[tokio::test]
#[ignore = "requires customer_comparison_fixture.py"]
async fn two_pinned_visible_snapshots_are_exact_bounded_and_terminal_on_loss() {
    let f = Fixture::new();
    let mut empty = f.source("ds_empty").await.unwrap();
    assert!(empty.row_security_active);
    assert!(empty.next_page().await.unwrap().is_empty());
    assert!(empty.next_page().await.unwrap().is_empty());
    empty.finish().await.unwrap();

    let mut anonymous_grant = f
        .target("ds_presented_login", "guest_customers")
        .await
        .unwrap();
    assert!(anonymous_grant.login == "ds_presented_login" && anonymous_grant.role == "@%");
    assert!(!anonymous_grant.next_page().await.unwrap().is_empty());
    anonymous_grant.finish().await.unwrap();

    let partial = f.source("ds_partial").await.err().unwrap();
    assert_eq!(partial.sqlstate.as_deref(), Some("42501"));
    let partial = f.target("ds_partial", "customers").await.err().unwrap();
    assert_eq!(
        (partial.kind, partial.code, partial.sqlstate.as_deref()),
        (TableFailure::Denied, Some(1143), Some("42000"))
    );
    assert!(f.target("ds_compare", "unsigned_customers").await.is_err());
    let mut browser = f.pg("ds_compare").await;
    let table = Table::describe(&mut browser, "public", "customers")
        .await
        .unwrap();
    browser.close().await.unwrap();

    let mut a = f.source("ds_compare").await.unwrap();
    let mut b = f.target("ds_compare", "customers").await.unwrap();
    assert!(a.matches_table(&table) && a.row_security_active);
    assert!(a.role == "ds_compare" && a.login == a.role && a.database == "postgres");
    assert!(
        b.role == "ds_compare@%" && b.login == "ds_compare" && b.database == "datastratum_fixture"
    );
    assert!(a.observed_at.ends_with('Z') && b.observed_at.ends_with('Z'));
    let (a_id, b_id) = (a.identity.clone(), b.identity.clone());
    f.owner("mutate").await;

    let mut first_pg = a.next_page().await.unwrap();
    let mut first_my = b.next_page().await.unwrap();
    check_first(&first_pg[0], false);
    check_first(&first_my[0], false);
    // Both native readers returned a byte-limited prefix smaller than their row limit.
    assert!(first_pg.len() < TRANSFER_MAX_CHUNK_ROWS && first_my.len() < TRANSFER_MAX_CHUNK_ROWS);
    // This passes the statement-time boundary of the policy. A second SQL statement
    // would hide the remaining keys. Draining the original stream preserves visibility.
    sleep(Duration::from_millis(3300)).await;
    let mut keys_pg = Vec::new();
    while !first_pg.is_empty() {
        check_page(&first_pg);
        keys_pg.extend(first_pg.iter().map(|r| r.id));
        first_pg = a.next_page().await.unwrap();
    }
    let mut keys_my = Vec::new();
    while !first_my.is_empty() {
        check_page(&first_my);
        keys_my.extend(first_my.iter().map(|r| r.id));
        first_my = b.next_page().await.unwrap();
    }
    for keys in [&keys_pg, &keys_my] {
        assert!(keys.windows(2).all(|p| p[0] < p[1]));
        assert!(keys.first() == Some(&i64::MIN) && keys.last() == Some(&i64::MAX));
    }
    assert_eq!(keys_pg.len(), 1501); // one ordinary row hidden by RLS
    assert!(!keys_pg.contains(&2));
    assert_eq!(keys_my.len(), 1502);
    a.finish().await.unwrap();
    b.finish().await.unwrap();

    let mut a = f.source("ds_compare").await.unwrap();
    let mut b = f.target("ds_compare", "customers").await.unwrap();
    assert!(a.identity == a_id && b.identity == b_id);
    check_first(&a.next_page().await.unwrap()[0], true);
    check_first(&b.next_page().await.unwrap()[0], true);
    f.owner("disconnect").await;
    while let Ok(rows) = a.next_page().await {
        if rows.is_empty() {
            break;
        }
    }
    assert!(a.finish().await.is_err());
    assert!(b.next_page().await.is_err() && b.finish().await.is_err());

    let a = f.source("ds_compare").await.unwrap();
    let b = f.target("ds_compare", "customers").await.unwrap();
    drop((a, b));
    f.owner("bounds").await;
    let mut a = f.source("ds_compare").await.unwrap();
    let mut b = f.target("ds_compare", "customers").await.unwrap();
    assert!(a.next_page().await.is_err() && a.finish().await.is_err());
    let bad = b.next_page().await.err().unwrap();
    assert!(bad.kind == TableFailure::Invalid && b.finish().await.is_err());

    let mut browser = f.pg("ds_compare").await;
    let before_column = Table::describe(&mut browser, "public", "customers")
        .await
        .unwrap();
    f.owner("column").await;
    let after_column = f.source("ds_compare").await.unwrap();
    assert!(!after_column.matches_table(&before_column));
    after_column.finish().await.unwrap();
    let before_key = Table::describe(&mut browser, "public", "customers")
        .await
        .unwrap();
    f.owner("key").await;
    let after_key = f.source("ds_compare").await.unwrap();
    assert!(!after_key.matches_table(&before_key));
    after_key.finish().await.unwrap();
    browser.close().await.unwrap();

    for ddl in ["queued-column", "queued-key"] {
        f.owner(ddl).await;
        assert!(f.source("ds_compare").await.is_err());
    }

    // The owner holds AccessExclusive, then truncates and reinserts a row as the first
    // relation read waits. An older MVCC snapshot cannot safely read the replacement heap.
    f.owner("truncate").await;
    assert!(f.source("ds_compare").await.is_err());
    let mut fresh = f.source("ds_compare").await.unwrap();
    let replacement = fresh.next_page().await.unwrap();
    assert!(replacement.len() == 1 && replacement[0].id == 1);
    fresh.finish().await.unwrap();

    // MySQL atomically renames two populated tables while the reader waits on MDL.
    // The reader must pin the newly locked relation, never an earlier empty observation.
    f.owner("rename").await;
    let mut fresh = f.target("ds_compare", "customers").await.unwrap();
    let replacement = fresh.next_page().await.unwrap();
    assert!(replacement.len() == 1 && replacement[0].id == 77);
    fresh.finish().await.unwrap();
}
