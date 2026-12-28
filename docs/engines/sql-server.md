# SQL Server

[Choose a SQL Server database and run T-SQL](https://www.youtube.com/watch?v=dzOrNpy9hxQ) (YouTube, 4:40)

## Choose the correct database

1. Choose **SQL Server**. Enter the host, port, SQL login and database. Leaving the database blank starts in `master`. Use the protected password prompt and [check the negotiated encryption](../guide/connections.md#connect-to-sql-server).
2. Choose **Save and connect**, then select the intended database. Expand the schema. Check both names when tables in different schemas share a name.
3. Choose a table to browse data. In the catalog, choose **Open Table Data**. In a small window, use **Toggle side panel** to bring back Explorer.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/sql-server-dark.png">
  <img src="../images/sql-server-light.png" width="1280" alt="SQL Server showing the finance database and its schema-qualified orders table.">
</picture>

## Verify the T-SQL session

Open a SQL editor for the target database and run the following query.

```sql
SELECT DB_NAME() AS database_name, SUSER_SNAME() AS login_name;
```

Check the returned names. For a batch, inspect each result set and its messages. Editors have independent transaction state.

In the grid, double-click a supported cell to edit it. Existing identity and generated fields stay read-only. If SQL Server reports the row changed, refresh it and compare before editing again.

- [Run T-SQL and cancel a batch](../guide/sql-editor.md#run-t-sql-on-sql-server)
- [Browse and edit SQL Server rows](../guide/table-data.md#browse-and-edit-sql-server-table-data)
