//! Recognize the small subset of PostgreSQL catalog forms the planner can regenerate.
//! Every accepted form is decoded into typed parts and emitted again from those
//! parts. Catalog text never reaches the generated SQL verbatim.
use crate::catalog_identifier::identifier;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// These are the character categories escaped by the desktop catalog labels.
/// Their original bytes remain in the evidence even when exact SQL is omitted.
pub(super) fn reviewable_identifier(name: &str) -> bool {
    name.chars().all(|c| {
        c == ' '
            || !matches!(
                c.general_category(),
                GeneralCategory::Control
                    | GeneralCategory::Format
                    | GeneralCategory::LineSeparator
                    | GeneralCategory::ParagraphSeparator
                    | GeneralCategory::SpaceSeparator
            )
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Int {
    Small,
    Integer,
    Big,
}
impl Int {
    pub(super) fn from_native(name: &str) -> Option<Self> {
        match name {
            "smallint" => Some(Self::Small),
            "integer" => Some(Self::Integer),
            "bigint" => Some(Self::Big),
            _ => None,
        }
    }
    pub(super) fn sql(self) -> &'static str {
        match self {
            Self::Small => "pg_catalog.int2",
            Self::Integer => "pg_catalog.int4",
            Self::Big => "pg_catalog.int8",
        }
    }
    fn contains(self, n: i64) -> bool {
        match self {
            Self::Small => i16::try_from(n).is_ok(),
            Self::Integer => i32::try_from(n).is_ok(),
            Self::Big => true,
        }
    }

    /// Decode decimal constants and native integer casts, then emit a new literal
    /// from the numeric value and built-in type. Native expressions stay inert.
    pub(super) fn literal(self, expression: &str) -> Option<String> {
        if expression.len() > 48 {
            return None;
        }
        let number = |digits: &str| {
            let n = digits.parse::<i64>().ok()?;
            (n.to_string() == digits && self.contains(n)).then_some(n)
        };
        if let Some((base, ty)) = expression.rsplit_once("::") {
            let cast = Self::from_native(ty)?;
            if let Some(digits) = base.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
                let n = number(digits)?;
                return cast.contains(n).then(|| format!("'{n}'::{}", cast.sql()));
            }
            let digits = base.strip_prefix('(')?.strip_suffix(')')?;
            let n = number(digits)?;
            return (n >= 0 && i32::try_from(n).is_ok() && cast.contains(n))
                .then(|| format!("({n})::{}", cast.sql()));
        }
        let n = number(expression)?;
        (n >= 0 && i32::try_from(n).is_ok()).then(|| n.to_string())
    }
}

/// Built-in scalar column types whose additions and constant defaults the
/// planner can regenerate. Modifiers are bounded by PostgreSQL's own limits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Scalar {
    Int(Int),
    Text,
    Varchar(Option<u32>),
    Char(u32),
    Numeric(Option<(u32, u32)>),
    Bool,
    Date,
    Time(Option<u8>),
    Timestamp(Option<u8>),
    TimestampTz(Option<u8>),
    Uuid,
    Json,
    Jsonb,
    Real,
    Double,
}

fn modifier(text: &str, max: u32) -> Option<u32> {
    let n: u32 = text.parse().ok()?;
    (n.to_string() == text && n <= max).then_some(n)
}
fn precision(rest: &str, suffix: &str) -> Option<Option<u8>> {
    if rest == suffix {
        return Some(None);
    }
    let inner = rest
        .strip_prefix('(')?
        .strip_suffix(suffix)?
        .strip_suffix(')')?;
    Some(Some(modifier(inner, 6)? as u8))
}

impl Scalar {
    /// Parse PostgreSQL's `format_type` spelling of a column type.
    pub(super) fn from_native(name: &str) -> Option<Self> {
        if let Some(int) = Int::from_native(name) {
            return Some(Self::Int(int));
        }
        Some(match name {
            "text" => Self::Text,
            "character varying" => Self::Varchar(None),
            "numeric" => Self::Numeric(None),
            "boolean" => Self::Bool,
            "date" => Self::Date,
            "uuid" => Self::Uuid,
            "json" => Self::Json,
            "jsonb" => Self::Jsonb,
            "real" => Self::Real,
            "double precision" => Self::Double,
            _ => {
                if let Some(n) = name
                    .strip_prefix("character varying(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    return Some(Self::Varchar(Some(
                        modifier(n, 10_485_760).filter(|n| *n > 0)?,
                    )));
                }
                if let Some(n) = name
                    .strip_prefix("character(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    return Some(Self::Char(modifier(n, 10_485_760).filter(|n| *n > 0)?));
                }
                if let Some(ps) = name
                    .strip_prefix("numeric(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    let (p, s) = ps.split_once(',')?;
                    let (p, s) = (modifier(p, 1000)?, modifier(s, 1000)?);
                    return (p > 0 && s <= p).then_some(Self::Numeric(Some((p, s))));
                }
                if let Some(rest) = name.strip_prefix("timestamp") {
                    if let Some(p) = precision(rest, " without time zone") {
                        return Some(Self::Timestamp(p));
                    }
                    return precision(rest, " with time zone").map(Self::TimestampTz);
                }
                return name
                    .strip_prefix("time")
                    .and_then(|rest| precision(rest, " without time zone"))
                    .map(Self::Time);
            }
        })
    }

    /// Native SQL spelling. Keyword type names always resolve to pg_catalog.
    /// Other names are schema-qualified so a same-named user type cannot shadow them.
    pub(super) fn sql(self) -> String {
        let p = |p: Option<u8>| p.map_or(String::new(), |p| format!("({p})"));
        match self {
            Self::Int(i) => i.sql().into(),
            Self::Text => "pg_catalog.text".into(),
            Self::Varchar(None) => "character varying".into(),
            Self::Varchar(Some(n)) => format!("character varying({n})"),
            Self::Char(n) => format!("character({n})"),
            Self::Numeric(None) => "numeric".into(),
            Self::Numeric(Some((p, s))) => format!("numeric({p},{s})"),
            Self::Bool => "boolean".into(),
            Self::Date => "pg_catalog.date".into(),
            Self::Time(x) => format!("time{} without time zone", p(x)),
            Self::Timestamp(x) => format!("timestamp{} without time zone", p(x)),
            Self::TimestampTz(x) => format!("timestamp{} with time zone", p(x)),
            Self::Uuid => "pg_catalog.uuid".into(),
            Self::Json => "pg_catalog.json".into(),
            Self::Jsonb => "pg_catalog.jsonb".into(),
            Self::Real => "real".into(),
            Self::Double => "double precision".into(),
        }
    }

    fn numeric_family(self) -> bool {
        matches!(self, Self::Numeric(_) | Self::Real | Self::Double)
    }

    /// Accept only the constant spellings PostgreSQL's deparser produces for a
    /// stored default and emit an equivalent literal from its decoded value.
    /// Volatile or input-dependent text (for example `now`) is refused.
    pub(super) fn literal(self, expression: &str) -> Option<String> {
        if expression.len() > 1024 {
            return None;
        }
        if let Self::Int(int) = self {
            return int.literal(expression);
        }
        match expression {
            "true" | "false" if self == Self::Bool => return Some(expression.into()),
            _ => (),
        }
        if self.numeric_family() && unsigned_decimal(expression) {
            return Some(expression.into());
        }
        let mut rest = expression;
        let value = string_literal(&mut rest)?;
        let cast = rest.strip_prefix("::")?;
        let ty = CastType::parse_exact(cast)?;
        let accepted = match (self, ty.base) {
            (Self::Numeric(_), CastBase::Numeric) => numeric_text(&value, true),
            (Self::Real, CastBase::Real) | (Self::Double, CastBase::Double) => float_text(&value),
            (Self::Real | Self::Double, CastBase::Numeric) => numeric_text(&value, false),
            (
                Self::Real | Self::Double | Self::Numeric(_),
                CastBase::Integer | CastBase::Bigint,
            ) => signed_integer(&value),
            (Self::Text, CastBase::Text)
            | (Self::Varchar(_), CastBase::Varchar)
            | (Self::Char(_), CastBase::Bpchar)
            | (Self::Json, CastBase::Json)
            | (Self::Jsonb, CastBase::Jsonb) => true,
            (Self::Date, CastBase::Date) => date(&value),
            (Self::Time(_), CastBase::Time) => time(&value),
            (Self::Timestamp(_), CastBase::Timestamp) => timestamp(&value),
            (Self::TimestampTz(_), CastBase::TimestampTz) => timestamptz(&value),
            (Self::Uuid, CastBase::Uuid) => uuid(&value),
            _ => false,
        };
        (accepted && !ty.array).then(|| format!("{}::{}", quote_literal(&value), ty.sql()))
    }
}

fn unsigned_decimal(s: &str) -> bool {
    let (whole, fraction) = s.split_once('.').unwrap_or((s, "1"));
    !whole.is_empty()
        && !fraction.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.bytes().all(|b| b.is_ascii_digit())
        && (whole == "0" || !whole.starts_with('0'))
}
fn signed_integer(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty()
        && digits.len() <= 19
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
}
fn numeric_text(s: &str, nan: bool) -> bool {
    (nan && s == "NaN") || unsigned_decimal(s.strip_prefix('-').unwrap_or(s))
}
fn float_text(s: &str) -> bool {
    if matches!(s, "NaN" | "Infinity" | "-Infinity") {
        return true;
    }
    let unsigned = s.strip_prefix('-').unwrap_or(s);
    let (mantissa, exponent) = unsigned
        .split_once('e')
        .map_or((unsigned, None), |(m, e)| (m, Some(e)));
    unsigned_decimal(mantissa)
        && exponent.is_none_or(|e| {
            let d = e.strip_prefix(['+', '-']).unwrap_or(e);
            !d.is_empty() && d.len() <= 3 && d.bytes().all(|b| b.is_ascii_digit())
        })
}
fn digits(s: &str, shape: &str) -> bool {
    s.len() == shape.len()
        && s.bytes().zip(shape.bytes()).all(|(c, p)| {
            if p == b'9' {
                c.is_ascii_digit()
            } else {
                c == p
            }
        })
}
fn date(s: &str) -> bool {
    digits(s, "9999-99-99")
}
fn time(s: &str) -> bool {
    let (whole, fraction) = s.split_once('.').unwrap_or((s, "0"));
    digits(whole, "99:99:99")
        && (1..=6).contains(&fraction.len())
        && fraction.bytes().all(|b| b.is_ascii_digit())
}
fn timestamp(s: &str) -> bool {
    s.split_once(' ').is_some_and(|(d, t)| date(d) && time(t))
}
fn timestamptz(s: &str) -> bool {
    let Some(at) = s.rfind(['+', '-']).filter(|i| *i > 10) else {
        return false;
    };
    let (stamp, zone) = s.split_at(at);
    timestamp(stamp)
        && (digits(&zone[1..], "99")
            || digits(&zone[1..], "99:99")
            || digits(&zone[1..], "99:99:99"))
}
fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}

/// Decode one standard-conforming string literal. Backslashes and characters
/// hidden by catalog labels are refused so the reviewed SQL shows every byte.
fn string_literal(input: &mut &str) -> Option<String> {
    let rest = input.strip_prefix('\'')?;
    let mut value = String::new();
    let mut chars = rest.char_indices();
    loop {
        let (i, c) = chars.next()?;
        match c {
            '\'' if rest[i + 1..].starts_with('\'') => {
                chars.next();
                value.push('\'');
            }
            '\'' => {
                *input = &rest[i + 1..];
                break;
            }
            '\\' => return None,
            c if c != ' ' && !reviewable_identifier(c.encode_utf8(&mut [0; 4])) => return None,
            c => value.push(c),
        }
    }
    Some(value)
}
fn quote_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CastBase {
    Text,
    Varchar,
    Bpchar,
    Numeric,
    Integer,
    Bigint,
    Smallint,
    Boolean,
    Date,
    Time,
    Timestamp,
    TimestampTz,
    Uuid,
    Json,
    Jsonb,
    Real,
    Double,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct CastType {
    base: CastBase,
    array: bool,
}
const CASTS: [(&str, CastBase, &str); 17] = [
    (
        "timestamp without time zone",
        CastBase::Timestamp,
        "timestamp without time zone",
    ),
    (
        "timestamp with time zone",
        CastBase::TimestampTz,
        "timestamp with time zone",
    ),
    (
        "time without time zone",
        CastBase::Time,
        "time without time zone",
    ),
    ("character varying", CastBase::Varchar, "character varying"),
    ("double precision", CastBase::Double, "double precision"),
    ("smallint", CastBase::Smallint, "smallint"),
    ("integer", CastBase::Integer, "integer"),
    ("bigint", CastBase::Bigint, "bigint"),
    ("numeric", CastBase::Numeric, "numeric"),
    ("boolean", CastBase::Boolean, "boolean"),
    ("real", CastBase::Real, "real"),
    ("bpchar", CastBase::Bpchar, "pg_catalog.bpchar"),
    ("text", CastBase::Text, "pg_catalog.text"),
    ("date", CastBase::Date, "pg_catalog.date"),
    ("uuid", CastBase::Uuid, "pg_catalog.uuid"),
    ("jsonb", CastBase::Jsonb, "pg_catalog.jsonb"),
    ("json", CastBase::Json, "pg_catalog.json"),
];
impl CastType {
    /// Consume the longest built-in type name followed by an optional `[]`.
    fn parse(input: &mut &str) -> Option<Self> {
        for (name, base, _) in CASTS {
            if let Some(rest) = input.strip_prefix(name) {
                // A longer identifier such as `texts` is not this type.
                if rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                    continue;
                }
                let array = rest.starts_with("[]");
                *input = if array { &rest[2..] } else { rest };
                return Some(Self { base, array });
            }
        }
        None
    }
    fn parse_exact(text: &str) -> Option<Self> {
        let mut rest = text;
        let ty = Self::parse(&mut rest)?;
        rest.is_empty().then_some(ty)
    }
    fn sql(self) -> String {
        let name = CASTS.iter().find(|c| c.1 == self.base).map_or("", |c| c.2);
        format!("{name}{}", if self.array { "[]" } else { "" })
    }
}

pub(super) fn quoted(name: &str) -> String {
    datastratum_postgres::table::quote(name)
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct IndexKey {
    pub(super) column: String,
    pub(super) descending: bool,
    /// PostgreSQL prints NULLS only when it differs from the direction's default.
    pub(super) nulls: Option<&'static str>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct IndexDefinition {
    pub(super) unique: bool,
    pub(super) keys: Vec<IndexKey>,
}

impl IndexDefinition {
    /// Accept a plain B-tree over named columns with optional uniqueness, per-key
    /// direction and NULLS placement. Operator classes, collations, expressions,
    /// predicates, INCLUDE, storage options and NULLS NOT DISTINCT are refused.
    pub(super) fn parse(schema: &str, table: &str, index: &str, definition: &str) -> Option<Self> {
        let (unique, mut rest) = match definition.strip_prefix("CREATE UNIQUE INDEX ") {
            Some(rest) => (true, rest),
            None => (false, definition.strip_prefix("CREATE INDEX ")?),
        };
        if identifier(&mut rest)? != index {
            return None;
        }
        rest = rest.strip_prefix(" ON ")?;
        if identifier(&mut rest)? != schema {
            return None;
        }
        rest = rest.strip_prefix('.')?;
        if identifier(&mut rest)? != table {
            return None;
        }
        rest = rest.strip_prefix(" USING btree (")?;
        let mut keys = Vec::new();
        loop {
            let column = identifier(&mut rest)?;
            let descending = if let Some(r) = rest.strip_prefix(" DESC") {
                rest = r;
                true
            } else {
                false
            };
            let nulls = if let Some(r) = rest.strip_prefix(" NULLS FIRST") {
                rest = r;
                Some("FIRST")
            } else if let Some(r) = rest.strip_prefix(" NULLS LAST") {
                rest = r;
                Some("LAST")
            } else {
                None
            };
            // The deparser omits a placement equal to the direction's default.
            if nulls == Some(if descending { "FIRST" } else { "LAST" })
                || keys.iter().any(|k: &IndexKey| k.column == column)
                || keys.len() >= 32
            {
                return None;
            }
            keys.push(IndexKey {
                column,
                descending,
                nulls,
            });
            if let Some(r) = rest.strip_prefix(", ") {
                rest = r;
                continue;
            }
            return (rest == ")").then_some(Self { unique, keys });
        }
    }

    pub(super) fn sql(&self, name: &str, qualified_table: &str) -> String {
        let keys = self
            .keys
            .iter()
            .map(|k| {
                let mut key = quoted(&k.column);
                if k.descending {
                    key.push_str(" DESC");
                }
                if let Some(n) = k.nulls {
                    key.push_str(" NULLS ");
                    key.push_str(n);
                }
                key
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "CREATE {}INDEX {}\n  ON {qualified_table} USING btree ({keys});",
            if self.unique { "UNIQUE " } else { "" },
            quoted(name),
        )
    }
}

/// The writer checks the same deterministic temporary name before it runs.
pub(super) fn replacement_name(name: &str) -> String {
    datastratum_postgres::migration::replacement_index_name(name)
}

const OPERATORS: [&str; 6] = ["<=", ">=", "<>", "=", "<", ">"];

/// A CHECK expression in the exact non-pretty form produced by
/// `pg_get_constraintdef`. Only column references, built-in constants and casts,
/// comparison operators, AND/OR/NOT, NULL tests and ANY/ALL over ARRAY literals
/// are accepted. Function calls and every other construct are refused.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Expr {
    Column {
        name: String,
        raw: String,
    },
    Number(String),
    Bool(bool),
    Text {
        value: String,
        ty: CastType,
    },
    Cast(Box<Expr>, CastType),
    Array(Vec<Expr>),
    Logic {
        and: bool,
        args: Vec<Expr>,
    },
    Not(Box<Expr>),
    Compare(Box<Expr>, &'static str, Box<Expr>),
    Quantified {
        left: Box<Expr>,
        op: &'static str,
        all: bool,
        right: Box<Expr>,
    },
    IsNull(Box<Expr>, bool),
}

struct Parser<'a> {
    rest: &'a str,
    depth: u32,
}

impl<'a> Parser<'a> {
    fn eat(&mut self, token: &str) -> Option<()> {
        self.rest = self.rest.strip_prefix(token)?;
        Some(())
    }
    fn peek(&self, token: &str) -> bool {
        self.rest.starts_with(token)
    }
    fn operator(&mut self) -> Option<&'static str> {
        let op = OPERATORS.into_iter().find(|op| {
            self.rest
                .strip_prefix(' ')
                .and_then(|r| r.strip_prefix(op))
                .is_some_and(|r| r.starts_with(' '))
        })?;
        self.rest = &self.rest[op.len() + 2..];
        Some(op)
    }
    fn expr(&mut self) -> Option<Expr> {
        self.depth += 1;
        if self.depth > 32 {
            return None;
        }
        let result = self.term();
        self.depth -= 1;
        result
    }
    fn term(&mut self) -> Option<Expr> {
        if self.peek("ARRAY[") {
            self.eat("ARRAY[")?;
            let mut items = vec![self.expr()?];
            while self.peek(", ") {
                self.eat(", ")?;
                items.push(self.expr()?);
                if items.len() > 256 {
                    return None;
                }
            }
            self.eat("]")?;
            return Some(Expr::Array(items));
        }
        if self.peek("'") {
            let value = string_literal(&mut self.rest)?;
            self.eat("::")?;
            let ty = CastType::parse(&mut self.rest)?;
            return (!ty.array).then_some(Expr::Text { value, ty });
        }
        for (word, value) in [("true", true), ("false", false)] {
            if self.peek(word)
                && !self.rest[word.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
            {
                self.eat(word)?;
                return Some(Expr::Bool(value));
            }
        }
        if self.peek("(") {
            return self.group();
        }
        if self.rest.starts_with(|c: char| c.is_ascii_digit()) {
            let end = self
                .rest
                .find(|c: char| !c.is_ascii_digit() && c != '.')
                .unwrap_or(self.rest.len());
            let number = &self.rest[..end];
            if !unsigned_decimal(number) || number.len() > 64 {
                return None;
            }
            self.rest = &self.rest[end..];
            return Some(Expr::Number(number.into()));
        }
        let before = self.rest;
        let name = identifier(&mut self.rest)?;
        // A following parenthesis would make this a function call.
        if self.peek("(") || self.peek(".") {
            return None;
        }
        let raw = before[..before.len() - self.rest.len()].to_owned();
        Some(Expr::Column { name, raw })
    }
    fn group(&mut self) -> Option<Expr> {
        self.eat("(")?;
        if self.peek("NOT ") {
            self.eat("NOT ")?;
            let inner = self.expr()?;
            self.eat(")")?;
            return Some(Expr::Not(Box::new(inner)));
        }
        let first = self.expr()?;
        if self.peek(")::") {
            self.eat(")::")?;
            let ty = CastType::parse(&mut self.rest)?;
            if !matches!(
                first,
                Expr::Column { .. } | Expr::Number(_) | Expr::Array(_)
            ) {
                return None;
            }
            return Some(Expr::Cast(Box::new(first), ty));
        }
        for (token, and) in [(" AND ", true), (" OR ", false)] {
            if self.peek(token) {
                let mut args = vec![first];
                while self.peek(token) {
                    self.eat(token)?;
                    args.push(self.expr()?);
                    if args.len() > 64 {
                        return None;
                    }
                }
                self.eat(")")?;
                return Some(Expr::Logic { and, args });
            }
        }
        for (token, negated) in [(" IS NULL)", false), (" IS NOT NULL)", true)] {
            if self.peek(token) {
                self.eat(token)?;
                return Some(Expr::IsNull(Box::new(first), negated));
            }
        }
        let op = self.operator()?;
        for (token, all) in [("ANY (", false), ("ALL (", true)] {
            if self.peek(token) {
                self.eat(token)?;
                let right = self.expr()?;
                self.eat("))")?;
                return Some(Expr::Quantified {
                    left: Box::new(first),
                    op,
                    all,
                    right: Box::new(right),
                });
            }
        }
        let right = self.expr()?;
        self.eat(")")?;
        Some(Expr::Compare(Box::new(first), op, Box::new(right)))
    }
}

impl Expr {
    /// `native` reproduces the catalog spelling for an exact round-trip check.
    /// Otherwise identifiers are always quoted and type names schema-qualified.
    fn write(&self, out: &mut String, native: bool) {
        let ty = |t: &CastType| {
            if native {
                let name = CASTS.iter().find(|c| c.1 == t.base).map_or("", |c| c.0);
                format!("{name}{}", if t.array { "[]" } else { "" })
            } else {
                t.sql()
            }
        };
        match self {
            Self::Column { name, raw } => {
                out.push_str(&if native { raw.clone() } else { quoted(name) })
            }
            Self::Number(n) => out.push_str(n),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Text { value, ty: t } => {
                out.push_str(&quote_literal(value));
                out.push_str("::");
                out.push_str(&ty(t));
            }
            Self::Cast(inner, t) => {
                out.push('(');
                inner.write(out, native);
                out.push_str(")::");
                out.push_str(&ty(t));
            }
            Self::Array(items) => {
                out.push_str("ARRAY[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write(out, native);
                }
                out.push(']');
            }
            Self::Logic { and, args } => {
                out.push('(');
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(if *and { " AND " } else { " OR " });
                    }
                    arg.write(out, native);
                }
                out.push(')');
            }
            Self::Not(inner) => {
                out.push_str("(NOT ");
                inner.write(out, native);
                out.push(')');
            }
            Self::Compare(l, op, r) => {
                out.push('(');
                l.write(out, native);
                out.push(' ');
                out.push_str(op);
                out.push(' ');
                r.write(out, native);
                out.push(')');
            }
            Self::Quantified {
                left,
                op,
                all,
                right,
            } => {
                out.push('(');
                left.write(out, native);
                out.push(' ');
                out.push_str(op);
                out.push_str(if *all { " ALL (" } else { " ANY (" });
                right.write(out, native);
                out.push_str("))");
            }
            Self::IsNull(inner, negated) => {
                out.push('(');
                inner.write(out, native);
                out.push_str(if *negated {
                    " IS NOT NULL)"
                } else {
                    " IS NULL)"
                });
            }
        }
    }
    fn columns<'a>(&'a self, out: &mut Vec<&'a str>) {
        match self {
            Self::Column { name, .. } => {
                if !out.contains(&name.as_str()) {
                    out.push(name);
                }
            }
            Self::Number(_) | Self::Bool(_) | Self::Text { .. } => (),
            Self::Cast(inner, _) | Self::Not(inner) | Self::IsNull(inner, _) => inner.columns(out),
            Self::Array(items) | Self::Logic { args: items, .. } => {
                items.iter().for_each(|i| i.columns(out))
            }
            Self::Compare(l, _, r) => {
                l.columns(out);
                r.columns(out);
            }
            Self::Quantified { left, right, .. } => {
                left.columns(out);
                right.columns(out);
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct CheckDefinition {
    expr: Expr,
    pub(super) not_valid: bool,
}

impl CheckDefinition {
    pub(super) fn parse(definition: &str) -> Option<Self> {
        if definition.len() > 4096 {
            return None;
        }
        let (body, not_valid) = match definition.strip_suffix(" NOT VALID") {
            Some(body) => (body, true),
            None => (definition, false),
        };
        let inner = body.strip_prefix("CHECK (")?.strip_suffix(')')?;
        let mut parser = Parser {
            rest: inner,
            depth: 0,
        };
        let expr = parser.expr()?;
        if !parser.rest.is_empty() {
            return None;
        }
        let parsed = Self { expr, not_valid };
        // Refuse any spelling the decoder does not reproduce exactly.
        (parsed.native() == definition).then_some(parsed)
    }
    fn native(&self) -> String {
        let mut out = String::from("CHECK (");
        self.expr.write(&mut out, true);
        out.push(')');
        if self.not_valid {
            out.push_str(" NOT VALID");
        }
        out
    }
    /// The expression with every identifier quoted, for `ADD CONSTRAINT`.
    pub(super) fn sql(&self) -> String {
        let mut out = String::from("CHECK (");
        self.expr.write(&mut out, false);
        out.push(')');
        out
    }
    /// The native catalog spelling of this expression once validated.
    pub(super) fn validated(&self) -> String {
        Self {
            expr: self.expr.clone(),
            not_valid: false,
        }
        .native()
    }
    pub(super) fn same_expression(&self, other: &Self) -> bool {
        self.expr == other.expr
    }
    pub(super) fn columns(&self) -> Vec<&str> {
        let mut out = Vec::new();
        self.expr.columns(&mut out);
        out
    }
}
