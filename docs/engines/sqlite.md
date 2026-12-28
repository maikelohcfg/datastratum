# SQLite

[Open, create and edit a SQLite database](https://www.youtube.com/watch?v=KBwvMql4zNo) (YouTube, 5:00)

## Try a temporary database

On Home choose **Try a sample database → View orders**. Use **Filter rows** to show orders with status `Shipped`. Orders **101** and **103** should remain. [Change a value and inspect the diagram](../getting-started.md). Disconnecting discards this sample.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/sample-shop-orders-dark.png">
  <img src="../images/sample-shop-orders-light.png" width="1280" alt="SQLite sample shop showing the two shipped orders after filtering by status.">
</picture>

## Open your own file

1. Choose **SQLite → Choose file…**. Check the path. Existing files open read-only by default. To make changes to a file you control, choose **Read and write** before **Open database**.
2. Select a table in Explorer. On an eligible cell, press **F2** to edit or **Escape** to cancel. **Save cell** writes immediately on a writable file.
3. For a new file, choose **Create new → Choose location…** and check the path before **Create database**. An existing file needs a different name.

- [Browse tables, views and indexes](../guide/local-files.md#browse-a-sqlite-database-catalog)
- [Run SQL on the selected file](../guide/local-files.md#run-sql-on-a-sqlite-file)
- [Review inserts and deletions](../guide/local-files.md#browse-and-edit-sqlite-table-data)
