# MySQL and MariaDB SQL workspace

A saved MySQL or MariaDB connection opens an empty SQL draft on a separately authenticated TLS session for each **New query** action. The catalog retains its own socket. Each execution is bound to the saved profile revision, database, catalog session, editor and previous run. Reopening the same pending tab request returns its existing session. [Desktop guide](../../apps/desktop/README.md#run-sql-on-mysql-or-mariadb) · [Approved design](../design/mysql-mariadb-sql-v1/review.md)

## SQL scope and results

The native planner resolves the caret, a complete selection or the whole draft against an immutable copy of the text and the editor’s observed SQL mode. It accounts for UTF-16 editor offsets, quoted identifiers, strings, comments and supported client-side delimiter directives. The SQL formatter runs locally and the native validator checks the candidate before replacement. A directive, partial statement selection or unsupported dialect construct produces an explicit diagnostic when the planner cannot resolve its scope. [Native planner and regression tests](../../crates/sql-text/src/mysql.rs)

The driver uses a server-side single-statement prepare and execute. Four simple transaction controls use compiled text commands for compatibility across both engines. Each query tab keeps its latest run with native column descriptors and typed values. **Rows per page** defaults to 50 and offers 25, 50, 100, 250, 500, or 1,000 rows. Wide rows can reach the 512 KiB page limit before the selected row count. Page requests reuse the captured run without submitting SQL. Each result set can spill to a private temporary file after about 1 MiB. The file is released when the result is replaced, the tab closes, or the app exits. Retention is bounded by 100,000 rows per statement, 64 MiB per run and 512 MiB across interactive MySQL and MariaDB runs. The 256-column, 16-result-set and two-minute statement bounds still apply. The grid marks values over 64 KiB or beyond its row display budget as omitted and keeps subsequent rows. The editor accepts result packets up to 16 MiB. A larger packet interrupts delivery, and the editor reports that the statement outcome could not be confirmed. [Native editor](../../crates/mysql/src/editor.rs) · [Desktop page retention](../../apps/desktop/src-tauri/src/workbench/mysql_editors/results.rs)

## Native fixture evidence

The driver suite passed on macOS arm64 against MySQL 8.0.46 and 8.4.13 and MariaDB 10.11.19 and 11.4.8. Each run verified the two fixture rows with unsigned 64-bit integers outside JavaScript’s safe range, fixed-scale decimals, binary data, civil DATETIME values with six fractional digits, SQL NULL and an empty string. It also exercised a stored procedure with multiple result sets, native column diagnostics (1054 / SQLSTATE 42S22), per-tab session variables, explicit transactions and an implicit DDL commit. [Fixture suite](../../scripts/check-mysql-editor-native.py) · [Sample rows](../../fixtures/relational/native_samples.sql)

An independently authenticated cancellation connection verified the target and the exact executing statement. Driver cases covered cancellation before dispatch, a native interruption (1317 / SQLSTATE 70100) and a denied control connection while the original statement completed. A TLS relay held a real COMMIT reply after the database made the update visible. The original editor reported an unknown outcome and an independent query saw the committed value. The server log counted exactly one COMMIT. The fixture used a writer with grants scoped to its test objects. [Native test and cleanup](../../crates/mysql/tests/editor.rs)

## Desktop commands

The production Tauri commands passed against MySQL 8.4.13 and MariaDB 11.4.8. A fixture observer counted three physical connections after opening the catalog and two unsent query tabs. The editor commands exercised statement and selection boundaries, format validation, retained-page limits, transaction isolation, rejected concurrent submissions and cancellation. A query interrupted during a row read returned 1317 / SQLSTATE 70100. For a scalar SLEEP, the test accepts either the server’s interruption diagnostic or its successful completion with a value of 1 and checks that the rest of the batch stays unsent. [Desktop IPC test](../../apps/desktop/src-tauri/src/mysql_sql_ipc_tests.rs)

The command suite also withheld a COMMIT acknowledgement. A new editor opened with a blank draft and independently read the committed value. The retired editor reported an unknown outcome and the journal contained one corresponding receipt. A separate run changed the saved profile revision while the relay held an encrypted query result. The stale result was withdrawn. The general log showed no dispatch of the following statement in either case. [Fixture and server observations](../../scripts/check-mysql-sql-desktop.py)

## Desktop build and browser checks

The default Rust workspace suite passed 176 tests and listed 89 opt-in cases. The native and desktop fixture runs above were separate. Workspace Clippy with all features and targets, Rust formatting, generated TypeScript contract checks and the production frontend build passed.

The complete desktop browser suite passed on macOS 27.2.1 arm64 with Chromium 149.0.7827.55. Focused Chrome 158.0.8127.88 checks exercised six viewport sizes, both database families, keyboard controls, separate runs in two editors, loss of the run acknowledgement, and a delayed result arriving after switching statements. Opening a SQL tab from the saved connection receipt started no catalog reads. [Browser tests](../../apps/desktop/tests/mysql-sql-browser.mjs)

The mounted, read-only macOS arm64 DMG passed on MySQL 8.4.13 and MariaDB 11.4.8 using macOS 27.2.1 and WebKit 22625.2.8.11.9. Each run restarted the app, opened the saved connection and two query tabs, formatted and restored the draft, ran each scope and inspected exact results. Navigating a 53-row result returned pages of 50 and 3 rows. A session variable set in the first tab read as SQL NULL in the other. The server independently observed all 14 submitted statements and the local journal recorded their outcomes on two editor leases. Both the 1242 / 21000 error and the 1317 / 70100 interruption stopped the following statement. Disconnect closed all three server connections. The DMG was 17,780,541 bytes with SHA-256 `263a10d636735cfbc152a4afa9d49580dc680e7547ef01e4d0a1d13c21c3537a`. [MySQL on macOS](mysql-sql-macos.png) · [MariaDB on macOS](mariadb-sql-macos.png)

The same two workflows passed on Debian 12.14 amd64 under emulation on the arm64 host, using WebKitGTK 2.50.6 and GNOME Keyring 42.1. On each engine the packaged app showed the exact values, restored the pre-format draft, paged through all 53 rows and reported the native failure and interruption. Each run matched 14 submitted statements with 14 journal receipts and ended with zero open database connections. The package’s 343 input files matched product revision `2abae1a`, and its AMD64 executable contained the same 33 frozen JavaScript and CSS assets as the macOS frontend build. The DEB was 20,620,164 bytes with SHA-256 `906f692958b5da029a8792bc8a00802c69f165e6a49b1ee7fb4482a0902ca515`. [MySQL on Debian](mysql-sql-linux.png) · [MariaDB on Debian](mariadb-sql-linux.png)

The Windows x64 NSIS installer passed archive integrity and AMD64 PE32+ GUI checks. The extracted executable matched the linked binary with Tauri’s installer marker and contained all 33 frozen JavaScript and CSS assets. The cross-built installer was 11,026,542 bytes with SHA-256 `ff27f3be55dca485c841af843c49c42c48d25a9713b210cbf198446022f47014`. Native installation and WebView interaction still require a Windows runner.

## Reproduction

Run from the project root with the project’s Docker fixtures available.

```sh
python3 scripts/check-mysql-editor-native.py
python3 scripts/check-mysql-sql-desktop.py
python3 scripts/mysql_sql_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg --engine mysql
python3 scripts/mysql_sql_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg --engine mariadb
python3 scripts/mysql_sql_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine mysql
python3 scripts/mysql_sql_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine mariadb
```
