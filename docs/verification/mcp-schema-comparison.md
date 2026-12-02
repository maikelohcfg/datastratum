# External MCP schema comparison grants

A paired STDIO client can discover its own comparison grant, receive the exact reviewed comparison and optionally ask DataStratum to open the corresponding local migration plan. The desktop binds the ordered capture IDs, saved profile revisions, PostgreSQL identities, actual visible schema contents, expiry and authenticated session. Grants expire with the session. The desktop verifies the two sources again before releasing the result. Each database supplies an independent read-only observation. PostgreSQL servers do not share an atomic cross-database snapshot. [Approved concept](../design/mcp-schema-comparison-v1/review.md) · [Desktop walkthrough](../../apps/desktop/README.md#share-a-postgresql-schema-comparison-with-a-paired-mcp-client)

## Actual client and PostgreSQL

On macOS 27.2.1 arm64, stock Codex CLI 0.159.2 used its app-server tool-call API and DataStratum’s STDIO companion, with zero model prompts. The desktop command harness created ordinary saved profiles for two disposable PostgreSQL 16.16 databases, captured their schemas through the snapshot commands and compared them. Codex received the eight structural differences, byte-for-byte as reviewed. With separate handoff permission it requested the M4 migration plan. The native harness retrieved the ordinary three-step plan and acknowledged the matching fingerprint. The client received only the opened receipt. Both source catalog and row hashes matched. This run exercised the real companion, database and desktop commands through a test WebView with a fixture-only TLS root. [Native fixture](../../apps/desktop/src-tauri/src/mcp_comparison_integration.rs) · [Stock client harness](../../scripts/mcp_comparison_codex.py)

The fixture exercised denial before pairing, an empty discovery result after pairing alone, human disclosure consent, comparison-only permission, a proposal request before receiving the comparison and a changed comparison identity. It held a read before delivery, then revoked its grant. It repeated that check by removing the database privilege on a previously visible table. Both results were withheld. An already-open local plan follows normal desktop authority. The client receives no execution capability.

## Desktop and protocol checks

Chrome 158 on macOS arm64 exercised the compiled workbench at seven viewport sizes using an instrumented native bridge. The browser tests covered exact UTF-8 result display, limited visibility, selection across empty eligible pages, invalidation of consent, optional handoff, foreground plan fingerprint acknowledgement and repeated requests focusing one tab. Existing metadata and AI disclosure checks passed. The PostgreSQL and disconnected shells support the plan handoff. Other engine workspaces keep their existing session and the request can time out. [Renderer tests](../../apps/desktop/tests/mcp-comparison-browser.mjs)

Six real STDIO companion tests passed on macOS, including a full 4,096-byte comparison, cancellation and closed-desktop behavior. Targeted native tests checked that an uncertain-only name stays out of the JSON, and that the desktop refuses both an over-count comparison and a UTF-8 payload over the byte budget. The result contains identifiers and classifications. Native SQL expressions and data rows stay local. [Companion tests](../../crates/mcp-bridge/tests/stdio.rs) · [Native projection](../../apps/desktop/src-tauri/src/workbench/snapshots/comparison/external.rs)

## Installed packages

The macOS arm64 DMG launched from a read-only mount and used its bundled companion to pair and revoke a stock Codex session. The full database comparison and migration review on macOS ran in the command harness described above. This revision has no native Windows execution evidence.

The installed Debian amd64 application (WebKitGTK 2.50.6) captured both PostgreSQL 16.16 sources through saved profiles. Its bundled STDIO client received all eight reviewed differences and opened the matching migration plan in the desktop. Revoke blocked the next request. Schema and fixture-row hashes matched at the end. [Installed walkthrough](../../infrastructure/linux-smoke/mcp-comparison-ui.py) · [Installed desktop screenshot](mcp-schema-comparison-debian.png)

| Package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS arm64 DMG | 58,803,784 | `f6940e342b5e48e276ff8cd898a134bb1e77f7f48f88a610be0291650c402c72` |
| Debian amd64 DEB | 50,216,720 | `64ad1113a3fe5522d440b356d9f7ee4d6b43c67ec900b2a3d77294b226405eb8` |

```sh
python3 scripts/mcp_comparison_codex.py
cargo test --locked --offline -p datastratum-mcp-bridge --test stdio
cargo test --locked --offline -p datastratum-desktop external_result_hides_uncertain_names_and_refuses_partial_results
```
