# Desktop guide

This guide describes the DataStratum desktop app task by task. New to DataStratum? Start with [getting started](../getting-started.md), which uses a temporary sample shop and needs no server.

- [Install and update](install.md) · [Find your way around](navigation.md) · [Troubleshooting](troubleshooting.md) · [Release guides](versions.md)
- SQL servers — [PostgreSQL](../engines/postgresql.md), [MySQL](../engines/mysql.md), [MariaDB](../engines/mariadb.md), [SQL Server](../engines/sql-server.md)
- Documents and keys — [MongoDB](../engines/mongodb.md), [Redis](../engines/redis.md), [Valkey](../engines/valkey.md)
- Local data — [SQLite](../engines/sqlite.md), [DuckDB](../engines/duckdb.md), [Parquet](../engines/parquet.md)

Screenshots show fictional data in the built desktop interface using simulated connections. Available controls vary by version, permissions, engine and window size.

| Page | What it covers |
| --- | --- |
| [Connect to databases](connections.md) | Saved connection profiles for every server engine, encryption and login, several open connections, SSH bastions, closing windows with unfinished work. |
| [Write and run SQL](sql-editor.md) | SQL editors, parameters, estimated plans, history, private drafts, the PostgreSQL query builder and exporting results. |
| [Browse and edit tables](table-data.md) | Table Data, filters and sorting, **Save cell**, reviewed inserts and deletions, the live database diagram and table export. |
| [SQLite, DuckDB and Parquet files](local-files.md) | Opening local files, their catalogs and editors, and joining DuckDB with Parquet. |
| [MongoDB, Redis and Valkey](documents-and-keys.md) | Collections, documents and aggregation; keys, strings and hash fields. |
| [PostgreSQL schema, backup and administration](postgresql-schema.md) | Schema snapshots, comparison, migration plans, the table designer, backup and restore, and administration views. |
| [Move data](data-movement.md) | Transfers between engines, imports into PostgreSQL and the PostgreSQL–MySQL comparison. |
| [Built-in assistant](assistant.md) | AI providers and reviewed requests about a PostgreSQL table. |
| [External MCP clients](mcp-clients.md) | Pairing an MCP client and the access you can grant it. |
| [Workspaces, jobs and plugins](workspaces.md) | Portable workspaces, scheduled jobs and export formatters. |

Two pages say what has been checked and what is missing: [engine compatibility](../verification/engine-compatibility.md) and [known limits](../verification/limits.md). The command-line tool has its own [guide](../../apps/cli/README.md). To build the app from source, see the [desktop source README](../../apps/desktop/README.md).
