use super::{
    GridPosition, GridTable, READ_TIMEOUT, RowBudget, Statement,
    edit::{control, observe_row},
    meta, page_statement, select_rows,
};
use crate::{Error, Kind, RESPONSE_LIMIT, Session};
use datastratum_core::{
    DiagramObjectRef, MovementObjects, MovementWriteMode, Row, TableQuery, Value,
};
use std::collections::HashSet;
use tokio::{sync::mpsc, time::timeout};
mod blobs;
mod guards;
pub use guards::{MovementGuards, MovementUpdateReference};

#[derive(Debug)]
pub enum MovementCommit {
    Committed,
    Rejected(Error),
    Unknown(Error),
}

#[derive(Debug)]
pub enum MovementReadError {
    Native(Error),
    Cell { column: String, bytes: usize },
    RowBytes(usize),
    ResponseBytes { bytes: usize, cause: Error },
}

impl From<Error> for MovementReadError {
    fn from(error: Error) -> Self {
        Self::Native(error)
    }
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
    let value = utc(&value.replace(' ', "T"));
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

/// `Z`, `+00:00`, `-00:00` and `+00` all name a zero UTC offset.
fn utc(value: &str) -> String {
    let offset = value
        .find(':')
        .and_then(|clock| value[clock..].find(['+', '-', 'Z']).map(|at| clock + at));
    match offset {
        Some(at)
            if value[at..] == *"Z"
                || (value.len() > at + 1
                    && value[at + 1..].bytes().all(|b| b == b'0' || b == b':')) =>
        {
            format!("{}Z", &value[..at])
        }
        _ => value.to_owned(),
    }
}

pub(super) fn matches_cells<'a>(
    row: &Row,
    expected: impl IntoIterator<Item = &'a (usize, Value)>,
) -> bool {
    expected
        .into_iter()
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
    pub async fn movement_check_text_keys(
        &mut self,
        table: &GridTable,
        mut keys: mpsc::Receiver<Vec<Row>>,
    ) -> Result<(), Error> {
        if table.key.is_empty() {
            return Err(Error::new(Kind::Invalid));
        }
        let mut fields = Vec::with_capacity(table.key.len());
        let mut names = Vec::with_capacity(table.key.len());
        for (i, &index) in table.key.iter().enumerate() {
            let column = &table.columns[index];
            let name = format!("k{i}");
            let declaration = column
                .declaration()
                .ok_or_else(|| Error::new(Kind::UnsupportedType))?;
            let collation = match column.collation.as_deref() {
                None => String::new(),
                Some(name)
                    if !name.is_empty()
                        && name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') =>
                {
                    format!(" COLLATE {name}")
                }
                Some(_) => return Err(Error::new(Kind::UnsupportedType)),
            };
            fields.push(format!("{name} {declaration}{collation} NOT NULL"));
            names.push(name);
        }
        let mut client = self.grid_client()?;
        let preflight = async {
            if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            control(
                &mut client,
                &self.budget,
                &format!(
                    "CREATE TABLE #ds_movement_seen ({}, PRIMARY KEY NONCLUSTERED ({}));",
                    fields.join(", "),
                    names.join(", ")
                ),
            )
            .await
        };
        timeout(READ_TIMEOUT, preflight)
            .await
            .map_err(|_| Error::new(Kind::TimedOut))??;
        while let Some(page) = keys.recv().await {
            if !(1..=256).contains(&page.len())
                || page.iter().any(|row| row.len() != table.key.len())
            {
                return Err(Error::new(Kind::Invalid));
            }
            // SQL Server permits up to 2,100 parameters per statement.
            for rows in page.chunks(2000 / table.key.len()) {
                let mut statement = Statement::new("");
                let mut values = Vec::with_capacity(rows.len());
                for row in rows {
                    let parameters = table
                        .key
                        .iter()
                        .zip(row)
                        .map(|(&index, value)| statement.typed(&table.columns[index], value, false))
                        .collect::<Result<Vec<_>, _>>()?;
                    values.push(format!("({})", parameters.join(", ")));
                }
                statement.finalize(format!(
                    "SET NOCOUNT ON; INSERT INTO #ds_movement_seen VALUES {}; SELECT CONVERT(int,1);",
                    values.join(", ")
                ));
                timeout(
                    READ_TIMEOUT,
                    select_rows(&mut client, &self.budget, &statement, 1),
                )
                .await
                .map_err(|_| Error::new(Kind::TimedOut))??;
            }
        }
        let finish = async {
            control(&mut client, &self.budget, "DROP TABLE #ds_movement_seen;").await?;
            if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            Ok(())
        };
        let result = timeout(READ_TIMEOUT, finish)
            .await
            .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        self.settled_read(client, result).await
    }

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
        self.movement_stream_with_limits(table, output, byte_limit)
            .await
            .map_err(|error| match error {
                MovementReadError::Native(error)
                | MovementReadError::ResponseBytes { cause: error, .. } => error,
                _ => Error::new(Kind::Limit),
            })
    }

    pub async fn movement_stream_with_limits(
        &mut self,
        table: &GridTable,
        output: mpsc::Sender<Vec<Row>>,
        byte_limit: usize,
    ) -> Result<(), MovementReadError> {
        if table.key.is_empty() || !(3..=super::BYTE_LIMIT).contains(&byte_limit) {
            return Err(Error::new(Kind::Invalid).into());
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
                let position = cursor.as_ref().map(|row: &Row| GridPosition::Key(row.clone()));
                let (statement, order, offset) = page_statement(table, &query, position.as_ref())?;
                if offset.is_some() {
                    return Err(Error::new(Kind::TargetChanged).into());
                }
                let response = timeout(READ_TIMEOUT, select_rows(&mut client, &self.budget, &statement, usize::from(query.limit))).await;
                let result = response.map_err(|_| Error::new(Kind::TimedOut)).and_then(|response| response)
                    .map_err(|cause| if self.budget.exceeded() {
                        MovementReadError::ResponseBytes { bytes: RESPONSE_LIMIT, cause }
                    } else {
                        MovementReadError::Native(cause)
                    })?;
                let next = if result.limited {
                    // An empty clipped result means its first row exceeds the
                    // grid's byte budget, which is at least the movement budget.
                    let last = result.rows.last().ok_or(MovementReadError::RowBytes(byte_limit))?;
                    Some(order.iter().map(|sort| last[sort.index].clone()).collect::<Row>())
                } else { None };
                let mut batch = Vec::new();
                let mut bytes = 2;
                for row in result.rows {
                    let len = serde_json::to_vec(&row).map_err(|_| Error::new(Kind::Limit))?.len() + 1;
                    if len + 2 > byte_limit { return Err(MovementReadError::RowBytes(byte_limit)); }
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
                if cursor == next { return Err(Error::new(Kind::TargetChanged).into()); }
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
        result.and(rollback.map_err(Into::into))
    }

    pub async fn movement_verify(
        &mut self,
        table: &GridTable,
        columns: &[String],
        rows: &[Row],
    ) -> Result<u64, Error> {
        self.movement_verify_rows(table, columns, rows, None, false)
            .await
    }

    pub async fn movement_verify_keyed(
        &mut self,
        table: &GridTable,
        columns: &[String],
        rows: &[Row],
    ) -> Result<u64, Error> {
        self.movement_verify_rows(table, columns, rows, None, true)
            .await
    }

    pub async fn movement_verify_skipped(
        &mut self,
        table: &GridTable,
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Result<u64, Error> {
        let exists = match mode {
            MovementWriteMode::InsertMissing | MovementWriteMode::Upsert => true,
            MovementWriteMode::UpdateOnly => false,
            MovementWriteMode::Append => return Err(Error::new(Kind::Invalid)),
        };
        self.movement_verify_rows(table, columns, rows, Some(exists), false)
            .await
    }

    pub async fn movement_observe(
        &mut self,
        table: &GridTable,
        columns: &[String],
        keys: &[Row],
        mut observe: impl FnMut(Option<Row>) + Send,
    ) -> Result<(), Error> {
        let indexes = mapped_columns(table, columns)?;
        if table.key.is_empty()
            || !(1..=256).contains(&keys.len())
            || keys
                .iter()
                .any(|key| key.len() != table.key.len() || key.contains(&Value::Null))
        {
            return Err(Error::new(Kind::Invalid));
        }
        let mut client = self.grid_client()?;
        let result = timeout(READ_TIMEOUT, async {
            if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            for key in keys {
                let observed = observe_row(
                    &mut client,
                    &self.budget,
                    table,
                    key,
                    false,
                    RowBudget::Decoded,
                )
                .await?;
                observe(
                    observed.map(|row| indexes.iter().map(|&index| row[index].clone()).collect()),
                );
            }
            if &meta::inspect(&mut client, &self.budget, table.object_id).await? != table {
                return Err(Error::new(Kind::TargetChanged));
            }
            Ok(())
        })
        .await
        .unwrap_or_else(|_| Err(Error::new(Kind::TimedOut)));
        self.settled_read(client, result).await
    }

    async fn movement_verify_rows(
        &mut self,
        table: &GridTable,
        columns: &[String],
        rows: &[Row],
        skipped_exists: Option<bool>,
        equivalent_keys: bool,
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
        if key_positions.is_empty()
            || !(1..=256).contains(&rows.len())
            || rows.iter().any(|row| row.len() != indexes.len())
        {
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
                let observed = observe_row(
                    &mut client,
                    &self.budget,
                    table,
                    &key,
                    false,
                    RowBudget::Decoded,
                )
                .await?;
                let matched = match skipped_exists {
                    Some(expected) => observed.is_some() == expected,
                    None => observed.as_ref().is_some_and(|observed| {
                        let expected = indexes
                            .iter()
                            .copied()
                            .zip(row.iter().cloned())
                            .filter(|(index, value)| {
                                !(equivalent_keys
                                    && table.key.contains(index)
                                    && matches!(value, Value::Text(_)))
                            })
                            .collect::<Vec<_>>();
                        matches_cells(observed, &expected)
                    }),
                };
                if matched {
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
        let major = self
            .identity
            .version
            .split('.')
            .next()
            .and_then(|part| part.parse::<u16>().ok())
            .unwrap_or(0);
        let graph = if major >= 14 {
            " OR is_node=1 OR is_edge=1"
        } else {
            ""
        };
        let ledger = if major >= 16 {
            " OR ledger_type<>0"
        } else {
            ""
        };
        let features = self.movement_rows(&format!(
            "SELECT CONVERT(bit,CASE WHEN EXISTS(SELECT 1 FROM sys.tables WHERE object_id={id} AND (temporal_type<>0 OR is_memory_optimized=1 OR is_filetable=1{graph}{ledger})) OR EXISTS(SELECT 1 FROM sys.columns WHERE object_id={id} AND collation_name<>CONVERT(sysname,DATABASEPROPERTYEX(DB_NAME(),'Collation'))) OR EXISTS(SELECT 1 FROM sys.check_constraints WHERE parent_object_id={id}) OR EXISTS(SELECT 1 FROM sys.triggers WHERE parent_id={id}) OR EXISTS(SELECT 1 FROM sys.security_predicates WHERE target_object_id={id}) OR EXISTS(SELECT 1 FROM sys.indexes WHERE object_id={id} AND index_id>0 AND (type NOT IN (1,2) OR has_filter=1 OR is_disabled=1 OR is_hypothetical=1 OR ignore_dup_key=1)) OR EXISTS(SELECT 1 FROM sys.index_columns WHERE object_id={id} AND (is_included_column=1 OR is_descending_key=1 AND index_id IN (SELECT index_id FROM sys.indexes WHERE object_id={id} AND is_primary_key=1))) OR EXISTS(SELECT 1 FROM sys.foreign_keys WHERE parent_object_id={id} AND (is_disabled=1 OR is_not_trusted=1 OR is_not_for_replication=1)) THEN 1 ELSE 0 END), CONVERT(int,HAS_PERMS_BY_NAME(N'{}','OBJECT','VIEW DEFINITION'))",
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
        if statements.is_empty()
            || statements.len() > 128
            || statements.iter().map(String::len).sum::<usize>() > 512 * 1024
        {
            return MovementCommit::Rejected(Error::new(Kind::Limit));
        }
        let mut client = match self.grid_client() {
            Ok(client) => client,
            Err(error) => return MovementCommit::Rejected(error),
        };
        // Execute the reviewed plan in one native request. Dynamic batches
        // make statement compilation errors catchable at the outer level.
        // The reply itself proves that rollback ran on the writing connection.
        let mut sql = String::from(
            "SET NOCOUNT ON; SET LOCK_TIMEOUT 5000; SET XACT_ABORT OFF;
             DECLARE @dispatched bit=0, @committing bit=0;
             BEGIN TRY
               BEGIN TRANSACTION;",
        );
        for statement in statements {
            use std::fmt::Write;
            write!(
                sql,
                " SET @dispatched=1; EXEC sys.sp_executesql N'{}';
                  IF @@TRANCOUNT<>1 OR XACT_STATE()<>1
                    THROW 50001, 'The reviewed SQL Server transaction changed', 1;",
                statement.replace('\'', "''"),
            )
            .expect("writing to a string");
        }
        sql.push_str(
            " SET @committing=1; COMMIT TRANSACTION;
              SELECT CONVERT(int,0),CONVERT(int,NULL),CONVERT(int,NULL),CONVERT(int,NULL),CONVERT(int,NULL);
             END TRY
             BEGIN CATCH
              DECLARE @number int=ERROR_NUMBER(), @state int=ERROR_STATE(),
                      @severity int=ERROR_SEVERITY(), @line int=ERROR_LINE(), @rolled_back bit=0;
              IF @@TRANCOUNT>0
              BEGIN
                ROLLBACK TRANSACTION;
                IF @@TRANCOUNT=0 AND XACT_STATE()=0 SET @rolled_back=1;
              END;
              SELECT CONVERT(int,CASE WHEN @dispatched=0 OR @rolled_back=1 OR (@committing=0 AND @number=1205)
                     THEN 1 ELSE 2 END),@number,@state,@severity,@line;
             END CATCH;",
        );
        let reply = match timeout(
            READ_TIMEOUT,
            select_rows(&mut client, &self.budget, &Statement::new(sql), 1),
        )
        .await
        {
            Ok(Ok(reply)) if !reply.limited => reply.rows,
            Ok(Err(error)) => return MovementCommit::Unknown(error),
            Ok(Ok(_)) => return MovementCommit::Unknown(Error::new(Kind::Limit)),
            Err(_) => return MovementCommit::Unknown(Error::new(Kind::TimedOut)),
        };
        let [row] = reply.as_slice() else {
            return MovementCommit::Unknown(Error::new(Kind::OutcomeUnknown));
        };
        let number = |i| match row.get(i) {
            Some(Value::Int64(value)) => value.parse::<u32>().ok(),
            _ => None,
        };
        let error = Error {
            number: number(1),
            state: number(2).and_then(|value| u8::try_from(value).ok()),
            severity: number(3).and_then(|value| u8::try_from(value).ok()),
            line: number(4),
            connection_retired: true,
            ..Error::new(Kind::Server)
        };
        match number(0) {
            Some(0) => MovementCommit::Committed,
            Some(1) => MovementCommit::Rejected(error),
            _ => MovementCommit::Unknown(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_utc_offset_spellings_match_a_datetimeoffset_readback() {
        let read = vec![Value::Temporal("2024-01-01T12:00:00.0000000+00:00".into())];
        for sent in [
            "2024-01-01T12:00:00Z",
            "2024-01-01T12:00:00+00:00",
            "2024-01-01T12:00:00-00:00",
            "2024-01-01 12:00:00+00",
        ] {
            assert!(
                matches_cells(&read, &[(0, Value::Temporal(sent.into()))]),
                "{sent}"
            );
        }
        for sent in ["2024-01-01T12:00:00+01:00", "2024-01-01T12:00:00"] {
            assert!(
                !matches_cells(&read, &[(0, Value::Temporal(sent.into()))]),
                "{sent}"
            );
        }
        let offset = vec![Value::Temporal("0001-01-01T22:30:00.0000009-01:30".into())];
        assert!(matches_cells(
            &offset,
            &[(
                0,
                Value::Temporal("0001-01-01T22:30:00.0000009-01:30".into())
            )]
        ));
        let date = vec![Value::Temporal("2024-01-01".into())];
        assert!(matches_cells(
            &date,
            &[(0, Value::Temporal("2024-01-01".into()))]
        ));
    }
}
