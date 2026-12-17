# Engine compatibility

This matrix lists the server versions DataStratum 0.1.0 was exercised against and what was exercised on each. All checks ran between 25 November and 16 December 2026 against disposable, project-owned containers or files, usually over verified TLS. Most ran on macOS arm64; Linux checks ran on amd64, either natively or in containers emulated on Apple Silicon. See [first use, editing and navigation](desktop-usability.md#evidence-and-limits) for the latest Linux checks per engine, [platforms and performance](release-candidate.md) for operating systems and installers, and [known limits](limits.md) for sizes and unsupported cases.

A version that passed the SQL editor checks is not automatically qualified for every backup, administration or write workflow on that version. Where only one version ran a workflow, the table says so.

| Engine | Versions exercised | Read and query | Write and change | Engine-specific notes |
| --- | --- | --- | --- | --- |
| PostgreSQL | 15.20, 16.16, 17.12, 18.7 (editor and CLI). All other workflows on 16.16 only. | Catalog, SQL editor with parameters, estimated plans, history and drafts, query builder, typed grid with foreign-key navigation, export to CSV, JSON and Parquet. | Reviewed grid edits, append import, table designer (new tables, added columns), schema snapshot, comparison, migration plan, apply and verification, backup and restore with the installed `pg_dump` and `pg_restore`. | The fullest workflow. On 15.20 a numeric literal with separators such as `1_000` is rejected before it is sent. Restore verification excludes rules, policies, routines and non-ordinary relations. |
| MySQL | 8.0.46, 8.4.13. Grid edits, transfers, SSH and MCP on 8.4.13 only. | Catalog of tables and views, SQL editor with SQL modes, transactions and cancellation, typed grid. | Reviewed grid edits and inserts, transfers to and from PostgreSQL, a keyed comparison with PostgreSQL that works only for one fixed `customers` table shape. | Foreign keys are replaced by a separate drop and add because MySQL refuses an atomic replacement. |
| MariaDB | 10.11.19, 11.4.8. Grid, navigation and transfers also on 11.6.2. Debian's 11.8.9 package on Linux x64 for connections, SQL, grids, writes and transfers. | As MySQL, with MariaDB detected and named separately. | As MySQL. | A login that can only `SELECT` sees key columns but no constraint definitions. Debian's package reports its own version comment; the driver accepts it only with that exact comment and otherwise reports the identity as unrecognized. |
| SQL Server | 2022 CU20 (16.0.4205.1), Linux x64 container under emulation. 2025 not yet qualified. | SQL editor with `GO` batches, ordered result sets, exact typed values and native errors. Typed grid. | Grid writes and transfers over verified TLS and plain TCP. | Cancelling while rows are streaming usually closes that session, and SQL Server rolls back its open transaction. The session and transaction are kept only when the cancel arrives between results. Saved profiles can use an SSH route; only the driver test of a routed session has run. |
| SQLite | 3.54.1 (bundled) | Open or create a local file, catalog, SQL editor with per-tab transactions, typed grid. | Reviewed grid edits and inserts, transfers between files. | Existing files open read-only unless you choose write access. Hard-linked files are refused. A `COMMIT` that fails while another reader holds a lock leaves the transaction open for you to decide. |
| DuckDB and Parquet | DuckDB 1.4.2 | DuckDB files and single Parquet files, SQL editor, explicit copies, joins and basic charts. | Reviewed inserts into a DuckDB file opened with write access; transfers to and from DuckDB files. | Files open read-only by default. Parquet is always read-only. Nested types are not shown in previews. |
| MongoDB | 7.0.48, 8.0.20 (standalone and single-member replica set) | Databases and collections, BSON values with typed filters, bounded aggregation. | Reviewed edits of scalar fields, inserts and deletes, with a fresh read to verify. | Values keep their BSON types, for example Int64 and Decimal128. Through SSH, only a single directly addressed server works. |
| Redis | 7.4.12, 8.2.11. 8.0.2 on Linux x64. | Cursor-based key scans, exact key bytes, type, TTL, hash fields. | Reviewed string replacement that keeps the TTL, guarded against concurrent changes. Grid inserts and deletes on 7.4.12. | Standalone servers only; no Cluster or Sentinel. RESP2 over TLS. |
| Valkey | 8.1.3, 9.2.1. 8.1.1 on Linux x64. | As Redis. | As Redis. Grid inserts and deletes on 8.1.3. | Tested separately from Redis. If the account cannot run `INFO`, the configured identity is shown instead of the detected one. |

## Shared capabilities

| Capability | PostgreSQL | MySQL / MariaDB | SQL Server | SQLite | DuckDB | MongoDB | Redis / Valkey |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Saved profile with OS credential store | Yes | Yes | Yes | File | File | Yes | Yes |
| Verified TLS by default, plain text on request | Yes | Yes | Yes | n/a | n/a | Yes | Yes |
| SSH route through a pinned bastion | Yes | Yes | Driver test only | n/a | n/a | Single server | Standalone |
| Transfers between engines | Yes | Yes | Yes | Yes | Yes (Parquet as source only) | Yes | Yes |
| Read-only SQL for the assistant and MCP clients | Yes | Yes | No (catalog only) | Read-only file session | No | No (collection metadata) | No (keyspace statistics) |

Every saved network profile starts with verified TLS, which checks the certificate and hostname. **Plain text** is a per-profile choice; the connection details then say **Unencrypted TCP**, or **No database TLS** behind a bastion. For SQL Server, plain text still uses encryption when the server requires it, with the certificate and hostname verified. SSH routes for PostgreSQL, MySQL, MariaDB, MongoDB, Redis and Valkey were exercised on macOS arm64. AI and MCP results, including which clients and providers were exercised, are in [AI integrations](ai-integrations.md), [MCP permissions](mcp-permissions.md), [MCP grant lifetime](mcp-grant-lifecycle.md) and [AI providers](ai-providers.md).

## Reproduce

The [verification guide](README.md) lists the command for each engine. Every check uses the [project fixtures](../../fixtures/README.md) or starts its own disposable container.
