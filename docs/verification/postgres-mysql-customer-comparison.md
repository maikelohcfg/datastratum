# PostgreSQL–MySQL keyed customer data comparison

The comparison starts from a saved PostgreSQL profile’s `public.customers` Table Data document. The target is an existing InnoDB `customers` table in the selected MySQL profile’s database. Both accounts can be read-only. The user reviews the seven-field mapping and explicitly chooses how to interpret the target DATETIME(6). [Approved visual concept](../design/postgres-mysql-data-comparison-v1/review.md) · [Desktop instructions](../../apps/desktop/README.md)

## Counts and evidence

Each connection owns a separate repeatable-read snapshot. The view shows each server’s observation time during snapshot setup and whether PostgreSQL row security was active. Counts describe rows visible to the selected readers. A change committed between the two snapshots can appear on only one side. When PostgreSQL row security is active, the driver streams one ordered SQL statement. PostgreSQL evaluates volatile policy expressions as it reads rows.

The native merge walks signed BIGINT keys in ascending order. It compares all six non-key fields, including exact numeric(24,8) values, UTC calendar values at microsecond precision, and case-sensitive UTF-8 text. Counts and keys cross the WebView boundary as decimal strings. The result retains an ordered prefix of at most 128 different keys and 512 KiB of serialized examples. After either bound, the scan continues counting the full union. Missing rows, SQL NULLs and empty strings have separate representations. A value outside the supported mapping or native input budget makes the comparison incomplete. [Merge and retention](../../apps/desktop/src-tauri/src/transfer_commands/comparison/merge.rs) · [PostgreSQL reader](../../crates/postgres/src/comparison.rs) · [MySQL reader](../../crates/mysql/src/comparison.rs)

An admitted read belongs to one source session and table tab, two saved profile revisions and a run ID. An identical start can recover its current status. A different selection cannot adopt it. Closing the document releases its result. Cancellation and interrupted reads expose no final counts or retained rows. The comparisons service holds the examples in memory. [Desktop commands](../../apps/desktop/src-tauri/src/transfer_commands/comparison.rs) · [Worker](../../apps/desktop/src-tauri/src/transfer_commands/comparison/worker.rs)

## Live fixtures

The saved-profile Tauri regression on macOS arm64 connected over verified TLS to disposable PostgreSQL 16.16 and MySQL 8.4.13. Each table held 100,000 rows. A separate MySQL connection committed a change after both snapshots were open.

| Observation | Equal | Changed | PostgreSQL only | MySQL only |
| --- | ---: | ---: | ---: | ---: |
| Original pinned snapshots | 99,994 | 4 | 2 | 2 |
| A fresh pair after that commit | 99,993 | 5 | 2 | 2 |

The retained examples included a decimal change of 0.00000001, a one-microsecond timestamp change, case-sensitive text, NULL versus empty text and the exact key 9007199254740993. MySQL denied a partially granted reader with error 1143 and SQLSTATE 42000. Losing the target connection or cancelling the comparison yielded no final counts or examples. The desktop rejected attempts to retrieve a receipt from another table tab, after a saved profile revision changed, or after disconnecting the source session. [Tauri regression](../../apps/desktop/src-tauri/src/transfer_commands/tests/comparison_flow.rs) · [Disposable fixture](../../apps/desktop/src-tauri/tests/customer_comparison.py)

The adapter regression covers both signed BIGINT endpoints, per-page byte limits, unsupported values and disposal of readers. It also exercises a role with column-level PostgreSQL grants and a statement-time row policy, including a pause while consuming its results. On MySQL, the connection records the login presented by the client and the account whose grants the server actually applied. [Adapter assertions](../../crates/mysql/tests/customer_comparison.rs)

The concurrency fixture queues PostgreSQL column replacement, primary-key replacement and a truncate-and-repopulate while the comparison is waiting for its first read lock. The adapter checks the locked relation, physical storage, mapped fields and selected key against the source tab before it will return a comparison. A separate MySQL fixture renames two populated tables atomically while the reader waits, and checks that the result belongs to the table locked under the selected name. The existing customer transfer independently matched all seven values for 100,000 keys. [Concurrent fixture](../../crates/mysql/tests/customer_comparison_fixture.py) · [Transfer regression](../../crates/mysql/tests/customer_transfer.rs)

## Desktop qualification

The packages were built locally from revision `21b3d66`, tree `16a36c882e6f58acc8f6a770530730c6519722a7`. The full workbench suite passed in Chromium 149.0.7827.55 on macOS arm64. A focused Chrome 158.0.8127.107 run exercised the compiled comparison at seven viewport sizes, including keyboard navigation, exact key search, limited evidence, delayed responses and saved-profile host equivalence. The Rust workspace passed 307 tests with 132 opt-in cases skipped. The live fixtures above ran separately. Strict workspace and fixture-feature Clippy, Rust formatting and generated TypeScript contract verification passed. [Browser regression](../../apps/desktop/tests/customer-comparison-browser.mjs)

| Package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS arm64 DMG | 56,149,158 | `9ce8615fd2b38d5a39b1100097e5e9bcde23b3e999d7eb4277082325fc305264` |
| Debian AMD64 DEB | 47,128,048 | `86a22e3b0221555085f1b19cf7f5399c269ab7d8bc9edea4eae762329275a8a7` |
| Windows x64 NSIS | 22,418,285 | `2fc7b27fc406c0f9dcda14f74413b09d7311baee3797a34b3c4f79a1300237cb` |

The installed Debian 12.14 AMD64 app ran under emulation on the arm64 host with WebKitGTK 2.50.6. From a saved PostgreSQL profile, the walkthrough opened Table Data, selected the saved MySQL profile, confirmed UTC and completed the read. All four counts and the total number of distinct keys matched an independent full-table comparison. The inspector preserved the decimal and timestamp differences, the large signed key, SQL NULL and empty text. Independent hashes of both tables matched before and after. After the app closed, a scan of its state directory found none of three inspected customer values. Package inspection verified 626 staged source files and all 80 embedded frontend payloads. [Installed Debian result](postgres-mysql-customer-comparison-debian.png) · [GTK walkthrough](../../infrastructure/linux-smoke/customer-comparison-ui.py)

On macOS 27.2.1 arm64, the mounted app verified the saved MySQL reader using its selected CA. The saved PostgreSQL profile rejected the disposable certificate because its issuer was absent from this Mac’s trust store. A separately configured fixture launcher opened the real PostgreSQL Table Data tab, where the app correctly required a saved source to start a comparison. Both complete table hashes matched before and after the walkthrough. The successful end-to-end macOS comparison used the native Tauri commands with a fixture-scoped CA. [Mounted macOS entry](postgres-mysql-customer-comparison-macos-entry.png) · [Installed walkthrough](../../scripts/customer_comparison_acceptance.py)

The Windows installer was cross-built and unpacked locally. Inspection verified the x64 GUI executable, all five comparison commands and capabilities, the bundled DuckDB runtime and all 80 embedded frontend payloads. Native Windows installation and execution remain unverified.

## Reproduction

Run the adapter and saved-profile fixtures from the checkout root. Both create their own TLS-protected database servers. The installed walkthrough accepts a local macOS or Debian package.

```sh
python3 crates/mysql/tests/customer_comparison_fixture.py
python3 apps/desktop/src-tauri/tests/customer_comparison.py
pnpm desktop:build
pnpm desktop:test
python3 scripts/customer_comparison_acceptance.py --help
```
