use datastratum_postgres::{
    Config, PageLimits, Session, TransactionStatus, administration,
    ai_context::explore::{Key, keys, tables},
};
use std::{env, fs, path::PathBuf};

async fn open(owner: bool) -> Session {
    let root = PathBuf::from(env::var_os("DS_AI_EXPLORE_ROOT").unwrap());
    let mut c = Config::new();
    c.host("localhost")
        .hostaddr("127.0.0.1".parse().unwrap())
        .port(env::var("DS_AI_EXPLORE_PORT").unwrap().parse().unwrap())
        .user(if owner { "postgres" } else { "explore_login" })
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
fn key(constraint: &str, from: &str, columns: &[&str], referenced: &[&str]) -> Key {
    let owned = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
    Key {
        constraint: constraint.into(),
        from: from.into(),
        to: "a".into(),
        columns: owned(columns),
        referenced: owned(referenced),
    }
}
fn approved(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[tokio::test]
#[ignore = "Run crates/postgres/tests/ai_explore_fixture.py against its disposable PostgreSQL server"]
async fn tables_and_keys_stay_within_the_grant() {
    let mut reader = open(false).await;
    let login = administration::identity(&mut reader).await.unwrap();

    // Only base tables that both roles hold a column privilege on, and that the metadata role
    // cannot read, are listed. `secret`, `login_only`, `meta_only`, `readable` and the view are not.
    let listed = tables(&mut reader, &login, "s").await.unwrap();
    assert_eq!(
        listed.names,
        [
            "a",
            "b",
            "c",
            "pair",
            "partial",
            "payroll_2027_layoffs",
            "pending"
        ]
    );
    assert_eq!(listed.more, 0);
    assert_eq!(
        tables(&mut reader, &login, "other").await.unwrap().names,
        ["audit"]
    );
    for schema in ["hidden", "missing", "pg_catalog", "information_schema"] {
        let none = tables(&mut reader, &login, schema).await.unwrap();
        assert!(none.names.is_empty() && none.more == 0, "{schema}");
    }
    // A long list is cut at 256 names in byte order and says how many are left out.
    let wide = tables(&mut reader, &login, "wide").await.unwrap();
    assert_eq!(wide.names.len(), 256);
    assert_eq!(
        (wide.names[0].as_str(), wide.names[255].as_str()),
        ("t001", "t256")
    );
    assert_eq!(wide.more, 4);
    assert!(tables(&mut reader, &login, "").await.is_err());
    assert!(tables(&mut reader, &login, "s\n").await.is_err());

    // Keys are named only between approved tables. The count of the rest holds only validated
    // keys from tables of the same schema that both roles can see, on granted columns: `c`, `pair`
    // and `payroll_2027_layoffs`. It leaves out `secret`, `hidden.audit`, `other.audit`,
    // `login_only`, `meta_only`, `readable`, `partial` and the unvalidated key of `pending`.
    let b_to_a = key("b_a_id_fkey", "b", &["a_id"], &["id"]);
    let found = keys(&mut reader, &login, "s", "a", &approved(&["a", "b"]))
        .await
        .unwrap();
    assert_eq!((found.keys, found.outside), (vec![b_to_a.clone()], 3));
    let found = keys(&mut reader, &login, "s", "b", &approved(&["a", "b"]))
        .await
        .unwrap();
    assert_eq!((found.keys, found.outside), (vec![b_to_a.clone()], 0));
    let alone = keys(&mut reader, &login, "s", "a", &approved(&["a"]))
        .await
        .unwrap();
    assert_eq!((alone.keys, alone.outside), (vec![], 4));
    // Tables that are not listed add nothing when they are named as approved.
    let all = [
        "a",
        "b",
        "c",
        "pair",
        "payroll_2027_layoffs",
        "partial",
        "pending",
        "secret",
        "login_only",
        "meta_only",
        "readable",
        "v",
        "audit",
    ];
    let found = keys(&mut reader, &login, "s", "a", &approved(&all))
        .await
        .unwrap();
    assert_eq!(
        found.keys,
        [
            b_to_a.clone(),
            key("c_a_id_fkey", "c", &["a_id"], &["id"]),
            key(
                "pair_a_id_a_code_fkey",
                "pair",
                &["a_id", "a_code"],
                &["id", "code"]
            ),
            key(
                "payroll_2027_layoffs_a_id_fkey",
                "payroll_2027_layoffs",
                &["a_id"],
                &["id"]
            ),
        ]
    );
    assert_eq!(found.outside, 0);
    // A table that is listed without its key column shows no key and counts none.
    let partial = keys(
        &mut reader,
        &login,
        "s",
        "partial",
        &approved(&["partial", "a"]),
    )
    .await
    .unwrap();
    assert_eq!((partial.keys, partial.outside), (vec![], 0));
    let pending = keys(
        &mut reader,
        &login,
        "s",
        "pending",
        &approved(&["pending", "a"]),
    )
    .await
    .unwrap();
    assert_eq!((pending.keys, pending.outside), (vec![], 0));

    // The subject must be approved and listed, and at most 64 tables can be approved.
    assert!(
        keys(&mut reader, &login, "s", "a", &approved(&["b"]))
            .await
            .is_err()
    );
    assert!(keys(&mut reader, &login, "s", "a", &[]).await.is_err());
    for hidden in [
        "secret",
        "login_only",
        "meta_only",
        "readable",
        "v",
        "missing",
    ] {
        let refused = keys(&mut reader, &login, "s", hidden, &approved(&[hidden, "a"])).await;
        assert!(refused.is_err(), "{hidden}");
    }
    let mut many: Vec<String> = (0..63).map(|n| format!("absent{n}")).collect();
    many.push("a".into());
    assert_eq!(
        keys(&mut reader, &login, "s", "a", &many)
            .await
            .unwrap()
            .outside,
        4
    );
    many.push("b".into());
    assert!(keys(&mut reader, &login, "s", "a", &many).await.is_err());

    // Every read ends idle as the login again, and a changed login is refused.
    assert_eq!(reader.transaction_status(), TransactionStatus::Idle);
    assert_eq!(administration::identity(&mut reader).await.unwrap(), login);
    let mut other = login.clone();
    other.role_oid += 1;
    assert!(tables(&mut reader, &other, "s").await.is_err());

    // Privileges are read at the time of each call.
    let mut owner = open(true).await;
    change(
        &mut owner,
        "REVOKE REFERENCES (a_id) ON s.c FROM ds_ai_meta",
    )
    .await;
    let mut reader = open(false).await;
    let found = keys(&mut reader, &login, "s", "a", &approved(&["a", "b"]))
        .await
        .unwrap();
    assert_eq!((found.keys, found.outside), (vec![b_to_a], 2));
    assert!(
        !tables(&mut reader, &login, "s")
            .await
            .unwrap()
            .names
            .contains(&"c".to_string())
    );
    change(&mut owner, "GRANT REFERENCES (a_id) ON s.c TO ds_ai_meta").await;
}
