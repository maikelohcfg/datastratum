# External MCP staging row proposals

DataStratum binds a proposal to one authenticated transport and one cell captured from a live Table Data tab on a saved PostgreSQL Staging profile. The client sends a typed replacement. The desktop obtains the remaining inputs from the native row handle and PostgreSQL. It compares the restricted writer's observation against the selected cell before granting access. [Approved design](../design/mcp-postgres-row-proposal-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#review-a-staging-row-change-from-a-paired-client)

## Stock Codex and a live database

On macOS 27.2.1 arm64, stock Codex CLI 0.159.2 paired with the production STDIO companion. The native fixture invoked the desktop's normal Table Data, pairing, grant, approval and verification commands through a Tauri test WebView. PostgreSQL 16.16 ran in a disposable TLS database with five synthetic rows. An independent connection checked the database while the first request awaited approval and after all six cases. [Client and database fixture](../../scripts/mcp_change_codex.py) · [Desktop commands exercised](../../apps/desktop/src-tauri/src/mcp_change_integration.rs)

| Desktop decision or event | Observed result |
| --- | --- |
| One reviewed approval | All five original values were intact before approval. PostgreSQL committed the selected change once. The client received a job handle and a committed status. Duplicate proposal submissions and desktop decisions failed. |
| Another session edited the row | The guarded change rolled back. The desktop's fresh read showed the competing value and the operator kept it. |
| Commit acknowledgement lost | The desktop fixture suppressed the successful commit acknowledgement. A fresh connection observed the intended value. The client still saw an unknown commit outcome. |
| Scope revoked with a write staged | The fixture paused the worker after the native update and revoked its grant before commit dispatch. The row retained its original value and the client lost access to the decision receipt. |
| Desktop declined | No job handle was issued and the row retained its original value. |
| PostgreSQL revoked UPDATE before the desktop decision | The database refused the change. Restoring the writer’s privilege did not make the consumed approval reusable. |

The database kept all five private-column values intact. A scan of the fixture's private application state found no literal original or replacement markers and no database password. The client received scoped handles and coarse statuses. No model prompts were used.

## PostgreSQL driver

A separate test dropped a real PostgreSQL COMMIT reply through a local proxy. It also exercised a competing writer, a role privilege revoked after staging, a stale version after an edit was changed back, a two-second lock timeout, a five-second transaction deadline, replay, and fresh reads of missing or oversized values. The driver accepts an ordinary permanent table with its sole built-in bigint primary-key index and a non-nullable built-in text column. It checks the restricted writer's role membership, grants, table shape and native identities. [Driver fixture](../../crates/postgres/tests/row_proposal_fixture.py) · [PostgreSQL assertions](../../crates/postgres/tests/row_proposal.rs)

## Local receipts

The native authority consumes the desktop decision once. Before commit dispatch, it records the job phase in SQLite and rechecks both the source and paired grant. Only unresolved jobs retain an authenticated, encrypted recovery payload. Its key lives in a separate local, account-protected store. A new pairing cannot take over another transport's approval or job handle. If two clusters reuse the same database, table, column and row identifiers, an unresolved cell can conservatively block a further approval until verification resolves the first job.

## Installed desktop

On macOS 27.2.1 arm64 the mounted release DMG paired and revoked a stock Codex client. The package was 59,299,395 bytes with SHA-256 `00bc9d4190f49c63973686a2af254930eb96e92b8cfc6ce6cbfb22e5bbfa2ab1`. The live staging write on macOS used the desktop command harness above. [Mounted package check](../../scripts/macos_mcp_desktop.py)

The installed Debian amd64 release ran in a disposable, unprivileged account with WebKitGTK 2.50.6. Its actual Table Data grid granted one staging proposal to the paired client. The user-interface walkthrough reviewed the six parameters, approved the change and checked the client’s scoped job receipt. An independent PostgreSQL read confirmed exactly one reviewed cell changed. The package was 50,733,472 bytes with SHA-256 `fc0405b70276e10f0fbf75152ec95fc7aba20462eea9bd60c6ef91ca9b469d12`. [Installed review screen](mcp-postgres-row-proposal-debian.png) · [Packaged walkthrough](../../infrastructure/linux-smoke/mcp-change-ui.py)

The compiled frontend ran at seven widths in Chrome 158.0.8127.107 on macOS arm64. It exercised grant expiry, revocation, the exact typed parameters, conflict handling, verification and retained receipts. Eleven native registry checks and nine STDIO tests exercised the companion authority and transport. [Renderer checks](../../apps/desktop/tests/mcp-change-browser.mjs)

## Reproduce

```sh
python3 scripts/mcp_change_codex.py
python3 crates/postgres/tests/row_proposal_fixture.py
cargo test --locked --offline -p datastratum-mcp-bridge --test stdio
```
