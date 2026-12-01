# PostgreSQL backup and restore

The desktop workflow starts from a saved PostgreSQL database in Explorer. It creates a local PostgreSQL custom archive, records the original source baseline and restores the archive into an explicitly selected, separate, empty database. Completed local archives can be selected from a recovery database when the source is offline. [Approved design](../design/postgres-backup-restore-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#back-up-and-restore-a-postgresql-database)

## Utilities, archive and target

Install matching native `pg_dump` and `pg_restore` tools. To point DataStratum at a particular installation, set `DATASTRATUM_POSTGRES_BIN` to the absolute directory containing both binaries before launching the app. The desktop identifies their versions and paths. This revision checks matching database and utility major versions. PostgreSQL documents compatibility limits when restoring a dump produced by newer utilities to an older target. [PostgreSQL dump compatibility](https://www.postgresql.org/docs/16/app-pgdump.html#PG-DUMP-NOTES)

Backup holds a read-only repeatable-read snapshot while collecting verification evidence and passing that snapshot to `pg_dump`. The archive preserves the contents in PostgreSQL custom format. Ownership, grants, tablespace placement, publications and subscriptions are excluded. Rust decodes the archive in full before publishing it at the selected unused name. The saved receipt binds its bytes and the original verification baseline. [Native archive handling](../../crates/postgres/src/backup/utility.rs)

Restore rechecks the recorded archive, database identity and target role. Identifying the PostgreSQL cluster requires permission to execute `pg_catalog.pg_control_system()`. The restore role needs permission to create the archived objects. `pg_restore` decodes the checked archive and DataStratum applies it in one transaction on the authenticated target connection. The app records decoder exit and PostgreSQL commit acknowledgement separately. A fresh read compares the target against the archive's saved baseline even if the original source has changed. [Native transaction](../../crates/postgres/src/backup.rs) · [Catalog and data checks](../../crates/postgres/src/backup/catalog.rs)

## Coverage and limits

The first revision supports up to 1 GiB of compressed custom archive and 64 MiB of decoded SQL. Both creation and restore check the same decoder and permitted statements. Choose a development or staging destination. The app checks for user objects across schemas and verifies the physical database identity even when two profiles use different names for the same database.

The manifest covers up to 256 ordinary tables, 256 columns per table and 128 deterministic sample rows per table, within 4 MiB and 16,000 entries. Verification compares native definitions, annotations, counts and sampled column values. Expand a table's sample in the receipt to see its keys and the number of sampled rows out of the total. Tables without primary keys use deterministic row ordinals. A changed value outside a sample can escape detection. Unchecked object categories are identified in the receipt. Sequences retain their archived positions, but PostgreSQL sequence counters can move independently of the read snapshot.

## Native verification

On macOS arm64, the driver and Tauri command fixtures used PostgreSQL 16.16 over TLS with native 16.16 utilities. An independent stock `pg_restore` restored the published archive. The driver compared quoted identifiers, exact numerics, UTF-8, NULL and empty values, binary data and UTC microseconds. The independent check also inspected the restored view contents and sequence position. An altered column comment produced a discrepancy while row values held steady. A source containing only an excluded publication correctly restored as an empty database. [Driver fixture](../../crates/postgres/tests/backup_restore_fixture.py) · [Native assertions](../../crates/postgres/tests/backup_restore.rs)

A relay dropped the reply to a real PostgreSQL COMMIT. The recovery session found the archived data and retained the unknown original outcome. The command fixture checked wrong approvals, replay, same-source and occupied-target rejection, a truncated file and recovery through a saved target after the source went offline. Two application instances exercised the per-job lease and target reservation. [Desktop fixture](../../apps/desktop/src-tauri/tests/postgres_backup_restore.py) · [Journal and command assertions](../../apps/desktop/src-tauri/src/backup_commands/tests.rs)

With an independent client holding an exclusive lock on a source table, Explorer returned PostgreSQL SQLSTATE `55P03` within its test's 12-second deadline. After release, the same Explorer session completed backup, restore and fresh verification. Chrome 158.0.8127.89 exercised the renderer at seven viewport sizes using a fixture bridge, including native-dialog cancellation feedback, explicit approval, per-table sampled keys, recovery through a different profile and partial coverage. The full desktop browser suite passed on Chromium 149.0.7827.55. [Renderer regression](../../apps/desktop/tests/postgres-backup-browser.mjs)

On the final source, the serial Rust workspace suite passed 297 tests with 127 fixture-dependent or ignored tests. The PostgreSQL driver and Tauri backup fixtures were run explicitly. A concurrent run missed the timing window in an existing DuckDB cancellation test. That test passed in isolation and in the serial suite. Rust formatting, strict workspace Clippy and the generated TypeScript contract check passed.

## Desktop packages

The local qualification packages use product revision `7f3f751` with tree `70c602829254e076c156f6a7f0297a96dec5eeee`.

On macOS 27.2.1 arm64, the mounted DMG launched, connected to PostgreSQL 16.16 and opened **Back up database…** from Explorer. The app identified the temporary source and directed the user to its saved profile. The mounted executable contained all eight commands, their capabilities and 71 production frontend assets. The DMG measured 55,481,271 bytes with SHA-256 `9d1a8ab2e4500fcf8ef13a37736f6b032ccc350fbd21eeb9dc8208b8fbfbce01`. [Mounted workbench](postgres-backup-macos.png)

The cross-built Windows x64 NSIS installer contained the AMD64 GUI executable, eight backup command permissions, the DuckDB runtime and notices and all 71 production asset payloads. The installer measured 21,947,570 bytes with SHA-256 `0e5e634e0a8c909b077c4d9ce89c0fb9d3ab2f08c60c723b83d79721073cddb9`. Native Windows installation and execution remain unverified.

The Debian AMD64 build ran under emulation on the arm64 host. Verification compared all 573 build inputs with the Git revision, checked the installed ELF's eight commands and permissions and matched all 71 embedded frontend assets. The DEB measured 46,505,802 bytes with SHA-256 `a81eb359775e56aa64da56c03a65231007807693c910a9eef5e8768e9ebc2a0a`. An earlier installed run exposed libpq's refusal to use an anonymous Linux password file created with permissions inherited from the process umask. The final code sets the open file to `0600` before writing any credential or archive bytes. [Unix utility handling](../../crates/postgres/src/backup/utility.rs)

Three disposable Debian installations ran WebKitGTK 2.50.6 and PostgreSQL 16.16 over TLS under normal user settings. Each saved separate backup and restore profiles, entered credentials in native dialogs and chose an unused file in the GTK save panel. An independent stock `pg_restore` loaded the resulting archive into a third database. The fixture then edited the source before asking DataStratum to restore into the reviewed destination. [Installed walkthrough](../../scripts/postgres_backup_acceptance.py)

| Installed scenario | Observation |
|---|---|
| [Successful restore](postgres-backup-linux.png) | A fresh connection matched both table definitions, seven columns, three constraints, three indexes and all seven archived rows. The restore role owned both tables. |
| [Changed invoice](postgres-backup-drift-linux.png) | After restore, the fixture changed invoice 102 from `-0.00000001` to `0.00000000`. The verification receipt recorded a discrepancy while the table and row counts still matched. |
| [App exited during COMMIT](postgres-backup-unknown-linux.png) | PostgreSQL held the writer at COMMIT while the app exited. After that writer ended, the fixture disabled new source connections. From the recovery profile alone, the restarted app observed the archived contents. Its journal retained exactly one restore and the original unknown outcome. |

## Reproduction

Set `DATASTRATUM_POSTGRES_BIN` to a matching pair of local tools before running the native fixtures. The Debian walkthrough also takes a Linux AMD64 PostgreSQL installation prefix containing `bin/pg_dump`, `bin/pg_restore` and their runtime dependencies. All fixtures create private databases and remove them after the run.

```sh
python3 crates/postgres/tests/backup_restore_fixture.py
python3 apps/desktop/src-tauri/tests/postgres_backup_restore.py
python3 scripts/postgres_backup_acceptance.py "$DEB" "$PG16_LINUX_PREFIX" --scenario success
python3 scripts/postgres_backup_acceptance.py "$DEB" "$PG16_LINUX_PREFIX" --scenario drift
python3 scripts/postgres_backup_acceptance.py "$DEB" "$PG16_LINUX_PREFIX" --scenario interrupted
python3 scripts/macos_postgres_backup_entry.py "$DMG"
```

