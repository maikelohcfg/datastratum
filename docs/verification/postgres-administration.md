# PostgreSQL administration

From a connected PostgreSQL database, open **Administration** in Explorer or **Open administration** in the database overview. Each refresh takes a new observation through a separate read-only PostgreSQL connection. The original Explorer connection supplies the database and role identity before the read and confirms them again before the desktop displays the result. The receipt binds to that Explorer session and saved profile revision. [Desktop guide](../../apps/desktop/README.md#inspect-postgresql-administration) · [Approved design](../design/postgres-dba-metadata-v1/review.md)

## What the views show

| View | Behavior |
| --- | --- |
| Server | Shows PostgreSQL’s version and version number, recovery state, startup time, database encoding, session time zone, login and effective role. The read-only setting describes the observation transaction. |
| Sessions | Shows current-database backends with a reported login, with the observation backend identified. A readable backend can have no reported wait. A restricted backend exposes only its PID and login. Search, filters and four-row pages apply to the same observation. |
| Privileges | Shows effective database, schema or table privileges, including inherited grants. A table requires schema USAGE and table-wide SELECT to enter the picker. When table-wide UPDATE is absent, an effective UPDATE privilege on any column is reported separately. |

The PostgreSQL projection bounds the session list to 64 rows and 16 KiB of entries and the privilege picker to 128 objects and 32 KiB of entries. Hitting either limit marks the section incomplete. The roster excludes query text, application names and addresses. The activity journal records the metadata operation. Session rows and privilege results are transient. [Catalog queries](../../crates/postgres/src/administration/catalog.rs) · [Read budgets](../../crates/postgres/src/administration.rs)

## Refresh and authority

The desktop keeps the original observation time when a new connection encounters confirmed PostgreSQL resource exhaustion or temporary server unavailability and the original Explorer still confirms the exact receipt and authority. Changed profiles, authentication failures and unverified identity clear the earlier result. Each section can report its own native denial while the other sections remain readable. Reselecting a backend after refresh requires its PID and full, visible backend start time to match. [Desktop authority checks](../../apps/desktop/src-tauri/src/workbench/administration.rs) · [Browser regression](../../apps/desktop/tests/pg-admin-browser.mjs)

## Live database checks

On macOS 27.2.1 arm64, the native regression connected over verified TLS to a disposable PostgreSQL 16.16 instance. It observed a same-role and an inherited-role backend, and a worker whose state, waits and start were restricted. Granting statistics access exposed the worker’s actual wait. A worker in a different database was excluded. The tests exercised independent session and privilege denials with native SQLSTATE 42501, column-only UPDATE, a quoted table name, row and byte limits, an ending backend and rejection of a changed effective role. [Live fixture](../../crates/postgres/tests/administration_fixture.py) · [Assertions](../../crates/postgres/tests/administration.rs)

A separate Tauri regression opened a real saved TLS profile and exhausted its fixture login’s connection limit. PostgreSQL returned 53300. The native IPC error allowed retention for the latest observation ID only. The same test rejected forged source fields and invalidated earlier receipts after disconnect, reconnect and profile rename. It then reopened the revised profile. [Saved-profile IPC regression](../../apps/desktop/src-tauri/src/workbench/administration/tests.rs)

## Desktop and package checks

The three local packages use product revision `4fa917f` (tree `70d14d2983a81e17aea012a17fb2414ec1f80017`). The serial Rust workspace suite passed 304 tests and skipped 128 opt-in tests. The live administration fixture ran separately. Workspace formatting, strict Clippy and the generated TypeScript contract check passed.

The complete workbench browser suite passed in Chromium 149.0.7827.55 on macOS arm64. The focused regression also passed in Chrome 158.0.8127.89 at all seven reviewed window sizes. It exercised both entry points, keyboard navigation, paging, refresh errors, repeated PIDs with different start times, profile changes and delayed replies. It used simulated IPC. [Focused browser test](../../apps/desktop/tests/pg-admin-browser.mjs)

The mounted macOS 27.2.1 arm64 DMG measured 55,578,575 bytes with SHA-256 `4c637fa90305406809582d43d27f950e92e51d82026e4a858235bd7124eae50c`. Inspection verified the administration command, capability and all 76 embedded frontend assets. The packaged app connected to PostgreSQL 16.16 over TLS. The ordinary login saw the worker’s PID with restricted details. Granting `pg_read_all_stats` exposed its active `PgSleep` wait on refresh. Limiting new connections preserved the previous observation. Revoking access to the activity view cleared its rows and reported SQLSTATE 42501. Restoring access and ending the worker cleared the selected session. The same walkthrough inspected the actual column-only UPDATE privilege. [Mounted macOS workbench](postgres-administration-macos.png) · [Installed walkthrough](../../scripts/postgres_administration_acceptance.py)

An unprivileged account ran the installed Debian 12.14 AMD64 package under emulation on the arm64 host with WebKitGTK 2.50.6. All six live checkpoints passed, including the worker’s visibility change, the real session-view denial and removal of the ended worker from the inspector. The workbench showed three observed sessions in the restricted-role example. The DEB measured 46,602,354 bytes with SHA-256 `e2cf8774d23cd1cf4869bc93461bece7120cd7e758b5134208525ac6aeb96499`. All 591 staged sources matched the qualification revision and all 76 frontend payloads matched the installed ELF. [Installed Debian workbench](postgres-administration-debian.png)

The cross-built Windows x64 NSIS installer measured 22,068,720 bytes with SHA-256 `5ab6ee556b7a9ac90f521f38da01920f689860ec14e66fbede66326650afa9ae`. Its AMD64 GUI executable contained the administration command, capability and all 76 production frontend assets. Native Windows installation and execution remain unverified.

## Reproduction

With the project’s development dependencies and disposable Docker images available, run the native fixture, the browser suite and the installed walkthrough. The walkthrough accepts a macOS app bundle, DMG or Debian package.

```sh
python3 crates/postgres/tests/administration_fixture.py
pnpm desktop:build
pnpm desktop:test
python3 scripts/postgres_administration_acceptance.py /path/to/DataStratum_0.1.0_amd64.deb
```
