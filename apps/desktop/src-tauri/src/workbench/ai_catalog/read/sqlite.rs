use super::{Op, Query, definition, object, objects, page};
use crate::workbench::ai_catalog::{INVALID, STALE, UNSUPPORTED};
use datastratum_sqlite::{
    Session,
    catalog::{Error, Object, ObjectKind},
};
use serde_json::{Value, json};

fn describe_object(item: &Object) -> datastratum_core::McpAccessObject {
    object(
        "main",
        &item.name,
        if item.kind == ObjectKind::View {
            "view"
        } else {
            "table"
        },
    )
}

fn native(error: Error) -> String {
    let code = match &error {
        Error::Busy(code) | Error::ModuleUnavailable(code) => Some(*code),
        Error::Unavailable(code) => *code,
        Error::File(error) => error.code,
        _ => None,
    };
    code.map_or_else(
        || error.to_string(),
        |code| format!("{error} [SQLite code {code}]"),
    )
}

pub(super) fn observe(client: &mut Session, query: Query) -> Result<Value, String> {
    if query.op == Op::List {
        if let Some(selected) = query.scoped_objects() {
            for candidate in &selected {
                let found = client
                    .ai_catalog_objects("", Some(&candidate.name), None)
                    .map_err(native)?;
                if found.items.first().map(describe_object).as_ref() != Some(candidate) {
                    return Err(STALE.into());
                }
            }
            return objects(selected, false, query.limit);
        }
        let found = client
            .ai_catalog_objects(&query.search, None, query.after.as_deref())
            .map_err(native)?;
        return objects(
            found.items.iter().map(describe_object).collect(),
            found.has_more,
            query.limit,
        );
    }
    let subject = query.subject()?;
    let found = client
        .ai_catalog_objects("", Some(&subject.name), None)
        .map_err(native)?;
    let current = found.items.first().ok_or(STALE)?;
    query.matches(&describe_object(current))?;
    let name = &subject.name;
    match query.op {
        Op::Describe | Op::Ddl => {
            let offset = u32::try_from(query.offset()?).map_err(|_| INVALID)?;
            let columns = client
                .catalog_columns(found.version, name, offset)
                .map_err(native)?;
            let more = columns.has_more || columns.items.len() > query.limit;
            let items = columns
                .items
                .into_iter()
                .take(query.limit)
                .map(|column| {
                    json!({
                        "name":column.name, "nativeType":column.declared_type,
                        "position":column.cid + 1, "declaredNotNull":column.not_null,
                        "primaryKeyPosition":column.pk_position,
                    })
                })
                .collect::<Vec<_>>();
            let next = more.then(|| (offset as usize + items.len()).to_string());
            let result = page(items, next, more);
            Ok(if query.op == Op::Ddl {
                definition(subject, result)
            } else {
                result
            })
        }
        Op::Indexes => query.offset_page(
            client
                .ai_catalog_indexes(name, found.version)
                .map_err(native)?,
        ),
        Op::Relationships => query.relationships(
            client
                .ai_catalog_relationships(name, found.version)
                .map_err(native)?,
        ),
        Op::Statistics => client
            .ai_catalog_statistics(name, found.version)
            .map_err(native),
        _ => Err(UNSUPPORTED.into()),
    }
}
