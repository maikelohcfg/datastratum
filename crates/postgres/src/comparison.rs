//! A dedicated repeatable-read observation of the approved public.customers mapping.
use crate::{
    Session, TransactionStatus,
    table::Table,
    transfer::{PROJECTION, SUPPORTED, TransferError, decode_rows, read_page},
};
use datastratum_core::TransferCustomer;
use sha2::{Digest, Sha256};
use tokio_postgres::Client;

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
    shape: String,
}

struct Observation {
    origin: Origin,
    version: String,
    observed_at: String,
    membership: String,
}

async fn observe(client: &Client, oid: u32) -> Result<Observation> {
    let row = client.query_opt(
        "SELECT current_database()::text, d.oid, current_user::text, r.oid, session_user::text,
                coalesce(inet_server_addr()::text,'local'),coalesce(inet_server_port(),0),
                has_function_privilege('pg_catalog.pg_control_system()','EXECUTE'),
                c.oid,c.reltype,c.relfilenode,i.indexrelid,row_security_active(c.oid),
                current_setting('server_version'),
                to_char(statement_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),
                md5(pg_current_snapshot()::text || '/' || pg_backend_pid()::text),
                (SELECT md5(string_agg(jsonb_build_array(attnum,attname,atttypid,atttypmod,
                    attnotnull,attcollation,attgenerated,attidentity)::text,',' ORDER BY attnum))
                    FROM pg_attribute WHERE attrelid=c.oid AND attnum>0 AND NOT attisdropped)
         FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
         JOIN pg_database d ON d.datname=current_database()
         JOIN pg_roles r ON r.rolname=current_user
         JOIN pg_index i ON i.indrelid=c.oid AND i.indisprimary AND i.indisvalid
            AND i.indisready AND i.indislive AND i.indnkeyatts=1
         JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum=i.indkey[0] AND a.attname='id'
         WHERE c.oid=$1 AND c.relname='customers' AND n.nspname='public' AND c.relkind='r'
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
            shape: row.try_get(16)?,
        },
        version: row.try_get(13)?,
        observed_at: row.try_get(14)?,
        membership: row.try_get(15)?,
    })
}

async fn lock_mapping(client: &Client, oid: u32) -> Result<()> {
    // The zero-row projection acquires AccessShare even for a column-only account
    // and preserves PostgreSQL's SQLSTATE if any one mapped column is denied.
    client.batch_execute(PROBE).await?;
    let row = client.query_one(
        "SELECT EXISTS(SELECT FROM pg_locks WHERE locktype='relation' AND relation=$1
                 AND pid=pg_backend_pid() AND granted AND mode='AccessShareLock'),
                count(*)=7 AND bool_and(attgenerated='' AND CASE attname
                  WHEN 'id' THEN atttypid='bigint'::regtype AND attnotnull
                  WHEN 'credit_limit' THEN format_type(atttypid,atttypmod)='numeric(24,8)' AND attnotnull
                  WHEN 'joined_at' THEN atttypid='timestamptz'::regtype AND atttypmod IN (-1,6) AND attnotnull
                  WHEN 'name' THEN atttypid='text'::regtype AND attnotnull
                  WHEN 'email' THEN atttypid='text'::regtype AND attnotnull
                  WHEN 'notes' THEN atttypid='text'::regtype AND NOT attnotnull
                  WHEN 'phone' THEN atttypid='text'::regtype AND NOT attnotnull
                  ELSE false END)
           FROM pg_attribute WHERE attrelid=$1 AND attnum>0 AND NOT attisdropped",
        &[&oid],
    ).await?;
    if !row.try_get::<_, bool>(0)? || !row.try_get::<_, bool>(1)? {
        return Err(TransferError::new(
            "The seven mapped PostgreSQL fields or locked relation changed.",
        ));
    }
    Ok(())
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
        let observation = observe(client, oid).await?;
        lock_mapping(client, oid).await?;
        let facts = observation.origin;
        if facts.row_security_active {
            // One forward scan applies this role's row policies once to each candidate.
            // A later page must not restart the visibility predicate in another SELECT.
            client.batch_execute(&format!(
                "DECLARE ds_visible_customers NO SCROLL CURSOR FOR
                 SELECT {PROJECTION} FROM (SELECT *, {SUPPORTED} AS ok FROM ONLY {QUALIFIED}) visible
                 ORDER BY id"
            )).await?;
        }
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
        } else if self.facts.row_security_active {
            // At most 132,374 bytes per admitted row (text maxima plus native metadata).
            // Seven maximal rows fit the 1 MiB wire/page budget.
            let rows = client
                .query("FETCH FORWARD 7 FROM ds_visible_customers", &[])
                .await?;
            decode_rows(rows)?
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
        let session = self.session.take().ok_or_else(ended)?;
        let client = session.client.as_ref().ok_or_else(ended)?;
        let check = observe(client, self.facts.relation_oid).await?;
        if check.origin != self.facts || check.membership != self.membership {
            return Err(ended());
        }
        lock_mapping(client, self.facts.relation_oid).await?;
        client.batch_execute("ROLLBACK").await?;
        session.close().await.map_err(|_| ended())
    }
}

fn ended() -> TransferError {
    TransferError::new("The original PostgreSQL read-only snapshot is no longer available.")
}
