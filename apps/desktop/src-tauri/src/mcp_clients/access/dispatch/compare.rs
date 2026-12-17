use super::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Comparison {
    pub connection: String,
    pub reference: String,
    pub namespace: Option<String>,
    pub reference_namespace: Option<String>,
    pub object: Option<ObjectRef>,
}

pub(super) async fn compare<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    comparison: Comparison,
    send: &mut SendResponse<'_>,
) -> Result<()> {
    let clients = app.state::<McpClients>();
    let workspaces = app.state::<Workspaces>();
    let (left_request, right_request, basis) = comparison.requests()?;
    let (shares, start_epoch) = clients.access(|registry, now| {
        let require = |id: &str, request: &CatalogRequest| {
            current_share(
                registry,
                session,
                id,
                Some("compare_schemas"),
                &clients.clock,
                now,
            )?;
            current_share(
                registry,
                session,
                id,
                Some(request.operation()),
                &clients.clock,
                now,
            )
        };
        Ok((
            [
                require(&comparison.connection, &left_request)?,
                require(&comparison.reference, &right_request)?,
            ],
            registry.activity_epoch(session)?,
        ))
    })?;
    for share in &shares {
        if share.binding.check(&workspaces).await.is_err() {
            clients.access(|registry, _| {
                registry.end_access(
                    &share.view.id,
                    "stale",
                    "Database access connection changed",
                )
            })?;
            return Err(CHANGED.into());
        }
    }

    let _permit = clients.readers.try_acquire_many(2).map_err(|_| BUSY)?;
    let left_owner = workspaces.get(shares[0].binding.workspace).ok_or(CHANGED)?;
    let same_window = shares[1].binding.belongs_to(left_owner.owner());
    let epoch = match clients.access(|registry, now| {
        registry.check_activity(session, start_epoch)?;
        registry.preflight(
            session,
            "compare_schemas",
            &shares,
            &comparison,
            None,
            same_window,
            &clients.clock,
            now,
        )
    })? {
        Admission::Proceed(epoch) => epoch,
        Admission::Hold(response) => {
            return send(&response)
                .then_some(())
                .ok_or_else(|| DELIVERY_FAILED.into());
        }
    };
    let (left, right) = tokio::join!(
        shares[0].binding.read(
            &workspaces,
            shares[0].view.options.objects.as_deref(),
            left_request
        ),
        shares[1].binding.read(
            &workspaces,
            shares[1].view.options.objects.as_deref(),
            right_request
        ),
    );
    let left = left.map_err(metadata_error)?;
    let right = right.map_err(metadata_error)?;
    let mut value = differences(&left, &right, basis)?;
    value["connection"] = json!(comparison.connection);
    value["reference"] = json!(comparison.reference);
    value["engine"] = json!(shares[0].binding.engine);
    value["referenceEngine"] = json!(shares[1].binding.engine);
    if matches!(basis, Basis::Columns) {
        value["comparison"] = json!(
            "Native column metadata, including each engine's own type and nullability fields. A difference does not establish incompatibility."
        );
    }
    value["namespace"] = json!(comparison.namespace.as_deref().or_else(|| {
        comparison
            .object
            .as_ref()
            .map(|object| object.namespace.as_str())
    }));
    value["referenceNamespace"] = json!(comparison.reference_namespace.as_deref().or_else(|| {
        comparison
            .object
            .as_ref()
            .map(|object| object.namespace.as_str())
    }));
    value["object"] = json!(comparison.object);
    publish(app, session, &shares, "compare_schemas", value, epoch, send).await
}

impl Comparison {
    fn requests(&self) -> Result<(CatalogRequest, CatalogRequest, Basis)> {
        if let Some(subject) = &self.object {
            if self
                .namespace
                .as_ref()
                .is_some_and(|namespace| namespace != &subject.namespace)
            {
                return Err(INVALID.into());
            }
            let first = object(subject.clone());
            let reference = McpAccessObject {
                namespace: self
                    .reference_namespace
                    .clone()
                    .unwrap_or_else(|| first.namespace.clone()),
                ..first.clone()
            };
            let describe = |object| CatalogRequest::DescribeObject {
                object,
                after: None,
                limit: MAX_PAGE,
            };
            Ok((describe(first), describe(reference), Basis::Columns))
        } else {
            let list = |namespace: &Option<String>| CatalogRequest::ListObjects {
                namespace: namespace.clone().unwrap_or_default(),
                after: None,
                limit: MAX_PAGE,
            };
            Ok((
                list(&self.namespace),
                list(&self.reference_namespace),
                Basis::Objects,
            ))
        }
    }
}

#[derive(Clone, Copy)]
enum Basis {
    Columns,
    Objects,
}

fn named(page: &Value) -> Result<BTreeMap<&str, &Value>> {
    let items = page["items"].as_array().ok_or(METADATA_UNAVAILABLE)?;
    if items.len() > usize::from(MAX_PAGE) {
        return Err(METADATA_UNAVAILABLE.into());
    }
    let mut entries = BTreeMap::new();
    for item in items {
        let name = item["name"].as_str().ok_or(METADATA_UNAVAILABLE)?;
        if entries.insert(name, item).is_some() {
            return Err(METADATA_UNAVAILABLE.into());
        }
    }
    Ok(entries)
}

fn differences(left_page: &Value, reference_page: &Value, basis: Basis) -> Result<Value> {
    let left = named(left_page)?;
    let reference = named(reference_page)?;
    let incomplete =
        |page: &Value| page["truncated"].as_bool() != Some(false) || !page["nextAfter"].is_null();
    let left_incomplete = incomplete(left_page);
    let reference_incomplete = incomplete(reference_page);
    let names = left.keys().chain(reference.keys()).collect::<BTreeSet<_>>();
    let mut changes = Vec::new();
    for name in names {
        match (left.get(name), reference.get(name)) {
            (Some(left), Some(reference)) => {
                let changed = match basis {
                    Basis::Columns => left != reference,
                    Basis::Objects => left["kind"] != reference["kind"],
                };
                if changed {
                    changes.push(json!({"name":name,"change":"different","left":left,"reference":reference}));
                }
            }
            (Some(left), None) => changes.push(json!({
                "name":name,"change":if reference_incomplete { "unmatchedInReferencePage" } else { "onlyInLeftScope" },"left":left,
            })),
            (None, Some(reference)) => changes.push(json!({
                "name":name,"change":if left_incomplete { "unmatchedInLeftPage" } else { "onlyInReferenceScope" },"reference":reference,
            })),
            (None, None) => unreachable!("name came from one of the pages"),
        }
    }
    Ok(json!({
        "basis":match basis { Basis::Columns => "columns", Basis::Objects => "objectInventory" },
        "changes":changes,
        "leftCount":left.len(),
        "referenceCount":reference.len(),
        "truncated":left_incomplete || reference_incomplete,
        "scope":"Only metadata visible to each grant was compared."
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(items: Value, truncated: bool) -> Value {
        json!({"items":items,"truncated":truncated,"nextAfter":if truncated { Some("cursor") } else { None }})
    }

    #[test]
    fn inventory_compares_names_and_kinds_across_namespaces() {
        let left = page(
            json!([
                {"namespace":"one","name":"same","kind":"table"},
                {"namespace":"one","name":"changed","kind":"view"},
                {"namespace":"one","name":"left_only","kind":"table"},
            ]),
            false,
        );
        let right = page(
            json!([
                {"namespace":"two","name":"same","kind":"table"},
                {"namespace":"two","name":"changed","kind":"table"},
            ]),
            true,
        );
        let result = differences(&left, &right, Basis::Objects).unwrap();
        assert_eq!(result["truncated"], true);
        let changes = result["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0]["name"], "changed");
        assert_eq!(changes[0]["change"], "different");
        assert_eq!(changes[1]["change"], "unmatchedInReferencePage");
    }

    #[test]
    fn column_scope_records_native_type_changes_and_rejects_duplicate_names() {
        let left = page(
            json!([{"name":"amount","nativeType":"decimal(38,18)","nullable":false}]),
            false,
        );
        let right = page(
            json!([{"name":"amount","nativeType":"decimal(65,30)","nullable":true}]),
            false,
        );
        let result = differences(&left, &right, Basis::Columns).unwrap();
        assert_eq!(result["changes"][0]["left"]["nativeType"], "decimal(38,18)");
        assert_eq!(
            result["changes"][0]["reference"]["nativeType"],
            "decimal(65,30)"
        );
        let invalid = page(json!([{"name":"amount"},{"name":"amount"}]), false);
        assert!(differences(&left, &invalid, Basis::Columns).is_err());
    }
}
