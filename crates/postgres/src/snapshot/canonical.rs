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
    indexes: Vec<Index<'a>>,
    keys: Vec<(&'a str, &'static str, Option<&'a str>)>,
    name: &'a str,
}

/// An index is a name and definition pair. The replica identity index alone
/// adds `true`, so digests of every other index are unchanged.
#[derive(Serialize)]
#[serde(untagged)]
enum Index<'a> {
    Plain(&'a str, &'a str),
    ReplicaIdentity(&'a str, &'a str, bool),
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
                    .map(|i| match i.replica_identity {
                        Some(true) => Index::ReplicaIdentity(&i.name, &i.definition, true),
                        _ => Index::Plain(&i.name, &i.definition),
                    })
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
                                SnapshotKeyKind::NotNull => "Not-null constraint",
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

    #[test]
    fn only_the_replica_identity_index_adds_a_marker() {
        let index = |name: &str, replica_identity| datastratum_core::SnapshotIndex {
            name: name.into(),
            definition: format!("CREATE UNIQUE INDEX {name} ON s.t USING btree (id)"),
            replica_identity,
        };
        let mut capture = content(true);
        capture.tables.push(datastratum_core::SnapshotTable {
            name: "t".into(),
            columns: vec![],
            keys: vec![],
            indexes: vec![index("a", None), index("b", Some(true))],
        });
        assert_eq!(
            fingerprint(&capture).unwrap(),
            digest(
                r#"{"coverage":"Captured scope","formatVersion":1,"schema":"s","tableConstraints":true,"tables":[{"columns":[],"indexes":[["a","CREATE UNIQUE INDEX a ON s.t USING btree (id)"],["b","CREATE UNIQUE INDEX b ON s.t USING btree (id)",true]],"keys":[],"name":"t"}]}"#
            )
        );
        // An unmarked replica identity changes the digest, so a capture saved
        // before the marker existed is stale against a table that uses one.
        capture.tables[0].indexes[1].replica_identity = None;
        assert_ne!(
            fingerprint(&capture).unwrap(),
            digest(
                r#"{"coverage":"Captured scope","formatVersion":1,"schema":"s","tableConstraints":true,"tables":[{"columns":[],"indexes":[["a","CREATE UNIQUE INDEX a ON s.t USING btree (id)"],["b","CREATE UNIQUE INDEX b ON s.t USING btree (id)",true]],"keys":[],"name":"t"}]}"#
            )
        );
    }
}
