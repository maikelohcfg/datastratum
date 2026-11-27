//! Translate a DuckDB-parsed SELECT tree to a query on the tab's temporary
//! projection. Never prepare the user's SQL against an unrestricted catalog.
use super::{Editor, Failure, QueryError};
use crate::{Engine, literal};
use serde_json::{Value as Json, json};

fn require(test: bool) -> Result<(), QueryError> {
    if test {
        Ok(())
    } else {
        Err(QueryError::scope())
    }
}
fn empty(v: &Json) -> bool {
    v.as_array().is_some_and(Vec::is_empty)
}
fn scalar(engine: &Engine, query: &str, bytes: usize) -> Result<String, QueryError> {
    let (mut result, limited) = engine
        .strings(query, 1, 1, bytes)
        .map_err(QueryError::native)?;
    if limited {
        return Err(QueryError::limit());
    }
    result
        .pop()
        .and_then(|mut r| r.pop())
        .flatten()
        .ok_or_else(QueryError::limit)
}
pub(super) fn tree(engine: &Engine, sql: &str) -> Result<Json, QueryError> {
    let query = format!(
        "SELECT system.main.json_serialize_sql({})::VARCHAR",
        literal(sql)
    );
    let raw = scalar(engine, &query, 1024 * 1024)?;
    let tree: Json = serde_json::from_str(&raw).map_err(|_| QueryError::limit())?;
    require(tree["error"] == false && tree["statements"].as_array().is_some_and(|v| v.len() == 1))?;
    Ok(tree)
}
pub(super) fn normalize_locations(v: &mut Json) {
    match v {
        Json::Object(map) => {
            map.remove("query_location");
            for value in map.values_mut() {
                normalize_locations(value);
            }
        }
        Json::Array(items) => {
            for value in items {
                normalize_locations(value);
            }
        }
        _ => {}
    }
}

fn constant(expr: &mut Json) -> Result<(), QueryError> {
    require(expr["type"] == "VALUE_CONSTANT")?;
    let ty = &expr["value"]["type"];
    match ty["id"].as_str() {
        Some(
            "NULL" | "VARCHAR" | "BOOLEAN" | "INTEGER" | "BIGINT" | "HUGEINT" | "UHUGEINT"
            | "DECIMAL",
        ) => Ok(()),
        Some("DOUBLE" | "FLOAT") => {
            // The native SQL printer emits 1e0 as 1.0, which DuckDB would reparse
            // as DECIMAL. Preserve the IEEE value and its original logical type,
            // including negative zero, across that second parse.
            let value = expr["value"]["value"]
                .as_number()
                .ok_or_else(QueryError::scope)?;
            let location = &expr["query_location"];
            *expr = json!({
                "class": "CAST", "type": "OPERATOR_CAST", "alias": expr["alias"],
                "query_location": location, "cast_type": ty, "try_cast": false,
                "child": { "class": "CONSTANT", "type": "VALUE_CONSTANT", "alias": "",
                    "query_location": location, "value": { "type": {"id":"VARCHAR","type_info":null},
                        "is_null": false, "value": value.to_string() } }
            });
            Ok(())
        }
        _ => Err(QueryError::scope()),
    }
}

struct Relation<'a> {
    source: &'a Editor,
    has_from: bool,
    qualifier: String,
    aliases: Vec<String>,
    missing: Vec<String>,
}
impl Relation<'_> {
    fn column(&mut self, item: &mut Json, order: bool) -> Result<(), QueryError> {
        let names = item["column_names"]
            .as_array()
            .ok_or_else(QueryError::scope)?;
        require((1..=2).contains(&names.len()))?;
        let name = names
            .last()
            .and_then(Json::as_str)
            .ok_or_else(QueryError::scope)?
            .to_owned();
        require(name.len() <= 4096)?;
        if order && names.len() == 1 && self.aliases.iter().any(|a| a.eq_ignore_ascii_case(&name)) {
            // ORDER BY may reference an output alias. It is one of the admitted SELECT expressions.
            return Ok(());
        }
        require(self.has_from)?;
        if names.len() == 2 {
            require(
                names[0]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&self.qualifier)),
            )?;
        }
        if !self
            .source
            .columns
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&name))
        {
            self.missing.push(name.clone());
        }
        item["column_names"] = json!(["ds_rows", name]);
        Ok(())
    }
    fn expression(
        &mut self,
        e: &mut Json,
        aggregate: bool,
        order: bool,
        depth: usize,
    ) -> Result<(), QueryError> {
        if depth > 24 {
            return Err(QueryError::limit());
        }
        let class = e["class"].as_str().ok_or_else(QueryError::scope)?;
        match class {
            "COLUMN_REF" => self.column(e, order),
            "CONSTANT" => constant(e),
            "CAST" => {
                // DuckDB encodes the TRUE/FALSE tokens as casts of constant text.
                require(
                    e["cast_type"]["id"] == "BOOLEAN"
                        && e["try_cast"] == false
                        && e["child"]["class"] == "CONSTANT",
                )?;
                self.expression(&mut e["child"], false, false, depth + 1)
            }
            "FUNCTION" if aggregate => {
                require(
                    e["catalog"] == ""
                        && e["schema"] == ""
                        && e["filter"].is_null()
                        && e["export_state"] == false
                        && e["is_operator"] == false
                        && e["distinct"] == false
                        && empty(&e["order_bys"]["orders"]),
                )?;
                let name = e["function_name"]
                    .as_str()
                    .ok_or_else(QueryError::scope)?
                    .to_owned();
                let children = e["children"].as_array_mut().ok_or_else(QueryError::scope)?;
                match name.as_str() {
                    "sum" | "count" if children.len() == 1 => {
                        self.expression(&mut children[0], false, false, depth + 1)?
                    }
                    "count_star" if children.is_empty() => {}
                    _ => return Err(QueryError::scope()),
                }
                e["catalog"] = json!("system");
                e["schema"] = json!("main");
                Ok(())
            }
            _ => Err(QueryError::scope()),
        }
    }
    fn predicate(&mut self, e: &mut Json, depth: usize) -> Result<(), QueryError> {
        if depth > 24 {
            return Err(QueryError::limit());
        }
        match e["class"].as_str() {
            Some("CONJUNCTION") => {
                require(matches!(
                    e["type"].as_str(),
                    Some("CONJUNCTION_AND" | "CONJUNCTION_OR")
                ))?;
                for c in e["children"].as_array_mut().ok_or_else(QueryError::scope)? {
                    self.predicate(c, depth + 1)?;
                }
            }
            Some("COMPARISON") => {
                require(matches!(
                    e["type"].as_str(),
                    Some(
                        "COMPARE_EQUAL"
                            | "COMPARE_NOTEQUAL"
                            | "COMPARE_LESSTHAN"
                            | "COMPARE_GREATERTHAN"
                            | "COMPARE_LESSTHANOREQUALTO"
                            | "COMPARE_GREATERTHANOREQUALTO"
                    )
                ))?;
                self.expression(&mut e["left"], false, false, depth + 1)?;
                self.expression(&mut e["right"], false, false, depth + 1)?;
            }
            Some("OPERATOR") => {
                require(
                    matches!(
                        e["type"].as_str(),
                        Some("OPERATOR_IS_NULL" | "OPERATOR_IS_NOT_NULL")
                    ) && e["children"].as_array().is_some_and(|v| v.len() == 1),
                )?;
                self.expression(&mut e["children"][0], false, false, depth + 1)?;
            }
            _ => return Err(QueryError::scope()),
        }
        Ok(())
    }
}

pub(super) struct Admitted {
    pub sql: String,
    pub missing: Vec<String>,
}
pub(super) fn translate(editor: &Editor, mut ast: Json) -> Result<Admitted, QueryError> {
    let stmt = &mut ast["statements"][0];
    require(empty(&stmt["named_param_map"]))?;
    let n = &mut stmt["node"];
    require(
        n["type"] == "SELECT_NODE"
            && empty(&n["cte_map"]["map"])
            && n["aggregate_handling"] == "STANDARD_HANDLING"
            && n["having"].is_null()
            && n["sample"].is_null()
            && n["qualify"].is_null(),
    )?;
    let from = &mut n["from_table"];
    let has_from = from["type"] == "BASE_TABLE";
    let mut qualifier = String::new();
    if has_from {
        let schema = from["schema_name"].as_str().ok_or_else(QueryError::scope)?;
        let table = from["table_name"].as_str().ok_or_else(QueryError::scope)?;
        require(
            (schema.is_empty() || (editor.table.is_some() && schema.eq_ignore_ascii_case("main")))
                && table.eq_ignore_ascii_case(
                    editor
                        .table
                        .as_ref()
                        .map_or("selected_file", |t| t.name.as_str()),
                )
                && from["catalog_name"] == ""
                && empty(&from["column_name_alias"])
                && from["at_clause"].is_null()
                && from["sample"].is_null(),
        )?;
        qualifier = from["alias"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(table)
            .into();
        from["catalog_name"] = json!("temp");
        from["schema_name"] = json!("main");
        from["table_name"] = json!(editor.view());
        from["alias"] = json!("ds_rows");
    } else {
        require(from["type"] == "EMPTY")?;
    }
    let mut scope = Relation {
        source: editor,
        has_from,
        qualifier,
        aliases: Vec::new(),
        missing: Vec::new(),
    };
    let list = n["select_list"]
        .as_array_mut()
        .ok_or_else(QueryError::scope)?;
    if list.len() > 64 {
        return Err(QueryError::limit());
    }
    for e in list {
        if let Some(alias) = e["alias"].as_str().filter(|a| !a.is_empty()) {
            if alias.len() > 4096 {
                return Err(QueryError::limit());
            }
            scope.aliases.push(alias.into());
        }
        if e["class"] == "STAR" {
            require(
                has_from
                    && e["relation_name"] == ""
                    && empty(&e["exclude_list"])
                    && empty(&e["replace_list"])
                    && empty(&e["qualified_exclude_list"])
                    && empty(&e["rename_list"])
                    && e["columns"] == false
                    && e["expr"].is_null(),
            )?;
            if editor.partial {
                return Err(QueryError::new(
                    Failure::Limit,
                    "Select individual stored columns within this table's column limit.",
                ));
            }
        } else {
            scope.expression(e, true, false, 0)?;
        }
    }
    if !n["where_clause"].is_null() {
        scope.predicate(&mut n["where_clause"], 0)?;
    }
    // Only ordinary grouping on a list of source columns. More elaborate
    // GROUPING SETS syntax requires its own handling and resource contract.
    let group_count = n["group_expressions"]
        .as_array()
        .ok_or_else(QueryError::scope)?
        .len();
    if group_count > 0 {
        require(
            group_count <= 64 && n["group_sets"] == json!([(0..group_count).collect::<Vec<_>>()]),
        )?;
        for e in n["group_expressions"].as_array_mut().unwrap() {
            require(e["class"] == "COLUMN_REF")?;
            scope.column(e, false)?;
        }
    } else {
        require(empty(&n["group_sets"]))?;
    }
    for m in n["modifiers"]
        .as_array_mut()
        .ok_or_else(QueryError::scope)?
    {
        match m["type"].as_str() {
            Some("ORDER_MODIFIER") => {
                for order in m["orders"].as_array_mut().ok_or_else(QueryError::scope)? {
                    require(
                        matches!(
                            order["type"].as_str(),
                            Some("ASCENDING" | "DESCENDING" | "ORDER_DEFAULT")
                        ) && matches!(
                            order["null_order"].as_str(),
                            Some("ORDER_DEFAULT" | "NULLS_FIRST" | "NULLS_LAST")
                        ),
                    )?;
                    scope.expression(&mut order["expression"], false, true, 0)?;
                }
            }
            Some("LIMIT_MODIFIER") => require(
                m["offset"].is_null()
                    && m["limit"]["class"] == "CONSTANT"
                    && m["limit"]["value"]["value"].as_u64().is_some(),
            )?,
            _ => return Err(QueryError::scope()),
        }
    }
    let serialized = serde_json::to_string(&ast).map_err(|_| QueryError::limit())?;
    let sql = scalar(
        &editor.engine,
        &format!(
            "SELECT system.main.json_deserialize_sql({}::JSON)",
            literal(&serialized)
        ),
        super::syntax::MAX_SQL * 2,
    )?;
    Ok(Admitted {
        sql,
        missing: scope.missing,
    })
}
