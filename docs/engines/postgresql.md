# PostgreSQL

[Connect to PostgreSQL, edit a row and run SQL](https://www.youtube.com/watch?v=c3jXMLEpHAc) (YouTube, 7:00)

## Open a table

1. Pick **PostgreSQL** on Home. Enter the server, initial database, user and environment. Check [the certificate and login](../guide/connections.md#use-a-saved-postgresql-profile), then **Save and connect**.
2. Expand the database and schema. Choose a table to load its first page. Check the database and schema above the grid before changing anything.
3. Filter a column to a known value. Select a cell to inspect its type. To try an edit without saving, press **F2** on an editable cell and then **Escape**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/postgresql-dark.png">
  <img src="../images/postgresql-light.png" width="1280" alt="Table Data showing the orders table and selected PostgreSQL database in Explorer.">
</picture>

## Check where a query will run

Open **New SQL** on the intended database. Check **Run on**. Place the cursor in the following statement and choose **Run statement**.

```sql
SELECT current_database(), current_schema(), current_user;
```

Compare the result with the database and account you intended. Each editor has its own session and transaction. [Run SQL with parameters or inspect an estimated plan](../guide/sql-editor.md#use-sql-parameters).

## Next tasks

- [Edit keyed rows and review changes](../guide/table-data.md#postgresql-table-data)
- [Import a CSV into an existing table](../guide/data-movement.md#import-a-local-file-into-postgresql)
- [Compare schemas and review a migration](../guide/postgresql-schema.md#compare-two-saved-postgresql-schemas)
- [Back up and restore a database](../guide/postgresql-schema.md#back-up-and-restore-a-postgresql-database)
- [Inspect server activity](../guide/postgresql-schema.md#inspect-postgresql-administration)
