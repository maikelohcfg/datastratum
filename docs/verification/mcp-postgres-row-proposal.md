# External MCP staging row proposals

DataStratum binds a proposal to one authenticated transport and one cell captured from a live Table Data tab on a saved PostgreSQL Staging profile. The client sends a typed replacement. The desktop obtains the remaining inputs from the native row handle and PostgreSQL. It compares the restricted writer's observation against the selected cell before granting access. [Approved design](../design/mcp-postgres-row-proposal-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#review-a-staging-row-change-from-a-paired-client)

## Stock Codex and a live database

On macOS 27.2.1 arm64, stock Codex CLI 0.159.2 paired with the production STDIO companion. The native fixture invoked the desktop's normal Table Data, pairing, grant, approval and verification commands through a Tauri test WebView. PostgreSQL 16.16 ran in a disposable TLS database with five synthetic rows. An independent connection checked the database while the first request awaited approval and after all five cases. [Client and database fixture](../../scripts/mcp_change_codex.py) · [Desktop commands exercised](../../apps/desktop/src-tauri/src/mcp_change_integration.rs)

| Desktop decision or event | Observed result |
| --- | --- |
| One reviewed approval | All five original values were intact before approval. PostgreSQL committed the selected change once. The client received a job handle and a committed status. Duplicate proposal submissions and desktop decisions failed. |
| Another session edited the row | The guarded change rolled back. The desktop's fresh read showed the competing value and the operator kept it. |
| Commit acknowledgement lost | The desktop fixture suppressed the successful commit acknowledgement. A fresh connection observed the intended value. The client still saw an unknown commit outcome. |
| Scope revoked with a write staged | The fixture paused the worker after the native update and revoked its grant before commit dispatch. The row retained its original value and the client lost access to the decision receipt. |
| Desktop declined | No job handle was issued and the row retained its original value. |

The database kept all five private-column values intact. A scan of the fixture's private application state found no literal original or replacement markers and no database password. The client received scoped handles and coarse statuses. No model prompts were used.

## PostgreSQL driver

A separate test dropped a real PostgreSQL COMMIT reply through a local proxy. It also exercised a competing writer, a role privilege revoked after staging, a stale version after an edit was changed back, a two-second lock timeout, a five-second transaction deadline, replay, and fresh reads of missing or oversized values. The driver accepts an ordinary permanent table with its sole built-in bigint primary-key index and a non-nullable built-in text column. It checks the restricted writer's role membership, grants, table shape and native identities. [Driver fixture](../../crates/postgres/tests/row_proposal_fixture.py) · [PostgreSQL assertions](../../crates/postgres/tests/row_proposal.rs)

## Local receipts

The native authority consumes the desktop decision once. Before commit dispatch, it records the job phase in SQLite and rechecks both the source and paired grant. Only unresolved jobs retain an authenticated, encrypted recovery payload. Its key lives in a separate local, account-protected store. A new pairing cannot take over another transport's approval or job handle. If two clusters reuse the same database, table, column and row identifiers, an unresolved cell can conservatively block a further approval until verification resolves the first job.

## Reproduce

```sh
python3 scripts/mcp_change_codex.py
python3 crates/postgres/tests/row_proposal_fixture.py
cargo test --locked --offline -p datastratum-mcp-bridge --test stdio
```
