use datastratum_mysql::{CatalogColumn, CatalogFailure, CatalogObject, Family, MysqlConnection};
use std::{
    env, fs,
    path::Path,
    time::{Duration, Instant},
};

async fn checkpoint(root: &Path, name: &str) {
    fs::write(root.join(name), "").unwrap();
    tokio::time::timeout(Duration::from_secs(40), async {
        while !root.join(format!("{name}.ok")).exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("fixture observer did not acknowledge a native checkpoint");
}

fn object(name: &str) -> CatalogObject {
    CatalogObject {
        name: name.to_string(),
        object_type: "BASE TABLE".into(),
        engine: Some("InnoDB".into()),
    }
}

fn columns(page: &[CatalogColumn]) -> Vec<(&str, &str, bool, Option<u32>)> {
    page.iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.native_type.as_str(),
                c.nullable,
                c.primary_key_position,
            )
        })
        .collect()
}

#[tokio::test]
#[ignore = "scripts/check-mysql-catalog-native.py supplies a disposable database, ACLs and session observer"]
async fn catalog_on_admitted_socket() {
    let directory = env::var("DS_CATALOG_ROOT").unwrap();
    let root = Path::new(&directory);
    let engine = env::var("DS_CATALOG_FAMILY").unwrap();
    let family = if engine == "mysql" {
        Family::Mysql
    } else {
        Family::Mariadb
    };
    let port = env::var("DS_CATALOG_PORT").unwrap().parse().unwrap();
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let pass = fs::read_to_string(root.join("reader")).unwrap();
    let connect = |db, user| {
        MysqlConnection::connect(
            family,
            "127.0.0.1",
            port,
            db,
            user,
            pass.strip_suffix('\n').unwrap().as_bytes(),
            Some(&ca),
        )
    };
    let db = "datastratum_fixture";
    let user = "ds_profile_reader";
    let mut conn = connect(db, user).await.unwrap();
    checkpoint(root, "admitted").await;
    let first = conn.list_objects(None).await.unwrap();
    let second = conn.list_objects(first.next.as_deref()).await.unwrap();
    assert_eq!(first.objects.len(), 25);
    assert_eq!(first.next.as_deref(), Some("page_16"));
    assert_eq!(second.objects, vec![object("page_17"), object("page_18")]);
    assert_eq!(second.next, None);
    let expected: Vec<String> = fs::read_to_string(root.join("names"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let actual: Vec<_> = first
        .objects
        .iter()
        .chain(&second.objects)
        .map(|o| o.name.clone())
        .collect();
    assert_eq!(actual, expected);
    let exact = conn.list_objects(Some("caseTwin")).await.unwrap();
    assert_eq!(exact.objects.len(), 25);
    assert_eq!(exact.next, None);

    let find = |name: &str| first.objects.iter().find(|o| o.name == name).unwrap();
    let types = conn
        .list_columns(find("fixture_type_samples"), None)
        .await
        .unwrap();
    let (int, bigint) = if family == Family::Mysql {
        ("int", "bigint unsigned")
    } else {
        ("int(11)", "bigint(20) unsigned")
    };
    assert_eq!(
        columns(&types.columns),
        [
            ("id", int, false, Some(1)),
            ("unsigned_value", bigint, false, None),
            ("exact_value", "decimal(38,18)", false, None),
            ("binary_value", "varbinary(8)", true, None),
            ("local_time", "datetime(6)", false, None),
            ("notes", "varchar(40)", true, None)
        ]
    );
    let view = find("fixture_view");
    assert_eq!(view.object_type, "VIEW");
    assert_eq!(view.engine, None);
    let view_cols = conn.list_columns(view, None).await.unwrap();
    assert_eq!(
        columns(&view_cols.columns),
        [
            ("id", int, false, None),
            ("notes", "varchar(40)", true, None)
        ]
    );
    let composite = conn
        .list_columns(find("fixture_composite"), None)
        .await
        .unwrap();
    assert_eq!(
        columns(&composite.columns),
        [
            ("first_part", int, false, Some(2)),
            ("second_part", int, false, Some(1)),
            ("public_note", "varchar(40)", true, None)
        ]
    );
    let upper = conn.list_columns(find("CaseTwin"), None).await.unwrap();
    let lower = conn.list_columns(find("caseTwin"), None).await.unwrap();
    assert_eq!(
        (
            &upper.columns[0].name,
            upper.columns[0].primary_key_position
        ),
        (&"UpperID".to_string(), Some(1))
    );
    assert_eq!(
        (
            &lower.columns[0].name,
            lower.columns[0].primary_key_position
        ),
        (&"lowerID".to_string(), None)
    );
    assert_eq!(lower.columns[1].primary_key_position, Some(1));
    let quote = conn.list_columns(find("naïve ` %_"), None).await.unwrap();
    assert_eq!(&quote.columns[0].name, "coût `_");
    assert_eq!(&quote.columns[0].native_type, "enum('MiX','déjà','Δ')");
    assert_eq!(
        quote.columns[1].primary_key_position, None,
        "A standalone unique index is not a primary key"
    );
    let wide = find("fixture_wide");
    let front = conn.list_columns(wide, None).await.unwrap();
    assert_eq!(front.columns.len(), 50);
    assert_eq!(front.next, Some(50));
    let back = conn.list_columns(wide, front.next).await.unwrap();
    assert_eq!(back.columns.len(), 3);
    assert_eq!(back.next, None);
    for (i, field) in front.columns.iter().chain(&back.columns).enumerate() {
        assert_eq!(field.ordinal, i as u32 + 1);
        assert_eq!(field.name, format!("field_{:02}", i + 1));
    }
    let last_exact = conn.list_columns(wide, Some(3)).await.unwrap();
    assert_eq!(last_exact.columns.len(), 50);
    assert_eq!(last_exact.next, None);
    assert!(
        conn.list_columns(wide, Some(53))
            .await
            .unwrap()
            .columns
            .is_empty()
    );
    assert_eq!(
        conn.list_columns(find("fixture_large"), None)
            .await
            .unwrap_err()
            .kind,
        CatalogFailure::Limit
    );
    let next_large = &second.objects[0];
    assert_eq!(
        conn.list_columns(next_large, None).await.unwrap().next,
        Some(50)
    );
    assert_eq!(
        conn.list_columns(next_large, Some(50))
            .await
            .unwrap_err()
            .kind,
        CatalogFailure::Limit
    );
    for different in [
        CatalogObject {
            engine: Some("MyISAM".into()),
            ..find("fixture_gone").clone()
        },
        CatalogObject {
            object_type: "VIEW".into(),
            ..find("fixture_gone").clone()
        },
        object("other_schema_only"),
    ] {
        assert_eq!(
            conn.list_columns(&different, None).await.unwrap_err().kind,
            CatalogFailure::Gone
        );
    }
    checkpoint(root, "remove").await;
    assert_eq!(
        conn.list_columns(find("fixture_gone"), None)
            .await
            .unwrap_err()
            .kind,
        CatalogFailure::Gone
    );
    let refreshed = conn.list_objects(None).await.unwrap();
    assert!(!refreshed.objects.iter().any(|o| o.name == "fixture_gone"));

    let mut partial = connect(db, "ds_partial_reader").await.unwrap();
    let limited = partial.list_objects(None).await.unwrap();
    assert_eq!(limited.objects, [object("fixture_composite")]);
    let fields = partial
        .list_columns(&limited.objects[0], None)
        .await
        .unwrap();
    assert_eq!(
        fields
            .columns
            .iter()
            .map(|c| (&*c.name, c.ordinal))
            .collect::<Vec<_>>(),
        [("second_part", 2), ("public_note", 3)]
    );
    assert_eq!(fields.columns[1].primary_key_position, None);
    let partial_key = fs::read_to_string(root.join("partial-key")).unwrap();
    assert_eq!(
        fields.columns[0].primary_key_position,
        partial_key.trim().parse().ok()
    );
    assert_eq!(
        partial
            .list_columns(find("fixture_type_samples"), None)
            .await
            .unwrap_err()
            .kind,
        CatalogFailure::Gone
    );
    partial.close().await.unwrap();
    let mut empty = connect("ds_empty", user).await.unwrap();
    let blank = empty.list_objects(None).await.unwrap();
    assert!(blank.objects.is_empty() && blank.next.is_none());
    empty.close().await.unwrap();

    checkpoint(root, "pause").await;
    let started = Instant::now();
    assert_eq!(
        conn.list_objects(None).await.unwrap_err().kind,
        CatalogFailure::Timeout
    );
    assert!(started.elapsed() < Duration::from_secs(14));
    checkpoint(root, "resume").await;
    assert_eq!(
        conn.list_objects(None).await.unwrap_err().kind,
        CatalogFailure::Connection
    );
    assert!(conn.ping().await.is_err());
    let _ = conn.close().await;
    let mut fresh = connect(db, user).await.unwrap();
    checkpoint(root, "kill").await;
    assert_eq!(
        fresh.list_objects(None).await.unwrap_err().kind,
        CatalogFailure::Connection
    );
    let _ = fresh.close().await;
}
