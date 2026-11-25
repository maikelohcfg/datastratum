# PostgreSQL query builder

The approved desktop query builder opens from a PostgreSQL Data tab. Rust compiles the query against the catalog captured for that tab and login. It supports INNER or LEFT joins through one outgoing, enforced foreign key, including every pair of columns in a composite key. Users can project and rename fields, combine typed filters with AND, group ordinary output fields, aggregate, sort by output position and set a limit of 1–1,000 rows. [Approved revision 1](../design/query-builder-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#build-a-postgresql-query) · [Native design](../adr/0004-native-results.md#postgresql-query-builder)

## Database conformance

Local verification uses macOS 27.2.1 arm64 and the disposable PostgreSQL 16.16 development fixture. The paid-orders query joins customers, filters on status, counts orders and sums exact numeric totals. Generated SQL and an independently written SELECT returned matching rows and PostgreSQL result types. Cases also cover LEFT joins with missing references, composite key order, empty grouped results, quoted identifiers, significant text whitespace and literals containing quotes, line breaks and backslashes under both PostgreSQL string settings. Revalidation detects changed source identities, replaced view definitions and revoked column grants on the joined target. [PostgreSQL fixture cases](../../crates/postgres/tests/query_builder.rs)

All nine driver conformance cases passed. The type comparison used real PostgreSQL view metadata for 25 projected field types and 87 aggregate expressions. Other cases verified that validating a foreign key makes it eligible, disabling its enforcement removes it, and reenabling it restores the join. A separate login as the fixture reader verified the seeded query under its own read-only transaction defaults.

Reload coverage revokes a source column grant, checks that a previous capture fails revalidation and confirms the refreshed catalog omits the column. A replaced relation or rewritten view and a request to reload from another physical session are rejected.

## Desktop native handoff

The native workbench test opens the fixture as `ds_reader`, selects `public.orders` and captures its relationship to `public.customers`. A second Data tab cannot consume the first tab's catalog. Two concurrent deliveries of one handoff request return the same editor. Changed inputs and released requests are rejected. A release can arrive before its open. The activity journal records zero SQL operations through preview and handoff.

After four newer catalog captures and closure of the source Data tab, a replay recovers the original SQL and editor. The workbench acknowledges delivery, edits the draft, explicitly runs it in the regular editor and compares all 100 customer groups with independently written SQL. The preview preserves the PostgreSQL types for customer ID, customer name, order count and paid total. A delayed request release leaves an adopted editor’s transaction open until explicit rollback. [Desktop fixture test](../../apps/desktop/src-tauri/src/workbench/builder_tests.rs)

A separate reader test interrupts the local audit checkpoint after a provisional editor closes. The release reports the cleanup warning, frees the native slot and returns the same receipt on retry. A late open or adoption for that request is rejected. A unit test also verifies that a genuinely unconfirmed close retains its editor ID for retry. [Native release state](../../apps/desktop/src-tauri/src/workbench/builder.rs)

Run the native checks from the repository root with the small development fixtures running.

```sh
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-postgres --features fixtures --test query_builder -- --ignored --test-threads=1
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-desktop --features fixtures --bin datastratum-desktop workbench::builder_tests -- --ignored
```

## Desktop workflows

On macOS 27.2.1 arm64 the packaged workbench connected over verified TLS as a read-only PostgreSQL 16.16 login. The test opened `public.orders` from Explorer, joined customers, projected four outputs, filtered to paid orders and sorted by total and customer ID. It opened the SQL in Monaco, edited it and chose **Run all**. PostgreSQL returned exact totals of 28.52 and 9.90. Opening the same builder again produced a second, unrun editor containing the original SQL. The first editor kept its edit. The private activity journal recorded one completed SQL statement across both drafts. [Packaged window](query-builder-macos.png) · [macOS acceptance driver](../../scripts/macos-sql-ui.m)

The Debian 12 amd64 package opened the builder from a live Data tab in WebKitGTK. Its editable SQL copy started with empty results. After an edit and **Run all**, the grid displayed the fixture value 74041. The journal showed one statement on that editor and six on the ordinary SQL editor exercised earlier in the same test. PostgreSQL confirmed six TLS 1.3 connections for the session-only workflow. [Linux package and reproduction](../../infrastructure/linux-smoke/README.md)

The complete React workbench browser suite passed in Chromium 149 on macOS arm64. Ten builder scenarios also passed in Chrome 158 with a controlled native bridge. They exercise typed composition, keyboard navigation at 760 × 500, independent drafts, a revoked column, changing targets while opening, delayed adoption, an unanswered open and cleanup after a sustained bridge outage. The package test above uses the native Tauri bridge and PostgreSQL. [Browser scenarios](../../apps/desktop/scripts/query-builder-browser.mjs)

To repeat the package check on macOS, pass the executable inside the app or mounted disk image.

```sh
python3 scripts/check-postgres-tls.py --desktop target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop --mac-builder-ui
```

## Local packages

The following development packages contain the implementation in `0c52414`. The macOS test ran the executable from a read-only mount of the disk image and confirmed that it matched the app bundle byte-for-byte. The Debian package booted the bundled workbench on Debian 12 amd64 with WebKitGTK 2.50.6. The Windows application cross-compiled on macOS as a PE32+ x86-64 GUI executable and was packaged with NSIS. Native Windows installation and WebView2 verification remain open.

| Package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS Apple Silicon DMG | 9,993,009 | `095ff113eff4f1ede488a244c710198bb1aa84348feda53abcc36cfcd44d21b1` |
| Debian amd64 DEB | 12,159,286 | `a585a45d8016161ef87fa4600be40db7ea00973b0e6d09a66d9e69c07af09abe` |
| Windows x64 NSIS | 6,353,293 | `1275bda288ad3d7fab510bc1dbc5d2958ca533e4578978f5003bee7e26d8d092` |
