# Browse and edit tables

Table Data shows a table page by page with its native types. You can filter, sort, edit single cells and review inserts and deletions before they are written.

[Edit a row and resolve a conflict](https://www.youtube.com/watch?v=u-cfF-3Z_D8) (YouTube, 6:00)

## Use Table Data

Select a table or view on Home or in Explorer to open its first page. With many objects, type part of a name on Home. Press **Enter** if only one loaded object matches. Check the database and schema above the list. If your table is in a different schema, expand that schema in Explorer.

On MySQL or MariaDB with no initial database, open a database on Home before choosing the table. If a name is missing because discovery is restricted, use **Enter database name…** in Explorer. In a MySQL, MariaDB or SQLite catalog use the object’s **Open data** button. For DuckDB and Parquet choose **Browse data** from the connection receipt. Parquet stays read-only.

Right-click an Explorer object or press **Shift+F10** to open its actions. Depending on the object, the menu offers **Open Table Data**, **Open collection**, **Show in diagram** or **Copy qualified name**. Where available, **Reveal in Explorer** in a tab’s action menu or the diagram inspector returns to the corresponding object.

Use **Filter** and **Sort** on supported relational columns. Active filter and sort chips let you edit or remove individual conditions. From a column menu, choose **Filter this column…**, **Sort ascending** or **Sort descending**. A supported cell menu offers **Filter by this value…** or **Filter by SQL NULL…**. Drag a column header to reorder it, press **Alt+Left Arrow** or **Alt+Right Arrow** on a focused header, or use **Move column left** and **Move column right** in its menu. **Reset column order** restores the catalog order.

To find a field in a wide table, type a name or part of a name in **Jump to column** and press Enter. If several names match, choose **Jump** or **Show and jump** in the filtered list. Focus moves to that column. Drag the edge of a header to resize it, or double-click the edge to fit. Pin or unpin important columns from the header menu.

In PostgreSQL, choose the **Follow relationship** arrow beside a foreign key value to open the referenced row. If several relationships use that column, choose the one to follow. Double-click the header edge to fit long values alongside the arrow and the cell menu.

Use **Grid layout** to hide fields or switch to compact rows. If you change the layout in another window while a cell editor is open, the editor keeps its layout until you finish or cancel. Hiding a field leaves it in the query, so its filters, sort and edit eligibility stay intact. When a source exceeds the engine’s read limit, choosing a smaller set of columns to load can make the result read-only.

Choose **Rows per page** beside **Previous** and **Next**. The default is 100. Choose 25, 50, 100, 250, 500 or 1,000. A new page size starts a new read from page 1. MySQL and MariaDB can combine several reads into one page on keyed InnoDB tables. If the data limit is reached before the requested count, the footer shows how many rows loaded. **Next** continues after the last displayed row. A large page can take several steps to read.

The footer shows positions in the current sort order. Use **First**, **Previous** or **Next** to browse. When a table has a stable key, type a page number and press **Enter** or choose **Go**. A jump does not count rows.

Choose **Count matching rows** to get an exact total for the current filters. You can **Cancel count** while it runs. On keyed tables the footer then shows the page total and enables **Last** when it can reach the last page. On PostgreSQL, MySQL, MariaDB, SQLite and DuckDB, a typed page number can be any page; on SQL Server it can be any page of a table with a key, and **Last** reads backwards by key. Deep page numbers are slow, because the database skips every row before the page; **Cancel** stops the read. **Go to** a key value or **Last** reach deep rows fast. For tables without a stable key, browse sequentially. To see the newest records first, sort by a creation timestamp in descending order.

The count describes the data when the count ran. Other sessions can change the table. Refresh and count again for an updated total.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/cell-edit-dark.png">
  <img src="../images/cell-edit-light.png" width="1280" alt="Inline editor for order 101 showing Pending as a proposed status before Save cell.">
</picture>

### Large tables on PostgreSQL

[Navigate a large PostgreSQL table](https://www.youtube.com/watch?v=hxaZ667kle8) (YouTube, 5:00)

PostgreSQL Table Data has no ceiling on how far you can browse. Every page is one bounded read, however deep it is in the table.

- **Last** reads the final rows from the end of the table without counting. The footer says **Last 100 rows** and leaves the page number empty until you count. **Previous** then reads backwards from the first row on the page, and **Next** reads forwards from its last row, at any depth and in any sort order. When **Previous** reaches the start of the table, it shows the full first page, so some rows of the page you came from can appear again.
- **Go to** beside the page controls jumps to a value of the table's key, such as an `id`. With the default order, or a sort that starts with that column, the page starts at the first row at or after the value. With another sort, it starts at the row whose key equals the value. For a key of several columns, type a value of its first column. PostgreSQL reads the value as the column's own type, so a value it cannot read shows its error.
- On opening, the footer shows **about N rows**, PostgreSQL's estimate from its statistics for the current filters. It is never used to number pages. A table that has never been analyzed shows no estimate. When the estimate is 100,000 rows or fewer, Table Data counts the rows exactly by itself; otherwise choose **Count matching rows**.
- A read or count that takes longer than 5 seconds shows the elapsed time with **Keep waiting** and **Cancel**. **Cancel** asks PostgreSQL to stop the statement. When PostgreSQL confirms the stop, the Data tab stays open on the rows you were viewing. When it does not confirm within a few seconds, for example while the read waits for a lock, Table Data abandons the read, closes the tab's database session and says so. Nothing ends a read because of time alone.
- A table without a primary key or eligible unique index is ordered by its physical row location (`ctid`) on PostgreSQL 14 and later, and the footer says **Ordered by row location**. Browsing is then fast at any depth, **Last** and **Previous** work, and a sort or filter is applied in the same way. A row that is updated between two pages can appear twice or not at all. Views, partitioned tables, tables with inheritance, roles with only column privileges, and servers before PostgreSQL 14 page by position instead (**Best-effort paging**): **Next** has no limit but deep pages read more slowly. They have no **Last** and no page number, even after a count. To read from the end, sort in reverse.
- A typed page number has no row limit, but the read skips every earlier row in key order, so a page millions of rows deep can take a while. **Go to** a key value, **Last**, or a sort reach those rows fast.

### Large tables on MySQL, MariaDB and SQLite

MySQL, MariaDB and SQLite Table Data has no ceiling on how far you can browse.

- **Last** reads the final rows from the end of the table without counting. The footer says **Last 100 rows** and leaves the page number empty until you count. **Previous** then reads backwards and **Next** forwards, at any depth and in any sort order. When **Previous** reaches the start of the table, it shows the full first page, so some rows of the page you came from can appear again. After **Previous** from the end or **Go to**, the page number stays empty, because the page's position is not known without a count.
- **Go to** beside the page controls jumps to a value of a single-column key, such as an `id`. The page starts at the row with that key, in the current sort and filters. A value that matches no row under the current filters shows an error.
- A typed page number has no row limit, but the database skips every row before that page, so a page millions of rows in can take a minute or more. Use **Last** or **Go to** to reach rows far into a table quickly.
- On opening, the footer shows **about N rows**, the database's estimate from its statistics (MySQL and MariaDB table statistics, SQLite `ANALYZE`). It is never used to number pages and is not shown for a filtered read. A table without statistics shows no estimate. When the estimate is between 1 and 100,000 rows, Table Data counts the rows exactly by itself; otherwise choose **Count matching rows**.
- A sort on a column without an index sorts the whole table for every page. A read or count that takes longer than 5 seconds shows the elapsed time with **Keep waiting** and **Cancel**. This includes the first read after opening a table and the read after a save. **Cancel** stops the statement on the server, or interrupts SQLite, and the tab stays open on the rows you were viewing. When the first read of a tab is cancelled, the tab stays open without rows; choose **Refresh rows** to read them. Nothing ends a read because of time alone.
- Reloading a window, including the reload after its page crashes, closes its MySQL, MariaDB and SQLite Data tabs and stops their reads and counts; the connection stays open. Closing a Data tab, the connection, the workspace or the window stops them too. While a read, count or save runs in a tab, or while any Table Data tab of the connection is opening or closing, the tab's close button is unavailable: cancel the read or count, or wait for the save, opening or closing to finish. A save that has not reached its commit rolls back, as when you close its tab; one already committing finishes, and **Activity** records its outcome.
- A SQLite read also stops when SQLite memory in the whole desktop process passes 512 MiB, for example on a page far into an unindexed sort. Sort by an indexed column, add a filter or go to an earlier page.
- A MySQL or MariaDB table without a primary key or eligible unique index pages by position in an order over its columns, so every page sorts the table and deep pages are slower. Rows that tie on all compared columns can appear twice or not at all. A SQLite table without a key pages by its `rowid`, which is fast at any depth; a view, or a table whose own columns are named `rowid`, `oid` and `_rowid_`, pages by position.

### Large DuckDB tables and Parquet files

DuckDB Table Data also has no ceiling on how far you can browse.

- A table with a primary key pages by that key, and a table without one pages by DuckDB's row identifier; the footer then says **Row order**. **Last**, **Previous** and **Next** read by key at any depth without counting. A Parquet file pages by position, so deep pages read more slowly; its row count comes from the file's footer.
- **Go to** jumps to a primary key value. For a key of several columns, type one value per column, separated by commas. Text values are used exactly as typed, spaces included.
- The footer shows **about N rows** from DuckDB's table statistics. Tables of 100,000 rows or fewer are counted exactly when they open.
- A read or count that takes longer than 5 seconds offers **Keep waiting** and **Cancel**. **Cancel** stops DuckDB and keeps the rows you were viewing. Opening a table and changing its columns offer the same; a cancelled open opens no tab, and you can open the table again. The refresh after a save cannot be cancelled and stops after 5 seconds. When it stops, the save is kept and the grid says so: the rows could not be read again within 5 seconds, and **Refresh rows** reads them. Discarding changes after a conflict does the same.
- Typing a page number goes to any row up to the 4,294,967,295th.
- Each open source gets its own memory limit and its own folder for sorts that do not fit in memory. [Known limits](../verification/limits.md#query-editors-and-results) gives the sizes.

When Table Data shows **Best-effort paging**, each page reads the current source at a bounded offset. Tied sort values or changes to the source between reads can repeat or skip rows. Sorting on distinguishing columns helps. Keyless tables and views support browsing, filtering and sorting. Table Data explains why row changes are disabled. Parquet sources are read-only.

In **Filter**, search for a column by name or data type. The available comparisons depend on the field and engine. **Between** includes both bounds. Date and time controls let you pick a value or type it precisely. Use **Add filter** to narrow the result further. Rows must match every condition.

In **Sort**, choose the first column and direction. Add a second column to break ties. The numbered rows show priority. Move a row up or down to change it, and choose where SQL NULLs appear for nullable columns. Removing all rules and applying restores the default order.

Double-click an editable cell or press **F2**. Check the field and row shown in the editor. Choose **Save cell** or press **⌘+Enter** on macOS or **Ctrl+Enter** on Windows and Linux to save that value. You can also use **⌘+S** or **Ctrl+S** in the editor. Press **Escape** to cancel. Moving focus does not write to the database. **Save cell** writes that one value at once. On a PostgreSQL, MySQL, MariaDB or SQL Server connection whose environment is **Production**, the button reads **Review cell change** and opens the review instead; nothing is written until you confirm. SQLite and DuckDB files have no environment, so a file opened **Read and write** always saves the cell at once. MongoDB, Redis and Valkey stage each edit for review. Each cell is saved on its own: there is no batch of several cell edits. For long text, choose **Expand editor**. On a nullable field, **Set NULL** is different from clearing a text value.

Choose **Insert row** and type directly into the fields. Required fields come first. Search by name or type, or choose **Set** to check the fields you have filled. Changing the search preserves your entries. Leave optional fields untouched to omit them, or explicitly choose **SQL NULL** or **Empty text** where supported. **Review insert** opens the changes for confirmation. Check the target and all listed changes before saving. For deletions, select rows with the row checkboxes. The engine, permissions, field types and available row identity determine which actions are enabled.

### PostgreSQL Table Data

Select a table or view in **Explorer**. **Data** shows the columns visible to the current role. **Structure** shows their native types and editing capabilities. If a read retires the session, **Reopen Data tab** opens a fresh session while you can still inspect or discard the old draft. The tab has its own connection to PostgreSQL. The target bar identifies the database role, and the footer identifies the Data session.

- **Browse.** Use **Filter** and **Sort** to change the native query. A primary key or an eligible non-null unique index supplies a stable tie-breaker. **Next** and **Previous** move between bounded reads. **Inspect value** shows the full value received for the selected cell. The foreign-key arrow opens the related object on a separate session and **Back** returns to the original tab.
- **Edit a whole row.** Select a cell and choose **Edit row** or **Delete row**, or choose **Insert row**. Changes from the row form stay in the tab until Apply. The form distinguishes an omitted field, an explicit SQL NULL and an empty string. Writability depends on relation type, reliable identity, supported field types and the current role.
- **Apply.** Choose **Review changes** to inspect the target, statement order, parameterized SQL and exact bound values. **Apply** submits that reviewed batch once in one transaction. A committed receipt includes the affected row count for each statement.
- **Resolve a conflict.** A changed row rolls back the group. **Resolve conflict** compares the original, the current visible row and the staged values. **Rebase draft** captures a new version and requires a new review. A deleted or newly invisible row can be discarded from the draft.
- **Check an uncertain commit.** If the server’s commit acknowledgement is lost, **Verify on fresh session** looks up the reviewed keys through a new connection to the same target. The original receipt remains unknown. A server-generated key that was never returned is marked unavailable for verification. Complete this check before closing the affected tab. The private journal retains operation status while row contents and review parameters live in the open session.

## Browse the MySQL or MariaDB database catalog

1. Connect a saved MySQL or MariaDB profile. On the connection receipt choose **Browse objects** to list tables and views visible to your account in that database.
2. Select an object to inspect its structure. The columns show ordinal position, native type spelling, nullability and visible primary-key membership. On a narrow window use **Objects** above the selected table to return to the list.
3. Use the independent object and column pagers to read more. A page contains up to 25 objects or 50 columns. Switching back to the connection receipt keeps your place. **Refresh catalog** clears the selection and reloads the first object page.
4. If an object disappears or its permissions change, refresh the list. If the session closes or the saved revision changes, reopen the saved profile and explicitly connect again.

## Browse and edit MySQL or MariaDB Table Data

1. Connect a saved profile, choose **Browse objects**, select a table or view, and choose **Open Table Data**. Each Data tab has its own database connection. Use the page controls beneath the grid to browse, and **Filter** and **Sort** to narrow or order the query. In a narrow window, select the row to see its fields.
2. Select a cell and choose **Inspect value** to read its native type and captured value. Unsigned integers and fixed-point decimals keep all their digits. SQL NULL, an empty string, zero bytes and values beyond the capture limit appear separately.
3. Double-click an editable field or press F2, change the value and choose **Save cell**. Supported fields include integers, decimals, text, dates and date-times. For a nullable field, check **Set NULL** to set it to NULL. For inserts and deletions on eligible InnoDB tables, review the target, exact values and SQL before applying the changes.
4. The update requires the original key and field value to match. **Keep database values** discards the staged edit after a conflict. **Use current value as base** lets you review a new attempt. A confirmed commit is followed by an exact-key read and a refresh of the displayed page.
5. If the COMMIT reply is lost, choose **Verify on fresh session**. The new connection reads the row without issuing the change again. A match with the proposed value describes what is visible now. The original commit outcome stays unknown.

If the database rejects a sort, the last successful page stays visible when the session is still usable. If a read loses its connection, the page controls disappear. Choose **Open fresh Table Data** to start again when there are no staged changes or unresolved writes. This opens a new tab and leaves the original tab available for reference.

## Browse and edit SQL Server Table Data

In the standalone SQL Server window, Explorer starts folded at 760 px wide or less so the first columns stay visible. Use **Toggle side panel** to reopen it. Choosing the table closes the overlay. Your wider-window preference stays separate.

Select a table in **Explorer**, then choose **Open Table Data**. Use **Filter**, **Sort** and the page controls to browse. Double-click an eligible cell to edit and save it. For inserts or deletions, use **Review changes** to inspect the exact statements before applying one transaction. Identity and generated fields remain read-only in existing rows. Before writing, SQL Server reads the row again and rolls the change back if it changed since it was displayed. The desktop then reports that a captured row changed or disappeared, without showing the current values: refresh the page and edit again.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/sql-server-table-dark.png">
  <img src="../images/sql-server-table-light.png" width="1280" alt="Standalone SQL Server Table Data with sales.orders, native types and the Go to id field.">
</picture>

## Explore the live database diagram

Choose **Database diagram** under the connected database in Explorer or on the SQL Server workbench rail. Where full catalog search is available, **Find any table** searches accessible names as you type, including tables outside the current canvas. Choose a match to center it, highlight it and open its inspector. The finder displays a notice when results reach its limit. Switch between **Diagram** and **Catalog list** to browse the displayed objects. PostgreSQL shows user tables by default and offers **Include system tables**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/postgres-diagram-dark.png">
  <img src="../images/postgres-diagram-light.png" width="1280" alt="PostgreSQL live database diagram with the selected table and its relationships.">
</picture>

Drag a card by its header or focus the move button and use the arrow keys. DataStratum saves placements on this device for each saved profile, database and engine, and for opened SQLite and DuckDB database files. **Reset layout** restores automatic placement. Select a connector to see its ordered foreign-key column pairs. **Show related tables** loads visible tables that reference the selected table or that it references, including tables beyond the current canvas. **Fit visible tables** adjusts the zoom for the tables already on the diagram. It only changes the view: it keeps the related view and the tables you loaded and reads nothing from the database. Choose **Refresh** to read the first tables again. **Back to catalog diagram** returns from the related tables to the previous view. **Load more tables** adds to the diagram until the display limit. **Next tables** moves to another set.

For a writable relational source, expand **Edit structure** in the inspector to rename a table or add a column. Double-click a column name to rename it. Where **Add foreign key** is available, drag a source column to a referenced column or open the form and set the column pairs in order. Choose **Stage change**, then **Review SQL** and **Apply change**. The review shows the database, the native statements and whether applying them commits implicitly, as on MySQL and MariaDB. SQLite may rebuild an eligible table to add a foreign key. DuckDB offers table and column changes on files opened **Read and write**. If the acknowledgement is lost, use **Verify outcome** to inspect the database before another attempt.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/structure-dark.png">
  <img src="../images/structure-light.png" width="1280" alt="Review schema SQL showing the proposed SQLite table rename before it is applied.">
</picture>

| Source | What the diagram shows |
| --- | --- |
| Relational databases | Visible tables, native columns, primary keys and foreign keys from the live catalog, including tables without relationships. |
| MongoDB | **Find collections** searches accessible collection names. Cards show field types from up to four sampled documents per collection and available index and validator metadata. **Open collection validator…** lets authorized users review and apply a supported JSON Schema validator. |
| Redis and Valkey | **Find key groups** searches this SCAN capture. The diagram groups up to 120 observed keys from up to six SCAN batches by native type and the bytes before the first colon. The inspector shows observed counts and up to four example keys per group. A notice identifies a capture that stopped before observing the full keyspace. |
| Parquet | **File diagram** shows the selected file’s fields and native types in the read-only **Parquet schema** view. |

## Export a table

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/export-dark.png">
  <img src="../images/export-light.png" width="1280" alt="Export table dialog for the orders table with format and destination choices.">
</picture>

Open a PostgreSQL table or view and choose **Export…** on its Data toolbar. Select a format and choose **Entire table** or **Rows matching current filters**. **Choose destination…** opens the system Save As dialog. Changing the format requires choosing its destination again. **Start export** reads all matching committed rows visible to the connected role. The export keeps the selected filters and order while you edit, page, or close the Data tab.

| Format | File representation |
| --- | --- |
| Spreadsheet CSV (default) | Adds a leading apostrophe to formula-like headers and text for opening in a spreadsheet. Numeric database columns retain their exact export representation. |
| CSV | Preserves the original headers and text for data exchange. A spreadsheet may evaluate formula-like content. Both CSV options use UTF-8 and CRLF records. SQL NULL is an unquoted empty field. Empty text is a quoted empty field. |
| JSON | A UTF-8 array of row objects. PostgreSQL bigint and exact numeric values use strings. SQL NULL is JSON null. |
| Parquet | Typed columnar row groups. Fixed-scale PostgreSQL numeric values with a representable precision up to 38 use DECIMAL. Timestamps with a time zone use UTC-adjusted microseconds. |

Each format shows its availability for the table’s visible columns. A value that cannot be represented ends the job with an explanation. **Activity** shows how many rows and bytes the writer has flushed, including while it waits for more rows. **Cancel export** asks PostgreSQL to stop the dedicated read. An export does not start, and stops as **Cancel export** does, if the destination volume would have less than 1 GiB free; the job then fails, names the free space, and removes its temporary file. On Windows this check does not run. **Cancelled** confirms that the read has ended and the temporary file is gone. The job keeps the final counters in **Activity**. If the server stops responding, **Interrupted** records the uncertainty and preserves the existing destination. Once publication starts, the job reports the file outcome. Use **Check local files** after a restart to verify a destination or identify a partial file for cleanup. Local history keeps filter columns and operators. Filter values are visible during the originating desktop session.

Closing the window that started a running export asks first. The export keeps running and saves its file after the window closes, unless that window is the last workbench window: closing the last window quits DataStratum, and the question says so. Quitting also asks first, even when no window is open; choosing **Keep running** when no window is open opens a new window, whose **Activity** lists the export. Quitting anyway cancels every running export as **Cancel export** does; an export that is already saving its file finishes. DataStratum waits at most 2 seconds for them to stop. An export that has not confirmed its cancellation by then is shown as **Interrupted** the next time DataStratum starts. This includes exports started from a SQL editor, **Run and export** among them: for those, quitting also asks the database to cancel the statement (see [the SQL editor](sql-editor.md)). An export that starts just as you quit is either cancelled with the rest or refused before it runs its statement or creates its file. [Limits](../verification/limits.md)
