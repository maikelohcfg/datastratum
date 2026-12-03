//! Typed column definitions and the reviewed `CREATE TABLE` statement for a new table.
//!
//! Every identifier is quoted here and every default is parsed for its column type, so
//! the WebView supplies names, choices and literal text but never SQL.
use super::*;
use datastratum_core::{
    DesignerColumnDraft, DesignerDefault, DesignerIdentity, DesignerKey, DesignerTableDraft,
};

pub(super) const MAX_COLUMNS: usize = 64;
const MAX_KEYS: usize = 16;
const MAX_KEY_COLUMNS: usize = 32;
const MAX_LITERAL: usize = 4096;
/// All default literals of one table together, so its definition stays inside the catalog
/// read limits that verification applies afterwards.
const MAX_LITERALS: usize = 64 * 1024;
const MAX_COMMENT: usize = 1024;
const MAX_CHARACTERS: u32 = 10_485_760;
pub(super) const SYSTEM_COLUMNS: [&str; 6] = ["tableoid", "xmin", "xmax", "cmin", "cmax", "ctid"];

fn invalid(message: &str) -> MigrationError {
    error(Failure::Limit, message, None)
}

/// The canonical PostgreSQL type text, exactly as `format_type` reports it afterwards.
pub(super) fn type_sql(
    kind: DesignerType,
    length: Option<u32>,
    precision: Option<u32>,
    scale: Option<u32>,
) -> Result<String> {
    use DesignerType as T;
    let plain = |name: &str| {
        if length.is_some() || precision.is_some() || scale.is_some() {
            return Err(invalid(
                "This PostgreSQL type takes no length, precision or scale.",
            ));
        }
        Ok(name.to_owned())
    };
    match kind {
        T::Text => plain("text"),
        T::Bigint => plain("bigint"),
        T::Integer => plain("integer"),
        T::Smallint => plain("smallint"),
        T::Boolean => plain("boolean"),
        T::Real => plain("real"),
        T::DoublePrecision => plain("double precision"),
        T::Date => plain("date"),
        T::Time => plain("time without time zone"),
        T::Timestamp => plain("timestamp without time zone"),
        T::Timestamptz => plain("timestamp with time zone"),
        T::Uuid => plain("uuid"),
        T::Json => plain("json"),
        T::Jsonb => plain("jsonb"),
        T::Bytea => plain("bytea"),
        T::Numeric => {
            if length.is_some() {
                return Err(invalid(
                    "numeric takes a precision and scale, not a length.",
                ));
            }
            match (precision, scale) {
                (None, None) => Ok("numeric".into()),
                (Some(p), s) if (1..=1000).contains(&p) && s.unwrap_or(0) <= p => {
                    Ok(format!("numeric({p},{})", s.unwrap_or(0)))
                }
                _ => Err(invalid(
                    "Enter a numeric precision of 1–1000 and a scale from 0 to the precision.",
                )),
            }
        }
        T::Varchar | T::Char => {
            if precision.is_some() || scale.is_some() {
                return Err(invalid("Character types take a length only."));
            }
            match (kind, length) {
                (T::Varchar, None) => Ok("character varying".into()),
                (T::Char, None) => Ok("character(1)".into()),
                (_, Some(n)) if (1..=MAX_CHARACTERS).contains(&n) => Ok(format!(
                    "{}({n})",
                    if kind == T::Varchar {
                        "character varying"
                    } else {
                        "character"
                    }
                )),
                _ => Err(invalid("Enter a character length of 1–10485760.")),
            }
        }
    }
}

/// Quote arbitrary text as one string constant, independent of
/// `standard_conforming_strings`.
fn text_literal(value: &str) -> String {
    let doubled = value.replace('\'', "''");
    if value.contains('\\') {
        format!("E'{}'", doubled.replace('\\', "\\\\"))
    } else {
        format!("'{doubled}'")
    }
}

fn temporal(value: &str, date: bool, time: bool, zone: bool) -> bool {
    let bytes = value.as_bytes();
    let digits = |from: usize, len: usize| {
        bytes.len() >= from + len && bytes[from..from + len].iter().all(u8::is_ascii_digit)
    };
    let number =
        |from: usize, len: usize| value[from..from + len].parse::<u32>().unwrap_or(u32::MAX);
    let mut at = 0;
    if date {
        let shaped = digits(0, 4)
            && bytes.get(4) == Some(&b'-')
            && digits(5, 2)
            && bytes.get(7) == Some(&b'-')
            && digits(8, 2);
        if !shaped {
            return false;
        }
        // PostgreSQL has no year zero and refuses a day the month does not have.
        let (year, month, day) = (number(0, 4), number(5, 2), number(8, 2));
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => 0,
        };
        if year == 0 || !(1..=days).contains(&day) {
            return false;
        }
        at = 10;
        if !time {
            return bytes.len() == at;
        }
        if !matches!(bytes.get(at), Some(b' ' | b'T')) {
            return false;
        }
        at += 1;
    }
    if !(digits(at, 2) && bytes.get(at + 2) == Some(&b':') && digits(at + 3, 2))
        || number(at, 2) > 23
        || number(at + 3, 2) > 59
    {
        return false;
    }
    at += 5;
    if bytes.get(at) == Some(&b':') {
        if !digits(at + 1, 2) || number(at + 1, 2) > 59 {
            return false;
        }
        at += 3;
        if bytes.get(at) == Some(&b'.') {
            let fraction = bytes[at + 1..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            if !(1..=6).contains(&fraction) {
                return false;
            }
            at += 1 + fraction;
        }
    }
    if zone {
        // The writer's session runs in UTC. A value without an offset would be stored as
        // a UTC instant the operator never typed, so the offset is part of the literal.
        match bytes.get(at) {
            Some(b'Z') => at += 1,
            Some(b'+' | b'-') => {
                if !digits(at + 1, 2) || number(at + 1, 2) > 15 {
                    return false;
                }
                at += 3;
                if bytes.get(at) == Some(&b':') {
                    if !digits(at + 1, 2) || number(at + 1, 2) > 59 {
                        return false;
                    }
                    at += 3;
                }
            }
            _ => return false,
        }
    }
    at == bytes.len()
}

/// The declared `(n)` or `(p,s)` of a canonical type name such as `numeric(12,2)`.
fn declared(native: &str) -> Option<(usize, usize)> {
    let (_, bounds) = native.strip_suffix(')')?.split_once('(')?;
    let (first, second) = bounds.split_once(',').unwrap_or((bounds, "0"));
    Some((first.parse().ok()?, second.parse().ok()?))
}

fn literal(kind: DesignerType, native: &str, value: &str) -> Result<String> {
    use DesignerType as T;
    if value.len() > MAX_LITERAL || value.contains('\0') {
        return Err(invalid(
            "A default literal can hold at most 4096 bytes and no NUL character.",
        ));
    }
    let trimmed = value.trim();
    let refused = |what: &str| invalid(&format!("Enter {what} for this column's default."));
    let cast = |text: &str| format!("{}::{native}", text_literal(text));
    Ok(match kind {
        // PostgreSQL would accept a longer default and then refuse every insert that uses it.
        T::Varchar | T::Char
            if declared(native).is_some_and(|(n, _)| value.chars().count() > n) =>
        {
            return Err(refused("text no longer than the column's length"));
        }
        T::Text | T::Varchar | T::Char => text_literal(value),
        T::Smallint => trimmed
            .parse::<i16>()
            .map_err(|_| refused("a whole number from -32768 to 32767"))?
            .to_string(),
        T::Integer => trimmed
            .parse::<i32>()
            .map_err(|_| refused("a whole number that fits integer"))?
            .to_string(),
        T::Bigint => trimmed
            .parse::<i64>()
            .map_err(|_| refused("a whole number that fits bigint"))?
            .to_string(),
        T::Numeric => {
            let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
            let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
            if whole.is_empty()
                || fraction.is_empty()
                || !whole
                    .bytes()
                    .chain(fraction.bytes())
                    .all(|b| b.is_ascii_digit())
                || trimmed.len() > 1100
            {
                return Err(refused("a decimal number such as 12.50"));
            }
            // A default outside the declared precision fails only when a row uses it, and
            // extra fraction digits would be rounded to a value nobody reviewed.
            if let Some((precision, scale)) = declared(native)
                && (whole.trim_start_matches('0').len() > precision - scale
                    || fraction.trim_end_matches('0').len() > scale)
            {
                return Err(refused(
                    "a number that fits the column's precision and scale",
                ));
            }
            trimmed.to_owned()
        }
        T::Real | T::DoublePrecision => {
            // PostgreSQL refuses a value that overflows the type or underflows to zero.
            let stored = if kind == T::Real {
                trimmed.parse::<f32>().map(f64::from)
            } else {
                trimmed.parse::<f64>()
            };
            let mantissa = trimmed.split(['e', 'E']).next().unwrap_or_default();
            let zero = !mantissa.bytes().any(|b| (b'1'..=b'9').contains(&b));
            if !stored.is_ok_and(|v| v.is_finite() && (v != 0.0 || zero))
                || !trimmed
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'))
            {
                return Err(refused("a finite number this type can store"));
            }
            cast(trimmed)
        }
        T::Boolean => match trimmed.to_ascii_lowercase().as_str() {
            "true" => "true".into(),
            "false" => "false".into(),
            _ => return Err(refused("true or false")),
        },
        T::Date if temporal(trimmed, true, false, false) => cast(trimmed),
        T::Date => return Err(refused("a date as YYYY-MM-DD")),
        T::Time if temporal(trimmed, false, true, false) => cast(trimmed),
        T::Time => return Err(refused("a time as HH:MM or HH:MM:SS")),
        T::Timestamp if temporal(trimmed, true, true, false) => cast(trimmed),
        T::Timestamp => return Err(refused("a timestamp as YYYY-MM-DD HH:MM:SS")),
        T::Timestamptz if temporal(trimmed, true, true, true) => cast(trimmed),
        T::Timestamptz => {
            return Err(refused(
                "a timestamp as YYYY-MM-DD HH:MM:SS followed by Z or a ±HH:MM offset",
            ));
        }
        T::Uuid => cast(
            &uuid::Uuid::try_parse(trimmed)
                .map_err(|_| refused("a UUID"))?
                .hyphenated()
                .to_string(),
        ),
        T::Json | T::Jsonb => {
            serde_json::from_str::<serde::de::IgnoredAny>(value)
                .map_err(|_| refused("valid JSON"))?;
            // jsonb stores text as PostgreSQL text, which cannot hold U+0000.
            if kind == T::Jsonb && escapes_nul(value) {
                return Err(refused("JSON without the \\u0000 character"));
            }
            cast(value)
        }
        T::Bytea => {
            if !trimmed.len().is_multiple_of(2) || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(refused("an even number of hexadecimal digits"));
            }
            format!("decode('{}','hex')", trimmed.to_ascii_lowercase())
        }
    })
}

/// Whether valid JSON text spells U+0000, which only the `\u0000` escape can do. A
/// backslash in valid JSON always starts an escape inside a string.
fn escapes_nul(json: &str) -> bool {
    let bytes = json.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
        } else if bytes.get(at + 1..at + 6) == Some(b"u0000") {
            return true;
        } else {
            at += 2;
        }
    }
    false
}

/// The reviewed default expression, or `None` when PostgreSQL stores no default.
pub(super) fn default_sql(
    kind: DesignerType,
    native: &str,
    default: &DesignerDefault,
) -> Result<String> {
    use DesignerType as T;
    let mismatch = || invalid("That default expression does not apply to this column type.");
    match default {
        DesignerDefault::Null => Ok("NULL".into()),
        DesignerDefault::Now if matches!(kind, T::Timestamp | T::Timestamptz) => Ok("now()".into()),
        DesignerDefault::CurrentDate if kind == T::Date => Ok("CURRENT_DATE".into()),
        DesignerDefault::RandomUuid if kind == T::Uuid => Ok("gen_random_uuid()".into()),
        DesignerDefault::Literal(value) => literal(kind, native, value),
        _ => Err(mismatch()),
    }
}

/// PostgreSQL keeps no catalog default for an explicit `DEFAULT NULL`.
pub(super) fn stores_default(default: Option<&DesignerDefault>) -> bool {
    default.is_some_and(|d| *d != DesignerDefault::Null)
}

pub(super) struct Column {
    pub name: String,
    pub native: String,
    pub not_null: bool,
    pub has_default: bool,
    pub identity: &'static str,
    sql: String,
}

pub(super) struct Constraint {
    pub name: String,
    pub primary: bool,
    pub columns: Vec<String>,
}

/// A validated new table: what will be created and what the catalog must show afterwards.
pub(super) struct Layout {
    pub columns: Vec<Column>,
    pub constraints: Vec<Constraint>,
    pub comment: Option<String>,
}

fn column(draft: &DesignerColumnDraft, in_key: bool, max: u32) -> Result<Column> {
    validate(&draft.name, max)?;
    if SYSTEM_COLUMNS.contains(&draft.name.as_str()) {
        return Err(invalid(
            "PostgreSQL reserves that name for a system column. Choose another column name.",
        ));
    }
    let native = type_sql(draft.data_type, draft.length, draft.precision, draft.scale)?;
    let mut sql = format!("{} {native}", quote(&draft.name));
    let mut identity = "";
    if let Some(kind) = draft.identity {
        if !matches!(
            draft.data_type,
            DesignerType::Smallint | DesignerType::Integer | DesignerType::Bigint
        ) {
            return Err(invalid(
                "Only smallint, integer and bigint columns can be identity columns.",
            ));
        }
        if draft.default.is_some() {
            return Err(invalid(
                "An identity column generates its own values and cannot also have a default.",
            ));
        }
        if draft.nullable {
            return Err(invalid("An identity column is always NOT NULL."));
        }
        identity = match kind {
            DesignerIdentity::Always => "a",
            DesignerIdentity::ByDefault => "d",
        };
        sql.push_str(match kind {
            DesignerIdentity::Always => " GENERATED ALWAYS AS IDENTITY",
            DesignerIdentity::ByDefault => " GENERATED BY DEFAULT AS IDENTITY",
        });
    }
    let not_null = !draft.nullable || in_key;
    if let Some(default) = &draft.default {
        if not_null && *default == DesignerDefault::Null {
            return Err(invalid("A NOT NULL column cannot default to NULL."));
        }
        sql.push_str(" DEFAULT ");
        sql.push_str(&default_sql(draft.data_type, &native, default)?);
    }
    if not_null {
        sql.push_str(" NOT NULL");
    }
    Ok(Column {
        name: draft.name.clone(),
        native,
        not_null,
        has_default: stores_default(draft.default.as_ref()),
        identity,
        sql,
    })
}

fn key(
    table: &str,
    key: &DesignerKey,
    primary: bool,
    columns: &[DesignerColumnDraft],
    max: u32,
) -> Result<Constraint> {
    if key.columns.is_empty() || key.columns.len() > MAX_KEY_COLUMNS {
        return Err(invalid("A key needs 1–32 columns."));
    }
    for (index, name) in key.columns.iter().enumerate() {
        let Some(column) = columns.iter().find(|c| c.name == *name) else {
            return Err(invalid("A key names a column this table does not have."));
        };
        if column.data_type == DesignerType::Json {
            return Err(invalid(
                "A json column cannot be part of a key because json has no equality operator. Use jsonb.",
            ));
        }
        if key.columns[..index].contains(name) {
            return Err(invalid("A key lists the same column twice."));
        }
    }
    let name = key.name.clone().unwrap_or_else(|| {
        if primary {
            format!("{table}_pkey")
        } else {
            format!("{table}_{}_key", key.columns.join("_"))
        }
    });
    if name.len() > max as usize {
        return Err(invalid(&format!(
            "The generated constraint name exceeds {max} bytes. Shorten the table or column names."
        )));
    }
    validate(&name, max)?;
    Ok(Constraint {
        name,
        primary,
        columns: key.columns.clone(),
    })
}

pub(super) fn layout(base: &Baseline, draft: &DesignerTableDraft) -> Result<Layout> {
    let max = base.max_identifier_bytes;
    for name in [&base.schema, &base.table] {
        validate(name, max)?;
    }
    if draft.columns.is_empty() || draft.columns.len() > MAX_COLUMNS {
        return Err(invalid("A new table needs 1–64 columns."));
    }
    if draft.uniques.len() > MAX_KEYS {
        return Err(invalid(
            "A new table can have at most 16 unique constraints.",
        ));
    }
    let mut constraints = Vec::new();
    if let Some(primary) = &draft.primary_key {
        constraints.push(key(&base.table, primary, true, &draft.columns, max)?);
    }
    for unique in &draft.uniques {
        constraints.push(key(&base.table, unique, false, &draft.columns, max)?);
    }
    let literals: usize = draft
        .columns
        .iter()
        .map(|c| match &c.default {
            Some(DesignerDefault::Literal(value)) => value.len(),
            _ => 0,
        })
        .sum();
    if literals > MAX_LITERALS {
        return Err(invalid(
            "The default values of one table can hold at most 65536 bytes together.",
        ));
    }
    // An identity column owns a sequence PostgreSQL names after the table and column.
    let sequences: Vec<String> = draft
        .columns
        .iter()
        .filter(|c| c.identity.is_some())
        .map(|c| format!("{}_{}_seq", base.table, c.name))
        .collect();
    for (index, constraint) in constraints.iter().enumerate() {
        if sequences.contains(&constraint.name) {
            return Err(invalid(
                "A key has the name PostgreSQL gives an identity column's sequence. Choose another key name.",
            ));
        }
        if constraint.name == base.table
            || constraints[..index]
                .iter()
                .any(|c| c.name == constraint.name)
        {
            return Err(collision());
        }
        let mut sorted = constraint.columns.clone();
        sorted.sort();
        if constraints[..index].iter().any(|c| {
            let mut other = c.columns.clone();
            other.sort();
            other == sorted
        }) {
            return Err(invalid("Two keys cover the same columns."));
        }
    }
    let mut columns = Vec::new();
    for (index, draft_column) in draft.columns.iter().enumerate() {
        if draft.columns[..index]
            .iter()
            .any(|c| c.name == draft_column.name)
        {
            return Err(duplicate());
        }
        let in_primary = draft
            .primary_key
            .as_ref()
            .is_some_and(|k| k.columns.contains(&draft_column.name));
        columns.push(column(draft_column, in_primary, max)?);
    }
    let comment = match draft.comment.as_deref() {
        None | Some("") => None,
        Some(text) if text.len() <= MAX_COMMENT && !text.contains('\0') => Some(text.to_owned()),
        Some(_) => {
            return Err(invalid(
                "A table comment can hold at most 1024 bytes and no NUL character.",
            ));
        }
    };
    Ok(Layout {
        columns,
        constraints,
        comment,
    })
}

pub(super) fn statements(base: &Baseline, layout: &Layout) -> Vec<String> {
    let table = qualified(&base.schema, &base.table);
    let mut lines: Vec<String> = layout.columns.iter().map(|c| c.sql.clone()).collect();
    for constraint in &layout.constraints {
        lines.push(format!(
            "CONSTRAINT {} {} ({})",
            quote(&constraint.name),
            if constraint.primary {
                "PRIMARY KEY"
            } else {
                "UNIQUE"
            },
            constraint
                .columns
                .iter()
                .map(|c| quote(c))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let mut sql = vec![format!(
        "CREATE TABLE {table} (\n  {}\n);",
        lines.join(",\n  ")
    )];
    if let Some(comment) = &layout.comment {
        sql.push(format!(
            "COMMENT ON TABLE {table} IS {};",
            text_literal(comment)
        ));
    }
    sql
}

#[cfg(test)]
mod tests {
    use super::*;
    use DesignerType as T;

    fn vacant() -> Baseline {
        Baseline {
            database: "fixture_db".into(),
            schema: "app".into(),
            table: "Order \"items\"".into(),
            login: "owner".into(),
            role: "owner".into(),
            server: "local socket".into(),
            server_start: String::new(),
            cluster: None,
            server_version: "16.16".into(),
            database_oid: 1,
            schema_oid: 2,
            table_oid: 0,
            login_oid: 3,
            role_oid: 3,
            max_identifier_bytes: 63,
            can_alter: true,
            columns: Vec::new(),
            definitions: Vec::new(),
            fingerprint: ABSENT.into(),
        }
    }
    fn col(name: &str, data_type: DesignerType) -> DesignerColumnDraft {
        DesignerColumnDraft {
            name: name.into(),
            data_type,
            length: None,
            precision: None,
            scale: None,
            nullable: true,
            default: None,
            identity: None,
        }
    }
    fn table(columns: Vec<DesignerColumnDraft>) -> DesignerTableDraft {
        DesignerTableDraft {
            columns,
            primary_key: None,
            uniques: Vec::new(),
            comment: None,
        }
    }
    fn sql(draft: &DesignerTableDraft) -> Result<Vec<String>> {
        let base = vacant();
        Ok(statements(&base, &layout(&base, draft)?))
    }

    #[test]
    fn every_type_renders_its_canonical_name() {
        let cases = [
            (T::Smallint, None, None, None, "smallint"),
            (T::Integer, None, None, None, "integer"),
            (T::Bigint, None, None, None, "bigint"),
            (T::Numeric, None, None, None, "numeric"),
            (T::Numeric, None, Some(12), Some(2), "numeric(12,2)"),
            (T::Numeric, None, Some(5), None, "numeric(5,0)"),
            (T::Real, None, None, None, "real"),
            (T::DoublePrecision, None, None, None, "double precision"),
            (T::Boolean, None, None, None, "boolean"),
            (T::Text, None, None, None, "text"),
            (T::Varchar, None, None, None, "character varying"),
            (T::Varchar, Some(80), None, None, "character varying(80)"),
            (T::Char, None, None, None, "character(1)"),
            (T::Char, Some(3), None, None, "character(3)"),
            (T::Date, None, None, None, "date"),
            (T::Time, None, None, None, "time without time zone"),
            (
                T::Timestamp,
                None,
                None,
                None,
                "timestamp without time zone",
            ),
            (T::Timestamptz, None, None, None, "timestamp with time zone"),
            (T::Uuid, None, None, None, "uuid"),
            (T::Json, None, None, None, "json"),
            (T::Jsonb, None, None, None, "jsonb"),
            (T::Bytea, None, None, None, "bytea"),
        ];
        for (kind, length, precision, scale, expected) in cases {
            assert_eq!(type_sql(kind, length, precision, scale).unwrap(), expected);
        }
    }

    #[test]
    fn type_parameters_are_refused_where_they_do_not_apply() {
        assert!(type_sql(T::Text, Some(5), None, None).is_err());
        assert!(type_sql(T::Integer, None, Some(5), None).is_err());
        assert!(type_sql(T::Numeric, Some(5), None, None).is_err());
        assert!(type_sql(T::Numeric, None, None, Some(2)).is_err());
        assert!(type_sql(T::Numeric, None, Some(4), Some(5)).is_err());
        assert!(type_sql(T::Numeric, None, Some(0), None).is_err());
        assert!(type_sql(T::Numeric, None, Some(1001), None).is_err());
        assert!(type_sql(T::Varchar, Some(0), None, None).is_err());
        assert!(type_sql(T::Char, Some(MAX_CHARACTERS + 1), None, None).is_err());
        assert!(type_sql(T::Varchar, None, Some(3), None).is_err());
    }

    #[test]
    fn a_table_with_keys_and_a_comment_is_rendered_with_quoted_identifiers() {
        let mut id = col("id", T::Bigint);
        id.nullable = false;
        id.identity = Some(DesignerIdentity::Always);
        let mut name = col("display \"name\"", T::Varchar);
        name.length = Some(80);
        name.nullable = false;
        name.default = Some(DesignerDefault::Literal("it's \\ new".into()));
        let mut created = col("created", T::Timestamptz);
        created.default = Some(DesignerDefault::Now);
        let mut draft = table(vec![id, name, created, col("region", T::Char)]);
        draft.primary_key = Some(DesignerKey {
            name: None,
            columns: vec!["id".into()],
        });
        draft.uniques = vec![DesignerKey {
            name: Some("one name per region".into()),
            columns: vec!["region".into(), "display \"name\"".into()],
        }];
        draft.comment = Some("Customer's items".into());
        assert_eq!(
            sql(&draft).unwrap(),
            vec![
                "CREATE TABLE \"app\".\"Order \"\"items\"\"\" (\n  \"id\" bigint GENERATED ALWAYS AS IDENTITY NOT NULL,\n  \"display \"\"name\"\"\" character varying(80) DEFAULT E'it''s \\\\ new' NOT NULL,\n  \"created\" timestamp with time zone DEFAULT now(),\n  \"region\" character(1),\n  CONSTRAINT \"Order \"\"items\"\"_pkey\" PRIMARY KEY (\"id\"),\n  CONSTRAINT \"one name per region\" UNIQUE (\"region\", \"display \"\"name\"\"\")\n);".to_owned(),
                "COMMENT ON TABLE \"app\".\"Order \"\"items\"\"\" IS 'Customer''s items';".to_owned(),
            ]
        );
    }

    #[test]
    fn primary_key_columns_become_not_null() {
        let mut draft = table(vec![col("a", T::Integer), col("b", T::Text)]);
        draft.primary_key = Some(DesignerKey {
            name: Some("pk".into()),
            columns: vec!["b".into(), "a".into()],
        });
        let base = vacant();
        let layout = layout(&base, &draft).unwrap();
        assert!(layout.columns.iter().all(|c| c.not_null));
        assert_eq!(layout.constraints[0].columns, ["b", "a"]);
    }

    #[test]
    fn typed_default_literals_are_parsed_and_quoted() {
        let cases = [
            (T::Smallint, " -12 ", "-12"),
            (T::Bigint, "9223372036854775807", "9223372036854775807"),
            (T::Numeric, "-12.50", "-12.50"),
            (T::DoublePrecision, "1.5e3", "'1.5e3'::double precision"),
            (T::Boolean, "TRUE", "true"),
            (T::Text, "a'b", "'a''b'"),
            (T::Date, "2026-12-03", "'2026-12-03'::date"),
            (T::Time, "09:30", "'09:30'::time without time zone"),
            (
                T::Timestamp,
                "2026-12-03 09:30:00.250",
                "'2026-12-03 09:30:00.250'::timestamp without time zone",
            ),
            (
                T::Timestamptz,
                "2026-12-03T09:30:00+02:00",
                "'2026-12-03T09:30:00+02:00'::timestamp with time zone",
            ),
            (
                T::Uuid,
                "6F1B6F2A-0000-4000-8000-000000000001",
                "'6f1b6f2a-0000-4000-8000-000000000001'::uuid",
            ),
            (T::Date, "2028-02-29", "'2028-02-29'::date"),
            (T::Real, "0.0e0", "'0.0e0'::real"),
            (T::Real, "1e-45", "'1e-45'::real"),
            (
                T::Timestamptz,
                "2026-12-03 09:30Z",
                "'2026-12-03 09:30Z'::timestamp with time zone",
            ),
            (T::Json, "\"\\u0000\"", "E'\"\\\\u0000\"'::json"),
            // A number PostgreSQL's jsonb can hold and a 64-bit float cannot.
            (T::Jsonb, "1e400", "'1e400'::jsonb"),
            // An escaped backslash before `u0000` is not the NUL escape.
            (T::Jsonb, "\"\\\\u0000\"", "E'\"\\\\\\\\u0000\"'::jsonb"),
            (T::Jsonb, "{\"a\": [1, 'x']}", ""),
            (T::Jsonb, "{\"a\":\"it's\"}", "'{\"a\":\"it''s\"}'::jsonb"),
            (T::Bytea, "00FFab", "decode('00ffab','hex')"),
        ];
        for (kind, input, expected) in cases {
            let native = type_sql(kind, None, None, None).unwrap();
            let result = default_sql(kind, &native, &DesignerDefault::Literal(input.into()));
            if expected.is_empty() {
                assert!(result.is_err(), "{input}");
            } else {
                assert_eq!(result.unwrap(), expected);
            }
        }
    }

    #[test]
    fn untyped_or_unsafe_defaults_are_refused() {
        let refuse = |kind, default: DesignerDefault| {
            let native = type_sql(kind, None, None, None).unwrap();
            assert!(default_sql(kind, &native, &default).is_err(), "{default:?}");
        };
        let text = |v: &str| DesignerDefault::Literal(v.into());
        refuse(T::Integer, text("1; DROP TABLE x"));
        refuse(T::Integer, text("2147483648"));
        refuse(T::Smallint, text("40000"));
        refuse(T::Numeric, text("1e5"));
        let bounded = |kind, length, precision, scale, value: &str| {
            let native = type_sql(kind, length, precision, scale).unwrap();
            default_sql(kind, &native, &text(value))
        };
        assert!(bounded(T::Numeric, None, Some(3), Some(1), "12345.6").is_err());
        assert!(bounded(T::Numeric, None, Some(3), Some(1), "1.25").is_err());
        assert_eq!(
            bounded(T::Numeric, None, Some(3), Some(1), "-012.50").unwrap(),
            "-012.50"
        );
        assert!(bounded(T::Numeric, None, Some(2), None, "0.5").is_err());
        assert!(bounded(T::Varchar, Some(3), None, None, "four").is_err());
        assert_eq!(
            bounded(T::Varchar, Some(3), None, None, "añb").unwrap(),
            "'añb'"
        );
        assert!(bounded(T::Char, None, None, None, "ab").is_err());
        refuse(T::Numeric, text("."));
        refuse(T::Real, text("NaN"));
        refuse(T::DoublePrecision, text("infinity"));
        refuse(T::Boolean, text("yes"));
        refuse(T::Date, text("2026-13-01"));
        // PostgreSQL would refuse each of these only when the statement runs.
        refuse(T::Date, text("2026-02-30"));
        refuse(T::Date, text("2027-02-29"));
        refuse(T::Date, text("0000-01-01"));
        refuse(T::Real, text("1e39"));
        refuse(T::DoublePrecision, text("1e-400"));
        refuse(T::DoublePrecision, text("1e400"));
        refuse(T::Jsonb, text("\"\\u0000\""));
        refuse(T::Jsonb, text("{\"k\\u0000\": 1}"));
        // An offset is part of a timestamp with time zone: the writer's session is in UTC.
        refuse(T::Timestamptz, text("2026-12-03 09:30"));
        refuse(T::Timestamptz, text("2026-12-03 09:30:00"));
        refuse(T::Date, text("2026-12-03'::date; --"));
        refuse(T::Time, text("25:00"));
        refuse(T::Timestamp, text("2026-12-03"));
        refuse(T::Timestamp, text("2026-12-03 09:30:00+02"));
        refuse(T::Uuid, text("not-a-uuid"));
        refuse(T::Json, text("{"));
        refuse(T::Bytea, text("abc"));
        refuse(T::Bytea, text("zz"));
        refuse(T::Text, text("a\0b"));
        refuse(T::Text, DesignerDefault::Now);
        refuse(T::Timestamp, DesignerDefault::CurrentDate);
        refuse(T::Text, DesignerDefault::RandomUuid);
        refuse(T::Text, text(&"x".repeat(MAX_LITERAL + 1)));
    }

    #[test]
    fn invalid_tables_are_refused() {
        let refused = |draft: DesignerTableDraft| assert!(sql(&draft).is_err());
        refused(table(Vec::new()));
        refused(table(
            (0..65).map(|i| col(&format!("c{i}"), T::Text)).collect(),
        ));
        refused(table(vec![col("a", T::Text), col("a", T::Integer)]));
        refused(table(vec![col("ctid", T::Text)]));
        refused(table(vec![col("", T::Text)]));
        refused(table(vec![col(&"n".repeat(64), T::Text)]));
        let mut identity = col("id", T::Text);
        identity.nullable = false;
        identity.identity = Some(DesignerIdentity::Always);
        refused(table(vec![identity]));
        let mut nullable_identity = col("id", T::Integer);
        nullable_identity.identity = Some(DesignerIdentity::ByDefault);
        refused(table(vec![nullable_identity]));
        let mut both = col("id", T::Integer);
        both.nullable = false;
        both.identity = Some(DesignerIdentity::Always);
        both.default = Some(DesignerDefault::Literal("1".into()));
        refused(table(vec![both]));
        let mut null_default = col("a", T::Text);
        null_default.nullable = false;
        null_default.default = Some(DesignerDefault::Null);
        refused(table(vec![null_default]));
        let keyed = |key: DesignerKey| {
            let mut draft = table(vec![col("a", T::Text), col("b", T::Text)]);
            draft.primary_key = Some(key);
            draft
        };
        refused(keyed(DesignerKey {
            name: None,
            columns: Vec::new(),
        }));
        refused(keyed(DesignerKey {
            name: None,
            columns: vec!["missing".into()],
        }));
        refused(keyed(DesignerKey {
            name: None,
            columns: vec!["a".into(), "a".into()],
        }));
        refused(keyed(DesignerKey {
            name: Some("Order \"items\"".into()),
            columns: vec!["a".into()],
        }));
        let mut same_columns = keyed(DesignerKey {
            name: None,
            columns: vec!["a".into(), "b".into()],
        });
        same_columns.uniques = vec![DesignerKey {
            name: None,
            columns: vec!["b".into(), "a".into()],
        }];
        refused(same_columns);
        // A key over json, and a key named like an identity column's sequence, fail only
        // when PostgreSQL builds the index.
        let mut json_key = table(vec![col("a", T::Json)]);
        json_key.uniques = vec![DesignerKey {
            name: None,
            columns: vec!["a".into()],
        }];
        refused(json_key);
        let mut id = col("id", T::Bigint);
        id.nullable = false;
        id.identity = Some(DesignerIdentity::Always);
        let mut sequence_name = table(vec![id, col("a", T::Text)]);
        sequence_name.uniques = vec![DesignerKey {
            name: Some("Order \"items\"_id_seq".into()),
            columns: vec!["a".into()],
        }];
        refused(sequence_name);
        // Defaults that fit one by one but not together.
        let heavy = |count: usize| {
            table(
                (0..count)
                    .map(|i| {
                        let mut c = col(&format!("c{i}"), T::Text);
                        c.default = Some(DesignerDefault::Literal("x".repeat(MAX_LITERAL)));
                        c
                    })
                    .collect(),
            )
        };
        assert!(sql(&heavy(16)).is_ok());
        refused(heavy(17));
        let mut long_comment = table(vec![col("a", T::Text)]);
        long_comment.comment = Some("x".repeat(MAX_COMMENT + 1));
        refused(long_comment);
        let mut existing = vacant();
        existing.table_oid = 7;
        // The additive review promises NULL in existing rows, so it takes no stored default.
        let mut defaulted = DesignerDraft::add_column("extra", T::Text, None);
        defaulted.default = Some(DesignerDefault::Literal("x".into()));
        assert!(preview(&existing, &defaulted).is_err());
        defaulted.default = Some(DesignerDefault::Null);
        assert_eq!(preview(&existing, &defaulted).unwrap().len(), 1);
        assert!(
            preview(
                &existing,
                &DesignerDraft {
                    create: Some(table(vec![col("a", T::Text)])),
                    ..DesignerDraft::add_column("", T::Text, None)
                }
            )
            .is_err()
        );
    }
}
