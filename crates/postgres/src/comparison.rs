//! A dedicated repeatable-read observation of the approved public.customers mapping.
use crate::{
    Session, TransactionStatus,
    table::{Table, TableColumn},
    transfer::{PROJECTION, SUPPORTED, TransferError, decode_row, read_page},
};
use datastratum_core::{TRANSFER_MAX_CHUNK_BYTES, TRANSFER_MAX_CHUNK_ROWS, TransferCustomer};
use futures_util::{StreamExt, TryStreamExt, stream::Fuse};
use sha2::{Digest, Sha256};
use std::pin::Pin;
use tokio_postgres::{Client, RowStream};

type Result<T> = std::result::Result<T, TransferError>;
const QUALIFIED: &str = "\"public\".\"customers\"";
const PROBE: &str = "SELECT id,name,email,credit_limit,joined_at,notes,phone
    FROM ONLY public.customers LIMIT 0";

pub struct Snapshot {
    pub identity: String,
    pub database: String,
    pub database_oid: u32,
    pub oid: u32,
    pub role: String,
    pub login: String,
    pub table: String,
    pub version: String,
    pub server_address: String,
    pub server_port: i32,
    pub row_security_active: bool,
    pub observed_at: String,
    facts: Origin,
    membership: String,
    session: Option<Session>,
    after: Option<i64>,
    exhausted: bool,
    visible: Option<VisibleRows>,
}

#[derive(serde::Serialize, PartialEq)]
struct Origin {
    database: String,
    database_oid: u32,
    role: String,
    role_oid: u32,
    login: String,
    address: String,
    port: i32,
    system_identifier: Option<String>,
    relation_oid: u32,
    row_type: u32,
    file_node: u32,
    key_oid: u32,
    row_security_active: bool,
    columns: Vec<MappedColumn>,
}

#[derive(serde::Serialize, PartialEq)]
struct MappedColumn {
    attnum: i16,
    name: String,
    type_oid: u32,
    modifier: i32,
    nullable: bool,
    collation: u32,
    identity: bool,
    identity_always: bool,
}

impl MappedColumn {
    fn matches(&self, field: &TableColumn) -> bool {
        self.attnum == field.attnum
            && self.name == field.name
            && self.type_oid == field.type_oid
            && self.modifier == field.type_modifier
            && self.nullable == field.nullable
            && self.collation == field.collation
            && !field.generated
            && field.selectable
            && self.identity == field.identity
            && self.identity_always == field.identity_always
    }
}

struct Observation {
    origin: Origin,
    version: String,
    observed_at: String,
    membership: String,
}

async fn observe(client: &Client, oid: u32) -> Result<Observation> {
    let columns = lock_mapping(client, oid).await?;
    let row = client.query_opt(
        "SELECT current_database()::text, d.oid, current_user::text, r.oid, session_user::text,
                coalesce(inet_server_addr()::text,'local'),coalesce(inet_server_port(),0),
                has_function_privilege('pg_catalog.pg_control_system()','EXECUTE'),
                c.oid,c.reltype,c.relfilenode,i.indexrelid,row_security_active(c.oid),
                current_setting('server_version'),
                to_char(statement_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),
                md5(pg_current_snapshot()::text || '/' || pg_backend_pid()::text)
         FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
         JOIN pg_database d ON d.datname=current_database()
         JOIN pg_roles r ON r.rolname=current_user
         JOIN pg_index i ON i.indrelid=c.oid AND i.indisprimary AND i.indisvalid
            AND i.indisready AND i.indislive AND i.indnkeyatts=1
         JOIN pg_class ix ON ix.oid=i.indexrelid AND ix.relfilenode=pg_catalog.pg_relation_filenode(i.indexrelid)
         JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=i.indkey[0] AND a.attname='id'
         WHERE c.oid=$1 AND c.relname='customers' AND n.nspname='public' AND c.relkind='r'
           AND c.relfilenode=pg_catalog.pg_relation_filenode(c.oid)
           AND c.relpersistence='p' AND NOT c.relispartition
           AND NOT EXISTS(SELECT FROM pg_inherits WHERE inhparent=c.oid OR inhrelid=c.oid)
           AND pg_encoding_to_char(d.encoding)='UTF8'
           AND current_setting('client_encoding')='UTF8'
           AND current_setting('transaction_isolation')='repeatable read'
           AND current_setting('transaction_read_only')='on'",
        &[&oid],
    ).await?.ok_or_else(|| TransferError::new("The selected PostgreSQL table, signed primary key or snapshot is unavailable."))?;

    // PostgreSQL checks EXECUTE while planning, including an unentered CASE arm.
    let system_identifier = if row.try_get::<_, bool>(7)? {
        let system = client
            .query_one(
                "SELECT system_identifier::text FROM pg_catalog.pg_control_system()",
                &[],
            )
            .await?;
        Some(system.try_get(0)?)
    } else {
        None
    };
    Ok(Observation {
        origin: Origin {
            database: row.try_get(0)?,
            database_oid: row.try_get(1)?,
            role: row.try_get(2)?,
            role_oid: row.try_get(3)?,
            login: row.try_get(4)?,
            address: row.try_get(5)?,
            port: row.try_get(6)?,
            system_identifier,
            relation_oid: row.try_get(8)?,
            row_type: row.try_get(9)?,
            file_node: row.try_get(10)?,
            key_oid: row.try_get(11)?,
            row_security_active: row.try_get(12)?,
            columns,
        },
        version: row.try_get(13)?,
        observed_at: row.try_get(14)?,
        membership: row.try_get(15)?,
    })
}

async fn lock_mapping(client: &Client, oid: u32) -> Result<Vec<MappedColumn>> {
    // The zero-row projection acquires AccessShare even for a column-only account
    // and preserves PostgreSQL's SQLSTATE if any one mapped column is denied.
    let projection = client.prepare(PROBE).await?;
    client.query(&projection, &[]).await?;
    let rows = client.query(
        "SELECT attnum,attname::text,atttypid,atttypmod,NOT required,attcollation,attidentity<>'',attidentity='a',
                EXISTS(SELECT FROM pg_locks WHERE locktype='relation' AND relation=$1
                       AND pid=pg_backend_pid() AND granted AND mode='AccessShareLock')
                AND attgenerated='' AND CASE attname
                  WHEN 'id' THEN atttypid='bigint'::regtype AND required
                  WHEN 'credit_limit' THEN format_type(atttypid,atttypmod)='numeric(24,8)' AND required
                  WHEN 'joined_at' THEN atttypid='timestamptz'::regtype AND atttypmod IN (-1,6) AND required
                  WHEN 'name' THEN atttypid='text'::regtype AND required
                  WHEN 'email' THEN atttypid='text'::regtype AND required
                  WHEN 'notes' THEN atttypid='text'::regtype AND NOT required
                  WHEN 'phone' THEN atttypid='text'::regtype AND NOT required
                  ELSE false END
           FROM pg_attribute a
           -- PostgreSQL 18 sets attnotnull for a NOT VALID constraint too.
           CROSS JOIN LATERAL (SELECT a.attnotnull AND NOT EXISTS (SELECT FROM pg_constraint nn
               WHERE nn.conrelid=a.attrelid AND nn.contype='n' AND nn.conkey[1]=a.attnum
                 AND NOT nn.convalidated) AS required) v
           WHERE attrelid=$1 AND attnum>0 AND NOT attisdropped
           ORDER BY attnum LIMIT 8",
        &[&oid],
    ).await?;
    if rows.len() != 7 {
        return Err(mapping_changed());
    }
    let columns: Vec<MappedColumn> = rows
        .into_iter()
        .map(|r| {
            if !r.try_get::<_, bool>(8)? {
                return Err(mapping_changed());
            }
            Ok(MappedColumn {
                attnum: r.try_get(0)?,
                name: r.try_get(1)?,
                type_oid: r.try_get(2)?,
                modifier: r.try_get(3)?,
                nullable: r.try_get(4)?,
                collation: r.try_get(5)?,
                identity: r.try_get(6)?,
                identity_always: r.try_get(7)?,
            })
        })
        .collect::<Result<_>>()?;
    // The protocol RowDescription uses the locked relation's live tuple descriptor.
    // Compare it to the MVCC catalog even when the same-name heap survived an ALTER.
    if !columns.iter().all(|column| {
        projection.columns().iter().any(|live| {
            live.table_oid() == Some(oid)
                && live.column_id() == Some(column.attnum)
                && live.name() == column.name
                && live.type_().oid() == column.type_oid
                && live.type_modifier() == column.modifier
        })
    }) {
        return Err(mapping_changed());
    }
    Ok(columns)
}

fn mapping_changed() -> TransferError {
    TransferError::new("The seven mapped PostgreSQL fields or locked relation changed.")
}

impl Snapshot {
    pub async fn begin(session: Session, schema: &str, table: &str, oid: u32) -> Result<Self> {
        if (schema, table) != ("public", "customers")
            || session.transaction_status() != TransactionStatus::Idle
        {
            return Err(TransferError::new(
                "The comparison requires the selected public.customers table and a dedicated idle session.",
            ));
        }
        let client = session.client.as_ref().ok_or_else(ended)?;
        client.batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
            SET LOCAL search_path=pg_catalog,pg_temp; SET LOCAL row_security=on;
            SET LOCAL lock_timeout='5s'; SET LOCAL statement_timeout='30s'; SET LOCAL TIME ZONE 'UTC'").await?;
        // Column-only SELECT roles can take AccessShare with this projection. A queued
        // TRUNCATE can still commit between its MVCC snapshot acquisition and table lock.
        // Once locked, observe() checks the snapshot filenode against the live relcache.
        let observation = observe(client, oid).await?;
        let facts = observation.origin;
        let visible = if facts.row_security_active {
            Some(VisibleRows::open(client).await?)
        } else {
            None
        };
        let digest =
            Sha256::digest(serde_json::to_vec(&facts).expect("plain catalog values serialize"));
        Ok(Self {
            identity: format!("{digest:x}"),
            database: facts.database.clone(),
            database_oid: facts.database_oid,
            role: facts.role.clone(),
            login: facts.login.clone(),
            oid,
            table: table.to_owned(),
            version: observation.version,
            server_address: facts.address.clone(),
            server_port: facts.port,
            row_security_active: facts.row_security_active,
            observed_at: observation.observed_at,
            facts,
            membership: observation.membership,
            session: Some(session),
            after: None,
            exhausted: false,
            visible,
        })
    }

    pub fn matches_table(&self, table: &Table) -> bool {
        let f = &self.facts;
        table.schema == "public"
            && table.name == "customers"
            && table.oid == f.relation_oid
            && table.database_name() == f.database
            && table.database_oid == f.database_oid
            && table.role == f.role
            && table.role_oid == f.role_oid
            && table.row_type_oid == f.row_type
            && table
                .key
                .as_ref()
                .is_some_and(|key| key.primary && key.index_oid == f.key_oid)
            && table.columns.len() == f.columns.len()
            && f.columns
                .iter()
                .zip(&table.columns)
                .all(|(native, field)| native.matches(field))
            && table.file_node == f.file_node
            && table.server_address == f.address
            && table.server_port == f.port
    }

    pub async fn next_page(&mut self) -> Result<Vec<TransferCustomer>> {
        // Owning the socket in this future retires it on a failed or cancelled read.
        let session = self.session.take().ok_or_else(ended)?;
        let client = session.client.as_ref().ok_or_else(ended)?;
        if session.transaction_status() != TransactionStatus::Active {
            return Err(ended());
        }
        let rows = if self.exhausted {
            Vec::new()
        } else if let Some(visible) = &mut self.visible {
            visible.page().await?
        } else {
            read_page(client, QUALIFIED, self.after).await?
        };
        if let Some(last) = rows.last() {
            self.after = Some(last.id);
        } else {
            self.exhausted = true;
        }
        self.session = Some(session);
        Ok(rows)
    }

    pub async fn finish(mut self) -> Result<()> {
        drop(self.visible.take());
        let session = self.session.take().ok_or_else(ended)?;
        let client = session.client.as_ref().ok_or_else(ended)?;
        let check = observe(client, self.facts.relation_oid).await?;
        if check.origin != self.facts || check.membership != self.membership {
            return Err(ended());
        }
        client.batch_execute("ROLLBACK").await?;
        session.close().await.map_err(|_| ended())
    }
}

/// One PostgreSQL statement evaluates the active role policy across the entire scan.
/// STABLE policy expressions keep their statement time across application pages. VOLATILE
/// expressions retain PostgreSQL's per-row evaluation semantics.
struct VisibleRows {
    stream: Pin<Box<Fuse<RowStream>>>,
    pending: Option<TransferCustomer>,
}

impl VisibleRows {
    async fn open(client: &Client) -> Result<Self> {
        let query = format!(
            "SELECT {PROJECTION} FROM (SELECT *, {SUPPORTED} AS ok FROM ONLY {QUALIFIED}) visible
             ORDER BY id"
        );
        let stream = client
            .query_raw(&query, std::iter::empty::<&(dyn crate::ToSql + Sync)>())
            .await?;
        let mut stream = Box::pin(stream.fuse());
        // Observe the first row (or EOF) before announcing the source snapshot.
        let pending = stream.try_next().await?.map(decode_row).transpose()?;
        Ok(Self { stream, pending })
    }

    async fn page(&mut self) -> Result<Vec<TransferCustomer>> {
        let mut rows = Vec::with_capacity(TRANSFER_MAX_CHUNK_ROWS);
        let mut bytes = 0;
        while rows.len() < TRANSFER_MAX_CHUNK_ROWS {
            let row = match self.pending.take() {
                Some(row) => row,
                None => {
                    let Some(native) = self.stream.try_next().await? else {
                        break;
                    };
                    decode_row(native)?
                }
            };
            // The server projection bounds each string. The fixed allowance covers the key,
            // numeric, timestamp and native tags/lengths, as in the ordinary keyset reader.
            let cost = 160
                + row.name.len()
                + row.email.len()
                + row.notes.as_ref().map_or(0, String::len)
                + row.phone.as_ref().map_or(0, String::len);
            if bytes + cost > TRANSFER_MAX_CHUNK_BYTES {
                self.pending = Some(row);
                break;
            }
            bytes += cost;
            rows.push(row);
        }
        Ok(rows)
    }
}

fn ended() -> TransferError {
    TransferError::new("The original PostgreSQL read-only snapshot is no longer available.")
}
