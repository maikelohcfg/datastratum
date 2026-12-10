use super::{
    Res, TableFailure, quoted,
    schema::{Field, Kind, Shape},
};
use datastratum_core::Value;
use mysql_async::{Conn, Params, Value as Wire, prelude::Queryable};

pub(super) const ROWS: usize = 25;
pub(super) const CELL_BYTES: usize = 16 * 1024;
pub(super) const PAGE_BYTES: usize = 512 * 1024;

#[derive(Copy, Clone)]
pub(super) enum Lookup {
    Conflict,
    Committed,
    Validate,
    Verify,
}
pub(super) enum Read<'a> {
    Page(Option<&'a Value>),
    One(&'a Value, Lookup),
}
pub(super) struct Data {
    pub values: Vec<Vec<Option<Value>>>,
    pub next: Option<Value>,
}

pub(super) fn parameter(v: &Value) -> Res<Wire> {
    Ok(match v {
        Value::Null => Wire::NULL,
        Value::Bool(value) => Wire::UInt(u64::from(*value)),
        Value::Int64(n) => Wire::Int(n.parse().map_err(|_| TableFailure::Invalid)?),
        Value::UInt64(n) => Wire::UInt(n.parse().map_err(|_| TableFailure::Invalid)?),
        Value::Bytes(v) => Wire::Bytes(v.clone()),
        Value::Temporal(s) => {
            Wire::Bytes(s.strip_suffix("+00:00").unwrap_or(s).as_bytes().to_owned())
        }
        Value::Decimal(s) | Value::Text(s) | Value::Json(s) | Value::Uuid(s) => {
            Wire::Bytes(s.as_bytes().to_owned())
        }
        _ => return Err(TableFailure::Invalid.into()),
    })
}
pub(super) fn expression(f: &Field) -> String {
    expression_with_limit(f, CELL_BYTES)
}
pub(super) fn expression_with_limit(f: &Field, max_bytes: usize) -> String {
    if f.kind == Kind::Unsupported {
        return "NULL".into();
    }
    let id = quoted(&f.name);
    let bytes = if f.kind == Kind::Uuid {
        format!("CAST(CAST({id} AS CHAR CHARACTER SET ascii) AS BINARY)")
    } else {
        format!("CAST({id} AS BINARY)")
    };
    // The marker distinguishes an oversized cell from NULL and from an empty byte sequence.
    format!(
        "CASE WHEN {id} IS NULL THEN NULL WHEN OCTET_LENGTH({bytes})>{max_bytes} THEN X'00' ELSE CONCAT(X'01',{bytes}) END"
    )
}
pub(super) fn decode(value: Wire, f: &Field) -> Res<Option<Value>> {
    if f.kind == Kind::Unsupported {
        return Ok(None);
    }
    let bytes = match value {
        Wire::NULL => return Ok(Some(Value::Null)),
        Wire::Bytes(b) => b,
        _ => return Err(TableFailure::Changed.into()),
    };
    if bytes == [0] {
        return Ok(None);
    }
    let data = bytes.strip_prefix(&[1]).ok_or(TableFailure::Changed)?;
    if data.len() > CELL_BYTES {
        return Err(TableFailure::Limit.into());
    }
    let text = || {
        std::str::from_utf8(data)
            .map(str::to_owned)
            .map_err(|_| TableFailure::Changed)
    };
    Ok(Some(match f.kind {
        Kind::Bytes => Value::Bytes(data.to_owned()),
        Kind::Text | Kind::Enum(_) => Value::Text(text()?),
        Kind::Uuid => Value::Uuid(
            uuid::Uuid::parse_str(&text()?)
                .map_err(|_| TableFailure::Changed)?
                .to_string(),
        ),
        Kind::Json => Value::Json(text()?),
        Kind::Boolean => Value::Bool(match data {
            [0] => false,
            [1] => true,
            _ => return Err(TableFailure::Changed.into()),
        }),
        Kind::Signed => Value::Int64(text()?),
        Kind::Unsigned => Value::UInt64(text()?),
        Kind::Decimal(..) => Value::Decimal(text()?),
        Kind::DateTime(_) | Kind::Date | Kind::Time(_) => Value::Temporal(text()?),
        Kind::Timestamp(_) => Value::Temporal(format!("{}+00:00", text()?)),
        Kind::Unsupported => return Ok(None),
    }))
}
pub(super) async fn rows(conn: &mut Conn, shape: &Shape, read: Read<'_>) -> Res<Data> {
    let (marker, after, one) = match read {
        Read::Page(after) => ("datastratum_table_rows", after, false),
        Read::One(key, verify) => (
            match verify {
                Lookup::Conflict => "datastratum_table_conflict",
                Lookup::Committed => "datastratum_table_committed",
                Lookup::Validate => "datastratum_table_validate",
                Lookup::Verify => "datastratum_table_verify",
            },
            Some(key),
            true,
        ),
    };
    let fields = shape
        .fields
        .iter()
        .map(expression)
        .collect::<Vec<_>>()
        .join(", ");
    let mut sql = format!("SELECT /* {marker} */ {fields} FROM {}", shape.qualified());
    let mut params = Params::Empty;
    if let Some(val) = after {
        let key = shape.key.ok_or(TableFailure::Invalid)?;
        let field = &shape.fields[key];
        if !matches!(
            (&field.kind, val),
            (Kind::Unsigned, Value::UInt64(_)) | (Kind::Signed, Value::Int64(_))
        ) {
            return Err(TableFailure::Invalid.into());
        }
        let op = if one { "=" } else { ">" };
        sql.push_str(&format!(
            " WHERE {} {op} {}",
            quoted(&field.name),
            field.kind.bound()
        ));
        params = Params::Positional(vec![parameter(val)?]);
    }
    if let Some(key) = shape.key {
        sql.push_str(&format!(" ORDER BY {}", quoted(&shape.fields[key].name)))
    }
    sql.push_str(if one { " LIMIT 2" } else { " LIMIT 26" });
    let mut reply = conn.exec_iter(sql, params).await?;
    let mut values = Vec::new();
    let mut bytes = 2;
    let mut limited = false;
    while let Some(row) = reply.next().await? {
        if limited {
            continue;
        }
        if values.len() == ROWS {
            limited = true;
            continue;
        }
        if row.len() != shape.fields.len() {
            return Err(TableFailure::Changed.into());
        }
        let decoded = row
            .unwrap()
            .into_iter()
            .zip(&shape.fields)
            .map(|(cell, field)| decode(cell, field))
            .collect::<Res<Vec<_>>>()?;
        let size = serde_json::to_vec(&decoded)
            .map_err(|_| TableFailure::Limit)?
            .len()
            + 1;
        if size + bytes > PAGE_BYTES {
            if values.is_empty() {
                return Err(TableFailure::Limit.into());
            }
            limited = true;
            continue;
        }
        bytes += size;
        values.push(decoded);
    }
    reply.drop_result().await?;
    if one && values.len() > 1 {
        return Err(TableFailure::Changed.into());
    }
    let next = if limited {
        shape
            .key
            .and_then(|k| values.last().and_then(|r| r[k].clone()))
    } else {
        None
    };
    Ok(Data { values, next })
}
