# PostgreSQL desktop export

The approved revision offers CSV, JSON and Parquet from the PostgreSQL Data tab. The native picker grants one destination for the chosen format and source. A separate job connection reads the committed snapshot under the original role. Each bounded page flows directly to a native writer. The grid’s current page size does not limit the export. [Approved revision](../design/export-jobs-v2/review.md) · [User guide](../../apps/desktop/README.md#export-a-table)

## File formats

The repeatable writer checks cover INT64 limits, fixed-scale decimals, dates and timestamps, nullable text, empty strings, UTF-8, quotes, embedded line breaks, binary values and empty tables. PyArrow 23.0.1 independently read the Parquet and CSV output on macOS arm64. Python’s JSON reader checked the exact bigint and numeric strings. Parquet support requires a fixed numeric precision of 1–38 and a scale from zero through precision. Available formats are derived from the selected projection. A value outside the format’s supported range ends the job before publication. [Writer checks](../../crates/export/tests)

## Snapshot and file lifecycle

A PostgreSQL 16.16 fixture streamed 1,000,000 rows in 2,000 batches in 4.631 seconds on macOS arm64. The server reported a blocked client write while the test paused the sink. An independent grid read saw newly committed changes in 15 ms. The export retained the original updated and deleted rows and excluded a later insert. This timing covers the native database stream. The same fixture suite checks keyless sources, filtered views, column grants, changed relations, writer rejection and cancellation. [PostgreSQL fixture](../../crates/postgres/tests/table_export.rs)

The job journal is local SQLite. The native writer syncs a same-directory private file before publication. A new destination uses exclusive publication. Replacement preserves the displaced entry until its identity is verified. A changed displaced entry is retained with its location in job details. Restart verification compares the final file’s identity, size and SHA-256. Interrupted reads permit cleanup only for the job’s identified partial. Up to three exports can run concurrently across processes sharing one state directory. Activity shows the latest 200 records. [Journal and file lifecycle](../../crates/export-jobs/src) · [Recovery and concurrency tests](../../crates/export-jobs/tests/lifecycle.rs)

Twelve integration cases and three publication checkpoint cases passed on macOS 27.2.1 arm64 and Debian 12 x86-64 under emulation. They include stopping a live child process, replaying its original job ID, replacing a destination externally, and modifying a completed file while preserving its size and modification time. Cleanup checks a private file immediately before unlinking it. A process that can deliberately replace that private pathname between those two filesystem calls is outside the tested guarantee.

The renderer suite passed in Chromium 158 on macOS. It exercises the three format choices and extensions, changing or cancelling a destination, switching targets, lost start responses and restart actions. These tests use a controlled native bridge. [Browser scenarios](../../apps/desktop/scripts/export-browser.mjs)

The million-order acceptance check also observes the PostgreSQL backend. An earlier package acknowledged a cancelled replacement and preserved the destination while its dedicated read continued waiting on a server lock. The repaired worker sends PostgreSQL a cancellation request on the job's connection route and waits for the snapshot to end. A lost request leaves an **Interrupted** record with the unresolved database outcome. [Million-order workflow and regression checks](m2-scale.md)

## Local packages

The local host is an Apple M2 Max with 12 CPU cores and 32 GiB of RAM running macOS 27.2.1. The read-only mounted disk image opened the workbench and completed its native readiness handshake. Its executable matched the app bundle byte for byte. The Windows payload is a cross-built PE32+ x86-64 GUI executable. Native Windows installation, WebView2 and Save As testing require a Windows host.

The macOS package used its real AppKit Save As sheet and a restricted PostgreSQL 16.16 role over verified TLS. The small table includes bigints beyond JavaScript’s exact integer range, fixed-scale decimals, UTC microseconds, binary and nullable text. Independent readers checked every exported field against the database. The large fixture reproduces the six orders columns and the large-seed formulas. A streaming CSV reader verified every field in all one million rows.

| macOS export | Rows | File bytes | Native job elapsed |
| --- | ---: | ---: | ---: |
| CSV, entire precision fixture | 513 | 51,556 | 82 ms |
| JSON, active filter | 171 | 29,889 | 73 ms |
| Parquet, entire precision fixture | 513 | 28,621 | 64 ms |
| CSV, entire orders fixture | 1,000,000 | 56,614,896 | 1,314 ms |

In the final run the first 100 orders appeared in 185 ms. The next 100 appeared in 149 ms while export was active. The native desktop process peaked at 120,455,168 bytes RSS over 14 samples from start through publication. macOS hosted WebKit separately and its memory is outside that figure. A fifth job was cancelled during a blocked PostgreSQL read after the user had confirmed an existing file. Cancellation was acknowledged in 957 ms, the original contents were preserved and the partial was removed. The five durable run records identified distinct job sessions. [Packaged macOS check](../../scripts/mac_export_acceptance.py)

The final Debian package ran under Docker amd64 emulation with WebKitGTK 2.50.6 and PostgreSQL 16.16. From the connected Data tab, the test selected JSON, confirmed a private destination in the native GTK Save As dialog and started the export. Python decoded the 21-byte file as one row with integer `sample_id` 74041. The job journal confirmed the count, path, format, scope, role and a dedicated job session. PostgreSQL recorded five TLS 1.3 reader connections during the complete session-only profile, table, export and SQL workflow. [Packaged GTK case](../../infrastructure/linux-smoke/profile-ui.py)

| Local development package | Bytes | SHA-256 |
| --- | ---: | --- |
| Apple Silicon DMG | 9,805,409 | `9cefaea2a9479754b5bdced41e1db15afd9dfced6e665328c802be0aa34d01dd` |
| Debian 12 amd64 DEB | 11,953,884 | `119b7a3ef53701f8cf50f541fa64699fbc4e26acc083572e1fd929137146e4fd` |
| Windows x64 NSIS installer | 6,219,318 | `33e3a2401d2320d45951365239139640db79eee3f62029819e608cecd71f13d0` |

## Reproduce

Use the project-owned development database. The driver tests create and remove their own PostgreSQL relations. The independent reader check requires PyArrow in the selected Python interpreter.

```sh
cargo test --locked -p datastratum-export -p datastratum-export-jobs
cargo test --locked -p datastratum-export --test writers independent_pyarrow_reads_and_casts_all_three_exports -- --ignored --exact
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-postgres --features fixtures --test table_export -- --ignored --nocapture
pnpm desktop:test
pnpm tauri build --ci --bundles app,dmg -- --locked
python3 scripts/check-postgres-tls.py --desktop target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop --mac-export-ui
python3 infrastructure/linux-smoke/check.py --arch amd64
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --linux-profile-ui session
```

For a screenshot of the packaged job dock, append `--mac-screenshot /absolute/path/export-jobs-macos.png` to the macOS fixture command.
