//! Read only the three key columns and transform the bounded sample before it leaves the driver.
use crate::{Session, TransactionStatus, administration};
use datastratum_core::{FixtureCustomer, FixtureOrder, FixtureRows};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio_postgres::{Client, types::Type};

#[derive(Clone, PartialEq, Eq)]
pub struct Source {
    pub database: String,
    pub database_oid: u32,
    pub role: String,
    pub role_oid: u32,
    pub login: String,
    pub login_oid: u32,
    pub server_start: String,
    pub identity: String,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    pub sqlstate: Option<String>,
    message: &'static str,
}

impl From<tokio_postgres::Error> for Error {
    fn from(err: tokio_postgres::Error) -> Self {
        // Native messages can include original source values and policy expressions.
        Self {
            sqlstate: err.code().map(|code| code.code().into()),
            message: "PostgreSQL could not read the customer and order keys.",
        }
    }
}

fn changed() -> Error {
    Error {
        sqlstate: None,
        message: "The PostgreSQL customer and order relationship or source identity changed.",
    }
}
type Result<T> = std::result::Result<T, Error>;

const PROJECTION: &str = "SELECT c.id,o.id,o.customer_id
    FROM ONLY public.customers c CROSS JOIN ONLY public.orders o LIMIT 0";
const CATALOG: &str = include_str!("private_fixture/shape.sql");
const SAMPLE: &str = "WITH candidates AS MATERIALIZED (
        SELECT id FROM ONLY public.customers ORDER BY id LIMIT ($1::bigint+1)),
    parents AS MATERIALIZED (SELECT id FROM candidates ORDER BY id LIMIT $1),
    children AS MATERIALIZED (SELECT o.id,o.customer_id FROM ONLY public.orders o
        JOIN parents p ON o.customer_id=p.id ORDER BY o.id LIMIT ($2::bigint+1))
    SELECT ARRAY(SELECT id FROM candidates ORDER BY id),
           ARRAY(SELECT id FROM children ORDER BY id),
           ARRAY(SELECT customer_id FROM children ORDER BY id)";

async fn describe(client: &Client) -> Result<Source> {
    // Column-level grants suffice; preparing the native projection resolves its actual output
    // relation OIDs, attribute numbers and types, including after waiting behind DDL.
    let projection = client.prepare(PROJECTION).await?;
    client.query(&projection, &[]).await?;
    let [parent, order, fk] = projection.columns() else {
        return Err(changed());
    };
    for c in [parent, order, fk] {
        if c.type_() != &Type::INT8 || c.table_oid().is_none() || c.column_id().is_none() {
            return Err(changed());
        }
    }
    if order.table_oid() != fk.table_oid() {
        return Err(changed());
    }
    let rows = client
        .query(
            CATALOG,
            &[
                &parent.table_oid(),
                &order.table_oid(),
                &parent.column_id(),
                &order.column_id(),
                &fk.column_id(),
            ],
        )
        .await?;
    let [row] = rows.as_slice() else {
        return Err(changed());
    };
    let mut shape = Sha256::new();
    shape.update(row.try_get::<_, String>(0)?);
    if row.try_get::<_, bool>(1)? {
        let system = client
            .query_one(
                "SELECT system_identifier::text FROM pg_control_system()",
                &[],
            )
            .await?;
        shape.update(system.try_get::<_, String>(0)?);
    }
    let origin = administration::current(client).await.map_err(|e| Error {
        sqlstate: e.sqlstate,
        message: "The selected PostgreSQL source could not be identified.",
    })?;
    Ok(Source {
        database: origin.database,
        database_oid: origin.database_oid,
        role: origin.role,
        role_oid: origin.role_oid,
        login: origin.login,
        login_oid: origin.login_oid,
        server_start: origin.server_start,
        identity: hex::encode(shape.finalize()),
    })
}

const SETTINGS: &str = "SET LOCAL search_path=pg_catalog,pg_temp; SET LOCAL lock_timeout='3s';
    SET LOCAL statement_timeout='8s'; SET LOCAL row_security=on";

async fn start(client: &Client, transaction: &str) -> Result<()> {
    client.batch_execute(transaction).await?;
    client.batch_execute(SETTINGS).await?;
    Ok(())
}

fn token(key: &[u8; 32], domain: &[u8], id: i64) -> [u8; 32] {
    let mut mac = Hmac::<sha2_current::Sha256>::new_from_slice(key).expect("fixed HMAC key");
    mac.update(b"ds/private-fixture/v1\0");
    mac.update(domain);
    mac.update(b"\0");
    mac.update(&id.to_be_bytes());
    mac.finalize().into_bytes().into()
}
fn number(key: &[u8; 32], domain: &[u8], id: i64) -> u64 {
    u64::from_be_bytes(token(key, domain, id)[..8].try_into().expect("eight bytes"))
}
fn project(
    key: &[u8; 32],
    limit: usize,
    ids: Vec<i64>,
    orders: Vec<i64>,
    parents: Vec<i64>,
) -> Result<FixtureRows> {
    if ids.len() > limit + 1
        || orders.len() > 2 * limit + 1
        || parents.len() != orders.len()
        || ids.windows(2).any(|p| p[0] >= p[1])
        || orders.windows(2).any(|p| p[0] >= p[1])
    {
        return Err(changed());
    }
    let more_customers = ids.len() > limit;
    let more_orders = orders.len() > 2 * limit;
    let selected = &ids[..ids.len().min(limit)];
    let customers = selected
        .iter()
        .map(|id| {
            let reference = hex::encode(token(key, b"customer", *id));
            FixtureCustomer {
                display_name: format!("Customer {}", &reference[..8]),
                email: format!("{reference}@example.invalid"),
                reference,
            }
        })
        .collect::<Vec<_>>();
    let mut children = Vec::new();
    for (id, pid) in orders.into_iter().zip(parents).take(2 * limit) {
        let index = selected.binary_search(&pid).map_err(|_| changed())?;
        let day = 1 + (number(key, b"order-date", id) % 366) as u16;
        let date = time::Date::from_ordinal_date(2024, day).expect("valid leap year day");
        children.push(FixtureOrder {
            reference: hex::encode(token(key, b"order", id)),
            customer_reference: customers[index].reference.clone(),
            order_date: date.to_string(),
            total_cents: 100 + (number(key, b"order-total", id) % 249901) as u32,
        });
    }
    Ok(FixtureRows {
        customers,
        orders: children,
        more_customers,
        more_orders,
    })
}

async fn read(
    session: Session,
    sample: Option<(&[u8; 32], u8)>,
) -> Result<(Source, Option<FixtureRows>)> {
    if session.transaction_status() != TransactionStatus::Idle {
        return Err(changed());
    }
    let client = session.client.as_ref().ok_or_else(changed)?;
    let output = tokio::time::timeout(Duration::from_secs(25), async {
        start(client, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
        let source = describe(client).await?;
        let rows = if let Some((key, limit)) = sample {
            if !matches!(limit, 3 | 6) {
                return Err(changed());
            }
            // One SQL statement also preserves STABLE row-policy semantics for both relations.
            let parent_count = i64::from(limit);
            let row = client
                .query_one(SAMPLE, &[&parent_count, &(parent_count * 2)])
                .await?;
            Some(project(
                key,
                usize::from(limit),
                row.try_get(0)?,
                row.try_get(1)?,
                row.try_get(2)?,
            )?)
        } else {
            None
        };
        client.batch_execute("ROLLBACK").await?;
        // At repeatable read the first command can wait for concurrent DDL *after* taking its
        // snapshot. In this fresh transaction the projection first locks both relations. The
        // following READ COMMITTED catalog query sees any committed FK/PK replacements.
        start(client, "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY").await?;
        if describe(client).await? != source {
            return Err(changed());
        }
        client.batch_execute("ROLLBACK").await?;
        Ok((source, rows))
    })
    .await
    .map_err(|_| Error {
        sqlstate: None,
        message: "The PostgreSQL fixture read timed out.",
    })??;
    session.close().await.map_err(|_| changed())?;
    Ok(output)
}

pub async fn inspect(session: Session) -> Result<Source> {
    Ok(read(session, None).await?.0)
}
pub async fn sample(
    session: Session,
    key: &[u8; 32],
    customer_limit: u8,
) -> Result<(Source, FixtureRows)> {
    let (source, rows) = read(session, Some((key, customer_limit))).await?;
    Ok((source, rows.ok_or_else(changed)?))
}
