# Local DuckDB analytics

Explorer opens a temporary DuckDB workspace where a user can make independent copies of one local Parquet file and one base table from a local DuckDB database. Each copy has its own reviewed file, source schema and alias. Joining and grouping use the copies after the application releases both source files. The native job returns the exact rows, exact grouped totals and the SQL for each view. [Desktop walkthrough](../../apps/desktop/README.md#join-a-duckdb-table-with-a-parquet-file) · [Approved design](../design/duckdb-analytics-v1/review.md)

## Data and jobs

The native driver reads reviewed scalar columns in bounded chunks through DuckDB’s C API and appends native vectors into a separate database. The destination has one execution thread, a memory limit, disabled disk spill and locked configuration. A transaction publishes an entire input. Copying checks the original file identity while reading and again before commit. The job’s input limit is 100,000 rows and 16 MiB of encoded values, with additional per-cell, per-row and execution limits. [Native workspace](../../crates/duckdb/src/analytics.rs) · [Chunk transfer](../../crates/duckdb/src/engine/transfer.rs)

The join uses compatible native column types, accepts up to 1,000 joined rows and 512 KiB before grouping, and discards over-limit results. DuckDB calculates the aggregates. The renderer uses approximate coordinates for chart geometry and exact native values for the chart labels and tables. A job ID connects native admission, cancellation and the terminal receipt to the activity journal. [Native jobs](../../apps/desktop/src-tauri/src/workbench/analytics/jobs.rs) · [Chart and exact tables](../../apps/desktop/src/analytics-results.tsx)

Local definitions store the generated join query and grouped chart query, dataset aliases, expected schemas and chart settings in `analytics.sqlite`. A new workspace resolves every input from a new native selection, checks the schema and generates SQL from the reviewed configuration. Prior file grants, paths and result rows expire with the workspace. [Definition storage](../../apps/desktop/src-tauri/src/workbench/analytics/definitions.rs) · [Source review](../../apps/desktop/src-tauri/src/workbench/analytics/sources.rs)

## Verification

Product revision `c5ad438` uses DuckDB 1.4.2. The macOS arm64 native suite passed all 24 DuckDB cases, including opt-in fixtures. Coverage includes interruption after a partial copy, replacement of a selected file at the same path, exact decimal and integer aggregates, NULL and empty text, and a 64-column input whose join returns 65 columns. A 4,096-byte grouping identifier that collides with a name in the other input receives a short unique output name. The chart and joined rows report that same name. [Native cases](../../crates/duckdb/src/tests/analytics.rs)

Four macOS desktop host tests exercised export-to-import compatibility using DataStratum’s Parquet writer, cancellation and its completion race, grant ownership, stale definition updates and malformed storage. The renderer regression exercises an Open reply lost after admission and an unrelated open workspace. Recovery reuses the original request identifier before attaching the editor. [Desktop command tests](../../apps/desktop/src-tauri/src/workbench/analytics/ipc_tests.rs) · [Browser walkthrough](../../apps/desktop/tests/analytics-browser.mjs)

The default Rust workspace suite passed 274 tests and skipped 100 opt-in cases. Strict workspace Clippy, Rust formatting and the generated TypeScript contract check passed. The full desktop browser suite passed with Chromium 149.0.7827.55. The focused analytics walkthrough also passed seven viewport sizes with Chrome 158.0.8127.88 on macOS arm64.

The window launched from the read-only macOS arm64 DMG on macOS 27.2.1 with WebKit 22625.2.8.11.9 passed 50 actions. Independent checks confirmed that both file readers closed before the originals moved, the subsequent join returned the exact numbers, and the saved definition reopened after a process restart. Selecting a table with a different schema disabled copying. All 52 production web assets, the 11 commands and their permissions were present in the executable. The DMG measured 53,236,003 bytes with SHA-256 `ab11fc03a1db3d27a6787ceb5700f759b28eb0eac79d70ba430617f033bf7c8b`. [Packaged macOS chart](duckdb-analytics-macos.png)

On Debian 12.14 amd64 under local emulation, an unprivileged user completed the same 50 actions from the installed DEB with WebKitGTK 2.50.6. All 24 native DuckDB tests and all four file and state checkpoints passed. Verification compared 466 packaged source inputs to the product revision, checked all 52 web asset payloads in the ELF and inspected the native library and notices. The DEB measured 43,995,068 bytes with SHA-256 `139616861f89ed7fe8fe4a408e1333f91d611edb25bd1da12305c147021e96a3`. [Installed Debian chart](duckdb-analytics-linux.png)

The cross-built Windows x64 NSIS installer measured 20,388,887 bytes with SHA-256 `277a79e56c8320ab41253fe4cb64358c08028b5ecab496d334a104d219dc3dfc`. Archive inspection confirmed the PE32+ GUI executable, its DuckDB import and DLL, license notices, all 11 commands and permissions, and 48 production asset filenames. Native Windows installation and interaction remain unverified.

## Reproduction

The packaged walkthrough uses disposable copies of the deterministic DuckDB fixtures. It moves both originals after materialization, reads the results, saves the definition and restarts the application. A separate process checks file descriptors, source file hashes and the stored definition before the fresh-selection flow. [Package walkthrough](../../scripts/duckdb_analytics_acceptance.py) · [Native fixtures and limits](../../crates/duckdb/src/tests/analytics.rs)

```sh
uv run --no-project --python 3.13 --with duckdb==1.4.2 python scripts/fixtures/manage.py files --engine duckdb
cargo test --locked --offline -p datastratum-duckdb -- --include-ignored
cargo test --locked --offline -p datastratum-desktop --bin datastratum-desktop workbench::analytics -- --include-ignored
pnpm desktop:test
python3 scripts/duckdb_analytics_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/duckdb_analytics_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```
