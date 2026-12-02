# Running a saved PostgreSQL query

Use `datastratum query --file queries/report.sql` to run one trusted UTF-8 query against an explicitly configured PostgreSQL 16 connection. The CLI uses the same statement planner, TLS connector and typed value decoder as the desktop. It runs independently of the desktop and keeps the activity journal in the private state directory.

Configure `PGHOST`, `PGDATABASE` and `PGUSER` in the invoking environment. Optional settings include `PGPORT` (default 5432), `PGHOSTADDR`, `PGPASSWORD` and `PGSSLROOTCERT`. TLS verifies the server certificate and hostname. Provide any required credential through the invoking process’s environment. A stable `--connection-id UUID` associates successive runs with the same local activity identity. Each run opens its own session.

```sh
datastratum query --file queries/report.sql --limit 25
```

A query file can contain one complete, parameter-free cursor query such as a SELECT, a WITH query or VALUES. PostgreSQL executes it under the configured login in a read-only transaction. Use trusted queries and a login with the intended database permissions. Database functions run with their PostgreSQL privileges. The CLI rolls back the read transaction when it finishes, including after a failure. Ctrl+C during the query requests PostgreSQL cancellation.

The compact JSON result includes the operation context, column names and PostgreSQL types, and rows of tagged cells. Bigint and numeric values preserve the original digits. SQL NULL, empty text and binary values have distinct representations. Read `truncated` and `truncatedBy` (`rows` or `bytes`) to identify a partial result. An empty result includes its column definitions.

The default row limit is 100, adjustable from 1 to 500. The encoded rows array is bounded to 1 MiB. A query exceeding that combined budget returns its retained prefix. An individual row that the native driver cannot decode within 1 MiB fails the command. SQL source is bounded to 512 KiB and query execution has a 30-second deadline. Errors produce a nonzero exit and a diagnostic on stderr. PostgreSQL errors include SQLSTATE. The local activity journal records the CLI operation identity and outcome.

The standalone fixture builds the CLI and exercises its normal TLS path, native types, row and byte limits, rejected writes and cancellation against a disposable PostgreSQL server.

```sh
python3 apps/cli/tests/saved_query_fixture.py
```
