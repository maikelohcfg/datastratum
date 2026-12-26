# First use, editing and navigation

Use the [sample walkthrough](../getting-started.md) to try the desktop yourself. This page describes how to verify its behavior and what the automated checks cover. Start from a clean checkout and [install the prerequisites](../../CONTRIBUTING.md#set-up-a-checkout). Use test accounts and fictional data throughout.

## Reproduce the checks

From the repository root, build the renderer and choose either the complete browser run or specific groups.

```sh
pnpm install --frozen-lockfile
pnpm desktop:build
pnpm desktop:test --list
pnpm desktop:test
```

Set `CHROME_BIN` to a local Chromium executable if needed. These tests exercise the workbench with synthetic responses at the desktop bridge. They can verify that an action targets the correct session or sends no command. An engine's handling of that command needs a separate native check.

Run the two default Rust suites and both contract generators as described in [Contributing](../../CONTRIBUTING.md#run-the-checks). To focus on the [sample shop](../adr/0026-sample-shop.md) and SQLite admission, use

```sh
cargo test --locked -p datastratum-desktop --bin datastratum-desktop sample
cargo test --locked -p datastratum-desktop --bin datastratum-desktop sqlite_file_ipc_tests
cargo test --locked -p datastratum-desktop --bin datastratum-desktop workbench_windows
```

## Workflow coverage

Pass the group names below to `pnpm desktop:test`. Check both the visible state and the requests sent to the test bridge. A staged value in a grid can differ from the value committed on disk.

| Area | Groups | What to check |
| --- | --- | --- |
| Start and switch | `shell` `profiles` `multi-connection` `multi-connection-review` `saved-sqlserver` | Start empty, open the sample, return to a saved profile, compare same-named files and switch between servers with identically named databases. New server profiles open with **Profile name** focused. Saved profiles start on the **Profile** tab. New queries follow the selected database. Existing tabs keep their original session. |
| Explorer recovery | `multi-connection-review` `saved-sqlserver` `sqlserver` | Fail a catalog read with a second connection active. Confirm the app checks the affected session without reconnecting or rerunning the request. A live session offers **Retry**. A closed session shows where to reopen it. Check keyboard focus with a saved profile and after a late failure. Lose the server session while a database stays open. Browse the retained database, cancel a disconnect and restore the server without reopening the database. If both sessions end, close the remaining entry without sending another query. SQL Server error 701 explains memory pressure and keeps the server number. An unknown outcome still takes precedence. |
| SQL grids | `table-data` `mysql-table` `sqlserver` `sqlite-table` `duckdb-writable-data` | PostgreSQL, MySQL, MariaDB, SQL Server, SQLite and writable DuckDB. Check **Save cell**, cancellation with Escape, switching tabs with an unfinished value, invalid inputs, NULL, keyboard traversal, row identity and reviewed values. At 760 × 500 check for a full row below the header. |
| Wide grids and narrow windows | `browser-ux` | Compare long Redis and Valkey keys, group and filter a batch, then review the exact keys. In MongoDB, jump to a hidden column, navigate sparse documents and stage a typed edit. Resize and toggle Explorer before checking the review target. See the [browser proposal](browser-ux.md). |
| Documents and keys | `mongo-editing` `key-editing` `hash-browser` | MongoDB, Redis and Valkey have their own editing and verification rules. Keep unfinished work attached to the right document, key or field. Verify staged values are announced. |
| Query and export | `sql-workspace` `sql-editor-dev` `mysql-editor-caret` `mysql-sql` `sqlserver` `sqlite-sql` `duckdb-sql` `large-result` `query-export` | Type across lines, switch scopes and inspect the target, results and history. Distinguish exporting existing rows from executing a fresh query. Check development and production builds. |
| Live diagrams | `live-diagram` `live-diagram-schema` | Find a table outside the initial set, follow a relationship, move a card and return to the larger view. Check arrowheads, keyboard controls and explicit schema review. MongoDB collection fields, Redis and Valkey key groups and Parquet schemas have [different meanings](../guide/table-data.md#explore-the-live-database-diagram). |
| Transfers | `data-movement` `customer-transfer` | Mix skipped tables, per-table modes and manual mapping. Change the destination and back. Recheck compatibility, preserve exclusions and require a new review before writing. With 20 selected tables at 760 × 500, check that Review stays visible while scrolling and that focus moves to the result. Leave one progress request pending. Stop should remain available and a late reply must leave the final result intact. In a partial copy, use **Show issue** and then Tab to reach **Repair mapping** for a repairable table. |

### Switching between SQLite files

Run `pnpm desktop:test multi-connection sqlite-catalog sqlite-table` after building. The two-file test opens different copies of `orders.db`. A late **Browse data** reply must leave a newer search and its keyboard focus alone. An unchanged focus check must still let the requested table open. Recover a lost opening reply with its original request ID. After a confirmed release, use a new ID even if cleanup returned a warning.

For a native check, open two disposable files read-only in different directories and visit both catalogs. While viewing the second file, rename a table in the first with a separate SQLite client. Return to the first catalog. Expect **Schema changed** before you can inspect the old table. Explorer should already have the new name. Choose **Reload objects**, check that the catalog agrees and confirm the other file is unaffected. If you switch away before the change arrives, the next check can report **Catalog page expired** and should still refresh Explorer.

To measure background work, open 1, 4, 12 and 24 synthetic file sessions, visit each catalog, then trigger each 30-second timer once, a frame apart. Count bridge calls separately from the initial loads. In Chromium 159.0.8154.113 on macOS 27.3 arm64 at 1366 × 768, catalog validations per round fell from 1, 16, 144 and 576 respectively to one in each case. Every file still had one session health check. With a table in front, returning focus with 24 files issued one table status check and no catalog validations. These figures measure bridge calls.

To separate UI work from those calls, count entries to the React `SqliteCatalog` function during the same round. With 24 files, two instrumented runs per build recorded 1,152 calls before the change, 600 with checks scoped to one session, and one after also reusing identical file receipts. The two-file test changes one field under the same session ID and verifies that the displayed receipt updates.

### Export status across connections

Run `pnpm desktop:test exports multi-connection workbench-navigation query-export`. The `exports` group starts a table export in one connection and switches to another while the start is pending. Check that **Activity** and **Background jobs** show one active export, even if an older empty list arrives last. The fixture also completes a file check and races a cancellation against publication. When the following read fails, both views must still show **File published**, a warning and a way to refresh. Refreshing history must never restart or cancel a job.

On macOS 27.3 arm64 with Chromium 159.0.8154.113 at 1366 × 768, a synthetic PostgreSQL host opened 1, 4, 12 and 24 connection panes with one visible. Before the change, returning to the window issued 2, 5, 13 and 25 `export_list` requests respectively. Each case now issues one. With 24 connections and one running job, two seconds of polling dropped from 50 requests to two. These are counts of requests to the local journal. The benchmark ran no database queries or file exports.

For a native check, use the [packaged PostgreSQL profile walkthrough](../../infrastructure/linux-smoke/README.md). Verify the selected destination and exported JSON separately. Run and export in the SQL editor tracks its own job and still requires explicit execution approval.

## Native Linux walkthrough

The [Linux harness](../../infrastructure/linux-smoke/sample-shop-ui.py) drives the real Tauri window through WebKitGTK and AT-SPI. It uses the X11 clipboard and simulated keystrokes. Always run it on its own Xvfb display and D-Bus session. Run as a regular user. The harness creates a temporary state directory and uses only the built-in SQLite sample.

In addition to the Tauri build dependencies, the Linux workflow installs `xvfb`, `xauth`, `dbus-x11`, `libxdo-dev`, `python3-gi`, `python3-xlib`, `gir1.2-atspi-2.0`, `gir1.2-gtk-3.0`, `at-spi2-core`, `libglib2.0-bin` and `gsettings-desktop-schemas`. For an x64 Linux source build with the default Cargo target directory, build the renderer above and run

```sh
python3 scripts/prepare_duckdb.py
cargo build --locked -p datastratum-desktop --bin datastratum-desktop --features tauri/custom-protocol
export LD_LIBRARY_PATH="$PWD/target/duckdb-runtime/linux${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
WEBKIT_DISABLE_COMPOSITING_MODE=1 xvfb-run -a dbus-run-session -- \
  /usr/bin/python3 infrastructure/linux-smoke/sample-shop-ui.py \
  "$PWD/target/debug/datastratum-desktop" --check-close
```

To capture the stages, append `--screenshots` and a new directory outside the checkout. The [native workflow](../../.github/workflows/native.yml) uses the executable extracted from its Debian package.

1. From a clean start, press Tab and then Enter to reach the sample button. Open the sample, choose **View orders** and filter for **Shipped**. Orders 101 and 103 match. Cancel a change, then stage it again. The review shows **Shipped → Pending**.
2. Check order 101 with a separate read-only SQLite connection. It stays **Shipped** until **Apply 1 change**. Once saved, it is **Pending** and only order 103 matches the filter.
3. Open the four-table diagram and check that it reports three foreign keys. Type the four-line join, compare the entire draft with the text entered and run it. Expect order 101 and Maya Chen.
4. Disconnect and check that the temporary directory is gone. Open another sample and verify the original status is back.
5. With `--check-close`, request a native window close during a cell edit. **Keep editing** should have focus. Press Escape and check the text, focus and original value on disk. Stage the change and request another close. **Discard and close** must exit and remove the temporary directory.

### Copy 20 tables between two files

The [SQLite transfer check](../../infrastructure/linux-smoke/sqlite-transfer-ui.py) uses separate temporary files and a new application profile. Use the same Linux prerequisites and DuckDB library path as above. Run this check on an isolated display.

```sh
WEBKIT_DISABLE_COMPOSITING_MODE=1 xvfb-run -a dbus-run-session -- \
  /usr/bin/python3 infrastructure/linux-smoke/sqlite-transfer-ui.py \
  "$PWD/target/debug/datastratum-desktop"
```

In the `data-movement` browser group, use the keyboard to choose **Select matching → Go to write mode** on 20 tables. Tab from **Default write mode** and activate **Go to review**. Check that focus moves without requesting a review. Clear the last destination mapping. Confirm the picker remains available, review is blocked and **Find first incomplete mapping** takes focus to that last table. Restore the mapping and review. **Go to review summary** should focus the current summary, with approval still a separate step.

The native test selects **Insert missing** and excludes one table, cancels a source change, clears and restores the destination, then reviews the plan. Closing the tab and choosing to keep it should preserve that review. An independent SQLite connection checks the files before **Start copy** and again after **Verified**. Expect 38 inserts, 19 preserved rows and one untouched table. The checks include a 64-bit integer, Unicode, empty bytes, binary data and NULL. The source must stay unchanged.

For a keyboard and screen reader check, repeat the review on disposable copies with Orca running. Wait for each connection picker to receive focus before using the arrow keys. The review summary should announce the destination file, 19 tables using **Insert missing** and one skipped table. Press **Tab** and **Space** to open the confirmation. **Back to review** should have focus. Press **Escape** and check that focus returns to **Approve transfer…** and both database files are unchanged.

On Linux x64 this route passed with the Debian payload, Xfce window manager and Orca. The test checked speech output, keyboard focus and both files independently. A separate Chromium check used 760 × 500 and 1280 × 800 in light, dark and forced colors. The six steps covered write mode, a missing destination, navigation to that mapping, review, the summary and the return from confirmation. All 36 states passed the automated accessibility scan. The tests used synthetic data.

### Window close and application quit

Use disposable profiles. Leave a query unexecuted in one window, then open the same profile in a new window. Close just the second, clean window. Check that the original query remains intact. Try closing the first window and press **Escape**. Check the draft and keyboard focus.

Next, leave edits in both windows. On platforms with an application-wide **Quit** command, verify the count of affected windows. A single-window close should only offer to discard that window’s work. Repeated requests should show one dialog. With an active scheduled job, choose **Keep desktop open** at the job prompt. Verify the next close still checks for unfinished work.

The host tests cover which window can answer and what invalidates a decision. The Linux walkthrough sends an X11 close request to a visible workbench. It does not cover macOS Quit, Windows shutdown or a forcibly terminated process.

## Evidence and limits

On 11 December 2026 the local Linux x64 checks used Chromium 156.0.8078.79 for the renderer and WebKitGTK 2.52.6 for the native app. The native runs used disposable files, isolated test accounts and local servers. The walkthrough used the same [shop data](../../apps/desktop/src-tauri/src/workbench/sqlite_files/sample.rs) as the desktop. The following checks passed during development. The scope varies by engine.

| Fixture | Native checks |
| --- | --- |
| SQLite 3.54.1 | Sample reset, file identity, read-only access, catalog, change review, independent readback, conflicting edits and SQL results past row 1,000. A 20-table transfer in the Debian package preserved 19 destination rows, inserted 38 rows and left the excluded table and source file unchanged. |
| DuckDB 1.4.2 and Parquet | Local file selection, SQL, read-only inputs, analytics and independent checks of source contents. |
| PostgreSQL 17.12 | Verified TLS, a saved connection, closing a clean second window without losing the first window’s SQL draft, Table Data, query parameters, exports, query history and recovery of an unfinished draft after restart. |
| MySQL 8.4.13 and MariaDB 11.8.9 | TLS, separate query sessions, error and cancellation feedback, keyless grids, reviewed writes, composite foreign keys, schema review and transfers. Additional MariaDB window checks covered conflicting writes and reopening the catalog. |
| SQL Server 2022 Developer, CU20 | Driver and host tests for cancellation, transaction state, typed grids, diagram changes, transfer matching and export. A round trip through SQLite checked large binary and text values, exact integers and preservation of destination edits. The Linux desktop tested and saved a verified TLS profile, then queried two databases with one password entry. |
| MongoDB 8.0.20 | Saved login reuse across databases, document grid, validators, indexes and BSON transfer. The Linux desktop reconnected after the CA file moved, exposed the updated fingerprint to AT-SPI and blocked a stale profile after an edit in another window. |
| Redis 8.0.2 and Valkey 8.1.1 | TLS, saved login, explicit scan, field access, restricted commands, guarded changes, expiry and conflict handling. |

These results do not qualify new server versions, other operating systems or signed installers. See the [engine records](engine-compatibility.md) and [release checks](release-candidate.md) for those decisions.

### Saved connections and automatic reads

On 26 December 2026, the packaged desktop from [PR 22](https://github.com/maikelohcfg/datastratum/pull/22) ran in an emulated Ubuntu 24.04 x86-64 guest on macOS arm64. The CI package needs glibc 2.39, so this run used a local Ubuntu guest with software rendering in place of the default Debian 12 test image. Each run used WebKitGTK 2.52.6, a fresh keyring and a disposable TLS server. The checks drove the visible controls through AT-SPI.

- [PostgreSQL 16.16](../../scripts/check-postgres-tls.py) restored the saved login after a restart. With a session-only login, the JSON export used a separate read-only connection. The file contained one row in 21 bytes. All eleven SQL receipts and the private draft survived a restart.
- [Redis 7.4.12 and Valkey 8.1.3](../../scripts/debian_key_profile_acceptance.py) issued no scan during Test, Save or Connect. **Browse keys** scanned database 1 once. Redis reported its version. Valkey denied `INFO`, so the browser identified the configured engine.
- [MongoDB 7.0.48 and 8.0.20](../../scripts/linux_mongo_acceptance.py) recorded the page and count on one session per open. Reconnecting started a new session. **Inspect document** showed the same ObjectId, 64-bit integer, decimal scale and binary subtype both times.
- [MySQL 8.4.13 and MariaDB 11.4.8](../../scripts/debian_mysql_profile_acceptance.py) opened Explorer once per connection. The server log matched the expected setup, identity, account and metadata statements. The activity log showed two metadata reads per saved revision. Renaming the profile in another window required reloading that revision before reconnecting.

## Keyboard and screen reader checks

Try this route with a fresh profile. The first two actions move focus without opening a connection.

1. Press **Tab** for **Skip to workspace** and **Enter** to focus **Set up PostgreSQL**. Tab through the server choices to **Try a sample database**. Activate it, then tab to **View orders** and press **Space**.
2. Move right twice to **Shipped**. Open the cell menu with **Shift+F10**, choose **Filter by this value…** and press **Enter**. Focus should land on the filter value. **Escape** should return to the original cell.
3. Press **F2** to edit, then **Escape**. Check that the cell still reads **Shipped** and no change is pending.
4. In **Filter rows**, add a condition on **id**, enter a nonnumeric value and choose **Apply filter**. Check the error and focus. Repeat with **Between** and no upper bound. Each attempt should keep the dialog open and focus the field that needs correction.

Chromium checks covered the keyboard route in light, dark and forced colors, including a 760 × 500 window. The separate validation test checked that neither invalid condition sent a grid request. An axe-core 4.14.1 scan reported no violations in 14 renderer states, including the compact grid, filter, diagram search and transfer review. Additional checks of the single-window and quit prompts, transfer source change, review, tab close and approval passed in all three color modes at 760 × 500. Twelve more scans covered active and partial transfers, the affected row and its repair action in the same color modes.

Separate connection form checks at 760 × 500 used the same three color modes with a simulated desktop bridge. They covered 27 entry views, 21 transport views and 18 password-free configurations across the engines that offer them. The checks included typing into each new profile without clicking a field. The scans reported no violations in these 66 states. Automated checks cannot certify accessibility.

On Linux, Orca 48.1 with AT-SPI 2.56.2 ran alongside the packaged sample walkthrough. A WebKitGTK run with a synthetic desktop bridge captured Orca’s speech output for steps 1–3. It included the sample button, the row value, the filter dialog, the prefilled value and the inline editor. In a separate run of the Debian payload, Orca announced **Close this window?**, **Keep editing** and the retained **Pending** value after Escape. A simulated transfer with 20 tables also announced the destination, its Production label and the selected write mode. After a simulated failure, Orca announced **Partial** and the destination. The shortcut moved focus to the affected row and Tab reached **Repair mapping** with the table name. No customer data or audio recording was used. These automated checks cover a limited route. Manual testing with people using assistive technology remains open.

On Ubuntu 24.04 with Orca 46.1, single-letter structural navigation can take keystrokes intended for a text field in WebKitGTK. If typing moves between elements, press **Orca modifier + Z** to toggle [structural navigation](https://help.gnome.org/orca/commands_structural_navigation.html). Listen for the announcement that the keys are off. Type in the field and use the same shortcut to restore your preference when you finish.

In the [0.1.1 test](release-0.1.1.md), Orca could skip the focused transfer heading. Pressing **Tab** reached the recent receipt and announced its source, destination and **Verified** status.

In the current source, repeat the [20-table copy](#copy-20-tables-between-two-files). Check that focus reaches the named review summary. After you confirm **Start copy**, leave focus on **Running** and listen for **Verified**. Keep the heading available for navigation. Repeat with a slower copy and move to another control before it ends. The result should leave that control focused. Check the destination and receipt before deciding whether to try again.

## First-time user study

This study is still open. Invite five people unfamiliar with DataStratum. Give them the goal of finding the shipped orders, backing out of an edit to order 101 and identifying the customer relationship. Use two disposable connections with the same table names for a transfer review. Ask which database would change, which rows would be skipped and what starting the transfer would do. Stop before the final transfer action.

Record one row per participant using a random study ID. Leave out names, connection details and recordings.

| Study ID | Found 101 and 103 | Canceled the edit | Followed the customer link | Named the write target and skipped rows | Help needed or unexpected actions |
| --- | --- | --- | --- | --- | --- |
| | | | | | |

Aim for four of five to finish without guidance and all five to identify the correct destination. Stop and investigate any unintended write. Automated checks cannot answer whether these actions feel clear to new users.
