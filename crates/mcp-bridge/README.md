# DataStratum MCP companion

The desktop resolves the installed companion and supplies the absolute state-directory path in its copyable configuration. A standard client launches `datastratum-mcp serve --transport stdio --state-dir DIRECTORY`. Its STDIO streams carry newline-delimited MCP JSON-RPC. The companion requires a running desktop and has no database driver. It supports the negotiated MCP initialization lifecycle through protocol revision `2025-11-25`.

`describe_object` takes `object` (the qualified name shown in the desktop grant) and `columns` (one through three distinct column names). The grant controls which names can be disclosed. A successful call returns a text content block containing JSON with `columns`, each with `name`, `native_type` and `nullable`. A refusal returns an MCP tool error with a bounded reason code.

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

After the operator grants SQL access to a saved connection, `list_sql_grants` takes `{}`. It returns each `grant` handle with `engine`, `database`, `role`, `environment`, `limits`, `automaticRelease`, `expiresAt` and the permitted `operations`. `execute_read_query` and `explain_query` accept `{"grant":"<UUID>","sql":"<one statement>"}` with no other fields. The SQL is limited to 16 KiB and must not contain NUL characters. Called with `{"grant"}` alone, `execute_read_query` keeps its row-page meaning and `explain_query` its generated-estimate meaning.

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

Standard clients omit the extension. The companion authenticates its local OS-account peer and proves possession of a fresh bridge key on each launch. The desktop authorizes the connected session. A native helper receives its six-digit challenge on a private inherited pipe and presents it locally. The helper exits on close, parent exit or the 90-second deadline. The desktop enforces code consumption and grant decisions.

## Response delivery and cancellation

For metadata and comparisons, the desktop marks disclosure at the synchronous handoff of a complete frame to the authenticated external bridge session. Grant updates and this handoff share the native broker's lock. During catalog work and final revalidation the transport watches for a disconnected peer. An MCP cancellation closes that operation's private connection, retires the session and prevents a subsequent request from receiving an abandoned response. Once handed off, the external session owns the result. Downstream use remains outside the desktop’s visibility.

While a connected client is idle, the host checks its pairing or grant every two seconds. Declining, expiring or revoking it releases the listener slot. If the terminal response reaches the bridge, subsequent calls return the host's denial reason.
