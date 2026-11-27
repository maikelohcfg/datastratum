# SQLite database catalog

**Browse objects** on an open file’s receipt starts a read of the `main` schema. Selecting an object reads its column definitions. The workbench displays SQLite’s declared type, NOT NULL flag and primary-key ordinal, including the distinction between ordinary, hidden, virtual-generated and stored-generated columns. An empty declared type appears as **Undeclared**. Storage classes belong to individual stored values. [Desktop instructions](../../apps/desktop/README.md#browse-a-sqlite-database-catalog) · [Approved concept](../design/sqlite-catalog-v1/review.md)

## Native reads and limits

The original file session runs each metadata read inside a short read transaction. The driver checks file identity before and after the read. The result and the observed schema version come from one SQLite snapshot. Paging or inspecting a selection checks that version again. The workbench also validates a cached page before showing it on a return to the catalog, when the window regains focus and during its visible-session poll. If the version changed, it withdraws the old object and column pages. The native host authorizes page navigation and column lookup using tokens for the current session, page and object. A filename or table name displayed in the WebView cannot select a file or object through these commands. [Desktop handlers](../../apps/desktop/src-tauri/src/workbench/sqlite_catalog.rs)

The list includes user tables, views and virtual tables in binary name order. Internal SQLite objects and virtual-table shadow tables are excluded. The driver reads up to 25 objects or 50 columns per page. It allows 4 KiB per text field and 64 KiB of text per page. The schema guard admits up to 2,048 entries, 4 MiB of aggregate names and definitions, and 256 KiB per definition. The SQLite progress callback checks a 750 ms deadline and a one-million-instruction budget. Time spent waiting on filesystem I/O can extend wall-clock duration. An occupied lock returns a native diagnostic immediately. The workbench reports a metadata limit when the native read cannot finish within these bounds. [Native catalog](../../crates/sqlite/src/catalog.rs)

## Driver verification

All 24 driver cases passed with SQLite 3.54.1 on macOS 27.2.1 arm64 and Debian 12.14 amd64, including the opt-in metadata check on a disposable 8,192-byte copy of the project fixture. The catalog cases covered FTS5 hidden columns and shadow tables, both generated-column kinds, unnamed types, bound identifiers, WAL schema changes, an unavailable virtual-table module, a busy database and file replacement. An interrupted read and a refused rollback exercised transaction cleanup and retirement. [Driver cases](../../crates/sqlite/src/catalog/tests.rs)

## Desktop verification

Three production IPC cases on macOS covered denied secondary WebViews, stale and cross-session tokens, forward and backward pages of 28 objects and 52 columns, STRICT and WITHOUT ROWID, composite-key order and stored-generated metadata. An exclusive lock returned SQLite code 5. External DDL invalidated the selection. Replacing the file retired the session before new metadata was returned. The fixture’s bytes were identical before and after read-only inspection. [IPC tests](../../apps/desktop/src-tauri/src/sqlite_catalog_ipc_tests.rs)

The renderer checks at seven viewport sizes covered compact keyboard navigation, empty files, virtual/hidden/generated columns, paging, refresh, expired pages, changed schema, file-session retirement and late replies after navigation. Additional cases checked significant spaces and control characters in metadata, schema validation on tab return and focus, and a delayed validation reply after a second tab switch. [Browser tests](../../apps/desktop/tests/sqlite-catalog-browser.mjs)

The final Rust workspace run passed 207 tests, with 92 opt-in cases excluded from that default run. The project SQLite fixture case ran separately. Formatting, all-targets/all-features Clippy, generated frontend contracts and the full Chromium 149.0.7827.55 desktop browser suite passed.

## Packaged desktop

The macOS 27.2.1 arm64 DMG passed the native-picker-to-catalog workflow on WebKit 22625.2.8.11.9 with SQLite 3.54.1. The fixture contained 30 visible objects, a 53-column table, an FTS5 virtual table, generated columns and a composite primary key whose order differed from the table’s column order. The harness checked both pagers, declared types, hidden columns and exact whitespace in object, column and type names. It changed the schema from a second connection while the receipt was visible. Returning to the catalog withdrew the old columns and reloaded the five-column definition. Checks also covered a lock and retry, file replacement, an empty database, read-only file descriptors and byte preservation between external writes. The DMG was 18,249,241 bytes with SHA-256 `0a78b2e6569f3e93a1d6de9e8d537d20512008af1bed710d8b6bf55c8d8b46c8`. [macOS catalog](sqlite-catalog-macos.png)

On Debian 12.14 amd64, the harness installed the DEB with `dpkg` and launched the installed executable as an unprivileged user with networking disabled. WebKitGTK 2.50.6 exercised the native picker, both object and column pages, exact identifiers, hidden columns, an external schema change while the catalog was hidden, lock recovery, file replacement and an empty database. Read-only browsing preserved the fixture bytes. The package contained all 41 frozen frontend assets and the native catalog validation command. It measured 21,144,588 bytes with SHA-256 `211e30404a31b54246e5dff2087a54691386b50bd92b41068c56cf6eefd9ac47`. GTK exposed page contents and controls in this build. A subsequent accessibility change names the page ranges and schema-version status explicitly. [Installed Debian catalog](sqlite-catalog-linux.png)

The Windows x64 NSIS installer passed archive-integrity and AMD64 PE32+ GUI checks. Its executable matched the linked binary with the Tauri installer marker and contained all 37 frozen frontend asset names. The installer was 11,386,760 bytes with SHA-256 `d4c4d6a237431c0aa18044cef4f17e4b6dc1267e321af9a5c553c4622b95b52b`. Native installation and WebView interaction still require a Windows runner.

## Reproduction

Run the driver and IPC checks from the checkout root. For the opt-in project fixture case, generate the local SQLite fixture first as described in the development instructions. The packaged UI harness creates a separate disposable fixture and application state directory. [Package harness](../../scripts/sqlite_catalog_acceptance.py)

```sh
cargo test --locked -p datastratum-sqlite
cargo test --locked -p datastratum-sqlite generated_project_fixture_metadata -- --ignored
cargo test --locked -p datastratum-desktop sqlite_catalog_ipc_tests
python3 scripts/sqlite_catalog_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/sqlite_catalog_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```
