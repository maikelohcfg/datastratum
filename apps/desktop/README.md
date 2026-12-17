# <img src="src/brand/datastratum-icon.svg" alt="" width="40" height="40" /> Native desktop workbench

Start with **Try a sample database → View orders** on Home. The [first steps guide](../../docs/getting-started.md) walks through filtering, editing, exploring relationships and resetting the sample. It uses a temporary SQLite file on this device.

For a file of your own, choose **Open a file** on Home. For a database server, choose **Create a connection**. Explorer keeps open databases in the same window. **Find a command** and the desktop menus open saved schema snapshots, local analytics, export plugins and AI integrations.

The desktop runs in the system WebView. Rust manages profiles, credential references and database sessions. [Approved Cobalt concept](../../docs/design/workbench-shell-v2/review.md) · [DataStratum brand](../../docs/design/brand.md)

## Build locally

Use Node 24.21.0, pnpm 9.15.0 and the toolchain pinned in the repository. Install the system dependencies for the target desktop. Windows requires the C++ desktop build tools and WebView2. macOS requires the Xcode command-line tools. Linux requires WebKitGTK 4.1 and the native development packages for the target distribution. [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

Run these commands at the repository root.

```sh
pnpm install --frozen-lockfile
pnpm desktop:build
pnpm tauri dev
```

The Vite development server binds to the loopback address on port 1420. The packaged application reads its bundled assets locally.

## Use a saved PostgreSQL profile

1. In **Explorer**, choose **New connection → PostgreSQL**. Enter a profile name, environment, database host, port and user. You can also set an initial database. **Transport & trust** shows the logical hostname that PostgreSQL TLS must verify against the operating system’s trust store.
2. For a tunneled connection, enable **Use bastion** and enter its host, port and SSH user. Install OpenSSH’s `ssh` and `ssh-keyscan` and load the login key into your local SSH agent. On first use, choose **Test connection** to inspect the presented ED25519 host key. Obtain the full SHA256 fingerprint independently from the bastion administrator, then use **Compare and trust this host**. The pin applies to that bastion host and port on this device. A changed key blocks the connection. With verified TLS, PostgreSQL checks the logical database hostname through the tunnel.
3. **Test connection** reads catalog metadata, reports any error and closes its temporary session. **Save profile** persists the settings locally. Choose **Connect** to open the saved revision. Explorer lists visible objects, and the footer shows the active session and transaction state.
4. Open the **…** menu beside a saved connection and choose **Edit profile** to inspect or edit it. **Disconnect** releases its active session and enables editing. The command palette also offers **Disconnect current session**, including for sessions opened from the launcher. Each open connection holds a separate database session for each SQL or Data tab. Up to 20 such PostgreSQL sessions are shared by all open connections. [Approved profile design](../../docs/design/connection-setup-v1/review.md)

**Open native entry** opens the operating system’s protected password field for the displayed database target. Choose device storage or **This session only**. A new or edited draft shows **Credential ready for this target** until you save it. An unchanged saved profile can receive an immediate credential update or a session-only override that expires when the app exits. When the profile reports **Credential outcome unconfirmed**, choose **Check status** to reconcile the original native item. [Native credential approval](../../docs/design/native-credential-v1/review.md) · [Platform verification](../../docs/verification/m0.md)

## Route a MySQL, MariaDB, MongoDB, Redis or Valkey profile through SSH

Saved MySQL, MariaDB, MongoDB, Redis and Valkey profiles can use the same bastion settings and host-key trust as PostgreSQL. SQLite and DuckDB open local files and have no SSH option.

1. Create or open the profile and enter the database **hostname as the bastion resolves it**, its port and the database credentials as usual. Choose the CA in **Transport & trust** when the server uses a private one.
2. In **Transport & trust**, turn on **Use bastion** and enter the bastion host, SSH port and SSH user. Load the SSH login key into your local SSH agent. DataStratum asks the agent for a public-key login only. It does not take SSH passwords or key files.
3. Choose **Test connection**. On first use, the receipt shows the bastion’s ED25519 fingerprint. Compare it with one obtained independently from the bastion administrator, enter it and choose **Compare and trust this host**. The pin covers that bastion host and port on this device, for every profile that uses it.
4. Test again, then save. **Connect** opens the workspace through the bastion.

Each database session opens its own private OpenSSH channel. This includes MySQL and MariaDB query and Data tabs and their control connections, SQL Server TDS sessions, MongoDB’s monitoring and pooled connections, and every Redis or Valkey socket. When using verified TLS, the driver checks the certificate against the profile’s database hostname and CA. MongoDB connects to the one saved server only, so topology discovery cannot reach other hosts through the bastion. A changed bastion key blocks every new session with **SSH host key changed** until you review the profile. If the bastion drops, the affected session reports a connection failure. Nothing is resent automatically. Disconnecting or quitting closes the session’s channels and its private loopback listener. [Verification](../../docs/verification/ssh-all-engines.md)

## Work with several connections

On first launch, choose **Create a connection** on Home or **New connection** in Explorer. If you already saved a connection, select its name in Home or Explorer and press **Enter**, or click **Connect**. Check the server and environment first. Connecting opens the session without running an editor statement. If setup needs attention, check the error and open **Edit profile**.

Right-click a connection or use **…** or **Shift+F10** to manage it. Disconnect before changing the profile, renaming it or removing it. **Remove saved connection** asks for confirmation before it removes the local profile and its attached credential. The database and its contents stay intact.

Use **SQL** to switch editors or choose **New SQL** for a database. **Activity** shows local export jobs and transfer receipts. Running jobs can outlive the tab where you started them. Check the target, progress and outcome before repeating a task.

Use **Find a command** or the desktop menus to open less frequent tools. **Tools → Join DuckDB & Parquet** combines two local copies and can chart totals. **Tools → Export formatters** manages optional export packages. **Tools → AI integrations** lets you pair an app and review or revoke access. Pairing alone grants no database access.

Drag the right edge of Explorer to see longer names. You can also focus the **Explorer width** separator and use the arrow keys. The workbench remembers the width and adjusts it to fit smaller windows.

Explorer shows the saved servers in one tree. Connect a server and expand it to see the databases visible to the login. Expand a database to browse its schemas, tables, collections or keys, as supported by the engine. If a login can use a known database but cannot list it, enter its name directly. Standalone Redis and Valkey take a logical database number.

On PostgreSQL, a connection opened with `--connect-env` browses the schema selected at launch. Connect through a saved profile to discover and capture other schemas from the same workbench.

If two files share a name, check the displayed path before you edit or run a query. Opening a query or data view creates a document for that server and database. Selecting a different node in Explorer chooses the target for new work. Look at the document's target before running SQL or applying a change. Its session, transaction and pending edits stay attached to that target while you browse elsewhere. Choose **Open in New Window** when you want another workbench.

A failed lookup in Explorer checks the affected session. If it is still open, **Retry** repeats the lookup and returns focus to the search or branch. If the server connection has closed, look under **Database sessions** for databases that still have their own sessions. Check the server and environment below each database name. Open the saved profile and choose **Connect** to restore the server tree. To release an individual session instead, use the disconnect button beside that database and review which documents will close.

Choosing **Disconnect** on a server ends its database sessions. A PostgreSQL close is confirmed when the server acknowledges the end of the session. If a connection drops with a statement in flight, inspect its outcome before retrying. The desktop shares its PostgreSQL editor and background job limits across open connections. [Session lifecycle](../../docs/adr/0022-sessions-and-transactions.md) · [Server profiles](../../docs/adr/0023-server-explorer.md)

When you close a window, DataStratum checks for unfinished work across its open connections. **Keep editing** or **Escape** returns to the draft. **Discard and close** abandons unsaved work. Quitting the whole app can affect other windows too. On macOS, **⌘Q**, **Quit DataStratum** in the app menu, **Quit** in the Dock and logging out ask the same questions. With unfinished work or running scheduled jobs, macOS cancels the logout or restart so that you can decide. If the window does not show the question within a few seconds, because it stopped responding, DataStratum asks in a system dialog. Its default answer keeps your work. Running scheduled jobs have a separate prompt. Open transactions may roll back on disconnect. If you lose the connection while saving, check the database before trying again. This prompt cannot protect against a crash.

### Choose encryption and authentication

Saved network profiles default to verified TLS. Select **Plain text** for a server that expects an unencrypted database connection. Test and Connect use the same selection. Configure the SSH route separately when you connect through a bastion.

Select the authentication your server expects. MongoDB, Redis and Valkey support **No authentication**. PostgreSQL, MySQL and MariaDB keep the database username for passwordless connections. SQL Server uses SQL login passwords. Enter required passwords through the native prompt.

Connect to a saved server once, then open any database your account can access from the Explorer. Existing profiles reuse their saved login automatically. If the server denies access to a database, your other open databases stay connected.

## Use the SQL workspace

For PostgreSQL, expand the database in Explorer and choose **New SQL editor**. Check the **Run on** label beside the query actions. Every new SQL tab opens a separate session on that connection. Changing tabs preserves its transaction, temporary tables, draft and most recent run while the tab is open. The footer and execution toolbar identify the active target.

| Action | Behavior | Keyboard |
|---|---|---|
| Run statement | Execute the complete statement at the cursor. | ⌘/Ctrl+Enter |
| Run selection | Execute one or more complete highlighted statements in source order. A partial statement is identified in the editor. | ⌘/Ctrl+Enter with a selection |
| Run all | Execute the entire active tab, including when text is selected. | ⌘/Ctrl+Shift+Enter |
| Estimate | Get PostgreSQL's estimated plan for the current statement or one complete selection. | Tab to **Estimate**, then Enter |
| Format SQL | Reformat the selection, or the whole draft with an empty selection. One Undo restores the previous text. | Shift+Alt/Option+F |

To run only the statement at the cursor while text is selected, open the Run menu and choose **Run current statement**, or press ⌘/Ctrl+Alt+Enter.

Choose a numbered statement under **Results** to inspect its typed rows and page through stored data. **Inspect value** shows the complete selected value. **Messages** shows the command tag, affected rows or SQLSTATE when available. The database grants for the connected account apply to every submitted command.

**Transaction** provides Begin, Commit and Roll back for this editor. Under PostgreSQL autocommit, earlier statements may have committed when a later command fails. The workbench stops sending subsequent statements after failure or cancellation. If an acknowledgement is lost, use a fresh editor to check the database outcome before considering another execution.

Revision 2 supports PostgreSQL 16 sessions using UTF-8 and standard-conforming strings. The draft limit is 512 KiB and the batch limit is 128 statements. Use a compatible client such as psql for psql commands and inline COPY data. SQL tabs start in memory. A saved profile can keep individual drafts on this device. [Approved concept](../../docs/design/sql-workspace-v2/review.md)

### Export SQL results

Open a completed result in PostgreSQL, MySQL, MariaDB, SQLite, DuckDB or SQL Server. Choose up to 1,000 rows per page and enter a page number to jump through a large result. Wide rows can reduce the number shown per page. DataStratum keeps captured rows in bounded native storage and spills larger captures to private temporary files.

Choose **Export loaded rows…** for the selected result set. **Entire result** writes every row from the original run, even if the source data has changed. **Current page** writes the exact page you are viewing. If a capture limit was reached, DataStratum marks the result as partial and lists the export scopes still available. Pick CSV, Spreadsheet CSV or JSON and choose the destination before starting.

**Run and export…** starts a separate execution. When the captured result is incomplete, **Run again and export all rows…** also starts a separate execution. The rows could have changed since the previous run. Only rerun SQL whose effects you understand. Review the current statement or one complete selected statement, choose a destination, and confirm to run it on the editor's session and stream its first result set to the file. SQL Server uses one T-SQL batch. Standard transaction and permission rules apply. A file error and a database outcome appear in their respective receipts.

CSV keeps duplicate headings in order. JSON needs unique headings and preserves exact numeric values as strings. The query result formats remain bounded by native protocol and writer limits. Parquet requires a lossless declared column schema and remains available for qualifying table exports.

### Use SQL parameters

1. Type a query such as `SELECT :amount::numeric AS amount, $1::text AS note;`. Choose **Run statement**, **Run selection**, or **Run all**. The inspector lists the parameters used by those statements and the lines where they occur. **Parameters** also opens the inspector for setup before a run.
2. Enter the exact text for each value. Choose **Empty text** to bind a zero-length string or **SQL NULL** to bind a null. Typing a decimal such as `9007199254740993.0700` preserves all its digits. A repeated key uses the same value in every statement in the reviewed scope.
3. Choose the inspector’s **Run statement** or **Run N statements** to execute. **Keep editing** dismisses the review and retains the values in this tab. Changes to the SQL, execution range or active tab expire a pending review. Choose **Review again** to inspect the current scope.

Values live in the editor session’s memory. Closing the tab or replacing the connection clears them. PostgreSQL resolves each parameter’s type when it prepares the statement. If **Messages** shows SQLSTATE `42P18`, use an explicit cast such as `:term::text` where appropriate. [Approved inspector](../../docs/design/sql-parameters-v1/review.md) · [Binding limits and verification](../../docs/verification/sql-parameters.md)

### Inspect a PostgreSQL estimated plan

1. Place the cursor in one statement or select one complete statement. Choose **Estimate**. For example, try `SELECT id, total FROM public.orders WHERE customer_id = :customer_id::bigint` on the development fixture. Supply `16` and choose **Estimate statement**. The database plans the statement on this editor's connection.
2. In **Plan**, select a node to see the relation or index, startup and total costs, estimated rows and average row width. Costs use PostgreSQL planner units. Use the arrow keys to move through the tree, Left or Right to collapse and expand, and Enter for details. **Estimated statement** shows the SQL and range used for that estimate.
3. Switch back to **Results** or **Messages** to inspect the previous SQL run. Editing the SQL, changing the reviewed range or changing a bound value marks the plan as an earlier estimate. Choose **Estimate again** to request the new plan.

The action supports queries, including VALUES and CTEs, and PostgreSQL INSERT, UPDATE, DELETE and MERGE. The workbench uses `EXPLAIN (ANALYZE FALSE, FORMAT JSON)`. Cancelling an active estimate displays the confirmed outcome when PostgreSQL replies. [Estimated plan verification](../../docs/verification/sql-estimate.md)

### Reopen a query from history

1. Choose **SQL → Query history** on a connected PostgreSQL workbench. Choose **Set up recording…** to enable local recording for this connection revision. Select 1, 7 or 30 days. Recording starts with the next SQL run.
2. Select a statement to see its execution outcome, originating editor session and position in the run. **Not run** identifies a statement that never reached execution. **Outcome unknown** calls for checking database state in a fresh session before retrying a write. A completed statement inside a transaction still depends on that transaction's commit or rollback.
3. Choose **Open as SQL draft** on a receipt that has a template. The new tab contains the statement structure, original parameter keys and fresh placeholders for supported literals. Enter the values you want to use and explicitly choose Run. Statements that cannot safely produce a template still have an outcome.

Identifiers such as table and column names can appear in a saved template. Comments, original literal values, bound values and results are excluded. **History settings** controls retention and clearing. Turning recording off removes this revision's entries. Reconnecting the same saved profile after a restart restores its history. Editing the saved profile starts a separate revision. The environment launcher creates a new connection identity each time it starts. [Design approval](../../docs/design/sql-history-v1/review.md) · [History verification](../../docs/verification/sql-history.md)

### Keep and recover private SQL drafts

1. Connect using a saved PostgreSQL profile. In the SQL tab you want to keep, choose **Keep draft on this device…** and confirm **Keep draft**. DataStratum saves the exact editor text, including comments, incomplete statements and typed literals. Anyone using your device account can read it. The other SQL tabs keep their existing storage choice.
2. Edit normally. **Saved on this device** confirms the latest save. If a save was interrupted, **Check device copy** reads the native record. If another window saved a different edit, **Compare copies…** shows both texts. **Keep separate copy** preserves your version as a new draft.
3. After restarting, reconnect the saved profile and choose **SQL → Private drafts**. Select an entry and choose **Open in SQL editor**. The SQL opens unsent, with empty parameter values and results and an idle transaction. **Focus open editor** returns to a draft already open in this workbench.
4. **Remove…** deletes the selected device copy. An open tab keeps its current text in memory. After a profile change, **Earlier revisions** lets you read, copy or remove the SQL saved against the old settings. Editors opened through the environment launcher are temporary. [Design approval](../../docs/design/sql-drafts-v1/review.md) · [Verification](../../docs/verification/sql-drafts.md)

## Use Table Data

Open a PostgreSQL table’s **Data** tab from Explorer. On MySQL, MariaDB and SQL Server, choose **Open Table Data** for the selected object. In a SQLite catalog or DuckDB connection receipt, choose **Browse data**. A Parquet file also supports **Browse data** in a read-only grid.

Right-click an Explorer object or press **Shift+F10** to open its actions. Depending on the object, the menu offers **Open Table Data**, **Open collection**, **Show in diagram** or **Copy qualified name**. Where available, **Reveal in Explorer** in a tab’s action menu or the diagram inspector returns to the corresponding object.

Use **Filter** and **Sort** on supported relational columns. Active filter and sort chips let you edit or remove individual conditions. From a column menu, choose **Filter this column…**, **Sort ascending** or **Sort descending**. A supported cell menu offers **Filter by this value…** or **Filter by SQL NULL…**. Drag a column header to reorder it, press **Alt+Left Arrow** or **Alt+Right Arrow** on a focused header, or use **Move column left** and **Move column right** in its menu. **Reset column order** restores the catalog order.

To find a field in a wide table, type a name or unique fragment in **Jump to column**. Drag the edge of a header to resize it, or double-click the edge to fit. Pin or unpin important columns from the header menu. Use **Grid layout** to hide fields or switch to compact rows. Hiding a field here leaves it in the query, so its filters, sort and edit eligibility stay intact. When a source exceeds the engine’s read limit, choosing a smaller set of columns to load can make the result read-only.

Choose **Rows per page** beside **Previous** and **Next**. The default is 100. Choose 25, 50, 100, 250, 500 or 1,000. A new page size starts a new read from page 1. MySQL and MariaDB can combine several reads into one page on keyed InnoDB tables. If the data limit is reached before the requested count, the footer shows how many rows loaded. **Next** continues after the last displayed row. A large page can take several steps to read.

The footer shows positions in the current sort order. Use **First**, **Previous** or **Next** to browse. When a table has a stable key, type a page number and press **Enter** or choose **Go**. A jump does not count rows.

Choose **Count matching rows** to get an exact total for the current filters. You can **Cancel count** while it runs. On keyed tables the footer then shows the page total and enables **Last** when it can reach the last page. Direct jumps and **Last** can skip at most 500,000 rows. For tables without a stable key, browse sequentially. To see the newest records first, sort by a creation timestamp in descending order.

The count describes the data when the count ran. Other sessions can change the table. Refresh and count again for an updated total.

When Table Data shows **Best-effort paging**, each page reads the current source at a bounded offset. Tied sort values or changes to the source between reads can repeat or skip rows. Sorting on distinguishing columns helps. Keyless tables and views support browsing, filtering and sorting. Table Data explains why row changes are disabled. Parquet sources are read-only.

In **Filter**, search for a column by name or data type. The available comparisons depend on the field and engine. **Between** includes both bounds. Date and time controls let you pick a value or type it precisely. Use **Add filter** to narrow the result further. Rows must match every condition.

In **Sort**, choose the first column and direction. Add a second column to break ties. The numbered rows show priority. Move a row up or down to change it, and choose where SQL NULLs appear for nullable columns. Removing all rules and applying restores the default order.

Double-click an editable cell or press **F2**. Check the field and row shown in the editor. Choose **Save cell** or press **⌘+Enter** on macOS or **Ctrl+Enter** on Windows and Linux to save that value. You can also use **⌘+S** or **Ctrl+S** in the editor. Press **Escape** to cancel. Moving focus does not write to the database. On a connection marked **Production**, review the change and confirm before it is applied. For long text, choose **Expand editor**. On a nullable field, **Set NULL** is different from clearing a text value.

Choose **Insert row** and type directly into the fields. Required fields come first. Search by name or type, or choose **Set** to check the fields you have filled. Changing the search preserves your entries. Leave optional fields untouched to omit them, or explicitly choose **SQL NULL** or **Empty text** where supported. **Review insert** opens the changes for confirmation. Check the target and all listed changes before saving. For deletions, select rows with the row checkboxes. The engine, permissions, field types and available row identity determine which actions are enabled.

### PostgreSQL Table Data

Select a table or view in **Explorer**. **Data** shows the columns visible to the current role. **Structure** shows their native types and editing capabilities. If a read retires the session, **Reopen Data tab** opens a fresh session while you can still inspect or discard the old draft. The tab has its own connection to PostgreSQL. The target bar identifies the database role, and the footer identifies the Data session.

- **Browse.** Use **Filter** and **Sort** to change the native query. A primary key or an eligible non-null unique index supplies a stable tie-breaker. **Next** and **Previous** move between bounded reads. **Inspect value** shows the full value received for the selected cell. The foreign-key arrow opens the related object on a separate session and **Back** returns to the original tab.
- **Edit a whole row.** Select a cell and choose **Edit row** or **Delete row**, or choose **Insert row**. Changes from the row form stay in the tab until Apply. The form distinguishes an omitted field, an explicit SQL NULL and an empty string. Writability depends on relation type, reliable identity, supported field types and the current role.
- **Apply.** Choose **Review changes** to inspect the target, statement order, parameterized SQL and exact bound values. **Apply** submits that reviewed batch once in one transaction. A committed receipt includes the affected row count for each statement.
- **Resolve a conflict.** A changed row rolls back the group. **Resolve conflict** compares the original, the current visible row and the staged values. **Rebase draft** captures a new version and requires a new review. A deleted or newly invisible row can be discarded from the draft.
- **Check an uncertain commit.** If the server’s commit acknowledgement is lost, **Verify on fresh session** looks up the reviewed keys through a new connection to the same target. The original receipt remains unknown. A server-generated key that was never returned is marked unavailable for verification. Complete this check before closing the affected tab. The private journal retains operation status while row contents and review parameters live in the open session.

[Approved Table Data concept](../../docs/design/table-data-v1/review.md) · [Local verification](../../docs/verification/table-data.md)

## Explore the live database diagram

Choose **Database diagram** under the connected database in Explorer or on the SQL Server workbench rail. Where full catalog search is available, **Find any table** searches accessible names as you type, including tables outside the current canvas. Choose a match to center it, highlight it and open its inspector. The finder displays a notice when results reach its limit. Switch between **Diagram** and **Catalog list** to browse the displayed objects. PostgreSQL shows user tables by default and offers **Include system tables**.

Drag a card by its header or focus the move button and use the arrow keys. DataStratum saves placements on this device for each saved profile, database and engine, and for opened SQLite and DuckDB database files. **Reset layout** restores automatic placement. Select a connector to see its ordered foreign-key column pairs. **Show related tables** loads visible tables that reference the selected table or that it references, including tables beyond the current canvas. **Fit visible tables** adjusts the zoom for the tables already on the diagram. **Back to catalog diagram** returns from the related tables to the previous view. **Load more tables** adds to the diagram until the display limit. **Next tables** moves to another set.

For a writable relational source, expand **Edit structure** in the inspector to rename a table or add a column. Double-click a column name to rename it. Where **Add foreign key** is available, drag a source column to a referenced column or open the form and set the column pairs in order. Choose **Stage change**, then **Review SQL** and **Apply change**. The review shows the database, the native statements and whether applying them commits implicitly, as on MySQL and MariaDB. SQLite may rebuild an eligible table to add a foreign key. DuckDB offers table and column changes on files opened **Read and write**. If the acknowledgement is lost, use **Verify outcome** to inspect the database before another attempt.

| Source | What the diagram shows |
| --- | --- |
| Relational databases | Visible tables, native columns, primary keys and foreign keys from the live catalog, including tables without relationships. |
| MongoDB | **Find collections** searches accessible collection names. Cards show field types from up to four sampled documents per collection and available index and validator metadata. **Open collection validator…** lets authorized users review and apply a supported JSON Schema validator. |
| Redis and Valkey | **Find key groups** searches this SCAN capture. The diagram groups up to 120 observed keys from up to six SCAN batches by native type and the bytes before the first colon. The inspector shows observed counts and up to four example keys per group. A notice identifies a capture that stopped before observing the full keyspace. |
| Parquet | **File diagram** shows the selected file’s fields and native types in the read-only **Parquet schema** view. |

## Build a PostgreSQL query

1. Open a table or view in **Explorer** and choose **Query builder** on its Data tab. The draft starts with the first visible field and a limit of 100 rows.
2. Choose **Add join** to follow an outgoing foreign key. An **INNER** join keeps matching rows. A **LEFT** join also keeps source rows with no related match. Composite keys use all the column pairs shown.
3. Use **Add column** to select fields or aggregates and give them output names. The arrows change their order. **Add filter** combines typed conditions with AND. Choose **IS NULL** to match a database null or enter an empty value to match empty text.
4. **Edit options** controls grouping, sort direction, NULL placement and the row limit (1–1,000). An aggregate groups by the other selected plain fields. The preview shows the generated SQL and the PostgreSQL type of each output. If access changes, choose **Reload available fields** to refresh the catalog for the current login.
5. Choose **Open in SQL editor** to make an editable copy on its own connection to the same target. Use the ordinary SQL workspace to format the query and run a statement, a selection or the whole tab. You can return to the builder and make another copy. Each SQL tab keeps its own edits, results and transaction when you close the builder.

[Approved visual concept](../../docs/design/query-builder-v1/review.md) · [Query builder verification](../../docs/verification/query-builder.md)

## Export a table

Open a PostgreSQL table or view and choose **Export…** on its Data toolbar. Select a format and choose **Entire table** or **Rows matching current filters**. **Choose destination…** opens the system Save As dialog. Changing the format requires choosing its destination again. **Start export** reads all matching committed rows visible to the connected role. The export keeps the selected filters and order while you edit, page, or close the Data tab.

| Format | File representation |
| --- | --- |
| Spreadsheet CSV (default) | Adds a leading apostrophe to formula-like headers and text for opening in a spreadsheet. Numeric database columns retain their exact export representation. |
| CSV | Preserves the original headers and text for data exchange. A spreadsheet may evaluate formula-like content. Both CSV options use UTF-8 and CRLF records. SQL NULL is an unquoted empty field. Empty text is a quoted empty field. |
| JSON | A UTF-8 array of row objects. PostgreSQL bigint and exact numeric values use strings. SQL NULL is JSON null. |
| Parquet | Typed columnar row groups. Fixed-scale PostgreSQL numeric values with a representable precision up to 38 use DECIMAL. Timestamps with a time zone use UTC-adjusted microseconds. |

Each format shows its availability for the table’s visible columns. A value that cannot be represented ends the job with an explanation. **Activity** shows how many rows and bytes the writer has flushed, including while it waits for more rows. **Cancel export** asks PostgreSQL to stop the dedicated read. **Cancelled** confirms that the read has ended and the temporary file is gone. The job keeps the final counters in **Activity**. If the server stops responding, **Interrupted** records the uncertainty and preserves the existing destination. Once publication starts, the job reports the file outcome. Use **Check local files** after a restart to verify a destination or identify a partial file for cleanup. Local history keeps filter columns and operators. Filter values are visible during the originating desktop session. [Verification and supported mappings](../../docs/verification/export-jobs.md)

## Open PostgreSQL from the native launcher

Set `PGHOST`, `PGUSER` and `PGDATABASE` in the native process environment, with `PGPORT` and `PGPASSWORD` as needed. Launch the executable with `--connect-env`. This launch path also accepts a PEM CA file through `PGSSLROOTCERT`. Saved profiles use the system trust store. With a separately managed tunnel, `PGHOSTADDR` can select its TCP address while `PGHOST` retains the certificate identity. Credential values stay outside the WebView. Set `DATASTRATUM_STATE_DIR` to use a separate private state directory for an isolated run.

For a disposable development session, start and seed the repository's local fixtures using the root README. Build the app with the optional loopback-fixture feature and run it under the fixture's restricted reader.

```sh
pnpm tauri build --ci --no-bundle --features fixtures -- --locked
python3 scripts/fixtures/manage.py exec --target development --role reader -- target/release/datastratum-desktop --fixture
```

Use `target/release/datastratum-desktop.exe` on Windows. To verify that the connected React explorer renders actual database metadata, use the same fixture build with the smoke runner.

```sh
python3 scripts/fixtures/manage.py exec --target development --role reader -- node apps/desktop/scripts/native-smoke.mjs target/release/datastratum-desktop --fixture
```

## Package and launch

Build the format for your host from the repository root. To build every installer with checksums and inventories for a release candidate, follow [RELEASING.md](../../RELEASING.md).

| Host | Build command | Package location |
| --- | --- | --- |
| Windows x64 | `pnpm tauri build --ci --bundles nsis -- --locked` | `target/release/bundle/nsis/*.exe` |
| macOS Apple Silicon or Intel | `pnpm tauri build --ci --bundles app,dmg -- --locked` | `target/release/bundle/dmg/*.dmg` |
| Ubuntu x64 | `pnpm tauri build --ci --bundles deb -- --locked` | `target/release/bundle/deb/*.deb` |

`pnpm desktop:smoke <executable-path>` starts the packaged binary with a hidden window. It waits up to 45 seconds for React to mount and call its Rust command. The host returns the dedicated exit code 42 on that path, which the test runner translates into success. Missing assets, WebView startup or IPC failures produce a failed test. A regular launch stays open until the user closes the application.

On macOS, the following runs the built application bundle.

```sh
pnpm desktop:smoke target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop
```

The native workflow tests the package contents. It runs the binary extracted from the Debian package under Xvfb, mounts the macOS disk image and launches its app, and runs the installed Windows binary after a silent NSIS installation. Each job records its environment and uploads the tested package. These are development artifacts. Release signing, notarization and clean-machine certification belong to the release milestones.

The TLS fixture can also launch the normal packaged executable, confirm an actual table rendered for its restricted reader and inspect the private journal afterwards. Run it against the executable inside the mounted macOS DMG or inside the extracted Linux package. For example, a local macOS app bundle can be exercised with the following commands.

```sh
python3 scripts/check-postgres-tls.py --desktop target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop
pnpm --filter @datastratum/desktop exec playwright-core install chromium --only-shell
pnpm desktop:build
pnpm desktop:test
```

The browser suite exercises the bundled React frontend with a test bridge, including profile validation, trust decisions, independent Test and Save actions, active-session editing restrictions, explicit disconnect and pagination. The native TLS fixture exercises the driver against PostgreSQL. Add `--profiles --ssh` to that runner to exercise saved profiles with direct and tunneled database sessions. CI uses disposable fixture databases and builds installable desktop packages. [Result-page IPC benchmark](benchmarks/native-ipc.md)

To exercise the saved-profile workflow in the actual Debian amd64 package, build it and run the accessibility-driven smoke in its disposable desktop.

```sh
python3 infrastructure/linux-smoke/check.py --arch amd64
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --linux-profile-ui
```

The smoke opens the app normally, creates a profile and enters the disposable reader’s password in the GTK protected control. It verifies Test, Save and Connect, opens the fixture table and runs the SQL workspace through its three execution scopes, formatting and Undo. The session-only run checks that the credential expires after restart. A separate desktop with a fresh GNOME keyring saves a device credential and reconnects after restart. PostgreSQL independently records the authenticated TLS sessions. [Focused Linux checks](../../infrastructure/linux-smoke/README.md) · [SQL workspace verification](../../docs/verification/sql-workspace.md)

## Use a saved MongoDB profile

1. Choose **Explorer → New connection → MongoDB**. Enter a profile name, environment, host and port. The default port is 27017. Set an initial database if desired. For a local server without authentication, choose **No authentication**. For a password login, enter its database user. If the user was created in another database, clear **Same as database** and enter its authentication database.
2. Open **Transport & trust** and choose the encryption the server expects. Verified TLS checks the certificate chain and hostname using the driver’s default trusted roots. For a private CA, choose **Choose CA file…** and select a certificate-only PEM file. Inspect its name and full SHA-256 digest. Saving keeps the selected contents locally, so moving the source file later does not break the connection.
3. For password authentication, click **Open native entry**. Check the endpoint, login database, account and trust identity in the native window. Choose device storage to reconnect after restarting the app, or **This session only** to keep the password in memory until exit.
4. **Test connection** authenticates and closes its temporary session. **Save profile** stores the profile locally and works offline. **Connect** starts a fresh session. Expand the server and a database to browse collections. Disconnect before editing the active profile. Changes to the endpoint, user, authentication database, transport or CA require a matching credential for the new target. Display-name and environment changes preserve a matching attachment.

If another app instance changes this profile, reload its current revision before testing or connecting again. A read tied to the earlier revision expires, including its cached document details. [Approved profile design](../../docs/design/mongodb-connection-v1/review.md) · [Verification](../../docs/verification/mongodb-profiles.md)

## Browse a MongoDB collection

Connect through a saved MongoDB profile or use the native launcher. To launch from an environment, start the desktop with `--connect-env --engine mongodb` and set `DS_MONGO_HOST`, `DS_MONGO_DATABASE`, `DS_MONGO_USERNAME` and `DS_MONGO_PASSWORD_FILE`. The port defaults to 27017 and the authentication database defaults to the working database. Override them with `DS_MONGO_PORT` and `DS_MONGO_AUTH_DATABASE`. Use `DS_MONGO_CA_FILE` for a private certificate authority. You can label the launcher target with `DATASTRATUM_CONNECTION_NAME` and set `DATASTRATUM_ENVIRONMENT` to `Development`, `Staging` or `Production`.

Choose a visible collection in **Explorer**. Select a document to see its fields, native BSON types and exact values. **Canonical Extended JSON** opens the textual projection. The **Fields** view uses the original BSON to distinguish a genuine Int64 from an embedded document containing a field named `$numberLong`.

Choose **Filter…** for a literal top-level field and a typed Extended JSON value, or **Find _id…** for an exact document identity. For example, `{"$numberLong":"1"}` matches a BSON Int64 of value 1. A scalar `null` matches a present BSON null. **Sort field** sets the native ordering, with `_id` as the default. **Next page** continues the same read. **Refresh** starts from the beginning. A size or representation limit leaves preceding complete documents available for inspection. A session change requires reopening the read. [Approved workflow](../../docs/design/mongodb-collections-v1/review.md) · [Verification](../../docs/verification/mongo-collections.md)

## Edit a MongoDB document

In the collection grid, double-click an editable cell or press **F2**. Use **Insert document…** to supply typed fields or select documents and choose **Delete selected**. Review the exact document identities and values before applying a change. The server’s grants and the supported BSON types limit the available edits.

1. Open a collection, choose a document with an ObjectId, and select an existing top-level Int64 field in **Fields**. Choose **Edit field…** and enter the signed integer in decimal digits. The editor shows the full value, including digits beyond JavaScript’s safe integer range.
2. Choose **Stage change**, then **Review change**. Check the connection, database user, collection, document ID and exact old and new values. **Apply change** updates that field only if MongoDB still finds the same document and the field retains its original BSON type and value.
3. If another writer changed the field, compare the observed and proposed values. **Reload and edit** reads the document again and keeps the proposed text for another explicit review. A known read-only grant or a confirmed MongoDB denial makes the collection read-only for that session.
4. If MongoDB’s acknowledgement is uncertain, choose **Verify on fresh session**. The workbench independently reads the same field. Finding the proposed value tells you what is stored at verification time. The original attempt retains its unknown outcome. [Approved design](../../docs/design/mongodb-document-edit-v1/review.md) · [Verification](../../docs/verification/mongodb-document-edit.md)

## Run a MongoDB aggregation

1. Open a collection and choose **Aggregation…**. The initial pipeline counts all matching documents in one group. Choose **Edit group** to group by a literal top-level field, such as `tag`. Dots and a leading dollar sign are treated as part of the name.
2. To narrow the input, choose **Add match** and supply a field and one typed value. For example, `{"$numberLong":"7"}` matches BSON Int64 7. Use **Edit sort** for count order and **Edit limit** for the maximum number of output groups, from 1 to 100. The pipeline uses simple collation and orders equal counts by ascending group key.
3. Review **Generated pipeline** and choose **Run pipeline**. Select a result to see its full canonical Extended JSON. Counts retain all Int64 digits. A size or representation boundary stops the read and keeps the complete groups already returned.
4. Changing a stage updates **Draft**. **Last run** shows the pipeline for the earlier result until you run again. Use **Cancel** during a run and wait for the native outcome. If the source session changes, reopen the aggregation on its original target before running it again. [Approved design](../../docs/design/mongodb-aggregation-v1/review.md) · [Verification](../../docs/verification/mongodb-aggregation.md)

## Use a saved Redis or Valkey profile

1. In **Explorer → New connection**, choose **Redis** or **Valkey**. Enter the profile name, environment, hostname and port. Choose the authentication mode and optionally enter an initial logical database. A fresh connection starts in DB 0. A nonzero index requires permission to run `SELECT` on the standalone server.
2. In **Transport & trust**, select plain text or verified TLS. For TLS, keep public certificate authorities or choose a private PEM CA through the native file picker. Verify the displayed SHA-256 fingerprint. The profile stores the selected CA contents on this device.
3. For an ACL login, choose **Open native entry**. Check the engine, endpoint, database, ACL user and trust shown in the protected window. Choose device storage or **This session only**. A session credential must be entered again after restarting the app.
4. Choose **Test connection**. A successful test closes its temporary connection. If the server permits `INFO server`, the receipt shows its reported engine and version. If the command returns `NOPERM`, the receipt identifies the engine as configured only. A server that identifies as a different engine or rejects the requested database cannot connect.
5. **Save profile** stores the settings. **Connect** opens Keys on the saved database. Choose **Start scan** when you want to read keys. Open the saved profile in Explorer to review the connected target and disconnect. Changes to the endpoint, ACL user, transport or CA require a matching credential. [Approved design](../../docs/design/redis-key-connection-v1/review.md) · [Verification](../../docs/verification/redis-valkey-profiles.md)

## Browse Redis and Valkey keys

For an environment connection, launch the desktop executable with `--connect-env --engine redis` or `--connect-env --engine valkey` for a standalone endpoint. The release app verifies the TLS certificate and hostname. It opens logical database 0. Supply these native process settings before starting the app.

| Setting | Purpose |
| --- | --- |
| `DS_KEY_HOST` | Single server hostname or IP address covered by the certificate |
| `DS_KEY_PORT` | Server port, default 6379 |
| `DS_KEY_USERNAME` | ACL username |
| `DS_KEY_PASSWORD_FILE` | File containing the account password. A single final line ending is removed. |
| `DS_KEY_CA_FILE` | Optional PEM certificate authority for a private endpoint |

Choose **Start scan**. **Scan next** requests one more server batch. A batch can be empty and still have a continuation. A key can appear again in a later batch. **Restart scan** begins a new iteration. At a size limit the browser keeps the complete keys it has read while the session is usable. When the account lacks permission for `INFO server`, a sufficiently large unread reply can end the session. A lost session clears its batch and selections. Choose **Open new session**, then **Start scan** to continue on a fresh connection.

Select a key to inspect its exact bytes. **Native type** and **Time to live** show separate server observations. A positive or zero `PTTL` is the remaining time in milliseconds at the time of the read. `-1` means persistent and `-2` means absent. **Inspect again** reads the selected key again. A string preview retains up to 4 KiB. Hex and Base64 preserve every displayed byte, including NUL and invalid UTF-8. The UTF-8 view becomes available when the retained bytes decode strictly.

Use **Filter…** for a native glob, **Find exact…** for a byte-exact name and **Sort this batch** to order the names already returned. **Insert string…** and **Delete selected** open a review before writing. The **Hash fields** tab offers the same lookup and batch sorting controls for field names, plus **Insert field…** and reviewed field edits and deletions.

The desktop uses `SCAN`, `TYPE`, `PTTL` and `GETRANGE` under the configured account. Permission errors identify the affected observation. If the account can read `INFO server`, the workbench displays the detected engine and version. Otherwise it labels the engine as configured. [Approved design](../../docs/design/redis-key-browser-v1/review.md) · [Verification](../../docs/verification/redis-valkey-keys.md)

## Edit a Redis or Valkey string

1. Open **Keys**, start a scan and inspect an existing string. **Edit string…** becomes available when the inspector has the complete value, up to 4,096 bytes, and the account has no known write restriction on that key.
2. Enter the replacement as Hex or Base64. To deliberately write zero bytes, select **Use empty string**. Choose **Stage change**, then **Review change**. Compare the exact key and both byte sequences, and check the environment, endpoint, database, ACL user and session.
3. Choose **Apply change** once. DataStratum watches the key, rechecks its type and original bytes, then replaces it on the same connection. The write retains the expiry in effect when it runs. A persistent key stays persistent. A competing change can abort the write.
4. For a conflict, choose **Inspect again**. An eligible fresh read lets you stage and review a new change. If the connection ended before Apply, open a new session and review the key there. If the server’s acknowledgement was lost, **Verify in fresh session** reads the current bytes independently. The original write keeps its unknown outcome. The fresh read requires the original server run ID to match when available.

Native ACLs govern every command. The guarded edit uses `WATCH`, `TYPE`, `GETRANGE`, `MULTI`, `SET … XX KEEPTTL` and `EXEC`. Conflict cleanup may use `UNWATCH` or `DISCARD`. A fresh observation groups `TYPE` and bounded `GETRANGE` in a read-only transaction so an empty string can be distinguished from an absent key. The same socket then checks `PTTL`. An ACL denial for the expiry leaves the observed bytes available. [Approved design](../../docs/design/redis-string-edit-v1/review.md) · [Verification](../../docs/verification/redis-valkey-string-edit.md)

## Browse Redis or Valkey hash fields

1. In **Keys**, inspect an existing hash, then choose **Browse fields**. The new **Hash fields** tab requests one batch of field names. You can return to Keys and inspect another key while the tab retains its original hash. **Source** shows the exact binary key, database, connection revision, account and session.
2. Use **Scan next** to continue, including after an empty batch with a continuation. **Restart scan** begins again at cursor zero. Results follow server order, and an iteration can return a field more than once. A scan retains up to 256 names, 128 KiB of name bytes, and 4 KiB per name.
3. Click a field or focus it and press Enter to read its current value. The arrow keys move focus without issuing a read. Use Hex, Base64 or UTF-8 for valid text. **Read again** checks the field again. An empty value contains zero bytes. A nil reply means the field or its parent hash may have disappeared.
4. Values over 4,096 bytes show the declared size. With a verified server identity, the list stays usable after the oversized value's dedicated connection closes. If the account could not establish server identity, an oversized reply closes the shared session. **Reopen key session** restores the pinned key and waits for **Start field scan**.

A server must accept `HSCAN … NOVALUES` for field discovery. The account needs `HGET` to read a selected value. Both permissions are evaluated at the time of the request. [Approved visual design](../../docs/design/redis-hash-browser-v1/review.md) · [Verification](../../docs/verification/redis-valkey-hash-browser.md)

## Use a saved MySQL or MariaDB profile

1. In **Explorer → New connection**, choose **MySQL** or **MariaDB**. Enter the hostname, port and database user, plus an initial database if desired. The default port is 3306.
2. Open **Transport & trust** to select plain text or verified TLS. For TLS, use public certificate authorities or select a PEM file of private trust roots. Check the displayed filename and SHA-256 fingerprint. DataStratum saves those certificate bytes locally with the profile.
3. For password authentication, choose **Open native entry** and verify the family, endpoint, database and account in the protected prompt. Choose device storage or **This session only**. A session credential expires when you quit the app.
4. **Test connection** opens a temporary connection with the selected encryption. Expand **Identity details** to inspect the server’s version, distribution comment and selected database. Unknown or conflicting software identity, another database family, or a different selected database blocks admission. The diagnostic includes the native database code and SQLSTATE when available.
5. **Save profile** stores the settings locally. **Connect** opens a fresh session and repeats the checks. The connection receipt shows the server-reported software, hostname, account and saved revision. Choose **Connection profile → Disconnect** to close the session. [Approved visual design](../../docs/design/mysql-mariadb-connection-v1/review.md) · [Verification](../../docs/verification/mysql-mariadb-profiles.md)

## Browse the MySQL or MariaDB database catalog

1. Connect a saved MySQL or MariaDB profile. On the connection receipt choose **Browse objects** to list tables and views visible to your account in that database.
2. Select an object to inspect its structure. The columns show ordinal position, native type spelling, nullability and visible primary-key membership. On a narrow window use **Objects** above the selected table to return to the list.
3. Use the independent object and column pagers to read more. A page contains up to 25 objects or 50 columns. Switching back to the connection receipt keeps your place. **Refresh catalog** clears the selection and reloads the first object page.
4. If an object disappears or its permissions change, refresh the list. If the session closes or the saved revision changes, reopen the saved profile and explicitly connect again. [Approved design](../../docs/design/mysql-mariadb-catalog-v1/review.md) · [Verification](../../docs/verification/mysql-mariadb-catalog.md)

## Run SQL on MySQL or MariaDB

1. Choose **New SQL editor** under the database in Explorer, or **New query** in the connection details or catalog. Each query tab opens a fresh session. Check the server and database beside **Run on**. The footer identifies the editor session, profile revision, autocommit and transaction state.
2. **Run statement** executes the statement at the caret. Highlight complete statements to use **Run selection**. **Run all** sends this tab’s statements in order and stops on an error or a cancellation request. Use ⌘/Ctrl+Enter for the current scope and ⌘/Ctrl+Shift+Enter for the whole tab.
3. **Format SQL** formats the complete selection or the whole draft. The native dialect check validates the replacement before the editor applies it. Undo restores the previous text and selection. The editor understands client-side delimiter lines and checks quoting against the observed session SQL mode.
4. In **Results** or **Messages**, select a statement to inspect its outcome. Results can contain multiple result sets and bounded pages. **Inspect value** shows the exact selected value, including large unsigned integers, high-precision decimals, hex bytes and fractional temporal values. Database NULL, empty text and empty binary have separate representations.
5. The transaction menu acts on the selected tab’s session. **Cancel** requests interruption and waits for the server’s response. If a commit acknowledgement is lost, open a fresh query tab and read the affected row before deciding whether any further action is necessary. [Approved design](../../docs/design/mysql-mariadb-sql-v1/review.md) · [Verification](../../docs/verification/mysql-mariadb-sql.md)

If a query fails or is cancelled before returning a row, **Messages** opens with the outcome and any database error code. For example, error 1242 means a subquery returned multiple rows where SQL expected one value. When the server sends some rows before an error, you can inspect those rows in **Results**. Check the warning before treating them as complete.

## Browse and edit MySQL or MariaDB Table Data

1. Connect a saved profile, choose **Browse objects**, select a table or view, and choose **Open Table Data**. Each Data tab has its own database connection. Use the page controls beneath the grid to browse, and **Filter** and **Sort** to narrow or order the query. In a narrow window, select the row to see its fields.
2. Select a cell and choose **Inspect value** to read its native type and captured value. Unsigned integers and fixed-point decimals keep all their digits. SQL NULL, an empty string, zero bytes and values beyond the capture limit appear separately.
3. Double-click an editable field or press F2, change the value and choose **Save cell**. Supported fields include integers, decimals, text, dates and date-times. For a nullable field, check **Set NULL** to set it to NULL. For inserts and deletions on eligible InnoDB tables, review the target, exact values and SQL before applying the changes.
4. The update requires the original key and field value to match. **Keep database values** discards the staged edit after a conflict. **Use current value as base** lets you review a new attempt. A confirmed commit is followed by an exact-key read and a refresh of the displayed page.
5. If the COMMIT reply is lost, choose **Verify on fresh session**. The new connection reads the row without issuing the change again. A match with the proposed value describes what is visible now. The original commit outcome stays unknown. [Approved design](../../docs/design/mysql-mariadb-table-data-v1/review.md) · [Verification](../../docs/verification/mysql-mariadb-table-data.md)

If the database rejects a sort, the last successful page stays visible when the session is still usable. If a read loses its connection, the page controls disappear. Choose **Open fresh Table Data** to start again when there are no staged changes or unresolved writes. This opens a new tab and leaves the original tab available for reference.

## Open or create a SQLite file

In **Explorer → New connection**, choose **SQLite** and use **Choose file…** to select an existing local database. **Open database** opens it read-only by default. Choose **Read and write** before opening when you need write access. If the operating system refuses write access, select **Read only** and open the file again.

To create an empty database, choose **Create new → Choose location…**, review its path, then select **Create database**. An occupied destination requires a different name. If creation is interrupted, use **Open existing** to inspect the destination.

Expand the file in Explorer and choose **Connection details** to see the selected path, effective access, SQLite runtime, file size at open and local session ID. **Disconnect** closes the file. Opening it again starts with a new system selection. If the file moves or is replaced, return to its details and choose **Choose file again**. [Approved file workflow](../../docs/design/sqlite-file-v1/review.md)

## Browse a SQLite database catalog

In the shared Explorer, searching a SQLite file filters the objects loaded so far. Choose **Search more objects** to read the next page. Once Explorer has read the last page, an empty search result covers the entire catalog.

Open a SQLite file, expand it in Explorer and choose **Database catalog**. You can also choose **Browse objects** from its connection details. The catalog lists tables, views and virtual tables in `main`. Select an object to inspect its declared column types, NOT NULL flags, primary-key positions and hidden or generated columns. Ordinary tables also show STRICT and WITHOUT ROWID. Use the separate paging controls for objects and columns. **Refresh catalog** starts the list again.

If another connection changes the schema, **Reload objects** reads its current definitions. If the file has moved or been replaced, return to its receipt and choose the file again. A busy database can be retried after its lock is released. [Approved catalog design](../../docs/design/sqlite-catalog-v1/review.md)

## Run SQL on a SQLite file

Open a file, then choose **New query** from its connection receipt or database catalog. Each query tab opens a separate SQLite connection with the access chosen in the system file workflow. The tab opens with an empty draft.

**Run statement** executes the statement under the caret. Select one or more complete statements to use **Run selection**, or use **Run all** to execute the whole tab in order. Trigger bodies count as one statement. The first error stops the batch and later statements show **Not run**. **Format SQL** reformats supported SELECT text in the selection or whole tab. **Undo formatting** restores the original text and selection.

Select a result cell to inspect its actual SQLite storage class and value. An integer stays exact beyond JavaScript’s safe integer range. Empty text, a zero-length BLOB and NULL have distinct representations. The result controls page through retained rows.

**Transaction** controls the current tab. A busy COMMIT can leave the transaction open. After the competing reader releases its lock, choose Commit or Rollback explicitly. **Cancel** requests interruption of the current run. The statement receipt shows whether SQLite completed or interrupted it. Closing a tab rolls back its outstanding transaction. If a write shows **Outcome unknown**, select **Open fresh query** and verify the expected value before deciding whether to retry. If the file was replaced, return to the connection receipt and choose it again. [Approved SQLite workspace](../../docs/design/sqlite-sql-v1/review.md)

## Browse and edit SQLite table data

Select a table or view in **Database catalog**, then choose **Browse data**. Each cell shows its SQLite storage class. **Inspect value** shows the captured value, including exact 64-bit integers and BLOB bytes. Use **Filter rows** and **Sort rows** to control the read.

In a read/write file session, double-click an eligible cell to edit and save it. For row operations, choose **Insert row** or select rows for deletion. **Review changes** shows the file, key, original and proposed values, and the SQL with its bindings. Apply checks the captured rows while holding the write lock.

If another connection has changed the row, inspect the comparison and choose **Use current row as base** or **Discard change**. A confirmed rollback lets you review the proposal again. If the commit acknowledgement is lost, **Verify on fresh session** compares the expected rows with an independent read of the same file. The receipt keeps the original outcome unknown. [Approved SQLite Table Data design](../../docs/design/sqlite-table-data-v1/review.md)

## Preview DuckDB databases and Parquet files

Choose **Explorer → New connection → DuckDB**. Select **DuckDB database** or **Parquet file**, choose the local file and confirm **Open database** or **Open Parquet**. Cancelling the picker keeps the previous selection. If another process holds the database write lock, close its connection and retry the same selection.

The **Connection** receipt shows the selected file, access, DuckDB version and session. For a database, choose a base table in the main schema and select **Preview rows**. For Parquet, **Preview rows** reads the one selected file in a temporary in-memory workspace. The preview retains up to 25 rows and 128 KiB of encoded values, preserving exact BIGINTs, decimal scale, NULL and empty text. Changing tables clears the previous sample. If the file moves or is replaced, return to the picker with **Choose file again**. **Disconnect** releases the source and its preview. [Approved DuckDB workflow](../../docs/design/duckdb-local-sources-v1/review.md)

Choose **Browse data** for filtering, sorting and paging. A DuckDB database opened **Read and write** supports single-cell saves and reviewed inserts and deletions on eligible keyed tables. Parquet browsing and its **File diagram** are read-only.

The build prepares the checksum-pinned DuckDB 1.4.2 C runtime for the target OS. To prime a build without network access, run `python3 scripts/prepare_duckdb.py` once while connected. For a cross-build, pass the Rust target triple with `--target`. The desktop package includes the runtime and its notices. [Build preparation](../../scripts/prepare_duckdb.py)

## Query a DuckDB table or Parquet file

On a **Connection** receipt, select a database table or open a Parquet file and choose **New query**. The editor opens with an unsent SELECT for that table or for the Parquet relation `selected_file`. Each query tab keeps its original relation. You can return to **Connection**, choose a different table and open a second tab.

Use **Run statement** at the cursor, **Run selection** after selecting complete statements, or **Run all** for the whole tab. **Format SQL** reflows a supported draft or selection. **Undo formatting** restores its text and selection. The read-only editor supports column projections, filters, ordering, limits and aggregates such as COUNT and SUM over the selected relation.

Each statement has its own outcome, retained result and messages. Use **Inspect value** to see a cell's exact representation. **Cancel** targets the running tab. A current statement can finish before the interrupt arrives, and the batch records which later statements stayed unsent. If the selected file changes, the editor withdraws results and keeps the draft available. **Open connection receipt** returns you to file selection. [Approved DuckDB SQL design](../../docs/design/duckdb-sql-v1/review.md)

## Join a DuckDB table with a Parquet file

Choose **Tools → Join DuckDB & Parquet → New analytics workspace**. Choose a Parquet file and a DuckDB database in either order. For the database, select a base table. Review the native columns and the name for each copy, then choose **Copy dataset**. Once the copy completes, DataStratum releases that source file. The in-memory copy remains usable if the file moves or closes.

Select an equality column on each input with matching DuckDB types. Choose the numeric column to sum from the Parquet copy and the grouping column from the database copy. **Run join** shows a bar chart, an exact **Chart data** table, **Joined rows**, and the generated **SQL**. The integer and decimal labels retain their full precision. NULL and empty text have distinct labels. A limit or interruption discards the pending output. **Cancel** waits for DuckDB's receipt, including when the job finishes first.

**Save definition** keeps the query, aliases, expected column names and types, and chart settings on this machine. Closing the workspace releases the copies and results. Reopen the saved definition from **Tools → Join DuckDB & Parquet**, choose both sources again and check their schemas, then explicitly run the join. [Approved concept](../../docs/design/duckdb-analytics-v1/review.md) · [Implementation and verification](../../docs/verification/duckdb-analytics.md)

## Import a local file into PostgreSQL

Open an existing PostgreSQL table’s **Data** tab and choose **Import…**. Select **CSV**, **JSON** or **Parquet**, then **Choose file…**. **Map columns** shows the source fields, eligible target columns and a typed preview. Supply every primary-key column and every required column that lacks a default. You can skip extra source fields. Revision 1 supports bigint, bounded exact numeric and text targets. Your database role needs SELECT on the table and INSERT on the columns you map.

CSV uses a UTF-8 header and comma separators. An unquoted empty field represents SQL NULL and a quoted empty field represents empty text. For JSON, use an array of row objects and encode exact numbers as strings. Parquet carries its own native types. The preview shows up to 20 rows. DataStratum validates the whole file before enabling **Review import**.

Check the database, table, mapped fields and row count, then choose **Append**. A duplicate key rolls back the transaction, including rows already sent. You can switch back to Table Data while the import runs. If the commit acknowledgement is lost, choose **Verify in fresh session**. After a restart, select the reviewed file again. The receipt counts matching, absent and differing rows and shows up to 20 key observations. If the result is mixed, inspect the affected rows in Table Data and run verification again. [Approved design](../../docs/design/postgres-import-v1/review.md) · [Desktop verification](../../docs/verification/postgres-import.md)

## Capture a PostgreSQL schema

Select the current schema in Explorer, or choose **Browse schemas** to find a different one. Choose **Capture snapshot…**, check the database and schema, then choose **Capture snapshot**. Select a captured table to inspect its **Columns**, **Keys** or **Indexes**. The capture includes native definitions such as a composite foreign key, a descending index or a column default.

**Capture again…** saves a new observation. The inspector reports whether comparable captures have the same fingerprint. Use **Saved captures** to revisit the earlier definitions and select the shortened SHA-256 value to see the full fingerprint. **Limited visibility** means the capture covers only the definitions the database role could inspect. You can reopen **Data → Saved schema snapshots** while disconnected. [Verification](../../docs/verification/postgres-schema-snapshots.md)

### Explore a physical ER diagram

In **Saved schema snapshots**, select a capture and a table, then choose **Open physical diagram**. Follow the arrows from referencing tables to their targets. Select a foreign key to see its ordered column pairs and native definition. Select a table to see its captured columns and primary key. **Focus table** changes the neighborhood. **Relationships** lets you search and page through every recorded key touching the focused table.

An external reference names a visible target outside the saved tables. If the capturing role could only see the constraint name, its target stays unavailable. Native definitions the diagram cannot map remain readable in the inspector. The diagram works offline with the same snapshot and records the role and profile revision that produced it. [Verification and package walkthrough](../../docs/verification/postgres-physical-er.md)

### Review an AI request about a PostgreSQL table

In a saved PostgreSQL connection, select a base table in Explorer and choose **Configure one turn**. Choose up to three columns, the recipient and the question. Expand **Inspect complete disclosure** to see the exact JSON body and byte count. **Send first request once** sends the prompt and selected identifiers to the displayed model. If the provider asks for `describe_object`, **Allow one metadata read** reads the selected column definitions locally. Review the second request, then choose **Send metadata once** or **Keep result local**. The tool reads catalog entries only. Returned text is displayed in the assistant.

The local recipient uses Ollama at `http://127.0.0.1:11434` with `qwen2.5:1.5b` by default. Install a local model with tool support. To select an existing local installation or model, set `DATASTRATUM_AI_LOCAL_ENDPOINT` and `DATASTRATUM_AI_LOCAL_MODEL` in the desktop process environment before launching. Local-only turns use a literal loopback IP and check the local model's tool capabilities.

For a team Ollama-compatible service, set both `DATASTRATUM_AI_REMOTE_ENDPOINT` (HTTPS) and `DATASTRATUM_AI_REMOTE_MODEL`. If it requires bearer authentication, supply `DATASTRATUM_AI_REMOTE_BEARER` to the native process. The assistant starts each new turn in local-only mode. To send to a team service, enable remote selection and review that recipient’s request. Native transport uses the operating system’s trusted certificates.

A database administrator provisions the dedicated `ds_ai_meta` role and grants it `USAGE` on the selected schema and `REFERENCES` on the permitted columns. The saved login must be able to assume that role and see the selected table. For example, on PostgreSQL 16 the following grants enable metadata for three order columns. Replace `workbench_login` with the intended saved login. Run these statements as your database administrator.

```sql
CREATE ROLE ds_ai_meta NOLOGIN;
GRANT USAGE ON SCHEMA public TO ds_ai_meta;
GRANT REFERENCES (id, customer_id, placed_at) ON public.orders TO ds_ai_meta;
GRANT ds_ai_meta TO workbench_login WITH INHERIT FALSE, SET TRUE;
```

DataStratum checks the effective PostgreSQL permissions for each turn. The metadata role needs zero row-reading and write privileges on the chosen table. Changes to its selected scope invalidate pending consent. After an interrupted send, read the turn status. A new send requires a fresh review. [Verification](../../docs/verification/postgres-ai-context.md)

While a reviewed request is in flight, **Received so far · not yet checked** shows the reply text as it arrives. That text is incomplete and unchecked: the desktop validates the complete reply before the turn continues, and the settled turn replaces it. **Stop waiting** discards it and, after dispatch, still ends the turn as delivery unconfirmed. Under the panel, the provider report shows what the provider stated about this turn: input and output tokens, remaining requests and tokens with their reset time where the provider reports rate limits, and after a failed request its HTTP status, the wait it asked for and a fixed error code. Provider error text is never shown. Ollama requests now ask for a streamed reply, which you can read in the reviewed body as `"stream":true`. [Verification](../../docs/verification/ai-reply-stream.md)

### Review a proposed PostgreSQL index

Select a base table in a saved PostgreSQL connection and open **Configure one turn**. Set **Assistant task** to **Investigate a query for an index**. Choose three distinct columns for the returned value, bigint equality filter and descending order. Enter the filter value. The query asks PostgreSQL to estimate the first five matching rows. The first request review includes the identifiers and the filter value. **Allow one estimated plan** reads the selected definitions and runs `EXPLAIN` in a separate read-only session. **Send plan once** releases the reviewed estimate to the selected model.

If the model requests an index, choose **Open index proposal**. Review the estimate, exact SQL, recorded writer and saved connection revision. On a **Staging** profile, **Review approval…** opens the final confirmation. **Approve and run once** authorizes that specific build. A normal PostgreSQL index build can block writes to the table. Approval expires after five minutes. A conflicting definition or a change to the bound table ends the proposal.

Choose **Verify in fresh session** to check the index definition. If the connection failed during commit, an observed matching index establishes the current database state. Its creation by the original transaction remains unconfirmed. Reopening the assistant on the same table gives access to saved receipts.

This workflow uses the `ds_ai_meta` privileges above. A database administrator also provisions `ds_plan_reader` with schema usage and `SELECT` on the three selected columns, and `ds_index_writer` as the staging table owner with schema usage and creation rights. Both are restricted `NOLOGIN` roles that the saved login can assume. The initial scope covers ordinary PostgreSQL heap tables with supported built-in types and index definitions. The application generates a quoted B-tree statement from the two selected keys. [Index review verification](../../docs/verification/postgres-ai-index-review.md)

### Draft a query with the assistant

Select a base table in a saved PostgreSQL connection and open **Configure one turn**. Set **Assistant task** to **Draft a query**, choose up to three columns and the recipient, and describe the query you want. The turn then runs exactly like the metadata turn above: **Review first request**, **Send first request once**, **Allow one metadata read**, review the second request and **Send metadata once**. The model receives the same content as a metadata turn, with one difference you can read in each review: its instructions ask for a single PostgreSQL `SELECT` over the selected columns. A provider can also answer the first request without asking for the metadata read. The turn then ends after one request and no read, and **Drafted query** says the statement was written from the selected names alone.

If the reply is exactly one `SELECT` statement, the assistant shows it under **Drafted query**. **Open in SQL editor** places that text in a new SQL editor tab on the same connection, unsaved and unsent. The assistant never runs it. Read it, supply any `$1` parameters under **Parameters**, and use the editor's ordinary **Estimate** or **Run statement** actions if you want to. The turn keeps no history, but the opened text is an ordinary editor document from then on: it outlives the turn and can be kept as a private draft like anything you type.

DataStratum checks the reply's form, not its meaning. It offers the editor only for a single statement of at most 4 KiB that parses as a `SELECT` and contains none of the words `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `INTO` or `SHARE`, so `SELECT … INTO`, row-locking clauses and data-changing `WITH` clauses stay text. Control, invisible format and bidirectional characters, such as a soft hyphen or a tag character, are refused, so the text shown is the text opened. Any other reply is shown as plain text with no editor action. The statement has not been run or checked against the database: it can name a column that does not exist, and a `SELECT` can still call a function that changes data. This turn uses the `ds_ai_meta` privileges described above and reads no rows. [Verification](../../docs/verification/ai-draft-query.md)

### Explore related tables with the assistant

Select a base table in a saved PostgreSQL connection and open **Configure one turn**. Set **Assistant task** to **Explore related tables**. Picking this task is what lists the tables of the opened table's schema: opening the assistant does not read that list. It holds the tables that both your login and `ds_ai_meta` can see. Choose up to eight of them that the assistant may describe; the opened table is selected to begin with. Under the list, the form says how many tables the schema has and that the provider may ask for all of their names during the turn, including tables you do not select. **Review first request** shows the exact body: your question, the schema name, the approved table names and three tools.

The provider can then ask for one read per reply, and nothing is read until you choose **Allow one metadata read**:

- `list_tables` lists every table of that schema that `ds_ai_meta` can describe, including tables you did not approve. The provider already has the approved names, so this read is how it learns the others. The decision says so and states how many such tables there were in the list you chose from, at most 256 names; the result review then states how many the result actually names.
- `describe_table` returns the columns of one approved table that `ds_ai_meta` holds `REFERENCES` on, with their types and nullability.
- `list_foreign_keys` returns the validated foreign keys between one approved table and the other approved tables. Keys to other tables of the same schema that both roles can see are counted, not named. Keys from other schemas, and from tables your login or `ds_ai_meta` cannot see, are neither named nor counted.

After each read, **Review metadata disclosure** shows the tool result and the exact next request, which carries the whole turn so far. **Send metadata once** sends it; **Keep result local** ends the turn with that result unsent. A request for any other tool, schema or table ends the turn as **Tool request denied**. The desktop reads the reviewed result again immediately before sending it and withholds it if it changed.

A turn is limited to six requests and four reads, 4 KiB per tool result and 12,288 bytes of tool results in all. Longer results are cut to fit and say how many entries are not shown. **Turn budget** shows what has been used. Once the read or request limit is reached, the next request offers no tool and the provider can only answer. A turn stays open for 15 minutes.

When the provider answers, you can ask one follow-up question. **Review follow-up request** shows the exact body, which includes the first answer, and the same limits and approved tables apply to it. **Close turn** ends the turn with the answer kept. Replies are shown as text only.

This task uses the `ds_ai_meta` privileges described above, on every table it should describe. It reads catalog entries only: no rows, no statistics, no comments. It is not offered with the Codex provider, where it has not been exercised. [Verification](../../docs/verification/ai-multi-step-turn.md)

### Configure AI providers

In the assistant, choose **AI providers…** to add the services that may receive reviewed requests. Choose **Add provider…**, pick a type and enter its base URL. DataStratum never assumes a model: after adding the provider, choose **Load models** to list the models it offers and pick one, then **Save provider**.

- **OpenAI-compatible** covers OpenAI (`https://api.openai.com/v1`), OpenRouter, LM Studio and Ollama's `/v1` endpoint. Remote services need HTTPS and an API key. A literal loopback address such as `http://127.0.0.1:1234/v1` stays on this device and takes an optional key.
- **Anthropic** uses the Messages API at `https://api.anthropic.com` with an API key.
- **Codex app server** (experimental) starts your installed Codex CLI with your existing Codex login. DataStratum reads no Codex credential files. It uses the Codex executable it finds itself, in a standard installation location or on its PATH, or one you pick with **Choose Codex executable…** in the native file dialog. On Windows npm's `codex.cmd` launcher is resolved to the `codex.exe` it would run, and DataStratum starts that executable directly, never through `cmd.exe`. DataStratum refuses an executable that another account could replace and says why: the file, its folder and the folders above it must belong to you, an administrator or the system, and no one else may write to them. Codex starts in an empty temporary folder with its shell, file, web, plugin and MCP tools turned off, and DataStratum declines every command or file-change request. Codex's read-only sandbox prevents writes. It does not hide files: Codex runs as you and could read anything you can read if it had a tool to do so. DataStratum's protection is that it leaves Codex no such tool and grants no request. Closing the turn or the app stops Codex and everything it started. Codex adds its own instructions and sends the request to OpenAI under your Codex account. It requires Codex CLI 0.159 or later.
- **Ollama** uses the native chat API, as the built-in local route does.

**Enter API key…** opens a native window. The key goes straight to the operating system's credential store (or is held in memory for this session) and never passes through the workbench page, the settings file or the activity journal. **Remove key** deletes it and disables a provider that requires one. Saving a different type or base URL deletes the stored key, so a key is never sent to another service. Listing models sends only the key, so **Local providers only** also blocks listing for off-device providers.

Every provider that sends data off this device is labelled **Leaves this device** in the provider list, the recipient menu and each review; Codex is also labelled **Experimental**. **Local providers only** hides every off-device provider wherever a request is reviewed. Each turn still starts with **Local endpoints only** selected, and sending to an off-device provider requires enabling remote selection and reviewing its exact request. [Verification](../../docs/verification/ai-providers.md)

### Create a private customer and order fixture

From a saved PostgreSQL connection, select the database in Explorer and choose **Create private fixture…**. Select the sample size and a device key, or create a key in the system credential vault. Choose an unused local SQLite destination, then **Preview transformed rows**. The reader needs access to `public.customers.id`, `public.orders.id` and `public.orders.customer_id`.

Inspect a customer or follow an order’s link to its transformed parent. The same key reproduces aliases for the same source IDs, so separate files made with that key can be linked. Names, email addresses, dates and totals in the output are generated. The SQLite file contains the previewed records in plaintext.

Choose **Create SQLite file…**, confirm the destination, and use **Verify selected file** to reopen the result and check its rows, schema and relationships. If publication was interrupted, reopen the fixture from the same saved connection to verify the existing output. [Verification](../../docs/verification/private-customer-order-fixture.md)

### Compare PostgreSQL and MySQL customers

Open `public.customers` in **Table Data** from a saved PostgreSQL profile, then choose **Compare with MySQL…**. Select the saved MySQL connection for its database’s `customers` table. Review the seven fields, choose UTC interpretation for MySQL’s timezone-free DATETIME(6), and start the read.

Each database supplies its own read-only snapshot. **Differences** shows the number of equal, changed, source-only and target-only keys. Select a retained key to inspect exact field values. **Mapping & snapshots** shows how the native types were compared. A new comparison opens two fresh snapshots. Raw example values are held in memory for the open comparison. [Verification](../../docs/verification/postgres-mysql-customer-comparison.md)

### Add a column to a PostgreSQL table

Select the table in Explorer and choose **Open table designer**. Enter a column name, select text, bigint, integer or boolean, and optionally give the new column a named UNIQUE constraint. **Review SQL…** shows the quoted statements and explains the exclusive table lock and any index build. Choose **Review and apply…** to confirm the database and table. Cancel returns to the SQL review.

After application, choose **Verify from fresh session** to read the actual column, constraint, index and preserved definitions. If the app closes during commit, reconnect to the original database and reopen the same table’s designer. Its saved receipt can distinguish the reviewed shape, the original shape, a different definition and a writer that is still active. [Verification](../../docs/verification/postgres-table-designer.md)

### Create a PostgreSQL table

Choose **New table…** under the schema in Explorer, or run **New table…** from the command palette. Enter the table name and choose **Continue**. DataStratum checks that the name is free and that the effective role may create tables in the schema. Add the columns: each has a name, a native type with its length or precision where the type takes one, an optional default and the **Key**, **Required** and **Unique** rules. Whole-number columns can be identity columns. A default is a typed value, `NULL`, or one of `now()`, `CURRENT_DATE` and `gen_random_uuid()` where the type allows it. A `timestamp with time zone` value needs `Z` or an offset, such as `2026-12-03 09:30+01:00`. **Rename…** returns to the name and keeps the columns.

**Review SQL…** shows the exact `CREATE TABLE` statement and any `COMMENT ON TABLE`, and lists any default privileges PostgreSQL will apply to the new table. Choose **Review and apply…** to confirm the connection, database, table and role. Nothing is sent before that confirmation. Afterwards, **Verify from fresh session** reads the new table on a separate connection, and **Design this table** continues in the ordinary table designer. If the table was renamed in the meantime, the receipt says where it is now. A free name is reported as proof that nothing was created only when the write ended before `COMMIT`. If the app closes during commit, choose **New table…** again and enter the same name to recover the receipt. [Verification](../../docs/verification/postgres-table-create.md)

### Compare two saved PostgreSQL schemas

Open **Data → Saved schema snapshots**, select a capture, then choose **Compare captures…**. The selected capture is the reference. Choose a target with the same exact schema name. The captures may come from different databases, connections or roles. The comparison also works offline.

Use **Show** to filter the observations. Select a column, key or index to see its definition on each side. For a table that appears on one side, open its saved columns, keys and indexes. **Uncertain** means the available permissions or definitions leave the answer open. Use **Change captures…** to pick a different pair or **Swap reference and target** to reverse the comparison. [Verification and platform checks](../../docs/verification/postgres-schema-comparison.md)

### Review a PostgreSQL migration plan

From **Schema comparison**, choose **Review migration plan**. The reference supplies the desired definitions. The target card identifies the database for the proposed SQL. Open a step to inspect its statement, prerequisites, expected effect and table lock. **Omitted** explains each difference that needs a separate decision. **View full SQL** shows the ordered transaction.

The review states the direction: the plan changes the target to match the reference, which is only read. The plan can:

- add columns of supported built-in scalar types, either nullable or NOT NULL with a constant default. Array columns are listed as not planned
- change or drop literal defaults
- drop target-only columns that no captured object depends on
- create multi-column B-tree indexes with ASC/DESC, NULLS FIRST/LAST and UNIQUE, and drop target-only ones. An index that is the table's replica identity (`REPLICA IDENTITY USING INDEX`) is never dropped or replaced. That difference is listed as not planned
- add, drop or replace CHECK constraints

A changed index is built under a temporary name, the old one is dropped and the new one renamed. A new CHECK constraint is added `NOT VALID`, and a second transaction validates it after the first commits. `CREATE INDEX CONCURRENTLY` is not used because it cannot run inside the plan's transaction, and the replacement's `DROP INDEX` holds ACCESS EXCLUSIVE until commit anyway.

Each step shows risk labels in text: which access it blocks, whether it scans or validates existing rows, and whether it is destructive. Every other difference is listed as not planned, with its reason. Recapture a target saved before constraint capture was added. Until then its CHECK constraints count as uncertain. Incomplete visibility blocks planning. If a newer local capture shows different target metadata, choose **Review newer comparison**, then open its plan. If that newer capture is already your reference, return to the comparison to choose another pair. The review runs locally from saved captures. [Approved design](../../docs/design/postgres-migration-plan-v1/review.md) · [Desktop verification](../../docs/verification/postgres-migration-plan.md)

### Apply and verify a reviewed PostgreSQL migration

Open **Prepare apply…** from the migration plan. Connect to the target's saved PostgreSQL profile, then choose **Check live target**. Review the role, endpoint, table locks and exact transactions in **Review and apply…**. If the plan drops a column, index or constraint, the dialog lists those steps. **Apply** stays unavailable until you confirm the removals for this plan. Confirm the named target to send the SQL.

Under **Statement time limit**, choose how long each statement may run: 15 seconds (the default), 1 minute, 5 minutes or 15 minutes. A statement that runs longer is stopped and its transaction rolls back. A longer limit lets a large index build or validation finish, but the listed locks stay held for as long as it runs. Each wait for a lock still stops after 2 seconds. The limit you approve is recorded with the run, used for both transactions and shown in the receipt.

Progress counts executed statements separately from committed ones. A statement counts as committed only after PostgreSQL acknowledges its transaction's COMMIT. For a two-transaction plan, the run lists the main and validation transactions with their outcome: committed, not committed or unknown. Before validating, the second transaction confirms that each `NOT VALID` constraint still has the reviewed expression. If a constraint was replaced after the first commit, nothing is validated and the run ends as **First transaction committed · Validation failed**.

If a CHECK validation fails on existing rows, the run ends as **First transaction committed · Validation failed**. The dialog shows PostgreSQL's error. The first transaction's changes stay in place, and the constraint remains `NOT VALID` while it still checks new rows. Correct the rows, capture the target again and review the new comparison. It proposes only the validation. Validation cannot be cancelled. The statement timeout bounds it. A changed target requires a fresh comparison. The first implementation accepts saved development and staging profiles with sufficient native privileges. Production profiles remain protected.

**Cancel transaction** is available before commit. **Verify on fresh connection** checks each planned definition and the omitted differences after the original writer has ended. If a commit reply was lost, or the desktop stopped while waiting for one, the run says which transaction is unknown. For example, it reports that the main transaction committed and that the validation outcome is unknown. The receipt keeps that uncertainty, and nothing is retried. Verification reports what a fresh session observed for each unknown transaction. Reopen the reviewed pair and choose **Return to apply** to inspect the same run after a restart. [Approved design](../../docs/design/postgres-migration-apply-v1/review.md) · [Verification](../../docs/verification/postgres-migration-apply.md) · [Seeded drift](../../docs/verification/postgres-migration-drift.md)

### Transfer data or migrate schema and data

Choose **Data → Transfer data…** or start from a database or table in Explorer to fill in the source. For both **Source** and **Destination**, choose a **Connection**, then a **Database**. Selecting a saved connection opens it in this window if needed. You can choose two databases on the same server. The table list loads after you choose the source database.

Use **More databases** to continue through a long list. If your account can access a database that the server does not list, use **Enter database name…**. The server still checks your access. Use **New connection…** to set up another profile. If a session closes, reconnect, choose the database again and review the transfer before approving it.

Search the source catalog and check up to 64 objects. Changing the search keeps the tables already checked. Review the proposed destination for each source. You can map to an existing table, create a supported missing table, or skip it.

Choose **Transfer data…** again to return to an open transfer with its selections, mappings and review. If you choose a different source or switch between a transfer and a migration, the workbench asks before replacing configured work. Switching opens the setup. Starting a database write still requires its own review and approval.

For long lists, choose **Go to write mode** after selecting tables. **Find first incomplete mapping** takes you to the first visible table that still needs a destination. When the plan is ready, press **Tab** from **Default write mode** to reveal **Go to review**. Press **Enter** to move focus to **Review transfer**. Activate it to request a review. Once the review is ready, **Go to review summary** takes you back to the destination and counts.

**Review transfer** stays at the bottom of the window as you scroll. It checks the plan without writing. Check the destination, environment, table count, write modes and any exclusions in the summary. Resolve any issues and choose **Update review** after changing a mapping. **Approve transfer…** opens a final check. Only **Start copy** starts the transfer.

Changing the source replaces the table list and resets the write mode to **Append**. The app asks before replacing an unfinished plan or closing its tab. Clearing and restoring the same connection keeps your choices. Closing a tab during a transfer hides its progress. Check **Recent receipts** before retrying. Use **Stop after this write** to request a stop.

Choose a write mode for the selection and override it for individual tables where needed. A skipped table stays excluded when you change or clear the destination. Check the destination and write mode on each included table. If a destination or schema changes, resolve any mapping warnings and review again before transferring. A sample database is temporary and isn't available as a transfer endpoint.

| Write mode | When the key is new | When the key exists |
|---|---|---|
| Append | Insert | Report the conflict |
| Insert missing | Insert | Keep the destination row |
| Upsert | Insert | Update mapped writable values |
| Update only | Skip | Update mapped writable values |

The review shows the match columns, column mappings, and any conditions that prevent copying. For example, use **Insert missing** when seeding a test database whose rows contain local edits. An unrelated unique constraint can still reject a write. The receipt identifies the affected table and records earlier committed work.

For relational tables, **Insert missing**, **Upsert** and **Update only** use a verified non-null key. The review lists eligible keys, including supported text, UUID and composite keys. Text matching follows the destination’s comparison rules. For example, two customer codes differing only in case can collide on a case-insensitive index. MySQL and MariaDB may require permission to create a temporary table to check the selected text keys.

Relational transfers copy supported large text and binary values through private temporary storage. The workbench processes payloads in chunks of up to 64 KiB, with a ceiling of 64 MiB per value and 128 MiB of large values per row. Native types, server settings, and the availability of a stable row key can impose a lower limit. Receipts identify the applicable limit when known. For a combined relational snapshot above 2 GiB, select fewer tables per transfer.

MongoDB transfers a BSON document as one record. Redis and Valkey transfer a key with its native value and absolute expiry. These routes accept a single encoded record up to 2 MiB, including its identifier.

For a recurring refresh, review the mappings once and choose **Save transfer setup…**. Give it a name such as “Refresh orders_staging”. Next time, open the saved setup, confirm the source and destination, and choose **Load setup**. The workbench checks the current tables and match keys, flags mappings that need attention, and keeps your other selections. Review the transfer before running it. **Update saved setup…** keeps repaired mappings for the next run.

Parquet can supply rows. MongoDB matches documents by `_id`. Updating a match sets its supplied top-level fields and preserves destination-only top-level fields. Redis and Valkey match exact keys. Updating a match replaces the entire native value and its absolute expiry. Live document and keyspace scans can observe concurrent writes. SQLite and DuckDB use separate source and destination files. DuckDB checks the selected file and table definition before each write. An external replacement with the same name and definition can look identical between checks.

For a schema migration, choose **Migrate schema and data…** from the database. Review the destination namespace, dependencies, native schema operations, and conversion limits. A keyspace migration requires an empty logical destination.

After you start a copy, check the source, destination and row counts at the top of the receipt. **Show issue in…** takes you to the first affected object when the receipt identifies one. In a narrow window, the **Rows** column groups the four counts for each object.

**Stop after this write** asks the desktop to stop at a safe boundary. **Stop requested** means the desktop received your request. The active write may still finish. Wait for the final outcome before retrying. **Recent receipts** shows each table's outcome and distinguishes acknowledged writes from independently verified rows. For eligible relational copies, reconnect the endpoints and review the resume request. DataStratum compares the source snapshot and previously verified destination rows before sending more writes. For an eligible uncertain batch, choose **Verify destination** to read the retained keys and compare the current mapped values. The receipt shows matching, different and missing rows. These counts describe the destination at verification time. The original write acknowledgement stays unknown. [Engine verification](../../docs/verification/workbench-data-workflows.md)

When a relational transfer stops at one table before any writes to that table, open its receipt and choose **Repair mapping…** where available. Keep or change its mapping, or explicitly skip the table. Review the repaired transfer and its destination, then approve it. The other table mappings and write modes carry forward. The original receipt remains available in **Recent receipts**. A table with an uncertain write needs verification before it can be considered for further work.

### Transfer PostgreSQL customers to MySQL

Open the source table from a saved PostgreSQL connection and choose **Transfer to MySQL…** in Table Data. Pick a saved MySQL connection and an existing InnoDB table. Check the seven column mappings, inspect the timestamp and select **Store UTC calendar values** if that is how the destination should represent the instant. **Review transfer…** shows the exact source, destination, row count and transaction limits. Confirm the named destination to begin.

**Stop after current chunk** pauses once MySQL has finished the active transaction. Reopen **Transfer to MySQL…** from the source table to find saved receipts. Check the checkpoint before resuming. If a commit reply is lost, check the uncertain chunk. The desktop verifies its actual keys and values on a fresh connection before it offers a continuation or a new attempt. **Reconcile transfer** compares all seven mapped values and checks the original destination-only rows. [Approved design](../../docs/design/postgres-mysql-transfer-v1/review.md) · [Verification](../../docs/verification/postgres-mysql-transfer.md)

### Back up and restore a PostgreSQL database

In Explorer, select the database under a saved PostgreSQL connection and choose **Back up database…**. The workspace shows the source, read role, estimated relation size and detected tools. Choose an unused local filename, then **Create archive**. The receipt records the archive size, SHA-256 and verification baseline from the same PostgreSQL snapshot.

From the completed receipt, choose **Restore to another database…**, select a saved PostgreSQL target and choose **Check target**. Review the archive, database and role. Restore can execute functions and expressions supplied by the source database using the target role’s permissions. Confirm that you trust the creators of those objects, then choose the button naming the destination. Each restore requires its own decision. The selected restore role owns the new objects. **Verify restored database** compares the target through a fresh connection. If the app exits during commit, reopen the receipt from the recovery database and choose **Check on fresh connection**. The original transaction outcome remains visible alongside the later observation. [Approved design](../../docs/design/postgres-backup-restore-v1/review.md) · [Verification and supported scope](../../docs/verification/postgres-backup-restore.md)

## Inspect PostgreSQL administration

From a connected PostgreSQL database, choose **Administration** in Explorer or **Open administration** in the database overview. **Server** shows the native version, recovery state, database encoding and the role of the read-only observation session. **Sessions** lets you search by PID or login and inspect the reported state and wait. PostgreSQL may expose another login’s PID while withholding its details. **Privileges** reports effective access to a selected database, schema or visible table, including column privileges when table-wide access is absent.

Choose **Refresh** for a new observation. The timestamp identifies when PostgreSQL supplied the displayed values. If an earlier selection disappears or its backend start time cannot be confirmed, select a current PID to inspect it. [Approved concept](../../docs/design/postgres-dba-metadata-v1/review.md) · [Desktop verification](../../docs/verification/postgres-administration.md)

## Pair an external MCP client

Open **Tools → AI integrations → Connect assistant**. Choose your app and follow its setup instructions. When the client starts, its bridge opens a separate local window. Select the pending request in DataStratum and enter the six-digit code within 90 seconds. Three incorrect entries retire the request.

Choose **Verify it works** and send the test prompt to your assistant. Then use **Choose database access** to select a saved connection. Use **One database** for object-level choices, including SQLite. With **Multiple databases**, check specific names, share all current user databases or explicitly include future user databases. Check the default permissions, exceptions and expiry before confirming. **Add another connection** shares another server with the same paired assistant.

Review requests in the workbench. In **Manage**, inspect a database set to refresh future access, revoke one grant or end the set. Ordinary MySQL and MariaDB readers can read across databases where their privileges allow it. Privileged SQL stays within the reviewed database. See [AI integrations](../../docs/ai-integrations.md) for setup, supported engines, prompt examples and revocation. The following specialized grants remain available under **Manage**.

Pairing starts with zero database permissions. To share PostgreSQL metadata, connect a saved profile, select a base table in Explorer, then choose the paired client and **Review metadata grant**. Review the database, profile revision and role. Choose one to three columns, set the duration to 15 minutes or one hour and confirm disclosure. The client can request the approved column names, native types and nullability through `describe_object`. It can keep or forward definitions it receives. Each grant is limited to a single table, zero data rows and 4 KiB per response. The database login needs access to the dedicated `ds_ai_meta` role described above.

**Revoke client access…** ends the grant and its reconnect authority. Standard clients pair each new bridge process. A cooperating client can prove a separately held signing key to request reconnection within the original grant period. A copied configuration or matching display name carries no grant. The installed desktop and companion communicate locally. The desktop holds the database credentials. [Pairing design](../../docs/design/mcp-pairing-grants-v1/review.md)

### Share a PostgreSQL schema comparison with a paired MCP client

Capture the same schema from two saved PostgreSQL connections using **Browse schemas → Capture snapshot**. In **AI integrations**, choose the paired session and **Review comparison grant**. Select the reference capture first and the target second. DataStratum uses their saved credentials to check both current schemas against the captures. The selector can also use two compatible captures from the same saved profile.

Expand **Exact comparison result** to inspect what the client will receive. The disclosure includes the capture IDs, schema, confirmed object names and classifications, and a count of uncertain observations. A limited capture can leave a difference uncertain. Names seen only in those uncertain observations stay local. The complete result must fit within 32 observations and 4 KiB. Choose 15 minutes or one hour, accept the disclosure and grant access.

The paired client uses `list_comparison_grants` to find its grant and `compare_schemas` to receive the reviewed result. To let the client bring the plan to you, also select **Allow the client to open a migration proposal in DataStratum** when granting access. This option requires a complete compatible pair and a plan with at least one step. After receiving the comparison, the client can use `propose_migration` to open or focus the matching **Migration plan** tab. Keep the PostgreSQL or disconnected workbench open for this handoff. Applying the plan is a separate desktop action.

**Revoke comparison grant…** withdraws comparison access for this session. Pairing and other grants have their own controls. The external client can retain results it already received. [Verification](../../docs/verification/mcp-schema-comparison.md) · [Tool arguments and receipts](../../crates/mcp-bridge/README.md)

### Share one PostgreSQL row page with a paired MCP client

Select a table in Explorer, open **AI integrations**, choose the paired session and select **Review row-read grant**. The table needs a single bigint primary key. The key is always included. Choose up to two other eligible bigint, boolean or text columns, an optional exclusive starting key, and a limit of one, three or five rows. Select **Preview rows locally** to see the actual cells and exact UTF-8 JSON. An oversized page must be narrowed and previewed again.

Choose a 15-minute or one-hour expiry and confirm disclosure. The paired client can use `list_row_read_grants` to discover the handle and `execute_read_query` to receive that page once. **Revoke row grant…** withdraws unused access. A changed page or a change in the selected connection or database privileges requires a fresh review. An unconfirmed delivery can have reached the client and consumes the grant. The client may retain the delivered page.

A database administrator can provision the reader for a specific table. This example uses PostgreSQL 16, an existing table with a bigint primary key named `id`, and the saved login `workbench_login`.

```sql
CREATE ROLE ds_mcp_reader NOLOGIN;
GRANT USAGE ON SCHEMA public TO ds_mcp_reader;
GRANT SELECT (id, status, is_gift) ON public.orders TO ds_mcp_reader;
GRANT ds_mcp_reader TO workbench_login WITH INHERIT FALSE, SET TRUE;
```

The reader must have only explicit column read privileges on the table, must be separate from the table owner, and must have no elevated privileges, role memberships or schema creation rights. The desktop checks the ordinary heap table, its primary key and the effective privileges in a dedicated read-only transaction. Inherited and partitioned tables, row policies and generated columns fall outside this revision. [Row-read verification](../../docs/verification/mcp-postgres-row-read.md)

### Share an estimate or open its SQL in a desktop tab

Select an eligible PostgreSQL table in Explorer. Under **AI integrations**, choose a paired client and **Review query plan**. Choose the primary key and up to two other supported columns, enter a bigint starting key and choose **Preview estimate locally**. DataStratum estimates the generated five-row query through the same dedicated `ds_mcp_reader` role used for row-page reviews.

Review the complete plan the client would receive. It contains node types, planner costs, estimated row counts and widths. Estimated counts can reveal table size or selectivity. The SQL text and bound value are displayed locally. To allow an editor handoff as well, check **Also allow opening this SQL as an unsent desktop draft**. Confirm the disclosure and choose **Grant access**.

For 15 minutes, the paired session can discover the opaque handle with `list_query_grants` and call `explain_query` once. With editor permission it can then call `open_in_editor` once. The desktop opens and focuses a fresh SQL tab containing the reviewed statement and an empty parameter. Supply a value and use the ordinary **Run** actions if you want to execute it. Revocation, expiry, source changes and unconfirmed replies retire the affected permission. Check existing tabs after an uncertain handoff. [Verification](../../docs/verification/mcp-postgres-query-review.md)

### Review a staging row change from a paired client

1. Connect to a saved PostgreSQL profile classified as **Staging**. Pair the MCP client in **AI integrations**. In **Table Data**, select a text cell and choose **Allow a row change proposal…**. Check the client, original value and row key before allowing one proposal. The scope lasts up to 15 minutes on that paired session.
2. The client calls `list_change_grants`, submits one typed replacement with `propose_data_changes` and queues its proposal with `request_execution`. You can continue working while the proposal waits. The desktop shows the expected and proposed values, saved connection, restricted writer, exact statement and six typed parameters.
3. Choose **Review approval…**. **Approve and apply once** admits one transaction on the reviewed staging connection. If the proposed text already matches the current value, the desktop offers **Decline** and keeps the request pending until you decide or it expires. **Decline** ends the request. The decision expires after five minutes or when its parent scope expires, whichever comes first. The client can read its own approval and job status while its pairing and grant are valid.
4. If someone changed the row, inspect the conflict and use **Keep database value**. If the commit acknowledgement was lost, choose **Verify on fresh session**. Verification records what another connection sees once the original writer has ended. The original commit receipt remains uncertain.

This revision supports one non-null PostgreSQL `text` field of up to 256 UTF-8 bytes on an ordinary table with a single `bigint` primary key. Empty text is valid. The native writer requires a restricted `ds_mcp_row_writer` role and checks the table for additional effects, including triggers, rules and dependent constraints. The client receives opaque handles and status. The current database value, row identity, SQL and credentials stay local. [Implementation and verification](../../docs/verification/mcp-postgres-row-proposal.md)


### Let a paired client run its own read-only SQL

Save a PostgreSQL, MySQL or MariaDB connection whose login holds only the reads you intend to share, for example a role with `SELECT` on specific tables. Under **AI integrations**, choose the paired client and **Review SQL query grants**. Choose **Inspect role** next to the connection. DataStratum connects natively and shows the login and effective role. It also reports whether the role is a superuser, any privileges that could change data or schema, and the roles the login can assume.

- Inspection, the grant and every query require the same open database session. Disconnecting ends the grant and withdraws undelivered results. After reconnecting, review the login and grant access again, even if the saved profile is unchanged.
- The role review distinguishes ordinary readers from privileged logins. PostgreSQL readers may read across schemas in the selected database. For ordinary MySQL and MariaDB readers, the reviewed database is the default and native privileges can permit reads in other databases.
- Write privileges, superuser authority, visibility into other sessions or assumable roles trigger restricted SQL. MySQL and MariaDB classify applicable granted roles as administrative. For an explicitly approved privileged login, DataStratum permits SELECT on ordinary application tables in the reviewed database, including simple joins, grouping and `COUNT(*)`. System objects, views, arbitrary functions and switching roles are excluded. A changed identity or privilege snapshot invalidates the reviewed authority. PostgreSQL also requires the login to match the effective role.
- Ordinary application tables can contain sensitive data. Prefer a dedicated read-only login with privileges on just the tables you intend to share. MySQL and MariaDB also screen statements for executable comments, optimizer hints and access to session or binary log information. Review the native eligibility and warnings before granting access.
- Production connections are excluded until you select **Allow SQL grants on** that connection. The setting is not saved. It covers this revision of the profile until DataStratum restarts, so allow it again after each restart, and again after you edit the profile. Clearing it revokes that connection's grants.

Choose **15 minutes**, **1 hour**, **8 hours** or **No time limit for this session**. Set limits on rows (up to 200), result size (8–256 KiB in this form) and time (1–30 seconds). **Review each result before release** holds the response locally. **Release results automatically within the limits** sends it to the assistant without a desktop review. **Grant access as** followed by the inspected role name confirms the grant, including the displayed restrictions for an administrator login.

For independent SQL execution and explain permissions, choose **Manage → Choose database access**. **Ask first** applies before execution. The result sharing setting applies after execution. Guided server grants also offer **Until revoked** to clients with a verified signing key. Restoring that approval requires the original verified registration and an already open, matching connection and login. Use **Restore access** in its window when needed. [Manage access, duration and revocation](../../docs/ai-integrations.md#review-revoke-and-recover)

The client calls `list_sql_grants` to find its grant handle. It then sends one statement at a time with `execute_read_query` or `explain_query`, each taking `{"grant", "sql"}`. Each statement runs alone on a fresh connection in a read-only transaction. A write, DDL statement, data-modifying function, second statement or transaction change is refused by the database. The client never receives the server's message. `explain_query` returns the planner's estimate without executing the statement.

Results awaiting review appear at the top of the workspace. Each one shows the submitted SQL, a preview of the typed rows, any truncation and the exact JSON the client will receive. **Release to client** sends it once, and the client collects it with `get_query_result`. **Decline** withholds it.

A failed statement is held for review in the same way, because an error code can reveal data the statement read. Until you choose **Release codes to client**, the client sees only that the statement failed. After that it receives the error kind and the native SQLSTATE or error number. Held failures take one of the four review slots per grant. After eight failures the grant is **Suspended after repeated failures**. What counts depends on when the failure happens. A failure before the statement reaches the database does not count: the connection could not open or is closed in the desktop, a connection limit, or the login is no longer eligible. Every failure after that counts, because a statement can choose which error it causes, including a timeout, a row over 1 MiB, or a connection lost during the statement. Only your own cancellation is exempt. The client cannot run SQL until you choose **Resume**, which starts a fresh count. An automatic-release grant returns error codes directly.

**Revoke…** ends the grant, cancels a running statement and withdraws results that have not been sent. The grant also ends when the bridge session closes, when it expires or when the saved connection changes. The client may keep results it already received. The SQL activity log records statement digests, row counts and outcomes, never SQL text or values. [Decision](../../docs/adr/0021-restricted-read-service.md) · [Verification](../../docs/verification/mcp-restricted-sql.md)

### Open a portable workspace

Choose **File → Open workspace…** and select a folder containing `datastratum.yaml`. Select a listed file to inspect its contents. **Review workspace trust…** shows which files the decision covers and their combined fingerprint. Shared SQL or definition changes require a fresh review.

To open a saved query, resolve its connection reference to a saved PostgreSQL profile with the same environment. Choose **Save local mapping**, then **Connect saved profile**. Select the SQL file and choose **Open as SQL draft**. Run the query explicitly from the new tab. Trust and profile mappings are stored on this device. You can choose **Forget workspace trust** to return to inspection. [Example workspace](../../docs/design/portable-workspace-v1/example/ecommerce-database/datastratum.yaml)

### Run and inspect a workspace schedule

Open a portable workspace and choose **Jobs and schedules** beside the workspace name. Inspect a job's schedule, timezone, database reference and ordered steps. The example captures a schema, writes a PostgreSQL custom backup and checks its table of contents. After trusting the files, map its development reference to a saved profile, select a private output folder and enable it on this device. DataStratum checks the profile again at execution. Missed occurrences and the outcomes of individual steps appear in the local history. Keep the desktop open or minimized for scheduled execution. For a terminal invocation, the packaged `datastratum job` command uses explicit local trust and mapping. [Example](../../docs/design/workspace-schedules-v1/example/datastratum.yaml) · [CLI usage](../cli/README.md) · [Verification](../../docs/verification/workspace-jobs-plugins-cli.md)

### Export a query page with a local formatter

Build or obtain a `.dsplugin` for your operating system and CPU. Open **Tools → Export plugins**, select the package and inspect its publisher, permissions and executable fingerprint. Trust it only if you are willing to run its native code under your local account. From a completed PostgreSQL query result, select the formatter, review the retained page and choose an unused output path. The formatter receives the selected page. The bundled SQL table exporter also supports CSV, JSON and Parquet for larger jobs. [Formatter SDK and independent Go example](../../docs/plugin-development/README.md)

### Open the SQL Server workbench

Choose **New connection**, then **SQL Server**. Enter the database host and port, an optional database name and your SQL login. An empty database field starts in `master`. Enter the password through **Open native entry**, then choose **Test connection**, **Save profile** and **Connect**. Verified TLS checks the database certificate and hostname. Choose a private CA under **Transport & trust** when needed. **Plain text** requests an unencrypted database connection, subject to the server’s encryption policy. The test and connection show the transport negotiated with the server.

Expand the connected server in Explorer to choose an accessible database. Opening another database or choosing **Open in New Window** uses the saved login while its credential is available. SQL editors and Table Data open their own sessions for the selected database. Each editor tracks its own transaction and supports T-SQL batches, ordered result sets and cancellation.

If you choose **Run** while the SQL editor is still looking up completion suggestions, the editor shows that it is waiting. **Cancel**, switching away, or starting to close the tab cancels a waiting submission. Once the batch reaches SQL Server, check the execution receipt and transaction state before deciding whether to run anything again.

The environment launcher remains available with `datastratum-desktop --connect-env --engine sqlserver`. The Linux x64 workbench fixture uses SQL Server 2022 CU20. SQL Server 2025 qualification remains open. [Environment settings](../cli/README.md) · [Driver limits and conformance](../../crates/sqlserver/README.md)

Select a table in **Explorer**, then choose **Open Table Data**. Use **Filter**, **Sort** and the page controls to browse. Double-click an eligible cell to edit and save it. For inserts or deletions, use **Review changes** to inspect the exact statements before applying one transaction. Identity and generated fields remain read-only in existing rows.
