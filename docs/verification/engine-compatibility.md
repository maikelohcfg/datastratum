# Engine compatibility for the technical preview

Choose an engine below to see which tasks have been tested. Each report covers the versions and platforms it names. Testing the editor on a server version does not establish support for every backup, administration or data-change operation on that version.

To explore the desktop without setting up a server, [open the sample shop](../getting-started.md). See [desktop checks by engine](desktop-usability.md#evidence-and-limits) for recent Linux results, including the Debian build of MariaDB and additional Redis and Valkey versions. Use the [verification guide](README.md) to repeat a check.

| Database | Versions tested | Workflows and evidence |
| --- | --- | --- |
| PostgreSQL | 15.20, 16.16, 17.12 and 18.7 for the editor and CLI. 16.16 for the full workflow. | [Connections and SQL](postgres-versions.md) cover TLS, catalog, plans and transactions. See also the [million-order workflow](m2-scale.md), [schema changes](postgres-migration-apply.md), [drift resolution](postgres-migration-drift.md) and [backup and restore](postgres-backup-restore.md). |
| MySQL | 8.0.46 and 8.4.13 | [SQL](mysql-mariadb-sql.md) covers engine identity, SQL modes, transactions and cancellation. [Table Data](mysql-mariadb-table-data.md) covers native types and reviewed writes. A separate [transfer from PostgreSQL](postgres-mysql-transfer.md) used 100,000 customer rows. |
| MariaDB | 10.11.19, 11.4.8 and 11.8.9 | See the [catalog](mysql-mariadb-catalog.md), [SQL dialect](mysql-mariadb-sql.md) and [typed edits](mysql-mariadb-table-data.md). The [11.8.9 checks](desktop-usability.md#evidence-and-limits) include server identification and conflict handling. |
| SQLite | 3.54.1 | [Local files](sqlite-local-files.md), [catalog](sqlite-catalog.md), [SQL](sqlite-sql.md) and [Table Data](sqlite-table-data.md) cover file identity, native types, transactions, cancellation and verified row edits. |
| DuckDB and Parquet | DuckDB 1.4.2 | [Local files](duckdb-local-sources.md) open read-only by default. A DuckDB database opened with write access supports [reviewed changes](workbench-qa-2026-12-09.md). Parquet stays read-only. See [SQL](duckdb-sql.md) and [analytics](duckdb-analytics.md) for queries, joins, charts and cancellation. |
| MongoDB | 7.0.48 and 8.0.20 | [Collection browsing](mongo-collections.md) includes native BSON values and typed filters. [Document edits](mongodb-document-edit.md) include staged Int64 changes with independent verification. [Aggregation](mongodb-aggregation.md) has separate limits. |
| Redis and Valkey | Redis 7.4.12, 8.0.2 and 8.2.11. Valkey 8.1.1, 8.1.3 and 9.2.1. | [Key browsing](redis-valkey-keys.md) covers cursor traversal, binary values and expiry. See [hash fields](redis-valkey-hash-browser.md) and [string editing](redis-valkey-string-edit.md) for guarded writes and conflicts. |
| SQL Server | 2022 CU20 (16.0.4205.1) on Linux x64. 2025 qualification is open. | The CLI and desktop share a [TDS driver](../../crates/sqlserver/README.md) for GO batches, typed results, native errors and transactions. [Workbench checks](workbench-data-workflows.md) cover writes and cancellation over verified TLS and plain TCP, including retirement after a lost reply. |

## Additional checks

- [SSH routes](ssh-all-engines.md) describe the connection types and server configurations tested through a bastion.
- [Restricted SQL](mcp-restricted-sql.md) covers read requests from external clients on PostgreSQL, MySQL and MariaDB. The shared service has a restricted SQLite read handle. External clients cannot obtain a SQLite grant.
- [Platform qualification](release-candidate.md) lists separate installer checks. The [implementation plan](../implementation-plan.md) describes milestone scope.
