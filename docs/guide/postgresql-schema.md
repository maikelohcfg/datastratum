# PostgreSQL schema, backup and administration

These workflows are available for PostgreSQL only.

## Capture a PostgreSQL schema

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/snapshots-dark.png">
  <img src="../images/snapshots-light.png" width="1280" alt="Saved schema snapshots showing the captured databases and comparison action.">
</picture>

Select the current schema in Explorer, or choose **Browse schemas** to find a different one. Choose **Capture snapshot…**, check the database and schema, then choose **Capture snapshot**. Select a captured table to inspect its **Columns**, **Keys** or **Indexes**. The capture includes native definitions such as a composite foreign key, a descending index or a column default.

**Capture again…** saves a new observation. The inspector reports whether comparable captures have the same fingerprint. Use **Saved captures** to revisit the earlier definitions and select the shortened SHA-256 value to see the full fingerprint. **Limited visibility** means the capture covers only the definitions the database role could inspect. You can reopen **Data → Saved schema snapshots** while disconnected.

### Explore a physical ER diagram

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/physical-diagram-dark.png">
  <img src="../images/physical-diagram-light.png" width="1280" alt="Physical diagram of a saved PostgreSQL snapshot, with one relationship selected.">
</picture>

In **Saved schema snapshots**, select a capture and a table, then choose **Open physical diagram**. Follow the arrows from referencing tables to their targets. Select a foreign key to see its ordered column pairs and native definition. Select a table to see its captured columns and primary key. **Focus table** changes the neighborhood. **Relationships** lets you search and page through every recorded key touching the focused table.

An external reference names a visible target outside the saved tables. If the capturing role could only see the constraint name, its target stays unavailable. Native definitions the diagram cannot map remain readable in the inspector. The diagram works offline with the same snapshot and records the role and profile revision that produced it.

## Compare two saved PostgreSQL schemas

[Compare and synchronize PostgreSQL schemas](https://www.youtube.com/watch?v=ZLif5sP-fDE) (YouTube, 8:00)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/comparison-dark.png">
  <img src="../images/comparison-light.png" width="1280" alt="A comparison of two PostgreSQL captures with the migration plan action.">
</picture>

Open **Data → Saved schema snapshots**, select a capture, then choose **Compare captures…**. The selected capture is the reference. Choose a target with the same exact schema name. The captures may come from different databases, connections or roles. The comparison also works offline.

Use **Show** to filter the observations. Select a column, key or index to see its definition on each side. For a table that appears on one side, open its saved columns, keys and indexes. **Uncertain** means the available permissions or definitions leave the answer open. Use **Change captures…** to pick a different pair or **Swap reference and target** to reverse the comparison.

## Review a PostgreSQL migration plan

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/migration-dark.png">
  <img src="../images/migration-light.png" width="1280" alt="Ordered migration plan with full SQL available for review.">
</picture>

From **Schema comparison**, choose **Review migration plan**. The reference supplies the desired definitions. The target card identifies the database for the proposed SQL. Open a step to inspect its statement, prerequisites, expected effect and table lock. **Omitted** explains each difference that needs a separate decision. **View full SQL** shows the ordered transaction.

The review states the direction: the plan changes the target to match the reference, which is only read. The plan can:

- add columns of supported built-in scalar types, either nullable or NOT NULL with a constant default. Array columns are listed as not planned
- change or drop literal defaults
- drop target-only columns that no captured object depends on
- create multi-column B-tree indexes with ASC/DESC, NULLS FIRST/LAST and UNIQUE, and drop target-only ones. An index that is the table's replica identity (`REPLICA IDENTITY USING INDEX`) is never dropped or replaced. That difference is listed as not planned
- add, drop or replace CHECK constraints

A changed index is built under a temporary name, the old one is dropped and the new one renamed. A new CHECK constraint is added `NOT VALID`, and a second transaction validates it after the first commits. `CREATE INDEX CONCURRENTLY` is not used because it cannot run inside the plan's transaction, and the replacement's `DROP INDEX` holds ACCESS EXCLUSIVE until commit anyway.

Each step shows risk labels in text: which access it blocks, whether it scans or validates existing rows, and whether it is destructive. Every other difference is listed as not planned, with its reason. Recapture a target saved before constraint capture was added. Until then its CHECK constraints count as uncertain. Incomplete visibility blocks planning. If a newer local capture shows different target metadata, choose **Review newer comparison**, then open its plan. If that newer capture is already your reference, return to the comparison to choose another pair. The review runs locally from saved captures.

## Apply and verify a reviewed PostgreSQL migration

Open **Prepare apply…** from the migration plan. Connect to the target's saved PostgreSQL profile, then choose **Check live target**. Review the role, endpoint, table locks and exact transactions in **Review and apply…**. If the plan drops a column, index or constraint, the dialog lists those steps. **Apply** stays unavailable until you confirm the removals for this plan. Confirm the named target to send the SQL.

Under **Statement time limit**, choose how long each statement may run: 15 seconds (the default), 1 minute, 5 minutes or 15 minutes. A statement that runs longer is stopped and its transaction rolls back. A longer limit lets a large index build or validation finish, but the listed locks stay held for as long as it runs. Each wait for a lock still stops after 2 seconds. The limit you approve is recorded with the run, used for both transactions and shown in the receipt.

Progress counts executed statements separately from committed ones. A statement counts as committed only after PostgreSQL acknowledges its transaction's COMMIT. For a two-transaction plan, the run lists the main and validation transactions with their outcome: committed, not committed or unknown. Before validating, the second transaction confirms that each `NOT VALID` constraint still has the reviewed expression. If a constraint was replaced after the first commit, nothing is validated and the run ends as **First transaction committed · Validation failed**.

If a CHECK validation fails on existing rows, the run ends as **First transaction committed · Validation failed**. The dialog shows PostgreSQL's error. The first transaction's changes stay in place, and the constraint remains `NOT VALID` while it still checks new rows. Correct the rows, capture the target again and review the new comparison. It proposes only the validation. Validation cannot be cancelled. The statement timeout bounds it. A changed target requires a fresh comparison. It accepts saved development and staging profiles with sufficient native privileges. Production profiles remain protected.

**Cancel transaction** is available before commit. **Verify on fresh connection** checks each planned definition and the omitted differences after the original writer has ended. If a commit reply was lost, or the desktop stopped while waiting for one, the run says which transaction is unknown. For example, it reports that the main transaction committed and that the validation outcome is unknown. The receipt keeps that uncertainty, and nothing is retried. Verification reports what a fresh session observed for each unknown transaction. Reopen the reviewed pair and choose **Return to apply** to inspect the same run after a restart. Quitting while a migration is being applied asks first, but does not stop it: the run ends with DataStratum and may be left not applied, applied or partly applied, which the run shows at the next start as far as it is known, for you to verify. [Limits](../verification/limits.md)

## Create a PostgreSQL table

[Design PostgreSQL tables and explore relationships](https://www.youtube.com/watch?v=DteQKnqngP4) (YouTube, 6:59)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/designer-dark.png">
  <img src="../images/designer-light.png" width="1280" alt="Table designer showing the generated CREATE TABLE statement for shipments.">
</picture>

Choose **New table…** under the schema in Explorer, or run **New table…** from the command palette. Enter the table name and choose **Continue**. DataStratum checks that the name is free and that the effective role may create tables in the schema. Add the columns: each has a name, a native type with its length or precision where the type takes one, an optional default and the **Key**, **Required** and **Unique** rules. Whole-number columns can be identity columns. A default is a typed value, `NULL`, or one of `now()`, `CURRENT_DATE` and `gen_random_uuid()` where the type allows it. A `timestamp with time zone` value needs `Z` or an offset, such as `2026-12-03 09:30+01:00`. **Rename…** returns to the name and keeps the columns.

**Review SQL…** shows the exact `CREATE TABLE` statement and any `COMMENT ON TABLE`, and lists any default privileges PostgreSQL will apply to the new table. Choose **Review and apply…** to confirm the connection, database, table and role. Nothing is sent before that confirmation. Afterwards, **Verify from fresh session** reads the new table on a separate connection, and **Design this table** continues in the ordinary table designer. If the table was renamed in the meantime, the receipt says where it is now. A free name is reported as proof that nothing was created only when the write ended before `COMMIT`. If the app closes during commit, choose **New table…** again and enter the same name to recover the receipt. Quitting while the table is being created asks first, but does not stop it: PostgreSQL creates it entirely or not at all, and one whose commit was under way shows as unknown at the next start, for you to verify.

## Add a column to a PostgreSQL table

Select the table in Explorer and choose **Open table designer**. Enter a column name, select text, bigint, integer or boolean, and optionally give the new column a named UNIQUE constraint. **Review SQL…** shows the quoted statements and explains the exclusive table lock and any index build. Choose **Review and apply…** to confirm the database and table. Cancel returns to the SQL review.

After application, choose **Verify from fresh session** to read the actual column, constraint, index and preserved definitions. If the app closes during commit, reconnect to the original database and reopen the same table’s designer. Its saved receipt can distinguish the reviewed shape, the original shape, a different definition and a writer that is still active. Quitting while the change is being applied asks first, but does not stop it: PostgreSQL applies it entirely or not at all, and one whose commit was under way shows as unknown at the next start, for you to verify.

## Back up and restore a PostgreSQL database

[Back up a PostgreSQL database and test the restore](https://www.youtube.com/watch?v=Hgdh2s9BRiE) (YouTube, 6:59)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/backup-dark.png">
  <img src="../images/backup-light.png" width="1280" alt="PostgreSQL backup showing the database, archive destination and Create archive action.">
</picture>

In Explorer, select the database under a saved PostgreSQL connection and choose **Back up database…**. The workspace shows the source, read role, estimated relation size and detected tools. Choose an unused local filename, then **Create archive**. If the catalog shows that the database is larger than a backup can verify, the backup is refused before it starts and names the limits it would exceed. When only PostgreSQL's statistics suggest it, the workspace warns, and the exact check runs before anything is dumped. The receipt records the archive size, SHA-256 and verification baseline from the same PostgreSQL snapshot.

From the completed receipt, choose **Restore to another database…**, select a saved PostgreSQL target and choose **Check target**. Review the archive, database and role. Restore can execute functions and expressions supplied by the source database using the target role’s permissions. Confirm that you trust the creators of those objects, then choose the button naming the destination. Each restore requires its own decision. The selected restore role owns the new objects. **Verify restored database** compares the target through a fresh connection: definitions, row counts and a sample of up to 128 rows per table, so a changed value outside the sample is not detected. Ownership, grants, tablespaces, publications and subscriptions are not part of the archive. While a backup or restore runs, its progress shows the bytes and statements done, and **Stop backup** or **Stop restore** ends it; a stopped restore is rolled back. See [known limits](../verification/limits.md#data-exchange) for what still bounds a backup. If the app exits during commit, reopen the receipt from the recovery database and choose **Check on fresh connection**. The original transaction outcome remains visible alongside the later observation. If the receipt still holds its target, **Verify with another saved profile…** runs the same check through another connection with the original role. A standby server is refused. A copy promoted from the original cluster looks the same to this check, so choose a profile that reaches the server the restore wrote to.

Closing the window that started a running backup or restore asks first, and the job keeps running after the window closes, unless that window is the last workbench window: closing the last window quits DataStratum, and the question says so. Quitting also asks first, even when no window is open; choosing **Keep running** when no window is open opens a new window. There, choosing **Back up database…** under the saved connection the job reads from or restores to lists its receipt, with **Stop backup** or **Stop restore**. Quitting anyway stops a running backup, and a restore that has not reached its commit step, as **Stop** does. A restore at its commit step is left to finish, and its outcome is shown as unknown the next time DataStratum starts, until you verify it.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/restore-dark.png">
  <img src="../images/restore-light.png" width="1280" alt="Restore confirmation showing the separate target database and archive trust decision.">
</picture>

## Inspect PostgreSQL administration

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/administration-dark.png">
  <img src="../images/administration-light.png" width="1280" alt="PostgreSQL administration with the database and observed server version.">
</picture>

From a connected PostgreSQL database, choose **Administration** in Explorer or **Open administration** in the database overview. **Server** shows the native version, recovery state, database encoding and the role of the read-only observation session. **Sessions** lets you search by PID or login and inspect the reported state and wait. PostgreSQL may expose another login’s PID while withholding its details. **Privileges** reports effective access to a selected database, schema or visible table, including column privileges when table-wide access is absent.

Choose **Refresh** for a new observation. The timestamp identifies when PostgreSQL supplied the displayed values. If an earlier selection disappears or its backend start time cannot be confirmed, select a current PID to inspect it.
