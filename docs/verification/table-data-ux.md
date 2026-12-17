# Table Data usability checks

This review covers relational Table Data and the read-only Parquet grid. The SQL editor has its own result pager. All data used here was synthetic. The test client ran on macOS 27.3 arm64.

## What to check in the workbench

1. Open a writable keyed table with 69 fields. Jump to a field beyond the first 64, hide an unrelated field, resize a header, and scroll sideways. The row key stays visible while space allows. A hidden field keeps its filter and sort. Use the column menu to unpin or fit a field.
2. Choose 25, 50, 100, 250, 500 and 1,000 rows per page. After changing the size, check the new first page and continue with **Next**. A short page can still have a next page. Check the first key there against the last key on the previous page.
3. Double-click or press **F2**, edit text, change tabs and return. Check the row and column, then press **Escape**. No update should occur. Repeat, choose **Save cell** or use the keyboard shortcut and check that only the chosen field changed.
4. Check a production-labeled connection, a conflict from a concurrent writer and a lost commit acknowledgement separately. Confirm that review, conflict resolution and verification are available in the appropriate case. No automatic write retry is permitted.
5. Search for a filter column by name or type. Compare the available operators for a number and a text field. Check an inclusive range, an invalid bound and SQL NULL on a nullable column. Sort on two columns, change their priority and check the first key after applying.
6. Choose **Insert row**. Try reviewing without a required field. Fill it, search for another field and verify the first value remains under **Set**. Check that an omitted value, SQL NULL and empty text are distinct. Observe the database independently at review and again after confirming one insert.

## Native checks

| Source | Evidence |
| --- | --- |
| MySQL 8.4.13 and MariaDB 11.4.8 and 11.6.2 | The [driver tests](../../crates/mysql/tests/table.rs) ran in disposable TLS containers. They exercised 69-, 150- and 300-column tables with a late primary key, a late-column update and reread, all six page sizes, continuation after a byte-limited page, oversized values, conflicts and lost acknowledgements. MariaDB 11.6.2 used the same [fixture harness](../../scripts/check-mysql-table-native.py) with the official image at digest `sha256:bfb1298c06cd15f446f1c59600b3a856dae861705d1a2bd2a00edbd6c74ba748`. |
| PostgreSQL 16.16 | A disposable development container with the project’s small seed passed [nine browse tests](../../crates/postgres/tests/table_browse.rs) and [ten mutation tests](../../crates/postgres/tests/table_changes.rs). Coverage included a 300-column update, all six page sizes on a narrow table, byte-limited continuation, permissions, conflicts, rollback and verification on a fresh session. |
| SQL Server 2022 CU20 Developer (16.0.4205.1) | The 14 native conformance tests passed serially with TLS and a loopback-only Docker container under amd64 emulation. The [grid cases](../../crates/sqlserver/tests/conformance/grid_fixture.rs) covered all page sizes, byte-limited continuations and a 300-column table with a late-field edit. A concurrent run hit a deadlock in an unrelated diagram test while other tests altered the catalog. This run does not qualify native x64, SQL Server 2025 or Windows. |
| SQLite | [Disposable local files](../../crates/sqlite/src/table/tests.rs) exercised long rows, wide-table changes and continuation. [Desktop command tests](../../apps/desktop/src-tauri/src/sqlite_table_ipc_tests.rs) covered page replacement and stale state, locking and a dropped acknowledgement. |
| DuckDB 1.4.2 and Parquet | The [native driver suite](../../crates/duckdb/src/tests.rs) passed 37 tests with two optional fixtures ignored on Linux amd64 under Docker emulation. The 300-column read cases covered DuckDB and Parquet. A real update in a late DuckDB column survived commit and reopening the file. The wider projection and shorter ordered batches stayed within the fixed native memory allowance in these cases. Parquet stays read-only. |

The [MySQL desktop command checks](../../scripts/check-mysql-table-desktop.py) ran against MySQL 8.4.13 and MariaDB 11.4.8. Independent server observations matched three guarded updates and two commits per engine, including a dropped acknowledgement. No fixture sessions remained. The macOS test executable used the local DuckDB runtime from `target/duckdb-runtime/macos`.

## Wide pages and entry forms

On macOS 27.3 arm64, the updated [native tests](../../crates/mysql/tests/table.rs) read a synthetic 69-column InnoDB table in disposable TLS containers running MySQL 8.4.13 and MariaDB 11.4.8 and 11.6.2. At 1,000 rows per page they checked 1,000, 1,000 and 307 rows in order, revisited the first two pages and verified a guarded change to key 2,000. A separate large-value case checked continuation when the byte limit was reached.

The driver reads consecutive batches within one read-only repeatable-read transaction per keyed InnoDB page. The grid bounds encoded rows at 8 MiB per page, with separate 16 MiB allowances for decoded values and wire rows. Keyless and nontransactional sources retain a single read per page. Other drivers retain their own byte limits.

Independent Chrome 159 tests exercised the production renderer against a synthetic MariaDB bridge at 1440 × 900 and 800 × 640. They checked exact decimal ranges, rejection of an impossible date and an out-of-range integer before submission, keyboard focus after changing sort priority, and eight insert values including SQL NULL, empty text and column 69. Opening review sent no apply request. In both windows, **Page Down** at the last row of the 1,000-row page selected key 1,001.

The Chromium 149 run covered the MySQL and MariaDB, SQLite, PostgreSQL, DuckDB and SQL Server table workflows, saved SQL Server connections, exports and the query builder. The five table groups ran again after sizing the form dropdowns for WebKit. These browser checks use synthetic native responses.

The packaged macOS app opened isolated MariaDB 11.6.2 and MySQL 8.4.13 TLS profiles and read 2,105 synthetic records across 69 columns on each. The preceding executable returned 113 rows on MariaDB with a 1,000-row request. The updated executable (`1870c0c4cacff30b2da84b96f3265bb3fafc746ef8a1099f66b837d9c1e9482a`) returned 1,000, 1,000 and 105 rows on each engine. Page two began at key 1,001 in both directions.

Filtering on ID at least 2,100 returned six rows. Sorting descending put 2,105 first. Reviewing an incomplete insert identified the missing name. With three fields entered, each server still held 2,105 rows at review. **Save 1 row** produced the expected name, country and exact decimal at key 2,106. Disconnect left no writer session. The MySQL statement log showed zero inserts at review and one after confirmation.

The Mac build with the WebKit control sizing fix (`f2113a139ad00901778a014d0af19941dd76dbb1c8941d4e509ad99097dfe27e`) passed the same workflow on MariaDB 11.6.2. The server log recorded zero inserts before confirmation and one after saving. Screenshots confirmed that comparison and enum dropdowns matched the adjacent 35 px inputs.

## Earlier packaged macOS app checks

The local debug app ran on Apple Silicon with system WebKit 22626.1.17.11.6. The SHA-256 of the desktop executable was `6100ca27c1469913a05426f20c3238d422e6c3d065b19b58f9f68124af2b9c10`. These checks used isolated app state and native accessibility controls. They do not qualify a signed release or a Windows or Linux package.

- SQLite passed the read-only and writable file checks. A separate connection verified the conflict, lock handling, rollback and final persisted value.
- PostgreSQL 16.16 passed the concurrent deletion check. A second SQL tab changed the target row before confirmation. The server and local journal confirmed the stale deletion rolled back and only the explicitly reviewed deletion against the new row committed.
- MariaDB 11.6.2 and MySQL 8.4.13 each opened a saved TLS profile and paged to key 101 and back. The server saw no UPDATE during typing. A concurrent writer caused **Save cell** to roll back. After **Use current row as base**, the operator reviewed the original and proposed decimal values and parameterized SQL, then confirmed the save. The server confirmed the exact new value, the other writer’s empty string and zero remaining sessions after **Connection profile** → **Disconnect** from the command palette. The automated check did not verify navigation via the Connection tab.

For each MySQL-family run the [receipt check](../../scripts/mysql_table_acceptance.py) found nine journal entries, separate catalog and data sessions, one failed write and one completed write. No unfinished operation or session lease remained.

## Workbench checks

On macOS arm64 the seven Table Data groups ran with Chromium 149 and the production React build over synthetic native responses. The PostgreSQL and MySQL-family tests checked delayed responses, exact numeric values, keyboard saves and review on production-labeled connections. Thirteen neighboring browser groups exercised the shell, catalogs, data movement, MCP, shortcuts, table design, exports, multiple connections and appearance.

Independent Chrome 159 checks used a 69-column synthetic MariaDB table at 1440 × 900 and a 300-column table at 850 × 640. A 500-row page scrolled to the last row, then **Page Down** kept the active column, showed ID 501 at the top and restored cell focus. Inspect and the single-row delete dialog identified the same visible key. Changing 500 rows to 250 reset the view to the selected first row. A single **Save cell** click sent exactly one apply. Leaving a tab while its review was delayed sent none. These browser observations do not establish native database effects.

## Build and regression checks

Formatting, workspace Clippy outside the desktop crate, generated contract checks for core and SQL Server, the desktop frontend build and the debug app build passed. The non-desktop workspace test run recorded 399 passes and 153 ignored tests. The desktop binary run recorded 182 passes and 48 ignored tests. The targeted DuckDB retest on macOS recorded 28 passes and two ignored tests. Fixture runs above are recorded separately because the default Rust runs skip opt-in tests.

## Boundaries

MySQL and MariaDB can remove a reviewed insert. Correcting its fields after review requires entering the row again. A server-side read error after **Apply filter** or **Apply sort** returns to the grid. The final form changes were not exercised in packaged Windows or Linux WebViews.

The full-width Table Data limits are 384 fields on MySQL and MariaDB, and 512 on SQLite, SQL Server and DuckDB. These limits keep packet and memory usage bounded. A page size is a maximum. Drivers bound bytes as well as rows. A projected subset read from the server can still be read-only when the complete original row is required. Hiding columns in **Grid layout** only changes their presentation. Partial or unsupported values must remain distinguishable from SQL NULL. The read-only DuckDB preview and SQL editor result limits are separate from Table Data.
