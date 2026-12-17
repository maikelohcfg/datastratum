use datastratum_mcp_bridge::{MAX_PAGE, MAX_SQL_TEXT};
use rmcp::model::{Tool, ToolAnnotations};
use serde_json::{Map, Value, json};

fn input(properties: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"required":required,"properties":properties})
}

fn alternatives(branches: [Value; 2]) -> Value {
    // Keep the combined properties visible to clients that render the top-level schema.
    // Each branch still validates independently and cannot mix fields from another.
    let mut properties = Map::<String, Value>::new();
    let mut required = branches[0]["required"].as_array().unwrap().clone();
    for branch in &branches {
        required.retain(|field| branch["required"].as_array().unwrap().contains(field));
        for (name, shape) in branch["properties"].as_object().unwrap() {
            if let Some(current) = properties.get_mut(name) {
                if current != shape {
                    *current = json!({"anyOf":[current,shape]});
                }
            } else {
                properties.insert(name.clone(), shape.clone());
            }
        }
    }
    json!({"type":"object","additionalProperties":false,"required":required,"properties":properties,"oneOf":branches})
}

fn text(max: usize, description: &str) -> Value {
    json!({"type":"string","minLength":1,"maxLength":max,"pattern":r"^[^\u0000]*[^\s\u0000][^\u0000]*$","description":description})
}

fn nullable(shape: Value) -> Value {
    json!({"anyOf":[shape,{"type":"null"}]})
}

fn tool(name: &'static str, description: &'static str, schema: Value, read_only: bool) -> Tool {
    Tool::new(name, description, schema.as_object().unwrap().clone()).with_annotations(
        ToolAnnotations::new()
            .read_only(read_only)
            .destructive(false)
            .idempotent(read_only)
            .open_world(false),
    )
}

pub(super) fn catalog() -> Vec<Tool> {
    let handle = json!({
        "type":"string","format":"uuid","pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
    });
    let connection = json!({
        "type":"string","format":"uuid","pattern":handle["pattern"],
        "description":"Opaque connection handle from get_session_context or list_connections"
    });
    let object = input(
        json!({
            "namespace":{"type":"string","maxLength":512,"pattern":r"^[^\u0000]*$","description":"Exact namespace from discovery. May be empty."},
            "name":text(1024,"Exact object name from discovery (at most 1,024 UTF-8 bytes)."),
            "kind":text(64,"Exact object kind from discovery.")
        }),
        &["namespace", "name", "kind"],
    );
    let namespace = nullable(object["properties"]["namespace"].clone());
    let after = nullable(text(
        4096,
        "Opaque cursor from the previous page of this same request.",
    ));
    let limit = nullable(json!({"type":"integer","minimum":1,"maximum":MAX_PAGE}));
    let discovery_after = nullable(json!({
        "type":"string","format":"uuid","pattern":handle["pattern"],
        "description":"Opaque nextAfter from this tool's previous page. Omit for the first page."
    }));
    let discovery_page = input(json!({"after":discovery_after,"limit":limit}), &[]);
    let sql = text(
        MAX_SQL_TEXT,
        "Exactly one read-only statement under an SQL grant, without bind parameters (up to 16 KiB in UTF-8).",
    );
    let none = input(json!({}), &[]);
    let grant = input(json!({"grant":handle}), &["grant"]);
    let link = input(json!({"connection":connection}), &["connection"]);
    let for_sql = input(json!({"grant":handle,"sql":sql}), &["grant", "sql"]);
    let target = input(
        json!({"connection":connection,"object":object}),
        &["connection", "object"],
    );
    let page = input(
        json!({"connection":connection,"object":object,"after":after,"limit":limit}),
        &["connection", "object"],
    );
    let draft = input(
        json!({
            "connection":connection,
            "sql":text(MAX_SQL_TEXT,"SQL text for an unsent desktop draft. It is retained for review only."),
            "reason":text(1024,"Why the operator should consider opening this draft (at most 1,024 UTF-8 bytes).")
        }),
        &["connection", "sql", "reason"],
    );
    let review_ref = input(
        json!({
            "grant":handle,"comparison":{"type":"string","pattern":"^[0-9a-f]{64}$","description":"SHA-256 comparison identity from response metadata"}
        }),
        &["grant", "comparison"],
    );
    let cell = input(
        json!({
            "grant":handle,"replacement":{"type":"object","additionalProperties":false,
            "required":["type","value"],"properties":{"type":{"const":"text"},"value":{"type":"string","maxLength":256,"description":"At most 256 UTF-8 bytes"}}}
        }),
        &["grant", "replacement"],
    );
    let read = |name, description, schema| tool(name, description, schema, true);
    let action = |name, description, schema| tool(name, description, schema, false);
    vec![
        action(
            "get_session_context",
            "Start here. Discover shared connections, their operations and available SQL grants. The first page checks for new targets covered by future access explicitly consented to in DataStratum. Follow nextAfter when returned and begin again after grants change.",
            discovery_page.clone(),
        ),
        Tool::new(
            "request_access",
            "Ask the operator to approve this assistant in DataStratum. Safe to repeat: a pending request is reused and the call never waits for the decision. After the operator approves, call get_session_context.",
            none.as_object().unwrap().clone(),
        )
        .with_annotations(
            ToolAnnotations::new()
                .read_only(false)
                .destructive(false)
                .idempotent(true)
                .open_world(false),
        ),
        read(
            "list_connections",
            "List connection handles this paired session may discover. Use get_connection_capabilities for the permitted operations.",
            none.clone(),
        ),
        read(
            "get_connection_capabilities",
            "Read the current operations allowed for a discovered connection handle.",
            link.clone(),
        ),
        action(
            "list_databases",
            "List databases and file catalogs visible to this client. The first page without a connection filter checks for new targets covered by future access explicitly consented to in DataStratum. Pass a connection to restrict discovery to one share. Continue with nextAfter and the same filters.",
            input(
                json!({"connection":nullable(connection.clone()),"after":discovery_after,"limit":limit}),
                &[],
            ),
        ),
        read(
            "list_objects",
            "List shared catalog objects. Use namespace, limit or after to select a bounded catalog page. A connection-only call also supports existing reviewed relationship grants.",
            input(
                json!({"connection":connection,"namespace":namespace,"after":after,"limit":limit}),
                &["connection"],
            ),
        ),
        read(
            "search_schema",
            "Search the shared catalog by object name. Continue with the returned cursor and the same connection, query and namespace.",
            input(
                json!({"connection":connection,"namespace":namespace,"query":text(256,"Search text (up to 256 UTF-8 bytes)."),"after":after,"limit":limit}),
                &["connection", "query"],
            ),
        ),
        read(
            "describe_object",
            "Read bounded column and type metadata using a discovered connection and object reference. The legacy object-name and columns form reads the exact reviewed PostgreSQL columns.",
            alternatives([
                page.clone(),
                input(
                    json!({
                        "object":{"type":"string","minLength":1,"maxLength":259,"pattern":r"^[^\u0000]+$","description":"Qualified object name in the legacy PostgreSQL grant (at most 259 UTF-8 bytes)."},
                        "columns":{"type":"array","minItems":1,"maxItems":3,"uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":63,"pattern":r"^[^\u0000]+$","description":"Exact column name (at most 63 UTF-8 bytes)."}}
                    }),
                    &["object", "columns"],
                ),
            ]),
        ),
        read(
            "get_indexes",
            "List shared index metadata for this exact object, when supported.",
            page.clone(),
        ),
        read(
            "get_relationships",
            "List physical relationships for an object with both endpoints inside the grant. Use connection alone only for an exact legacy relationship grant.",
            alternatives([link, page.clone()]),
        ),
        read(
            "get_table_statistics",
            "Read available table statistics. Estimates and counters describe the engine's current observations.",
            target.clone(),
        ),
        read(
            "get_object_ddl",
            "Read a structural definition, not executable SQL. Defaults, comments and bodies are omitted. For wide tables pass columns.nextAfter as after until it is null.",
            page.clone(),
        ),
        read(
            "get_index_usage",
            "Read bounded index usage statistics available for the shared object.",
            page,
        ),
        read(
            "get_table_health",
            "Read available table health indicators, such as maintenance counters and estimates.",
            target.clone(),
        ),
        read(
            "get_active_queries",
            "Read bounded, redacted activity metadata when monitoring is explicitly granted. SQL statement text is not disclosed.",
            input(
                json!({"connection":connection,"limit":limit}),
                &["connection"],
            ),
        ),
        read(
            "get_lock_waits",
            "Read bounded lock-wait metadata when monitoring is explicitly granted. SQL statement text is not disclosed.",
            input(
                json!({"connection":connection,"limit":limit}),
                &["connection"],
            ),
        ),
        read(
            "compare_schemas",
            "With connection and reference, compare the first bounded pages of shared object names and kinds, or compare column metadata for one exact object. Page limits, grants and engine-specific type names can affect the differences reported. Use a separately reviewed proposal for a migration plan. With only grant, return the exact reviewed PostgreSQL comparison and its SHA-256 identity in response metadata.",
            alternatives([
                grant.clone(),
                input(
                    json!({"connection":connection,"reference":connection,"namespace":namespace,"referenceNamespace":namespace,"object":nullable(object.clone())}),
                    &["connection", "reference"],
                ),
            ]),
        ),
        read(
            "list_comparison_grants",
            "List opaque legacy PostgreSQL comparison grants and their permitted operations.",
            none.clone(),
        ),
        read(
            "list_row_read_grants",
            "List opaque one-use PostgreSQL row-read grants for this paired session.",
            none.clone(),
        ),
        read(
            "list_query_grants",
            "List reviewed PostgreSQL estimate grants and their permitted editor handoffs.",
            none.clone(),
        ),
        read(
            "list_sql_grants",
            "List SQL query grants for this session, including each grant's default database, role, queryMode, limits, duration, expiry and release mode. Follow nextAfter when returned. Call get_session_context first to check for new targets covered by explicitly consented future access.",
            discovery_page,
        ),
        action(
            "execute_read_query",
            "With grant and sql, run one restricted read under a grant from get_session_context or list_sql_grants. For pending_approval check get_approval_status with requestId before running. For pending_review retrieve the existing result with get_query_result. Without sql, consume a one-use reviewed PostgreSQL row grant.",
            alternatives([grant.clone(), for_sql.clone()]),
        ),
        action(
            "explain_query",
            "With grant and sql, estimate one statement without running it. Check pending_approval with get_approval_status before requesting the identical estimate once. For pending_review use get_query_result. Without sql, consume one reviewed PostgreSQL estimate.",
            alternatives([grant.clone(), for_sql]),
        ),
        action(
            "get_query_result",
            "Check a submitted statement's status using its result handle. A released result is delivered once.",
            input(json!({"result":handle}), &["result"]),
        ),
        action(
            "open_in_editor",
            "Request an unsent SQL draft in DataStratum. The grant can open it automatically or ask first. With only grant, use the permitted legacy one-use handoff after delivery of a reviewed estimate.",
            alternatives([grant, draft.clone()]),
        ),
        action(
            "open_table",
            "Open a shared object in Table Data automatically or with desktop approval as configured by the operator.",
            target,
        ),
        action(
            "open_diagram",
            "Request a schema diagram, optionally focused on a discovered object. The grant can open it automatically or ask first.",
            input(
                json!({"connection":connection,"object":nullable(object.clone())}),
                &["connection"],
            ),
        ),
        action(
            "propose_index",
            "Request an unsent index draft in DataStratum. It can open automatically or wait for approval. This tool never creates an index.",
            input(
                json!({"connection":connection,"object":object,"name":text(128,"Proposed index name."),"columns":{"type":"array","minItems":1,"maxItems":8,"uniqueItems":true,"items":text(256,"Exact discovered column name.")},"reason":text(1024,"Reason for the proposal.")}),
                &["connection", "object", "name", "columns", "reason"],
            ),
        ),
        action(
            "propose_migration",
            "Request an unsent migration draft that can open automatically or wait for approval. A legacy grant and comparison identity open the reviewed comparison proposal. Neither executes the migration.",
            alternatives([review_ref, draft.clone()]),
        ),
        action(
            "propose_data_changes",
            "Request an unsent draft that can open automatically or wait for approval, or use a legacy grant to seal one typed staging-cell replacement. This tool never writes data.",
            alternatives([cell, draft]),
        ),
        read(
            "list_change_grants",
            "List this session's opaque legacy staging-cell proposal grants.",
            none,
        ),
        action(
            "request_execution",
            "Ask for a human decision on a previously sealed staging-cell proposal. Approval occurs only in DataStratum.",
            input(json!({"proposal":handle}), &["proposal"]),
        ),
        read(
            "get_approval_status",
            "Pass requestId as approval to check a pending read, estimate, navigation or draft, or use a staging approval handle. Repeat a read only when the pre-execution decision is accepted and requests the identical call. An accepted draft is never proof of execution.",
            input(json!({"approval":handle}), &["approval"]),
        ),
        read(
            "get_job_status",
            "Check the coarse status of this session's approved staging job.",
            input(json!({"job":handle}), &["job"]),
        ),
    ]
}

pub(super) fn assistant_arguments(name: &str, args: &Value) -> bool {
    match name {
        "get_session_context"
        | "list_databases"
        | "search_schema"
        | "get_indexes"
        | "get_table_statistics"
        | "get_object_ddl"
        | "get_index_usage"
        | "get_table_health"
        | "get_active_queries"
        | "get_lock_waits"
        | "open_table"
        | "open_diagram"
        | "propose_index" => true,
        "list_objects" | "get_relationships" => args.as_object().is_some_and(|a| a.len() > 1),
        "describe_object"
        | "compare_schemas"
        | "open_in_editor"
        | "propose_migration"
        | "propose_data_changes" => args.get("connection").is_some(),
        _ => false,
    }
}
