# Transfer and database workbench verification

The acceptance cases use disposable data. Native checks inspect the destination or read the result from the original execution. The browser checks use a test IPC bridge to exercise the desktop renderer.

The Linux x64 desktop host compiled with fixture support. All 174 standard desktop tests passed. The default run skipped 119 opt-in tests. The live tests called out below were run separately. The production renderer build, both generated TypeScript contract checks, Rust formatting and the workspace all-targets, all-features Clippy check (excluding the desktop host) passed. The combined Chromium run exercised the transfer, diagram, saved SQL Server, large-result and export screens. This run covered Linux only.

## Multi-table transfers

On Linux x86-64, MariaDB 11.6.2 and MySQL Community Server 8.4.13 passed the Rust driver test `wide_source_and_destination_preserve_keyed_write_boundaries` over verified TLS. The source and destination each had 272 columns. The test exercises all four write modes, including a second insert-missing pass and rollback on a different unique constraint. MySQL returned different local and UTC creation times for the same table. The driver now compares the metadata under the same session time zone during review and execution. Both engines also passed the keyless grid case with duplicate-looking rows. [Movement test](../../crates/mysql/tests/movement.rs) · [Grid test](../../crates/mysql/tests/table.rs)

The browser suites `data-movement`, `multi-connection-review` and `customer-transfer` passed on Linux x86-64 with Chromium 156. These exercise selection from the database and table entry points, per-table policies, changing the match key, approval, partial receipts and resume. The approval dialog restores keyboard focus on Escape. The layout was exercised at 795 pixels in dark mode. [Transfer browser suite](../../apps/desktop/tests/data-movement-browser.mjs)

The desktop command tests copied data in both directions between PostgreSQL 16.16 and MariaDB 11.6.2, migrated related tables, and compared the resulting data through independent native queries. A second desktop test copied between two SQLite files, mixed create/copy/skip decisions, repeated an insert-missing batch, and resumed a partial job. Changing an already verified destination row blocked further writes until the original value was restored. These tests used the host's normal directory ownership for the private receipt store. [Cross-engine desktop test](../../apps/desktop/src-tauri/src/workbench/movement_postgres/tests.rs) · [SQLite desktop test](../../apps/desktop/src-tauri/src/data_movement/tests.rs)

## Original query results

The result-storage tests capture 101,025 rows, read indexed pages across the spill boundary and check that previously indexed rows remain readable after a storage failure. The Chromium `large-result` and `query-export` suites exercise navigation beyond row 100,000, 1,000 rows per page, and an explicit page selection when full capture is unavailable. [Result storage](../../crates/results/src/row_capture.rs) · [Query export review](../../apps/desktop/src/query-export.tsx)

Native driver checks independently read every captured row after another session changed the source. SQLite 3.54.1 and SQL Server 2022 CU20 each returned the original 101,025 rows across 102 pages. MariaDB 11.6.2 returned all 103,823 original rows across 104 pages after the source table was dropped.

The desktop SQLite and SQL Server export tests checked the exact CSV files for both the complete original result and the selected page after the source changed. DuckDB's desktop test reached row 100,001. A separate PostgreSQL 16.16 application and CSV check compared all 101,025 original rows after another editor updated and dropped the source.

MariaDB 11.6.2 passed the desktop editor and network relay fixture. A native readback preserved an 80,000-byte cell, marked a 300,000-byte cell as omitted and kept the following page readable.

SQL Server also passed the driver test for streaming 52,025 rows from an `UPDATE … OUTPUT` statement, reading a later result set on the same session and rolling back the transaction. A separate cancellation case exposed a Tiberius limitation when the server sends its cancellation acknowledgement in a second TDS message. The workbench retires that session and reports the outcome as unknown. [SQL Server conformance](../../crates/sqlserver/README.md)

## Engine-specific cases

| Native fixture | Result exercised |
|---|---|
| PostgreSQL 16.16 | Seven grid fixture cases passed. They cover keyless tables and views with duplicate rows, composite keys, filters, byte-limited pages, column privileges and schema drift. Two separate diagram cases exercised composite relationship metadata, transactional replacement, changed constraint identity and drop. |
| SQLite 3.54.1 | A composite unique key identified rows in a destination without a primary key. Update-only and insert-missing preserved existing values. A conflict on another constraint rolled back the batch. |
| DuckDB 1.4.2 and Parquet | All 36 driver tests passed across the standard and opt-in runs. A separate composite-key probe exercised the four write modes, rollback on a unique conflict, and readback of exact numeric, binary and Unicode values. Parquet supplied the read-only source. |
| MongoDB 8.0.20 | The native movement test verified BSON types, collection identity, insert-missing, top-level field merge, update-only skips, and insertion during upsert. |
| Redis 7.4.12 and Valkey 8.1.3 | The cross-engine movement test exercised both directions, duplicate handling, absolute expiry and rollback of an overwritten value. |
| SQL Server 2022 CU20 | The conformance tests for negotiated plain TCP and verified TLS, wide and keyless grids, primary-key write policies, and independent copied-value and schema checks all passed. |

The Linux Chromium `live-diagram` and `live-diagram-schema` suites exercised finding a relationship, staging an edit or drop, reviewing its SQL, and refreshing the diagram. The native MariaDB, PostgreSQL and SQL Server fixtures independently checked catalog state after a relationship change. MySQL 8.4.13 rejected atomic replacement, then successfully applied a separately reviewed drop and add. A fresh catalog lookup verified the new constraint.

The native SQL Server saved-profile desktop test exercised Test, Save and Connect, database discovery, opening a second database and a second window with the saved login, rejection of a stale or wrong-window editor, and disconnect/reconnect. It passed against the same SQL Server 2022 fixture using verified TLS and plain TCP. [Saved-profile fixture](../../apps/desktop/src-tauri/src/sqlserver/profile_fixture.rs)

## Repeating a reviewed transfer

A disposable MariaDB 11.6.2 fixture used the databases `orders_dev` and `orders_staging`. It selected `addresses`, `orders` and `customers` with the child tables first and used Insert missing over verified TLS. The first transfer inserted seven rows, skipped two and verified all seven inserts. Between runs, a separate client edited two destination rows and added one source order. The next transfer inserted and verified the new order, skipped nine rows and updated zero. Independent queries checked the typed values, both foreign keys, destination-only rows and the two edits. Review and execution took 1.90 and 5.07 seconds on the first run, and 2.47 and 3.94 seconds on the repeat. These timings describe this fixture only.

The same server accepted 64 tables and rejected a selection of 65. The 64-table run copied and verified 16,447 rows containing 67,110,880 payload bytes. The private snapshot used 68,119,494 bytes. Review took 13.84 seconds. Execution took 153.83 seconds, including 22.45 seconds for initial checks and source capture. MariaDB recorded 16,447 inserts and 129 commits. An independent query compared every payload and confirmed the unselected table stayed empty. Keep the 64-object limit for now. Measure batched writes and verification reads against this workload before raising it.

On SQL Server 2022 CU20, the native test compared composite `nvarchar` and `uniqueidentifier` keys over verified TLS. The binary collation distinguished case, the case-insensitive collation folded it, and both treated trailing spaces as equal. A repeated Insert missing preserved the existing payloads. A separate regression for cancellation acknowledgement remains open. [SQL Server fixture](../../crates/sqlserver/tests/conformance/grid_fixture.rs) · [Cancellation issue](https://github.com/maikelohcfg/datastratum/issues/23)

Two MariaDB tables with 5,600 rows and 366,912,000 raw payload bytes produced more than 2.2 billion serialized bytes because the strings required escaping. The run reached a sampled 2,147,126,371 snapshot bytes and refused to dispatch at the 2 GiB limit after 160.48 seconds. Both destinations remained empty. A separate run hit the MySQL-family 16 KiB per-cell movement limit and likewise wrote zero rows. Keep the snapshot limit and surface the affected table and limit earlier. Raising the aggregate limit alone would leave the per-cell constraint in place.
