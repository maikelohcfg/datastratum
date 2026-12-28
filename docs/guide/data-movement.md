# Move data

Transfers, imports and comparisons read from one database and, except for comparisons, write to another after you review the plan.

[Transfer data from PostgreSQL to MySQL](https://www.youtube.com/watch?v=U2QK4ihxnB0) (YouTube, 8:00)

## Transfer data or migrate schema and data

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/transfer-dark.png">
  <img src="../images/transfer-light.png" width="1280" alt="Transfer data with distinct source and destination connections and one source table selected.">
</picture>

Choose **Data → Transfer data…** or start from a database or table in Explorer to fill in the source. For both **Source** and **Destination**, choose a **Connection**, then a **Database**. Selecting a saved connection opens it in this window if needed. You can choose two databases on the same server. The table list loads after you choose the source database.

Use **More databases** to continue through a long list. If your account can access a database that the server does not list, use **Enter database name…**. The server still checks your access. Use **New connection…** to set up another profile. If a session closes, reconnect, choose the database again and review the transfer before approving it.

Search the source catalog and check up to 64 objects. Changing the search keeps the tables already checked. Review the proposed destination for each source. You can map to an existing table, create a supported missing table, or skip it.

Choose **Transfer data…** again to return to an open transfer with its selections, mappings and review. If you choose a different source or switch between a transfer and a migration, the workbench asks before replacing configured work. Switching opens the setup. Starting a database write still requires its own review and approval.

For long lists, choose **Go to write mode** after selecting tables. **Find first incomplete mapping** takes you to the first visible table that still needs a destination. When the plan is ready, press **Tab** from **Default write mode** to reveal **Go to review**. Press **Enter** to move focus to **Review transfer**. Activate it to request a review. Once the review is ready, **Go to review summary** takes you back to the destination and counts.

**Review transfer** stays at the bottom of the window as you scroll. It checks the plan without writing. Check the destination, environment, table count, write modes and any exclusions in the summary. Resolve any issues and choose **Update review** after changing a mapping. With many tables, **Go to review summary** brings the destination and the first issue back into view. **Approve transfer…** opens a final check. Only **Start copy** starts the transfer.

Changing the source replaces the table list and resets the write mode to **Append**. The app asks before replacing an unfinished plan or closing its tab. Clearing and restoring the same connection keeps your choices. Closing a tab during a transfer hides its progress. Check **Recent receipts** before retrying. Use **Stop after this write** to request a stop.

Choose a write mode for the selection and override it for individual tables where needed. A skipped table stays excluded when you change or clear the destination. Check the destination and write mode on each included table. If a destination or schema changes, resolve any mapping warnings and review again before transferring. A sample database is temporary and isn't available as a transfer endpoint.

| Write mode | When the key is new | When the key exists |
|---|---|---|
| Append | Insert | Report the conflict |
| Insert missing | Insert | Keep the destination row |
| Upsert | Insert | Update mapped writable values |
| Update only | Skip | Update mapped writable values |

The review shows the match columns, column mappings, and any conditions that prevent copying. For example, use **Insert missing** when seeding a test database whose rows contain local edits. An unrelated unique constraint can still reject a write. The receipt identifies the affected table and records earlier committed work.

For relational tables, **Insert missing**, **Upsert** and **Update only** use a verified non-null key. The review lists eligible keys, including supported text, UUID and composite keys. Text matching follows the destination’s comparison rules. For example, two customer codes differing only in case can collide on a case-insensitive index. MySQL and MariaDB may require permission to create a temporary table to check the selected text keys. On MySQL and MariaDB, the destination account also needs the TRIGGER right on the table, its database or globally, for every write mode; without it DataStratum cannot see whether the table has triggers and refuses the transfer. Write rights that come only from a role are not recognised yet, so such an account is refused as a destination.

Relational transfers copy supported large text and binary values through private temporary storage. The workbench processes payloads in chunks of up to 64 KiB, with a ceiling of 64 MiB per value and 128 MiB of large values per row. Native types, server settings, and the availability of a stable row key can impose a lower limit. Receipts identify the applicable limit when known. For a combined relational snapshot above 2 GiB, select fewer tables per transfer.

MongoDB transfers a BSON document as one record. Redis and Valkey transfer a key with its native value and absolute expiry. These routes accept a single encoded record up to 2 MiB, including its identifier.

For a recurring refresh, review the mappings once and choose **Save transfer setup…**. Give it a name such as “Refresh orders_staging”. Next time, open the saved setup, confirm the source and destination, and choose **Load setup**. The workbench checks the current tables and match keys, flags mappings that need attention, and keeps your other selections. Review the transfer before running it. **Update saved setup…** keeps repaired mappings for the next run.

Parquet can supply rows. MongoDB matches documents by `_id`. Updating a match sets its supplied top-level fields and preserves destination-only top-level fields. Redis and Valkey match exact keys. Updating a match replaces the entire native value and its absolute expiry. Live document and keyspace scans can observe concurrent writes. SQLite and DuckDB use separate source and destination files. DuckDB checks the selected file and table definition before each write. An external replacement with the same name and definition can look identical between checks.

For a schema migration, choose **Migrate schema and data…** from the database. Review the destination namespace, dependencies, native schema operations, and conversion limits. A keyspace migration requires an empty logical destination.

After you start a copy, check the source, destination and row counts at the top of the receipt. **Show issue in…** takes you to the first affected object when the receipt identifies one. In a narrow window, the **Rows** column groups the four counts for each object.

After **Start copy**, keyboard focus moves to **Running**. If you stay on the status or the stop button, focus follows the result. Press **Tab** from the result to reach the next available action. If you move to another control while the copy runs, focus stays there.

**Stop after this write** asks the desktop to stop at a safe boundary. **Stop requested** means the desktop received your request. The active write may still finish. Wait for the final outcome before retrying. **Recent receipts** shows each table's outcome and distinguishes acknowledged writes from independently verified rows. Quitting while a copy runs asks first, but does not stop it: the copy ends with DataStratum, and at the next start its receipt shows its last confirmed progress, with a write whose outcome was not confirmed marked for checking. [Limits](../verification/limits.md) For eligible relational copies, reconnect the endpoints and review the resume request. DataStratum compares the source snapshot and previously verified destination rows before sending more writes. For an eligible uncertain batch, choose **Verify destination** to read the retained keys and compare the current mapped values. The receipt shows matching, different and missing rows. These counts describe the destination at verification time. The original write acknowledgement stays unknown.

When a relational transfer stops at one table before any writes to that table, open its receipt and choose **Repair mapping…** where available. Keep or change its mapping, or explicitly skip the table. Review the repaired transfer and its destination, then approve it. The other table mappings and write modes carry forward. The original receipt remains available in **Recent receipts**. A table with an uncertain write needs verification before it can be considered for further work.

## Import a local file into PostgreSQL

[Import a CSV file into PostgreSQL](https://www.youtube.com/watch?v=U8SDE_5tL9I) (YouTube, 5:59)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/import-dark.png">
  <img src="../images/import-light.png" width="1280" alt="Import column mapping and typed row preview for a CSV file.">
</picture>

Open an existing PostgreSQL table’s **Data** tab and choose **Import…**. Select **CSV**, **JSON** or **Parquet**, then **Choose file…**. **Map columns** shows the source fields, eligible target columns and a typed preview. Supply every primary-key column and every required column that lacks a default. You can skip extra source fields. Import supports bigint, bounded exact numeric and text target columns. Your database role needs SELECT on the table and INSERT on the columns you map.

CSV uses a UTF-8 header and comma separators. An unquoted empty field represents SQL NULL and a quoted empty field represents empty text. For JSON, use an array of row objects and encode exact numbers as strings. Parquet carries its own native types. The preview shows up to 20 rows. DataStratum reads the whole file to check every row before enabling **Review import**. If some rows cannot be appended, it shows the first one and how many there are. CSV and JSON files are read as streams, so there is no limit on file size or row count. A record can hold up to 1,600 fields and 1 MiB of text, with up to 64 KiB in one field. Parquet files are limited to 32 MiB and 100,000 rows. Choosing a file and checking it have no time limit; **Stop reading file** ends either one at the next block or row, and does not stop a verification. A read the file system holds, for example on a network share, ends only when it returns.

Check the database, table, mapped fields and row count, then choose **Append**. DataStratum reads the file again and sends its rows to PostgreSQL in one transaction, with progress and **Cancel**. The rows commit only if the file still has the reviewed contents and PostgreSQL accepted every row. A key or other unique value that repeats in the file or already exists in the table, any other rejected row, a changed file and **Cancel** all roll back the transaction, including rows already sent, and the receipt names the row of the file's data, which a CSV record with line breaks inside a field can make different from its line number. The import has no time limit. If another session holds a lock on the table for more than 3 seconds, the import, its review of the table and its verification stop with *The table is locked by another session. Try again.* **Cancel** also works while the import checks the table before sending rows, including while it waits for the table's lock, and when it checks the table again after the rows, while the file stops arriving, for example from a network share, and while PostgreSQL finishes the import's last checks, such as foreign keys, which it is asked to stop. If PostgreSQL stops answering before the rows are sent, the import ends within 30 seconds, or within a few seconds of **Cancel**, and its receipt says that no `COMMIT` was sent and that the rollback was not confirmed. You can switch back to Table Data while the import runs. If the commit acknowledgement is lost, choose **Verify in fresh session**. After a restart, select the reviewed file again. Verification compares every reviewed row and has no time limit. **Stop verification** ends it and asks PostgreSQL to stop the statement it is running; verify again later to finish. It does not stop a file being read. The receipt counts matching, absent and differing rows and shows up to 20 key observations. If the result is mixed, inspect the affected rows in Table Data and run verification again.

Reloading the window, including the reload after its page crashes, stops a file being read and a verification, as **Stop reading file** and **Stop verification** would. A running append continues: open the table again to see its progress and **Cancel** it.

Closing the window that started a running append asks first, and the append keeps running after the window closes, unless that window is the last workbench window: closing the last window quits DataStratum, and the question says so. Quitting also asks first, even when no window is open; choosing **Keep running** when no window is open opens a new window. There, open the same table's **Data** tab from the same saved connection to see the append's progress and **Cancel** it. Quitting anyway cancels a running append as **Cancel** does: PostgreSQL rolls it back and its receipt shows it as cancelled. An append whose commit was already sent is not cancelled; DataStratum waits up to 10 seconds for the commit to finish. If it has not finished by then, the receipt shows its outcome as unknown the next time DataStratum starts, until you verify it. That wait comes after every window has closed, so DataStratum can look as if it has quit while it waits; on macOS the Dock still shows it running. This behaviour at the exit was run on PostgreSQL 16 only, and its window questions only through test stand-ins and the browser checks. An append that starts just as you quit is either cancelled with the rest, or refused before it connects, in which case its receipt says that nothing was sent to PostgreSQL.

## Transfer PostgreSQL customers to MySQL

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mapping-dark.png">
  <img src="../images/mapping-light.png" width="1280" alt="PostgreSQL to MySQL column mapping with timestamp interpretation visible.">
</picture>

Open the source table from a saved PostgreSQL connection and choose **Transfer to MySQL…** in Table Data. Pick a saved MySQL connection and an existing InnoDB table. Check the seven column mappings, inspect the timestamp and select **Store UTC calendar values** if that is how the destination should represent the instant. **Review transfer…** shows the exact source, destination, row count and transaction limits. Confirm the named destination to begin.

**Stop after current chunk** pauses once MySQL has finished the active transaction. Reopen **Transfer to MySQL…** from the source table to find saved receipts. Check the checkpoint before resuming. If a commit reply is lost, check the uncertain chunk. Quitting while a transfer runs asks first, but does not stop it: the transfer ends with DataStratum, and at the next start it shows as paused, or with one chunk to verify if a chunk was being written. The desktop verifies its actual keys and values on a fresh connection before it offers a continuation or a new attempt. **Reconcile transfer** compares all seven mapped values and checks the original destination-only rows.

## Compare PostgreSQL and MySQL customers

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/differences-dark.png">
  <img src="../images/differences-light.png" width="1280" alt="Customer comparison showing differences by key with changed field values side by side.">
</picture>

This comparison works only for a PostgreSQL `public.customers` table and a MySQL `customers` table with the seven-field mapping below. Other tables are refused.

Open `public.customers` in **Table Data** from a saved PostgreSQL profile, then choose **Compare with MySQL…**. Select the saved MySQL connection for its database’s `customers` table. Review the seven fields, choose UTC interpretation for MySQL’s timezone-free DATETIME(6), and start the read.

Each database supplies its own read-only snapshot. **Differences** shows the number of equal, changed, source-only and target-only keys. Select a retained key to inspect exact field values. **Mapping & snapshots** shows how the native types were compared. A new comparison opens two fresh snapshots. Raw example values are held in memory for the open comparison.

## Create a private customer and order fixture

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/private-fixture-dark.png">
  <img src="../images/private-fixture-light.png" width="1280" alt="Preview of transformed customers before creating a separate SQLite fixture.">
</picture>

From a saved PostgreSQL connection, select the database in Explorer and choose **Create private fixture…**. Select the sample size and a device key, or create a key in the system credential vault. Choose an unused local SQLite destination, then **Preview transformed rows**. The reader needs access to `public.customers.id`, `public.orders.id` and `public.orders.customer_id`.

Inspect a customer or follow an order’s link to its transformed parent. The same key reproduces aliases for the same source IDs, so separate files made with that key can be linked. Names, email addresses, dates and totals in the output are generated. The SQLite file contains the previewed records in plaintext.

Choose **Create SQLite file…**, confirm the destination, and use **Verify selected file** to reopen the result and check its rows, schema and relationships. If publication was interrupted, reopen the fixture from the same saved connection to verify the existing output.
