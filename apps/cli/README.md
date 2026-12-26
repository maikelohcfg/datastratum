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

## Capture a schema, compare files and export a table

The installed CLI accepts the same verified PostgreSQL launcher settings as a saved query. Snapshots contain role-visible schema metadata and a deterministic content fingerprint. A diff reads both files locally. It reports changes relative to the reference and returns up to 32 observations per page. Pass the returned `nextOffset` to `--offset` for subsequent pages. Each output filename must be unused.

```sh
datastratum snapshot --schema public --output before.json
datastratum snapshot --schema public --output after.json
datastratum diff --reference before.json --target after.json
datastratum export --schema public --table orders --output orders.csv
datastratum export --schema public --table orders --output orders-sheet.csv --spreadsheet-safe
datastratum export --schema public --table orders --output orders.json
datastratum export --schema public --table orders --output orders.parquet
```

Exports use a dedicated PostgreSQL read snapshot and the desktop format writers. Ctrl+C cancels the read. An output file becomes visible only after the encoder finishes.

CSV preserves exact database text by default. Use `--spreadsheet-safe` when the file will be opened in a spreadsheet. The writer prefixes formula-like headers and text with an apostrophe and keeps numeric columns in their original export representation.

## Run a workspace job once

Inspect the checked-in [example workspace](../../examples/workspaces/ecommerce-jobs/datastratum.yaml) and its exact definition. The explicit `--reference` maps that reference to the PostgreSQL environment of this invocation. The selected database role needs read access to the objects included by pg_dump. Install matching pg_dump and pg_restore, or set `DATASTRATUM_POSTGRES_BIN` to their absolute directory.

```sh
datastratum job inspect --workspace ./example --job daily-development-backup
datastratum job run --workspace ./example --job daily-development-backup \
  --trust <reviewed-fingerprint> --reference ecommerce-development --output-dir ./backups
```

Use the fingerprint printed by inspect and an existing output directory outside the workspace. Each run creates a new private subdirectory for its snapshot, custom archive and outcome receipt. The verification step checks the archive digest and reads its table of contents with pg_restore. The CLI process runs once. Desktop schedule activation is a separate local decision.

## Connect to SQL Server

Use a local launcher or secret manager to supply `MSSQL_HOST`, `MSSQL_DATABASE`, `MSSQL_USER` and `MSSQL_PASSWORD`. `MSSQL_PORT` defaults to 1433. Set `MSSQL_CA_FILE` for a private CA. The TDS client requires TLS with server identity verification.

```sh
datastratum sqlserver test
datastratum sqlserver objects --limit 25
datastratum sqlserver columns --object 12345
datastratum sqlserver query --file report.sql
```

A query runs the file's T-SQL batches on one connection and reports ordered result sets and transaction state. Finish any transaction within that invocation. An open transaction is rolled back when the CLI disconnects. SQL Server qualification status is in the [engine compatibility matrix](../../docs/verification/engine-compatibility.md).

## Inspect a database with the fixtures

With the [database fixtures](../../fixtures/README.md) running, this lists five objects in the development database as a restricted reader. Generated credentials and the private activity journal stay under the ignored `fixtures/.local/` directory.

```sh
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo run --locked -p datastratum-cli --features fixtures -- --fixture --state-dir fixtures/.local/cli-state schema objects --schema public --limit 5
```

The JSON response includes native object types and a `nextAfter` cursor. Pass the cursor to `--after` for the next page. To test a regular connection, set `PGHOST`, `PGUSER` and `PGDATABASE` and the native authentication settings, then run `datastratum connections test`. The connection verifies the server certificate and hostname. Use `PGSSLROOTCERT` for a private CA, and `--connection-id` with a stable UUID to correlate activity across invocations.

## Browse MongoDB collections

Set `DS_MONGO_HOST`, `DS_MONGO_DATABASE`, `DS_MONGO_USERNAME` and `DS_MONGO_PASSWORD_FILE` in the environment. The password file contains one UTF-8 password. The connection verifies TLS and the server hostname. Use `DS_MONGO_CA_FILE` for a private CA, `DS_MONGO_AUTH_DATABASE` if the login was created in another database, and `DS_MONGO_PORT` for a port other than 27017.

```sh
datastratum documents collections
datastratum documents find activity --limit 25 --pages 2
printf '%s\n' '{"$numberLong":"1"}' | datastratum documents find activity --field customerId --value-stdin
```

Each output line contains a page and its activity receipt. A find returns each original BSON document alongside canonical Extended JSON. A new invocation starts a fresh cursor. The read stops at an oversized or unrepresentable document, prints the complete documents before it and exits with a failure status.

## Using the Microsoft Store package

The Store build reserves its terminal alias for the MCP companion. To find the command-line client, open PowerShell and look up the installed package. Run the lookup again after a Store update because the install folder changes.

```powershell
$package = Get-AppxPackage -Name 'MaikelOrtegaHernndez.DataStratum'
if (!$package) { throw 'Install DataStratum from Microsoft Store first.' }
$cli = Join-Path $package.InstallLocation 'datastratum.exe'
& $cli --help
```

Use `& $cli` in place of `datastratum` in the examples above. This path still needs a test on a Store installation.
