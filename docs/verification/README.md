# Verification guide

Start with the [first-use and editing checks](desktop-usability.md), [engine versions and capabilities](engine-compatibility.md) and the [earlier desktop QA walkthrough](workbench-qa-2026-12-09.md). Check which platform, fixture and revision each report exercised. For release decisions, consult the [platform qualification record](release-candidate.md) as well.

Run the commands below from the repository root after [setting up the checkout](../../CONTRIBUTING.md). Native engine checks use [disposable fixtures](../../fixtures/README.md). Each linked report describes additional setup and how to compare the outcome.

| Engine | Workflow to reproduce | Starting command |
| --- | --- | --- |
| PostgreSQL | [TLS and SSH](ssh-all-engines.md), [editor versions](postgres-versions.md), [table changes](table-data.md) | `python3 scripts/check-postgres-tls.py --ssh --profiles` |
| MySQL and MariaDB | [Native table types and edits](mysql-mariadb-table-data.md), [SQL sessions](mysql-mariadb-sql.md) | `python3 scripts/check-mysql-table-native.py` |
| SQL Server | [Driver and TLS fixture setup](../../crates/sqlserver/README.md#disposable-x64-conformance), [grid and transfers](workbench-data-workflows.md) | After provisioning the x64 Developer fixture, run `python3 crates/sqlserver/tests/fixture.py --desktop`. |
| SQLite | [File selection](sqlite-local-files.md), [catalog](sqlite-catalog.md), [edits](sqlite-table-data.md) | `cargo test --locked -p datastratum-sqlite` |
| DuckDB and Parquet | [File and Parquet sources](duckdb-local-sources.md), [SQL](duckdb-sql.md), [analytics](duckdb-analytics.md), [writable-file checks](workbench-data-workflows.md) | `cargo test --locked -p datastratum-duckdb` |
| MongoDB | [BSON browsing](mongo-collections.md), [document edits](mongodb-document-edit.md), [aggregation](mongodb-aggregation.md) | Build the CLI with `cargo build --locked -p datastratum-cli --features fixtures`, then run `python3 scripts/check-mongo-browse.py`. |
| Redis and Valkey | [Key traversal](redis-valkey-keys.md), [hashes](redis-valkey-hash-browser.md), [string edits](redis-valkey-string-edit.md) | `python3 scripts/check-key-browser-native.py --engine redis` and `python3 scripts/check-key-browser-native.py --engine valkey` |

## Shared workflows

| Area | Evidence and reproduction |
| --- | --- |
| Workbench | [Multiple connections](multi-connection.md), [query editor](sql-workspace.md), [query builder](query-builder.md), [export](export-jobs.md). Build with `pnpm desktop:build`. Use `pnpm desktop:test --list` to choose a browser scenario. |
| Schema and data movement | [Live diagrams](desktop-usability.md#workflow-coverage), [PostgreSQL snapshot diagram](postgres-physical-er.md), [migration plans](postgres-migration-plan.md), [cross-engine transfer and benchmark results](workbench-data-workflows.md). Use `python3 scripts/fixtures/benchmark-data-movement.py --help` for runner inputs and follow the fixture setup in the report. |
| AI and external clients | [Provider coverage and live commands](ai-providers.md), [multi-step review](ai-multi-step-turn.md), [pairing](mcp-pairing-grants.md), [restricted SQL](mcp-restricted-sql.md). Run the provider unit suite with `cargo test --locked -p datastratum-ai-provider`. |
| Operational and release checks | [Backup and restore](postgres-backup-restore.md), [portable workspaces](portable-workspace.md), [jobs, plugins and CLI](workspace-jobs-plugins-cli.md), [independent scenario reproduction](independent-reproduction.md). Use the commands and platform prerequisites in the relevant report. |
