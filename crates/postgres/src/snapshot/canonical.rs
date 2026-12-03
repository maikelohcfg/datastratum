//! Format 1 uses sorted JSON object keys, position-ordered columns and compact
//! native tuples. Captures that record CHECK, UNIQUE and EXCLUDE constraints
//! add `tableConstraints`.
//! Origin identifiers, capture time and storage IDs are separate.
use super::SnapshotError;
use datastratum_core::{SnapshotContent, SnapshotCoverage, SnapshotKeyKind};
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Canonical<'a> {
    coverage: &'static str,
    format_version: u32,
    schema: &'a str,
    // Omitted for captures saved before CHECK, UNIQUE and EXCLUDE constraints
    // were recorded, so their original digests remain verifiable. Fields stay
    // in sorted key order.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    table_constraints: bool,
    tables: Vec<Table<'a>>,
}

#[derive(Serialize)]
struct Table<'a> {
    columns: Vec<(&'a str, &'a str, bool, Option<&'a str>)>,
    indexes: Vec<(&'a str, &'a str)>,
    keys: Vec<(&'a str, &'static str, Option<&'a str>)>,
    name: &'a str,
}

/// Format 1 digest shared by capture and saved-content verification.
pub fn fingerprint(content: &SnapshotContent) -> Result<String, SnapshotError> {
    let data = Canonical {
        table_constraints: content.table_constraints,
        coverage: match content.coverage {
            SnapshotCoverage::CapturedScope => "Captured scope",
            SnapshotCoverage::Limited => "Limited",
        },
        format_version: content.format_version,
        schema: &content.schema,
        tables: content
            .tables
            .iter()
            .map(|table| Table {
                name: &table.name,
                columns: table
                    .columns
                    .iter()
                    .map(|c| {
                        (
                            c.name.as_str(),
                            c.native_type.as_str(),
                            c.nullable,
                            c.default_expression.as_deref(),
                        )
                    })
                    .collect(),
                indexes: table
                    .indexes
                    .iter()
                    .map(|i| (i.name.as_str(), i.definition.as_str()))
                    .collect(),
                keys: table
                    .keys
                    .iter()
                    .map(|k| {
                        (
                            k.name.as_str(),
                            match k.kind {
                                SnapshotKeyKind::Primary => "Primary key",
                                SnapshotKeyKind::Foreign => "Foreign key",
                                SnapshotKeyKind::Check => "Check constraint",
                                SnapshotKeyKind::Unique => "Unique constraint",
                                SnapshotKeyKind::Exclusion => "Exclusion constraint",
                            },
                            k.definition.as_deref(),
                        )
                    })
                    .collect(),
            })
            .collect(),
    };
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &data).map_err(|_| SnapshotError::Changed)?;
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(table_constraints: bool) -> SnapshotContent {
        SnapshotContent {
            format_version: 1,
            schema: "s".into(),
            coverage: SnapshotCoverage::CapturedScope,
            tables: vec![],
            table_constraints,
        }
    }
    fn digest(text: &str) -> String {
        format!("{:x}", Sha256::digest(text.as_bytes()))
    }

    #[test]
    fn keeps_legacy_digests_and_sorts_the_constraint_flag() {
        assert_eq!(
            fingerprint(&content(false)).unwrap(),
            digest(r#"{"coverage":"Captured scope","formatVersion":1,"schema":"s","tables":[]}"#)
        );
        assert_eq!(
            fingerprint(&content(true)).unwrap(),
            digest(
                r#"{"coverage":"Captured scope","formatVersion":1,"schema":"s","tableConstraints":true,"tables":[]}"#
            )
        );
    }
}
