//! Real PostgreSQL export conformance. Run with the development fixture owner.
#![cfg(feature = "fixtures")]

use std::env;
use std::future::{Future, ready};
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use datastratum_core::{FilterOperator, Row, TableFilter, TableQuery, TableSort, Value};
use datastratum_postgres::table::{Table, TableError};
use datastratum_postgres::{Config, Event, PageLimits, Session, ToSql, TransactionStatus};
use futures_util::FutureExt;
use tokio::sync::oneshot;

async fn session() -> Session {
    assert_eq!(env::var("PGDATABASE").unwrap(), "datastratum_fixture");
    let mut config = Config::new();
    config
        .host(env::var("PGHOST").unwrap())
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname("datastratum_fixture")
        .user(env::var("PGUSER").unwrap())
        .password(env::var("PGPASSWORD").unwrap())
        .connect_timeout(Duration::from_secs(4));
    Session::connect_loopback_fixture(config).await.unwrap()
}

async fn query(s: &mut Session, sql: &str, params: &[&(dyn ToSql + Sync)]) -> Vec<Row> {
    let mut result = Vec::new();
    s.operation()
        .unwrap()
        .run(sql, params, PageLimits::default(), |event| {
            if let Event::Page(page) = event {
                result.extend(page.rows);
            }
            ready(Ok(()))
        })
        .await
        .unwrap();
    result
}

async fn sql(s: &mut Session, statement: &str) -> Vec<Row> {
    query(s, statement, &[]).await
}

async fn with_schema<F: Future<Output = ()>>(test: impl FnOnce(String) -> F) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let mut owner = session().await;
    assert_eq!(
        sql(&mut owner, "SELECT target FROM ds_fixture_control.identity").await,
        [vec![Value::Text("development".into())]]
    );
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!(
        "ds_export_{}_{stamp}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    sql(&mut owner, &format!("CREATE SCHEMA {schema}")).await;
    let result = AssertUnwindSafe(test(schema.clone())).catch_unwind().await;
    sql(&mut owner, &format!("DROP SCHEMA {schema} CASCADE")).await;
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}

fn num(n: i64) -> Value {
    Value::Int64(n.to_string())
}

async fn collected(
    table: &Table,
    fresh: &mut Session,
    q: &TableQuery,
) -> Result<Vec<Row>, TableError> {
    let mut rows = Vec::new();
    let total = table
        .stream_export(fresh, q, |chunk| {
            rows.extend(chunk);
            ready(Ok(()))
        })
        .await?;
    assert_eq!(rows.len() as u64, total);
    Ok(rows)
}

async fn backend(s: &mut Session) -> i32 {
    match &sql(s, "SELECT pg_backend_pid()").await[0][0] {
        Value::Int64(pid) => pid.parse().unwrap(),
        _ => panic!("backend PID"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "creates a disposable one-million-row relation on the development PostgreSQL fixture"]
async fn a_million_rows_backpressure_one_snapshot_while_the_grid_reads_new_commits() {
    with_schema(|schema|async move{
        let mut catalog=session().await;
        let mut writer=session().await;
        let mut job=session().await;
        let name=format!("{schema}.million");
        sql(&mut writer,&format!("CREATE UNLOGGED TABLE {name}(id bigint PRIMARY KEY, bucket integer NOT NULL)")).await;
        sql(&mut writer,&format!("INSERT INTO {name} SELECT i,i%7 FROM generate_series(1,1000000) AS i")).await;
        sql(&mut writer,&format!("ANALYZE {name}")).await;
        let table=Table::describe(&mut catalog,&schema,"million").await.unwrap();
        let source=table.clone();
        let pid=backend(&mut job).await;
        let (first,ready_page)=oneshot::channel();
        let (release,paused)=oneshot::channel();
        let began=Instant::now();
        let worker=tokio::spawn(async move {
            let mut pause=Some((first,paused));
            let mut count=0_i64;
            let mut pages=0_u64;
            let q=TableQuery{limit:1,..Default::default()};
            let total=source.stream_export(&mut job,&q,|rows|{
                assert!(!rows.is_empty() && rows.len()<=500);
                pages+=1;
                for row in rows {
                    count+=1;
                    assert_eq!(row,[num(count),num(count%7)]);
                }
                let pause=pause.take();
                async move{
                    if let Some((first,until))=pause {first.send(()).unwrap();until.await.unwrap();}
                    Ok(())
                }
            }).await.unwrap();
            assert_eq!(job.transaction_status(),TransactionStatus::Idle);
            job.close().await.unwrap();
            (total,pages)
        });
        tokio::time::timeout(Duration::from_secs(15),ready_page).await.unwrap().unwrap();
        // PostgreSQL itself stops writing to the client while the sink is
        // parked. The native process did not drain the relation into a queue.
        tokio::time::timeout(Duration::from_secs(12),async{
            loop {
                let state=query(&mut writer,"SELECT wait_event::text FROM pg_stat_activity WHERE pid=$1 AND backend_xmin IS NOT NULL",&[&pid]).await;
                if state==[vec![Value::Text("ClientWrite".into())]] {break;}
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }).await.expect("backpressure must reach the PostgreSQL connection");
        sql(&mut writer,"BEGIN").await;
        sql(&mut writer,&format!("UPDATE {name} SET bucket=-1 WHERE id=999999")).await;
        sql(&mut writer,&format!("DELETE FROM {name} WHERE id=1000000")).await;
        sql(&mut writer,&format!("INSERT INTO {name} VALUES (1000001,8)")).await;
        sql(&mut writer,"COMMIT").await;
        let browse_start=Instant::now();
        let tail=TableQuery{filters:vec![TableFilter{column:1,operator:FilterOperator::Ge,value:Some(num(999999))}],..Default::default()};
        let current=table.page(&mut catalog,&tail,None).await.unwrap();
        assert_eq!(current.rows.into_iter().map(|r|r.values).collect::<Vec<_>>(),[vec![num(999999),num(-1)],vec![num(1000001),num(8)]]);
        let browse_ms=browse_start.elapsed().as_millis();
        release.send(()).unwrap();
        let (total,pages)=tokio::time::timeout(Duration::from_secs(120),worker).await.unwrap().unwrap();
        assert_eq!(total,1000000);assert_eq!(pages,2000);
        eprintln!("exported {total} rows in {pages} bounded chunks in {} ms; concurrent browse took {browse_ms} ms",began.elapsed().as_millis());
    }).await;
}

#[tokio::test]
#[ignore = "requires the disposable development PostgreSQL fixture"]
async fn keyless_views_column_grants_and_bound_filters_export_exact_values() {
    with_schema(|schema|async move{
        let mut catalog=session().await;
        let mut job=session().await;
        let relation=format!("{schema}.samples");
        sql(&mut catalog,&format!("CREATE TABLE {relation}(label text, k bigint, amount numeric(29,12), data bytea, secret text)")).await;
        sql(&mut catalog,&format!(r#"INSERT INTO {relation} VALUES (NULL,9007199254740993,12345678901234567.123456789012,'\x00ff','private'),('',3,0.000000000001,'\x','private'),('',3,0.000000000001,'\x','private'),('x'' OR TRUE --',2,NULL,NULL,'private')"#)).await;
        sql(&mut catalog,&format!("CREATE VIEW {schema}.exposure AS SELECT label,k,amount,data,secret,current_setting('transaction_isolation') AS isolation,current_setting('transaction_read_only') AS ro FROM {relation}")).await;
        sql(&mut catalog,&format!("CREATE VIEW {schema}.empty_view AS SELECT k FROM {relation} WHERE FALSE")).await;
        sql(&mut catalog,&format!("GRANT USAGE ON SCHEMA {schema} TO ds_reader")).await;
        sql(&mut catalog,&format!("GRANT SELECT(label,k,amount,data) ON {relation} TO ds_reader")).await;
        sql(&mut catalog,&format!("GRANT SELECT(label,k,amount,data,isolation,ro) ON {schema}.exposure TO ds_reader")).await;
        sql(&mut catalog,&format!("GRANT SELECT(k) ON {schema}.empty_view TO ds_reader")).await;
        sql(&mut catalog,"SET ROLE ds_reader").await;sql(&mut job,"SET ROLE ds_reader").await;
        let raw=Table::describe(&mut catalog,&schema,"samples").await.unwrap();
        assert!(raw.key.is_none() && !raw.privileges.select);
        assert_eq!(raw.database_name(),"datastratum_fixture");
        assert_eq!(raw.column(3).unwrap().type_modifier()-4,(29<<16)+12);
        let entire=collected(&raw,&mut job,&TableQuery{limit:0,..Default::default()}).await.unwrap();
        assert_eq!(entire.len(),4);
        assert!(entire.iter().all(|r|r.len()==4));
        let view=Table::describe(&mut catalog,&schema,"exposure").await.unwrap();
        let q=TableQuery{limit:1,filters:vec![TableFilter{column:2,operator:FilterOperator::Ge,value:Some(num(3))}],order:vec![TableSort{column:1,descending:false,nulls_first:false}]};
        let actual=collected(&view,&mut job,&q).await.unwrap();
        assert_eq!(actual.len(),3);
        assert_eq!(actual[0],actual[1]);
        assert_eq!(actual[0],vec![Value::Text("".into()),num(3),Value::Decimal("0.000000000001".into()),Value::Bytes(vec![]),Value::Text("repeatable read".into()),Value::Text("on".into())]);
        assert_eq!(actual[2],vec![Value::Null,num(9007199254740993),Value::Decimal("12345678901234567.123456789012".into()),Value::Bytes(vec![0,255]),Value::Text("repeatable read".into()),Value::Text("on".into())]);
        let literal=TableQuery{filters:vec![TableFilter{column:1,operator:FilterOperator::Eq,value:Some(Value::Text("x' OR TRUE --".into()))}],..Default::default()};
        assert_eq!(collected(&view,&mut job,&literal).await.unwrap().len(),1);
        let hidden=TableQuery{filters:vec![TableFilter{column:5,operator:FilterOperator::IsNull,value:None}],..Default::default()};
        assert!(matches!(view.validate_export_query(&hidden),Err(TableError::Unsupported)));
        let empty=Table::describe(&mut catalog,&schema,"empty_view").await.unwrap();
        assert_eq!(empty.stream_export(&mut job,&TableQuery::default(),|_| -> std::future::Ready<Result<(),()>> {panic!("empty export emitted a row page")}).await.unwrap(),0);
    }).await;
}

#[tokio::test]
#[ignore = "requires the disposable development PostgreSQL fixture"]
async fn source_descriptor_and_role_are_checked_again_on_the_fresh_job_session() {
    with_schema(|schema| async move {
        let mut tab = session().await;
        let mut job = session().await;
        let q = TableQuery::default();
        sql(
            &mut tab,
            &format!("CREATE TABLE {schema}.t(id int PRIMARY KEY)"),
        )
        .await;
        sql(
            &mut tab,
            &format!("CREATE VIEW {schema}.v AS SELECT id FROM {schema}.t"),
        )
        .await;
        let table = Table::describe(&mut tab, &schema, "t").await.unwrap();
        let view = Table::describe(&mut tab, &schema, "v").await.unwrap();
        assert!(matches!(
            collected(&table, &mut tab, &q).await,
            Err(TableError::WrongSession)
        ));
        sql(&mut tab, &format!("INSERT INTO {schema}.t VALUES(1)")).await;
        sql(&mut tab, "BEGIN").await;
        sql(&mut tab, &format!("INSERT INTO {schema}.t VALUES(2)")).await;
        assert_eq!(
            collected(&view, &mut job, &q).await.unwrap(),
            [vec![num(1)]]
        );
        assert_eq!(tab.transaction_status(), TransactionStatus::Active);
        sql(&mut tab, "ROLLBACK").await;
        sql(
            &mut tab,
            &format!("CREATE OR REPLACE VIEW {schema}.v AS SELECT -id AS id FROM {schema}.t"),
        )
        .await;
        let mut delivered = false;
        assert!(matches!(
            view.stream_export(&mut job, &q, |_| {
                delivered = true;
                ready(Ok(()))
            })
            .await,
            Err(TableError::Changed)
        ));
        assert!(!delivered);
        sql(
            &mut tab,
            &format!("GRANT USAGE ON SCHEMA {schema} TO ds_reader"),
        )
        .await;
        sql(
            &mut tab,
            &format!("GRANT SELECT ON {schema}.t TO ds_reader"),
        )
        .await;
        sql(&mut job, "SET ROLE ds_reader").await;
        assert!(matches!(
            collected(&table, &mut job, &q).await,
            Err(TableError::Changed)
        ));
        sql(&mut job, "RESET ROLE").await;
        sql(&mut tab, &format!("ALTER TABLE {schema}.t RENAME TO old")).await;
        sql(
            &mut tab,
            &format!("CREATE TABLE {schema}.t(id int PRIMARY KEY)"),
        )
        .await;
        assert!(matches!(
            collected(&table, &mut job, &q).await,
            Err(TableError::Changed)
        ));
        assert_eq!(job.transaction_status(), TransactionStatus::Idle);
    })
    .await;
}

#[tokio::test]
#[ignore = "requires the disposable development PostgreSQL fixture"]
async fn backpressure_bounds_wide_batches_and_drop_retires_only_the_job_session() {
    with_schema(|schema|async move{
        let mut tab=session().await;
        let mut job=session().await;
        sql(&mut tab,&format!("CREATE VIEW {schema}.wide AS SELECT i,repeat('x',75000) AS payload FROM generate_series(1,41) i")).await;
        let wide=Table::describe(&mut tab,&schema,"wide").await.unwrap();
        let q=TableQuery::default();
        let mut chunks=0;
        let total=wide.stream_export(&mut job,&q,|rows|{
            assert!(!rows.is_empty() && rows.len()<15);
            assert!(serde_json::to_vec(&rows).unwrap().len()<=1024*1024);
            chunks+=1;ready(Ok(()))
        }).await.unwrap();
        assert_eq!(total,41);assert!(chunks>=3);
        assert!(matches!(wide.stream_export(&mut job,&q,|_|ready(Err(()))).await,Err(TableError::ExportSink)));
        let mut blocked=session().await;
        let pid=backend(&mut blocked).await;
        {
            let (arrived,waiting)=oneshot::channel();
            let mut arrived=Some(arrived);
            let future=wide.stream_export(&mut blocked,&q,|rows|{
                assert!(!rows.is_empty());
                arrived.take().unwrap().send(()).unwrap();
                std::future::pending::<Result<(),()>>()
            });
            tokio::pin!(future);
            tokio::select!{
                result=&mut future=>panic!("unexpected export completion: {result:?}"),
                signal=tokio::time::timeout(Duration::from_secs(5),waiting)=>signal.expect("sink did not receive a page").expect("export dropped the first page channel")
            }
        }
        assert_eq!(blocked.transaction_status(),TransactionStatus::Unknown);
        tokio::time::timeout(Duration::from_secs(4),async{
            while !query(&mut tab,"SELECT pid FROM pg_stat_activity WHERE pid=$1",&[&pid]).await.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("cancelled PostgreSQL job backend remained connected");
        let browser=wide.page(&mut tab,&TableQuery{limit:1,..Default::default()},None).await.unwrap();
        assert_eq!(browser.rows.len(),1);
        assert_eq!(tab.transaction_status(),TransactionStatus::Idle);
    }).await;
}
