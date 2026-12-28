# MySQL

[Find, filter and edit MySQL rows](https://www.youtube.com/watch?v=9AVf9c3dIhg) (YouTube, 5:00)

## Check the server and find a table

1. Choose **MySQL**, enter the host, port (normally 3306), user and optional initial database. Set [transport and credentials](../guide/connections.md#use-a-saved-mysql-or-mariadb-profile).
2. Choose **Test connection**. Expand **Identity details** to check the reported software and database. If the endpoint identifies as MariaDB, verify the address and use a [MariaDB profile](mariadb.md) for that server.
3. Choose **Save and connect**. Choose a database and a table to see its rows. To check its structure first, use **Browse objects**, inspect the table and choose **Open Table Data**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mysql-dark.png">
  <img src="../images/mysql-light.png" width="1280" alt="MySQL catalog with the selected table, its metadata and Open Table Data.">
</picture>

## Check a value before editing

Use **Inspect value** to distinguish NULL from empty text and to see the full precision of a decimal. Press **F2** on an editable cell. **Escape** cancels. **Save cell** can write immediately. Review inserts and deletions on eligible InnoDB tables before applying them.

For a query, open a SQL tab on that database and run `SELECT DATABASE(), VERSION();`. If the first value is NULL, check which database the tab uses before continuing. Some statements can commit implicitly.

- [Filter, sort and recover a changed row](../guide/table-data.md#browse-and-edit-mysql-or-mariadb-table-data)
- [Run MySQL statements and check results](../guide/sql-editor.md#run-sql-on-mysql-or-mariadb)
- [Transfer PostgreSQL customers into MySQL](../guide/data-movement.md#transfer-postgresql-customers-to-mysql)
