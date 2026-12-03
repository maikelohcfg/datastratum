# PostgreSQL table creation

The table designer can create a new ordinary PostgreSQL table. From **New table…** in Explorer or the command palette, the author names the table, defines up to 64 columns and reviews the exact `CREATE TABLE` statement before confirming the write. Each column takes one of 18 native types, an optional length or precision and scale, a required flag, a typed default and, for whole-number columns, an identity. Columns can form the primary key, and a column can carry its own UNIQUE constraint. The table can have a comment. [Desktop instructions](../../apps/desktop/README.md#create-a-postgresql-table)

The screen follows the established table designer and the Cobalt workbench. It has had no separate design review and no review by anyone other than its author.

## Execution and recovery

Rust assembles and quotes every statement from typed inputs. Default values are parsed for their column type and written as typed literals; free SQL expressions are not accepted, and the only functions offered are `now()`, `CURRENT_DATE` and `gen_random_uuid()`. A default that the declared length, precision or scale could never store is refused before review, because PostgreSQL would accept the table and then fail every insert that used it. [Statement generation](../../crates/postgres/src/designer/create.rs)

A creation has no table to lock, so the review is bound to the server, database, schema, login and effective role, and to proof that the name is free. The effective role needs `CREATE` on the schema. A database with an enabled event trigger is refused, because the trigger could change what the statement does. Apply runs in one transaction on the dedicated writer that produced the review. It checks again that the name and every key name are free, runs the reviewed statements, and then reads the catalog inside the transaction: the columns, their types, nullability, defaults and identities, the keys and their backing indexes, and the comment must match the review exactly, with no trigger, rule, policy or extra object attached. Only then does it record the new table's fingerprint and commit. [Native driver](../../crates/postgres/src/designer.rs) · [Catalog checks](../../crates/postgres/src/designer/catalog.rs)

The receipt store, the five-minute review expiry and the unknown-outcome handling are the ones the designer already used. After a lost acknowledgement, a fresh session reports one of three results: the name is still free, so nothing was created; the table exists with the recorded fingerprint and the reviewed shape; or a different table has the name. A creation is never retried automatically. Creation receipts are kept apart from the receipts of any existing table with the same name. [Desktop commands](../../apps/desktop/src-tauri/src/workbench/snapshots/designer.rs)

## Verification

All runs were on macOS 27.2.1 arm64 on December 3, 2026.

The native regression used a disposable PostgreSQL 16.16 server in Docker 29.9.2 over verified TLS. It created a table using every offered type, a two-column primary key, a named UNIQUE constraint, an identity column and a comment, then inserted a default row from a second session and compared the stored values. It also covered a role without `CREATE` on the schema, the `pg_catalog` schema, an occupied table name (SQLSTATE 42P07), an occupied key name, a second Apply of the same review, a table created by another session between review and Apply, approval withdrawn before the first statement and after `CREATE TABLE` had run, and a `COMMIT` reply discarded by a loopback proxy. In each failure the name stayed free or the outside table stayed untouched. [Native assertions](../../crates/postgres/tests/designer.rs) · [Fixture](../../crates/postgres/tests/designer_fixture.py)

Seven unit tests cover type rendering, identifier quoting, default parsing and the refusals that need no server.

A saved-profile Tauri test drove the real desktop commands against the same PostgreSQL version. It refused to open a creation on an existing table, reviewed and created a table, refused the creation review when presented for a different table, and returned the original receipt on a duplicate Apply. A new session of the same profile recovered the receipt by name and verified the expected shape, and the created table then opened in the ordinary designer with no inherited receipt. The PostgreSQL log held one `CREATE TABLE` for the table, and an independent insert stored the reviewed default and comment. [Saved-profile IPC test](../../apps/desktop/src-tauri/src/workbench/snapshots/tests/designer_saved_profile.rs) · [TLS and server-log fixture](../../scripts/postgres_table_designer_profile.py)

The browser regression ran in Chromium 149.0.7827.55 with simulated native replies. It checks the draft sent to the native commands field by field, renaming with the columns kept, the confirmation dialog, an occupied name, an unknown outcome recovered after reload, each verification result, hand-over to the ordinary designer with an Explorer refresh, and seven widths from 360×640 to 1440×900. [Workbench regression](../../apps/desktop/tests/table-create-browser.mjs)

## Not covered

- No packaged application was built or installed for this change. Linux and Windows were not exercised.
- PostgreSQL 16.16 is the only server version exercised.
- The screen offers single-column UNIQUE constraints and generated key names. The native layer also accepts composite and named keys, which only its tests exercise.
- Foreign keys, CHECK constraints, secondary indexes, partitioning, generated columns, and renaming or dropping tables and columns are not offered.
- Adding a column to an existing table still offers the original four types in the desktop, although the native layer now accepts every type and a typed default there too.
