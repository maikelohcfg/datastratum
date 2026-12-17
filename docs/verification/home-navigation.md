# Home, Transfer and Table Data navigation

Reviewed on 16 December 2026 on macOS 27.3, Apple silicon. All data was synthetic. Network checks used disposable project containers on loopback. Local file checks used temporary files or copies of fixtures. No personal profiles or databases were used.

## What to try

1. On Home, click a saved connection. Verify the server and environment before opening a database. Try **Shift+F10** or right-click for profile actions. A connection that needs credentials or a trust decision should stop for the operator.
2. Open **Data → Transfer data…** with a disconnected saved profile. Choose the same **Connection** on each side, then choose different **Database** values. Check that only the selected source database supplies tables. Disconnect the destination, reconnect and reselect its database. Confirm that the draft mapping survives and a fresh review is required.
3. Open a keyed table, change the page size, enter a page and press **Enter**. Use **Count matching rows** to show totals. Check **Last**, **Previous** and **First**. Apply a filter and request a new count. The count can change as other sessions edit the data.
4. Open SQL, switch editors, then use Activity to find transfer receipts and export jobs. Activity covers work recorded by DataStratum. It is not a database audit log.

## Renderer and design review

All 74 groups listed by `pnpm desktop:test --list` passed across the compiled renderer runs and focused reruns. A seven-group regression run covered `data-movement`, `multi-connection`, `workbench-navigation`, `mysql-table`, `sqlite-table`, `table-data` and `sqlserver`. After removing duplicate tools from Explorer, nine groups passed again, including the navigation and transfer checks plus coverage for workspace files, analytics, export formatters and MCP. Browser tests used a synthetic desktop bridge in Chromium on macOS. They check interface behavior and do not prove a database write occurred.

- Verified saved connection, error recovery, keyboard menus, rename and confirmed removal, editor selection, Activity, Home and menu dispatch. Reviewed compact and wide layouts at 760 × 700 and 1,440 × 900. The final Home, connected and Transfer screens also fit at 760 × 500. At the minimum height, scroll down to reach the source tables and mapping controls. Below the desktop minimum width of 760, the 560-pixel keyboard check fit. The 390-pixel browser stress test exceeded the viewport with Explorer open. The Transfer controls fit at that width with Explorer hidden.
- Reproduced an old destination surviving a disconnect. The regression test delays the close and an earlier endpoint reply. Review is locked while closing, and the late reply cannot bring back the closed session.
- Verified numeric navigation, invalid page feedback and focus after count success, cancellation and errors. Tables without a reliable key use sequential navigation. Direct jumps require a starting offset of at most 500,000 rows. The byte limit can split a page across multiple reads.

## Connection and database selectors

The follow-up used Chromium 159.0.8154.107 on macOS arm64. With Explorer hidden, the Transfer command opened a disconnected saved MariaDB profile only after selection. A server with no database selected generated no object request. Selecting two databases on that profile bound the review to distinct child sessions. Reconnecting showed one saved connection, left the database blank and preserved the mapping draft until a new review. Additional browser cases covered late replies, denied and paged discovery, SQL Server to MySQL, MongoDB, Redis to Valkey, Parquet to SQLite and read-only destinations. The paired fields fit at 760 × 500 with Explorer visible. The browser used synthetic command responses and stopped before any transfer write.

Native command tests used the seven Explorer cases below. The MySQL and MariaDB checks rejected server-only IDs and a parent session paired with a database workspace. Opening each sibling returned the catalog for that database. The other cases checked the selected session and workspace against the endpoints returned by the desktop.

The packaged Mac app also opened **Data → Transfer data…** after a restart with a saved MariaDB 11.6.2 profile and no default database. The disposable server reported zero active sessions before selection, one after selecting the connection and three after selecting two different databases. The expected source table appeared with Explorer still collapsed. No transfer was applied.

## Wide date sort

On a disposable MariaDB 11.6.2 server, the original 1,000-row page loaded in key order. Sorting the same 69-column table of 130,000 rows by a nullable creation date descending reached the ten-second deadline. The revised read selected the ordered keys once and fetched the projected fields in bounded batches in the same InnoDB snapshot. One repeat on that fixture took 1.78 seconds for the sorted page. Timing depends on the server, table and cache state.

On the same table shape in the packaged Mac app, selecting 1,000 rows and sorting by `created` descending displayed rows 1–1,000. The first IDs on page 1, page 2 and the last page matched independent SQL reads. Server logs showed no count through page 2 and one count after **Count matching rows**. All 130,000 rows remained after disconnect.

The verified TLS grid fixtures used MySQL 8.4.13 and MariaDB 11.4.8 and 11.6.2. The regression checked every ID across 1,000, 1,000 and 307 rows, date ties, zero dates, NULL ordering and the largest unsigned 64-bit key. Server logs showed one ordered key query per custom-sorted window. The optimization applies to InnoDB tables with a single integer primary key ordered by another column. Tables with other key shapes keep their existing paging strategy.

A separate desktop command test on MySQL 8.4.13 and MariaDB 11.6.2 rejected an invalid sort while retaining the last valid snapshot. Ending only the disposable Table Data connection cleared the row count and page controls. An explicit fresh read opened a new session. Verification of uncertain writes remained separate.

## Native coverage

The macOS debug app used system WebKit 22626.1.17.11.6 and a temporary profile with a session-only password. A disposable MariaDB 11.6.2 table had 69 columns and 2,105 rows. With 1,000 rows per page, the database log recorded zero count statements through the jump to page 2. The first explicit count enabled **Last**. Page 3 showed **2,001–2,105 of 2,105**. Previous returned to 1,001 and First returned to 1. Filtering to `id >= 2100` cleared the total. A second explicit count used the filter. The last run reached six matching rows and disconnected with all rows intact. The focused application window opened Activity, SQL and Explorer through View and opened the Workbench guide through Help. After closing the profile dialog, Tools → App access (MCP) opened the client screen without pairing an app. Native menu commands are ignored while a modal dialog is open.

| Surface | Exercise and result |
| --- | --- |
| Saved connections and Explorer | Seven native desktop fixture cases passed on PostgreSQL 16.16, MySQL 8.4.13, MariaDB 11.4.8, MongoDB 8.0.20 with and without authentication, Redis 7.4.12 and Valkey 8.1.3. Checked saved revisions, duplicate opens and protection of active profiles. |
| PostgreSQL 16.16 | All 19 live browse and edit tests passed. An initial failure exposed a lost session after a cancelled count. The rerun verified cancellation and reuse after a confirmed idle state. |
| MySQL and MariaDB | The disposable TLS grid batches passed on MySQL 8.4.13 and MariaDB 11.4.8 and 11.6.2, including wide tables and filtered pages. The saved-profile tests for MySQL 8.4.13 and MariaDB 11.4.8 also verified guarded writes and zero remaining sessions. |
| SQL Server 2022 Developer | All 15 live conformance tests passed on 16.0.4205.1 with TLS, including filtered count, seek and cancellation under a lock. A separate desktop check passed for connecting a saved revision, rejecting a duplicate and switching databases and windows. The x64 container ran under emulation on Apple silicon. This does not qualify native x64 hosts or SQL Server 2025. |
| Local tables | SQLite desktop tests ran on temporary databases. DuckDB and Parquet driver tests exercised paging, filtering, sorting, keyless rows and wide data. All three additional DuckDB 1.4.2 and Parquet desktop tests passed on copied files, including counting without replacing the displayed rows. |

## Reproduction

Follow [the contributor checks](../../CONTRIBUTING.md#run-the-checks) and [fixture setup](../../fixtures/README.md). Use `python3 scripts/check-server-explorer.py` for native Explorer checks. Run the seven affected browser groups with the following command.

```sh
pnpm desktop:test data-movement multi-connection workbench-navigation mysql-table sqlite-table table-data sqlserver
```

The non-desktop workspace run passed 400 tests with 155 ignored. The desktop run passed 182 with 48 ignored. The fixture runs above exercise selected ignored cases separately. Formatting, Clippy, both generated contract checks and the renderer build passed. No Windows or Linux desktop builds, release signing or installer checks were performed in this review.
