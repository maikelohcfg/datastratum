use super::{CatalogBinding, Op, Query, Source, Workspaces, definition, object, objects, page};
use crate::workbench::ai_catalog::databases::{DatabaseIdentity, ServerOrigin};
use crate::workbench::ai_catalog::{INVALID, STALE, UNSUPPORTED};
use datastratum_mysql::{CatalogError, MysqlConnection};
use datastratum_postgres::{Session as Postgres, administration::Identity, ai_context};
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) async fn observe(
    binding: &CatalogBinding,
    workspaces: &Workspaces,
    query: Query,
) -> Result<Value, String> {
    let workspace = workspaces
        .get_for(&binding.owner, binding.workspace)
        .ok_or(STALE)?;
    match &binding.source {
        Source::Postgres(target, profiles) => {
            let identity = binding.observe_postgres_reader(workspaces).await?;
            binding.check(workspaces).await?;
            let owner = (
                Uuid::parse_str(&target.connection_id).map_err(|_| STALE)?,
                target.connection_revision,
            );
            let database = binding.database.clone();
            let material = profiles
                .run(move |registry| registry.saved_material_for_database(owner, &database))
                .await?;
            #[cfg(test)]
            let ca = profiles.fixture_ca();
            #[cfg(not(test))]
            let ca = None;
            let mut live = material
                .connect(ca)
                .await
                .map_err(|error| match error.sqlstate {
                    Some(code) => format!(
                        "Could not open the dedicated metadata connection [SQLSTATE {code}]."
                    ),
                    None => "Could not open the dedicated PostgreSQL metadata connection.".into(),
                })?;
            let result = async {
                let value = postgres(&mut live.session, &identity, query).await?;
                if binding.member.is_some()
                    && binding.observe_postgres_reader(workspaces).await? != identity
                {
                    return Err(STALE.into());
                }
                Ok(value)
            }
            .await;
            finish(result, live.session.close().await)
        }
        Source::Mysql(target, profiles, _, native) => {
            let owner = (
                Uuid::parse_str(&target.connection_id).map_err(|_| STALE)?,
                target.connection_revision,
            );
            let database = binding.database.clone();
            let material = profiles
                .run(move |registry| registry.saved_material_for_database(owner, &database))
                .await?;
            let mut client = material
                .connect_mysql_editor()
                .await
                .map_err(|error| match error.server_code {
                    Some(code) => {
                        format!("The dedicated metadata connection failed [native code {code}].")
                    }
                    None => "The dedicated MySQL or MariaDB metadata connection failed.".into(),
                })?;
            let result = async {
                if !binding.matches_mysql_reader(&client) {
                    return Err(STALE.into());
                }
                let identity = client.ai_catalog_authority().ok_or(STALE)?.clone();
                client.start_ai_catalog_read().await.map_err(mysql_error)?;
                if binding.member.is_some() {
                    client.confirm_ai_catalog_authority(&identity).await.map_err(mysql_error)?;
                }
                if query.op == Op::Active {
                    let rows = client.ai_catalog_activity(native).await.map_err(mysql_error)?;
                    // This is the existing desktop catalog socket, not this dedicated
                    // reader. Prove it still lives after observing its exact thread.
                    let mut state = workspace.workbench.state.lock().await;
                    let crate::workbench::State::Mysql(open) = &mut *state else {
                        return Err(STALE.into());
                    };
                    if &open.target != target {
                        return Err(STALE.into());
                    }
                    open.client.confirm_ai_catalog_authority(native).await.map_err(mysql_error)?;
                    let mut result = page(rows, None, false);
                    result["scope"] = json!("Active work in the selected desktop catalog session only. Other sessions, including SQL editor tabs, are excluded.");
                    return Ok(result);
                }
                let value = mysql(&mut client, query).await?;
                if binding.member.is_some() {
                    client.confirm_ai_catalog_authority(&identity).await.map_err(mysql_error)?;
                    binding.confirm_mysql_reader(workspaces).await?;
                }
                Ok(value)
            }
            .await;
            finish(result, client.close().await)
        }
        Source::SqlServer(saved) => {
            let member = match (binding.server.as_deref(), &binding.member) {
                (
                    Some(ServerOrigin::SqlServer(origin)),
                    Some(DatabaseIdentity::SqlServer(database)),
                ) => Some((origin, database)),
                _ => None,
            };
            let mut client = if member.is_some() {
                let owner = saved.owner;
                let database = binding.database.clone();
                saved.check()?;
                saved
                    .profiles
                    .run(move |registry| registry.saved_material_for_database(owner, &database))
                    .await?
                    .connect_sqlserver()
                    .await
                    .map_err(|error| error.message)?
            } else {
                saved.open().await?
            };
            let result = async {
                if let Some((origin, database)) = member {
                    verify_sqlserver(&mut client, origin, database).await?;
                }
                let value = sqlserver(&mut client, query).await?;
                if let Some((origin, database)) = member {
                    verify_sqlserver(&mut client, origin, database).await?;
                    if &workspace.workbench.ai_sqlserver_scope(saved, None).await?.0 != origin {
                        return Err(STALE.into());
                    }
                }
                Ok(value)
            }
            .await;
            finish(result, client.close().await)
        }
        Source::Mongo(_, _, native) => {
            let origin = if binding.member.is_some() {
                let Some(ServerOrigin::Mongo(origin)) = binding.server.as_deref() else {
                    return Err(STALE.into());
                };
                Some(origin)
            } else {
                None
            };
            let client = if origin.is_some() {
                workspace
                    .mongo
                    .open_ai_database_catalog(&binding.session, *native, &binding.database)
                    .await?
            } else {
                workspace
                    .mongo
                    .open_ai_catalog(&binding.session, *native)
                    .await?
            };
            let result = async {
                if let Some(origin) = origin
                    && &client
                        .catalog_authority()
                        .await
                        .map_err(|error| error.to_string())?
                        != origin
                {
                    return Err(STALE.into());
                }
                let value = mongodb(&client, query).await?;
                if let Some(origin) = origin
                    && (&client
                        .catalog_authority()
                        .await
                        .map_err(|error| error.to_string())?
                        != origin
                        || &workspace
                            .mongo
                            .ai_server_scope(&binding.session, *native, None)
                            .await?
                            .0
                            != origin)
                {
                    return Err(STALE.into());
                }
                Ok(value)
            }
            .await;
            finish(result, client.close().await)
        }
        _ => Err(UNSUPPORTED.into()),
    }
}

async fn verify_sqlserver(
    client: &mut datastratum_sqlserver::Session,
    origin: &datastratum_sqlserver::CatalogServer,
    database: &datastratum_sqlserver::CatalogDatabase,
) -> Result<(), String> {
    if client.identity().database != database.name
        || &client
            .ai_catalog_server()
            .await
            .map_err(|error| error.to_string())?
            != origin
        || client
            .ai_catalog_databases(Some(&database.name))
            .await
            .map_err(|error| error.to_string())?
            .as_slice()
            != std::slice::from_ref(database)
    {
        return Err(STALE.into());
    }
    Ok(())
}

fn finish(
    result: Result<Value, String>,
    closed: Result<(), impl std::fmt::Display>,
) -> Result<Value, String> {
    result.and_then(|value| closed.map(|()| value).map_err(|error| error.to_string()))
}

fn mysql_error(error: CatalogError) -> String {
    let native = error
        .code
        .map(|code| format!(" [native code {code}]"))
        .unwrap_or_default();
    let state = error
        .sqlstate
        .as_ref()
        .map(|state| format!(" [SQLSTATE {state}]"))
        .unwrap_or_default();
    format!("{error}{native}{state}")
}

async fn mysql(client: &mut MysqlConnection, query: Query) -> Result<Value, String> {
    let namespace = &query.namespace;
    let convert = |item: &datastratum_mysql::CatalogObject| {
        object(
            namespace,
            &item.name,
            if item.object_type == "BASE TABLE" {
                "table"
            } else {
                "view"
            },
        )
    };
    if query.op == Op::List {
        if let Some(selected) = query.scoped_objects() {
            for candidate in &selected {
                let current = client
                    .ai_catalog_object(&candidate.name)
                    .await
                    .map_err(mysql_error)?
                    .ok_or(STALE)?;
                if convert(&current) != *candidate {
                    return Err(STALE.into());
                }
            }
            return objects(selected, false, query.limit);
        }
        let found = client
            .find_objects(query.after.as_deref(), &query.search)
            .await
            .map_err(mysql_error)?;
        return objects(
            found.objects.iter().map(convert).collect(),
            found.next.is_some(),
            query.limit,
        );
    }
    if query.op == Op::Locks {
        return client.ai_catalog_lock_waits().await.map_err(mysql_error);
    }
    let subject = query.subject()?;
    let current = client
        .ai_catalog_object(&subject.name)
        .await
        .map_err(mysql_error)?
        .ok_or(STALE)?;
    query.matches(&convert(&current))?;
    let name = &subject.name;
    match query.op {
        Op::Describe | Op::Ddl => {
            let after = query
                .after
                .as_deref()
                .map(|value| value.parse::<u32>().map_err(|_| INVALID))
                .transpose()?;
            let columns = client
                .list_columns(&current, after)
                .await
                .map_err(mysql_error)?;
            let more = columns.next.is_some() || columns.columns.len() > query.limit;
            let last = columns
                .columns
                .get(columns.columns.len().min(query.limit).saturating_sub(1))
                .map(|column| column.ordinal.to_string())
                .filter(|_| more);
            let items = columns
                .columns
                .into_iter()
                .take(query.limit)
                .map(|column| {
                    // ENUM/SET label literals are not part of a shareable column shape.
                    let native = column.native_type;
                    let ty = if native.starts_with("enum(") {
                        "enum"
                    } else if native.starts_with("set(") {
                        "set"
                    } else {
                        &native
                    };
                    json!({"name":column.name, "nativeType":ty, "position":column.ordinal,
                    "nullable":column.nullable, "primaryKeyPosition":column.primary_key_position})
                })
                .collect();
            let result = page(items, last, more);
            Ok(if query.op == Op::Ddl {
                definition(subject, result)
            } else {
                result
            })
        }
        Op::Indexes => {
            let offset = query.offset()?;
            let items = client
                .ai_catalog_index_page(name, offset, query.limit + 1)
                .await
                .map_err(mysql_error)?;
            Ok(native_page(items, offset, query.limit))
        }
        Op::Usage => query.offset_page(
            client
                .ai_catalog_index_usage(name)
                .await
                .map_err(mysql_error)?,
        ),
        Op::Relationships => {
            let selected = query.allowed.as_ref().map(|scope| {
                scope
                    .iter()
                    .filter(|candidate| {
                        candidate.kind == "table" && candidate.namespace == *namespace
                    })
                    .map(|candidate| candidate.name.clone())
                    .collect::<Vec<_>>()
            });
            let offset = query.offset()?;
            let items = client
                .ai_catalog_relationship_page(name, selected.as_deref(), offset, query.limit + 1)
                .await
                .map_err(mysql_error)?;
            Ok(native_page(items, offset, query.limit))
        }
        Op::Statistics | Op::Health => client
            .ai_catalog_statistics(name)
            .await
            .map_err(mysql_error),
        _ => Err(UNSUPPORTED.into()),
    }
}

async fn postgres(
    client: &mut Postgres,
    identity: &Identity,
    query: Query,
) -> Result<Value, String> {
    use ai_context::{catalog, explore};
    let schema = &query.namespace;
    if query.op == Op::List {
        let selected = query.scoped_objects();
        let names = selected.as_ref().map(|scope| {
            scope
                .iter()
                .map(|item| item.name.clone())
                .collect::<Vec<_>>()
        });
        let found = catalog::list(
            client,
            identity,
            schema,
            if names.is_some() { "" } else { &query.search },
            if names.is_some() {
                None
            } else {
                query.after.as_deref()
            },
            names.as_deref(),
            (query.limit + 1) as u16,
        )
        .await?;
        let result: Vec<_> = found
            .iter()
            .map(|name| object(schema, name, "table"))
            .collect();
        if selected.as_ref().is_some_and(|scope| scope != &result) {
            return Err(STALE.into());
        }
        return objects(result, false, query.limit);
    }
    if matches!(query.op, Op::Active | Op::Locks) {
        let items = catalog::activity(client, identity, query.op == Op::Locks).await?;
        return Ok(page(
            items.iter().take(query.limit).cloned().collect(),
            None,
            items.len() > query.limit,
        ));
    }
    let subject = query.subject()?;
    query.matches(&object(schema, &subject.name, "table"))?;
    let name = &subject.name;
    match query.op {
        Op::Describe | Op::Ddl => {
            let table = ai_context::observe_guided(client, identity, schema, name).await?;
            let items = table.columns.into_iter().map(|column| json!({
                "name":column.name, "nativeType":column.native_type, "nullable":column.nullable,
            })).collect();
            let result = query.offset_page(items)?;
            Ok(if query.op == Op::Ddl {
                definition(subject, result)
            } else {
                result
            })
        }
        Op::Indexes => query.offset_page(catalog::indexes(client, identity, schema, name).await?),
        Op::Usage => query.offset_page(catalog::index_usage(client, identity, schema, name).await?),
        Op::Relationships => {
            let approved = query.allowed.as_ref().map(|objects| {
                objects
                    .iter()
                    .filter(|object| object.namespace == *schema && object.kind == "table")
                    .map(|object| object.name.clone())
                    .collect::<Vec<_>>()
            });
            let offset = query.offset()?;
            let keys = explore::key_page(
                client,
                identity,
                schema,
                name,
                approved.as_deref(),
                offset,
                query.limit + 1,
            )
            .await?;
            let more = keys.keys.len() > query.limit;
            let items = keys
                .keys
                .into_iter()
                .take(query.limit)
                .map(|key| {
                    json!({
                        "name":key.constraint,
                        "from":{"schema":schema, "name":key.from, "kind":"table"},
                        "to":{"schema":schema, "name":key.to, "kind":"table"},
                        "fromColumns":key.columns, "toColumns":key.referenced,
                    })
                })
                .collect();
            Ok(page(
                items,
                more.then(|| (offset + query.limit).to_string()),
                more,
            ))
        }
        Op::Statistics | Op::Health => {
            catalog::statistics(client, identity, schema, name, query.op == Op::Health).await
        }
        _ => Err(UNSUPPORTED.into()),
    }
}

async fn sqlserver(
    client: &mut datastratum_sqlserver::Session,
    query: Query,
) -> Result<Value, String> {
    let schema = &query.namespace;
    let convert =
        |item: &datastratum_sqlserver::CatalogObject| object(&item.schema, &item.name, &item.kind);
    let error = |error: datastratum_sqlserver::Error| error.to_string();
    if query.op == Op::List {
        if let Some(selected) = query.scoped_objects() {
            for candidate in &selected {
                let current = client
                    .ai_catalog_objects(schema, Some(&candidate.name), "", None, 1)
                    .await
                    .map_err(error)?;
                if current.first().map(convert).as_ref() != Some(candidate) {
                    return Err(STALE.into());
                }
            }
            return objects(selected, false, query.limit);
        }
        let found = client
            .ai_catalog_objects(
                schema,
                None,
                &query.search,
                query.after.as_deref(),
                (query.limit + 1) as u16,
            )
            .await
            .map_err(error)?;
        return objects(found.iter().map(convert).collect(), false, query.limit);
    }
    if matches!(query.op, Op::Active | Op::Locks) {
        let items = client
            .ai_catalog_activity(query.op == Op::Locks)
            .await
            .map_err(error)?
            .ok_or("SQL Server does not expose other connections of this login to this monitoring reader.")?;
        let mut result = page(
            items.iter().take(query.limit).cloned().collect(),
            None,
            items.len() > query.limit,
        );
        result["scope"] = json!(
            "Requests of the selected authenticated login in the selected database. The observer connection is excluded."
        );
        return Ok(result);
    }
    let subject = query.subject()?;
    let found = client
        .ai_catalog_objects(schema, Some(&subject.name), "", None, 1)
        .await
        .map_err(error)?;
    let current = found.first().ok_or(STALE)?;
    query.matches(&convert(current))?;
    let id = current.id;
    match query.op {
        Op::Describe | Op::Ddl => {
            let columns = client.columns(id).await.map_err(error)?;
            let items = columns
                .into_iter()
                .map(|column| serde_json::to_value(column).map_err(|_| INVALID.to_owned()))
                .collect::<Result<Vec<_>, _>>()?;
            let result = query.offset_page(items)?;
            Ok(if query.op == Op::Ddl {
                definition(subject, result)
            } else {
                result
            })
        }
        Op::Indexes => query.offset_page(client.ai_catalog_indexes(id).await.map_err(error)?),
        Op::Usage => query.offset_page(client.ai_catalog_index_usage(id).await.map_err(error)?),
        Op::Relationships => {
            query.relationships(client.ai_catalog_relationships(id).await.map_err(error)?)
        }
        Op::Statistics | Op::Health => client.ai_catalog_statistics(id).await.map_err(error),
        _ => Err(UNSUPPORTED.into()),
    }
}

async fn mongodb(
    client: &datastratum_mongodb::movement::Independent,
    query: Query,
) -> Result<Value, String> {
    let namespace = &query.namespace;
    let error = |error: datastratum_mongodb::Error| error.to_string();
    if query.op == Op::List {
        if let Some(selected) = query.scoped_objects() {
            for candidate in &selected {
                if candidate.kind != "collection"
                    || !client
                        .catalog_collection_visible(&candidate.name)
                        .await
                        .map_err(error)?
                {
                    return Err(STALE.into());
                }
            }
            return objects(selected, false, query.limit);
        }
        let (found, more) = client
            .catalog_collections(query.after.as_deref(), &query.search)
            .await
            .map_err(error)?;
        return objects(
            found
                .iter()
                .map(|name| object(namespace, name, "collection"))
                .collect(),
            more,
            query.limit,
        );
    }
    let subject = query.subject()?;
    query.matches(&object(namespace, &subject.name, "collection"))?;
    if !client
        .catalog_collection_visible(&subject.name)
        .await
        .map_err(error)?
    {
        return Err(STALE.into());
    }
    match query.op {
        Op::Describe => {
            Ok(json!({"object":subject,"dataModel":"collection","fieldsSampled":false}))
        }
        Op::Indexes => {
            query.offset_page(client.catalog_indexes(&subject.name).await.map_err(error)?)
        }
        Op::Statistics => {
            let estimated = client
                .catalog_estimated_count(&subject.name)
                .await
                .map_err(error)?;
            Ok(json!({"source":"estimated_document_count","estimatedRows":estimated.to_string()}))
        }
        _ => Err(UNSUPPORTED.into()),
    }
}

fn native_page(mut items: Vec<Value>, offset: usize, limit: usize) -> Value {
    let more = items.len() > limit;
    items.truncate(limit);
    page(items, more.then(|| (offset + limit).to_string()), more)
}
