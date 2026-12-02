use super::{MysqlConnection, Params, Result, TableFailure, Target, Value};
use datastratum_core::{TRANSFER_MAX_CHUNK_BYTES, TRANSFER_MAX_CHUNK_ROWS, TransferCustomer};
use mysql_async::prelude::Queryable;
use tokio::time::timeout;

pub(super) fn marks(count: usize) -> String {
    std::iter::repeat_n("?", count)
        .collect::<Vec<_>>()
        .join(",")
}
pub(super) fn admissible(row: &TransferCustomer) -> bool {
    let decimal = row
        .credit_limit
        .strip_prefix('-')
        .unwrap_or(&row.credit_limit);
    let decimal_ok = decimal.split_once('.').is_some_and(|(whole, fraction)| {
        !whole.is_empty()
            && whole.len() <= 16
            && fraction.len() == 8
            && whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
    });
    let t = row.joined_at.as_bytes();
    let time_ok = t.len() == 26
        && &t[..4] >= b"1000".as_slice()
        && t.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            10 => *b == b' ',
            13 | 16 => *b == b':',
            19 => *b == b'.',
            _ => b.is_ascii_digit(),
        });
    decimal_ok
        && time_ok
        && valid_calendar_date(&row.joined_at)
        && row.name.len() <= 65535
        && row.email.chars().count() <= 254
        && row.notes.as_ref().is_none_or(|v| v.len() <= 65535)
        && row.phone.as_ref().is_none_or(|v| v.chars().count() <= 32)
}
// A permissive MySQL sql_mode can persist zero date parts and invalid month days.
// DATE_FORMAT preserves such values; they have no corresponding UTC instant.
fn valid_calendar_date(timestamp: &str) -> bool {
    // The caller checked the complete ASCII timestamp grammar.
    let year: u16 = timestamp[..4].parse().expect("four digits");
    let month: u8 = timestamp[5..7].parse().expect("two digits");
    let day: u8 = timestamp[8..10].parse().expect("two digits");
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return false,
    };
    (1..=days).contains(&day)
        && &timestamp[11..13] <= "23"
        && &timestamp[14..16] <= "59"
        && &timestamp[17..19] <= "59"
}
pub(super) async fn keys(
    c: &mut MysqlConnection,
    target: &Target,
    keys: &[i64],
) -> Result<Vec<TransferCustomer>> {
    if keys.len() > TRANSFER_MAX_CHUNK_ROWS {
        return Err(TableFailure::Limit.into());
    }
    if keys.is_empty() {
        return Ok(vec![]);
    }
    let filter = format!("WHERE id IN ({})", marks(keys.len()));
    fetch(
        c,
        target,
        &filter,
        keys.iter().copied().map(Value::Int).collect(),
        false,
    )
    .await
}
/// First obtain the exact canonical size for each candidate. Both statements run on the
/// same transaction read view under its metadata lock. Only the accepted keys carry text.
pub(crate) async fn fetch(
    c: &mut MysqlConnection,
    target: &Target,
    filter: &str,
    params: Vec<Value>,
    prefix: bool,
) -> Result<Vec<TransferCustomer>> {
    let table = target.qualified();
    let sizes = format!(
        "SELECT id, CAST(8+6+8*4+IF(notes IS NULL,0,8)+IF(phone IS NULL,0,8)
      +OCTET_LENGTH(name)+OCTET_LENGTH(email)+OCTET_LENGTH(CAST(credit_limit AS CHAR))+26
      +IFNULL(OCTET_LENGTH(notes),0)+IFNULL(OCTET_LENGTH(phone),0) AS UNSIGNED)
      FROM {table} {filter} ORDER BY id LIMIT {TRANSFER_MAX_CHUNK_ROWS}"
    );
    let sizes: Vec<(i64, u64)> = timeout(
        super::IO_TIMEOUT,
        c.conn.exec(sizes, Params::Positional(params)),
    )
    .await
    .map_err(|_| TableFailure::Connection)??;
    let mut used = 0;
    let mut keys = Vec::with_capacity(sizes.len());
    for (id, size) in sizes {
        if size > TRANSFER_MAX_CHUNK_BYTES as u64 {
            return Err(TableFailure::Limit.into());
        }
        if used + size > TRANSFER_MAX_CHUNK_BYTES as u64 {
            if prefix {
                break;
            }
            return Err(TableFailure::Limit.into());
        }
        used += size;
        keys.push(Value::Int(id));
    }
    if keys.is_empty() {
        return Ok(vec![]);
    }
    let query=format!("SELECT id,name,email,CAST(credit_limit AS CHAR),DATE_FORMAT(joined_at,'%Y-%m-%d %H:%i:%s.%f'),notes,phone
       FROM {table} WHERE id IN ({}) ORDER BY id",marks(keys.len()));
    type WireRow = (
        i64,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let count = keys.len();
    let native: Vec<WireRow> = timeout(
        super::IO_TIMEOUT,
        c.conn.exec(query, Params::Positional(keys)),
    )
    .await
    .map_err(|_| TableFailure::Connection)??;
    if native.len() != count {
        return Err(TableFailure::Changed.into());
    }
    native
        .into_iter()
        .map(|(id, name, email, credit_limit, joined_at, notes, phone)| {
            let row = TransferCustomer {
                id,
                name,
                email,
                credit_limit,
                joined_at: joined_at.ok_or(TableFailure::Invalid)?,
                notes,
                phone,
            };
            if !admissible(&row) {
                return Err(TableFailure::Invalid.into());
            }
            Ok(row)
        })
        .collect()
}
