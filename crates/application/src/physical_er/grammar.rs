//! Recognize catalog format-1 forms for which every identifier and ordered pair is known.
use crate::catalog_identifier::identifier;

pub(super) struct ForeignKey {
    pub schema: String,
    pub table: String,
    pub source_columns: Vec<String>,
    pub target_columns: Vec<String>,
}

// Production PostgreSQL builds ordinarily support up to 32 columns per index.
// Other forms keep their original native text for inspection.
fn columns(input: &mut &str) -> Option<Vec<String>> {
    *input = input.strip_prefix('(')?;
    let mut names = Vec::new();
    loop {
        let name = identifier(input)?;
        if names.len() == 32 || names.contains(&name) {
            return None;
        }
        names.push(name);
        if let Some(tail) = input.strip_prefix(')') {
            *input = tail;
            return Some(names);
        }
        *input = input.strip_prefix(", ")?;
    }
}

pub(super) fn primary(definition: &str) -> Option<Vec<String>> {
    let mut rest = definition.strip_prefix("PRIMARY KEY ")?;
    let cols = columns(&mut rest)?;
    rest.is_empty().then_some(cols)
}

// pg_get_constraintdef emits nondefault actions in UPDATE, DELETE order.
// SET NULL / SET DEFAULT on DELETE may name a subset of referencing columns.
fn actions(mut rest: &str, source: &[String]) -> Option<()> {
    rest = rest.strip_prefix(" MATCH FULL").unwrap_or(rest);
    for clause in [" ON UPDATE ", " ON DELETE "] {
        if let Some(action) = rest.strip_prefix(clause) {
            let name = ["RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT"]
                .into_iter()
                .find(|name| action.starts_with(name))?;
            rest = &action[name.len()..];
            if clause == " ON DELETE " && name.starts_with("SET ") && rest.starts_with(" (") {
                rest = &rest[1..];
                if !columns(&mut rest)?
                    .iter()
                    .all(|column| source.contains(column))
                {
                    return None;
                }
            }
        }
    }
    rest.is_empty().then_some(())
}

pub(super) fn foreign(definition: &str) -> Option<ForeignKey> {
    let mut rest = definition.strip_prefix("FOREIGN KEY ")?;
    let source_columns = columns(&mut rest)?;
    rest = rest.strip_prefix(" REFERENCES ")?;
    let schema = identifier(&mut rest)?;
    rest = rest.strip_prefix('.')?;
    let table = identifier(&mut rest)?;
    let target_columns = columns(&mut rest)?;
    if source_columns.len() != target_columns.len() {
        return None;
    }
    actions(rest, &source_columns)?;
    Some(ForeignKey {
        schema,
        table,
        source_columns,
        target_columns,
    })
}
