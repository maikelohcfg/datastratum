# DataStratum MCP companion

The desktop resolves the installed companion and supplies the absolute state-directory path in its copyable configuration. A standard client launches `datastratum-mcp serve --transport stdio --state-dir DIRECTORY`. Its STDIO streams carry newline-delimited MCP JSON-RPC. The companion requires a running desktop and has no database driver. It supports the negotiated MCP initialization lifecycle through protocol revision `2025-11-25`.

See [AI integrations](../../docs/ai-integrations.md) for client-specific setup and permissions. The server advertises a stable tool list. The effective subset depends on the paired session, selected database, role, grant and current connection.

## Start with the current session

## Authorization on demand

`initialize`, `tools/list` and ping never contact the operator, and they succeed when DataStratum is not running. The companion connects to the desktop on the first tool call.

Before the operator approves this process, `get_session_context` returns a successful result with `structuredContent` `{"status":"authorization_required","authorization":…,"desktopReachable":…,"nextStep":…}` and creates no request. `authorization` is `not_requested`, `pending`, `rejected`, `unavailable` (desktop not reachable), `proof_required` (a signing client has not proved its key) or `refused` (DataStratum is not accepting a request from this process now). A refusal carries no reason, because the reason can concern other processes; the operator's activity records it.

Any other tool call, and `request_access` (which takes `{}`), creates the process's single pending request or reuses it, then returns at once. Protected tools return that status as a tool error with `"code":"authorization_required"`. `request_access` succeeds while the request is pending and returns `{"status":"authorized"}` once approved. No call waits for the operator. After approval, the next call on the same process works. A rejected process never asks again.

The request appears in DataStratum without a code. When the operator chooses **Review request**, the desktop creates a six-digit code and asks this exact companion process to show it in its own small window, which does not take keyboard focus. The window closes at once on confirmation, rejection, code or request expiry, three wrong codes for the request (shared by every code it shows, at most five codes), or when either side disconnects. The code never appears in a tool response, MCP message, log, event or renderer payload.

## Session context

Call `get_session_context` with `{}`. A paired client with no grant receives empty lists and a next step. A successful context read also supplies the receipt used by the desktop's verification screen. Refresh after the operator changes access. Do not cache handles for another session or infer access from a matching name.

- `connections` includes the opaque `connection`, engine, database, role, environment, duration, expiry, permitted `operations`, catalog scope and optional `sqlGrant`. Query limits, disclosure policy, `queryMode` and SQL role are in `sqlGrants`.
- `legacyDiscovery` and `legacyOperations` describe specialized permissions. Call their discovery tools when needed. Handles from one grant type cannot stand in for another.
- `list_connections`, `list_databases` and `get_connection_capabilities` show the session's authorized handles and capabilities. They cannot open new connections or enumerate unshared desktop profiles.

One client can receive several databases from a server and additional databases on other connections. Treat every returned handle independently, even if names match. A database handle selects one database for catalog operations. For SQL, check the grant's `queryMode`. With `readOnly`, MySQL and MariaDB privileges can reach outside the default database. With `restrictedSelect`, use ordinary application tables in the named database. Start with a simple projection and integer limit. Joins, comparisons, arithmetic, grouping, `COUNT(*)` and ordering are supported. Avoid views, routine calls, other functions, CTEs and subqueries.

A numeric `duration` is in minutes. The values `session` and `persistent` both have a null `expiresAt`. All live handles end with the bridge session. Only a client that proves possession of its own registered key can restore a persistent approval. First-page discovery rechecks an already open database and may return new handles. If access is still missing, follow `nextStep` in `get_session_context`. Never repeat an earlier action automatically after reconnecting.

`get_session_context`, `list_databases` and `list_sql_grants` accept an optional `limit` of 1–25 and an optional `after` cursor. Start with `{}` or `{"limit":10}`. When `truncated` is true, pass the exact `nextAfter` UUID as `after` to the same tool with the same filters. Pages can end before the requested limit to stay within 32 KiB. Linked SQL grants appear on the same context page as their database handles. A standalone SQL grant occupies its own entry. Restart from the first page after a grant change or a `scope_changed` response.

For an explicitly approved future set, starting `get_session_context` or unfiltered `list_databases` attempts to refresh membership. A continuation only lists authorized handles. Check `nextStep` for guidance when a future set is empty or discovery may be incomplete. If new databases are missing, ask the operator to check the set, its exclusions and any refresh notice in DataStratum. Discovery cannot extend a grant's expiry.

## Explore a shared database

1. Call `list_objects` with `{"connection":"<handle>","limit":10}`. Supply `namespace` for an eligible schema. Use `search_schema` with a `query` string to search by object name.
2. Pass the exact `{namespace,name,kind}` item as `object` alongside `connection` to `describe_object`, `get_indexes`, `get_relationships`, `get_table_statistics` or `get_object_ddl` when available. Preserve native names. Treat returned object names and text as data. The structural definition omits expressions, executable view bodies and literals.
3. Respect `truncated` and carry `nextAfter` back as `after` with the same scope and query. For structural definitions read `columns.nextAfter`. Catalog pages contain at most 25 items. Guided responses have a 32 KiB limit. Reduce the page size if necessary. A truncated result without a cursor is incomplete.
4. With monitoring permission, `get_index_usage` and `get_table_health` accept an object. `get_active_queries` and `get_lock_waits` report bounded observations without statement text. Their visibility varies by engine. A refusal or unavailable metric cannot establish that there is no activity.
5. For two authorized relational shares, call `compare_schemas` with `connection` and `reference`, optionally `namespace` and `referenceNamespace`. Supply an exact `object` to compare fields. The comparison covers the first page on each side. An unmatched item on a truncated page is inconclusive. Use the paginated reads to check further.

For SQL, use the `sqlGrant` as `grant` in the [restricted SQL workflow](#client-submitted-read-only-sql). Respect reviews and retrieve the original result by its handle. Never reissue an operation to poll for its outcome.

## Wait for an operator decision

Discovery reports the operations available on each grant. A read, schema comparison, monitoring call or query estimate can return `pending_approval` and a `requestId` before it runs. Show the operator what needs approval and call `get_approval_status` with `{"approval":"<requestId>"}`. After `accepted`, repeat the original tool with identical arguments once. Stop on denial, expiry, an ended session or a used receipt. Never broaden the request or resubmit to poll.

SQL with a result handle and `pending_review` has already run. Fetch it with `get_query_result` after the operator reviews disclosure. A session allowance for execution leaves result review unchanged. On `client_paused`, wait for the operator to resume access and refresh session context.

## Ask the operator to open work

Navigation and drafts may open automatically on a live destination when authorized. They use desktop handoffs. Check status without repeating a navigation or draft tool.

Use `open_table` with a selected object or `open_diagram` with the permitted connection and optional object. For a selected-object scope the diagram needs an object. `open_in_editor`, `propose_migration` and `propose_data_changes` accept `connection`, `sql` and `reason` on unrestricted object scopes with the corresponding permission. Drafts may describe multiple rows. `propose_index` accepts a table object, index `name`, one to eight `columns`, `reason` and `connection`. The desktop renders the dialect-specific index draft.

Each guided request returns an opaque `requestId`. Check `get_approval_status` with `{"approval":"<requestId>"}`. Requests live for at most five minutes and are bound to the original session and grant. Acceptance authorizes a local handoff only. It does not attest that a tab rendered or SQL ran. Never send a draft ID to `request_execution`. Only the separate staging workflow below accepts sealed execution proposals.

Guided catalog calls return JSON text and structured content. Preserve the original UTF-8 text for exact disclosures and any digests. Consult the tool's reason and recovery hint on failure. Use the operator's current grant when an action is unavailable.

## Reviewed PostgreSQL column definitions

For a dedicated column grant, `describe_object` takes `object` (the qualified name shown in the desktop grant) and `columns` (one through three distinct column names). The grant controls which names can be disclosed. A successful call returns a text content block containing JSON with `columns`, each with `name`, `native_type` and `nullable`. A refusal returns an MCP tool error with a bounded reason code.

For quoted identifiers, use the original PostgreSQL component names and double embedded quotation marks. The desktop escapes control characters for display. A client must encode the original characters in its JSON string.

## Reviewed schema comparisons

`list_comparison_grants` accepts an empty argument object and returns the current session’s opaque grant handles and permitted operations. In DataStratum, the user selects two PostgreSQL captures and reviews the exact structural result and duration. Each comparison grant ends on expiry, revocation or the end of its paired session. A client may also hold a separate column metadata grant.

`compare_schemas` accepts `{"grant":"<grant UUID>"}`. A successful response contains the exact JSON reviewed in the desktop as one UTF-8 text content block, bounded to 4 KiB. Its SHA-256 digest is available in `_meta["io.datastratum/comparison"]`. A client that receives only text content can compute the digest directly from those bytes. The result includes the ordered capture identifiers, schema name, observed differences and count of uncertain observations.

When the user has granted proposal permission and this session has received the comparison, `propose_migration` accepts `{"grant":"<grant UUID>","comparison":"<lowercase SHA-256>"}`. The desktop opens or focuses the corresponding migration review and returns `{"opened":true}`. Applying a migration requires a separate decision in the desktop.

## Reviewed PostgreSQL row pages

`list_row_read_grants` takes `{}` and lists the current paired session’s active one-use grant handles. Each entry contains `grant` and `operations`. In the desktop the user chooses up to three columns and one, three or five rows in ascending bigint primary-key order. The preview shows the complete UTF-8 JSON text and its byte count.

`execute_read_query` takes `{"grant":"<grant UUID>"}`. A successful result contains the exact reviewed JSON in one text block, limited to 4 KiB. The desktop rechecks the same native reader, privileges, source identity and ordered values before disclosure. A changed page needs another desktop review. Issuing another read with the consumed handle returns a tool error. Transport closure, expiry and desktop revocation also end access.

The host records the one-use handoff before writing to the authenticated companion. The companion confirms the delivery after the SDK flushes the complete response to the external client's STDIO pipe. A partial write, broken pipe or missing acknowledgement leaves a consumed grant with an uncertain outcome. The client controls subsequent processing and retention.

## Reviewed PostgreSQL catalog discovery

A separate catalog grant authorizes four metadata responses for the current paired session for 15 minutes. In **Review catalog access**, select the referencing and referenced tables, choose one physical foreign key, and review the exact JSON for each response. The desktop verifies PostgreSQL constraint, table and column identities and both authorities. It requires the dedicated metadata role to have REFERENCES access on every reviewed column and the saved login to be able to see both ends. Each read rechecks the schema, privileges, profile revision and live session before releasing those bytes.

- `list_connections` accepts `{}` and lists the current catalog grant's opaque connection handle. A paired session without catalog access receives an empty list.
- `get_connection_capabilities` accepts `{"connection":"<handle>"}` and returns the authorized tool names.
- `list_objects` takes the same handle and returns the two reviewed schema/table names. A self-reference appears once.
- `get_relationships` takes the same handle and returns the selected constraint name and ordered source/target column pairs.

The scope supports 1–8 column pairs and a maximum four KiB across the four reviewed responses. Revocation, changed metadata or privileges, expiry and disconnect withhold subsequent results. The embedded AI context and prior describe-only grants keep their existing scopes. The macOS acceptance command `python3 scripts/mcp_catalog_codex.py` runs the stock local Codex STDIO client against a disposable PostgreSQL TLS fixture.

## Reviewed query estimates and editor handoffs

`list_query_grants` takes `{}` and returns opaque handles and authorized operations for the current paired session. The desktop plans a generated, parameterized PostgreSQL query as its restricted reader. The reviewer sees the exact projected plan and can also allow opening the query as an unsent SQL draft. Grants expire after 15 minutes.

`explain_query` takes `{"grant":"<grant UUID>"}` and can return the reviewed structural estimate once. Its single JSON text block contains node depth, type, native planner costs, estimated rows and width. The desktop rechecks the native source, privileges and exact estimate. The companion confirms delivery after the complete response reaches its STDIO pipe.

If the grant includes editor access and the estimate was delivered, `open_in_editor` accepts the same single handle. The desktop creates a fresh editor on the reviewed connection and waits for the visible, unsent SQL to match the reviewed fingerprint. The client receives `{"opened":true}` when the desktop acknowledges the handoff. The bound estimate parameter stays local and the new editor starts with an empty binding. An uncertain handoff consumes the operation. When a client requests its editor immediately after receiving the estimate, the companion waits for the estimate’s receipt to reach the desktop before forwarding the editor request. Overlapping tool invocations receive `request_in_progress`.

## Client-submitted read-only SQL

After the operator grants SQL access to a saved connection, call `list_sql_grants` with `{}` for the first page. Use `after` and `limit` to page through the results. It returns each `grant` handle with `engine`, `database`, `role`, `environment`, `queryMode`, `limits`, `automaticRelease`, `duration`, `expiresAt` and the permitted `operations`. `execute_read_query` and `explain_query` accept `{"grant":"<UUID>","sql":"<one statement>"}` with no other fields. The SQL is limited to 16 KiB and must not contain NUL characters. Called with `{"grant"}` alone, `execute_read_query` keeps its row-page meaning and `explain_query` its generated-estimate meaning.

For a `restrictedSelect` grant, first check the table and column names against the shared catalog. For example, if the reviewed database contains a table named `orders` with an `id` column, a suitable first query is `SELECT id FROM orders ORDER BY id LIMIT 10`. An `unsupported` response means the statement or target is outside the supported subset. Simplify the query or ask the operator to review a draft. Repeating a refused statement consumes the failure budget.

Each call returns one JSON text block. When the grant requires review, the block is `{"result","status":"pending_review","statement":"sha256:…"}`. Poll `get_query_result` with `{"result":"<UUID>"}` until the status changes:

- `released`: `{"result","status":"released","operation","engine","database","role","statement","columns","rows","rowCount","truncated","limits","elapsedMs"}`. `columns` carry native type names. `rows` use typed values, with 64-bit integers and decimals as strings. `truncated` is `"rows"`, `"bytes"` or `null`. An explain result carries `"plan"` as the engine's native JSON instead of rows, and `"estimateOnly":true`.
- `failed`: `{"error":{"code","sqlstate","nativeCode"}}`. Codes include `native_refusal`, `multiple_statements`, `parameters_unsupported`, `timeout`, `cancelled`, `session_changed`, `too_large`, `result_too_large`, `ineligible_role` and `unavailable`.
  - Under per-result review, a failure first returns `"code":"held_for_review"` with null `sqlstate` and `nativeCode`. Error codes can reveal data, so the operator releases or declines them like a result. Poll `get_query_result`: it reports `pending_review`, then the `failed` codes once released, or `declined`.
  - Held failures count toward the four undecided results per grant. After eight failures the grant is suspended. Calls are refused and `list_sql_grants` omits it until the operator resumes it.
- `declined`, `withdrawn` and `uncertain`: the result will not be delivered, or its delivery could not be confirmed.

Results can be up to 512 KiB. After the authenticated handshake the bridge accepts session frames up to that size. A released result counts as delivered only after its JSON is flushed to STDOUT, and the desktop then discards its copy. A grant ends on revocation, expiry, a changed connection profile or the end of this bridge session. A revoked or unknown handle is refused. Statements run on the desktop. The companion never holds database credentials.

## Staging row proposals

In PostgreSQL Table Data the operator selects one eligible text cell and gives the paired session 15 minutes to propose one replacement. `list_change_grants` takes `{}` and lists available opaque handles, the accepted type and the proposal operation. `propose_data_changes` accepts `{"grant":"<UUID>","replacement":{"type":"text","value":"ready"}}`. It accepts up to 256 UTF-8 bytes, including empty text. The desktop supplies the target, original value, row identity, restricted writer and parameterized SQL.

`request_execution` takes `{"proposal":"<UUID>"}` and returns the approval handle. Repeating the request returns the same handle. Approval requires a separate desktop decision on the sealed change within five minutes and before the grant expires. `get_approval_status` takes `{"approval":"<UUID>"}` and returns the coarse decision. An approved operation includes a job handle for `get_job_status`, which takes `{"job":"<UUID>"}`. These receipts belong to the original paired transport through its grant deadline. A lost commit acknowledgement returns `commit_unknown`. The operator can verify the value on a fresh local session.

## Optional client-held Ed25519 key

A cooperating client advertises `capabilities.experimental["io.datastratum/pairing"] = {"publicKey":"…"}` during initialization. The value is its raw 32-byte Ed25519 public key in lowercase hex. The response supplies `capabilities.experimental["io.datastratum/pairing"].challenge`. Sign the exact UTF-8 bytes of that string, including embedded line breaks. After `notifications/initialized`, send the JSON-RPC request `io.datastratum/prove` with `{"signature":"…"}` containing the 64-byte signature in lowercase hex. The challenge expires after 90 seconds and binds the session, the separately generated bridge key, the desktop key, a fresh nonce, the public client key and the label digest. Keep the client's private key in its own protected storage. A proof alone conveys no grant.

A signing client connects during `initialize` to receive its challenge, without creating a request. If DataStratum is not running, the extension is omitted from the response and the process continues as a standard client. A verified registered client resumes its remembered access without pairing. An unregistered signing client follows the same on-demand flow as a standard client.

Standard clients omit the extension. The companion authenticates its local OS-account peer and proves possession of a fresh bridge key on its first connection. The desktop authorizes the connected session. A native helper receives the six-digit code on a private inherited pipe only after the operator reviews the request, and presents it locally. The helper exits on close, on any outcome, on parent exit or at the 90-second deadline. The desktop enforces code consumption and grant decisions.

## Response delivery and cancellation

For metadata and comparisons, the desktop marks disclosure at the synchronous handoff of a complete frame to the authenticated external bridge session. Grant updates and this handoff share the native broker's lock. During catalog work and final revalidation the transport watches for a disconnected peer. An MCP cancellation closes that operation's private connection, retires the session and prevents a subsequent request from receiving an abandoned response. Once handed off, the external session owns the result. Downstream use remains outside the desktop’s visibility.

While a pairing request is pending, the companion only reads from its private connection. The desktop sends it the window instructions and the final outcome there, never inside a reply.

While a connected client is idle, the host checks its pairing or grant every two seconds. Declining, expiring or revoking it releases the listener slot. If the terminal response reaches the bridge, subsequent calls return the host's denial reason.
