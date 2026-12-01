//! Recognize the small subset of PostgreSQL catalog forms the planner can regenerate.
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

// pg_get_indexdef supplies the normalized keywords, separators and quoting.
// Decode identifier tokens, then compare every token to the typed catalog name.
// The caller emits a fresh statement from the accepted names.
fn identifier(input: &mut &str) -> Option<String> {
    if let Some(rest) = input.strip_prefix('"') {
        let mut value = String::new();
        let mut chars = rest.chars();
        loop {
            match chars.next()? {
                '"' if chars.as_str().starts_with('"') => {
                    chars.next();
                    value.push('"');
                }
                '"' => {
                    *input = chars.as_str();
                    break;
                }
                c => value.push(c),
            }
            if value.len() > 63 {
                return None;
            }
        }
        return (!value.is_empty()).then_some(value);
    }
    // PostgreSQL folds ASCII uppercase in unquoted names. Native deparse quotes
    // names that need preservation. Non-ASCII bytes are valid identifier letters.
    let mut end = 0;
    for (i, c) in input.char_indices() {
        if c == '_'
            || c.is_ascii_lowercase()
            || !c.is_ascii()
            || (i != 0 && (c.is_ascii_digit() || c == '$'))
        {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 || end > 63 {
        return None;
    }
    let (name, rest) = input.split_at(end);
    *input = rest;
    Some(name.to_owned())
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
