# Find your first order

Use **Sample shop** to try DataStratum with fictional data. It runs on your computer in a temporary SQLite database. You can finish the walkthrough without writing SQL or setting up a server.

[Follow the sample shop walkthrough](https://www.youtube.com/watch?v=itJjZT7QG1U) (YouTube, 5:00)

If you haven't opened DataStratum yet, [choose an installer](guide/install.md). This is a technical preview. Use disposable data for evaluation.

## Find the two shipped orders

1. On Home, choose **Try a sample database**, then **View orders**. You should see six orders. **Find a command** also offers **Try a sample database**.
2. Choose **Filter rows**. In the first filter, choose the **status** column and leave the comparison at equals.
3. Enter `Shipped` and choose **Apply filter**. Only orders **101** and **103** match.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/sample-shop-orders-dark.png">
  <img src="images/sample-shop-orders-light.png" width="1280" alt="Sample shop filtered to the two shipped orders, 101 and 103.">
</picture>

**Using the keyboard?** On Home, press **Tab** to reveal **Skip to workspace** and **Enter** to move into Home. Tab to **Try a sample database** and press **Enter**. Then tab to **View orders** and press **Enter**. From the first cell, move right twice to **Shipped**. Press **Shift+F10**, use the arrow keys to choose **Filter by this value…** and press **Enter**. Check the filter and choose **Apply filter**. **Escape** closes the filter without applying it.

The label above the grid shows which filter is active. Select the label to change it or its **×** to remove it. You can also open a column menu to sort or filter that column. Moving a column header changes how you see the table. It leaves the database structure alone.

## Change one value and back out

1. Double-click **Shipped** on order **101**, or focus the cell and press **F2**. Enter `Pending`.
2. Press **Escape**. The value should still be **Shipped**. Moving focus or cancelling never writes to the database.
3. Repeat the edit. Check the field and row shown in the editor, then choose **Save cell** or press **⌘+Enter** on macOS or **Ctrl+Enter** on Windows and Linux. The sample saves the new value.

Order **101 disappears from the filtered list**. It's still in the table. Remove the filter to see it with the new status. To change several rows at once, select them and stage a deletion or use **Insert row**. Both open a review before saving.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/sample-shop-review-dark.png">
  <img src="images/sample-shop-review-light.png" width="1280" alt="Review staged changes for the sample shop: deleting order item 6 from order_items, with the DELETE statement and its id parameter shown before anything is applied.">
</picture>

*A staged deletion in the review, before anything is written. Rendered from the built frontend in a browser with the sample shop.*

## See which customer placed the order

In **Explorer**, choose **Database diagram** under **Sample shop**. The four cards stand for tables. The three arrows show how rows refer to one another. Select the connector from `orders.customer_id` to `customers.id` to inspect that relationship.

Drag a card by its header to move it. **Fit visible tables** adjusts the zoom. **Show related tables** focuses on a table's neighbors. **Back to catalog diagram** returns to the wider view. Moving cards changes the layout only. Database changes have their own **Edit structure** controls and review.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/sample-shop-diagram-dark.png">
  <img src="images/sample-shop-diagram-light.png" width="1280" alt="The orders table linked to customers and order_items in the sample shop diagram.">
</picture>

### Optional query

Choose **New SQL editor** under **Sample shop**. Check that **Run on** shows **Sample shop / main**. Paste these four lines, place the cursor in the statement and choose **Run statement**.

```sql
select o.id, c.name
from orders as o
join customers as c on c.id = o.customer_id
where o.id = 101;
```

You should see **101** and **Maya Chen**. The query follows the same relationship as the diagram. A filter in a table tab has no effect on this query.

**Run selection** acts on the highlighted statements. **Run all** runs the whole tab. SQL can change data immediately, even if you have no staged grid changes. Check the target and the scope each time.

If you close the window while editing, choose **Keep editing** or press **Escape** to return to your work. **Discard and close** abandons unfinished work in that window. If you lose the connection during a save, check what changed before you try again.

## Start over

Choose the **×** beside **Sample shop** in Explorer and confirm **Disconnect**. Disconnecting discards this temporary database, open queries and edits. Choose **Try a sample database** again for a fresh copy. Closing a single tab leaves the other tabs and the connection open.

## Use your own data

| You want to | First step |
| --- | --- |
| Read a file | Choose **Open a file**, then SQLite, DuckDB or Parquet. Start read-only. Check the full file path before enabling writes on a database file. Parquet stays read-only. |
| Connect to a server | Select the engine on Home or use **+** in Explorer. Enter the server details, check the environment and choose **Save and connect**. Choose **Save profile** to save without connecting. |
| Choose a database | Choose a table or collection on Home, or **Browse keys** for Redis and Valkey. If you connected without a database, pick one first. Use Explorer to switch databases. Your login determines what you can see. Selecting another database leaves existing tabs attached to their original targets. |
| Export a query | **Export loaded rows…** uses the original results. If only the first rows were kept, **Run again and export all rows…** starts a new execution where available. Data may have changed. Review the statement before rerunning it. [Export options](guide/sql-editor.md#export-sql-results) |
| Copy tables | Open the source and destination in one window. [Review a copy without writing](#review-a-copy-without-writing) to check the destination and how matching rows would be handled. |

For a server connection, keep verified TLS unless you know the endpoint requires plain text. Plain text leaves the database connection unencrypted. Choose a passwordless option only when the server is configured for it. [Encryption and authentication by engine](guide/connections.md#choose-encryption-and-authentication)

### Review a copy without writing

Use two disposable databases with matching tables and primary keys. A source is where the rows come from. The destination is where the copy would write. **Sample shop** is temporary and stays out of transfers.

1. Open the source and the destination. For SQLite, open the source read-only and choose **Read and write** for the destination.
2. In Explorer, choose **Transfer data…**. Check both connection names and the destination environment. Search for the tables you need. **Select matching** selects the search results, including tables below the visible list.
3. Choose **Go to write mode**. Use **Insert missing** to keep existing destination rows with the same key. For example, if order 101 already exists, it stays as it is. **Append** stops the table on a duplicate key. **Upsert** can change existing rows.
4. Use **Edit mapping** to choose a different destination table or skip one. If the plan needs a destination, choose **Find first incomplete mapping** when available.
5. Choose **Review transfer**. Check the destination, matching keys, write modes and skipped count. Stop here to leave both databases unchanged. [Transfer options and limits](guide/data-movement.md#transfer-data-or-migrate-schema-and-data)

### When something looks wrong

- **A server disconnected.** Check **Database sessions** in Explorer. Other databases on the same server may still have open sessions. You can keep working there, close one, or open the saved profile and choose **Connect** to restore server browsing.
- **A table looks empty.** Check the connection and database, then remove active filters. Clear the table search in Explorer if a table name is missing.
- **Editing is unavailable.** Check file access, permissions and whether the app can identify one row safely. A query result is read-only. Open the table from Explorer to edit it.
- **A query completed but only the first rows are shown.** Page size and the amount of data kept are separate limits. Changing page size won't recover rows that weren't kept. Use the export options above for a new capture.
- **An operation says the outcome is unknown.** Check the affected data in a fresh session before retrying. A server can save a change even if its reply never arrives.

For more, see the [desktop guide](guide/README.md) and [engine feature matrix](verification/engine-compatibility.md). If a step fails, a [report with the sample steps](../CONTRIBUTING.md#before-you-start) helps maintainers reproduce it without access to your data.
