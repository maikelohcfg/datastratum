use datastratum_mysql::{Error, Failure, Family, MysqlConnection};
use std::{env, fs, path::PathBuf, time::Duration};

#[tokio::test]
#[ignore = "scripts/check-mysql-profile-native.py supplies a disposable TLS fixture"]
async fn verified_profile_lifecycle() {
    let root = PathBuf::from(env::var_os("DS_MYSQL_FIXTURE_DIR").unwrap());
    let port = env::var("DS_MYSQL_PORT").unwrap().parse::<u16>().unwrap();
    let (family, other) = match env::var("DS_MYSQL_FAMILY").unwrap().as_str() {
        "mysql" => (Family::Mysql, Family::Mariadb),
        "mariadb" => (Family::Mariadb, Family::Mysql),
        _ => panic!("unknown fixture family"),
    };
    let database = "datastratum_fixture";
    let user = "ds_profile_reader";
    let password = fs::read_to_string(root.join("reader")).unwrap();
    let pass = password.strip_suffix('\n').unwrap().as_bytes();
    let ca = fs::read(root.join("ca.crt")).unwrap();
    let unrelated = fs::read(root.join("unrelated.crt")).unwrap();
    let connect = |family| {
        MysqlConnection::connect(family, "127.0.0.1", port, database, user, pass, Some(&ca))
    };
    let tested = connect(family).await.expect("verified disposable test");
    assert_eq!(tested.report().family, Some(family));
    assert_eq!(
        tested.report().version,
        env::var("DS_MYSQL_VERSION").unwrap()
    );
    assert_eq!(
        tested.report().comment,
        env::var("DS_MYSQL_COMMENT").unwrap()
    );
    assert_eq!(tested.report().database.as_deref(), Some(database));
    tested.close().await.unwrap();

    fn rejected(result: Result<MysqlConnection, Error>, kind: Failure) -> Error {
        let error = result.err().expect("expected rejected connection");
        assert_eq!(error.kind, kind);
        error
    }
    let mismatch = rejected(connect(other).await, Failure::Mismatch);
    assert_eq!(mismatch.report.unwrap().family, Some(family));
    for (host, trust) in [
        ("127.0.0.1", None),
        ("127.0.0.1", Some(unrelated.as_slice())),
        ("localhost", Some(ca.as_slice())),
        ("127.0.0.1", Some(&b"invalid private CA"[..])),
    ] {
        rejected(
            MysqlConnection::connect(family, host, port, database, user, pass, trust).await,
            Failure::Tls,
        );
    }
    for (db, password, expected, code, state) in [
        (
            database,
            b"deliberately-incorrect".as_slice(),
            Failure::Authentication,
            1045,
            "28000",
        ),
        ("ds_absent", pass, Failure::UnknownDatabase, 1049, "42000"),
        ("ds_restricted", pass, Failure::AccessDenied, 1044, "42000"),
    ] {
        let error = rejected(
            MysqlConnection::connect(family, "127.0.0.1", port, db, user, password, Some(&ca))
                .await,
            expected,
        );
        assert_eq!(error.code, Some(code));
        assert_eq!(error.sqlstate.as_deref(), Some(state));
        assert!(error.report.is_none());
    }

    let mut live = connect(family)
        .await
        .expect("fresh verified live connection");
    live.ping().await.unwrap();
    fs::write(root.join("connected"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while !root.join("terminated").exists() {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("fixture owner must terminate the observed session");
    assert_eq!(live.ping().await.unwrap_err().kind, Failure::Connection);
    let _ = live.close().await;
}

#[tokio::test]
#[ignore = "scripts/check-mysql-profile-native.py supplies a TLS-unavailable MariaDB fixture"]
async fn requires_tls_before_authentication() {
    let port = env::var("DS_MYSQL_PORT").unwrap().parse::<u16>().unwrap();
    for family in [Family::Mysql, Family::Mariadb] {
        let error = MysqlConnection::connect(
            family,
            "127.0.0.1",
            port,
            "datastratum_fixture",
            "ds_profile_reader",
            b"synthetic-never-submitted",
            None,
        )
        .await
        .err()
        .expect("a server without TLS must be rejected");
        assert_eq!(error.kind, Failure::Tls);
        assert_eq!(error.code, None);
    }
}
