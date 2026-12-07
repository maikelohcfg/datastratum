use super::{
    GridTable, READ_TIMEOUT, Statement,
    edit::{control, observe_row},
    meta, page_statement, select_rows,
};
use crate::{Error, Kind, PROBE_LIMIT, Session, Transaction, observe};
use datastratum_core::{DiagramObjectRef, MovementObjects, Row, TableQuery, Value};
use std::collections::HashSet;
use tokio::{sync::mpsc, time::timeout};

pub enum MovementCommit {
    Committed,
    Rejected(Error),
    Unknown,
}

pub struct MovementSchema {
    pub indexes: Vec<Row>,
    pub foreign_keys: Vec<Row>,
    pub unsupported: bool,
}

pub(super) fn mapped_columns(table: &GridTable, names: &[String]) -> Result<Vec<usize>, Error> {
    if names.is_empty() || names.iter().collect::<HashSet<_>>().len() != names.len() {
        return Err(Error::new(Kind::Invalid));
    }
    names
        .iter()
        .map(|name| {
            table
                .columns
                .iter()
                .position(|column| &column.name == name)
                .ok_or_else(|| Error::new(Kind::TargetChanged))
        })
        .collect()
}

fn decimal(value: &str) -> (&str, &str, bool) {
    let (signed, body) = value
        .strip_prefix('-')
        .map_or((false, value.trim_start_matches('+')), |body| (true, body));
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let whole = whole.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    (
        whole,
        fraction,
        signed && (!whole.is_empty() || !fraction.is_empty()),
    )
}

fn temporal(value: &str) -> String {
    let value = value.replace(' ', "T");
    let Some(dot) = value.find('.') else {
        return value;
    };
    let trailing = value[dot + 1..]
        .find(|c: char| !c.is_ascii_digit())
        .map_or(value.len(), |end| dot + 1 + end);
    let fraction = value[dot + 1..trailing].trim_end_matches('0');
    if fraction.is_empty() {
        format!("{}{}", &value[..dot], &value[trailing..])
    } else {
        format!("{}.{fraction}{}", &value[..dot], &value[trailing..])
    }
}

pub(super) fn matches_cells(row: &Row, expected: &[(usize, Value)]) -> bool {
    expected
        .iter()
        .all(|(index, value)| match (row.get(*index), value) {
            (Some(Value::Decimal(a)), Value::Decimal(b)) => decimal(a) == decimal(b),
            (Some(Value::Temporal(a)), Value::Temporal(b)) => temporal(a) == temporal(b),
            (Some(Value::Uuid(a)), Value::Uuid(b)) => a.eq_ignore_ascii_case(b),
            (Some(Value::Float(a)), Value::Float(b)) => a
                .parse::<f64>()
                .ok()
                .zip(b.parse::<f64>().ok())
                .is_some_and(|(a, b)| a.to_bits() == b.to_bits()),
            (actual, value) => actual == Some(value),
        })
}

fn text(row: &Row, index: usize) -> Result<&str, Error> {
    match row.get(index) {
        Some(Value::Text(value)) => Ok(value),
        _ => Err(Error::new(Kind::UnsupportedType)),
    }
}

fn literal(name: &str) -> Result<String, Error> {
    if name.is_empty() || name.encode_utf16().count() > 128 || name.chars().any(char::is_control) {
        return Err(Error::new(Kind::Invalid));
    }
    Ok(format!("N'{}'", name.replace('\'', "''")))
}

impl Session {
    async fn movement_rows(&mut self, statement: &str, limit: usize) -> Result<Vec<Row>, Error> {
        let mut client = self.grid_client()?;
        let result = timeout(READ_TIMEOUT, async {
            let result =
                select_rows(&mut client, &self.budget, &Statement::new(statement), limit).await?;
            if result.limited {
                return Err(Error::new(Kind::Limit));
            }
            Ok(result.rows)
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        self.settled_read(client, result).await
    }

    pub async fn movement_database(&mut self) -> Result<(String, String), Error> {
        let result = self.movement_rows(
            "SELECT CONVERT(nvarchar(128),SERVERPROPERTY('ServerName')),CONVERT(nvarchar(36),service_broker_guid) FROM sys.databases WHERE database_id=DB_ID()", 1,
        ).await?;
        let row = result
            .first()
            .ok_or_else(|| Error::new(Kind::TargetChanged))?;
        Ok((text(row, 0)?.to_owned(), text(row, 1)?.to_owned()))
    }

    pub async fn movement_objects(
        &mut self,
        after: Option<&DiagramObjectRef>,
    ) -> Result<MovementObjects, Error> {
        const BINARY: &str = "Latin1_General_100_BIN2";
        let filter = match after {
            Some(after) => {
                let schema = literal(&after.schema)?;
                let name = literal(&after.name)?;
                format!(
                    " AND (s.name COLLATE {BINARY}>{schema} OR (s.name COLLATE {BINARY}={schema} AND o.name COLLATE {BINARY}>{name}))"
                )
            }
            None => String::new(),
        };
        let statement = format!(
            "SELECT TOP (101) s.name,o.name FROM sys.tables o JOIN sys.schemas s ON s.schema_id=o.schema_id WHERE o.is_ms_shipped=0{filter} ORDER BY s.name COLLATE {BINARY},o.name COLLATE {BINARY}"
        );
        let rows = self.movement_rows(&statement, 101).await?;
        let objects = rows
            .iter()
            .take(100)
            .map(|row| Ok(DiagramObjectRef::new(text(row, 0)?, text(row, 1)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        let next_after = (rows.len() > objects.len())
            .then(|| objects.last().cloned())
            .flatten();
        Ok(MovementObjects {
            objects,
            next_after,
        })
    }

    pub async fn movement_stream(
        &mut self,
        table: &GridTable,
        output: mpsc::Sender<Vec<Row>>,
        byte_limit: usize,
    ) -> Result<(), Error> {
        if table.key.is_empty() {
            return Err(Error::new(Kind::Invalid));
        }
        let mut client = self.grid_client()?;
        let result = async {
            timeout(READ_TIMEOUT, async {
                control(&mut client, &self.budget, "SET LOCK_TIMEOUT 5000; SET TRANSACTION ISOLATION LEVEL SERIALIZABLE; BEGIN TRANSACTION;").await?;
                let pin = Statement::new(format!("SELECT TOP (1) CONVERT(int,1) FROM {} WITH (TABLOCK,HOLDLOCK)", table.address()));
                select_rows(&mut client, &self.budget, &pin, 1).await?;
                if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                    return Err(Error::new(Kind::TargetChanged));
                }
                Ok(())
            }).await.map_err(|_| Error::new(Kind::TimedOut))??;
            let query = TableQuery { limit: 100, ..TableQuery::default() };
            let mut cursor = None;
            loop {
                let (statement, order) = page_statement(table, &query, cursor.as_ref())?;
                let result = timeout(READ_TIMEOUT, select_rows(&mut client, &self.budget, &statement, usize::from(query.limit)))
                    .await.map_err(|_| Error::new(Kind::TimedOut))??;
                let next = if result.limited {
                    let last = result.rows.last().ok_or_else(|| Error::new(Kind::Limit))?;
                    Some(order.iter().map(|sort| last[sort.index].clone()).collect::<Row>())
                } else { None };
                let mut batch = Vec::new();
                let mut bytes = 2;
                for row in result.rows {
                    let len = serde_json::to_vec(&row).map_err(|_| Error::new(Kind::Limit))?.len() + 1;
                    if len + 2 > byte_limit { return Err(Error::new(Kind::Limit)); }
                    if bytes + len > byte_limit {
                        output.send(std::mem::take(&mut batch)).await.map_err(|_| Error::new(Kind::Cancelled))?;
                        bytes = 2;
                    }
                    bytes += len;
                    batch.push(row);
                }
                if !batch.is_empty() {
                    output.send(batch).await.map_err(|_| Error::new(Kind::Cancelled))?;
                }
                if next.is_none() { break; }
                if cursor == next { return Err(Error::new(Kind::TargetChanged)); }
                cursor = next;
            }
            Ok(())
        }.await;
        // The workbench never reuses this fresh read session. Close it if the bounded rollback cannot finish.
        let rollback = timeout(
            READ_TIMEOUT,
            control(
                &mut client,
                &self.budget,
                "IF @@TRANCOUNT>0 ROLLBACK TRANSACTION;",
            ),
        )
        .await
        .map_err(|_| Error::new(Kind::TimedOut))
        .and_then(|result| result);
        if rollback.is_ok() {
            self.client = Some(client);
        }
        result.and(rollback)
    }

    pub async fn movement_verify(
        &mut self,
        table: &GridTable,
        columns: &[String],
        rows: &[Row],
    ) -> Result<u64, Error> {
        let indexes = mapped_columns(table, columns)?;
        let key_positions = table
            .key
            .iter()
            .map(|key| {
                indexes
                    .iter()
                    .position(|i| i == key)
                    .ok_or_else(|| Error::new(Kind::Invalid))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if key_positions.is_empty() || rows.iter().any(|row| row.len() != indexes.len()) {
            return Err(Error::new(Kind::Invalid));
        }
        let mut client = self.grid_client()?;
        let result = timeout(READ_TIMEOUT, async {
            if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            let mut matching = 0;
            for row in rows {
                let key = key_positions
                    .iter()
                    .map(|index| row[*index].clone())
                    .collect();
                if let Some(observed) =
                    observe_row(&mut client, &self.budget, table, &key, false).await?
                    && matches_cells(
                        &observed,
                        &indexes
                            .iter()
                            .copied()
                            .zip(row.iter().cloned())
                            .collect::<Vec<_>>(),
                    )
                {
                    matching += 1;
                }
            }
            if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            Ok(matching)
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        self.settled_read(client, result).await
    }

    pub async fn movement_schema(&mut self, table: &GridTable) -> Result<MovementSchema, Error> {
        let id = table.object_id;
        let indexes = self.movement_rows(&format!(
            "SELECT i.name,c.name,i.is_unique,k.is_descending_key,k.key_ordinal FROM sys.indexes i JOIN sys.index_columns k ON i.object_id=k.object_id AND i.index_id=k.index_id JOIN sys.columns c ON c.object_id=k.object_id AND c.column_id=k.column_id WHERE i.object_id={id} AND i.is_primary_key=0 AND i.index_id>0 AND k.key_ordinal>0 ORDER BY i.index_id,k.key_ordinal"
        ), 4096).await?;
        let foreign_keys = self.movement_rows(&format!(
            "SELECT fk.name, sc.name, ts.name, tt.name, tc.name, CONVERT(int,fk.update_referential_action), CONVERT(int,fk.delete_referential_action) FROM sys.foreign_keys fk JOIN sys.foreign_key_columns k ON fk.object_id=k.constraint_object_id JOIN sys.tables tt ON k.referenced_object_id=tt.object_id JOIN sys.schemas ts ON tt.schema_id=ts.schema_id JOIN sys.columns sc ON k.parent_object_id=sc.object_id AND k.parent_column_id=sc.column_id JOIN sys.columns tc ON k.referenced_object_id=tc.object_id AND k.referenced_column_id=tc.column_id WHERE fk.parent_object_id={id} ORDER BY fk.object_id,k.constraint_column_id"
        ), 4096).await?;
        let features = self.movement_rows(&format!(
            "SELECT CONVERT(bit,CASE WHEN EXISTS(SELECT 1 FROM sys.tables WHERE object_id={id} AND (temporal_type<>0 OR is_memory_optimized=1 OR is_filetable=1 OR is_node=1 OR is_edge=1 OR ledger_type<>0)) OR EXISTS(SELECT 1 FROM sys.check_constraints WHERE parent_object_id={id}) OR EXISTS(SELECT 1 FROM sys.triggers WHERE parent_id={id}) OR EXISTS(SELECT 1 FROM sys.security_predicates WHERE target_object_id={id}) OR EXISTS(SELECT 1 FROM sys.indexes WHERE object_id={id} AND index_id>0 AND (type NOT IN (1,2) OR has_filter=1 OR is_disabled=1 OR is_hypothetical=1 OR ignore_dup_key=1)) OR EXISTS(SELECT 1 FROM sys.index_columns WHERE object_id={id} AND (is_included_column=1 OR is_descending_key=1 AND index_id IN (SELECT index_id FROM sys.indexes WHERE object_id={id} AND is_primary_key=1))) OR EXISTS(SELECT 1 FROM sys.foreign_keys WHERE parent_object_id={id} AND (is_disabled=1 OR is_not_trusted=1 OR is_not_for_replication=1)) THEN 1 ELSE 0 END), CONVERT(int,HAS_PERMS_BY_NAME(N'{}','OBJECT','VIEW DEFINITION'))",
            table.address().replace('\'', "''")
        ), 1).await?;
        let supported = features
            .first()
            .is_some_and(|row| row.as_slice() == [Value::Bool(false), Value::Int64("1".into())]);
        if self.grid_table(id).await? != *table {
            return Err(Error::new(Kind::TargetChanged));
        }
        Ok(MovementSchema {
            indexes,
            foreign_keys,
            unsupported: !supported,
        })
    }

    pub async fn movement_apply_schema(&mut self, statements: &[String]) -> MovementCommit {
        let mut client = match self.grid_client() {
            Ok(client) => client,
            Err(error) => return MovementCommit::Rejected(error),
        };
        let mut dispatched = false;
        let mut committing = false;
        let result = timeout(READ_TIMEOUT, async {
            control(
                &mut client,
                &self.budget,
                "SET LOCK_TIMEOUT 5000; SET XACT_ABORT OFF; BEGIN TRANSACTION;",
            )
            .await?;
            for statement in statements {
                dispatched = true;
                control(&mut client, &self.budget, statement).await?;
                self.budget.reset(PROBE_LIMIT);
                let (identity, state) = observe(&mut client).await?;
                if identity != self.identity || state != (Transaction { depth: 1, state: 1 }) {
                    return Err(Error::new(Kind::OutcomeUnknown));
                }
            }
            committing = true;
            control(&mut client, &self.budget, "COMMIT TRANSACTION;").await?;
            Ok(())
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        match result {
            Ok(()) => MovementCommit::Committed,
            Err(_) if committing => MovementCommit::Unknown,
            Err(error) => {
                let rollback = timeout(READ_TIMEOUT, async {
                    self.budget.reset(PROBE_LIMIT);
                    let (identity, state) = observe(&mut client).await?;
                    if identity != self.identity || dispatched && state.depth == 0 {
                        return Err(Error::new(Kind::OutcomeUnknown));
                    }
                    control(
                        &mut client,
                        &self.budget,
                        "IF @@TRANCOUNT>0 ROLLBACK TRANSACTION;",
                    )
                    .await
                })
                .await;
                if !dispatched || matches!(rollback, Ok(Ok(()))) {
                    MovementCommit::Rejected(error)
                } else {
                    MovementCommit::Unknown
                }
            }
        }
    }
}
