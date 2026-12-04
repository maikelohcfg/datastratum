# DuckDB SQL workspace

**New query** on a DuckDB connection opens an unsent draft for a selected main-schema base table or the isolated Parquet relation `selected_file`. Each tab has its own DuckDB connection, draft, cancel signal, run receipt and retained pages. Database tabs share the original admitted database handle and its read lock. Closing a tab leaves sibling connections available. [Desktop guide](../../apps/desktop/README.md#query-a-duckdb-table-or-parquet-file) · [Approved design](../design/duckdb-sql-v1/review.md)

## Execution and limits

The host resolves the native table grant and binds the editor to the selected file identity. A connection-local projection includes eligible stored columns. DuckDB extracts the statements from the draft, and the driver maps complete selected statements or the statement at the caret to UTF-16 text ranges. Each statement’s parsed tree must match the allowed syntax before the driver builds a query over the tab’s relation. Supported operations include projections, comparisons, simple aggregates, basic grouping, ordering and limits. The driver checks the file before and after native work. File replacement retires the source and withdraws its results. [Native editor](../../crates/duckdb/src/editor/mod.rs) · [Statement admission](../../crates/duckdb/src/editor/admit.rs)

A draft can contain up to 128 KiB and 64 statements. A result retains up to 64 scalar columns, 10,000 rows and 512 KiB, with 64 KiB per cell and 128 KiB per row. A tab retains up to 8 MiB across the batch. Rows per page can be set to 25, 50, 100, 250, 500 or 1,000, subject to a 512 KiB page limit. Partial results give the retained count. The source uses one execution thread, a 64 MB DuckDB memory setting, disabled disk spill and cooperative interruption. [Result capture](../../crates/duckdb/src/preview.rs) · [Paging](../../apps/desktop/src-tauri/src/workbench/row_pages.rs)

**Run all** processes statements in order. A statement outside scope receives a refusal. A native error carries its DuckDB category. Both stop the remaining statements. **Cancel** targets the current tab’s connection. If execution wins the race, the receipt keeps its completed result and marks later statements unsent. Formatting checks that DuckDB parses the same statements after reformatting. Undo restores the original text and selection. [Batch execution](../../apps/desktop/src-tauri/src/workbench/duckdb_editors/runner.rs) · [Source ranges and formatting](../../crates/duckdb/src/editor/syntax.rs)

## Verification

The packages were built from product revision `029e7c4` with DuckDB 1.4.2. All 14 DuckDB driver cases passed on macOS arm64 and emulated Debian amd64. They exercised cancellation of a four-million-row sort, independent connections, exact decimals and floating-point literals, and interprocess read locks. Four macOS editor IPC tests and five source IPC tests covered the real Tauri commands, including a cancellation request arriving after execution had completed. The Rust workspace suite passed 263 tests and skipped 97 opt-in tests. Strict workspace Clippy, Rust formatting and the generated TypeScript contract check passed. The full desktop browser suite passed on macOS arm64 with Chromium 149.0.7827.55. It exercised seven viewport sizes, keyboard navigation into the exact-value inspector, stale responses and editor retirement.

On macOS 27.2.1 arm64, WebKit 22625.2.8.11.9 ran the editor from the mounted, read-only DMG. The walkthrough checked all three execution scopes, formatting and undo, exact integers and decimals, NULL and empty text, refusal and binder-error receipts with later statements unsent, two independently bound tabs, and row 51 on the second result page. Replacing a selected Parquet file with byte-identical contents at the same path withdrew the results and required a new selection. Separate descriptor checks confirmed read-only access and release after disconnect and retirement. The DMG measured 52,950,601 bytes with SHA-256 `a1376078875c0f50962b8dbd661eb4e52228c73551f82fb9d20958d3f88f5d51`. Its executable contained the eight editor commands, corresponding permissions and 50 verified production web assets. [Packaged macOS result](duckdb-sql-macos.png)

On Debian 12.14 amd64, the installed app completed the same 88-step walkthrough under an unprivileged user with WebKitGTK 2.50.6 in an offline, x64-emulated container. Both database and Parquet flows confirmed the exact typed rows. All four independent file-access and content checkpoints passed. The DEB measured 43,670,612 bytes with SHA-256 `eb925f0204e299d8b07bbf465459df998e749ef937a1bdd44489f3c19f5a2363`. The build verified 450 staged source files against the product revision. The extracted ELF contained the eight commands, corresponding permissions and all 50 verified production web assets. The packaged DuckDB library, loader path and redistribution notices passed inspection. [Installed Debian result](duckdb-sql-linux.png)

The cross-built Windows x64 NSIS installer measured 20,224,161 bytes with SHA-256 `d7ddb005503e96f5f9ec8c362509ac908f7350b0ebbb96e070c07180466bf8b8`. Archive extraction verified the PE32+ GUI executable, its DuckDB import and bundled DLL, license notices, eight editor commands and permissions, and 46 production asset filenames. Native Windows installation and interaction remain unverified.

## Reproduction

The package walkthrough uses copies of the project database and Parquet fixtures and adds a table for paging to the disposable database. It drives the system picker and the packaged editor and compares source file hashes and descriptor access from a separate process. The focused native and IPC cases additionally exercise real concurrent cancellation and its completion race. [Package walkthrough](../../scripts/duckdb_sql_acceptance.py) · [Native cases](../../crates/duckdb/src/tests/editor.rs) · [IPC cases](../../apps/desktop/src-tauri/src/duckdb_editor_ipc_tests.rs)

```sh
uv run --no-project --python 3.13 --with duckdb==1.4.2 python scripts/fixtures/manage.py files --engine duckdb
cargo test --locked -p datastratum-duckdb -- --include-ignored
cargo test --locked -p datastratum-desktop --bin datastratum-desktop duckdb_editor_ipc_tests -- --include-ignored
pnpm desktop:test
python3 scripts/duckdb_sql_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/duckdb_sql_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```
