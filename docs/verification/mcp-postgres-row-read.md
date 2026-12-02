# External MCP PostgreSQL row-read grants

From a selected table in a saved PostgreSQL connection, the desktop can authorize one exact page for one paired STDIO session. The review binds the saved connection and revision, database, login, restricted role, table, key and column identities, ordered window and encoded bytes. Reading requires a complete matching observation on a separate read-only connection immediately before handoff. PostgreSQL observes changes at statement boundaries. [Desktop guide](../../apps/desktop/README.md#share-one-postgresql-row-page-with-a-paired-mcp-client) · [Approved design](../design/mcp-postgres-row-read-v1/review.md)

## External client and database

On macOS 27.2.1 arm64, installed Codex CLI 0.159.2 called the production STDIO companion against a disposable PostgreSQL 16.16 TLS database. Its app-server used zero model prompts. The desktop harness used the ordinary saved-profile and Tauri commands, a test WebView and a fixture TLS root. It exercised these outcomes:

- Pairing alone discovered zero row grants. The reader saw only three explicitly granted columns. Requesting the private column, widening the tool request or previewing an oversized page failed.
- The reviewed five-row body matched Codex's response byte for byte, including bigint keys over JavaScript's safe integer range, a boolean and SQL NULL. The companion acknowledged a successful STDIO write. The same handle could not read again. A separately reviewed empty page was delivered once.
- Revoking a grant, editing a selected row and revoking a selected column privilege each withheld an in-flight read. The grants could not be replayed. The fixture restored its intentional row edit and confirmed the final table checksum. The desktop's private state contained neither the shared nor the private synthetic row marker.

[Actual-client fixture](../../scripts/mcp_row_read_codex.py) · [Desktop command assertions](../../apps/desktop/src-tauri/src/mcp_row_integration.rs)

## Limits and recovery

The driver returned the approved example as 266 UTF-8 bytes. PostgreSQL withheld a 9 MiB text cell and refused pages whose complete escaped JSON exceeded 4 KiB. Real role, schema and table changes were exercised, including database and schema ownership, public-only and table-level privileges, column replacement, inherited tables, row policies and generated columns. [Driver fixture](../../crates/postgres/tests/row_read.rs)

Seven companion transport tests passed, including exactly 4,096 bytes, cancellation and a closed client output pipe. The desktop consumes the grant before any result bytes leave it. A failed or unacknowledged STDIO write leaves an uncertain receipt. A confirmed write means the bridge flushed the response to the client's stream. The client may retain it. The native registry tests also checked that a late acknowledgement records the original operation after a new review begins. [Companion tests](../../crates/mcp-bridge/tests/stdio.rs) · [Native receipt tests](../../apps/desktop/src-tauri/src/mcp_clients/tests.rs)

Chrome 158.0.8127.107 on macOS arm64 exercised the compiled renderer with an instrumented native bridge at seven sizes from 360 × 640 to 1440 × 900. The browser checks covered exact bytes, control-character display, consent reset, large bigint keys, oversized and empty pages, grant expiry, revocation and uncertain delivery. Existing pairing and comparison workflows also passed. [Row review browser test](../../apps/desktop/tests/mcp-rows-browser.mjs)

## Installed desktop

The Debian amd64 package ran with WebKitGTK 2.50.6 in an unprivileged Debian 12 account on the local macOS arm64 host. Its actual WebView authorized five rows and three columns from a saved PostgreSQL 16.16 profile. The bundled companion returned the same 350 UTF-8 bytes as the desktop preview. A second request with that handle was denied. The package was 50,274,780 bytes with SHA-256 `399803dc0af6b7372aeb9b500a4140ce5b96058e79832f78c9e586f61ed9519b`. [Installed desktop](mcp-postgres-row-read-debian.png) · [Installed walkthrough](../../infrastructure/linux-smoke/mcp-row-ui.py)

```sh
python3 scripts/mcp_row_read_codex.py
python3 crates/postgres/tests/row_read_fixture.py
cargo test --locked --offline -p datastratum-mcp-bridge --test stdio
```
