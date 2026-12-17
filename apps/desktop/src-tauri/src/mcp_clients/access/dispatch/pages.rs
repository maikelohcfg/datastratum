//! Keyset pagination over live, already-authorized discovery entries. A SQL grant
//! travels on the same page as its connection. No cursor confers authority.
use super::{
    CHANGED, MAX_ASSISTANT_RESPONSE, MAX_PAGE, METADATA_UNAVAILABLE, Result, TOO_LARGE, bounded,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(super) struct Page<'a> {
    pub(super) after: Option<&'a str>,
    limit: usize,
}

struct Entry {
    id: String,
    item: Option<Value>,
    sql: Option<Value>,
}

fn array(response: &mut Value, key: &str) -> Result<Vec<Value>> {
    response
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .ok_or_else(|| METADATA_UNAVAILABLE.into())
}

fn key(item: &Value, field: &str) -> Result<String> {
    item[field]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| METADATA_UNAVAILABLE.into())
}

impl<'a> Page<'a> {
    pub(super) fn new(after: Option<&'a str>, limit: Option<u16>) -> Self {
        Self {
            after,
            limit: usize::from(limit.unwrap_or(MAX_PAGE)),
        }
    }

    pub(super) fn apply(self, mut response: Value, field: &str) -> Result<Value> {
        let mut sql = BTreeMap::new();
        if field == "connections" {
            for grant in array(&mut response, "sqlGrants")? {
                sql.insert(key(&grant, "grant")?, grant);
            }
        }
        let mut entries = Vec::new();
        for item in array(&mut response, field)? {
            entries.push(Entry {
                id: key(
                    &item,
                    if field == "grants" {
                        "grant"
                    } else {
                        "connection"
                    },
                )?,
                sql: item["sqlGrant"].as_str().and_then(|id| sql.remove(id)),
                item: Some(item),
            });
        }
        // SQL-only grants created through the original permission panel have
        // no connection handle. Preserve them as independently pageable rows.
        entries.extend(sql.into_iter().map(|(id, grant)| Entry {
            id,
            item: None,
            sql: Some(grant),
        }));
        entries.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        let start = match self.after {
            Some(id) => {
                entries
                    .binary_search_by(|entry| entry.id.as_str().cmp(id))
                    .map_err(|_| CHANGED)?
                    + 1
            }
            None => 0,
        };
        // Reserve the continuation fields and array separators before adding
        // any item. Measure the encoded byte count, including JSON escaping.
        let mut bytes = encoded_len(&response)? + 96;
        let mut last = None;
        for (index, entry) in entries.into_iter().skip(start).enumerate() {
            let mut next_bytes = bytes;
            for value in entry.item.iter().chain(&entry.sql) {
                next_bytes += encoded_len(value)? + 1;
            }
            if index >= self.limit || next_bytes > MAX_ASSISTANT_RESPONSE {
                let cursor = last.ok_or(TOO_LARGE)?;
                response["truncated"] = json!(true);
                response["nextAfter"] = Value::String(cursor);
                break;
            }
            if let Some(item) = entry.item {
                response[field]
                    .as_array_mut()
                    .ok_or(METADATA_UNAVAILABLE)?
                    .push(item);
            }
            if let Some(grant) = entry.sql {
                response["sqlGrants"]
                    .as_array_mut()
                    .ok_or(METADATA_UNAVAILABLE)?
                    .push(grant);
            }
            bytes = next_bytes;
            last = Some(entry.id);
        }
        Ok(response)
    }
}

fn encoded_len(value: &impl serde::Serialize) -> Result<usize> {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .map_err(|_| METADATA_UNAVAILABLE.into())
}

pub(in crate::mcp_clients) fn sql(
    raw: &str,
    after: Option<&str>,
    limit: Option<u16>,
) -> Result<String> {
    let response = serde_json::from_str(raw).map_err(|_| METADATA_UNAVAILABLE)?;
    bounded(&Page::new(after, limit).apply(response, "grants")?)
}

pub(in crate::mcp_clients) fn sql_error(error: &str) -> datastratum_mcp_bridge::Denial {
    match error {
        CHANGED | TOO_LARGE => super::denial(error),
        _ => crate::mcp_clients::denied(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_keeps_linked_sql_on_its_page_and_retains_standalone_grants() {
        let all = json!({
            "connections":[{"connection":"b","sqlGrant":"y"},{"connection":"a","sqlGrant":"z"}],
            "sqlGrants":[{"grant":"x"},{"grant":"y"},{"grant":"z"}],
            "status":"ready"
        });
        let first = Page::new(None, Some(1))
            .apply(all.clone(), "connections")
            .unwrap();
        assert_eq!(first["connections"][0]["connection"], "a");
        assert_eq!(first["sqlGrants"], json!([{"grant":"z"}]));
        assert_eq!(first["nextAfter"], "a");
        let rest = Page::new(Some("a"), Some(2))
            .apply(all.clone(), "connections")
            .unwrap();
        assert_eq!(
            rest["connections"],
            json!([{"connection":"b","sqlGrant":"y"}])
        );
        assert_eq!(rest["sqlGrants"], json!([{"grant":"y"},{"grant":"x"}]));
        assert!(rest.get("nextAfter").is_none());
        assert!(
            Page::new(Some("retired"), None)
                .apply(all, "connections")
                .is_err()
        );
    }

    #[test]
    fn escaped_names_reach_byte_limit_before_row_limit() {
        let all = json!({"databases": (0..25).map(|id|json!({
            "connection":format!("{id:036}"),"database":"\n".repeat(1000)
        })).collect::<Vec<_>>()});
        let first = Page::new(None, None)
            .apply(all.clone(), "databases")
            .unwrap();
        assert!(bounded(&first).is_ok());
        assert_eq!(first["truncated"], true);
        let rest = Page::new(first["nextAfter"].as_str(), None)
            .apply(all, "databases")
            .unwrap();
        assert_eq!(
            first["databases"].as_array().unwrap().len()
                + rest["databases"].as_array().unwrap().len(),
            25
        );
    }
}
