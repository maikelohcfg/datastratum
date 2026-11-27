# Comparing saved PostgreSQL schemas

From the snapshot inspector, choose **Compare captures…** to compare two saved observations of the same PostgreSQL schema. The desktop can compare across database names, roles and profile revisions while disconnected. The reference and target cards retain their own origin, visibility, time and SHA-256 fingerprint. [Desktop guide](../../apps/desktop/README.md#compare-two-saved-postgresql-schemas) · [Approved design](../design/postgres-schema-comparison-v1/review.md)

## What a difference means

The native service matches exact identifiers within the same table and object category. It compares types, defaults, nullability, shared column order and PostgreSQL’s key and index definitions. A table observed on only one side contributes a single observation. Its saved definitions are available through paged reads. When the missing side had limited coverage, the table’s status is uncertain. A captured foreign key whose expression was hidden is also uncertain. Filters preserve the totals for the full pair. [Native comparison](../../crates/application/src/comparison.rs) · [Generated contract source](../../crates/core/src/comparison.rs)

The desktop reads both receipts and their contents in one SQLite transaction. It verifies the capture limits, stored entry counts and format-1 fingerprints before classifying the pair. The observation list carries identifiers and classifications. Opening a row requests the native definitions for that row. [Desktop service](../../apps/desktop/src-tauri/src/workbench/snapshots/comparison.rs)

## Verification

The serial Rust workspace run passed 283 tests with 118 opt-in cases skipped. Rust formatting, strict workspace Clippy and the generated TypeScript contract check passed. Four native comparison IPC tests exercised exact-name and category matching, reversal, limited visibility, external changes to cached data and one-sided table pages. They compared 10,000 differences across 500 tables, accepted an 8 MiB capture and rejected one byte over the limit. The PostgreSQL 16.16 integration test also captured a changed default and compared both observations after reopening the native host. [Boundary and integrity tests](../../apps/desktop/src-tauri/src/workbench/snapshots/comparison/tests.rs) · [Host integration](../../apps/desktop/src-tauri/src/workbench/snapshots/tests.rs)

The complete desktop browser suite passed on macOS arm64 in Chromium 149.0.7827.55. Chrome 158.0.8127.88 exercised seven window sizes, pair selection across capture pages, exact side evidence, reversed direction, limited coverage, equal captures, read errors and responses arriving after their pair changed. Independent review identified an extra `DEFAULT` prefix on generated columns. Revision `6acf7bd` displays PostgreSQL’s captured expression independently of type and nullability. Regression checks cover identity, stored generation and a simultaneous type change. [Browser tests](../../apps/desktop/tests/schema-comparison-browser.mjs)

The final read-only DMG ran on macOS 27.2.1 arm64 with WebKit 22625.2.8.11.9. Its 68-action walkthrough showed seven differences across the complete captures, matching definitions for the initial pair, and four uncertain observations for the restricted login. It verified both directions of the `quantity` default, the changed index order, the foreign key action, and a one-sided table. The DMG contained the native comparison commands and permissions and all 59 production web assets. It measured 53,952,575 bytes with SHA-256 `0881936ddb71eb398bf5bee2b0820b3120d08f96d58272ce94e828bba6dccf08`. [Packaged macOS comparison](postgres-schema-comparison-macos.png)

The installed DEB completed the same 68 actions as an unprivileged user on emulated Debian 12.14 amd64 with WebKitGTK 2.50.6. Both origin cards identified the database, role, sequence and revision. The offline inspector showed the seven full-coverage differences and kept the unavailable key definition on its restricted side. Inspection verified 513 source inputs and all 59 embedded web assets. The package measured 44,796,224 bytes with SHA-256 `67d97790caf454f630c65c3a740c053d50ce672080752f33d33d0d128a6dc9ca`. [Installed Debian comparison](postgres-schema-comparison-linux.png)

The locally cross-built Windows x64 NSIS installer measured 20,928,231 bytes with SHA-256 `7198b73a5ff9e0b15354e46c6361aaddabcce9f61ca29d50af86a568ec592720`. Inspection verified the linked PE32+ executable, its DuckDB runtime and notices, the two comparison commands and permissions, and all 59 embedded web assets. Native Windows installation and interaction remain unverified.

A second 38-action walkthrough on each final macOS and Debian package checked PostgreSQL’s native identity and stored-generation clauses on both sides, including an ordinary default changed to a generated expression. Its independent reference queried `information_schema.columns`. [Generated-column walkthrough](../../scripts/postgres_generated_comparison_acceptance.py)

## Reproducing the desktop walkthrough

The fixture creates independent Development and Staging databases on a disposable TLS PostgreSQL server. The packaged app captures them while they match, captures Staging again after the fixture owner changes it, and captures Staging with a restricted login. The verifier checks every captured definition against separate PostgreSQL catalog reads. After restarting the app disconnected, it disables both logins and confirms there are no remaining sessions for either user. The walkthrough then exercises the comparison through the snapshot inspector. [Walkthrough](../../scripts/postgres_comparison_acceptance.py) · [Reference fixture](../design/postgres-schema-comparison-v1/fixture_probe.py)

```sh
python3 scripts/postgres_comparison_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/postgres_comparison_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
python3 scripts/postgres_generated_comparison_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
pnpm desktop:build
pnpm desktop:test
```
