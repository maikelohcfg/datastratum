# PostgreSQL table creation

The table designer can create a new ordinary PostgreSQL table. From **New table…** in Explorer or the command palette, the author names the table, defines up to 64 columns and reviews the exact `CREATE TABLE` statement before confirming the write. Each column takes one of 18 native types, an optional length or precision and scale, a required flag, a typed default and, for whole-number columns, an identity. Columns can form the primary key, and a column can carry its own UNIQUE constraint. The table can have a comment. [Desktop instructions](../../apps/desktop/README.md#create-a-postgresql-table)

The screen follows the established table designer and the Cobalt workbench. It has had no separate design review. A session that did not write the change reviewed the execution and recovery path on December 3, 2026, and its findings are addressed below. [Review](#independent-review)

## Execution and recovery

Rust assembles and quotes every statement from typed inputs. Default values are parsed for their column type and written as typed literals; free SQL expressions are not accepted, and the only functions offered are `now()`, `CURRENT_DATE` and `gen_random_uuid()`. A default that the declared length, precision or scale could never store is refused before review, because PostgreSQL would accept the table and then fail every insert that used it. So are values PostgreSQL would refuse only when the statement runs: a date the calendar does not have, a number that overflows or underflows `real` or `double precision`, and `jsonb` text holding `\u0000`. A `timestamp with time zone` default must end in `Z` or an offset. The writer's session runs in UTC, so a value without one would be stored as a UTC instant the author never typed. A key cannot include a `json` column or take the name of an identity column's sequence, and the default values of one table can hold 65,536 bytes together. [Statement generation](../../crates/postgres/src/designer/create.rs)

A creation has no table to lock, so the review is bound to the server, database, schema, login and effective role, to proof that the name is free, and to the default privileges PostgreSQL would apply to a table this role creates in this schema. The review lists those privileges, and a change to them before Apply makes the review stale. The effective role needs `CREATE` on the schema. A database with an enabled event trigger is refused, because the trigger could change what the statement does. Apply runs in one transaction on the dedicated writer that produced the review. It checks again that the name and every key name are free, runs the reviewed statements, and then reads the catalog inside the transaction. The columns, their types, nullability and identities, the keys and their backing indexes, and the comment must match the review exactly. A default must exist exactly where one was reviewed. The reviewing role must own the table, with no trigger, rule, policy, extended statistics or security label attached, and no privileges granted unless the review listed default privileges. Only then does it record the new table's object identifier and fingerprint and commit. The fingerprint holds the default expressions and the granted privileges. They are not compared with the review text, so the proof for them is that event triggers are refused and that the fingerprint read at verification equals the one recorded before commit. [Native driver](../../crates/postgres/src/designer.rs) · [Catalog checks](../../crates/postgres/src/designer/catalog.rs)

The receipt store, the five-minute review expiry and the unknown-outcome handling are the ones the designer already used. A fresh session follows the created table by its object identifier, not by its name alone. It reports one of these results:

- The table is under the reviewed name with the recorded fingerprint and the reviewed shape.
- The table is there but has changed.
- The table now has another name or schema. The receipt names where it is.
- Something else holds the name. It is neither locked nor read.
- No table has the name and the created table does not exist.

The last result proves that nothing was committed only when `COMMIT` was never sent. After a lost acknowledgement it is reported as unproven: PostgreSQL either did not commit the creation, or the table was dropped afterwards. After an acknowledged commit it is reported as a table that was created and has since been dropped. A creation is never retried automatically. Creation receipts are kept apart from the receipts of any existing table, and each is scoped to its own table name, so an unsettled creation holds back only another creation of that name. [Desktop commands](../../apps/desktop/src-tauri/src/workbench/snapshots/designer.rs)

## Verification

All runs were on macOS 27.2.1 arm64 on December 3, 2026.

The native regression used a disposable PostgreSQL 16.16 server in Docker 29.9.2 over verified TLS. It created a table using every offered type, a two-column primary key, a named UNIQUE constraint, an identity column and a comment, then inserted a default row from a second session and compared the stored values. It also covered a role without `CREATE` on the schema, the `pg_catalog` schema, an occupied table name (SQLSTATE 42P07), an occupied key name, a second Apply of the same review, a table created by another session between review and Apply, approval withdrawn before the first statement and after `CREATE TABLE` had run, and a `COMMIT` reply discarded by a loopback proxy. In each failure the name stayed free or the outside table stayed untouched. After the review it also covers a created table renamed away (reported under its new name while the reviewed name is free), a view, a sequence and an enum type holding a reviewed name (reported as something else, with no error), default privileges granted between review and Apply (stale, nothing created), and a table created with reviewed default privileges that a second role could then read. [Native assertions](../../crates/postgres/tests/designer.rs) · [Fixture](../../crates/postgres/tests/designer_fixture.py)

Seven unit tests cover type rendering, identifier quoting, default parsing and the refusals that need no server, including each value and key refused before review. Two journal tests cover receipt recovery and the scoping of creation receipts by name.

A saved-profile Tauri test drove the real desktop commands against the same PostgreSQL version. It refused to open a creation on an existing table, reviewed and created a table, refused the creation review when presented for a different table, and returned the original receipt on a duplicate Apply. A new session of the same profile recovered the receipt by name and verified the expected shape, and the created table then opened in the ordinary designer with no inherited receipt. The PostgreSQL log held one `CREATE TABLE` for the table, and an independent insert stored the reviewed default and comment. [Saved-profile IPC test](../../apps/desktop/src-tauri/src/workbench/snapshots/tests/designer_saved_profile.rs) · [TLS and server-log fixture](../../scripts/postgres_table_designer_profile.py)

The browser regression ran in Chromium 149.0.7827.55 with simulated native replies. It checks the draft sent to the native commands field by field, renaming with the columns kept, the confirmation dialog, an occupied name, an unknown outcome recovered after reload, each verification result (including a renamed table, a name held by something else, a free name after an unacknowledged commit and a table dropped after an acknowledged one), the default privileges shown at review, hand-over to the ordinary designer with an Explorer refresh, and seven widths from 360×640 to 1440×900. [Workbench regression](../../apps/desktop/tests/table-create-browser.mjs)

## Not covered

- No packaged application was built or installed for this change. Linux and Windows were not exercised.
- PostgreSQL 16.16 is the only server version exercised.
- The screen offers single-column UNIQUE constraints and generated key names. The native layer also accepts composite and named keys, which only its tests exercise.
- Foreign keys, CHECK constraints, secondary indexes, partitioning, generated columns, and renaming or dropping tables and columns are not offered.
- Adding a column to an existing table still offers the original four types in the desktop. The native layer accepts every type there, and refuses a stored default because existing rows would receive a value the additive review does not describe.
- A pending creation receipt is found by choosing **New table…** and entering the same name. Opening the created table in the ordinary designer does not show it.
- The privileges of the created table are bound to the default privileges listed at review and to the fingerprint. The resulting access list itself is not shown.
- A change to default privileges that commits in the instant between the writer's first catalog read and its `CREATE TABLE` is not detected. When the review already listed a default privilege, a wider grant that lands in that instant is committed and verifies as expected, because verification does not compare the resulting access list entry by entry.
- Verification of a created table ends in an error instead of a result when the table's owner has since changed or the table has become an inheritance child.
- Sixteen `jsonb` defaults of 4,095 bytes each pass review and are then refused by the catalog read limit inside the transaction, which rolls back. Nothing is created.
- A `jsonb` default with an unpaired surrogate escape such as `"\ud800"`, or a number outside what `numeric` stores such as `1e200000`, passes review and is refused by PostgreSQL at Apply. The transaction rolls back and nothing is created.
- A relation is followed by its object identifier. PostgreSQL can reuse an identifier after the original table is dropped and its counter wraps, so a relocation report rests on that not having happened.

## Independent review

A session that did not write the change reviewed commits `55bacad`, `6387411` and `b05c5e7` against a disposable PostgreSQL 16.16 and found no blocker. It probed hostile names, defaults under a role with a shadowing `search_path`, changes between review and Apply, concurrent creation, cancellation in every phase and a lost `COMMIT` reply.

| Finding | Resolution |
|---|---|
| Verification said nothing was committed whenever the name was free | The created table is followed by its object identifier, and a free name is described as proof only when `COMMIT` was never sent |
| A `timestamp with time zone` default without an offset was stored as UTC | The offset is required |
| Verification failed when a view, type, sequence or another role's table held the name | Reported as something else holding the name, without reading it |
| Refusals knowable at review appeared only at Apply | Refused before review; the occupied-name title no longer says "table" |
| A draft inside the stated bounds could exceed the catalog read limit | Default values are bounded together |
| Default privileges were outside the review and the proof | Listed at review and bound to it |
| The record overstated the default and attachment checks | Reworded above |
| The add-column path accepted a default its screen did not describe | Refused natively |
| A pending creation receipt is found only by its name | Left as a limitation above |
| A valid `jsonb` number that a 64-bit float cannot hold, such as `1e400`, was refused after the fixes | Accepted; the `\u0000` escape is found in the text |

The same session reviewed the fixes in `f30cbfc`, and then the `jsonb` change in `905231d` against 87 JSON texts on the server, and judged both mergeable. What it left open is listed under "Not covered".
