//! Private SQLite storage for authored analysis definitions. Rows and source paths stay in memory.
use super::{ErrorKind, Result, error, stale, storage_error, uuid};
use datastratum_core::{
    AnalyticsDefinition as Definition, AnalyticsOutput, DuckdbSourceKind as Kind,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const APPLICATION_ID: u32 = 0x4453414e;
const MAX_DEFINITION: usize = 256 * 1024;
const MAX_LIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_DEFINITIONS: usize = 128;

fn connect(dir: &Path) -> Result<Connection> {
    let mut create = fs::DirBuilder::new();
    create.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        create.mode(0o700);
    }
    create.create(dir).map_err(|_| storage_error())?;
    let file = dir
        .canonicalize()
        .map_err(|_| storage_error())?
        .join("analytics.sqlite");
    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(&file) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        _ => return Err(storage_error()),
    }
    if !fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
        return Err(storage_error());
    }
    let mut db = Connection::open_with_flags(
        &file,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| storage_error())?;
    db.busy_timeout(Duration::from_secs(3))
        .map_err(|_| storage_error())?;
    db.pragma_update(None, "trusted_schema", false)
        .map_err(|_| storage_error())?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| storage_error())?;
    let app: u32 = tx
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .map_err(|_| storage_error())?;
    let version: u32 = tx
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|_| storage_error())?;
    if app == 0 && version == 0 {
        let count: u32 = tx
            .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
            .map_err(|_| storage_error())?;
        if count != 0 {
            return Err(storage_error());
        }
        tx.execute_batch(
            "CREATE TABLE definitions (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                body TEXT NOT NULL,
                joined_sql TEXT NOT NULL,
                chart_sql TEXT NOT NULL,
                chart_kind TEXT NOT NULL CHECK(chart_kind='bar')
            ) STRICT",
        )
        .map_err(|_| storage_error())?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)
            .map_err(|_| storage_error())?;
        tx.pragma_update(None, "user_version", 1)
            .map_err(|_| storage_error())?;
    } else if app != APPLICATION_ID || version != 1 {
        return Err(storage_error());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::symlink_metadata(&file)
            .map_err(|_| storage_error())?
            .permissions();
        if permissions.mode() & 0o077 != 0 {
            if app == 0 {
                return Err(storage_error());
            }
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600))
                .map_err(|_| storage_error())?;
        }
    }
    tx.commit().map_err(|_| storage_error())?;
    Ok(db)
}

pub(super) fn valid_alias(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name.bytes().enumerate().all(|(index, byte)| {
            byte == b'_' || byte.is_ascii_alphabetic() || index > 0 && byte.is_ascii_digit()
        })
}

fn decode(id: &str, name: &str, body: &str) -> Result<Definition> {
    if body.len() > MAX_DEFINITION || uuid(id).is_err() {
        return Err(storage_error());
    }
    let def: Definition = serde_json::from_str(body).map_err(|_| storage_error())?;
    if def.id != id
        || def.name != name
        || name.is_empty()
        || name.trim() != name
        || name.chars().count() > 48
        || name.chars().any(char::is_control)
        || def.inputs.len() != 2
    {
        return Err(storage_error());
    }
    for input in &def.inputs {
        if !valid_alias(&input.alias) || !(1..=64).contains(&input.columns.len()) {
            return Err(storage_error());
        }
        let mut names = std::collections::HashSet::new();
        for column in &input.columns {
            if column.name.is_empty()
                || column.name.len() > 4096
                || column.name.contains('\0')
                || column.native_type.is_empty()
                || column.native_type.len() > 256
                || !names.insert(column.name.to_ascii_lowercase())
            {
                return Err(storage_error());
            }
        }
    }
    let left = def
        .inputs
        .iter()
        .find(|i| i.kind == Kind::Parquet)
        .ok_or_else(storage_error)?;
    let right = def
        .inputs
        .iter()
        .find(|i| i.kind == Kind::Database)
        .ok_or_else(storage_error)?;
    let left_key = left
        .columns
        .iter()
        .find(|c| c.name == def.config.left_key)
        .ok_or_else(storage_error)?;
    let right_key = right
        .columns
        .iter()
        .find(|c| c.name == def.config.right_key)
        .ok_or_else(storage_error)?;
    if left.alias.eq_ignore_ascii_case(&right.alias)
        || left_key.native_type != right_key.native_type
        || !right.columns.iter().any(|c| c.name == def.config.group)
        || !left.columns.iter().any(|c| c.name == def.config.measure)
    {
        return Err(storage_error());
    }
    Ok(def)
}

pub(super) async fn list(directory: PathBuf) -> Result<Vec<Definition>> {
    tokio::task::spawn_blocking(move || {
        let db = connect(&directory)?;
        let mut stmt = db
            .prepare(
                "SELECT id, name, CASE WHEN length(CAST(body AS BLOB)) <= ?1 THEN body END
             FROM definitions ORDER BY name, id LIMIT ?2",
            )
            .map_err(|_| storage_error())?;
        let mut rows = stmt
            .query(params![MAX_DEFINITION as i64, MAX_DEFINITIONS as i64 + 1])
            .map_err(|_| storage_error())?;
        let mut found = Vec::new();
        let mut total = 0usize;
        while let Some(row) = rows.next().map_err(|_| storage_error())? {
            let id: String = row.get(0).map_err(|_| storage_error())?;
            let name: String = row.get(1).map_err(|_| storage_error())?;
            let body: String = row.get(2).map_err(|_| storage_error())?;
            total += body.len();
            if total > MAX_LIST_BYTES || found.len() >= MAX_DEFINITIONS {
                return Err(storage_error());
            }
            found.push(decode(&id, &name, &body)?);
        }
        Ok(found)
    })
    .await
    .map_err(|_| storage_error())?
}

pub(super) async fn read(directory: PathBuf, id: Uuid) -> Result<Definition> {
    tokio::task::spawn_blocking(move || {
        let db = connect(&directory)?;
        let id = id.to_string();
        let row: Option<(String, String)> = db
            .query_row(
                "SELECT name, CASE WHEN length(CAST(body AS BLOB)) <= ?2 THEN body END
             FROM definitions WHERE id=?1",
                params![id, MAX_DEFINITION as i64],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| storage_error())?;
        let (name, body) = row.ok_or_else(stale)?;
        decode(&id, &name, &body)
    })
    .await
    .map_err(|_| storage_error())?
}

pub(super) async fn save(
    directory: PathBuf,
    definition: &Definition,
    previous: Option<Definition>,
    output: &AnalyticsOutput,
) -> Result<()> {
    let def = definition.clone();
    let body = serde_json::to_string(&def).map_err(|_| storage_error())?;
    let expected = previous
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| storage_error())?;
    let joined = output.joined_sql.clone();
    let chart = output.chart_sql.clone();
    if body.len() > MAX_DEFINITION || joined.len() > MAX_DEFINITION || chart.len() > MAX_DEFINITION
    {
        return Err(error(
            ErrorKind::Limit,
            "The definition exceeds the local storage limit.",
        ));
    }
    decode(&def.id, &def.name, &body)?;
    tokio::task::spawn_blocking(move || {
        write(
            &directory,
            &def,
            &body,
            expected.as_deref(),
            &joined,
            &chart,
        )
    })
    .await
    .map_err(|_| storage_error())?
}

fn write(
    directory: &Path,
    def: &Definition,
    body: &str,
    expected: Option<&str>,
    joined: &str,
    chart: &str,
) -> Result<()> {
    let mut db = connect(directory)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| storage_error())?;
    let current: Option<(String, String)> = tx
        .query_row(
            "SELECT id, CASE WHEN length(CAST(body AS BLOB)) <= ?2 THEN body END
             FROM definitions WHERE name=?1",
            params![def.name, MAX_DEFINITION as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| storage_error())?;
    if let Some((id, was)) = current {
        if id != def.id {
            return Err(error(
                ErrorKind::Invalid,
                "A definition with this name already exists.",
            ));
        }
        if was == body {
            return Ok(());
        }
        if expected != Some(was.as_str()) {
            return Err(error(
                ErrorKind::Stale,
                "The saved definition has changed. Reopen it before replacing it.",
            ));
        }
    } else if expected.is_some() {
        return Err(stale());
    }
    let (count, bytes): (i64, i64) = tx.query_row(
            "SELECT count(*), coalesce(sum(length(CAST(body AS BLOB))),0) FROM definitions WHERE id<>?1",
            [&def.id],
            |r| Ok((r.get(0)?,r.get(1)?)),
        ).map_err(|_| storage_error())?;
    if count >= MAX_DEFINITIONS as i64
        || bytes.saturating_add(body.len() as i64) > MAX_LIST_BYTES as i64
    {
        return Err(error(
            ErrorKind::Limit,
            "The local analytics definition store is full.",
        ));
    }
    // Reopening reconstructs from typed settings. The generated SQL is kept for provenance.
    tx.execute(
        "INSERT INTO definitions(id,name,body,joined_sql,chart_sql,chart_kind)
             VALUES(?1,?2,?3,?4,?5,'bar')
             ON CONFLICT(id) DO UPDATE SET body=excluded.body, joined_sql=excluded.joined_sql,
                                           chart_sql=excluded.chart_sql",
        params![def.id, def.name, body, joined, chart],
    )
    .map_err(|_| storage_error())?;
    tx.commit().map_err(|_| storage_error())
}

#[cfg(test)]
mod tests {
    use super::*;
    use datastratum_core::{AnalyticsConfig, AnalyticsInput, Column};

    #[tokio::test]
    async fn stale_or_malformed_definitions_cannot_replace_current_settings() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_path_buf();
        let inputs = [(Kind::Database, "regions"), (Kind::Parquet, "samples")]
            .into_iter()
            .map(|(kind, alias)| AnalyticsInput {
                kind,
                alias: alias.into(),
                columns: ["a", "b", "c"]
                    .into_iter()
                    .map(|name| Column {
                        name: name.into(),
                        native_type: "INTEGER".into(),
                    })
                    .collect(),
            })
            .collect();
        let original = Definition {
            id: Uuid::new_v4().to_string(),
            name: "Regional totals".into(),
            inputs,
            config: AnalyticsConfig {
                left_key: "a".into(),
                right_key: "a".into(),
                measure: "b".into(),
                group: "c".into(),
            },
        };
        let old = serde_json::to_string(&original).unwrap();
        write(&root, &original, &old, None, "rows", "totals").unwrap();
        let mut current = original.clone();
        current.config.measure = "c".into();
        let new = serde_json::to_string(&current).unwrap();
        write(&root, &current, &new, Some(&old), "rows", "new totals").unwrap();
        let mut stale_client = original.clone();
        stale_client.config.measure = "a".into();
        let pending = serde_json::to_string(&stale_client).unwrap();
        assert_eq!(
            write(
                &root,
                &stale_client,
                &pending,
                Some(&old),
                "rows",
                "stale totals"
            )
            .unwrap_err()
            .kind,
            ErrorKind::Stale
        );
        assert_eq!(list(root.clone()).await.unwrap(), vec![current.clone()]);
        let mut duplicate = original.clone();
        duplicate.id = Uuid::new_v4().to_string();
        assert_eq!(
            write(
                &root,
                &duplicate,
                &serde_json::to_string(&duplicate).unwrap(),
                None,
                "rows",
                "duplicate"
            )
            .unwrap_err()
            .kind,
            ErrorKind::Invalid
        );
        let db = connect(&root).unwrap();
        db.execute(
            "UPDATE definitions SET body=json_set(body,'$.config.group','missing')",
            [],
        )
        .unwrap();
        assert!(list(root.clone()).await.is_err());
        assert!(
            read(root, Uuid::parse_str(&original.id).unwrap())
                .await
                .is_err()
        );
    }
}
