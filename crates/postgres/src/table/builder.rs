//! PostgreSQL-only compilation of a structured draft. Resolution reads catalog
//! metadata. Compilation produces an editable statement and never dispatches it.
mod literal;

use super::{ForeignKey, ReadTransaction, Table, TableColumn, TableError, catalog, quote};
use crate::Session;
use datastratum_core::{
    BuilderAggregate as Aggregate, BuilderField, BuilderFilter, BuilderJoinKind, BuilderPreview,
    BuilderProjection, BuilderQuery, BuilderSide, Column, FilterOperator,
};
use std::collections::HashSet;
use std::fmt::Write;
use thiserror::Error;
use tokio_postgres::types::Type;

#[derive(Debug, Error)]
pub enum BuilderError {
    #[error(
        "Choose 1–64 output columns, at most 16 filters, at most 8 sorts, and a row limit of 1–1000."
    )]
    Limits,
    #[error("Choose a visible source or related column from this query.")]
    Field,
    #[error("The requested join is unavailable for this source and database role.")]
    Join,
    #[error("Choose an aggregate supported by the column's PostgreSQL type.")]
    Aggregate,
    #[error(
        "Enable grouping to use aggregates. Grouped fields must support PostgreSQL comparison."
    )]
    Group,
    #[error("Give each output a distinct, nonempty name of at most 63 UTF-8 bytes.")]
    Alias,
    #[error("Choose distinct sortable output positions within the projection list.")]
    Sort,
}

#[derive(Clone)]
pub struct BuilderCatalog {
    source: Table,
    target: Option<Table>,
    selected: Option<u32>,
}

impl Table {
    /// Explicit Reload may pick up current column grants and field metadata
    /// on the original Data session. It cannot bind the draft to a replacement
    /// relation, another role, or a rewritten view with the same name.
    pub async fn reload_builder_source(&self, session: &mut Session) -> Result<Table, TableError> {
        if !self.belongs_to(session) {
            return Err(TableError::WrongSession);
        }
        let current = Table::describe(session, &self.schema, &self.name).await?;
        if current.database_oid != self.database_oid
            || current.database_name != self.database_name
            || current.role_oid != self.role_oid
            || current.role != self.role
            || current.oid != self.oid
            || current.row_type_oid != self.row_type_oid
            || current.kind != self.kind
            || current.file_node != self.file_node
            || current.view_definition_digest != self.view_definition_digest
        {
            return Err(TableError::Changed);
        }
        Ok(current)
    }

    /// A fresh session must come from the same application connection and
    /// revision. PostgreSQL then proves its role, database and relation shape.
    pub async fn builder_catalog(
        &self,
        session: &mut Session,
        foreign_key: Option<u32>,
    ) -> Result<BuilderCatalog, TableError> {
        let mut read = ReadTransaction::begin(session).await?;
        let result = async {
            let source = checked_relation(self, read.session).await?;
            let target = if let Some(id) = foreign_key {
                let fk = relationships(&source)
                    .find(|fk| fk.oid == id)
                    .ok_or(BuilderError::Join)?;
                let target = if fk.target_oid == source.oid {
                    source.clone()
                } else {
                    let target =
                        catalog::describe(read.session, &fk.target_schema, &fk.target_name)
                            .await
                            .map_err(descriptor_error)?;
                    target.verify_locked(read.session).await?;
                    target
                };
                if target.oid != fk.target_oid
                    || target.schema != fk.target_schema
                    || target.name != fk.target_name
                    || target.database_oid != source.database_oid
                    || target.role_oid != source.role_oid
                    || !fk.columns.iter().all(|pair| {
                        target.column(pair.target).is_some_and(|column| {
                            column.selectable
                                && column.comparable()
                                && column.name == pair.target_name
                                && column.type_oid == pair.target_type_oid
                        })
                    })
                {
                    return Err(TableError::Changed);
                }
                Some(target)
            } else {
                None
            };
            Ok(BuilderCatalog {
                source,
                target,
                selected: foreign_key,
            })
        }
        .await;
        read.finish(result).await
    }
}

fn descriptor_error(error: TableError) -> TableError {
    match error {
        TableError::Unavailable => TableError::Changed,
        other => other,
    }
}

async fn checked_relation(original: &Table, session: &mut Session) -> Result<Table, TableError> {
    let current = if original.belongs_to(session) {
        original.clone()
    } else {
        let current = catalog::describe(session, &original.schema, &original.name)
            .await
            .map_err(descriptor_error)?;
        original.check_fresh_descriptor(&current, session)?;
        current
    };
    current.verify_locked(session).await?;
    Ok(current)
}

fn relationships(table: &Table) -> impl Iterator<Item = &ForeignKey> {
    table.foreign_keys.iter().filter(|fk| {
        fk.builder_enforced
            && !fk.columns.is_empty()
            && fk.columns.iter().all(|pair| {
                pair.native_equality
                    && pair.builder_equality
                    && table.column(pair.source).is_some_and(|column| {
                        column.selectable
                            && column.comparable()
                            && (column.type_oid == pair.target_type_oid
                                || matches!(column.type_oid, 20 | 21 | 23)
                                    && matches!(pair.target_type_oid, 20 | 21 | 23))
                    })
            })
    })
}

impl BuilderCatalog {
    pub fn source(&self) -> &Table {
        &self.source
    }

    pub fn target(&self) -> Option<&Table> {
        self.target.as_ref()
    }

    pub fn foreign_key(&self) -> Option<&ForeignKey> {
        self.relationships()
            .find(|fk| Some(fk.oid) == self.selected)
    }

    pub fn relationships(&self) -> impl Iterator<Item = &ForeignKey> {
        relationships(&self.source)
    }

    /// Revalidate all retained columns and grants, including target columns
    /// outside the foreign key. Call immediately before handing off a draft.
    pub async fn verify(&self, session: &mut Session) -> Result<(), TableError> {
        let mut read = ReadTransaction::begin(session).await?;
        let result = async {
            checked_relation(&self.source, read.session).await?;
            if let Some(target) = &self.target
                && target.oid != self.source.oid
            {
                checked_relation(target, read.session).await?;
            }
            Ok(())
        }
        .await;
        read.finish(result).await
    }

    /// Field-level aggregates offered by this version of the PostgreSQL builder.
    /// COUNT accepts any visible value. Other aggregates require an explicitly
    /// supported builtin overload; domains and extension types stay selectable.
    pub fn aggregates(column: &TableColumn) -> Vec<Aggregate> {
        [
            Aggregate::Count,
            Aggregate::Sum,
            Aggregate::Avg,
            Aggregate::Min,
            Aggregate::Max,
        ]
        .into_iter()
        .filter(|kind| aggregate_type(column, *kind).is_some())
        .collect()
    }

    fn column(&self, field: BuilderField) -> Result<&TableColumn, BuilderError> {
        let table = match field.side {
            BuilderSide::Source => &self.source,
            BuilderSide::Target => self.target.as_ref().ok_or(BuilderError::Field)?,
        };
        table
            .column(field.column)
            .filter(|c| c.selectable)
            .ok_or(BuilderError::Field)
    }

    pub fn compile(&self, query: &BuilderQuery) -> Result<String, TableError> {
        self.preview(query).map(|preview| preview.sql)
    }

    pub fn preview(&self, query: &BuilderQuery) -> Result<BuilderPreview, TableError> {
        if !(1..=64).contains(&query.projections.len())
            || query.filters.len() > 16
            || query.order.len() > 8
            || !(1..=1000).contains(&query.limit)
        {
            return Err(BuilderError::Limits.into());
        }
        if query.join.map(|join| join.foreign_key) != self.selected {
            return Err(BuilderError::Join.into());
        }

        let mut outputs = Vec::with_capacity(query.projections.len());
        let mut labels = HashSet::new();
        let mut grouped_fields = HashSet::new();
        let mut groups = Vec::new();
        let mut sortable = Vec::with_capacity(query.projections.len());
        let mut columns = Vec::with_capacity(query.projections.len());
        for projection in &query.projections {
            let output = self.project(projection, query.grouped)?;
            if !labels.insert(output.label.clone()) {
                return Err(BuilderError::Alias.into());
            }
            if query.grouped
                && let Some(field) = output.bare
                && grouped_fields.insert(field)
            {
                groups.push(output.expression.clone());
            }
            outputs.push(format!("{} AS {}", output.expression, quote(&output.label)));
            sortable.push(output.sortable);
            columns.push(Column {
                name: output.label,
                native_type: output.native_type,
            });
        }
        let mut sql = format!(
            "SELECT\n    {}\nFROM {} AS s",
            outputs.join(",\n    "),
            self.source.qualified_name()
        );
        if let Some(join) = query.join {
            self.append_join(&mut sql, join.kind)?;
        }

        let mut predicates = Vec::with_capacity(query.filters.len());
        let mut budget = 64 * 1024;
        for filter in &query.filters {
            predicates.push(self.predicate(filter, &mut budget)?);
        }
        if !predicates.is_empty() {
            write!(sql, "\nWHERE {}", predicates.join("\n  AND ")).expect("String write");
        }
        if !groups.is_empty() {
            write!(sql, "\nGROUP BY {}", groups.join(", ")).expect("String write");
        }
        let mut seen = HashSet::new();
        let mut order = Vec::new();
        for sort in &query.order {
            let index = sort.projection.checked_sub(1).ok_or(BuilderError::Sort)?;
            if sortable.get(usize::from(index)) != Some(&true) || !seen.insert(index) {
                return Err(BuilderError::Sort.into());
            }
            let direction = if sort.descending { "DESC" } else { "ASC" };
            let nulls = if sort.nulls_first { "FIRST" } else { "LAST" };
            order.push(format!("{} {direction} NULLS {nulls}", sort.projection));
        }
        if !order.is_empty() {
            write!(sql, "\nORDER BY {}", order.join(", ")).expect("String write");
        }
        write!(sql, "\nLIMIT {};", query.limit).expect("String write");
        Ok(BuilderPreview { sql, columns })
    }

    fn predicate(&self, filter: &BuilderFilter, budget: &mut usize) -> Result<String, TableError> {
        let column = self.column(filter.field)?;
        let expression = field_sql(filter.field.side, column);
        let operator = match filter.operator {
            FilterOperator::IsNull | FilterOperator::IsNotNull => {
                if filter.value.is_some() {
                    return Err(TableError::InvalidInput);
                }
                let null_test = if filter.operator == FilterOperator::IsNull {
                    "IS NULL"
                } else {
                    "IS NOT NULL"
                };
                return Ok(format!("{expression} {null_test}"));
            }
            FilterOperator::Eq => "=",
            FilterOperator::Ne => "<>",
            FilterOperator::Lt => "<",
            FilterOperator::Le => "<=",
            FilterOperator::Gt => ">",
            FilterOperator::Ge => ">=",
            FilterOperator::Contains => return Err(TableError::Unsupported),
        };
        if !column.comparable() {
            return Err(TableError::Unsupported);
        }
        let value = filter.value.as_ref().ok_or(TableError::InvalidInput)?;
        let literal = literal::typed(column, value, budget)?;
        Ok(format!(
            "{expression} OPERATOR(pg_catalog.{operator}) {literal}"
        ))
    }

    fn project(
        &self,
        projection: &BuilderProjection,
        grouped: bool,
    ) -> Result<Output, BuilderError> {
        let aggregate = projection.aggregate;
        if aggregate != Aggregate::Field && !grouped {
            return Err(BuilderError::Group);
        }
        let (expression, default, bare, sortable, native_type) = match (aggregate, projection.field)
        {
            (Aggregate::CountRows, None) => (
                "pg_catalog.count(*)".into(),
                "count_rows".into(),
                None,
                true,
                "bigint",
            ),
            (Aggregate::CountRows, Some(_)) | (_, None) => return Err(BuilderError::Field),
            (kind, Some(field)) => {
                let column = self.column(field)?;
                let expression = field_sql(field.side, column);
                if kind == Aggregate::Field {
                    if grouped && !column.comparable() {
                        return Err(BuilderError::Group);
                    }
                    (
                        expression,
                        column.name.clone(),
                        Some(field),
                        column.comparable(),
                        column.native_type.as_str(),
                    )
                } else {
                    let native_type =
                        aggregate_type(column, kind).ok_or(BuilderError::Aggregate)?;
                    let name = match kind {
                        Aggregate::Count => "count",
                        Aggregate::Sum => "sum",
                        Aggregate::Avg => "avg",
                        Aggregate::Min => "min",
                        Aggregate::Max => "max",
                        Aggregate::Field | Aggregate::CountRows => unreachable!(),
                    };
                    (
                        format!("pg_catalog.{name}({expression})"),
                        format!("{name}_{}", column.name),
                        None,
                        true,
                        native_type,
                    )
                }
            }
        };
        let label = projection.alias.as_deref().unwrap_or(&default);
        if label.is_empty() || label.len() > 63 || label.contains('\0') {
            return Err(BuilderError::Alias);
        }
        Ok(Output {
            expression,
            label: label.to_owned(),
            bare,
            sortable,
            native_type: native_type.to_owned(),
        })
    }

    fn append_join(&self, sql: &mut String, kind: BuilderJoinKind) -> Result<(), BuilderError> {
        let fk = self.foreign_key().ok_or(BuilderError::Join)?;
        let target = self.target.as_ref().ok_or(BuilderError::Join)?;
        let mut pairs = Vec::with_capacity(fk.columns.len());
        for pair in &fk.columns {
            let source = self.source.column(pair.source).ok_or(BuilderError::Join)?;
            let referenced = target.column(pair.target).ok_or(BuilderError::Join)?;
            // pg_constraint.conpfeqop is declared in PK = FK argument order.
            pairs.push(format!(
                "r.{} OPERATOR(pg_catalog.=) s.{}",
                referenced.quoted_name(),
                source.quoted_name()
            ));
        }
        let join = match kind {
            BuilderJoinKind::Inner => "INNER",
            BuilderJoinKind::Left => "LEFT",
        };
        write!(
            sql,
            "\n{join} JOIN {} AS r\n    ON {}",
            target.qualified_name(),
            pairs.join("\n   AND ")
        )
        .expect("String write");
        Ok(())
    }
}

fn field_sql(side: BuilderSide, column: &TableColumn) -> String {
    let alias = match side {
        BuilderSide::Source => "s",
        BuilderSide::Target => "r",
    };
    format!("{alias}.{}", column.quoted_name())
}

struct Output {
    expression: String,
    label: String,
    bare: Option<BuilderField>,
    sortable: bool,
    native_type: String,
}

/// PostgreSQL's builtin aggregate signatures. An aggregate returning its input
/// type does not propagate the input column's typmod. VARCHAR and NAME resolve
/// to the TEXT extrema overload, whereas BPCHAR has its own overload.
fn aggregate_type(column: &TableColumn, aggregate: Aggregate) -> Option<&str> {
    if !column.selectable {
        return None;
    }
    if aggregate == Aggregate::Count {
        return Some("bigint");
    }
    if column.type_schema != "pg_catalog" {
        return None;
    }
    let ty = Type::from_oid(column.type_oid)?;
    builtin_aggregate_type(ty, aggregate, &column.unmodified_type)
}

fn builtin_aggregate_type(ty: Type, aggregate: Aggregate, unmodified_type: &str) -> Option<&str> {
    match (aggregate, ty) {
        (Aggregate::Sum, Type::INT2 | Type::INT4) => Some("bigint"),
        (Aggregate::Sum, Type::INT8 | Type::NUMERIC)
        | (Aggregate::Avg, Type::INT2 | Type::INT4 | Type::INT8 | Type::NUMERIC) => Some("numeric"),
        (Aggregate::Sum, Type::FLOAT4) => Some("real"),
        (Aggregate::Sum, Type::FLOAT8) | (Aggregate::Avg, Type::FLOAT4 | Type::FLOAT8) => {
            Some("double precision")
        }
        (Aggregate::Sum | Aggregate::Avg, Type::INTERVAL) => Some("interval"),
        (Aggregate::Sum, Type::MONEY) => Some("money"),
        (Aggregate::Min | Aggregate::Max, Type::VARCHAR | Type::NAME) => Some("text"),
        (Aggregate::Min | Aggregate::Max, Type::CIDR) => Some("inet"),
        (
            Aggregate::Min | Aggregate::Max,
            Type::INT2
            | Type::INT4
            | Type::INT8
            | Type::OID
            | Type::FLOAT4
            | Type::FLOAT8
            | Type::NUMERIC
            | Type::BPCHAR
            | Type::TEXT
            | Type::DATE
            | Type::TIME
            | Type::TIMESTAMP
            | Type::TIMESTAMPTZ
            | Type::TIMETZ
            | Type::INTERVAL
            | Type::MONEY
            | Type::INET
            | Type::TID
            | Type::PG_LSN
            | Type::XID8,
        ) => Some(unmodified_type),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregate_preview_preserves_postgres_promotions_and_removes_typmods() {
        for (ty, base, op, expected) in [
            (Type::INT8, "bigint", Aggregate::Sum, "numeric"),
            (Type::INT4, "integer", Aggregate::Sum, "bigint"),
            (Type::FLOAT4, "real", Aggregate::Avg, "double precision"),
            (Type::FLOAT4, "real", Aggregate::Sum, "real"),
            (Type::NUMERIC, "numeric", Aggregate::Max, "numeric"),
            (Type::NAME, "name", Aggregate::Min, "text"),
            (Type::VARCHAR, "character varying", Aggregate::Max, "text"),
            (Type::BPCHAR, "bpchar", Aggregate::Min, "bpchar"),
            (Type::MONEY, "money", Aggregate::Sum, "money"),
        ] {
            assert_eq!(builtin_aggregate_type(ty, op, base), Some(expected));
        }
        assert_eq!(
            builtin_aggregate_type(Type::MONEY, Aggregate::Avg, "money"),
            None
        );
    }
}
