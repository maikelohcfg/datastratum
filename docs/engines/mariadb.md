# MariaDB

[Check a MariaDB connection and update a record](https://www.youtube.com/watch?v=PejTnalD7kE) (YouTube, 3:46)

## Set up a profile

Select **MariaDB** even when a MySQL profile uses the same port. Check the engine under **Connection path**. The server identity is unchecked until the test or connection returns.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mariadb-connection-dark.png">
  <img src="../images/mariadb-connection-light.png" width="1280" alt="MariaDB connection settings for shop before testing the server identity.">
</picture>

## Connect and browse

1. Choose **MariaDB** on Home. Enter the host, port, user and database. Check [TLS and the password target](../guide/connections.md#use-a-saved-mysql-or-mariadb-profile).
2. Use **Test connection → Identity details** to check the MariaDB version and selected database. A conflicting server family blocks connection. Check the profile and endpoint if that happens.
3. Choose **Save and connect**, then choose a table on Home or in Explorer. Use **Filter** and **Sort** to narrow the page. In a narrow window, select a row to see its fields.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mariadb-dark.png">
  <img src="../images/mariadb-light.png" width="1280" alt="MariaDB Table Data with typed values, page controls and the selected connection.">
</picture>

## Change one value

Check the row key and the value's exact type. On an editable field, press **F2**. For a nullable column, **Set NULL** has a different effect from entering empty text. **Escape** cancels. **Save cell** can write immediately. If someone changed the row first, compare the fresh value before deciding whether to edit again.

Open a SQL tab on the same database and run `SELECT DATABASE(), VERSION();` to check its target. The data tab and SQL editor use separate sessions.

- [Edit, insert and delete on eligible tables](../guide/table-data.md#browse-and-edit-mysql-or-mariadb-table-data)
- [Run MariaDB queries and check transactions](../guide/sql-editor.md#run-sql-on-mysql-or-mariadb)
- [Connect through a bastion](../guide/connections.md#route-a-mysql-mariadb-mongodb-redis-or-valkey-profile-through-ssh)
