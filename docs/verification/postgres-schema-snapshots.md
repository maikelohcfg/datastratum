# PostgreSQL schema snapshots

From Explorer, select the current PostgreSQL schema or use **Browse schemas** to select another schema, then choose **Capture snapshot…**. The confirmation identifies the connection, database and schema. The inspector opens the saved observation and pages through native columns, primary and foreign keys, and indexes. **Capture again…** creates another observation. Selecting a previous capture reads its saved definitions. [Approved design](../design/postgres-schema-snapshot-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#capture-a-postgresql-schema)

## Captured content

Format 1 covers the ordinary, non-partitioned tables visible to the login in the selected schema. Column order, exact names, native type modifiers, nullability, defaults and native key and index definitions participate in the content fingerprint. The driver orders tables and named definitions deterministically. Database object IDs, local receipt IDs, connection labels and capture times stay outside the content hash. A newly captured but unchanged schema can therefore have a new receipt with the same fingerprint. [Native capture](../../crates/postgres/src/snapshot.rs) · [Canonical representation](../../crates/postgres/src/snapshot/canonical.rs)

A role needs schema USAGE and table SELECT for a table to appear. If the role can see a foreign key on the source table but cannot inspect its target, the inspector marks the native definition unavailable. A limited capture describes only its observed definitions. Missing USAGE, connection loss, a cancelled read or a metadata limit prevents publication. The capture budget is 500 tables, 10,000 definition entries and 8 MiB of serialized metadata. [Catalog reads](../../crates/postgres/src/snapshot/catalog.rs) · [Desktop contracts](../../crates/core/src/snapshot.rs)

The host checks capture-specific catalog permissions on the live Explorer session at the time of the request. It then compares the database, login and endpoint with the separate capture connection. A login that cannot read PostgreSQL’s origin metadata can still connect and browse its tables. Each capture commits its receipt, table records and paged definitions together in private local SQLite storage. The original receipt remains readable after restart. [Desktop capture](../../apps/desktop/src-tauri/src/workbench/snapshots.rs) · [Local publication](../../apps/desktop/src-tauri/src/workbench/snapshots/store.rs) · [Architecture decision](../adr/0015-schema-verification.md)

## Verification

On product revision `e8de9ed`, the serial Rust workspace run passed 279 tests and skipped 118 opt-in cases. Formatting, strict workspace Clippy and the generated TypeScript contract check passed. A parallel run saw timing-dependent failures in pre-existing DuckDB cancellation and import recovery tests. Both passed in the serial workspace run.

Eleven integration tests passed against PostgreSQL 16.16. Independent serialization of native catalog reads reproduced the approved baseline, changed and restricted fingerprints. A recreated table or domain with the same observed definitions kept its fingerprint. Changing an inherited domain constraint changed the fingerprint and the column’s reported nullability. The tests also exercised paging across accessible schemas, hidden cross-schema foreign keys, cancellation, competing DDL and exact count and size limits. [PostgreSQL integration tests](../../crates/postgres/tests/schema_snapshot.rs)

Two desktop host tests exercised real capture commands and private storage. They covered selecting a non-default schema, retaining earlier definitions across a change, cancelling a read, recovering after restart, concurrent saves and rolling back an interrupted save. [Host tests](../../apps/desktop/src-tauri/src/workbench/snapshots/tests.rs)

The complete browser suite passed on macOS arm64 with Chromium 149.0.7827.55. Focused snapshot checks also passed in Chrome 158.0.8127.88 at seven viewport sizes. They exercised the schema picker, confirmation, capture history, read errors, pagination and reopening saved evidence from a disconnected workbench. [Browser tests](../../apps/desktop/tests/schema-snapshot-browser.mjs)

The final packages use product revision `99b6b3c`, which exposes the restricted foreign-key message as a paragraph in the platform accessibility tree.

The app launched from a read-only DMG on macOS 27.2.1 arm64 with WebKit 22625.2.8.11.9. The 58-action walkthrough connected with restricted catalog privileges, captured a non-default schema after the grant, repeated it unchanged, observed a changed default, and captured a restricted view with a hidden foreign key. After a disconnected restart, the verifier matched all four saved captures to independent catalog reads. Both denied attempts left the history intact. The DMG contained seven snapshot commands and permissions and all 57 web assets. It measured 53,904,200 bytes with SHA-256 `8ec133e7a80228646b901a744bba62ef2973fdff758d6c9a367aa1b8d5caf669`. [Packaged macOS snapshot inspector](postgres-schema-snapshot-macos.png)

An unprivileged account completed the same 58 actions from the installed DEB on emulated Debian 12.14 amd64 with WebKitGTK 2.50.6. GTK’s AT-SPI accessibility API exposed the unavailable foreign-key message. The inaccessible target was absent from both the accessible definition and the selected page text. Independent checks matched every column, key and index in all four saved captures, checked private storage permissions and reopened the inspector offline. Package inspection verified 504 build inputs and all 57 embedded web assets. The DEB measured 44,760,234 bytes with SHA-256 `39928ec1f4de8840a081afb94d411c53bf6a8025e51b08e854af124425761387`. [Installed Debian snapshot inspector](postgres-schema-snapshot-linux.png)

The locally cross-built Windows x64 NSIS installer contains the linked PE32+ GUI executable, its DuckDB runtime and notices, all seven snapshot commands and permissions, and all 57 production web assets. The installer measured 20,885,690 bytes with SHA-256 `82d1edc9911bfc8388b41a95580bd2637a190f1934e6d3fcc0373f53ad0177d2`. Native Windows installation and interaction remain unverified.

## Reproduction

The package walkthrough uses a disposable PostgreSQL TLS server and a login with read-only transactions. A separate fixture owner grants read access to the origin catalog, changes a default and revokes grants between captures. The application login starts in a different default schema. The walkthrough opens the packaged app again while disconnected, then checks every persisted column, key and index against independent PostgreSQL catalog reads. The versioned fixture includes a quoted composite foreign key and a descending index. [Package walkthrough](../../scripts/postgres_snapshot_acceptance.py) · [Independent database reference](../design/postgres-schema-snapshot-v1/fixture_probe.py)

```sh
python3 scripts/postgres_snapshot_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/postgres_snapshot_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
pnpm desktop:test
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked --offline -p datastratum-postgres --features fixtures --test schema_snapshot -- --include-ignored
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked --offline -p datastratum-desktop --features fixtures workbench::snapshots::tests -- --include-ignored
```
