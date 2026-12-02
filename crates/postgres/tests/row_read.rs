use datastratum_postgres::{Config, PageLimits, Session, administration, row_read::*};
use serde_json::{Value, json};
use std::{env, fs, path::PathBuf};

async fn open(owner: bool) -> Session {
    let root = PathBuf::from(env::var_os("DS_ROW_ROOT").unwrap());
    let mut c = Config::new();
    c.host("localhost")
        .hostaddr("127.0.0.1".parse().unwrap())
        .port(env::var("DS_ROW_PORT").unwrap().parse().unwrap())
        .user(if owner { "postgres" } else { "row_login" })
        .dbname("postgres")
        .password(fs::read(root.join(if owner { "server/password" } else { "login" })).unwrap());
    Session::connect(c, Some(&fs::read(root.join("ca.crt")).unwrap()))
        .await
        .unwrap()
}
async fn change(owner: &mut Session, sql: &str) {
    owner
        .operation()
        .unwrap()
        .run(sql, &[], PageLimits::default(), |_| {
            std::future::ready(Ok(()))
        })
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "Run crates/postgres/tests/row_read_fixture.py against its disposable PostgreSQL server"]
async fn read_reviewed_window() {
    let mut reader = open(false).await;
    let login = administration::identity(&mut reader).await.unwrap();
    let mut owner = open(true).await;
    let scope = options(&mut reader, &login, "public", "orders")
        .await
        .unwrap();
    assert_eq!(scope.key, "id");
    assert_eq!(
        scope
            .columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["id", "status", "is_gift"]
    );
    let columns = ["id".into(), "status".into()];
    let observe = async |s: &mut Session| {
        page(
            s,
            &login,
            "public",
            "orders",
            &columns,
            Some(9007199254740992),
            5,
        )
        .await
    };
    let original = observe(&mut reader).await.unwrap();
    assert!(original.options == scope);
    assert_eq!(original.row_count, 5);
    assert_eq!(original.result_json.len(), 266);
    let values: Value = serde_json::from_str(&original.result_json).unwrap();
    assert_eq!(
        values["rows"],
        json!([
            ["9007199254740993", "packed"],
            ["9007199254740996", "queued"],
            ["9007199254740997", null],
            ["9007199254740999", "shipped"],
            ["9007199254741002", "packed"]
        ])
    );
    assert!(original == observe(&mut reader).await.unwrap());
    let plan = estimate(
        &mut reader,
        &login,
        "public",
        "orders",
        &columns,
        9007199254740992,
    )
    .await
    .unwrap();
    assert!(plan.options == original.options);
    assert_eq!(
        plan.sql,
        "SELECT \"id\", \"status\"\nFROM ONLY \"public\".\"orders\"\nWHERE \"id\" OPERATOR(pg_catalog.>) $1::pg_catalog.int8\nORDER BY \"id\" ASC\nLIMIT 5;"
    );
    let tree: Value = serde_json::from_str(&plan.result_json).unwrap();
    assert_eq!(tree["nodes"][0]["type"], "Limit");
    assert!(plan.node_count >= 2);
    for hidden in ["orders", "id", "status", "9007199254740992"] {
        assert!(!plan.result_json.contains(&format!("\"{hidden}\"")));
    }

    let with_bool = page(
        &mut reader,
        &login,
        "public",
        "orders",
        &["id".into(), "is_gift".into()],
        None,
        3,
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&with_bool.result_json).unwrap()["rows"][1][1],
        true
    );
    let empty = page(
        &mut reader,
        &login,
        "public",
        "orders",
        &columns,
        Some(i64::MAX),
        1,
    )
    .await
    .unwrap();
    assert_eq!(empty.row_count, 0);
    assert!(empty.result_json.ends_with("\"rows\":[]}"));
    for denied in [
        vec!["status".into()],
        vec!["id".into(), "private_note".into()],
        vec!["id".into(), "id".into()],
    ] {
        assert!(
            page(&mut reader, &login, "public", "orders", &denied, None, 1)
                .await
                .is_err()
        );
    }
    assert!(
        page(&mut reader, &login, "public", "orders", &columns, None, 2)
            .await
            .is_err()
    );
    change(
        &mut owner,
        "UPDATE public.orders SET status = U&'a\\202E\"' WHERE id=9007199254740993",
    )
    .await;
    let edited = observe(&mut reader).await.unwrap();
    assert!(edited != original);
    assert_eq!(
        serde_json::from_str::<Value>(&edited.result_json).unwrap()["rows"][0][1],
        "a\u{202e}\""
    );

    // Oversized single cells (larger than the driver's frame limit) and collectively
    // oversized escaped values must both take the server's whole-page-withheld branch.
    change(
        &mut owner,
        "UPDATE public.orders SET status=repeat('x',9*1024*1024) WHERE id=9007199254740993",
    )
    .await;
    assert!(matches!(observe(&mut reader).await, Err(msg) if msg.contains("4 KiB")));
    change(
        &mut owner,
        "UPDATE public.orders SET status=repeat(chr(10),1000)",
    )
    .await;
    assert!(matches!(observe(&mut reader).await, Err(msg) if msg.contains("4 KiB")));
    change(&mut owner, "UPDATE public.orders SET status='ok'").await;
    let fresh = observe(&mut reader).await.unwrap();
    for (broaden, restore) in [
        (
            "GRANT SELECT ON public.orders TO ds_mcp_reader",
            "REVOKE SELECT ON public.orders FROM ds_mcp_reader",
        ),
        (
            "GRANT UPDATE(is_gift) ON public.orders TO ds_mcp_reader",
            "REVOKE UPDATE(is_gift) ON public.orders FROM ds_mcp_reader",
        ),
        (
            "ALTER DATABASE postgres OWNER TO ds_mcp_reader",
            "ALTER DATABASE postgres OWNER TO postgres",
        ),
        (
            "ALTER SCHEMA public OWNER TO ds_mcp_reader",
            "ALTER SCHEMA public OWNER TO pg_database_owner",
        ),
        (
            "ALTER ROLE ds_mcp_reader LOGIN",
            "ALTER ROLE ds_mcp_reader NOLOGIN",
        ),
        (
            "ALTER TABLE public.orders ENABLE ROW LEVEL SECURITY",
            "ALTER TABLE public.orders DISABLE ROW LEVEL SECURITY",
        ),
        (
            "CREATE TABLE public.orders_child() INHERITS(public.orders)",
            "DROP TABLE public.orders_child",
        ),
        (
            "ALTER TABLE public.orders ADD g bigint GENERATED ALWAYS AS (id) STORED",
            "ALTER TABLE public.orders DROP COLUMN g",
        ),
        (
            "CREATE INDEX order_expr ON public.orders ((id+1))",
            "DROP INDEX public.order_expr",
        ),
        (
            "CREATE POLICY p ON public.orders FOR SELECT USING(true)",
            "DROP POLICY p ON public.orders",
        ),
    ] {
        change(&mut owner, broaden).await;
        assert!(observe(&mut reader).await.is_err(), "{broaden}");
        change(&mut owner, restore).await;
        // Revoking table-level SELECT also removes individual SELECT grants.
        change(
            &mut owner,
            "GRANT SELECT(id,status,is_gift) ON public.orders TO ds_mcp_reader",
        )
        .await;
        assert!(fresh == observe(&mut reader).await.unwrap(), "{restore}");
    }
    change(
        &mut owner,
        "REVOKE SELECT(status) ON public.orders FROM ds_mcp_reader",
    )
    .await;
    change(
        &mut owner,
        "GRANT SELECT(status) ON public.orders TO PUBLIC",
    )
    .await;
    assert!(observe(&mut reader).await.is_err());
    change(
        &mut owner,
        "REVOKE SELECT(status) ON public.orders FROM PUBLIC",
    )
    .await;
    change(
        &mut owner,
        "GRANT SELECT(status) ON public.orders TO ds_mcp_reader",
    )
    .await;
    assert!(fresh == observe(&mut reader).await.unwrap());
    change(&mut owner, "ALTER TABLE public.orders DROP COLUMN status").await;
    change(
        &mut owner,
        "ALTER TABLE public.orders ADD COLUMN status text DEFAULT 'ok'",
    )
    .await;
    change(
        &mut owner,
        "GRANT SELECT(status) ON public.orders TO ds_mcp_reader",
    )
    .await;
    let replacement = observe(&mut reader).await.unwrap();
    assert_eq!(fresh.result_json, replacement.result_json);
    assert!(fresh != replacement);

    change(
        &mut owner,
        "ALTER TABLE public.orders RENAME COLUMN status TO \"state \"\" quoted\"",
    )
    .await;
    let quoted = page(
        &mut reader,
        &login,
        "public",
        "orders",
        &["id".into(), "state \" quoted".into()],
        None,
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&quoted.result_json).unwrap()["columns"][1]["name"],
        "state \" quoted"
    );
    change(&mut owner, "REVOKE ds_mcp_reader FROM row_login").await;
    assert!(
        matches!(options(&mut reader,&login,"public","orders").await, Err(m) if m.contains("42501"))
    );
}
