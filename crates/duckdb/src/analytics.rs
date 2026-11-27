//! An in-memory workspace for explicitly copied, typed local datasets.
use crate::{
    Column, Engine, Error, Kind, Preview, Result, Session, SourceKind, Table, identifier, preview,
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub const COPY_ROWS: usize = 100_000;
pub const COPY_BYTES: usize = 16 * 1024 * 1024;
pub const JOIN_ROWS: usize = 1_000;
pub const JOIN_BYTES: usize = 512 * 1024;
pub(crate) const CELL_BYTES: usize = 64 * 1024;
pub(crate) const ROW_BYTES: usize = 128 * 1024;
const DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct Dataset {
    pub kind: SourceKind,
    pub alias: String,
    pub columns: Vec<Column>,
    pub rows: usize,
    pub encoded_bytes: usize,
}
#[derive(Clone, Debug)]
pub struct JoinSpec {
    pub left_key: String,
    pub right_key: String,
    pub group: String,
    pub measure: String,
}
#[derive(Debug, Clone)]
pub struct Joined {
    pub joined: Preview,
    pub chart: Preview,
    pub joined_sql: String,
    pub chart_sql: String,
}

pub struct Workspace {
    engine: Engine,
    datasets: Vec<Dataset>,
    #[cfg(test)]
    pub(crate) after_chunk: Option<Box<dyn Fn() + Send>>,
}

// The type declaration is inserted into generated DDL. Only canonical built-in scalar
// names are admitted. No user-defined type, collation or catalog expression is replayed.
fn decimal(ty: &str) -> bool {
    let Some((p, s)) = ty
        .strip_prefix("DECIMAL(")
        .and_then(|v| v.strip_suffix(')'))
        .and_then(|v| v.split_once(','))
    else {
        return false;
    };
    let (Ok(precision), Ok(scale)) = (p.parse::<u8>(), s.parse::<u8>()) else {
        return false;
    };
    (1..=38).contains(&precision)
        && scale <= precision
        && p == precision.to_string()
        && s == scale.to_string()
}
fn exact_measure(ty: &str) -> bool {
    matches!(
        ty,
        "TINYINT"
            | "SMALLINT"
            | "INTEGER"
            | "BIGINT"
            | "HUGEINT"
            | "UTINYINT"
            | "USMALLINT"
            | "UINTEGER"
            | "UBIGINT"
    ) || decimal(ty)
}
fn admitted(ty: &str) -> bool {
    exact_measure(ty)
        || matches!(
            ty,
            "BOOLEAN"
                | "UHUGEINT"
                | "FLOAT"
                | "DOUBLE"
                | "VARCHAR"
                | "BLOB"
                | "DATE"
                | "TIME"
                | "TIME_NS"
                | "TIME WITH TIME ZONE"
                | "TIMESTAMP"
                | "TIMESTAMP_S"
                | "TIMESTAMP_MS"
                | "TIMESTAMP_NS"
                | "TIMESTAMP WITH TIME ZONE"
                | "INTERVAL"
                | "JSON"
                | "UUID"
                | "BIT"
        )
}
fn valid_alias(alias: &str) -> bool {
    let bytes = alias.as_bytes();
    (1..=32).contains(&bytes.len())
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}
fn active(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(Error {
            kind: Kind::Limit,
            native_type: Some("DUCKDB_ERROR_INTERRUPT".into()),
        });
    }
    Ok(())
}

impl Session {
    fn analytics_status(&self) -> Result<()> {
        self.status()?;
        if self.kind() == SourceKind::Database {
            self.selection.file.same_contents()?;
        }
        Ok(())
    }
    fn analytics_relation(&self, table: Option<&Table>) -> Result<(String, Vec<Column>)> {
        let source = self.resolve_relation(&self.engine, table)?;
        if source.limited || source.columns.iter().any(|c| !admitted(&c.native_type)) {
            return Err(Kind::Limit.into());
        }
        Ok((source.from, source.columns))
    }
    /// Inspect the read-only source schema ahead of an explicit copy.
    pub fn analytics_columns(&self, table: Option<&Table>) -> Result<Vec<Column>> {
        self.analytics_status()?;
        let result = self
            .engine
            .read(|| self.analytics_relation(table).map(|(_, cols)| cols));
        self.analytics_status()?;
        result
    }
}

impl Workspace {
    pub fn new() -> Result<Self> {
        let engine = Engine::open(None)?;
        engine.execute("SET enable_external_access=false")?;
        engine.execute("SET lock_configuration=true")?;
        Ok(Self {
            engine,
            datasets: vec![],
            #[cfg(test)]
            after_chunk: None,
        })
    }
    pub fn version(&self) -> &str {
        Engine::version()
    }
    pub fn copy(
        &mut self,
        source: &Session,
        table: Option<&Table>,
        alias: &str,
        expected: &[Column],
        cancel: &AtomicBool,
    ) -> Result<Dataset> {
        if !valid_alias(alias)
            || self
                .datasets
                .iter()
                .any(|d| d.kind == source.kind() || d.alias.eq_ignore_ascii_case(alias))
        {
            return Err(Kind::Invalid.into());
        }
        active(cancel)?;
        source.analytics_status()?;
        self.engine.execute("BEGIN TRANSACTION")?;
        let since = Instant::now();
        let check = || {
            active(cancel)?;
            if since.elapsed() >= DEADLINE {
                return Err(Kind::Limit.into());
            }
            source.analytics_status()
        };
        let transfer = || -> Result<Dataset> {
            let (from, columns) = source.analytics_relation(table)?;
            if columns != expected {
                return Err(Kind::Stale.into());
            }
            let sql = copy_select(&columns, &from);
            let ddl = columns
                .iter()
                .map(|col| format!("{} {}", identifier(&col.name), col.native_type))
                .collect::<Vec<_>>()
                .join(", ");
            self.engine
                .execute(&format!("CREATE TABLE main.{} ({ddl})", identifier(alias)))?;
            let formats = columns
                .iter()
                .map(|c| preview::Format::parse(&c.native_type))
                .collect::<Result<Vec<_>>>()?;
            let (rows, encoded_bytes) = self.engine.transfer(
                &source.engine,
                &sql,
                alias,
                &formats,
                check,
                #[cfg(test)]
                self.after_chunk.as_deref(),
            )?;
            Ok(Dataset {
                kind: source.kind(),
                alias: alias.into(),
                columns,
                rows,
                encoded_bytes,
            })
        };
        let read = || {
            source
                .engine
                .read_for(DEADLINE, || source.engine.interruptible(cancel, transfer))
        };
        let staged = self
            .engine
            .timed_for(DEADLINE, || self.engine.interruptible(cancel, read));
        // The source's read transaction and both interrupt monitors have settled before
        // COMMIT. A late cancellation cannot turn a completed copy into an interrupted one.
        let published = staged.and_then(|dataset| {
            check()?;
            self.engine.execute("COMMIT")?;
            Ok(dataset)
        });
        match published {
            Ok(dataset) => {
                self.datasets.push(dataset.clone());
                Ok(dataset)
            }
            Err(error) => {
                self.engine.execute("ROLLBACK")?;
                source.analytics_status()?;
                Err(error)
            }
        }
    }

    pub fn join(&mut self, spec: &JoinSpec, cancel: &AtomicBool) -> Result<Joined> {
        active(cancel)?;
        let left = self
            .datasets
            .iter()
            .find(|d| d.kind == SourceKind::Parquet)
            .ok_or(Kind::Stale)?;
        let right = self
            .datasets
            .iter()
            .find(|d| d.kind == SourceKind::Database)
            .ok_or(Kind::Stale)?;
        let plans = JoinQueries::new(left, right, spec)?;
        self.engine.read(|| {
            self.engine.interruptible(cancel, || {
                active(cancel)?;
                // Bound join cardinality *before* sorting or aggregating the joined dataset.
                let count = format!(
                    "SELECT COUNT(*)::VARCHAR FROM (SELECT 1 {} LIMIT {}) AS matches",
                    plans.from,
                    JOIN_ROWS + 1
                );
                let (rows, _) = self.engine.strings(&count, 1, 1, 32)?;
                let count = rows
                    .first()
                    .and_then(|r| r.first())
                    .and_then(|s| s.as_ref())
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or(Kind::Invalid)?;
                if count > JOIN_ROWS {
                    return Err(Kind::Limit.into());
                }
                active(cancel)?;
                // The projection contains each admitted left column plus the group from
                // the right. A full-width input legitimately produces one extra column.
                let joined = preview::bounded_projection(
                    &self.engine,
                    &plans.joined,
                    plans.joined_columns,
                    JOIN_ROWS,
                    JOIN_BYTES,
                )?;
                if joined.limited || joined.rows.len() != count {
                    return Err(Kind::Limit.into());
                }
                active(cancel)?;
                // DuckDB supplies the native SUM type, including its decimal scale.
                let chart = preview::bounded_query_result(
                    &self.engine,
                    &plans.chart,
                    JOIN_ROWS,
                    JOIN_BYTES,
                )?;
                if chart.limited {
                    return Err(Kind::Limit.into());
                }
                Ok(Joined {
                    joined,
                    chart,
                    joined_sql: plans.joined + ";",
                    chart_sql: plans.chart + ";",
                })
            })
        })
    }
}

fn copy_select(columns: &[Column], from: &str) -> String {
    let mut fields = Vec::with_capacity(columns.len() * 2);
    let mut measurements = Vec::with_capacity(columns.len());
    for column in columns {
        let field = format!("s.{}", identifier(&column.name));
        let text = format!("CAST({field} AS VARCHAR)");
        let (oversized, encoded) = if column.native_type == "BLOB" {
            let max = CELL_BYTES / 2;
            (
                format!("system.main.octet_length({field}) > {max}"),
                format!("system.main.hex({field})"),
            )
        } else {
            (format!("system.main.strlen({text}) > {CELL_BYTES}"), text)
        };
        // Oversized cells yield a typed NULL with a non-NULL measurement. Real NULLs
        // yield two NULLs. The reader rejects the whole copy on the former pair.
        fields.push(format!("CASE WHEN {oversized} THEN NULL ELSE {field} END"));
        measurements.push(format!("CASE WHEN {oversized} THEN '' ELSE {encoded} END"));
    }
    fields.extend(measurements);
    format!(
        "SELECT {} FROM {from} AS s LIMIT {}",
        fields.join(", "),
        COPY_ROWS + 1
    )
}

struct JoinQueries {
    from: String,
    joined: String,
    joined_columns: Vec<Column>,
    chart: String,
}
impl JoinQueries {
    fn new(left: &Dataset, right: &Dataset, spec: &JoinSpec) -> Result<Self> {
        fn column<'a>(d: &'a Dataset, name: &str) -> Result<&'a Column> {
            d.columns
                .iter()
                .find(|c| c.name == name)
                .ok_or_else(|| Kind::Invalid.into())
        }
        let lk = column(left, &spec.left_key)?;
        let rk = column(right, &spec.right_key)?;
        let group = column(right, &spec.group)?;
        let metric = column(left, &spec.measure)?;
        if lk.native_type != rk.native_type || !exact_measure(&metric.native_type) {
            return Err(Kind::Invalid.into());
        }
        let from = format!(
            "FROM main.{} AS s\nINNER JOIN main.{} AS r\n  ON s.{} = r.{}",
            identifier(&left.alias),
            identifier(&right.alias),
            identifier(&lk.name),
            identifier(&rk.name)
        );
        let category = format!("r.{}", identifier(&group.name));
        let mut group_name = group.name.clone();
        let mut fallback_number = 0;
        while left
            .columns
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&group_name))
            || group_name.eq_ignore_ascii_case("total")
        {
            if fallback_number > 0
                || group_name.len() + "matched_".len() > preview::COLUMN_NAME_BYTES
            {
                fallback_number += 1;
                group_name = format!("matched_group_{fallback_number}");
            } else {
                group_name.insert_str(0, "matched_");
            }
        }
        let label = format!("{category} AS {}", identifier(&group_name));
        let mut fields = left
            .columns
            .iter()
            .map(|c| format!("s.{}", identifier(&c.name)))
            .collect::<Vec<_>>();
        let group_index = 2.min(fields.len());
        fields.insert(group_index, label.clone());
        let mut joined_columns = left.columns.clone();
        joined_columns.insert(
            group_index,
            Column {
                name: group_name,
                native_type: group.native_type.clone(),
            },
        );
        let joined = format!(
            "SELECT {}\n{from}\nORDER BY s.{}, {category}",
            fields.join(", "),
            identifier(&lk.name)
        );
        let chart = format!(
            "SELECT {label}, system.main.sum(s.{}) AS total\n{from}\nGROUP BY {category}\nORDER BY {category}",
            identifier(&metric.name)
        );
        Ok(Self {
            from,
            joined,
            joined_columns,
            chart,
        })
    }
}
