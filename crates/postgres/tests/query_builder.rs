//! Generated editable SQL versus handwritten SELECTs on the project-owned PostgreSQL 16 fixture.
//! Run the suite as fixture owner. The seeded orders test also accepts the actual read-only login.
#![cfg(feature = "fixtures")]

use std::env;
use std::future::{Future, ready};
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use datastratum_core::{
    BuilderAggregate as Aggregate, BuilderField as Field, BuilderFilter as Filter,
    BuilderJoin as Join, BuilderJoinKind as JoinKind, BuilderProjection as Projection,
    BuilderQuery as Query, BuilderSide as Side, BuilderSort as Sort, Column, FilterOperator, Row,
    Value,
};
use datastratum_postgres::table::{BuilderCatalog, Table};
use datastratum_postgres::{Config, Event, PageLimits, Session, ToSql, TransactionStatus};
use futures_util::FutureExt;

const ORDERS: &str = "Orders; archive";
const CUSTOMERS: &str = "Customer \"map";
const NOTE: &str = "Customer's \\week\\2026; path\\'annex' λ\nsecond line";
const EXACT: &str = "9007199254740993.123456789012";

#[derive(Debug, Default)]
struct Output {
    columns: Vec<Column>,
    rows: Vec<Row>,
}

async fn read(session: &mut Session, sql: &str, args: &[&(dyn ToSql + Sync)]) -> Output {
    let mut out = Output::default();
    let completed = session
        .operation()
        .unwrap()
        .run(sql, args, PageLimits::default(), |event| {
            match event {
                Event::Columns(columns) => out.columns = columns,
                Event::Page(page) => out.rows.extend(page.rows),
            }
            ready(Ok(()))
        })
        .await
        .unwrap();
    assert_eq!(completed.returned_rows, out.rows.len() as u64);
    out
}

async fn execute(s: &mut Session, sql: &str) {
    read(s, sql, &[]).await;
}

async fn connect(role: &str) -> Session {
    assert_eq!(
        env::var("DATASTRATUM_FIXTURE_TARGET").unwrap(),
        "development"
    );
    assert_eq!(env::var("PGDATABASE").unwrap(), "datastratum_fixture");
    assert_eq!(env::var("PGUSER").unwrap(), role);
    let mut config = Config::new();
    config
        .host(env::var("PGHOST").unwrap())
        .port(env::var("PGPORT").unwrap().parse().unwrap())
        .dbname("datastratum_fixture")
        .user(role)
        .password(env::var("PGPASSWORD").unwrap())
        .connect_timeout(Duration::from_secs(4));
    Session::connect_loopback_fixture(config).await.unwrap()
}

async fn fixture_session() -> Session {
    let mut session = connect("ds_fixture").await;
    let identity = read(
        &mut session,
        "SELECT target,current_database()::text,session_user::text,\
         current_setting('server_version_num')::int / 10000 FROM ds_fixture_control.identity",
        &[],
    )
    .await;
    assert_eq!(
        identity.rows,
        [vec![
            text("development"),
            text("datastratum_fixture"),
            text("ds_fixture"),
            number(16)
        ]]
    );
    session
}

async fn with_schema<F: Future<Output = ()>>(test: impl FnOnce(String) -> F) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let mut owner = fixture_session().await;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!(
        "ds_builder_{}_{stamp}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    execute(&mut owner, &format!("CREATE SCHEMA {schema}")).await;
    let result = AssertUnwindSafe(async {
        seed(&mut owner, &schema).await;
        test(schema.clone()).await;
    })
    .catch_unwind()
    .await;
    execute(&mut owner, &format!("DROP SCHEMA {schema} CASCADE")).await;
    owner.close().await.unwrap();
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}

async fn seed(s: &mut Session, schema: &str) {
    // These identifier literals also serve as an independent spelling of the SQL expected
    // below. All schema names originate from with_schema. The test's tricky text travels bound.
    let customers = format!(r#"{schema}."Customer ""map""#);
    let orders = format!(r#"{schema}."Orders; archive""#);
    for statement in [
        format!(
            r#"CREATE TABLE {customers} (tenant int NOT NULL, number int NOT NULL,
            "customer name" text NOT NULL, private text, PRIMARY KEY (number,tenant))"#
        ),
        format!(
            r#"CREATE TABLE {orders} ("order id" bigint PRIMARY KEY, tenant int, number int,
            amount numeric(28,12), "display ""notes" text, private text, active boolean NOT NULL,
            CONSTRAINT "Composite customer" FOREIGN KEY (number,tenant) REFERENCES {customers} (number,tenant))"#
        ),
        format!(
            "INSERT INTO {customers} VALUES (10,1,'North','n'),(20,1,'South','s'),(10,2,'West','w'),(1,10,'Wrong direction','x')"
        ),
        format!("GRANT USAGE ON SCHEMA {schema} TO ds_reader"),
        format!(r#"GRANT SELECT (tenant,number,"customer name") ON {customers} TO ds_reader"#),
        format!(
            r#"GRANT SELECT ("order id",tenant,number,amount,"display ""notes",active) ON {orders} TO ds_reader"#
        ),
    ] {
        execute(s, &statement).await;
    }
    let insert = format!(
        r#"INSERT INTO {orders} VALUES
        (9007199254740993,10,1,9007199254740993.123456789012,$1,'o1',true),
        (9007199254740994,20,1,12.000000000001,'ordinary','o2',true),
        (9007199254740995,NULL,1,8.000000000001,NULL,'o3',false),
        (9007199254740996,10,2,NULL,$1,'o4',false),
        (9007199254740997,10,1,9007199254740993.123456789013,$1,'o5',true)"#
    );
    read(s, &insert, &[&NOTE]).await;
}

async fn reader() -> Session {
    if env::var("PGUSER").unwrap() == "ds_reader" {
        let mut s = connect("ds_reader").await;
        let identity = read(&mut s,
            "SELECT current_database()::text,current_user::text,session_user::text,current_setting('transaction_read_only'),\
                current_setting('server_version_num')::int / 10000", &[]).await;
        assert_eq!(
            identity.rows,
            [vec![
                text("datastratum_fixture"),
                text("ds_reader"),
                text("ds_reader"),
                text("on"),
                number(16)
            ]]
        );
        return s;
    }
    let mut s = fixture_session().await;
    execute(&mut s, "SET ROLE ds_reader").await;
    assert_eq!(
        read(&mut s, "SELECT current_user::text", &[]).await.rows,
        [vec![text("ds_reader")]]
    );
    s
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}
fn number(value: i64) -> Value {
    Value::Int64(value.to_string())
}
fn field(side: Side, column: i16) -> Field {
    Field { side, column }
}
fn projection(aggregate: Aggregate, field: Option<Field>, alias: &str) -> Projection {
    Projection {
        aggregate,
        field,
        alias: Some(alias.into()),
    }
}
fn pick(side: Side, column: i16, alias: &str) -> Projection {
    projection(Aggregate::Field, Some(field(side, column)), alias)
}
fn select(projections: Vec<Projection>) -> Query {
    Query {
        join: None,
        projections,
        filters: vec![],
        order: vec![],
        grouped: false,
        limit: 100,
    }
}

async fn equivalent(
    s: &mut Session,
    generated: &str,
    manual: &str,
    args: &[&(dyn ToSql + Sync)],
) -> Output {
    let result = read(s, generated, &[]).await;
    let reference = read(s, manual, args).await;
    assert_eq!(
        result.columns, reference.columns,
        "column order, labels and native types"
    );
    assert_eq!(result.rows, reference.rows, "ordered native row values");
    assert_eq!(s.transaction_status(), TransactionStatus::Idle);
    result
}

#[tokio::test]
#[ignore = "requires the project-owned development PostgreSQL 16 fixture"]
async fn seeded_orders_and_customers_match_the_handwritten_read_only_query() {
    let mut native = reader().await;
    let mut editor = reader().await;
    let table = Table::describe(&mut native, "public", "orders")
        .await
        .unwrap();
    let fk = table
        .foreign_keys
        .iter()
        .find(|fk| fk.target_schema == "public" && fk.target_name == "customers")
        .unwrap()
        .oid;
    let catalog = table.builder_catalog(&mut native, Some(fk)).await.unwrap();
    let mut plan = select(vec![
        pick(Side::Target, 2, "customer"),
        pick(Side::Source, 5, "total"),
        pick(Side::Source, 1, "id"),
    ]);
    plan.join = Some(Join {
        foreign_key: fk,
        kind: JoinKind::Inner,
    });
    plan.filters = vec![
        Filter {
            field: field(Side::Source, 3),
            operator: FilterOperator::Eq,
            value: Some(text("paid")),
        },
        Filter {
            field: field(Side::Source, 1),
            operator: FilterOperator::Le,
            value: Some(number(900)),
        },
    ];
    plan.order = vec![Sort {
        projection: 3,
        descending: true,
        nulls_first: false,
    }];
    plan.limit = 4;
    catalog.verify(&mut editor).await.unwrap();
    let result = equivalent(
        &mut editor,
        &catalog.compile(&plan).unwrap(),
        "SELECT c.name AS customer,o.total AS total,o.id AS id FROM public.orders o \
         INNER JOIN public.customers c ON c.id=o.customer_id WHERE o.status=$1 AND o.id <= 900 \
         ORDER BY o.id DESC NULLS LAST LIMIT 4",
        &[&"paid"],
    )
    .await;
    assert_eq!(result.rows.len(), 4);
    assert!(result.rows.iter().all(|r| matches!(
        r.as_slice(),
        [Value::Text(_), Value::Decimal(_), Value::Int64(_)]
    )));
}

#[tokio::test]
#[ignore = "requires the project-owned development PostgreSQL 16 fixture"]
async fn quoted_projection_and_both_composite_join_kinds_preserve_exact_rows() {
    async fn check(schema: String) {
        let mut native = reader().await;
        let mut editor = reader().await;
        let table = Table::describe(&mut native, &schema, ORDERS).await.unwrap();
        let fk = &table.foreign_keys[0];
        assert_eq!(fk.target_name, CUSTOMERS);
        assert_eq!(
            fk.columns
                .iter()
                .map(|p| (p.source, p.target))
                .collect::<Vec<_>>(),
            [(3, 2), (2, 1)]
        );
        let catalog = table
            .builder_catalog(&mut native, Some(fk.oid))
            .await
            .unwrap();
        catalog.verify(&mut editor).await.unwrap();
        for (kind, join, expected) in [
            (
                JoinKind::Inner,
                "INNER",
                vec![
                    (Some("North"), 9007199254740997),
                    (Some("North"), 9007199254740993),
                    (Some("South"), 9007199254740994),
                    (Some("West"), 9007199254740996),
                ],
            ),
            (
                JoinKind::Left,
                "LEFT",
                vec![
                    (None, 9007199254740995),
                    (Some("North"), 9007199254740997),
                    (Some("North"), 9007199254740993),
                    (Some("South"), 9007199254740994),
                    (Some("West"), 9007199254740996),
                ],
            ),
        ] {
            let mut plan = select(vec![
                pick(Side::Target, 3, "buyer; label"),
                pick(Side::Source, 4, "amount"),
                pick(Side::Source, 1, "Id \"key"),
            ]);
            plan.join = Some(Join {
                foreign_key: fk.oid,
                kind,
            });
            plan.order = vec![
                Sort {
                    projection: 1,
                    descending: false,
                    nulls_first: true,
                },
                Sort {
                    projection: 3,
                    descending: true,
                    nulls_first: false,
                },
            ];
            let manual = format!(
                r#"SELECT p."customer name" AS "buyer; label", o.amount AS amount, o."order id" AS "Id ""key"
                FROM {schema}."Orders; archive" o {join} JOIN {schema}."Customer ""map" p
                    ON p.tenant=o.tenant AND p.number=o.number
                ORDER BY p."customer name" ASC NULLS FIRST, o."order id" DESC NULLS LAST LIMIT 100"#
            );
            let result =
                equivalent(&mut editor, &catalog.compile(&plan).unwrap(), &manual, &[]).await;
            let actual: Vec<_> = result
                .rows
                .iter()
                .map(|r| (r[0].clone(), r[2].clone()))
                .collect();
            let expected: Vec<_> = expected
                .into_iter()
                .map(|(name, id)| (name.map(text).unwrap_or(Value::Null), number(id)))
                .collect();
            assert_eq!(actual, expected);
        }
    }
    with_schema(check).await;
}

#[tokio::test]
#[ignore = "requires the project-owned development PostgreSQL 16 fixture"]
async fn typed_editable_filters_round_trip_under_both_string_modes() {
    async fn check(schema: String) {
        let mut native = reader().await;
        let mut editor = reader().await;
        let table = Table::describe(&mut native, &schema, ORDERS).await.unwrap();
        let catalog = table.builder_catalog(&mut native, None).await.unwrap();
        let mut plan = select(vec![
            pick(Side::Source, 5, "message"),
            pick(Side::Source, 1, "id"),
            pick(Side::Source, 4, "amount"),
        ]);
        plan.filters = vec![
            Filter {
                field: field(Side::Source, 5),
                operator: FilterOperator::Eq,
                value: Some(text(NOTE)),
            },
            Filter {
                field: field(Side::Source, 4),
                operator: FilterOperator::Eq,
                value: Some(Value::Decimal(EXACT.into())),
            },
            Filter {
                field: field(Side::Source, 7),
                operator: FilterOperator::Eq,
                value: Some(Value::Bool(true)),
            },
            Filter {
                field: field(Side::Source, 1),
                operator: FilterOperator::Ge,
                value: Some(number(9007199254740993)),
            },
        ];
        let manual = format!(
            r#"SELECT "display ""notes" AS message,"order id" AS id,amount FROM {schema}."Orders; archive"
            WHERE "display ""notes"=$1 AND amount=$2::text::numeric AND active AND "order id">=9007199254740993 LIMIT 100"#
        );
        let generated = catalog.compile(&plan).unwrap();
        // Run the same editable SQL text in both modes. The independent reference binds text
        // over PostgreSQL's protocol and never embeds the punctuation or decimal in the SQL.
        for setting in ["on", "off"] {
            execute(
                &mut editor,
                &format!("SET standard_conforming_strings={setting}"),
            )
            .await;
            assert_eq!(
                read(&mut editor, "SHOW standard_conforming_strings", &[])
                    .await
                    .rows,
                [vec![text(setting)]]
            );
            let result = equivalent(&mut editor, &generated, &manual, &[&NOTE, &EXACT]).await;
            assert_eq!(
                result.rows,
                [vec![
                    text(NOTE),
                    number(9007199254740993),
                    Value::Decimal(EXACT.into())
                ]]
            );
        }
        plan.filters = vec![
            Filter {
                field: field(Side::Source, 5),
                operator: FilterOperator::IsNull,
                value: None,
            },
            Filter {
                field: field(Side::Source, 4),
                operator: FilterOperator::IsNotNull,
                value: None,
            },
        ];
        let manual = format!(
            r#"SELECT "display ""notes" AS message,"order id" AS id,amount FROM {schema}."Orders; archive"
            WHERE "display ""notes" IS NULL AND amount IS NOT NULL LIMIT 100"#
        );
        assert_eq!(
            equivalent(&mut editor, &catalog.compile(&plan).unwrap(), &manual, &[])
                .await
                .rows,
            [vec![
                Value::Null,
                number(9007199254740995),
                Value::Decimal("8.000000000001".into())
            ]]
        );
    }
    with_schema(check).await;
}

#[tokio::test]
#[ignore = "requires the project-owned development PostgreSQL 16 fixture"]
async fn grouped_aggregates_sort_limit_and_empty_input_match_postgresql() {
    async fn check(schema: String) {
        let mut native = reader().await;
        let mut editor = reader().await;
        let table = Table::describe(&mut native, &schema, ORDERS).await.unwrap();
        let fk = table.foreign_keys[0].oid;
        let catalog = table.builder_catalog(&mut native, Some(fk)).await.unwrap();
        let mut plan = select(vec![
            pick(Side::Target, 3, "region"),
            projection(Aggregate::CountRows, None, "rows"),
            projection(Aggregate::Count, Some(field(Side::Source, 4)), "priced"),
            projection(Aggregate::Sum, Some(field(Side::Source, 4)), "total"),
            projection(Aggregate::Avg, Some(field(Side::Source, 4)), "mean"),
            projection(Aggregate::Min, Some(field(Side::Source, 4)), "low"),
            projection(Aggregate::Max, Some(field(Side::Source, 4)), "high"),
        ]);
        plan.join = Some(Join {
            foreign_key: fk,
            kind: JoinKind::Left,
        });
        plan.grouped = true;
        plan.order = vec![
            Sort {
                projection: 2,
                descending: true,
                nulls_first: false,
            },
            Sort {
                projection: 1,
                descending: true,
                nulls_first: true,
            },
        ];
        plan.limit = 3;
        let manual = format!(
            r#"SELECT p."customer name" AS region,count(*) AS rows,count(o.amount) AS priced,
            sum(o.amount) AS total,avg(o.amount) AS mean,min(o.amount) AS low,max(o.amount) AS high
            FROM {schema}."Orders; archive" o LEFT JOIN {schema}."Customer ""map" p
                    ON p.tenant=o.tenant AND p.number=o.number
            GROUP BY p."customer name" ORDER BY count(*) DESC NULLS LAST,p."customer name" DESC NULLS FIRST LIMIT 3"#
        );
        let result = equivalent(&mut editor, &catalog.compile(&plan).unwrap(), &manual, &[]).await;
        assert_eq!(result.rows.len(), 3);
        assert_eq!(
            result.rows[0][..4],
            [
                text("North"),
                number(2),
                number(2),
                Value::Decimal("18014398509481986.246913578025".into())
            ]
        );
        assert_eq!(result.rows[1][0], Value::Null);
        assert_eq!(
            result.rows[2],
            [
                text("West"),
                number(1),
                number(0),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null
            ]
        );

        let base = table.builder_catalog(&mut native, None).await.unwrap();
        let mut empty = select(vec![
            projection(Aggregate::CountRows, None, "rows"),
            projection(Aggregate::Sum, Some(field(Side::Source, 4)), "total"),
        ]);
        empty.grouped = true;
        empty.filters = vec![Filter {
            field: field(Side::Source, 1),
            operator: FilterOperator::Lt,
            value: Some(number(0)),
        }];
        let manual = format!(
            r#"SELECT count(*) AS rows,sum(amount) AS total FROM {schema}."Orders; archive"
                               WHERE "order id" < 0 LIMIT 100"#
        );
        assert_eq!(
            equivalent(&mut editor, &base.compile(&empty).unwrap(), &manual, &[])
                .await
                .rows,
            [vec![number(0), Value::Null]]
        );
    }
    with_schema(check).await;
}

#[tokio::test]
#[ignore = "requires the project-owned development PostgreSQL 16 fixture"]
async fn hidden_columns_and_changes_to_the_joined_target_invalidate_the_right_snapshot() {
    async fn check(schema: String) {
        let mut owner = fixture_session().await;
        let mut source_session = reader().await;
        let mut editor = reader().await;
        let source = Table::describe(&mut source_session, &schema, ORDERS)
            .await
            .unwrap();
        let target = format!(r#"{schema}."Customer ""map""#);
        let fk = source.foreign_keys[0].oid;
        let initial = source
            .builder_catalog(&mut source_session, Some(fk))
            .await
            .unwrap();
        assert_eq!(initial.source().visible_columns().count(), 6);
        assert_eq!(initial.target().unwrap().visible_columns().count(), 3);
        let join = Some(Join {
            foreign_key: fk,
            kind: JoinKind::Left,
        });
        let mut accessible = select(vec![
            pick(Side::Source, 1, "id"),
            pick(Side::Target, 3, "customer"),
        ]);
        accessible.join = join;
        assert!(initial.compile(&accessible).is_ok());
        for (side, hidden) in [(Side::Source, 6), (Side::Target, 4)] {
            let mut projection = accessible.clone();
            projection
                .projections
                .push(pick(side, hidden, "not selectable"));
            assert!(initial.compile(&projection).is_err());
            let mut filter = accessible.clone();
            filter.filters.push(Filter {
                field: field(side, hidden),
                operator: FilterOperator::IsNull,
                value: None,
            });
            assert!(initial.compile(&filter).is_err());
        }
        initial.verify(&mut editor).await.unwrap();
        assert!(
            initial.verify(&mut owner).await.is_err(),
            "an available owner login is a different role"
        );
        assert_eq!(owner.transaction_status(), TransactionStatus::Idle);

        execute(
            &mut owner,
            &format!(r#"REVOKE SELECT ("customer name") ON {target} FROM ds_reader"#),
        )
        .await;
        // A target non-key column changed. The source descriptor and every FK column are identical.
        source.verify_current(&mut source_session).await.unwrap();
        assert!(
            initial.verify(&mut editor).await.is_err(),
            "revoked target projection"
        );
        let reduced = source
            .builder_catalog(&mut source_session, Some(fk))
            .await
            .unwrap();
        assert_eq!(reduced.target().unwrap().visible_columns().count(), 2);
        assert!(reduced.compile(&accessible).is_err());
        assert_eq!(editor.transaction_status(), TransactionStatus::Idle);

        execute(
            &mut owner,
            &format!(r#"GRANT SELECT ("customer name") ON {target} TO ds_reader"#),
        )
        .await;
        let restored = source
            .builder_catalog(&mut source_session, Some(fk))
            .await
            .unwrap();
        restored.verify(&mut editor).await.unwrap();
        execute(
            &mut owner,
            &format!(r#"ALTER TABLE {target} RENAME COLUMN "customer name" TO "renamed customer""#),
        )
        .await;
        source.verify_current(&mut source_session).await.unwrap();
        assert!(
            restored.verify(&mut editor).await.is_err(),
            "renamed joined field with unchanged attribute number"
        );
        let renamed = source
            .builder_catalog(&mut source_session, Some(fk))
            .await
            .unwrap();
        assert_eq!(
            renamed.target().unwrap().column(3).unwrap().name,
            "renamed customer"
        );
        renamed.verify(&mut editor).await.unwrap();
        let manual = format!(
            r#"SELECT o."order id" AS id,p."renamed customer" AS customer
            FROM {schema}."Orders; archive" o LEFT JOIN {target} p ON p.tenant=o.tenant AND p.number=o.number
            ORDER BY o."order id" ASC NULLS LAST LIMIT 100"#
        );
        accessible.order.push(Sort {
            projection: 1,
            descending: false,
            nulls_first: false,
        });
        assert_eq!(
            equivalent(
                &mut editor,
                &renamed.compile(&accessible).unwrap(),
                &manual,
                &[]
            )
            .await
            .rows
            .len(),
            5
        );

        execute(
            &mut owner,
            &format!("REVOKE SELECT (number) ON {target} FROM ds_reader"),
        )
        .await;
        assert!(renamed.verify(&mut editor).await.is_err());
        assert!(source.reload_builder_source(&mut editor).await.is_err());
        let no_fk = source
            .reload_builder_source(&mut source_session)
            .await
            .unwrap();
        assert!(
            no_fk.foreign_keys.is_empty(),
            "one inaccessible part hides the whole composite relationship"
        );
        assert!(
            no_fk
                .builder_catalog(&mut source_session, Some(fk))
                .await
                .is_err()
        );
        assert!(
            no_fk
                .builder_catalog(&mut source_session, None)
                .await
                .is_ok()
        );
        execute(
            &mut owner,
            &format!(r#"REVOKE SELECT (amount) ON {schema}."Orders; archive" FROM ds_reader"#),
        )
        .await;
        assert!(
            no_fk
                .builder_catalog(&mut source_session, None)
                .await
                .is_err()
        );
        let refreshed = source
            .reload_builder_source(&mut source_session)
            .await
            .unwrap();
        let refreshed = refreshed
            .builder_catalog(&mut source_session, None)
            .await
            .unwrap();
        assert!(
            refreshed
                .source()
                .visible_columns()
                .all(|c| c.name != "amount")
        );
        assert!(
            refreshed
                .compile(&select(vec![pick(Side::Source, 4, "total")]))
                .is_err()
        );
        refreshed.verify(&mut editor).await.unwrap();
        assert_eq!(editor.transaction_status(), TransactionStatus::Idle);
    }
    with_schema(check).await;
}

#[tokio::test]
#[ignore = "requires the project-owned development PostgreSQL 16 fixture"]
async fn source_identity_and_same_shape_view_definition_are_rechecked() {
    async fn check(schema: String) {
        let mut owner = fixture_session().await;
        let mut native = reader().await;
        let mut editor = reader().await;
        let view = format!("{schema}.labeled");
        let initial_sql =
            format!(r#"SELECT "customer name" AS label FROM {schema}."Customer ""map""#);
        execute(&mut owner, &format!("CREATE VIEW {view} AS {initial_sql}")).await;
        execute(&mut owner, &format!("GRANT SELECT ON {view} TO ds_reader")).await;
        let first = Table::describe(&mut native, &schema, "labeled")
            .await
            .unwrap();
        let original = first.builder_catalog(&mut native, None).await.unwrap();
        original.verify(&mut editor).await.unwrap();
        execute(
            &mut owner,
            &format!(
                r#"CREATE OR REPLACE VIEW {view} AS
            SELECT upper("customer name") AS label FROM {schema}."Customer ""map""#
            ),
        )
        .await;
        let revised = Table::describe(&mut native, &schema, "labeled")
            .await
            .unwrap();
        assert_eq!(first.oid, revised.oid);
        assert!(
            original.verify(&mut editor).await.is_err(),
            "same name, OID and result type but new SELECT"
        );
        let before_rename = revised.builder_catalog(&mut native, None).await.unwrap();
        execute(
            &mut owner,
            &format!("ALTER VIEW {view} RENAME TO labeled_previous"),
        )
        .await;
        execute(&mut owner, &format!("CREATE VIEW {view} AS {initial_sql}")).await;
        execute(&mut owner, &format!("GRANT SELECT ON {view} TO ds_reader")).await;
        let present = Table::describe(&mut native, &schema, "labeled")
            .await
            .unwrap();
        assert_ne!(revised.oid, present.oid);
        assert!(
            before_rename.verify(&mut editor).await.is_err(),
            "a new object occupies the same qualified name"
        );
        assert!(revised.builder_catalog(&mut native, None).await.is_err());
        assert!(revised.reload_builder_source(&mut native).await.is_err());
        let reopened = present.builder_catalog(&mut native, None).await.unwrap();
        reopened.verify(&mut editor).await.unwrap();
        assert_eq!(editor.transaction_status(), TransactionStatus::Idle);
    }
    with_schema(check).await;
}

#[tokio::test]
#[ignore = "requires the project-owned development PostgreSQL 16 fixture"]
async fn typed_pasted_values_preserve_spaces_and_reject_native_float_underflow() {
    let mut session = fixture_session().await;
    for sql in [
        "CREATE TEMP TABLE pasted_filters (seq integer, token uuid, units integer, payload bytea,
            label text, small_value float4, large_value float8)",
        "INSERT INTO pasted_filters VALUES \
            (1,'123e4567-e89b-12d3-a456-426614174000',9,decode('0011','hex'),'  label  ',0,0),\
            (2,'123e4567-e89b-12d3-a456-426614174001',91,decode('0012','hex'),'label',1,1)",
        "GRANT SELECT ON pasted_filters TO ds_reader",
    ] {
        execute(&mut session, sql).await;
    }
    let namespace = read(
        &mut session,
        "SELECT pg_my_temp_schema()::regnamespace::text",
        &[],
    )
    .await;
    let Value::Text(schema) = &namespace.rows[0][0] else {
        panic!("expected the session's temporary schema")
    };
    execute(&mut session, "SET ROLE ds_reader").await;
    let source = Table::describe(&mut session, schema, "pasted_filters")
        .await
        .unwrap();
    let catalog = source.builder_catalog(&mut session, None).await.unwrap();
    for (column, name, native_type, entered, expected) in [
        (
            2,
            "token",
            "uuid",
            " 123e4567-e89b-12d3-a456-426614174000 ",
            "123e4567-e89b-12d3-a456-426614174000",
        ),
        (3, "units", "int4", "\u{00a0}9\u{00a0}", "9"),
        (4, "payload", "bytea", " \\x0011 ", "\\x0011"),
        (5, "label", "text", "  label  ", "  label  "),
        (6, "small_value", "float4", "-0e-58", "-0e-58"),
        (7, "large_value", "float8", "0e-480", "0e-480"),
    ] {
        let mut plan = select(vec![pick(Side::Source, 1, "seq")]);
        plan.filters.push(Filter {
            field: field(Side::Source, column),
            operator: FilterOperator::Eq,
            value: Some(text(entered)),
        });
        let reference = format!(
            "SELECT seq FROM pg_temp.pasted_filters WHERE {name}=$1::text::pg_catalog.{native_type} LIMIT 100"
        );
        let result = equivalent(
            &mut session,
            &catalog.compile(&plan).unwrap(),
            &reference,
            &[&expected],
        )
        .await;
        assert_eq!(
            result.rows,
            [vec![number(1)]],
            "the intended {native_type} value"
        );
    }
    for (column, ty, underflow) in [(6, "float4", "1e-58"), (7, "float8", "1e-480")] {
        assert_eq!(
            read(
                &mut session,
                "SELECT pg_catalog.pg_input_is_valid($1,$2)",
                &[&underflow, &ty]
            )
            .await
            .rows,
            [vec![Value::Bool(false)]]
        );
        let mut plan = select(vec![pick(Side::Source, 1, "seq")]);
        plan.filters.push(Filter {
            field: field(Side::Source, column),
            operator: FilterOperator::Eq,
            value: Some(Value::Float(underflow.into())),
        });
        assert!(
            catalog.compile(&plan).is_err(),
            "PostgreSQL rejects the {ty} input"
        );
    }
    session.close().await.unwrap();
}

async fn assert_view_signature(
    s: &mut Session,
    catalog: &BuilderCatalog,
    plan: &Query,
    view: &str,
) {
    let preview = catalog.preview(plan).unwrap();
    assert_eq!(preview.sql, catalog.compile(plan).unwrap());
    // PostgreSQL resolves the real overload and typmod when analyzing the view. No data needs
    // to be materialized. This is independent of the driver's own row-type display names.
    execute(s, &format!("CREATE TEMP VIEW {view} AS {}", preview.sql)).await;
    let signature = read(
        s,
        "SELECT attname::text,pg_catalog.format_type(atttypid,atttypmod)
        FROM pg_catalog.pg_attribute WHERE attrelid=pg_catalog.to_regclass($1) AND attnum>0
        AND NOT attisdropped ORDER BY attnum",
        &[&format!("pg_temp.{view}")],
    )
    .await;
    let expected: Vec<_> = signature
        .rows
        .into_iter()
        .map(|row| {
            let [Value::Text(name), Value::Text(native_type)] = row.as_slice() else {
                panic!("expected the output column name and PostgreSQL type")
            };
            Column {
                name: name.clone(),
                native_type: native_type.clone(),
            }
        })
        .collect();
    assert_eq!(
        preview.columns, expected,
        "native output signature for {view}"
    );
}

#[tokio::test]
#[ignore = "requires the project-owned development PostgreSQL 16 fixture"]
async fn preview_column_types_match_postgresql_view_typmods_and_aggregate_promotions() {
    let mut session = fixture_session().await;
    execute(&mut session, "CREATE TEMP TABLE builder_types(
        small_number smallint, whole_number integer, big_number bigint, exact_number numeric(31,10),
        single_value real, double_value double precision, currency money, catalog_name name,
        variable_label varchar(17), fixed_label char(4), message text, calendar_date date,
        local_stamp timestamp(3), zoned_stamp timestamptz(4), elapsed interval hour to minute,
        local_time time(2), offset_time timetz(3), network cidr, address inet,
        transaction_id xid8, wal_position pg_lsn, object_id oid, tuple_id tid, payload bytea, document jsonb)").await;
    let ns = read(
        &mut session,
        "SELECT pg_my_temp_schema()::regnamespace::text",
        &[],
    )
    .await;
    let Value::Text(schema) = &ns.rows[0][0] else {
        panic!("expected the session's temporary schema")
    };
    let source = Table::describe(&mut session, schema, "builder_types")
        .await
        .unwrap();
    let catalog = source.builder_catalog(&mut session, None).await.unwrap();
    let projected = source
        .visible_columns()
        .map(|column| pick(Side::Source, column.attnum, &column.name))
        .collect();
    assert_view_signature(
        &mut session,
        &catalog,
        &select(projected),
        "builder_field_types",
    )
    .await;

    let mut expressions = vec![projection(Aggregate::CountRows, None, "all_rows")];
    for column in source.visible_columns() {
        let offered = BuilderCatalog::aggregates(column);
        if matches!(
            column.name.as_str(),
            "big_number" | "exact_number" | "currency"
        ) {
            assert!(offered.contains(&Aggregate::Sum));
        }
        if matches!(
            column.name.as_str(),
            "catalog_name" | "variable_label" | "fixed_label"
        ) {
            assert!(offered.contains(&Aggregate::Min));
        }
        for op in offered {
            expressions.push(projection(
                op,
                Some(field(Side::Source, column.attnum)),
                &format!("{}_{op:?}", column.name),
            ));
        }
    }
    for (batch, subset) in expressions.chunks(64).enumerate() {
        let mut grouped = select(subset.to_vec());
        grouped.grouped = true;
        assert_view_signature(
            &mut session,
            &catalog,
            &grouped,
            &format!("builder_aggregate_types_{batch}"),
        )
        .await;
    }
    eprintln!(
        "PostgreSQL view metadata matched all {} field types and {} advertised aggregate outputs.",
        source.visible_columns().count(),
        expressions.len()
    );
    session.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires the project-owned development PostgreSQL 16 fixture"]
async fn builder_offers_only_validated_and_enforced_foreign_keys() {
    let mut session = fixture_session().await;
    for sql in [
        "CREATE TEMP TABLE builder_parent (id integer PRIMARY KEY)",
        "CREATE TEMP TABLE builder_child (id integer PRIMARY KEY, parent_id smallint)",
        "INSERT INTO builder_parent VALUES (17)",
        "INSERT INTO builder_child VALUES (1,17)",
        "ALTER TABLE pg_temp.builder_child ADD CONSTRAINT named_parent
            FOREIGN KEY (parent_id) REFERENCES pg_temp.builder_parent(id) NOT VALID",
    ] {
        execute(&mut session, sql).await;
    }
    let namespace = read(
        &mut session,
        "SELECT pg_my_temp_schema()::regnamespace::text",
        &[],
    )
    .await;
    let Value::Text(schema) = &namespace.rows[0][0] else {
        panic!("expected the session's temporary schema")
    };
    let pending = Table::describe(&mut session, schema, "builder_child")
        .await
        .unwrap();
    let fk = pending.foreign_keys[0].oid;
    assert_eq!(
        pending
            .builder_catalog(&mut session, None)
            .await
            .unwrap()
            .relationships()
            .count(),
        0
    );
    assert!(
        pending
            .builder_catalog(&mut session, Some(fk))
            .await
            .is_err()
    );

    execute(
        &mut session,
        "ALTER TABLE pg_temp.builder_child VALIDATE CONSTRAINT named_parent",
    )
    .await;
    let validated = Table::describe(&mut session, schema, "builder_child")
        .await
        .unwrap();
    let available = validated
        .builder_catalog(&mut session, Some(fk))
        .await
        .unwrap();
    assert_eq!(available.relationships().count(), 1);
    let mut plan = select(vec![
        pick(Side::Source, 1, "child"),
        pick(Side::Target, 1, "parent"),
    ]);
    plan.join = Some(Join {
        foreign_key: fk,
        kind: JoinKind::Inner,
    });
    let result = equivalent(
        &mut session,
        &available.compile(&plan).unwrap(),
        "SELECT c.id AS child,p.id AS parent FROM pg_temp.builder_child c
        JOIN pg_temp.builder_parent p ON p.id=c.parent_id LIMIT 100",
        &[],
    )
    .await;
    assert_eq!(result.rows, [vec![number(1), number(17)]]);

    // Only this connection's temporary child is altered. No data is written while its
    // constraint triggers are disabled. PG16 exposes this state separately from convalidated.
    execute(
        &mut session,
        "ALTER TABLE pg_temp.builder_child DISABLE TRIGGER ALL",
    )
    .await;
    assert!(available.verify(&mut session).await.is_err());
    let paused = Table::describe(&mut session, schema, "builder_child")
        .await
        .unwrap();
    assert_eq!(
        paused
            .builder_catalog(&mut session, None)
            .await
            .unwrap()
            .relationships()
            .count(),
        0
    );
    assert!(
        paused
            .builder_catalog(&mut session, Some(fk))
            .await
            .is_err()
    );
    execute(
        &mut session,
        "ALTER TABLE pg_temp.builder_child ENABLE TRIGGER ALL",
    )
    .await;
    let restored = Table::describe(&mut session, schema, "builder_child")
        .await
        .unwrap();
    assert!(
        restored
            .builder_catalog(&mut session, Some(fk))
            .await
            .is_ok()
    );
    session.close().await.unwrap();
}
