# MySQL and MariaDB Table Data

A selected object in the saved connection’s catalog opens a separate Data tab and verified connection using the profile’s transport. Double-click an editable cell or press F2 to edit inline. Enter stages the value, Escape cancels entry and Save change opens the native review. Page and stage commands carry the owning catalog session, Data tab and snapshot version. Save takes the issued review ID. Requests with an obsolete version or review cannot change a different row. [Desktop instructions](../../apps/desktop/README.md#browse-and-edit-mysql-or-mariadb-table-data) · [Approved visual concept](../design/mysql-mariadb-table-data-v1/review.md)

## Browsing and eligibility

The driver reads up to 25 rows and 64 columns per page, caps an individual captured cell at 16 KiB and bounds encoded row data to 512 KiB per page. A supported integer primary key orders keyset pages. Views and tables without an eligible primary key return one bounded sample. SQL NULL, empty bytes, empty text and unavailable cells survive the IPC boundary as distinct values. The grid retains the current page and up to 4,096 navigation positions per tab. The workbench admits up to eight Data tabs per catalog connection. [Native page reader](../../crates/mysql/src/table/rows.rs) · [Desktop page handling](../../apps/desktop/src-tauri/src/workbench/mysql_tables/data.rs)

An InnoDB base table with a single integer primary key can edit one non-key, non-generated field at a time. Supported types include signed and unsigned integers, fixed-point decimals, text in supported encodings, DATE and DATETIME. Nullable fields can be set to SQL NULL. Save compares that key and the original typed field value. Other fields may be incomplete or change independently. Eligibility requires evidence of table-wide SELECT and effective UPDATE permission on the chosen column. The driver recognizes direct global, database and table SELECT grants. A role-only or partial grant whose full-table access cannot be established yields a read-only sample. Native permission refusals preserve the code and SQLSTATE. [Metadata and eligibility](../../crates/mysql/src/table/schema.rs)

## Write and recovery evidence

MySQL 8.0.46 and 8.4.13 and MariaDB 10.11.19 and 11.4.8 passed the native driver suite on macOS arm64. It checked unsigned keyset continuation, keyless unique and composite keys, exact large values and cancellation of a write after its saved revision changed. Changing NULL to empty text, letter case or trailing spaces on another column produced a conflict. Concurrent DDL waited on the transaction’s metadata lock. After confirmed commit a separate read-only transaction reread the exact edited key. After an intentionally dropped COMMIT acknowledgement an independently verified fresh session observed the saved row. [Driver](../../crates/mysql/src/table.rs) · [Native fixture tests](../../crates/mysql/tests/table.rs)

The current guard checks the captured table definition, key and edited field at save time. A replacement row with the same key and field value satisfies that comparison. A fresh read reports the observed value while the original commit outcome remains unknown. The durable activity journal records the opaque review ID, target lease and terminal outcome. Row values and review SQL stay in the Data tab’s memory. [Native write and verification handling](../../apps/desktop/src-tauri/src/workbench/mysql_tables/edit.rs)

## Desktop commands and browser checks

The production Tauri commands passed on MySQL 8.4.13 and MariaDB 11.4.8. The suite denied a secondary WebView, a mismatched catalog page, an obsolete snapshot and a superseded review. Refresh preserved the captured NULL when a second writer changed the database value to empty text. Rebase required a new review ID. Adding a column while a change was staged withdrew the row page, kept the original descriptors for the review and blocked the write. A later test held the actual COMMIT reply after an independent reader could see the changed decimal. The same receipt stayed unknown across fresh observations of the proposed row, the original row, a different row and a missing row. Archiving retained the unknown journal outcome. The server observed three guarded UPDATE executions and two COMMIT commands in each run. Disconnecting the revised profile closed every remaining connection. [IPC test](../../apps/desktop/src-tauri/src/mysql_table_ipc_tests.rs) · [Independent server observations](../../scripts/check-mysql-table-desktop.py)

The default Rust workspace suite passed 176 tests and listed 91 opt-in cases. The native matrix and IPC fixtures above ran separately. Rust formatting, all-targets/all-features Clippy, the generated TypeScript contracts and the production frontend build passed. The full desktop browser suite passed on macOS arm64 with Chromium 149.0.7827.55.

Chrome 158.0.8127.88 exercised both families at seven viewport sizes. The checks covered exact values, decimal bounds and no-op rejection, preserving a draft across refresh, conflicting changes to another column, unavailable cells, read-only tables, released and unconfirmed close receipts, and lost IPC replies before and after an Apply reached the host. [Browser cases](../../apps/desktop/tests/mysql-table-browser.mjs)

## Packaged desktop

On macOS 27.2.1 arm64 with WebKit 22625.2.8.11.9, the read-only mounted DMG passed on MySQL 8.4.13 and MariaDB 11.4.8. Each run created a saved profile, imported its trust root, restarted the application, opened the selected table and navigated two pages. No UPDATE was sent while staging or reviewing. A separate writer changed `notes` from NULL to empty text. The first guarded UPDATE rolled back, the next review disclosed that new before-image and the second guarded UPDATE committed. The server observed four row-page reads, one exact-key conflict read and one exact-key post-commit read. Nine local journal entries matched the workflow. Disconnect closed the catalog and Data connections. The DMG was 18,040,346 bytes with SHA-256 `3c39441d5bcb8b781765f88d99d50f2852ab182935fa219e239d160b780759de`. [MySQL on macOS](mysql-table-macos.png) · [MariaDB on macOS](mariadb-table-macos.png)

The payload extracted from the Debian 12.14 amd64 package passed the same workflow in WebKitGTK 2.50.6 on MySQL 8.4.13 and MariaDB 11.4.8. A separate offline guest installed the identical DEB through dpkg and confirmed that its installed executable mounted the WebView as an unprivileged user. Each server observed four page reads, two guarded updates, an exact-key conflict read and a post-commit read. Each run recorded nine scoped journal entries and closed all server sessions at disconnect. The 20,916,628-byte DEB had SHA-256 `2e4fd911b19008cf80cc2865d37fec8408b27b6f55f3b37eb500b520751f451a`. All 358 staged build inputs matched the release source, and the AMD64 ELF contained all 37 production assets. [MySQL on Debian](mysql-table-linux.png) · [MariaDB on Debian](mariadb-table-linux.png)

The Windows x64 NSIS installer passed archive-integrity and AMD64 PE32+ GUI checks. Its executable matched the linked application with Tauri’s bundle marker and contained all 37 frozen frontend assets. The installer was 11,266,988 bytes with SHA-256 `db0bdf22ae93dd42f20ba1458429887440cae98a80cd2d0a689accb039dec2ec`. Native installation and desktop interaction still require a Windows runner.

## Reproduction

Use the checkout root with Docker available for the project-owned fixtures.

```sh
python3 scripts/check-mysql-table-native.py
python3 scripts/check-mysql-table-desktop.py
python3 scripts/mysql_table_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg --engine mysql
python3 scripts/mysql_table_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg --engine mariadb
python3 scripts/mysql_table_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine mysql
python3 scripts/mysql_table_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine mariadb
```
