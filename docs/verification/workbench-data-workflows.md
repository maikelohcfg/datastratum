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

SQL Server also passed the driver test for streaming 52,025 rows from an `UPDATE … OUTPUT` statement, reading a later result set on the same session and rolling back the transaction. The cancellation fixture also exercised an acknowledgement delivered in a second TDS message. Over verified TLS and plain TCP, the same SQL Server 2022 CU20 session retained its open transaction, ran a follow-up query and rolled back. When a proxy withheld the acknowledgement, the workbench reported an unknown outcome and retired the session. A changed session identity also caused retirement. [SQL Server conformance](../../crates/sqlserver/README.md)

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

On SQL Server 2022 CU20, the native test compared composite `nvarchar` and `uniqueidentifier` keys over verified TLS. The binary collation distinguished case, the case-insensitive collation folded it, and both treated trailing spaces as equal. A repeated Insert missing preserved the existing payloads. The cancellation fixture separately verified same-session reuse after acknowledgement. [SQL Server fixture](../../crates/sqlserver/tests/conformance/grid_fixture.rs) · [Cancellation issue](https://github.com/maikelohcfg/datastratum/issues/23)

Two MariaDB tables with 5,600 rows and 366,912,000 raw payload bytes produced more than 2.2 billion serialized bytes because the strings required escaping. The run reached a sampled 2,147,126,371 snapshot bytes and refused to dispatch at the 2 GiB limit after 160.48 seconds. Both destinations remained empty. A separate run hit the MySQL-family 16 KiB per-cell movement limit and likewise wrote zero rows. Keep the snapshot limit and surface the affected table and limit earlier. Raising the aggregate limit alone would leave the per-cell constraint in place.

The Linux x86-64 production renderer passed the `data-movement`, `customer-transfer` and `multi-connection-review` suites. With 20 selected tables, loading preserved 18 Insert missing and two Upsert policies. The fixture exercised repairing one changed match key, stale setup revisions, ambiguous endpoint names, and explicit approval before dispatch. A separate packaged-capability check compares the registered movement handlers with the permissions granted to the main and additional workbench windows. The caret and SQL workspace browser checks passed on Linux Chromium. The packaged macOS caret check remains deferred.

The MySQL 8.4.13 and MariaDB 11.6.2 driver runs compared binary and case-insensitive composite text keys, repeated Insert missing and independently checked destination values. MariaDB also exercised its native UUID type. SQLite exercised its built-in BINARY, NOCASE and RTRIM comparisons. DuckDB 1.4.2 exercised binary string and UUID key matching and rejection of declared text-key collations. MongoDB retains its native `_id` policy, Redis and Valkey retain exact key matching, and Parquet is a read-only source. The uncertain-write comparison applies to eligible relational copies with retained evidence. [Transfer guide](../../apps/desktop/README.md#transfer-data-or-migrate-schema-and-data)

With the final packaged capability configuration, the Linux desktop host passed all 178 standard tests. The default run skipped 119 opt-in fixtures. The SQLite desktop command test saved, reopened, repaired and removed a setup, rejected a stale revision and a reversed route, then simulated a lost acknowledgement after commit. A fresh destination check found one matching, one changed and one missing row. The receipt kept its unknown outcome, its original counters and the later observation after reopening history. The workspace all-targets, all-features Clippy check excluding the desktop host also passed. [Desktop fixture](../../apps/desktop/src-tauri/src/data_movement/tests.rs)

The shared core and five relational driver crates passed 145 library tests on Linux. The desktop fixture also completed the PostgreSQL 16.16 and MariaDB 11.6.2 copy and migration in both directions. It verified native composite key equality, repeated Insert missing and a fresh observation after a simulated lost acknowledgement on each destination. [Cross-engine desktop fixture](../../apps/desktop/src-tauri/src/workbench/movement_postgres/tests.rs)

The clean PostgreSQL 16.16 and MySQL 8.4.13 desktop fixture completed in 177.04 seconds. It verified both migration directions, repeated Insert missing, a duplicate across source pages with zero destination writes, and fresh destination observations. Independent MySQL queries confirmed final values. The fixture checks ongoing row and schema progress. It fails after 45 seconds without progress or three minutes for an individual job. This lets the dependency migration finish its independent readback while keeping stalled jobs bounded.

## Batched destination writes and size diagnostics

Two Linux desktop hosts ran **Insert missing** on the same MariaDB 11.6.2 server over verified TLS. The baseline used `24745e6` and the candidate used the production transfer code from `978b2c4`. Each started with empty destination tables. The same 64 source tables contained 16,447 rows and 67,110,880 payload bytes. An independent SQL client matched every copied payload by key and confirmed the unselected 65th table stayed empty.

| Same-server measurement | Baseline | Batched |
| --- | ---: | ---: |
| Review | 8.23 s | 8.21 s |
| Approval through verified receipt | 116.12 s | 50.46 s |
| Time from first destination phase through verified receipt | 97.55 s | 31.12 s |
| Prepared executions during review and transfer | 75,160 | 10,668 |
| Insert statements | 16,447 | 324 |
| Commits | 129 | 129 |

Execution took 56.5% less time on this fixture. A cached Clippy check shared the host during part of the baseline run. The server counters independently measured the reduction in database operations. Both runs sampled the same 68,119,494-byte snapshot and rejected a selection of 65 tables.

The MySQL 8.4.13 and MariaDB 11.6.2 drivers were exercised over verified TLS on Linux x86-64. Both passed the 256-row, 272-column transfer and independently verified typed results. The fixtures cover per-row dispositions for mixed existing and missing keys, preserving destination edits on repeat, case and padding equality, and rolling back earlier insert chunks on a conflict with another unique index. A competing insert timed out while the transfer held the missing key's gap lock, and succeeded after rollback. MariaDB also exercised native UUID and BIT keys. Both drivers verified unsigned values through `u64::MAX`, including distinct adjacent keys, alongside exact decimals, fractional timestamps and binary values. [Driver fixtures](../../crates/mysql/tests/movement.rs)

In the separate MySQL 8.4.13 driver workload, `Com_select` fell from 1,284 to 139, `Com_insert` from 262 to 8 and `Com_stmt_execute` from 1,515 to 116. Elapsed time fell from 8.95 to 7.28 seconds. The batched destination path applies to MySQL and MariaDB. It preserves the existing transaction and independent readback boundary for each page. PostgreSQL and SQL Server retain their own write and verification strategies.

Both MySQL-family servers accepted a 16 KiB source cell and distinguished an oversized cell from an oversized encoded row. The production Chromium transfer suites also checked that a failed repeat review invalidates approval and that a long qualified name leaves the remedy visible. [Native source limits](../../crates/mysql/tests/movement_limits.rs) · [Renderer fixture](../../apps/desktop/tests/data-movement-browser.mjs)

The native MariaDB desktop command received a 16,385-byte value in `quality.oversize_cell.payload` during a two-table transfer. The terminal receipt and affected table both identified the column and its 16 KiB limit. A separate process reopened the journal after the test host exited and confirmed that the detail persisted without the source value. Independent SQL confirmed the destination sentinel in the other table survived and the oversized table was empty.

A read-only PostgreSQL 16.16 probe exercised the native driver and desktop error mapping. A 2 MiB result reported the 1 MiB transfer-row limit and a 9 MiB result reported the 8 MiB native-response limit. SQLite tests exercised the decoded-row and schema-width limits. DuckDB and Parquet tests distinguished a projected BLOB over 512 KiB from an oversized encoded row. Redis 7.4.12 and Valkey 8.1.3 each rejected a 4,097-byte scan key without returning it. The MongoDB 8.0.20 native cursor returned the exact BSON for a small document, then reported the 1 MiB limit for the next document. An in-process check exercised the exact BSON record-size boundary.

SQL Server 2022 CU20 (16.0.4205.1) passed the native movement fixture over verified TLS. An `nvarchar(max)` row with 600,000 lambda characters produced the expected 1 MiB transfer-row diagnostic and emitted zero batches. The same test copied typed rows and independently verified the destination. [SQL Server fixture](../../crates/sqlserver/tests/conformance/grid_fixture.rs)

The Linux desktop host passed all 179 standard tests and skipped 119 opt-in fixtures in its default run. The remaining Rust workspace passed 403 tests and skipped 149 opt-in cases under the host user, including a successful private Unix socket peer check. The production renderer build and the `data-movement`, `customer-transfer` and `multi-connection-review` Chromium suites passed. Rust formatting and workspace Clippy for all targets and features excluding the desktop host passed.

## Large-value transfers and receipt repair

The earlier per-cell measurements above describe the inline transfer path before large text and binary values gained chunked transfer support. The current limits depend on the value type, native engine and available row identity. [Transfer guide](../../apps/desktop/README.md#transfer-data-or-migrate-schema-and-data)

Linux x86-64 driver fixtures on MySQL 8.4.13 and MariaDB 11.6.2 transferred 1 MiB each of UTF-8 text, Latin-1 text and binary data over verified TLS. The checks covered a supplementary character crossing a chunk boundary, embedded zero and FF bytes, empty and NULL values, a changed value of equal length, and a repeat Insert missing. SQL Server 2022 CU20 and SQLite completed the desktop transfer in both directions with exact text, binary and a BIGINT beyond JavaScript's safe integer range. Independent reads checked the values after the first job and after a destination edit and repeat.

The desktop fixtures also copied PostgreSQL 16.16 to and from MySQL 8.4.13 and MariaDB 11.6.2. They compared the full 1 MiB text and binary values after transfer, repeated Insert missing with a destination edit and verified the migrated foreign key. [Cross-engine fixture](../../apps/desktop/src-tauri/src/workbench/movement_postgres/tests.rs)

MongoDB 8.0.20 preserved raw BSON, including a 1 MiB string and a 1 MiB custom binary subtype. Redis 7.4.12 and Valkey 8.1.3 preserved an exact 1 MiB native value and its absolute expiry. The native driver fixtures covered duplicate handling, preservation of destination edits, independent readback and rejection at the encoded record limit.

The production Chromium repair fixture checked 20 tables, including two Upsert policies. The live receipt and the reopened receipt retained the other 19 table mappings, keys and write modes. A different destination blocked approval. Escape and Back issued no write. At widths of 390, 795 and 1,280 pixels the approval dialog kept the destination, affected table, checkpoint summary and approval controls visible together. The SQLite desktop command test exercised the same repair through native review and start, including rejection of a stale second approval and a preserved prior receipt.

The same Linux desktop build passed all 183 standard tests. Its local fixtures copied 1 MiB text and binary values between SQLite and DuckDB in both directions and from Parquet to SQLite. They compared destination values by key and checked that a second Insert missing preserved a destination edit. A checkpoint compatibility test checked that a transfer captured by an older build can recognize the same value after the upgrade and detect a one-byte change of equal length.

SQL Server transfer pages previously counted the size of binary data after JSON encoding. The live driver regression committed 253 rows of 4 KiB each and compared every payload over a fresh connection. A separate grid read in the same fixture still paginated at the grid's 2 MiB display limit. [SQL Server conformance test](../../crates/sqlserver/tests/conformance/grid_fixture.rs)

The rest of the Rust workspace passed 403 tests. Its default run skipped 153 opt-in tests, and the desktop default run skipped 122. The engine fixtures described above ran separately. The production renderer build, three Chromium transfer suites, both bindings checks, Rust formatting, workspace Clippy excluding the desktop host and the Rust license bundle check passed.

## PostgreSQL and SQL Server transfer benchmarks

The Linux x86-64 desktop test host ran Insert missing twice on each engine. Each initial transfer selected 64 tables and copied 16,447 rows with 67,110,880 logical payload bytes. Before the repeat, an independent client edited a destination row, added a destination-only row and inserted a new source row. Timings come from one run per case with the unoptimized test build. PostgreSQL 16.16 used text on a plaintext loopback connection. SQL Server 2022 CU20 used the same payload bytes as binary over verified TLS.

| Destination | Run | Review | Approval to verified receipt | Source capture and preflight | Native write or skip | Fresh-session readback | Dispatch and other work | Independent SQL comparison |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| PostgreSQL | Initial | 31.29 s | 176.38 s | 56.27 s | 63.29 s | 33.83 s | 22.99 s | 0.31 s |
| PostgreSQL | Repeat | 29.70 s | 135.57 s | 50.50 s | 57.26 s | 0.18 s | 27.62 s | 0.27 s |
| SQL Server | Initial | 28.00 s | 262.51 s | 51.79 s | 130.26 s | 44.25 s | 36.20 s | 1.79 s |
| SQL Server | Repeat | 7.98 s | 123.45 s | 54.54 s | 32.33 s | 0.05 s | 36.52 s | 1.09 s |

Both initial receipts reported 16,447 rows inserted and verified. Each repeat inserted and verified the one new row and skipped 16,447 existing keys. A separate SQL client compared every selected payload and confirmed both the edited value and the destination-only row survived. The unselected 65th destination table stayed empty. The independent comparison is timed separately from the desktop receipt. [Reproducible fixture](../../scripts/fixtures/benchmark-data-movement.py)
