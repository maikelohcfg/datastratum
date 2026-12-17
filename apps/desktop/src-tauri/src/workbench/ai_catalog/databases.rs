//! Live server discovery and exact logical database members. Each member keeps
//! its original workbench authority without allocating a database workspace.
use super::{CatalogBinding, INVALID, STALE, Source, Workspaces, binding::capture};
use datastratum_postgres::administration;
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use uuid::Uuid;

const MAX_DATABASES: usize = 1024;
const MAX_DATABASE_BYTES: usize = 256 * 1024;
const INCOMPLETE: &str =
    "The live database list is incomplete. Share specific open databases instead.";
const LIMIT: &str =
    "The live database list exceeds 1024 names or 256 KiB. Share specific open databases instead.";

#[derive(PartialEq, Eq)]
pub(super) enum ServerOrigin {
    Postgres(Uuid, administration::Identity),
    Mysql,
    SqlServer(datastratum_sqlserver::CatalogServer),
    Mongo(datastratum_mongodb::CatalogAuthority),
    Key,
}

#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub(super) enum DatabaseIdentity {
    Postgres { oid: u32, is_template: bool },
    SqlServer(datastratum_sqlserver::CatalogDatabase),
    Key(u32),
    Name,
}

impl DatabaseIdentity {
    fn is_system(&self) -> bool {
        match self {
            Self::Postgres { is_template, .. } => *is_template,
            Self::SqlServer(database) => database.is_distributor,
            _ => false,
        }
    }
}

pub(crate) fn is_system_database(engine: &str, name: &str) -> bool {
    match engine {
        "postgresql" => matches!(name, "postgres" | "template0" | "template1"),
        "mysql" | "mariadb" => [
            "mysql",
            "information_schema",
            "performance_schema",
            "sys",
            "ndbinfo",
        ]
        .iter()
        .any(|system| name.eq_ignore_ascii_case(system)),
        "sqlserver" => [
            "master",
            "model",
            "msdb",
            "tempdb",
            "distribution",
            "mssqlsystemresource",
        ]
        .iter()
        .any(|system| name.eq_ignore_ascii_case(system)),
        "mongodb" => ["admin", "config", "local"]
            .iter()
            .any(|system| name.eq_ignore_ascii_case(system)),
        _ => false,
    }
}

pub(crate) async fn bind_server(
    workspaces: &Workspaces,
    owner: &str,
    workspace_id: Uuid,
    session: &str,
) -> Result<CatalogBinding, String> {
    let workspace = workspaces.get_for(owner, workspace_id).ok_or(STALE)?;
    if workspace.is_database_target() || workspace.saved_session(session).is_none() {
        return Err("Select an open saved server connection.".into());
    }
    let mut bound = capture(workspaces, owner, workspace_id, session, true).await?;
    bound.check(workspaces).await?;
    let origin = tokio::time::timeout(Duration::from_secs(20), async {
        let origin = match &bound.source {
            Source::Postgres(target, _) => {
                let (generation, identity, _) = workspace
                    .workbench
                    .ai_postgres_databases(target, Some(&target.database))
                    .await?;
                ServerOrigin::Postgres(generation, identity)
            }
            Source::Mysql(..) => {
                bound.confirm_mysql_reader(workspaces).await?;
                ServerOrigin::Mysql
            }
            Source::SqlServer(saved) => {
                let (identity, _) = workspace.workbench.ai_sqlserver_scope(saved, None).await?;
                ServerOrigin::SqlServer(identity)
            }
            Source::Mongo(_, _, native) => {
                let (identity, _) = workspace
                    .mongo
                    .ai_server_scope(session, *native, None)
                    .await?;
                ServerOrigin::Mongo(identity)
            }
            Source::Key(..) => ServerOrigin::Key,
            Source::Sqlite(_) => return Err("SQLite is shared through its open file.".into()),
        };
        Ok::<_, String>(origin)
    })
    .await
    .map_err(|_| "The native server identity read timed out.")??;
    // SQL Server user names can change between databases for the same login.
    if let Source::SqlServer(saved) = &bound.source {
        bound.role.clone_from(&saved.identity.login);
    }
    bound.server = Some(Arc::new(origin));
    bound.check(workspaces).await?;
    Ok(bound)
}

type Directory = BTreeMap<String, DatabaseIdentity>;

/// An exact, bounded observation from a single server. Keep that observation
/// through one review stage so resolving each member does not rescan the server.
pub(crate) struct DatabaseInventory {
    anchor: CatalogBinding,
    entries: Directory,
}

impl DatabaseInventory {
    pub(crate) fn names(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    pub(crate) fn is_system(&self, name: &str) -> bool {
        is_system_database(&self.anchor.engine, name)
            || self
                .entries
                .get(name)
                .is_some_and(DatabaseIdentity::is_system)
    }

    pub(crate) fn same_member(&self, binding: &CatalogBinding) -> bool {
        matches!((&self.anchor.server, &binding.server), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
            && self
                .entries
                .get(&binding.database)
                .is_some_and(|identity| binding.member.as_ref() == Some(identity))
    }

    pub(crate) async fn member(
        &self,
        workspaces: &Workspaces,
        database: &str,
    ) -> Result<CatalogBinding, String> {
        let identity = self
            .entries
            .get(database)
            .ok_or("This database is unavailable to the approved server login.")?;
        self.anchor.check(workspaces).await?;
        // The configured keyspace range includes indexes the ACL might forbid
        // selecting. Confirm the selected index on its own socket.
        if let DatabaseIdentity::Key(index) = identity {
            let Source::Key(_, _, keyspace) = &self.anchor.source else {
                return Err(STALE.into());
            };
            keyspace
                .for_database(*index)
                .map_err(|error| error.to_string())?
                .confirm()
                .await
                .map_err(|error| error.to_string())?;
            self.anchor.check(workspaces).await?;
        }
        let mut binding = self.anchor.clone();
        binding.database = database.to_owned();
        binding.member = Some(identity.clone());
        Ok(binding)
    }
}

impl CatalogBinding {
    pub(super) fn postgres_generation_matches(&self, generation: Uuid) -> bool {
        !matches!(self.server.as_deref(), Some(ServerOrigin::Postgres(expected, _)) if generation != *expected)
    }

    pub(super) async fn postgres_member_identity(
        &self,
        workspaces: &Workspaces,
    ) -> Result<Option<administration::Identity>, String> {
        let (
            Some(ServerOrigin::Postgres(generation, origin)),
            Some(DatabaseIdentity::Postgres { oid, is_template }),
        ) = (self.server.as_deref(), self.member.as_ref())
        else {
            return Ok(None);
        };
        let Source::Postgres(target, _) = &self.source else {
            return Err(STALE.into());
        };
        let workspace = workspaces
            .get_for(&self.owner, self.workspace)
            .ok_or(STALE)?;
        let (current_generation, current, matches) = workspace
            .workbench
            .ai_postgres_databases(target, Some(&self.database))
            .await?;
        if current_generation != *generation
            || current != *origin
            || matches.len() != 1
            || matches[0].name != self.database
            || matches[0].oid != *oid
            || matches[0].is_template != *is_template
        {
            return Err(STALE.into());
        }
        let mut identity = origin.clone();
        identity.database.clone_from(&self.database);
        identity.database_oid = *oid;
        Ok(Some(identity))
    }

    /// Observe the complete, accessible set. Drivers return at most one
    /// extra item above the bound, so a partial inventory cannot issue grants.
    pub(crate) async fn database_inventory(
        &self,
        workspaces: &Workspaces,
    ) -> Result<DatabaseInventory, String> {
        if self.member.is_some() {
            return Err(INVALID.into());
        }
        self.check(workspaces).await?;
        let workspace = workspaces
            .get_for(&self.owner, self.workspace)
            .ok_or(STALE)?;
        let entries = tokio::time::timeout(Duration::from_secs(20), async {
            let entries = match (&self.source, self.server.as_deref()) {
                (Source::Postgres(target, _), Some(ServerOrigin::Postgres(generation, origin))) => {
                    let (current_generation, current, items) = workspace
                        .workbench
                        .ai_postgres_databases(target, None)
                        .await?;
                    if current_generation != *generation || current != *origin {
                        return Err(STALE.into());
                    }
                    items
                        .into_iter()
                        .map(|item| {
                            (
                                item.name,
                                DatabaseIdentity::Postgres {
                                    oid: item.oid,
                                    is_template: item.is_template,
                                },
                            )
                        })
                        .collect()
                }
                (Source::Mysql(target, _, _, native), Some(ServerOrigin::Mysql)) => workspace
                    .workbench
                    .ai_mysql_databases(target, native, None)
                    .await?
                    .into_iter()
                    .map(|name| (name, DatabaseIdentity::Name))
                    .collect(),
                (Source::SqlServer(saved), Some(ServerOrigin::SqlServer(origin))) => {
                    let (current, items) = workspace
                        .workbench
                        .ai_sqlserver_scope(saved, Some(None))
                        .await?;
                    if current != *origin {
                        return Err(STALE.into());
                    }
                    items
                        .into_iter()
                        .map(|item| (item.name.clone(), DatabaseIdentity::SqlServer(item)))
                        .collect()
                }
                (Source::Mongo(_, _, native), Some(ServerOrigin::Mongo(origin))) => {
                    let (current, names) = workspace
                        .mongo
                        .ai_server_scope(&self.session, *native, Some(None))
                        .await?;
                    if current != *origin {
                        return Err(STALE.into());
                    }
                    names
                        .into_iter()
                        .map(|name| (name, DatabaseIdentity::Name))
                        .collect()
                }
                (Source::Key(_, _, keyspace), Some(ServerOrigin::Key)) => {
                    let count = keyspace
                        .database_count()
                        .await
                        .map_err(|error| format!("{INCOMPLETE} {error}"))?
                        .ok_or(INCOMPLETE)?;
                    if count as usize > MAX_DATABASES {
                        return Err(LIMIT.into());
                    }
                    (0..count)
                        .map(|index| (index.to_string(), DatabaseIdentity::Key(index)))
                        .collect()
                }
                _ => return Err(STALE.into()),
            };
            Ok::<Vec<_>, String>(entries)
        })
        .await;
        self.check(workspaces).await?;
        let entries = entries.map_err(|_| "The live database discovery timed out.")??;
        Ok(DatabaseInventory {
            anchor: self.clone(),
            entries: checked_directory(entries)?,
        })
    }
}

fn checked_directory(entries: Vec<(String, DatabaseIdentity)>) -> Result<Directory, String> {
    if entries.len() > MAX_DATABASES {
        return Err(LIMIT.into());
    }
    let mut directory = BTreeMap::new();
    for (name, identity) in entries {
        if name.is_empty() || name.len() > 512 || name.contains('\0') {
            return Err("The server returned an invalid database name.".into());
        }
        if directory.insert(name, identity).is_some() {
            return Err("The server returned an ambiguous database inventory.".into());
        }
    }
    let names: Vec<_> = directory.keys().collect();
    if serde_json::to_vec(&names).map_err(|_| INVALID)?.len() > MAX_DATABASE_BYTES {
        return Err(LIMIT.into());
    }
    Ok(directory)
}

#[cfg(test)]
mod tests {
    use super::{DatabaseIdentity, LIMIT, MAX_DATABASES, checked_directory, is_system_database};

    #[test]
    fn bulk_exclusion_matches_whole_native_database_names() {
        let mysql = [
            "mysql",
            "information_schema",
            "performance_schema",
            "sys",
            "ndbinfo",
        ];
        let cases: &[(&str, &[&str])] = &[
            ("postgresql", &["postgres", "template0", "template1"]),
            ("mysql", &mysql),
            ("mariadb", &mysql),
            (
                "sqlserver",
                &[
                    "master",
                    "model",
                    "msdb",
                    "tempdb",
                    "distribution",
                    "mssqlsystemresource",
                ],
            ),
            ("mongodb", &["admin", "config", "local"]),
        ];
        for &(engine, reserved) in cases {
            for &name in reserved {
                assert!(is_system_database(engine, name), "{engine}: {name}");
                assert_eq!(
                    is_system_database(engine, &name.to_ascii_uppercase()),
                    engine != "postgresql",
                    "{engine}: case of {name}",
                );
                for user_name in [format!("{name}_reports"), format!("team_{name}")] {
                    assert!(
                        !is_system_database(engine, &user_name),
                        "{engine}: {user_name}"
                    );
                }
            }
        }
        for engine in ["redis", "valkey", "sqlite"] {
            for name in ["0", "15", "main", "admin", "master", "postgres"] {
                assert!(!is_system_database(engine, name), "{engine}: {name}");
            }
        }
    }

    #[test]
    fn inventory_retains_case_and_denies_ambiguous_or_unbounded_names() {
        let entry = |name: &str| (name.to_owned(), DatabaseIdentity::Name);
        let entries = checked_directory(vec![entry("reporting"), entry("Reporting")]).unwrap();
        assert_eq!(
            entries.keys().map(String::as_str).collect::<Vec<_>>(),
            ["Reporting", "reporting"]
        );
        for entries in [
            vec![entry("reporting"), entry("reporting")],
            vec![entry("")],
            vec![entry("db\0name")],
        ] {
            assert!(checked_directory(entries).is_err());
        }
        let too_many = (0..=MAX_DATABASES)
            .map(|index| entry(&index.to_string()))
            .collect();
        assert_eq!(checked_directory(too_many).err().as_deref(), Some(LIMIT));
        let too_wide = (0..MAX_DATABASES)
            .map(|index| entry(&format!("{index:04}{}", "x".repeat(508))))
            .collect();
        assert_eq!(checked_directory(too_wide).err().as_deref(), Some(LIMIT));
    }
}
