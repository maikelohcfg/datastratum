# Engine compatibility for the technical preview

The version column identifies engines exercised through DataStratum. Installed platform coverage and remaining release checks are recorded separately for each package. A successful SQL editor run qualifies the operations exercised on that version. Additional administration, backup and data-change workflows have their own fixture records.

| Database | Measured versions | Workflows and evidence |
|---|---|---|
| PostgreSQL | 15.20, 16.16, 17.12 and 18.7 for the editor and CLI. 16.16 for the full workflow. | Verified TLS, SQL, catalog, plans, transactions, conflict resolution, CSV/JSON/Parquet, schema change and backup/restore. [Four-version qualification](postgres-versions.md) · [Million-order workflow](m2-scale.md) · [Migration verification](postgres-migration-apply.md) · [Restore](postgres-backup-restore.md) |
| MySQL | 8.0.46 and 8.4.13 | Distinct engine identity, native types, SQL modes, catalog, transactions, cancellation and table changes. PostgreSQL customer transfer has a separate 100k-row acceptance run. [SQL](mysql-mariadb-sql.md) · [Table Data](mysql-mariadb-table-data.md) · [Transfer](postgres-mysql-transfer.md) |
| MariaDB | 10.11.19 and 11.4.8 | Authenticated MariaDB connections, native catalog and SQL dialect, typed edits and verification. [Catalog](mysql-mariadb-catalog.md) · [SQL](mysql-mariadb-sql.md) · [Table Data](mysql-mariadb-table-data.md) |
| SQLite | 3.54.1 | Native file handles, catalog, exact cell types, tab-specific transactions, cancellation and row edits with fresh verification. [Local files](sqlite-local-files.md) · [SQL](sqlite-sql.md) · [Table Data](sqlite-table-data.md) |
| DuckDB | 1.4.2 | Read-only local database and Parquet sources, native queries and types, explicit materialization, joins, charts and cancellation. [Local sources](duckdb-local-sources.md) · [SQL](duckdb-sql.md) · [Analytics](duckdb-analytics.md) |
| MongoDB | 7.0.48 and 8.0.20 | Native BSON browsing, typed filters, staged Int64 edits with fresh verification and bounded aggregation. [Collections](mongo-collections.md) · [Editing](mongodb-document-edit.md) · [Aggregation](mongodb-aggregation.md) |
| Redis and Valkey | Redis 7.4.12 and 8.2.11. Valkey 8.1.3 and 9.2.1. | Authenticated cursor traversal, binary inspection, TTL, hash browsing and reviewed string edits with conflict checks. [Key browser](redis-valkey-keys.md) · [Hash fields](redis-valkey-hash-browser.md) · [String editing](redis-valkey-string-edit.md) |
| SQL Server | 2022 and 2025 targeted. Live x64 qualification outstanding. | TDS driver, TLS configuration, native error fields, ordered result sets, GO batches, exact typed values, attention and transaction states are implemented. The terminal file runner and desktop use the same adapter. [Driver and supported-host test](../../crates/sqlserver/README.md) |

[Platform and POC qualification](release-candidate.md) · [Milestone scope](../implementation-plan.md)
