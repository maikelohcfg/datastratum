//! Recognize the small subset of PostgreSQL catalog forms the planner can regenerate.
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

#[derive(Clone, Copy, PartialEq, Eq)]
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

pub(super) fn quoted(name: &str) -> String {
    datastratum_postgres::table::quote(name)
}

pub(super) fn index_column(
    schema: &str,
    table: &str,
    index: &str,
    definition: &str,
) -> Option<String> {
    let mut rest = definition.strip_prefix("CREATE INDEX ")?;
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
    let column = identifier(&mut rest)?;
    (rest == ")").then_some(column)
}
