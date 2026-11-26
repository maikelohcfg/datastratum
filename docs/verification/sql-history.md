# PostgreSQL Query history

The maintainer approved revision 1 on November 25, 2026. The desktop records future ordinary SQL editor runs when recording is enabled for the active connection revision. Each admitted statement has its own receipt. **Open as SQL draft** opens an independent editor and leaves every parameter unset. [Approved concept](../design/sql-history-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#reopen-a-query-from-history)

## Native data and execution

The checks below use macOS 27.2.1 on Apple Silicon, the local PostgreSQL 16.16 development fixture and a separate disposable TLS fixture.

- The statement projector rebuilt supported SELECT, VALUES and DML statements from the parsed SQL. Freshly binding the reconstructed template on PostgreSQL reproduced the source query's values and native types, including signed integer limits, decimals, dates, Unicode text and array slices. A parameterized UPDATE resolved its types from the relation and ran in a rolled-back transaction against a session-temporary table. Utility commands, sensitive identifiers and unrepresentable syntax retain a status-only receipt. [Projection and PostgreSQL tests](../../crates/sql-text/tests/history.rs)
- Each SQL script reserves all its audit IDs atomically. A test submitted a script with a bound value, an inline literal and a comment through the desktop command handlers. It read the exact original result and observed the completed, failed and skipped statements. Neither private database contained the original markers or the derived result. Retrying the request reused the original receipt. Estimates, metadata reads and Table Data work have their own activity actions. [Tauri command tests](../../apps/desktop/src-tauri/src/editor_commands/history_tests.rs)
- Query history uses `query-history.sqlite` in the user's local application state directory. Opening a new workbench or running SQL with default settings does not create it. The separate `activity.sqlite` journal supplies statement outcomes. Removing a running statement from history left its result and terminal audit record available. A corrupt private store produced an advisory while the ordinary SQL run completed. [Store and concurrency tests](../../crates/activity/tests/history.rs)
- Private history keeps up to 1,000 entries per revision, 4,096 across revisions, 16 KiB per template and 8 MiB of template text in total. The SQLite store has a 32 MiB page limit. Retention choices are 1, 7 and 30 days. Startup, capture and history reads clean up expired entries. Clear and disable invalidate outstanding capture tickets and pagination cursors. Concurrent clear or disable while a separate owner projected a template could not restore a deleted entry. [Storage limits and expiration](../../crates/activity/src/history/database.rs)
- A TLS-authenticated reader recorded a query on a saved session-only profile. After closing every host handle and opening new profile and workbench instances, the password was absent. Re-entering it for the unchanged target preserved the profile revision and recovered the original receipt and template. Editing the saved profile invalidated the old catalog handle and gave the new revision its default disabled policy. A replacement for a currently attached credential still advanced the revision. [Saved-profile restart](../../apps/desktop/src-tauri/src/workbench/history_tests.rs) · [Credential lifecycle](../../apps/desktop/src-tauri/src/profiles/credential_tests.rs)
- The 21 live editor cases passed. When the saved revision changed after PostgreSQL described a write and before the driver sent it, the editor and query history both reported **Not run** and the fixture observed zero inserted rows. Terminating the fixture editor's backend during a separate run produced **Outcome unknown** for the executing statement and **Not run** for the next one. A newly connected editor verified its own session independently. [Editor lifecycle tests](../../crates/application/src/editor/tests.rs)
- Historical audit rows survive the activity schema upgrade. The new terminal-event flag records a positively observed failure before execution. Earlier receipts and crash recovery retain their original evidence. [Audit upgrade checks](../../crates/activity/tests/journal.rs)
- Five desktop command tests passed, including four against the restricted PostgreSQL fixture reader. Repeating a draft-open request recovered one provisional editor. Losing an acknowledgement and closing the history view reclaimed the unused editor. The renderer could neither run SQL on a provisional editor nor adopt an expired or deleted template. Once the editable tab took ownership, deleting source history preserved that tab. A failed request at the 256-record limit preserved pending release records. The original source Run was the only SQL operation. [Command and recovery tests](../../apps/desktop/src-tauri/src/editor_commands/history_tests.rs)

## Desktop interaction

Chromium 158.0.8127.88 on macOS arm64 exercised the built renderer with an instrumented native bridge. The workbench suite covered opt-in and retention, exact visible parameters, entry deletion, paging, lost native replies, tab switches, keyboard focus and compact navigation. The test checked that a receipt's text stayed literal and that an unconfirmed draft opening reused its request ID. The same suite also exercised existing builder, parameter and estimated-plan workflows. [History renderer tests](../../apps/desktop/tests/query-history-browser.mjs)

The macOS app launched directly from the read-only mounted Apple Silicon disk image. An Accessibility-driven session enabled recording, ran one bound SELECT through TLS, read the expected database result, and reopened the saved template in a second SQL editor. The parameter inspector showed **0 of 2 supplied**. Independent SQLite reads matched the receipt IDs to the first editor and confirmed exactly one submitted statement. Neither the literal, comment, bound value nor the derived result appeared in the history or audit files. [Mac window capture](sql-history-macos.png) · [Packaged Mac check](../../scripts/mac_history_acceptance.py)

The Debian amd64 package ran as an unprivileged user in Xvfb with WebKitGTK 2.50.6. A saved profile opted in, ran the SQL workspace and query builder, disconnected and restarted the application. Re-entering the session-only password restored all 11 original statement receipts on profile revision 1. The list distinguished the failed statement from its skipped successor. Opening the saved template produced a new tab with all four parameters unset. Clearing history kept recording on, and then turning it off left both the entry and template tables empty. Independent SQLite checks confirmed that all 11 original SQL audit receipts survived and that opening the draft submitted zero additional statements. PostgreSQL observed eight TLS 1.3 connections for the session-only workflow. [Debian window capture](sql-history-linux.png) · [Packaged Debian check](../../infrastructure/linux-smoke/profile-ui.py)

The Windows x64 build produced a PE32+ x86-64 GUI executable and an unsigned NSIS installer using cargo-xwin. The executable contains the same compiled Query history module tested on macOS. Native Windows installation and WebView2 interaction remain unverified.

| Local package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS Apple Silicon DMG | 11,281,901 | `2533caa7632a9a6208c9669a41deeac068b9a57fad030ec3619121c5bfe5cb16` |
| Debian amd64 DEB | 13,335,268 | `4ec1175eea5658a93eda8e47d44c28bbfcba0e33012cb44300ca03431cf8dc2c` |
| Windows x64 NSIS | 6,832,053 | `1f71b1de97e502909d83ac013d0025f4f5f59537204202853c21f62f42acd4d0` |

## Reproduce the native checks

```sh
cargo test --locked --offline -p datastratum-activity
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked --offline -p datastratum-sql-text --test history -- --include-ignored
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked --offline -p datastratum-desktop --features fixtures --bin datastratum-desktop editor_commands::history_tests -- --include-ignored --test-threads=1
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked --offline -p datastratum-application --features fixtures --lib editor::tests -- --ignored --test-threads=1
python3 scripts/check-postgres-tls.py --profiles
```

The ordinary Rust workspace suite passed 106 tests. Its 59 opt-in environment tests are excluded by default. The live cases reported above were invoked separately. Formatting, generated TypeScript bindings and workspace Clippy with all targets, all features and warnings denied also passed.

To exercise a local package against the temporary TLS fixture, pass its executable or DEB to the verification script. The Mac check requires an unlocked desktop with Accessibility enabled. The Linux check uses the project's Xvfb display inside a local container.

```sh
python3 scripts/check-postgres-tls.py --desktop target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop --mac-history-ui --mac-screenshot /tmp/datastratum-history-mac.png
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --linux-profile-ui session --linux-history-screenshot /tmp/datastratum-history-linux.png
```
