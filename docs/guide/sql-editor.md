# Write and run SQL

Each SQL tab has its own database target. A new PostgreSQL draft opens its session when you run it. Check the target beside **Run on** before you run anything. SQLite and DuckDB editors are described in [local files](local-files.md).

[Run SQL with shortcuts and parameters](https://www.youtube.com/watch?v=WpGERb9hsMo) (YouTube, 6:00)

## Use the SQL workspace

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/sample-shop-query-dark.png">
  <img src="../images/sample-shop-query-light.png" width="1280" alt="A SQL editor on the sample shop with a query that totals orders per customer, and its four result rows below.">
</picture>

*A query on the sample shop. Rendered from the built frontend in a browser.*

Choose **New SQL** on the connected Home screen or search for `new query` in **Find a command**. Before the first run, the results area stays small to leave room for the draft. Drag its divider to change the size. For PostgreSQL, you can also expand the database in Explorer and choose **New SQL editor**. Check the **Run on** label beside the query actions. Every new SQL tab opens a separate session on that connection. Changing tabs preserves its transaction, temporary tables, draft and most recent run while the tab is open. The footer and execution toolbar identify the active target.

| Action | Behavior | Keyboard |
|---|---|---|
| Run statement | Execute the complete statement at the cursor. | ⌘/Ctrl+Enter |
| Run selection | Execute one or more complete highlighted statements in source order. A partial statement is identified in the editor. | ⌘/Ctrl+Enter with a selection |
| Run all | Execute the entire active tab, including when text is selected. | ⌘/Ctrl+Shift+Enter |
| Estimate | Get PostgreSQL's estimated plan for the current statement or one complete selection. | Tab to **Estimate**, then Enter |
| Format SQL | Reformat the selection, or the whole draft with an empty selection. One Undo restores the previous text. | Shift+Alt/Option+F |

To run only the statement at the cursor while text is selected, open the Run menu and choose **Run current statement**, or press ⌘/Ctrl+Alt+Enter.

Choose a numbered statement under **Results** to inspect its typed rows and page through stored data. **Inspect value** shows the complete selected value. **Messages** shows the command tag, affected rows or SQLSTATE when available. The database grants for the connected account apply to every submitted command. A statement runs when you run it, with no review, also on a connection marked **Production**; only cell edits and staged table changes are reviewed there.

**Transaction** provides Begin, Commit and Roll back for this editor. Under PostgreSQL autocommit, earlier statements may have committed when a later command fails. The workbench stops sending subsequent statements after failure or cancellation. If an acknowledgement is lost, use a fresh editor to check the database outcome before considering another execution.

The editor accepts PostgreSQL 15 to 18 sessions that use UTF-8 and standard-conforming strings. The draft limit is 512 KiB and the batch limit is 128 statements. Use a compatible client such as psql for psql commands and inline COPY data. SQL tabs start in memory. A saved profile can keep individual drafts on this device.

### Time limit and long results

Next to **Cancel**, **Time limit** sets how long each statement may run on this connection: **No limit**, 30 seconds, 2 minutes, 10 minutes or 1 hour. There is no limit unless you choose one. A connection marked **Production** starts at 2 minutes, and a choice made before a connection was marked Production does not carry over. The choice applies to every SQL tab on that saved connection in PostgreSQL, MySQL, MariaDB and SQL Server, and to every SQL tab on one opened SQLite file or DuckDB source. While a statement runs, the toolbar shows its elapsed time next to the limit, and **Cancel** stops it at any point, on MySQL and MariaDB also while the statement waits for a table lock before it starts. A statement that reaches its limit is stopped on the server the same way. On MySQL and MariaDB this also stops a `CALL` to a stored procedure, and a statement that runs a stored function or fires a trigger: the server interrupts the statement the routine is running. The procedure's statements that had already finished keep their changes, and the message says so. Some procedures go on after the interruption, and the `CALL` then shows as completed, as the server reports it: `SLEEP()` returns early and the procedure continues with its next statement, and on MariaDB a `CONTINUE` or `EXIT` handler for `SQLEXCEPTION` catches the interruption. Each MySQL or MariaDB SQL tab holds one named user-level lock, `datastratum_editor_` followed by 32 random hexadecimal characters, from when its session opens until it closes, so that **Cancel** can find a procedure’s statement; it changes no data, anyone with access to `performance_schema` can see it in `performance_schema.metadata_locks` on MySQL, anyone with the `PROCESS` privilege can see the statement that takes it in the process list, the server’s logs can record that statement, and `RELEASE_ALL_LOCKS()` releases it and counts it in its result, after which a `CALL` in that tab cannot be stopped until the tab is reopened. Your own `GET_LOCK()` and `RELEASE_LOCK()` calls in the tab leave it in place. A procedure that runs with its definer’s rights, the default, runs under the definer’s account, so only that account, or an account allowed to see and stop other accounts’ statements, can stop it. If your account cannot see other accounts’ statements, **Cancel** reports about 10 seconds later that it could not stop the statement, and the editor waits for the procedure to end; at a time limit the editor closes its connection about 10 seconds later, the outcome is unknown, and the procedure can go on to its remaining statements. If it can see them (the `PROCESS` privilege) but not stop them, the server refuses at once: **Cancel** says so straight away, and at a time limit the editor closes its connection at once, with the same unknown outcome. **Close** on a MySQL or MariaDB SQL tab first tries to stop its running statement, which can itself take up to 10 seconds (about 20 if the server accepts the connection but does not answer), and then waits up to 2 seconds for the statement to end. If it has not ended, the tab closes and says that the outcome is unknown; the statement runs on to its end, and if DataStratum is still running then, its outcome is recorded in the activity journal. Until it ends, it still counts as one of the connection's eight SQL tabs. **Disconnect** returns at once and frees the profile while such a statement runs on: you can edit, remove or reconnect the profile. A reconnect of the same profile counts the statement against its eight tabs until it ends, and the statement's outcome is still recorded, also when the profile was removed. A running `CALL` that cannot be stopped, as above, is the usual case: on MySQL 8.4.13 and MariaDB 11.4.8, **Close** on a procedure that ran with another account’s rights answered after 12 seconds, and the procedure ran on and made its write. On SQL Server, if a statement sends nothing back for five minutes, DataStratum closes the connection and the statement's outcome is unknown: SQL Server may still finish or roll back the work after it notices the closed connection. For such a silent statement, such as an index rebuild, the 10-minute, 1-hour and **No limit** choices therefore end at five minutes.

The editor keeps up to its display limit of each result: about 2 million rows, less for wide rows. When a plain query reaches that limit, DataStratum asks the server to stop it instead of reading and discarding the rest. The statement is marked **Cancelled**, the result shows the rows it kept, the message *DataStratum stopped this statement on the server when its result reached the display limit*, and **Run again and export all rows…**. The statements after it in the run are not run, and the activity journal records the statement as cancelled. Only a single SELECT, WITH, TABLE, VALUES or SHOW statement with no writing keyword is stopped this way, and only when the editor has no open transaction, because stopping a statement inside one would abort or change it. Other statements, including INSERT … RETURNING and SELECT … FOR UPDATE, are still read to their end. If a stopped query called a function that changes data, the server rolls back the changes it can: PostgreSQL does not roll back sequence values, session-level advisory locks or work done through `dblink`, and MySQL and MariaDB do not roll back changes to non-transactional tables such as MyISAM or AUTO_INCREMENT values.

On PostgreSQL, if the statement finishes at the moment DataStratum asks the server to stop it, DataStratum cannot know whether the stop request will still reach the session. It then shows the complete result, does not run the following statements, and closes the editor's session: open a fresh editor to continue.

**Run again and export all rows…** has no time limit, also on a Production connection, and never stops on its own for lack of rows: it ends when the result ends or when you choose **Cancel export**. It also stops, as **Cancel export** does, if the destination volume would have less than 1 GiB free; on Windows this check does not run. If no rows have been written for 30 seconds, its progress says how long and that the statement may still be working. A database can hold back rows before it sends them, PostgreSQL for example until it has a few kilobytes ready. Rows that do reach DataStratum are written within about two seconds on PostgreSQL, MySQL and MariaDB; on SQLite and DuckDB a single row can wait for the next row or the end of the result. On SQL Server the five-minute silence rule above also applies to an export, including before its first row.

Reloading the window, including the reload after its page crashes, closes its SQL tabs as **Close** would: a running statement is stopped on the server and an open transaction is rolled back. A SQL tab that was still opening closes its new session as soon as it has connected. Until that session has ended it still counts toward the eight SQL tabs a connection can have open, and on MySQL and MariaDB it also counts toward the eight of the connection’s next session if you disconnect meanwhile. On MySQL and MariaDB a statement that cannot be stopped, such as a `CALL` that runs with another account’s rights or that goes on after the interruption, runs on to its end instead, and its open transaction is rolled back then; no page shows that its outcome is unknown. A statement that has already finished outside a transaction (in autocommit), or finishes that way just as the window reloads, keeps its effect, and the reloaded page cannot show its result: its outcome is recorded only in the activity journal (`activity.sqlite`), so check the data before you run it again. A SQL Server SQL tab records nothing there (read from the code): a write cut off by a reload, a quit or a crash leaves no record, so check the data in the database. SQL Server Data tab saves and diagram schema changes are recorded in the activity journal before they are sent, and one that is cut off is recorded as unknown at the next start. An export that is running continues, and **Cancel export** in the exports list still stops it. Its SQL tab closes once the export ends, and until then runs nothing else: a run, a new export or, on SQL Server, a catalog read, a schema change from the diagram, a Data tab from a tab without a saved connection, or a data movement that the replaced page still sends to it is refused, and a run the page started before the reload stops before its next statement. On SQL Server, a run already sent runs to its end. If the export's statement ran inside an open transaction, closing the tab then rolls that transaction back, including the export's own changes. The export job still shows the file as published with the rows the statement returned, with the sentence that the statement ran inside an open transaction.

### Export SQL results

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/activity-dark.png">
  <img src="../images/activity-light.png" width="1280" alt="Activity shows the published preview.csv file and its export status.">
</picture>

Open a completed result in PostgreSQL, MySQL, MariaDB, SQLite, DuckDB or SQL Server. Choose up to 1,000 rows per page and enter a page number to jump through a large result. Wide rows can reduce the number shown per page. DataStratum keeps captured rows in bounded native storage and spills larger captures to private temporary files.

Choose **Export loaded rows…** for the selected result set. **Entire result** writes every row from the original run, even if the source data has changed. **Current page** writes the exact page you are viewing. If a capture limit was reached, DataStratum marks the result as partial and lists the export scopes still available. Pick CSV, Spreadsheet CSV or JSON and choose the destination before starting.

**Run and export…** starts a separate execution. In a SQL Server editor the same action is **Run batch and export first result set…**, or **Run selection and export first result set…** with a selection. When the captured result is incomplete, **Run again and export all rows…** also starts a separate execution. The rows could have changed since the previous run. Only rerun SQL whose effects you understand. Review the current statement or one complete selected statement, choose a destination, and confirm to run it on the editor's session and stream its first result set to the file. SQL Server uses one T-SQL batch. Standard transaction and permission rules apply. A file error and a database outcome appear in their respective receipts. Closing a window lets a running **Run and export** finish; quitting asks first, then cancels it as **Cancel export** does and asks the database to cancel its statement. A write it completed before the cancel arrived keeps its effect if it was committed; one in a transaction that is still open is rolled back, because nothing commits the editor's session as DataStratum quits (read from the code). [Limits](../verification/limits.md)

The export job records whether its statement was sent inside a transaction that was open on the editor's session, such as after `BEGIN` or `START TRANSACTION`, or with MySQL or MariaDB `autocommit` off. Such an export is not refused. The exports list and the job's details then say *Ran inside an open transaction: any change it made is kept only if that transaction is committed.* This is shown for a query as well as for a statement that writes, such as `INSERT … RETURNING`, because DataStratum does not decide which statements write. The sentence stays on the job when you later commit or roll back: DataStratum does not follow the transaction after the export. When the session's state could not be read, the job says instead that it is not known whether the statement ran inside an open transaction. How each engine reads the state:

- PostgreSQL: the session's transaction status as the statement is sent.
- MySQL and MariaDB: the server's in-transaction status and `autocommit` after the editor's previous statement, and again after the exported statement. A `CALL` whose procedure starts a transaction, or turns `autocommit` off, and leaves it that way is therefore recorded as inside one. A statement that commits implicitly, such as most DDL, ends the open transaction, so an export after it is recorded as outside one when `autocommit` is on. A procedure that opens and ends its own transaction, when none was open before it, is recorded as outside one, even if it rolled back: the file can then hold rows it returned from changes it undid. With a transaction already open before it, the export is recorded as inside one. On MariaDB, `XA START` in a SQL tab opens a transaction that the tab shows, and an export inside it is recorded as inside one. MySQL refuses `XA` statements from a SQL tab (error 1295: not supported in the prepared statement protocol, which the editor uses), so no XA transaction can be open there. The versions on which this was checked are listed in [Verification limits](../verification/limits.md).
- SQLite: whether the editor's connection is in autocommit mode as the statement is sent.
- DuckDB: an editor tab runs single analytical `SELECT` statements and refuses `BEGIN`, so its exports never run inside a transaction.
- SQL Server: the session's transaction depth (`@@TRANCOUNT`) before and after the batch. A batch that leaves a transaction open is recorded as inside one. A batch that opens a transaction and also commits or rolls it back, when none was open before it, is recorded as outside one, even if it rolled back, because no transaction stays open after it: the file can then hold rows returned by changes the batch undid, such as `OUTPUT` rows.

CSV keeps duplicate headings in order. JSON needs unique headings and preserves exact numeric values as strings. The query result formats remain bounded by native protocol and writer limits. Parquet requires a lossless declared column schema and remains available for qualifying table exports.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/sql-export-dark.png">
  <img src="../images/sql-export-light.png" width="1280" alt="Export loaded rows showing the retained result size and destination choice.">
</picture>

### Use SQL parameters

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/parameters-dark.png">
  <img src="../images/parameters-light.png" width="1280" alt="Parameters inspector for an exact numeric amount and a text note.">
</picture>

1. Type a query such as `SELECT :amount::numeric AS amount, $1::text AS note;`. Choose **Run statement**, **Run selection**, or **Run all**. The inspector lists the parameters used by those statements and the lines where they occur. **Parameters** also opens the inspector for setup before a run.
2. Enter the exact text for each value. Choose **Empty text** to bind a zero-length string or **SQL NULL** to bind a null. Typing a decimal such as `9007199254740993.0700` preserves all its digits. A repeated key uses the same value in every statement in the reviewed scope.
3. Choose the inspector’s **Run statement** or **Run N statements** to execute. **Keep editing** dismisses the review and retains the values in this tab. Changes to the SQL, execution range or active tab expire a pending review. Choose **Review again** to inspect the current scope.

Values live in the editor session’s memory. Closing the tab or replacing the connection clears them. PostgreSQL resolves each parameter’s type when it prepares the statement. If **Messages** shows SQLSTATE `42P18`, use an explicit cast such as `:term::text` where appropriate.

### Inspect a PostgreSQL estimated plan

[Read a PostgreSQL query plan](https://www.youtube.com/watch?v=R1BbKF1xSC4) (YouTube, 6:00)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/estimate-dark.png">
  <img src="../images/estimate-light.png" width="1280" alt="Estimated PostgreSQL plan tree with a limit, nested loop and index scan.">
</picture>

1. Place the cursor in one statement or select one complete statement. Choose **Estimate**. For example, try `SELECT id, total FROM public.orders WHERE customer_id = :customer_id::bigint` on a PostgreSQL database with such a table. Supply a customer id and choose **Estimate statement**. The database plans the statement on this editor's connection.
2. In **Plan**, select a node to see the relation or index, startup and total costs, estimated rows and average row width. Costs use PostgreSQL planner units. Use the arrow keys to move through the tree, Left or Right to collapse and expand, and Enter for details. **Estimated statement** shows the SQL and range used for that estimate.
3. Switch back to **Results** or **Messages** to inspect the previous SQL run. Editing the SQL, changing the reviewed range or changing a bound value marks the plan as an earlier estimate. Choose **Estimate again** to request the new plan.

The action supports queries, including VALUES and CTEs, and PostgreSQL INSERT, UPDATE, DELETE and MERGE. The workbench uses `EXPLAIN (ANALYZE FALSE, FORMAT JSON)`. Cancelling an active estimate displays the confirmed outcome when PostgreSQL replies.

### Reopen a query from history

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/history-dark.png">
  <img src="../images/history-light.png" width="1280" alt="Query history with a selected statement template and the recording period.">
</picture>

On PostgreSQL choose **Tools → Query history**. Search loaded entries by command, status or displayed date. For example, type `failed` to narrow the list. Choose **Load more** to include older entries. Searching does not read SQL text or rerun a statement.

1. On a connected PostgreSQL workbench, open the **SQL** side panel and choose **Query history** under **Current connection**. Choose **Set up recording…** to enable local recording for this connection revision. Select 1, 7 or 30 days. Recording starts with the next SQL run.
2. Select a statement to see its execution outcome, originating editor session and position in the run. **Not run** identifies a statement that never reached execution. **Outcome unknown** calls for checking database state in a fresh session before retrying a write. A completed statement inside a transaction still depends on that transaction's commit or rollback.
3. Choose **Open as SQL draft** on a receipt that has a template. The new tab contains the statement structure, original parameter keys and fresh placeholders for supported literals. Enter the values you want to use and explicitly choose Run. Statements that cannot safely produce a template still have an outcome.

Identifiers such as table and column names can appear in a saved template. Comments, original literal values, bound values and results are excluded. **History settings** controls retention and clearing. Turning recording off removes this revision's entries. Reconnecting the same saved profile after a restart restores its history. Editing the saved profile starts a separate revision. The environment launcher creates a new connection identity each time it starts.

### Keep and recover private SQL drafts

[Recover a SQL draft and export the results](https://www.youtube.com/watch?v=SbCW7GT8-LA) (YouTube, 5:59)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/drafts-dark.png">
  <img src="../images/drafts-light.png" width="1280" alt="Private drafts showing the stored SQL for Orders.sql beside the draft list.">
</picture>

Choose **Tools → Private drafts** to find saved SQL for this PostgreSQL connection. When several drafts are listed, search the titles and dates. Press **Enter** on a single match to inspect the draft or **Escape** to clear the search.

1. Connect using a saved PostgreSQL profile. In the SQL tab you want to keep, choose **Keep draft on this device…** and confirm **Keep draft**. DataStratum saves the exact editor text, including comments, incomplete statements and typed literals. Anyone using your device account can read it. The other SQL tabs keep their existing storage choice.
2. Edit normally. **Saved on this device** confirms the latest save. If a save was interrupted, **Check device copy** reads the native record. If another window saved a different edit, **Compare copies…** shows both texts. **Keep separate copy** preserves your version as a new draft.
3. After restarting, reconnect the saved profile, open the **SQL** side panel and choose **Private drafts** under **Current connection**. Select an entry and choose **Open in SQL editor**. The SQL opens unsent, with empty parameter values and results and an idle transaction. **Focus open editor** returns to a draft already open in this workbench.
4. **Remove…** deletes the selected device copy. An open tab keeps its current text in memory. After a profile change, **Earlier revisions** lets you read, copy or remove the SQL saved against the old settings. Editors opened through the environment launcher are temporary.

## Build a PostgreSQL query

[Build a PostgreSQL join visually](https://www.youtube.com/watch?v=bhNsvn2L8Ts) (YouTube, 5:00)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/query-builder-dark.png">
  <img src="../images/query-builder-light.png" width="1280" alt="PostgreSQL query builder showing the source table and generated SQL.">
</picture>

1. Open a table or view in **Explorer** and choose **Query builder** on its Data tab. The draft starts with the first visible field and a limit of 100 rows.
2. Choose **Add join** to follow an outgoing foreign key. An **INNER** join keeps matching rows. A **LEFT** join also keeps source rows with no related match. Composite keys use all the column pairs shown.
3. Use **Add column** to select fields or aggregates and give them output names. The arrows change their order. **Add filter** combines typed conditions with AND. Choose **IS NULL** to match a database null or enter an empty value to match empty text.
4. **Edit options** controls grouping, sort direction, NULL placement and the row limit (1–1,000). An aggregate groups by the other selected plain fields. The preview shows the generated SQL and the PostgreSQL type of each output. If access changes, choose **Reload available fields** to refresh the catalog for the current login.
5. Choose **Open in SQL editor** to make an editable copy on its own connection to the same target. Use the ordinary SQL workspace to format the query and run a statement, a selection or the whole tab. You can return to the builder and make another copy. Each SQL tab keeps its own edits, results and transaction when you close the builder.

## Run SQL on MySQL or MariaDB

1. Choose **New SQL editor** under the database in Explorer, or **New query** in the connection details or catalog. Each query tab opens a fresh session. Check the server and database beside **Run on**. The footer identifies the editor session, profile revision, autocommit and transaction state.
2. **Run statement** executes the statement at the caret. Highlight complete statements to use **Run selection**. **Run all** sends this tab’s statements in order and stops on an error or a cancellation request. Use ⌘/Ctrl+Enter for the current scope and ⌘/Ctrl+Shift+Enter for the whole tab.
3. **Format SQL** formats the complete selection or the whole draft. The native dialect check validates the replacement before the editor applies it. Undo restores the previous text and selection. The editor understands client-side delimiter lines and checks quoting against the observed session SQL mode.
4. In **Results** or **Messages**, select a statement to inspect its outcome. Results can contain multiple result sets and bounded pages. **Inspect value** shows the exact selected value, including large unsigned integers, high-precision decimals, hex bytes and fractional temporal values. Database NULL, empty text and empty binary have separate representations.
5. The transaction menu acts on the selected tab’s session. **Cancel** requests interruption and waits for the server’s response. If a commit acknowledgement is lost, open a fresh query tab and read the affected row before deciding whether any further action is necessary.

If a query fails or is cancelled before returning a row, **Messages** opens with the outcome and any database error code. For example, error 1242 means a subquery returned multiple rows where SQL expected one value. When the server sends some rows before an error, you can inspect those rows in **Results**. Check the warning before treating them as complete.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mysql-sql-dark.png">
  <img src="../images/mysql-sql-light.png" width="1280" alt="MySQL query results with an unsigned integer, decimal, binary value and local timestamp.">
</picture>

## Run T-SQL on SQL Server

Choose **New SQL editor** under a SQL Server database in Explorer. Each editor has its own session and transaction, runs T-SQL batches separated by `GO`, and returns ordered result sets with their native types. **Cancel** works as on the other engines; see [engine compatibility](../verification/engine-compatibility.md) for what a cancel does to an open transaction.

If you choose **Run** while the SQL editor is still looking up completion suggestions, the editor shows that it is waiting. **Cancel**, switching away, or starting to close the tab cancels a waiting submission. Once the batch reaches SQL Server, check the execution receipt and transaction state before deciding whether to run anything again.

In this example, `GO` separates two batches. Check the result selector to switch between the returned sets. The page controls apply to the selected result.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/tsql-dark.png">
  <img src="../images/tsql-light.png" width="1280" alt="SQL Server editor with two batches divided by GO and the first batch selected in Results.">
</picture>
