# ADR-004–007 · Native values, bounded pages and session ownership

**Status** Provisional driver interfaces implemented for the POC. **Owner** Coordinating engineer.

PostgreSQL SQL results, MongoDB documents and Redis/Valkey keys need distinct representations. PostgreSQL columns retain native type names. Exact decimals, wide integers and temporal values use strings tagged with a type. Unsupported binary codecs retain their native bytes. BSON documents carry original bytes and an Extended JSON projection. Key names and hash data may be binary and TTL has distinct missing, persistent and expiring cases. Rust generates the TypeScript representation checked in under `packages/contracts`.

The PostgreSQL driver pins a session while borrowing it for an operation, accepts typed parameters, streams bounded rows to its consumer and has separate cancellation control. A cancellation request can race server completion. The driver reports observed server and transport outcomes. Native SQLSTATE remains available without putting raw server text into routine diagnostics.

The result store retains bounded serialized pages in Rust and spills excess pages to an anonymous private file per execution. The reader must present the owning connection, generation, session and operation. Index and handle counts are bounded independently of memory and disk bytes. Partial results remain readable with their terminal state. Release drops both the handle and its backing file.

The live conformance probes and the million-row random-access check exercise these choices. A native macOS WebView compared JSON objects with UTF-8 JSON bytes delivered in an ArrayBuffer. The observed single-digit millisecond page medians support starting with bounded typed JSON. An Arrow transport decision awaits evidence on other WebViews, user-facing workloads and full-process memory. Multi-result scripts and desktop integration have their own acceptance checks. [Native IPC measurements](../../apps/desktop/benchmarks/native-ipc.md) · [M0 verification](../verification/m0.md)

## PostgreSQL desktop editor sessions

Each query tab owns a native PostgreSQL connection, its transaction and its cancellation handle. The catalog has its own session. Sharing one connection across tabs would also share transaction state and serialize cancellation with catalog traffic. The additional connections are bounded to 20 SQL and Data sessions combined per workbench. A saved profile resolves its credential, TLS identity and SSH pin natively for each tab. Execution checks the saved revision before preparation and again before dispatch.

The editor passes the complete draft, explicit scope and UTF-16 selection to Rust. The PostgreSQL 16 grammar identifies the original byte ranges, including statements with internal semicolons. Splitting on delimiters in the WebView could truncate a literal or a function body. Comparing a selected fragment with its containing statement prevents a clipped WHERE clause from becoming a different executable command. Run all dispatches the captured statements in order, preserving PostgreSQL's transaction boundaries.

Monaco edits the draft in memory. A local worker proposes formatted text. Rust checks significant tokens, comments and statement framing in context before the editor applies that text as one undoable edit. Matching the grammar to the session limits this version to PostgreSQL 16, UTF-8 and standard-conforming strings. Extending the supported versions requires corresponding dialect coverage.

Each accepted run has an immutable request ID and records each statement outcome independently. Navigation fetches stored pages by editor, run and statement. A lost acknowledgement leaves an explicit verification path through a fresh editor. Inspecting status and reading results can proceed while the catalog is busy. [SQL workspace verification](../verification/sql-workspace.md)

### Editor parameters

The PostgreSQL 16 planner recognizes `:name` and `$n` on queries and data-changing statements. It preserves the original document and its UTF-16 offsets. Each statement gets a prepared SQL string with dense positional slots. Repeated uses of the same written key take the same supplied value across the selected scope. Native PostgreSQL syntax takes precedence for constructs such as array slices, SQL/JSON separators and routine definitions. [Source planner](../../crates/sql-text/src/parameters.rs)

The editor checks that every required key has exactly one supplied value before it starts the batch. Values are nullable UTF-8 text and travel separately in PostgreSQL Bind messages. PostgreSQL resolves the type from the statement and its casts. An explicit SQL NULL and a zero-length string use distinct wire encodings. Retries on the same editor compare a salted fingerprint of the source, scope, selection and complete bindings before returning the existing receipt. The activity journal records the operation and outcome. [Editor submission](../../crates/application/src/editor/mod.rs) · [PostgreSQL Bind protocol](https://www.postgresql.org/docs/16/protocol-message-formats.html#PROTOCOL-MESSAGE-FORMATS-BIND)

### Estimated execution plans

An estimate uses the query tab's physical session so PostgreSQL sees the same role, temporary tables and earlier work in an open transaction. The native parser accepts one complete plannable statement and constructs its own `EXPLAIN (ANALYZE FALSE, FORMAT JSON)`. Parameters use the same prepared-statement bindings as Run. An idle editor opens a private read-only transaction for the estimate. Inside an active transaction, a private savepoint lets the driver restore the caller's transaction and timeout settings after planning, including after a planner error.

Each editor tracks its latest estimate separately from its latest SQL run. A plan receipt identifies the editor, connection revision and original source range. Ordinary status returns a bounded tree of node types, operations, relation and index names, and exact numeric estimates. PostgreSQL can include bound values in predicate expressions. The editor keeps the original plan JSON in native memory for an explicit request naming that completed receipt. Accepting a new estimate or closing the editor releases it. The activity journal keeps operation status. Cancellation addresses a single request. A session whose cancellation or transaction recovery cannot be confirmed must be reopened. [Native planner](../../crates/postgres/src/estimate.rs) · [Verification](../verification/sql-estimate.md)

## PostgreSQL table sessions and reviewed edits

A Data tab opens a dedicated session on the selected connection revision. Native catalog metadata determines the selectable projection, permissions, keys and supported field types. The renderer holds opaque page and row handles. Rust retains original key values and row versions, orders pages with key tie-breakers and verifies the prepared result provenance. A keyless relation offers a bounded sample.

The native review binds the target, physical session, versioned draft, parameterized statements and their values. Apply consumes that review once. The worker checks the saved profile revision before dispatch and before commit. A guarded row count other than one rolls back the group. Loss of the commit acknowledgement retires the writer. A fresh read can report current values for known keys and the journal retains the original unknown outcome. [Table Data verification](../verification/table-data.md)

### PostgreSQL file imports

The import worker owns its database connection and completes the reviewed batch in one transaction. A chunked commit would leave earlier chunks durable after a later constraint failure. One transaction gives a duplicate near the end the same rollback behavior as a duplicate in the first row. Revision 1 bounds the source at 32 MiB and 100,000 rows and validates its mapped values before enabling Append. It retains the reviewed values in native memory within a separate allocation limit. The desktop receives a typed preview and row count. [Input limits](../../crates/import/src/lib.rs) · [PostgreSQL mappings](../../crates/postgres/src/table/import/rows.rs)

Recovery requires a supplied stable primary key for every row. The journal records the original PostgreSQL backend identity before insertion and persists a committing checkpoint before sending COMMIT. A replay of the same submission returns its job. After a lost acknowledgement, a fresh snapshot compares every reviewed key and mapped value once the writer has ended. That observation establishes current contents. Concurrent writers prevent it from establishing which transaction produced a matching row. [Native transaction](../../crates/postgres/src/table/import/transaction.rs) · [Desktop verification](../verification/postgres-import.md)

## PostgreSQL query builder

The renderer describes fields by their source or joined relation and PostgreSQL column number. Rust resolves those references, functions, types and foreign-key pairs against the role's live catalog. The native compiler quotes the identifiers and emits a single editable SELECT. Using renderer-supplied SQL fragments here would leave catalog permissions, literal encoding and type inference up to each UI control. [Query model](../../crates/core/src/builder.rs) · [PostgreSQL compiler](../../crates/postgres/src/table/builder.rs)

A Data tab retains its four latest catalog captures under opaque IDs. Preview checks that the source, selected target and their effective privileges still match. Handoff repeats the check on the physical connection that will own the new SQL tab. A successful handoff leaves that editor idle. Its first execution follows the user's regular Run action, and the draft can outlive the Data tab.

An explicit metadata reload describes the source again on the original Data connection. It checks the database, login and relation identity, including the definition of a view, before accepting the current column grants. The builder then removes fields and dependent operations that are no longer available. An existing SQL copy retains its original text.

A handoff request ID lets the renderer recover the same live editor after a lost reply. The editor holds the verified catalog until it closes, so recovery still works after the source Data tab closes. The request registry keeps identifiers and a digest of the structured input. SQL and filter values stay out of the activity journal.

The renderer acknowledges delivery before making the draft editable. Until then, releasing the request reclaims the provisional session. After acknowledgement, the SQL tab owns its session and transaction, and ordinary editor close controls their lifetime. A retained release receipt fences a delayed open for the same request. [Desktop handoff and verification](../verification/query-builder.md)
