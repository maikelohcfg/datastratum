# Million-order PostgreSQL workbench acceptance

The M2 large-dataset workflow uses the packaged desktop on the canonical development fixture. The fixture contains 1,000,000 orders, 100,000 customers and 3,000,000 order items. A restricted login can read orders and customers and update order status. The desktop opens a Data tab and exports the entire orders table to CSV through the system Save As dialog. [Implementation plan](../implementation-plan.md#m2--daily-query-and-data-workbench) · [Fixture seed](../../fixtures/postgres/seed.sql)

On November 26, 2026, the packaged Debian workbench passed POC-02. The CSV contained all 1,000,000 orders and exactly 56,614,896 bytes. The independent reader and the native publication receipt agreed on SHA-256 `6fa8984ee729f3af521e7854b2003ddfd661eb8e52cc11874fe8af407520d02f`. Nine reads on the orders tab and a read on the customer tab completed during the export. Activity recorded the failed two-row apply. PostgreSQL confirmed that the next apply committed both reviewed refunds in one transaction. Order 999,995 retained its original status in the CSV after the second login changed it. [Conflict dialog from the run](m2-scale-conflict.png)

## Measurements

The host was an Apple M2 Max with 12 physical cores and 32 GiB of RAM running macOS 27.2.1. Docker ran the Debian 12 amd64 application under emulation, with WebKitGTK 2.50.6 and PostgreSQL 16.16 on a private local network. The UI driver times a real input action through observation of the rendered value using AT-SPI. Timings include accessibility and polling overhead. The memory sampler reads resident memory for the desktop and its WebKit processes every 250 ms. Summing their RSS can count shared pages more than once. The M7 reference-hardware and idle-memory checks are separate. [Measurement code](../../infrastructure/linux-smoke/scale_memory.py) · [Raw measurements](m2-scale.json)

| Observation in the captured run | Time | What the test observed |
| --- | ---: | --- |
| Open orders | 1,516 ms | The first 100 rows appeared with order 1 at the top. |
| Next 100 orders during file growth | 948 ms | Order 101 appeared while the temporary file grew from 1,652,949 to 16,053,364 bytes. |
| Six Down keys during file growth | 2,470 ms | Focus reached order 107 and the grid scrolled 127 pixels. The file grew from 29,632,428 to 53,317,049 bytes. |
| Filter the final five orders, then sort descending | 1,197 ms and 569 ms | The filter returned precisely orders 999,996 through 1,000,000. Sorting reversed their order. |
| Open the related customer and return | 310 ms and 240 ms | The related tab showed customer 100,000. Returning restored order 1,000,000. |
| Apply with a conflict, then apply after rebase | 309 ms and 313 ms | Both staged updates rolled back on the first attempt. Both committed on the reviewed retry. |
| Cancel the replacement export | 1,642 ms | The workbench confirmed cancellation. PostgreSQL showed the backend had disconnected while the lock was still held. |

The original export's journal recorded 28.328 seconds, including a deliberate 20.110-second hold for the concurrent edits. From requesting release to visible publication took 7.379 seconds. The 175 memory samples peaked at 1,136,344 KiB (1.08 GiB) across the app and two WebKit processes. The native app alone peaked at 272.5 MiB.

For the replacement, the live dock displayed 16,000 rows. The final Activity record and an independent read of the removed temporary file agreed on exactly 16,000 rows and 870,587 bytes. The previously published million-order CSV retained its SHA-256.

A second run against a freshly seeded database reproduced the same published SHA-256, edit outcomes, disconnected backend and exact cancellation counters. During active file growth, the next page appeared in 378 ms and the six-key scroll took 440 ms. Cancellation confirmation took 1,130 ms. The app and WebKit peaked at 1,147,780 KiB (1.09 GiB). Both runs are retained in the raw measurements.

## How the checks work

The fixture holds the export at order 16,385 after the native writer has put complete batches on disk. PostgreSQL reports the dedicated TLS backend waiting on an advisory lock. The grid uses its own connection to page, scroll, filter the final five orders, reverse their sort order and follow order 1,000,000 to customer 100,000 and back. After releasing the lock, the driver checks that the same temporary file grows during two separate actions. It presses **Next page** and waits for order 101, then uses the Down key to move focus beyond the original viewport and measures how far the rows scroll. [PostgreSQL observation point](../../fixtures/postgres/scale-acceptance.sql) · [Packaged UI driver](../../infrastructure/linux-smoke/scale-ui.py)

The user stages refunds for orders 1 and 2. A second login changes order 2 from `shipped` to `open` and changes a later order, 999,995, before the export reaches it. The first apply rolls back both staged updates. The conflict dialog shows the original, current and proposed values. After **Rebase draft**, a second review shows the current originals. The next apply commits both refunds in one PostgreSQL transaction. The fixture reads the statuses and a trigger-backed transaction record independently at each step. [Edit and rebase workflow](../../infrastructure/linux-smoke/scale_edits.py) · [Host checks](../../scripts/linux_scale_acceptance.py)

An independent streaming reader reconstructs each of the six CSV fields for every order, including exact decimal cents and UTC timestamps. The native journal supplies a separate SHA-256 and file identity. A second export selects that published file for replacement. The driver compares **Rows written** in the job dock with complete CSV records on disk during a fresh lock wait. After cancellation, the host checks PostgreSQL while the lock holder still owns the lock. On this POSIX host a read-only file handle also permits an exact count of the removed temporary file's final rows and bytes. The verifier compares those counts with Activity and checks the original destination and temporary directory. [CSV and journal verifier](../../scripts/scale_evidence.py)

## Cancellation regression

The previous package preserved the selected file and displayed **Cancelled** while PostgreSQL continued waiting on a lock for at least ten seconds. With the repair, the native command tests observed the export's own backend release both a row-scan wait and a table-preparation wait while the fixture still held each conflicting lock. In a third case a loopback relay discarded the complete PostgreSQL cancellation request. The worker ended its bounded wait with **Interrupted**, the original file was intact and the source Data tab remained usable. Checking local files and reopening the journal retained the warning while the test independently observed the server still waiting. [Native regression cases](../../apps/desktop/src-tauri/src/export_commands/cancellation_fixture.rs)

The driver also cancelled a waiting export over TLS 1.2 through the fixture's pinned OpenSSH bastion. PostgreSQL identified the bastion as the export connection's peer. The independent connection kept its lock and confirmed that the job had released its wait and ended its transaction. Replacing the bastion at the same address failed host-key verification. [TLS and SSH checks](../../crates/postgres/tests/verified_tls.rs)

Earlier testing also found that a burst of complete pages could leave stale counts in Activity when the server paused. One run recorded zero rows at cancellation. Another displayed 9,500 rows while the temporary CSV already held 16,000 complete rows. The encoder now reports flushed counts during a pause and stores the last pair with the terminal outcome. The regression covers CSV, JSON and Parquet, including a Parquet row group still buffered when cancellation arrives. [Encoder and journal regressions](../../apps/desktop/src-tauri/src/export_worker/counters.rs)

## Local desktop packages

The packages contain the application code from local commit `cb3a03b`. All 233 files in the Debian build manifest match that commit. Rust workspace tests, Clippy with all features and targets, formatting, generated TypeScript bindings, and the Chromium desktop suite passed locally. The four live PostgreSQL driver export tests also passed, including a million-row snapshot delivered in 2,000 batches. [Driver checks](../../crates/postgres/tests/table_export.rs)

| Local development package | Bytes | SHA-256 |
| --- | ---: | --- |
| Debian 12 amd64 DEB | 13,516,144 | `1670986aa8873bfff57b2d5f77ebc4bde824075afb37b732f11edc78726e1db7` |
| Apple Silicon DMG | 11,438,630 | `7e97033a5c3bcae72cf17ebae3dd608629685a6de1bc502d24e6cd55ea4fc3aa` |
| Windows x64 NSIS | 6,956,872 | `42016a25e277b12a52ffc53c76a0f6e65b375f427293e06ff4c784d045bb48a1` |

The Apple Silicon app ran from a read-only mounted DMG on macOS 27.2.1. Through the native Save As sheet it exported all 513 precision-fixture rows to CSV and Parquet and 171 filtered rows to JSON. Independent readers checked the values, including exact decimals, large integers, UTC microseconds, binary data and NULL. On the separate million-order Mac fixture, the journal recorded publication in 1,459 ms. The first grid page appeared in 179 ms, the next page during export in 155 ms, and a blocked replacement reported cancellation in 1,064 ms with the original file intact. [Packaged macOS workflow](../../scripts/mac_export_acceptance.py)

The Windows x64 cross-build produced an unsigned NSIS installer. Its ten archive entries passed an integrity check. The extracted 30,110,208-byte PE32+ GUI executable matched the release payload including Tauri's installer marker. Native Windows installation and WebView2 execution still require a Windows host.

## Reproduce

Run from the repository root on a machine with Docker and the repository toolchain. The package check builds the amd64 Debian workbench and exercises its WebView. The TLS runner then creates a fresh local PostgreSQL database and private desktop state. Each successful run writes `metrics.json` and a conflict-dialog screenshot under a new directory in `target/verification/scale`.

```sh
python3 infrastructure/linux-smoke/check.py --arch amd64
python3 scripts/check-postgres-tls.py --linux-scale-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --scale-evidence target/verification/scale
```

The native cancellation regressions use the project-owned development fixture. The SSH check creates a disposable bastion and database for its own run. [Development fixture setup](../../README.md#run-the-first-database-workflow)

```sh
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked --offline -p datastratum-desktop --features fixtures --bin datastratum-desktop export_commands::cancellation_fixture -- --ignored --nocapture
python3 scripts/check-postgres-tls.py --ssh
```
