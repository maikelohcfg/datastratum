//! Assistant metadata forwarding. All native reads precede the final synchronous
//! handoff, which rechecks both the workspace and this paired socket's exact grant.
use super::Share;
use crate::{
    mcp_clients::{
        self, Audit, Clock, McpClients, Now, Registry, Result, new_id, policy,
        requests::preflight::{Admission, DIFFERENT_WINDOWS},
    },
    workbench::ai_catalog::{CatalogBinding, CatalogRequest},
    workspaces::Workspaces,
};
use datastratum_core::McpAccessObject;
use datastratum_mcp_bridge::{
    AssistantTool, CatalogTool, Denial, MAX_ASSISTANT_RESPONSE, MAX_PAGE, ObjectPage, ObjectRef,
    ObjectRequest,
};
use serde_json::Value;
use tauri::{AppHandle, Manager, Runtime};

mod compare;
mod discovery;
pub(in crate::mcp_clients) mod pages;

type SendResponse<'s> = dyn for<'a> FnMut(&'a str) -> bool + Send + 's;
const CHANGED: &str = "scope_changed";
const NOT_SHARED: &str = "operation_not_shared";
const METADATA_UNAVAILABLE: &str = "metadata_unavailable";
const UNSUPPORTED: &str = "operation_unsupported";
const TIMED_OUT: &str = "request_timeout";
const TOO_LARGE: &str = "result_too_large";
const DELIVERY_FAILED: &str = "delivery_failed";
const BUSY: &str = "request_in_progress";
const INVALID: &str = "invalid_arguments";
const ENDED: &str = "session_ended";
const OBJECT_REQUIRED: &str = "object_required";

fn denial(error: &str) -> Denial {
    Denial::new(match error {
        CHANGED => CHANGED,
        NOT_SHARED => NOT_SHARED,
        METADATA_UNAVAILABLE => METADATA_UNAVAILABLE,
        UNSUPPORTED => UNSUPPORTED,
        TIMED_OUT => TIMED_OUT,
        TOO_LARGE => TOO_LARGE,
        DELIVERY_FAILED => DELIVERY_FAILED,
        BUSY => BUSY,
        INVALID => INVALID,
        ENDED => ENDED,
        OBJECT_REQUIRED => OBJECT_REQUIRED,
        policy::PAUSED => "client_paused",
        DIFFERENT_WINDOWS => "approval_wrong_window",
        _ => CHANGED,
    })
}

fn metadata_error(error: String) -> &'static str {
    // The catalog service's fixed control errors are safe to translate. Engine
    // messages can contain identifiers or result values and stay in the host.
    match error.as_str() {
        "The metadata page exceeds its byte budget. Use a smaller page." => TOO_LARGE,
        "This operation is unavailable on the selected database engine." => UNSUPPORTED,
        "The selected database session changed. Review its access again." => CHANGED,
        "The native metadata read reached its time limit." => TIMED_OUT,
        "This object is outside the reviewed metadata scope." => NOT_SHARED,
        _ => METADATA_UNAVAILABLE,
    }
}

fn session_owner<'a>(registry: &'a Registry, session: &str) -> Result<&'a str> {
    registry.access_client(session).ok_or_else(|| ENDED.into())
}

fn current_share(
    registry: &Registry,
    session: &str,
    connection: &str,
    operation: Option<&str>,
    clock: &Clock,
    now: Now,
) -> Result<Share> {
    session_owner(registry, session)?;
    let share = registry.share(session, connection).map_err(|_| CHANGED)?;
    if clock.remaining(&share.deadline, now) == 0 {
        return Err(CHANGED.into());
    }
    if operation
        .is_some_and(|operation| !share.view.operations.iter().any(|name| name == operation))
    {
        return Err(NOT_SHARED.into());
    }
    Ok(share)
}

fn scope_audit(share: &Share, tool: &'static str, operation: &str) -> Audit {
    Audit {
        operation: Some(operation.into()),
        tool: Some(tool),
        ..share.audit()
    }
}

fn bounded(value: &Value) -> Result<String> {
    let bytes = serde_json::to_string(value).map_err(|_| METADATA_UNAVAILABLE)?;
    if bytes.len() > MAX_ASSISTANT_RESPONSE {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

fn record_audits(registry: &mut Registry, audits: &[Audit], event: &'static str) -> Result<()> {
    match audits {
        [] => Ok(()),
        [audit] => registry.store.scoped(audit, event, 0),
        many => registry.store.scoped_batch(
            &many
                .iter()
                .cloned()
                .map(|audit| (audit, event, 0))
                .collect::<Vec<_>>(),
        ),
    }
}

fn send_audited(
    registry: &mut Registry,
    audits: &[Audit],
    bytes: &str,
    send: &mut SendResponse<'_>,
) -> Result<()> {
    let sent = send(bytes);
    let event = if sent {
        "Catalog handed to paired bridge"
    } else {
        "Catalog handoff unconfirmed"
    };
    if record_audits(registry, audits, event).is_err() {
        registry.receipt_warning = true;
    }
    sent.then_some(()).ok_or_else(|| DELIVERY_FAILED.into())
}

async fn publish<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    shares: &[Share],
    tool: &'static str,
    value: Value,
    epoch: u64,
    send: &mut SendResponse<'_>,
) -> Result<()> {
    let bytes = bounded(&value)?;
    let bindings: Vec<_> = shares.iter().map(|share| &share.binding).collect();
    let clients = app.state::<McpClients>();
    let workspaces = app.state::<Workspaces>();
    let operation = new_id();
    let audits: Vec<_> = shares
        .iter()
        .map(|share| scope_audit(share, tool, &operation))
        .collect();
    CatalogBinding::with_authorities(&workspaces, &bindings, || {
        clients.access(|registry, now| {
            registry.check_activity(session, epoch)?;
            for share in shares {
                current_share(
                    registry,
                    session,
                    &share.view.id,
                    Some(tool),
                    &clients.clock,
                    now,
                )?;
            }
            for audit in &audits {
                registry
                    .store
                    .scoped(audit, "Catalog disclosure admitted", 0)?;
            }
            let now = clients.clock.now()?;
            for share in shares {
                current_share(
                    registry,
                    session,
                    &share.view.id,
                    Some(tool),
                    &clients.clock,
                    now,
                )?;
            }
            send_audited(registry, &audits, &bytes, send)
        })
    })
    .await
}

fn object(reference: ObjectRef) -> McpAccessObject {
    McpAccessObject {
        namespace: reference.namespace,
        name: reference.name,
        kind: reference.kind,
    }
}

fn request(tool: AssistantTool) -> Result<CatalogRequest> {
    use AssistantTool::*;
    let target = |ObjectRequest {
                      object: reference, ..
                  }| object(reference);
    let page = |ObjectPage {
                    object: reference,
                    after,
                    limit,
                    ..
                }| { (object(reference), after, limit.unwrap_or(MAX_PAGE)) };
    Ok(match tool {
        ListObjects {
            namespace,
            after,
            limit,
            ..
        } => CatalogRequest::ListObjects {
            namespace: namespace.unwrap_or_default(),
            after,
            limit: limit.unwrap_or(MAX_PAGE),
        },
        SearchSchema {
            namespace,
            query,
            after,
            limit,
            ..
        } => CatalogRequest::SearchSchema {
            namespace: namespace.unwrap_or_default(),
            query,
            after,
            limit: limit.unwrap_or(MAX_PAGE),
        },
        DescribeObject(p) => {
            let (object, after, limit) = page(p);
            CatalogRequest::DescribeObject {
                object,
                after,
                limit,
            }
        }
        GetIndexes(p) => {
            let (object, after, limit) = page(p);
            CatalogRequest::GetIndexes {
                object,
                after,
                limit,
            }
        }
        GetRelationships(p) => {
            let (object, after, limit) = page(p);
            CatalogRequest::GetRelationships {
                object,
                after,
                limit,
            }
        }
        GetIndexUsage(p) => {
            let (object, after, limit) = page(p);
            CatalogRequest::GetIndexUsage {
                object,
                after,
                limit,
            }
        }
        GetTableStatistics(request) => CatalogRequest::GetTableStatistics {
            object: target(request),
        },
        GetObjectDdl(p) => {
            let (object, after, limit) = page(p);
            CatalogRequest::GetObjectDdl {
                object,
                after,
                limit,
            }
        }
        GetTableHealth(request) => CatalogRequest::GetTableHealth {
            object: target(request),
        },
        GetActiveQueries { limit, .. } => CatalogRequest::GetActiveQueries {
            limit: limit.unwrap_or(MAX_PAGE),
        },
        GetLockWaits { limit, .. } => CatalogRequest::GetLockWaits {
            limit: limit.unwrap_or(MAX_PAGE),
        },
        _ => return Err(INVALID.into()),
    })
}

async fn metadata<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    connection: &str,
    request: CatalogRequest,
    wire: &impl serde::Serialize,
    send: &mut SendResponse<'_>,
) -> Result<()> {
    let tool = request.operation();
    let clients = app.state::<McpClients>();
    let (share, start_epoch) = clients.access(|registry, now| {
        Ok((
            current_share(
                registry,
                session,
                connection,
                Some(tool),
                &clients.clock,
                now,
            )?,
            registry.activity_epoch(session)?,
        ))
    })?;
    let workspaces = app.state::<Workspaces>();
    if share.binding.check(&workspaces).await.is_err() {
        clients.access(|registry, _| {
            registry.end_access(connection, "stale", "Database access connection changed")
        })?;
        return Err(CHANGED.into());
    }
    let _permit = clients.readers.try_acquire().map_err(|_| BUSY)?;
    let epoch = match clients.access(|registry, now| {
        registry.check_activity(session, start_epoch)?;
        registry.preflight(
            session,
            tool,
            std::slice::from_ref(&share),
            wire,
            None,
            true,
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
    let value = share
        .binding
        .read(&workspaces, share.view.options.objects.as_deref(), request)
        .await
        .map_err(metadata_error)?;
    publish(app, session, &[share], tool, value, epoch, send).await
}

pub(in crate::mcp_clients) async fn dispatch<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    tool: AssistantTool,
    send: &mut SendResponse<'_>,
) -> std::result::Result<(), Denial> {
    if !tool.valid() {
        return Err(denial(INVALID));
    }
    let result = match tool {
        AssistantTool::GetSessionContext { after, limit } => {
            discovery::context(
                app,
                session,
                pages::Page::new(after.as_deref(), limit),
                send,
            )
            .await
        }
        AssistantTool::ListDatabases {
            connection,
            after,
            limit,
        } => {
            discovery::databases(
                app,
                session,
                connection.as_deref(),
                pages::Page::new(after.as_deref(), limit),
                send,
            )
            .await
        }
        AssistantTool::CompareSchemas {
            connection,
            reference,
            namespace,
            reference_namespace,
            object,
        } => {
            compare::compare(
                app,
                session,
                compare::Comparison {
                    connection,
                    reference,
                    namespace,
                    reference_namespace,
                    object,
                },
                send,
            )
            .await
        }
        tool => {
            let connection = tool.connection().ok_or_else(|| denial(INVALID))?.to_owned();
            let wire = tool.clone();
            let request = request(tool).map_err(|error| denial(&error))?;
            metadata(app, session, &connection, request, &wire, send).await
        }
    };
    result.map_err(|error| denial(&error))
}

pub(in crate::mcp_clients) async fn catalog<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    tool: CatalogTool,
    send: &mut SendResponse<'_>,
) -> std::result::Result<(), Denial> {
    if !tool.valid() {
        return Err(mcp_clients::denied());
    }
    let clients = app.state::<McpClients>();
    let modern = clients
        .access(|registry, now| match tool.connection() {
            None => Ok(!registry.shares(session).is_empty()),
            Some(connection) => {
                Ok(current_share(registry, session, connection, None, &clients.clock, now).is_ok())
            }
        })
        .map_err(|_| mcp_clients::denied())?;
    if !modern {
        return mcp_clients::catalog::dispatch(app, session, tool, send)
            .await
            .map_err(|_| mcp_clients::denied());
    }
    let wire = tool.clone();
    match tool {
        CatalogTool::Connections => discovery::connections(app, session, send).await,
        CatalogTool::Capabilities { connection } => {
            discovery::capabilities(app, session, &connection, send).await
        }
        CatalogTool::Objects { connection } => {
            metadata(
                app,
                session,
                &connection,
                CatalogRequest::ListObjects {
                    namespace: String::new(),
                    after: None,
                    limit: MAX_PAGE,
                },
                &wire,
                send,
            )
            .await
        }
        // A modern schema share needs an exact object to bound relationship
        // exploration. The reviewed legacy relationship already names both endpoints.
        CatalogTool::Relationships { .. } => Err(OBJECT_REQUIRED.into()),
    }
    .map_err(|error| denial(&error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn assistant_metadata_arguments_keep_exact_namespace_object_and_cursor() {
        let wire = AssistantTool::GetRelationships(ObjectPage {
            connection: "01112222-3333-4444-8555-666677778888".into(),
            object: ObjectRef {
                namespace: "odd.namespace".into(),
                name: "order.é".into(),
                kind: "table".into(),
            },
            after: Some("4".into()),
            limit: Some(3),
        });
        let CatalogRequest::GetRelationships {
            object,
            after,
            limit,
        } = request(wire).unwrap()
        else {
            panic!("expected relationship metadata request");
        };
        assert_eq!(object.namespace, "odd.namespace");
        assert_eq!(object.name, "order.é");
        assert_eq!(after.as_deref(), Some("4"));
        assert_eq!(limit, 3);
    }

    #[test]
    fn assistant_handoff_budget_counts_utf8_bytes() {
        assert!(bounded(&json!({"name":"é".repeat(MAX_ASSISTANT_RESPONSE / 2)})).is_err());
        assert!(bounded(&json!({"name":"é".repeat(MAX_ASSISTANT_RESPONSE / 2 - 20)})).is_ok());
    }
}
