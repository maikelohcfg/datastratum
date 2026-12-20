//! Transfer guards for foreign keys, triggers and row-level security. The setup
//! runs as the fixture database's owner (`dbo`), because it creates a schema, a
//! function, a security policy and users. The limited checks connect as the runner's
//! two guard logins, which have no server role and no database user until the setup
//! maps each to a user it grants and denies. They are real connections, not
//! `EXECUTE AS`: the driver retires a connection whose identity changes.
//!
//! A DENY of VIEW DEFINITION on the schema also hides the table's indexes, so for that
//! user `unlisted_reference_columns` is empty: incomplete, which `triggers_visible`
//! false marks, and which keeps every write mode refused in the desktop.
use super::{guard_fixture, owner_fixture, run};
use datastratum_sqlserver::{Session, grid::GridTable};

async fn table(session: &mut Session, schema: &str, name: &str) -> GridTable {
    let object = session
        .objects_matching(0, 1, name, Some(schema), true)
        .await
        .unwrap()
        .items
        .remove(0);
    session.grid_table(object.id).await.unwrap()
}

#[tokio::test]
#[ignore = "requires the project-owned TLS SQL Server fixture; run only under emulation so far"]
async fn sqlserver_movement_guards_report_update_actions_triggers_and_filters() {
    let mut owner = Session::connect(owner_fixture()).await.unwrap();
    let schema = format!("movement_guard_{}", owner.identity().spid);
    let user = format!("{schema}_limited");
    let limited_login = guard_fixture(
        "DS_SQLSERVER_FIXTURE_GUARD_USER",
        "DS_SQLSERVER_FIXTURE_GUARD_PASSWORD_FILE",
    );
    let denied_login = guard_fixture(
        "DS_SQLSERVER_FIXTURE_DENIED_USER",
        "DS_SQLSERVER_FIXTURE_DENIED_PASSWORD_FILE",
    );
    for statement in [
        format!("CREATE SCHEMA {schema}"),
        format!(
            "CREATE TABLE {schema}.parent (id BIGINT PRIMARY KEY, code NVARCHAR(20) NOT NULL UNIQUE, region INT NOT NULL, part INT NOT NULL, note NVARCHAR(20), CONSTRAINT pair UNIQUE (part, region))"
        ),
        format!(
            "CREATE TABLE {schema}.follows (id BIGINT PRIMARY KEY, code NVARCHAR(20) CONSTRAINT follows_code REFERENCES {schema}.parent(code) ON UPDATE CASCADE)"
        ),
        // SQL Server needs a foreign key to name the referenced key's columns in that
        // key's order; it still differs from the table's column order (region, part).
        format!(
            "CREATE TABLE {schema}.clears (id BIGINT PRIMARY KEY, region INT, part INT, CONSTRAINT clears_pair FOREIGN KEY (part, region) REFERENCES {schema}.parent(part, region) ON UPDATE SET NULL)"
        ),
        format!(
            "CREATE TABLE {schema}.keeps (id BIGINT PRIMARY KEY, parent BIGINT REFERENCES {schema}.parent(id))"
        ),
        format!("CREATE TABLE {schema}.audited (id BIGINT PRIMARY KEY, note NVARCHAR(20))"),
        format!(
            "CREATE TABLE {schema}.audit_log (id BIGINT IDENTITY PRIMARY KEY, seen DATETIME2 NOT NULL)"
        ),
        format!(
            "EXEC(N'CREATE TRIGGER {schema}.audited_insert ON {schema}.audited AFTER INSERT AS INSERT INTO {schema}.audit_log(seen) VALUES (SYSUTCDATETIME())')"
        ),
        format!("CREATE TABLE {schema}.tenants (id BIGINT PRIMARY KEY, tenant INT NOT NULL)"),
        format!(
            "EXEC(N'CREATE FUNCTION {schema}.own_tenant(@tenant INT) RETURNS TABLE WITH SCHEMABINDING AS RETURN SELECT 1 AS allowed WHERE @tenant = 1')"
        ),
        format!(
            "CREATE SECURITY POLICY {schema}.tenant_filter ADD FILTER PREDICATE {schema}.own_tenant(tenant) ON {schema}.tenants WITH (STATE = ON)"
        ),
        format!("CREATE USER {user} FOR LOGIN [{}]", limited_login.user),
        format!("GRANT SELECT, INSERT, UPDATE ON {schema}.parent TO {user}"),
        format!("GRANT SELECT, INSERT, UPDATE ON {schema}.audited TO {user}"),
        format!("GRANT SELECT ON {schema}.tenants TO {user}"),
        // VIEW DEFINITION on the database, but denied on this schema.
        format!(
            "CREATE USER {user}_denied FOR LOGIN [{}]",
            denied_login.user
        ),
        format!("GRANT VIEW DEFINITION TO {user}_denied"),
        format!("DENY VIEW DEFINITION ON SCHEMA::{schema} TO {user}_denied"),
        format!("GRANT SELECT, INSERT, UPDATE ON {schema}.parent TO {user}_denied"),
        format!("GRANT SELECT, INSERT, UPDATE ON {schema}.audited TO {user}_denied"),
    ] {
        run(&mut owner, &statement).await;
    }

    let parent = table(&mut owner, &schema, "parent").await;
    let guards = owner.movement_guards(&parent).await.unwrap();
    let mut references = guards
        .update_references
        .iter()
        .map(|r| {
            (
                r.constraint.as_str(),
                r.table.as_str(),
                r.action.as_str(),
                r.columns.clone(),
            )
        })
        .collect::<Vec<_>>();
    references.sort();
    // NO ACTION keys are omitted. Columns keep the foreign key's order.
    assert_eq!(
        references,
        [
            (
                "clears_pair",
                "clears",
                "SET NULL",
                vec!["part".to_owned(), "region".to_owned()]
            ),
            (
                "follows_code",
                "follows",
                "CASCADE",
                vec!["code".to_owned()]
            ),
        ]
    );
    assert!(guards.unlisted_reference_columns.is_empty());
    assert!(!guards.triggers && guards.triggers_visible && guards.policies_visible);

    let audited = table(&mut owner, &schema, "audited").await;
    assert!(owner.movement_guards(&audited).await.unwrap().triggers);
    let tenants = table(&mut owner, &schema, "tenants").await;
    assert_eq!(
        owner
            .movement_guards(&tenants)
            .await
            .unwrap()
            .row_filter
            .as_deref(),
        Some(format!("[{schema}].[tenant_filter]").as_str())
    );

    // A user with write rights but no VIEW DEFINITION. Whatever the catalog
    // shows it, the guards must not report complete visibility.
    let mut session = Session::connect(limited_login).await.unwrap();
    let whoami = run(
        &mut session,
        "SELECT USER_NAME(), IS_SRVROLEMEMBER('sysadmin')",
    )
    .await;
    println!("limited connection: {whoami:?}");
    let limited = session.movement_guards(&parent).await;
    let audited_limited = session.movement_guards(&audited).await;
    let tenants_limited = session.movement_guards(&tenants).await;
    let seen = run(
        &mut session,
        &format!(
            "SELECT COUNT(*) FROM sys.triggers WHERE parent_id=OBJECT_ID(N'{schema}.audited')"
        ),
    )
    .await;
    session.close().await.unwrap();
    println!("triggers visible to a user with INSERT only: {seen:?}");
    let limited = limited.unwrap();
    assert!(
        limited
            .unlisted_reference_columns
            .contains(&"code".to_owned())
    );
    assert!(!limited.triggers_visible && !limited.policies_visible);
    assert!(!audited_limited.unwrap().triggers_visible);
    let tenants_limited = tenants_limited.unwrap();
    assert!(!tenants_limited.policies_visible);

    // A DENY on the schema overrides the database-level grant. Only sysadmin
    // and dbo count as seeing everything. The DENY also hides the table's
    // indexes, so the unique-key list is empty: incomplete, not "no foreign
    // key". `triggers_visible` false marks it, and blocks every write.
    let mut session = Session::connect(denied_login).await.unwrap();
    let whoami = run(
        &mut session,
        "SELECT USER_NAME(), IS_SRVROLEMEMBER('sysadmin')",
    )
    .await;
    println!("denied connection: {whoami:?}");
    let denied = session.movement_guards(&parent).await;
    let audited_denied = session.movement_guards(&audited).await;
    session.close().await.unwrap();
    let denied = denied.unwrap();
    assert!(denied.unlisted_reference_columns.is_empty());
    assert!(!denied.triggers_visible && !denied.policies_visible);
    assert!(!audited_denied.unwrap().triggers_visible);

    for statement in [
        format!("DROP USER {user}"),
        format!("DROP USER {user}_denied"),
        format!("DROP SECURITY POLICY {schema}.tenant_filter"),
        format!("DROP FUNCTION {schema}.own_tenant"),
        format!(
            "DROP TABLE {schema}.follows, {schema}.clears, {schema}.keeps, {schema}.parent, {schema}.audited, {schema}.audit_log, {schema}.tenants"
        ),
        format!("DROP SCHEMA {schema}"),
    ] {
        run(&mut owner, &statement).await;
    }
}
