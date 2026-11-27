# MySQL and MariaDB database catalog

A saved connection opens its verified receipt. **Browse objects** lists visible base tables and views in the connected database. Selecting an object reads its column structure on that same native session. The database family, profile revision, session and database stay attached to each reply. [Desktop guide](../../apps/desktop/README.md#browse-the-mysql-or-mariadb-database-catalog) · [Approved visual concept](../design/mysql-mariadb-catalog-v1/review.md)

## Native reads

On macOS arm64, the native catalog suite passed on MySQL 8.0.46 and 8.4.13 and MariaDB 10.11.19 and 11.4.8. Digest-pinned, project-owned fixtures supplied a 27-object schema, a 53-column table, a view, names differing only by case, an identifier containing a backtick and Unicode, and a same-named table in a second database. Tests checked byte-exact names and types, reversed composite primary-key order and column-level grants. [Fixture definitions](../../scripts/fixtures/mysql_catalog.py) · [Driver suite](../../scripts/check-mysql-catalog-native.py)

Each page uses a fixed prepared metadata query. The two independent keyset cursors are ordered by binary object name and numeric column ordinal. The driver requests one lookahead row beyond each page. A native type longer than 4 KiB produces a visible limit error on the page containing it. A 256 KiB decoded-row budget and a ten-second deadline bound a native read. A paused endpoint exercised the deadline, and a separately killed socket exercised connection loss. Both retired the old session.

The driver reads primary-key membership from the visible constraint columns and corroborates its ordered membership with the unique primary index. A SELECT-only MariaDB account could see the named key columns while the constraint-list view returned no rows. A more restricted column-only account saw fewer columns and could lack key evidence. The UI shows the key observations available to the connected account. An empty list describes its current visibility.

## Desktop session and activity

On MySQL 8.4.13 and MariaDB 11.4.8, a Tauri IPC test denied catalog commands from a secondary WebView. The main WebView rejected the wrong profile, revision, database or session before sending SQL. Column reads required the current object-page handle and an exact listed name. Previous page handles and a disappeared object could no longer supply columns.

A fixture observer counted the catalog statements and reader connections. A lost socket retired the session. On its replacement, an encrypted reply was held while an independent registry saved a new profile revision. Releasing the reply returned a revised-profile diagnostic and withdrew the result. The local journal linked each admitted read to the owning session and profile revision. [IPC and delayed-reply test](../../scripts/check-mysql-catalog-desktop.py)

## Desktop builds and regression checks

The default Rust workspace suite passed 168 tests and listed 87 opt-in cases. The live fixture and IPC suites above ran separately. Workspace Clippy with all features and targets, Rust formatting, generated TypeScript contract checks, TypeScript compilation and the frontend build passed.

Chrome 158.0.8127.88 exercised the catalog for both families at seven window sizes from 360×640 to 1440×900. It checked the exact object sent when two names differ only by an internal space, the corresponding column labels, delayed replies, changes of source and native error codes. The complete desktop browser suite passed on Chromium 149.0.7827.55. Returning to the receipt preserves the current page. Only the displayed object and column pages and up to 4,096 earlier cursor positions per list are kept in memory. [Browser interaction cases](../../apps/desktop/tests/mysql-catalog-browser.mjs)

On macOS 27.2.1 arm64 with WebKit 22625.2.8.11.9, MySQL 8.4.13 and MariaDB 11.4.8 passed from the mounted, read-only DMG. Each run created the saved profile, imported its CA, restarted the app after moving the source certificate and connected through the native credential prompt. The server recorded no catalog reads until **Browse objects**. It then observed exactly 14 metadata reads on one session, including two expected failures for an oversized definition and a disappeared object. The desktop journal matched those reads, SQL history stayed empty, and disconnect released the lease and closed the server session. WebKit exposed separate controls for `fixture tag` and `fixture  tag`. Opening the latter preserved the two spaces in the selected name, column and enum definition. The native accessibility tree exposed the count and page of both pagers throughout navigation. The image was 17,506,362 bytes with SHA-256 `aeef23f9e6d946ed9880dacb737f8bfd4170385bb1351093d726f7297584c35e`. [MySQL on macOS](mysql-catalog-macos.png) · [MariaDB on macOS](mariadb-catalog-macos.png)

Debian 12.14 amd64 under emulation passed the same two live workflows using WebKitGTK 2.50.6 and GNOME Keyring 42.1. Both runs used the restarted app’s saved CA and device credential. Each produced the same 14 metadata reads, terminal journal outcomes and session cleanup. An earlier build painted the page label without exposing it in the GTK accessibility tree. The final release gives each pager an explicit accessible name. QA located each group by its exact count and page, activated its Previous or Next button and independently counted the returned object buttons or native table rows. They observed 25 then 2 objects and 50 then 3 columns, and distinguished the two quoted identifiers through their accessible names. All 327 build inputs matched local catalog revision `4c7f95e`, and the AMD64 ELF contained all 26 frozen frontend assets. The DEB was 20,267,784 bytes with SHA-256 `555930c3f63d3d4c47517a6c3d44d222a5bae9655aa20705ae129bc0b03c722d`. [MySQL on Debian](mysql-catalog-linux.png) · [MariaDB on Debian](mariadb-catalog-linux.png)

The cross-built Windows x64 installer passed NSIS archive and PE32+ GUI checks. Its extracted application matched the linked binary with Tauri’s installer marker and contained all 26 frozen JavaScript and CSS assets. The installer was 10,904,337 bytes with SHA-256 `1fad233447aeec7b7f68ee9f9ebce2ab70a4bff050f463592ebd73b8b4a8a428`. Native installation and WebView interaction still need a Windows runner.

## Reproduction

Run from the checkout root with Docker available. The native runner defaults to all four supported fixture lines.

```sh
python3 scripts/check-mysql-catalog-native.py
python3 scripts/check-mysql-catalog-desktop.py
python3 scripts/mysql_catalog_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg --engine mysql
python3 scripts/mysql_catalog_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg --engine mariadb
python3 scripts/mysql_catalog_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine mysql
python3 scripts/mysql_catalog_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine mariadb
```
