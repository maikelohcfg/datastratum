# PostgreSQL table designer revision 1

The desktop adds a nullable column to an existing standalone PostgreSQL heap table. The author can choose text, bigint, integer or boolean and optionally add a named UNIQUE constraint on that column. Explorer identifies the database, schema, table and connection revision. The author reviews the quoted SQL, the exclusive table lock and the cost of building the backing index before confirming the write. [Approved walkthrough](../design/postgres-table-designer-v1/review.md) · [Desktop instructions](../../apps/desktop/README.md)

Creating a new table was added later and is recorded separately. [Table creation](postgres-table-create.md)

## Execution and recovery

Rust generates the SQL from typed inputs and binds it to the original database, login, effective role, schema and table object identities. Apply consumes the review once. The writer acquires an exclusive table lock and rechecks the native baseline, including existing definitions, before it runs either statement. It examines the actual post-DDL catalog inside the transaction. The original writer and the before/after fingerprints let a different session verify later. A review expires after five minutes. An expired review returns to a fresh catalog read and another SQL review. Each open table keeps its own review. [Native driver](../../crates/postgres/src/designer.rs) · [Catalog projection](../../crates/postgres/src/designer/catalog.sql)

The private SQLite receipt records admission before execution and the expected catalog fingerprint before COMMIT. A second request for the same review reads the admitted receipt. Another desktop process can detect a stopped worker using its file lock. An interruption before commit intent is recorded as failed. An interruption after commit intent leaves the commit outcome unknown. A fresh session reports when the original writer is still active. Once it ends, verification checks the server, role and physical object before classifying the observed definition. After a PostgreSQL restart, verifying the earlier receipt requires matching positive cluster identifiers. If the role cannot establish that identity, the earlier write stays unresolved. A replacement table with a new object identity has its own history. An observed match preserves the original commit status. [Desktop execution](../../apps/desktop/src-tauri/src/workbench/snapshots/designer/execution.rs) · [Private receipt store](../../apps/desktop/src-tauri/src/workbench/snapshots/designer/journal.rs)

## Verification

The native regression uses a disposable PostgreSQL 16.16 database and TLS for ordinary catalog and data checks. It covers quoted names, schema-wide index name collisions, table privileges, PostgreSQL lock timeout 55P03, concurrent DDL and a replaced target. Independent queries checked both original rows and their generated values after the additive DDL. One loopback protocol test discarded the actual COMMIT acknowledgement. A new TLS login observed the expected definition. [Native assertions](../../crates/postgres/tests/designer.rs) · [Fixture](../../crates/postgres/tests/designer_fixture.py)

The focused browser regression ran in Chrome 158.0.8127.107 on macOS arm64 at seven sizes from 360×640 to 1440×900. It used simulated native replies to exercise review, keyboard focus, cancellation, delayed replies and receipt recovery. [Workbench regression](../../apps/desktop/tests/table-designer-browser.mjs)

The restart regression interrupted real COMMIT replies for two roles before restarting the disposable PostgreSQL server. The role with matching cluster identification verified the expected definition. The role without that evidence could not verify its earlier write. The driver also prevented a reader from receiving the name of an inaccessible table through an inbound foreign-key trigger. The local journal regression opened two independent connections to the same receipt store, rejected competing admissions, recovered a lost writer and isolated a newly created table under the same name. [PostgreSQL regression](../../crates/postgres/tests/designer.rs) · [Receipt regression](../../apps/desktop/src-tauri/src/workbench/snapshots/designer/journal/tests.rs)

A saved-profile Tauri test opened two live table reviews at once, rejected forged connection fields and a review ID presented for the wrong table, and returned the original receipt on duplicate Apply. A new Explorer session reopened the saved profile and verified both results. Independent PostgreSQL logs counted one ALTER per table. [Saved-profile IPC test](../../apps/desktop/src-tauri/src/workbench/snapshots/tests/designer_saved_profile.rs) · [TLS and server-log fixture](../../scripts/postgres_table_designer_profile.py)

## Packaged desktop

The local qualification revision is `07508f0`, tree `f2e0c1072157c06a64061adcfeb1e834b257faa4`. The complete workbench browser suite passed in Chromium 149.0.7827.55 on macOS arm64. The serial Rust workspace run passed 305 tests and skipped 131 opt-in cases. The live driver and installed checks ran separately. Strict workspace Clippy, formatting and the generated TypeScript contract check passed.

| Package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS arm64 DMG | 55,934,355 | `845cc625b3eab3bce6116ab0bb85eca5237f401f5877ed9f1268a9dedbe8c173` |
| Debian AMD64 DEB | 46,969,270 | `df1f408aff3d7dbf6c5584a8981491da7b5ff3a3a46a12a4f29cf23b785f81e8` |
| Windows x64 NSIS | 22,290,649 | `5421277cf8b30d9c0b3d806256fbeac6215eb5b5b0fa598e412ce9ca471ea25c` |

The mounted macOS 27.2.1 arm64 application connected to the disposable PostgreSQL 16.16 database. Independent reads confirmed the baseline before confirmation and again after Cancel. The installed app then committed the reviewed column and UNIQUE constraint, preserved both old rows and their generated values, and verified the post-DDL fingerprint on a fresh connection. [Mounted macOS result](postgres-table-designer-macos.png) · [Installed walkthrough](../../scripts/postgres_table_designer_acceptance.py)

On the mounted Mac app, the fixture held PostgreSQL at its synchronous-replication commit wait and closed the desktop process before the acknowledgement arrived. Reopening the same table recovered the original uncertain receipt. A fresh session observed the reviewed shape, and the server log counted exactly one execution of each reviewed statement. [Recovered macOS receipt](postgres-table-designer-macos-recovery.png) · [Recovery walkthrough](../../scripts/postgres_table_designer_recovery.py)

The Debian 12.14 AMD64 package ran with WebKitGTK 2.50.6 under emulation on the arm64 host. Its 610 staged source files matched the frozen revision. All 78 embedded frontend payloads matched the verified ELF. The normal walkthrough checked the exact SQL and catalog before approval, cancellation, the committed column and backing index, the two original rows and fresh verification. The separate recovery walkthrough closed the installed app during PostgreSQL's commit wait, recovered one uncertain receipt, observed the expected catalog and counted one execution of each DDL statement in the database log. [Installed Debian result](postgres-table-designer-debian.png) · [Recovered Debian receipt](postgres-table-designer-debian-recovery.png)

Windows x64 qualification covered the cross-built installer, its GUI executable, all six table-designer commands and capabilities and all 78 embedded frontend payloads. Native Windows installation and execution remain unverified.
