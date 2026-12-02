# External MCP PostgreSQL estimate and editor handoff

The desktop can grant a paired session one structural plan, optionally followed by one request to open the same generated SQL as an unsent editor. The SQL has one bigint parameter and a fixed five-row limit. The generated SQL qualifies the built-in bigint comparison operator so an editor with a different search path preserves the reviewed comparison. PostgreSQL plans it in a dedicated read-only transaction as `ds_mcp_reader`. The existing PostgreSQL plan decoder supplies allowlisted node types and validated native numeric spellings. Only each node's depth, type, estimated rows, width and two costs enter the client response. Estimates over 64 nodes, 12 levels or 4 KiB are withheld in full. [Approved design](../design/mcp-postgres-query-review-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#share-an-estimate-or-open-its-sql-in-a-desktop-tab)

## Actual external client

On macOS 27.2.1 arm64, stock Codex CLI 0.159.2 used the STDIO companion and a saved profile for a disposable PostgreSQL 16.16 TLS database. The native fixture drove the desktop's normal Tauri commands and editor registry through a test WebView. It populated 5,006 synthetic rows and analyzed the table. No model prompts were used.

- Pairing alone discovered zero query grants. A plan-only grant returned the exact reviewed nodes once and denied the editor request. The client could supply only a grant handle.
- With editor permission, opening before receiving the estimate was denied. Once Codex received it, its request created a new native editor on the same saved connection. The SHA-256 of the draft SQL matched the reviewed SQL, the positional placeholder remained in the draft, and the parameter value stayed on the desktop. The native editor rejected use before adoption and had no execution batch after acknowledgement. Repeating the client request was denied.
- A mismatched SQL fingerprint closed the provisional draft, denied replay and left the earlier editor open. The transport serializes a dependent call with the preceding stdout acknowledgement so a client can request its draft immediately after receiving the estimate.
- Revoking the restricted role's column privilege during a pending estimate withheld the response. Table data retained its original checksum, and the local private files excluded synthetic cell markers and the bound bigint value.

[Actual-client fixture](../../scripts/mcp_row_read_codex.py) · [Native handoff assertions](../../apps/desktop/src-tauri/src/mcp_query_integration.rs)

## Renderer and transport

Chrome 158 on macOS arm64 exercised the compiled workbench with instrumented Tauri commands, including the actual Monaco editor. It checked consent reset, estimate-only access, the optional fresh draft, preservation of the previous tab, an empty binding, a mismatched SQL fingerprint and a changed target. The test intercepted editor commands to check that the handoff issued zero executions or estimates. [Browser workflow](../../apps/desktop/tests/mcp-query-browser.mjs)

Eight STDIO companion tests and eight native registry tests covered one-use delivery, scoped discovery, cancellation, revocation, failed output writes and late acknowledgements. A completed STDIO write confirms handoff to the client pipe. Subsequent use by the client is outside the desktop's observation. [Companion tests](../../crates/mcp-bridge/tests/stdio.rs) · [Native receipt tests](../../apps/desktop/src-tauri/src/mcp_clients/tests.rs)

```sh
python3 scripts/mcp_row_read_codex.py --query-plan
python3 crates/postgres/tests/row_read_fixture.py
cargo test --offline --locked -p datastratum-postgres external_tree_exposes_only
```
