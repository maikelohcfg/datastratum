# DataStratum MCP companion

The desktop resolves the installed companion and supplies the absolute state-directory path in its copyable configuration. A standard client launches `datastratum-mcp serve --transport stdio --state-dir DIRECTORY`. Its STDIO streams carry newline-delimited MCP JSON-RPC. The companion requires a running desktop and has no database driver. It supports the negotiated MCP initialization lifecycle through protocol revision `2025-11-25`.

`describe_object` takes `object` (the qualified name shown in the desktop grant) and `columns` (one through three distinct column names). The grant controls which names can be disclosed. A successful call returns a text content block containing JSON with `columns`, each with `name`, `native_type` and `nullable`. A refusal returns an MCP tool error with a bounded reason code.

For quoted identifiers, use the original PostgreSQL component names and double embedded quotation marks. The desktop escapes control characters for display. A client must encode the original characters in its JSON string.

## Reviewed schema comparisons

`list_comparison_grants` accepts an empty argument object and returns the current session’s opaque grant handles and permitted operations. In DataStratum, the user selects two PostgreSQL captures and reviews the exact structural result and duration. Each comparison grant ends on expiry, revocation or the end of its paired session. A client may also hold a separate column metadata grant.

`compare_schemas` accepts `{"grant":"<grant UUID>"}`. A successful response contains the exact JSON reviewed in the desktop as one UTF-8 text content block, bounded to 4 KiB. Its SHA-256 digest is available in `_meta["io.datastratum/comparison"]`. A client that receives only text content can compute the digest directly from those bytes. The result includes the ordered capture identifiers, schema name, observed differences and count of uncertain observations.

When the user has granted proposal permission and this session has received the comparison, `propose_migration` accepts `{"grant":"<grant UUID>","comparison":"<lowercase SHA-256>"}`. The desktop opens or focuses the corresponding migration review and returns `{"opened":true}`. Applying a migration requires a separate decision in the desktop.

## Optional client-held Ed25519 key

A cooperating client advertises `capabilities.experimental["io.datastratum/pairing"] = {"publicKey":"…"}` during initialization. The value is its raw 32-byte Ed25519 public key in lowercase hex. The response supplies `capabilities.experimental["io.datastratum/pairing"].challenge`. Sign the exact UTF-8 bytes of that string, including embedded line breaks. After `notifications/initialized`, send the JSON-RPC request `io.datastratum/prove` with `{"signature":"…"}` containing the 64-byte signature in lowercase hex. The challenge expires after 90 seconds and binds the session, the separately generated bridge key, the desktop key, a fresh nonce, the public client key and the label digest. Keep the client's private key in its own protected storage. A proof alone conveys no grant.

Standard clients omit the extension. The companion authenticates its local OS-account peer and proves possession of a fresh bridge key on each launch. The desktop authorizes the connected session. A native helper receives its six-digit challenge on a private inherited pipe and presents it locally. The helper exits on close, parent exit or the 90-second deadline. The desktop enforces code consumption and grant decisions.

## Response delivery and cancellation

The desktop marks disclosure at the synchronous handoff of a complete frame to the authenticated external bridge session. Grant updates and this handoff share the native broker's lock. During catalog work and final revalidation the transport watches for a disconnected peer. An MCP cancellation closes that operation's private connection, retires the session and prevents a subsequent request from receiving an abandoned response. Once handed off, the external session owns the result. The desktop receives no acknowledgment of STDIO consumption or downstream use.

While a connected client is idle, the host checks its pairing or grant every two seconds. Declining, expiring or revoking it releases the listener slot. If the terminal response reaches the bridge, subsequent calls return the host's denial reason.
