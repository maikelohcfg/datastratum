# SQLite, DuckDB and Parquet files

Local files open without a server. Existing SQLite and DuckDB databases open read-only by default. Selecting another file resets access to **Read only**. Cancelling the picker keeps the previous selection and its access setting. Parquet files always open read-only.

## Open or create a SQLite file

Choose **SQLite** on Home or in **Explorer → New connection** and use **Choose file…** to select an existing local database. **Open database** opens it read-only by default. Choose **Read and write** before opening when you need write access. If the operating system refuses write access, select **Read only** and open the file again.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/sqlite-open-dark.png">
  <img src="../images/sqlite-open-light.png" width="1280" alt="An existing SQLite file selected with Read only highlighted and Read and write available.">
</picture>

To create an empty database, choose **Create new → Choose location…**, review its path, then select **Create database**. An occupied destination requires a different name. If creation is interrupted, use **Open existing** to inspect the destination.

Expand the file in Explorer and choose **Connection details** to see the selected path, effective access, SQLite runtime, file size at open and local session ID. **Disconnect** closes the file. Opening it again starts with a new system selection. If the file moves or is replaced, return to its details and choose **Choose file again**.

### Create your first SQLite table

A new SQLite database contains no tables or views. For a ready-made example with customers and orders, choose **Home → Try a sample database**. The sample opens separately and leaves your file alone.

To add a table to your own file, check **Connection details** for **Read and write** access. If necessary, disconnect and reopen the file with that option. Choose **New SQL editor** under the file in Explorer, enter the following example and choose **Run statement** once.

```sql
CREATE TABLE products (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL
);
```

After the statement succeeds, choose **Database catalog → Refresh catalog** and select `products`. SQLite uses SQL for table creation. The [visual table designer](./postgresql-schema.md#create-a-postgresql-table) is available for PostgreSQL.

## Browse a SQLite database catalog

Choose a table or view on the connected Home screen or in Explorer to open its first page. Virtual tables point to the catalog. Search the loaded names on Home and press **Enter** when one result remains.

In the shared Explorer, searching a SQLite file filters the objects loaded so far. Choose **Search more objects** to read the next page. Once Explorer has read the last page, an empty search result covers the entire catalog.

Open a SQLite file, expand it in Explorer and choose **Database catalog**. You can also choose **Browse objects** from its connection details. The catalog lists tables, views and virtual tables in `main`. Select an object to inspect its declared column types, NOT NULL flags, primary-key positions and hidden or generated columns. Ordinary tables also show STRICT and WITHOUT ROWID. Use the separate paging controls for objects and columns. **Refresh catalog** starts the list again.

If another connection changes the schema, **Reload objects** reads its current definitions. If the file has moved or been replaced, return to its receipt and choose the file again. A busy database can be retried after its lock is released.

## Run SQL on a SQLite file

Open a file, then choose **New query** from its connection receipt or database catalog. Each query tab opens a separate SQLite connection with the access chosen in the system file workflow. The tab opens with an empty draft.

**Run statement** executes the statement under the caret. Select one or more complete statements to use **Run selection**, or use **Run all** to execute the whole tab in order. Trigger bodies count as one statement. The first error stops the batch and later statements show **Not run**. **Format SQL** reformats supported SELECT text in the selection or whole tab. **Undo formatting** restores the original text and selection.

Select a result cell to inspect its actual SQLite storage class and value. An integer stays exact beyond JavaScript’s safe integer range. Empty text, a zero-length BLOB and NULL have distinct representations. The result controls page through retained rows.

**Transaction** controls the current tab. A busy COMMIT can leave the transaction open. After the competing reader releases its lock, choose Commit or Rollback explicitly. **Cancel** requests interruption of the current run. The statement receipt shows whether SQLite completed or interrupted it. Closing a tab rolls back its outstanding transaction. If a write shows **Outcome unknown**, select **Open fresh query** and verify the expected value before deciding whether to retry. If the file was replaced, return to the connection receipt and choose it again.

## Browse and edit SQLite table data

Select a table or view in **Database catalog**, then choose **Browse data**. Each cell shows its SQLite storage class. **Inspect value** shows the captured value, including exact 64-bit integers and BLOB bytes. Use **Filter rows** and **Sort rows** to control the read.

In a read/write file session, double-click an eligible cell to edit and save it. For row operations, choose **Insert row** or select rows for deletion. **Review changes** shows the file, key, original and proposed values, and the SQL with its bindings. Apply checks the captured rows while holding the write lock.

If another connection has changed the row, inspect the comparison and choose **Use current row as base** or **Discard change**. A confirmed rollback lets you review the proposal again. If the commit acknowledgement is lost, **Verify on fresh session** compares the expected rows with an independent read of the same file. The receipt keeps the original outcome unknown.

## Preview DuckDB databases and Parquet files

On Home choose **DuckDB** or **Parquet**. You can also use **Explorer → New connection → DuckDB** and select **DuckDB database** or **Parquet file**. Choose the local file and confirm **Open database** or **Open Parquet**.

If DuckDB denies write access, select **Read only**, then **Open database** to try browsing. On macOS, writing requires the database, its folder and any adjacent write-ahead log to be private to your account. If another process holds the database write lock, close its connection and retry the same selection. If the source is unavailable, choose the file again before retrying.

After opening a database, select a table on Home or in Explorer to browse its rows. For a Parquet file, select **Browse data** on Home. The file selection alone does not request a data page.

The **Connection** receipt shows the selected file, access, DuckDB version and session. For a database, choose a base table in the main schema and select **Preview rows**. For Parquet, **Preview rows** reads the one selected file in a temporary in-memory workspace. The preview retains up to 25 rows and 128 KiB of encoded values, preserving exact BIGINTs, decimal scale, NULL and empty text. Changing tables clears the previous sample. If the file moves or is replaced, return to the picker with **Choose file again**. **Disconnect** releases the source and its preview.

Choose **Browse data** for filtering, sorting and paging. A DuckDB database opened **Read and write** supports single-cell saves and reviewed inserts and deletions on eligible keyed tables. Parquet browsing and its **File diagram** are read-only.

## Query a DuckDB table or Parquet file

[Query a Parquet file without importing it](https://www.youtube.com/shorts/XZyPWeo3YT4) (YouTube, 0:38)

On a **Connection** receipt, select a database table or open a Parquet file and choose **New query**. The editor opens with an unsent SELECT for that table or for the Parquet relation `selected_file`. Each query tab keeps its original relation. You can return to **Connection**, choose a different table and open a second tab.

Use **Run statement** at the cursor, **Run selection** after selecting complete statements, or **Run all** for the whole tab. **Format SQL** reflows a supported draft or selection. **Undo formatting** restores its text and selection. The read-only editor supports column projections, filters, ordering, limits and aggregates such as COUNT and SUM over the selected relation.

Each statement has its own outcome, retained result and messages. Use **Inspect value** to see a cell's exact representation. **Cancel** targets the running tab. A current statement can finish before the interrupt arrives, and the batch records which later statements stayed unsent. If the selected file changes, the editor withdraws results and keeps the draft available. **Open connection receipt** returns you to file selection.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/parquet-sql-dark.png">
  <img src="../images/parquet-sql-light.png" width="1280" alt="DuckDB query using the selected_file relation and a read-only Parquet result.">
</picture>

## Join a DuckDB table with a Parquet file

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/analytics-dark.png">
  <img src="../images/analytics-light.png" width="1280" alt="Local analytics showing the joined data, grouping controls and chart.">
</picture>

Choose **Tools → Join DuckDB & Parquet → New analytics workspace**. Choose a Parquet file and a DuckDB database in either order. For the database, select a base table. Review the native columns and the name for each copy, then choose **Copy dataset**. The review shows the rows and disk the source's metadata predicts and the space left in the workspace. The prediction is often several times the size the copy takes, so a copy that may not fit is only flagged; you can still start it. Every row is copied, with the count shown as it goes, into a temporary DuckDB file in DataStratum's private state folder.

A workspace may use up to 64 GiB of disk. Before each block of 2,048 rows, a copy checks the folder. It stops and is discarded when the folder, plus what DuckDB may still write into the file at once, would pass 64 GiB, or when free disk less that amount would fall under 2 GiB. What DuckDB may still write is what it holds in memory (at most the workspace's memory limit, including an earlier copy that is still only in its log) and what it has spilled, with an eighth more for the log it writes at the end. On 1 KiB text rows that log was measured at about 1% above what DuckDB held; the eighth is a margin, not a proof. A small copy therefore needs little free disk above the 2 GiB, and the copy review shows the same room. A single block of very wide rows can still go past these limits by its own size. When a copy stops, the message says whether the 64 GiB budget or free disk stopped it and, for free disk, how much the copy needed.

After a copy finishes, DuckDB moves it from its log into the workspace file, which briefly needs the log's size once more. When that does not fit, the copy stays in the log, readable as usual. The move is tried again before the next copy, and closing the workspace does not make it. Until the move, a copy's size on disk is its log's size. A join may write temporary files only up to the space left under both limits, and stops if it needs more. A discarded copy's disk stays in use until the workspace closes.

The workspace file holds full copies of the copied data in DataStratum's private state folder until the workspace closes. Backup tools that include that folder, such as Time Machine, may copy it. **Cancel** stops a copy and discards it. Once the copy completes, DataStratum releases that source file. The copy remains usable if the file moves or closes.

Select an equality column on each input with matching DuckDB types. Choose the numeric column to sum from the Parquet copy and the grouping column from the database copy. **Run join** shows a bar chart, an exact **Chart data** table, **Joined rows**, and the generated **SQL**. The join covers every copied row and reports how many rows matched; **Joined rows** shows the first 1,000 of them in key order, and the chart allows up to 1,000 groups. The integer and decimal labels retain their full precision. NULL and empty text have distinct labels. A limit or interruption discards the pending output. **Cancel** waits for DuckDB's receipt, including when the job finishes first.

**Save definition** keeps the query, aliases, expected column names and types, and chart settings on this machine. Closing the workspace releases the copies and results and deletes its file. Files left by a crash are deleted the next time DataStratum starts. Reopen the saved definition from **Tools → Join DuckDB & Parquet**, choose both sources again and check their schemas, then explicitly run the join.
