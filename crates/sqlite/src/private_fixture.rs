//! One bounded transformed dataset, published to an unused native selection.
mod stage;
use super::{Error, Failure, Intent, catalog, location::Location, platform};
use datastratum_core::{FixtureCustomer, FixtureOrder, FixtureRows};
use rusqlite::{Connection, MAIN_DB, OpenFlags, limits::Limit, params};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Seek, Write},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

const CUSTOMERS: &str = "CREATE TABLE customers (
  customer_ref TEXT PRIMARY KEY NOT NULL, display_name TEXT NOT NULL,
  email TEXT NOT NULL UNIQUE
) STRICT, WITHOUT ROWID";
const ORDERS: &str = "CREATE TABLE orders (
  order_ref TEXT PRIMARY KEY NOT NULL,
  customer_ref TEXT NOT NULL REFERENCES customers(customer_ref),
  placed_on TEXT NOT NULL, total_cents INTEGER NOT NULL CHECK (total_cents BETWEEN 100 AND 250000)
) STRICT, WITHOUT ROWID";
const MAX_BYTES: u64 = 256 * 1024;
type Result<T> = std::result::Result<T, Error>;

fn valid_ref(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn valid_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10
        || &b[..5] != b"2024-"
        || b[7] != b'-'
        || ![b[5], b[6], b[8], b[9]].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let month = (b[5] - b'0') * 10 + (b[6] - b'0');
    let day = (b[8] - b'0') * 10 + (b[9] - b'0');
    let max = match month {
        2 => 29,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    day > 0 && day <= max
}

/// Logical digest of the two sorted SQLite tables, independent of page layout and sample ordering.
pub fn digest(rows: &FixtureRows) -> Result<String> {
    if rows.customers.len() > 6 || rows.orders.len() > 12 {
        return Err(Failure::Invalid.into());
    }
    let mut customers = Vec::new();
    for c in &rows.customers {
        if !valid_ref(&c.reference)
            || c.display_name != format!("Customer {}", &c.reference[..8])
            || c.email != format!("{}@example.invalid", c.reference)
        {
            return Err(Failure::Invalid.into());
        }
        customers.push((&c.reference, &c.display_name, &c.email));
    }
    customers.sort_unstable();
    let mut orders = Vec::new();
    for o in &rows.orders {
        if !valid_ref(&o.reference)
            || !valid_date(&o.order_date)
            || !(100..=250000).contains(&o.total_cents)
            || !customers.iter().any(|c| c.0 == &o.customer_reference)
        {
            return Err(Failure::Invalid.into());
        }
        orders.push((
            &o.reference,
            &o.customer_reference,
            &o.order_date,
            o.total_cents,
        ));
    }
    orders.sort_unstable();
    if customers.windows(2).any(|p| p[0].0 == p[1].0) || orders.windows(2).any(|p| p[0].0 == p[1].0)
    {
        return Err(Failure::Invalid.into());
    }
    let bytes = serde_json::to_vec(&(customers, orders)).map_err(|_| Failure::Invalid)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

pub struct Destination(Arc<Location>);
impl Destination {
    pub fn capture(path: &Path, state_dir: &Path) -> Result<Self> {
        // A new fixture must not occupy a live SQLite database's reserved companion name.
        let name = path
            .file_name()
            .ok_or(Failure::Invalid)?
            .to_string_lossy()
            .to_ascii_lowercase();
        if ["-wal", "-shm", "-journal"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
        {
            return Err(Failure::Protected.into());
        }
        Ok(Self(Arc::new(Location::capture(
            path,
            state_dir,
            Intent::Create,
        )?)))
    }
    pub fn grant(&self) -> Result<String> {
        destination_grant(&self.0)
    }
    pub fn path(&self) -> &Path {
        &self.0.display
    }
    pub fn prepare(&self, rows: &FixtureRows) -> Result<Prepared> {
        let expected = digest(rows)?;
        self.0.verify(Intent::Create)?;
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA page_size=4096; PRAGMA foreign_keys=ON")?;
        let tx = db.transaction()?;
        tx.execute_batch(CUSTOMERS)?;
        tx.execute_batch(ORDERS)?;
        for c in &rows.customers {
            tx.execute(
                "INSERT INTO customers VALUES (?,?,?)",
                params![c.reference, c.display_name, c.email],
            )?;
        }
        for o in &rows.orders {
            tx.execute(
                "INSERT INTO orders VALUES (?,?,?,?)",
                params![
                    o.reference,
                    o.customer_reference,
                    o.order_date,
                    o.total_cents
                ],
            )?;
        }
        tx.commit()?;
        let image = db.serialize(MAIN_DB)?;
        if image.len() as u64 > MAX_BYTES {
            return Err(Failure::Invalid.into());
        }
        let mut stage = stage::Stage::create(self.0.clone())?;
        stage.file.write_all(&image)?;
        stage.file.sync_all()?;
        stage.file.rewind()?;
        let mut check = Connection::open_in_memory()?;
        check.deserialize_read_exact(MAIN_DB, &mut stage.file, image.len(), true)?;
        inspect(&mut check, &expected, image.len() as u64)?;
        Ok(Prepared(stage))
    }
}

pub struct Prepared(stage::Stage);
impl Prepared {
    /// This is the sole publication point. An uncertain result must be independently verified.
    pub fn publish(self) -> Result<()> {
        self.0.publish()
    }
}

// A reopened filename alone cannot authorize a different directory or a redirected alias.
fn destination_grant(loc: &Location) -> Result<String> {
    let mut digest = Sha256::new();
    digest.update(b"ds/private-fixture/destination/v1\0");
    digest.update(platform::at_file(&loc.parent)?.id.bytes());
    if let Ok(created) = loc.parent.metadata()?.created() {
        let duration = created
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Failure::Invalid)?;
        digest.update(duration.as_nanos().to_be_bytes());
    }
    let path = url::Url::from_file_path(&loc.target).map_err(|_| Failure::Invalid)?;
    digest.update(path.as_str().as_bytes());
    Ok(format!("{:x}", digest.finalize()))
}
fn no_sidecars(path: &Path) -> Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sibling = path.as_os_str().to_owned();
        sibling.push(suffix);
        match fs::symlink_metadata(sibling) {
            Ok(_) => return Err(Failure::Changed.into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Open the exact selected file on a fresh immutable VFS handle. SQLite cannot create,
/// attach to, or replay a destination's journals or WAL during verification.
pub fn verify(path: &Path, state_dir: &Path, expected: &str, grant: &str) -> Result<()> {
    if !valid_ref(expected) || !valid_ref(grant) {
        return Err(Failure::Invalid.into());
    }
    if !platform::regular_single_link(path)? {
        return Err(Failure::Changed.into());
    }
    let loc = Location::capture(path, state_dir, Intent::Open)?;
    if destination_grant(&loc)? != grant {
        return Err(Failure::Changed.into());
    }
    no_sidecars(&loc.target)?;
    let id = platform::at_path(&loc.target)?.id;
    let metadata = fs::metadata(&loc.target)?;
    let size = metadata.len();
    let modified = metadata.modified()?;
    if !(512..=MAX_BYTES).contains(&size) {
        return Err(Failure::Invalid.into());
    }
    let mut uri = url::Url::from_file_path(&loc.target).map_err(|_| Failure::Invalid)?;
    uri.query_pairs_mut().append_pair("immutable", "1");
    let mut db = Connection::open_with_flags(
        uri.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE,
    )?;
    platform::verify_database(&db, &loc.target, id)?;
    inspect(&mut db, expected, size)?;
    loc.verify(Intent::Open)?;
    no_sidecars(&loc.target)?;
    let after = fs::metadata(&loc.target)?;
    if !platform::regular_single_link(path)? || after.len() != size || after.modified()? != modified
    {
        return Err(Failure::Changed.into());
    }
    platform::verify_database(&db, &loc.target, id)?;
    Ok(())
}
fn inspect(db: &mut Connection, expected: &str, size: u64) -> Result<()> {
    catalog::configure(db)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 8192)?;
    db.set_limit(Limit::SQLITE_LIMIT_COLUMN, 32)?;
    db.set_limit(Limit::SQLITE_LIMIT_SCHEMA, 8)?;
    let started = Instant::now();
    db.progress_handler(
        1000,
        Some(move || started.elapsed() > Duration::from_secs(2)),
    )?;
    let page_size: u32 = db.query_row("PRAGMA main.page_size", [], |r| r.get(0))?;
    let pages: u32 = db.query_row("PRAGMA main.page_count", [], |r| r.get(0))?;
    if u64::from(page_size) * u64::from(pages) != size || pages > 512 {
        return Err(Failure::Invalid.into());
    }
    // Match definition text including constraint clauses and every schema entry before reading
    // any user relation. A view, trigger, virtual table or an unreviewed index is rejected.
    let mut schema=db.prepare("SELECT type,name,tbl_name,coalesce(sql,'') FROM main.sqlite_schema ORDER BY type,name LIMIT 4")?;
    let list = schema
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let actual = list
        .iter()
        .map(|(a, b, c, d)| (a.as_str(), b.as_str(), c.as_str(), d.as_str()))
        .collect::<Vec<_>>();
    if actual
        != [
            ("index", "sqlite_autoindex_customers_2", "customers", ""),
            ("table", "customers", "customers", CUSTOMERS),
            ("table", "orders", "orders", ORDERS),
        ]
    {
        return Err(Failure::Invalid.into());
    }
    if db.query_row("PRAGMA main.integrity_check(1)", [], |r| {
        r.get::<_, String>(0)
    })? != "ok"
        || db.prepare("PRAGMA main.foreign_key_check")?.exists([])?
    {
        return Err(Failure::Invalid.into());
    }
    let customer_sql =
        "SELECT customer_ref,display_name,email FROM main.customers ORDER BY customer_ref LIMIT 7";
    let customers = db
        .prepare(customer_sql)?
        .query_map([], |r| {
            Ok(FixtureCustomer {
                reference: r.get(0)?,
                display_name: r.get(1)?,
                email: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let order_sql = "SELECT order_ref,customer_ref,placed_on,total_cents FROM main.orders ORDER BY order_ref LIMIT 13";
    let orders = db
        .prepare(order_sql)?
        .query_map([], |r| {
            Ok(FixtureOrder {
                reference: r.get(0)?,
                customer_reference: r.get(1)?,
                order_date: r.get(2)?,
                total_cents: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if digest(&FixtureRows {
        customers,
        orders,
        more_customers: false,
        more_orders: false,
    })? != expected
    {
        return Err(Failure::Changed.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
