# <img src="apps/desktop/src/brand/datastratum-icon.svg" alt="" width="40" height="40" /> DataStratum

> **Technical preview — not production-ready.** DataStratum 0.1.0 is an early technical preview for evaluation against disposable or non-critical databases. Interfaces, file formats and stored state may change between preview versions. There is no published release: you build it from source, and the resulting installers are unsigned. Do not point it at production systems you cannot afford to disturb. See [known limitations](#known-limitations).

DataStratum is an Apache-2.0, local-first desktop database workbench for PostgreSQL, MySQL, MariaDB, SQL Server, SQLite, MongoDB, Redis/Valkey and DuckDB. It is a Tauri 2 application with a React/TypeScript interface over a Rust core. The technical preview includes SQL editors, table and document browsing, CSV/JSON/Parquet exchange, schema comparison and migration, backup and restore, and local DuckDB analytics. A portable workspace can carry saved SQL and job definitions. The desktop also supports local formatter plugins and explicitly granted AI and MCP operations. The workflows available depend on the engine. DataStratum has no account, hosted service or telemetry; it connects directly from your machine to the databases you choose. [Engine compatibility](docs/verification/engine-compatibility.md) · [Desktop guide](apps/desktop/README.md) · [CLI guide](apps/cli/README.md) · [Architecture](docs/architecture.md)

## Known limitations

- **No published release.** Nothing is available to download yet. The SHA-256 checksums in the [candidate record](docs/verification/desktop-candidate.md) identify the maintainer's own local builds of an earlier revision, which predate later security fixes. They are a record of what was tested, not a distribution channel.
- **Unsigned installers.** Packages you build are not code-signed or notarized. Expect macOS Gatekeeper and Windows SmartScreen warnings.
- **Windows is not yet qualified.** The Windows x64 installer has been cross-built and inspected, but not yet run on Windows 11. Native Windows file-permission, cleanup and file-sharing behavior is unverified.
- **SQL Server.** Linux x64 fixture checks cover SQL Server 2022 CU20, including verified TLS, plain TCP, grid operations and relationship changes. SQL Server 2025 qualification remains open. [Workbench verification](docs/verification/workbench-data-workflows.md) · [SQL Server driver](crates/sqlserver/README.md)
- **Manual upgrades.** There is no automatic update. Install a newer package over the old one yourself.
- **Feature depth varies by engine.** PostgreSQL has the fullest workflow. MongoDB edits are limited to an existing top-level Int64 field. Redis and Valkey support standalone servers, and string edits up to 4 KiB. The PostgreSQL table designer creates a table from typed columns, keys and defaults, and adds a nullable column with an optional UNIQUE constraint to an existing one; it does not alter or drop. [Engine compatibility](docs/verification/engine-compatibility.md)
- **Shared Explorer.** Saved server connections appear in one tree. Connect once to browse the databases your account can access, then open a query, table or collection alongside work from other connections. SQL Server profiles share this connection manager. [Desktop guide](apps/desktop/README.md#work-with-several-connections)
- **Bounded import.** PostgreSQL import holds the reviewed input in memory, limited to 32 MiB and 100,000 rows. [Import limits](docs/verification/postgres-import.md)
- **AI and MCP are deliberately narrow.** The assistant sends one reviewed request at a time to a provider you configure: a local Ollama model, an OpenAI-compatible or Anthropic endpoint with your own API key, or your installed Codex CLI (experimental). Only Ollama and Codex have been exercised against the real service; the OpenAI-compatible and Anthropic adapters have run only against scripted local servers. Paired MCP clients get scoped metadata, estimates, a reviewed page of up to five rows and staging proposals that the desktop operator approves. Under an expiring per-connection grant, a client can also run its own read-only SQL on PostgreSQL, MySQL or MariaDB; by default the operator releases each result. [AI providers](docs/verification/ai-providers.md) · [Client SQL](docs/verification/mcp-restricted-sql.md)
- **SSH routes are agent-only.** PostgreSQL, MySQL, MariaDB, SQL Server, MongoDB, Redis and Valkey profiles can connect through a bastion with a pinned ED25519 host key and a key held by your SSH agent. Routed MongoDB connections use a single saved server. [SSH routes](docs/verification/ssh-all-engines.md)
- **Platform coverage varies by workflow.** Earlier multi-connection, AI, client SQL and SSH route checks ran on Apple Silicon. The transfer and database workbench checks ran on Linux x64. [Workbench verification](docs/verification/workbench-data-workflows.md)
- **Jobs run only while the desktop is open.** The CLI can run a saved job once on request.
- **Performance targets are open.** Measured idle memory exceeded the 150 MB target, and the Intel macOS and Linux installers exceeded the 50 MB size target. Accessibility has not yet been checked with a screen reader.

The [development status](docs/development-handoff.md) records what has been verified and what remains before a release.

## Build the technical preview locally

There are no downloadable packages. To evaluate DataStratum, either [run it from source](#run-the-desktop-from-source) or build an installer for your own machine. Install Rust with rustup (the repository pins the toolchain), Node 24.21.0, pnpm 9.15.0 and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your operating system, then run the build for your host from the repository root.

| Host | Build command | Package location |
| --- | --- | --- |
| macOS (Apple Silicon or Intel) | `pnpm tauri build --ci --bundles app,dmg -- --locked` | `target/release/bundle/dmg/*.dmg` |
| Ubuntu or Debian x64 | `pnpm tauri build --ci --bundles deb -- --locked` | `target/release/bundle/deb/*.deb` |
| Fedora x64 | `pnpm tauri build --ci --bundles rpm -- --locked` | `target/release/bundle/rpm/*.rpm` |
| Windows x64 | `pnpm tauri build --ci --bundles nsis -- --locked` | `target/release/bundle/nsis/*.exe` |

Run `pnpm install --frozen-lockfile` first. On macOS open the DMG and copy DataStratum into Applications; because the app is unsigned, Gatekeeper asks you to confirm the first launch. On Ubuntu or Debian install the package with `sudo apt install ./DataStratum_0.1.0_amd64.deb`, and on Fedora with `sudo dnf install ./DataStratum-0.1.0-1.x86_64.rpm`, using the filename from your build. On Windows run the NSIS installer and expect a SmartScreen warning. Each package includes the desktop app, CLI, MCP companion and DuckDB runtime. PostgreSQL backups require compatible local `pg_dump` and `pg_restore` utilities. [Packaging details](apps/desktop/README.md#package-and-launch) · [Backup setup](docs/verification/postgres-backup-restore.md)

## Run the desktop from source

Install Rust with rustup, Node 24.21.0, pnpm 9.15.0 and the native prerequisites for your OS. Run the following from the repository root.

```sh
pnpm install --frozen-lockfile
pnpm tauri dev
```

The desktop starts disconnected. Open **Explorer → New connection** to enter the profile name, environment, database endpoint and user. **Test connection** opens and closes a temporary session. **Save profile** stores the settings on this device. **Connect** opens the saved target in the workbench. Disconnect the active session before editing its profile or opening another target. [Desktop guide](apps/desktop/README.md) · [Local verification record](docs/verification/m0.md)

After connecting to PostgreSQL, choose **New SQL**. **Run statement** executes the query under the cursor, **Run selection** executes highlighted complete statements, and **Run all** executes the current tab in source order. Select a statement in the output pane to inspect its results. **Format SQL** formats pasted SQL locally and supports one-step Undo. [Using the SQL workspace](apps/desktop/README.md#use-the-sql-workspace) · [SQL workspace verification](docs/verification/sql-workspace.md)

Use `:name` or `$1` in a PostgreSQL query to supply values separately from the SQL. **Parameters** shows where each value is used. Review the values for the selected statements and choose **Run** in the inspector. [Using SQL parameters](apps/desktop/README.md#use-sql-parameters)

To keep unfinished work, choose **Keep draft on this device…** in the SQL tab. After reconnecting to the saved profile, open **Queries → Private drafts** to resume the text in a fresh editor. [Keeping and recovering SQL drafts](apps/desktop/README.md#keep-and-recover-private-sql-drafts)

Choose **Estimate** to see how PostgreSQL would process the statement under the cursor or one complete selected statement. In **Plan**, expand a scan or join to inspect its cost, estimated rows and row width. Your last query result stays available in **Results**. [Using estimated plans](apps/desktop/README.md#inspect-a-postgresql-estimated-plan)

Select a table in **Explorer** to open its Data tab. You can filter, sort, follow foreign keys and inspect exact values. On a writable table with a reliable key, stage changes and choose **Review changes** to inspect the SQL and parameters before applying the transaction. [Using Table Data](apps/desktop/README.md#use-table-data) · [Table Data verification](docs/verification/table-data.md)

Choose **Query builder** in a PostgreSQL Data tab to compose a SELECT from the fields and relationships your login can see. **Open in SQL editor** makes an editable copy. Choose **Run statement** or **Run all** when you are ready to execute it. [Using the query builder](apps/desktop/README.md#build-a-postgresql-query)

Choose **Data → Export…** to write PostgreSQL rows to **CSV**, **JSON**, or **Parquet**. Select the entire table or its current filters, choose a local file in Save As, and continue browsing while the job runs. **Activity** shows progress, cancellations and interrupted exports. [Exporting a table](apps/desktop/README.md#export-a-table) · [Export verification](docs/verification/export-jobs.md)

**Open native entry** opens a protected password field for the displayed database target. The saved-profile workflow has been exercised in the Debian package with a session-only credential through connection, disconnect and restart. The native launcher also accepts PostgreSQL authentication settings through its process environment with `--connect-env`. [Desktop instructions](apps/desktop/README.md) · [Platform verification](docs/verification/m0.md)

## Run the first database workflow

Install Python 3 and Docker with Compose. These commands create development and staging PostgreSQL databases on loopback, seed them, then use a restricted reader to list five objects in the development database. Generated credentials and the private SQLite activity journal live under the ignored fixture directory.

```sh
python3 scripts/fixtures/manage.py init
python3 scripts/fixtures/manage.py up --profile core
python3 scripts/fixtures/manage.py seed --size small
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo run --locked -p datastratum-cli --features fixtures -- --fixture --state-dir fixtures/.local/cli-state schema objects --schema public --limit 5
```

The JSON response includes native object types and a `nextAfter` cursor. Pass the cursor to `--after` for the next page. To test a regular connection, supply `PGHOST`, `PGUSER` and `PGDATABASE` to the CLI, along with its native authentication settings. The normal connection verifies the server certificate and hostname. Use `PGSSLROOTCERT` for a private CA, and `--connection-id` with a stable UUID to correlate activity across invocations.

```sh
cargo run --locked -p datastratum-cli -- connections test
```

The fixture tests exercise metadata, typed results, transactions, cancellation, paged storage and the CLI's durable audit trail.

```sh
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-postgres --features fixtures --test fixture -- --ignored --test-threads=1
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-results --test postgres_pages -- --ignored --nocapture
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-cli --features fixtures --test metadata_fixture -- --ignored
```

The TLS check starts a temporary database and SSH bastion. The profile checks exercise direct and tunneled connections, including a replaced bastion key.

```sh
python3 scripts/check-postgres-tls.py --ssh --profiles
```

To exercise native BSON, key structures and TTL, start the NoSQL fixtures and run the contract probe.

```sh
python3 scripts/fixtures/manage.py up --profile nosql
cargo run --locked -p datastratum-engine-probes -- mongo redis valkey
```

The [fixture guide](fixtures/README.md) covers supported profiles, ports, seed sizes, SSH, local files, teardown and data retention.

## Browse Redis and Valkey keys

Choose **Explorer → New connection → Redis** or **Valkey**. Save the standalone endpoint, ACL user and logical database, then choose **Connect**. **Start scan** requests the first key batch in that database. Select a key to inspect its exact bytes, native type and observed expiry. For strings, switch between Hex, Base64 and UTF-8. Choose **Edit string…** to stage a byte replacement and compare it before applying. [Connection settings and key browser](apps/desktop/README.md#browse-redis-and-valkey-keys)

## Browse MongoDB collections

Choose **Explorer → New connection → MongoDB**. Enter the endpoint, choose encryption and authentication, then **Save profile** and **Connect**. For a local server with no authentication or TLS, select **Plain text** and **No authentication**. Open a collection to inspect BSON fields, apply a typed filter or page through documents. The desktop also accepts `--connect-env --engine mongodb` for launcher connections. [Save a MongoDB profile](apps/desktop/README.md#use-a-saved-mongodb-profile) · [Browse collections](apps/desktop/README.md#browse-a-mongodb-collection)

Choose **Aggregation…** in the collection toolbar to count documents by a field or across the collection. Review the generated pipeline, run it, and select a group to see its exact BSON key and count. [Run a MongoDB aggregation](apps/desktop/README.md#run-a-mongodb-aggregation)

Set `DS_MONGO_HOST`, `DS_MONGO_DATABASE`, `DS_MONGO_USERNAME` and `DS_MONGO_PASSWORD_FILE` in the native launch environment. The password file contains one UTF-8 password. The direct connection verifies TLS and the server hostname. Use `DS_MONGO_CA_FILE` for a private CA, `DS_MONGO_AUTH_DATABASE` if the login was created in another database, and `DS_MONGO_PORT` for a port other than 27017.

```sh
cargo run --locked -p datastratum-cli -- documents collections
cargo run --locked -p datastratum-cli -- documents find activity --limit 25 --pages 2
printf '%s\n' '{"$numberLong":"1"}' | cargo run --locked -p datastratum-cli -- documents find activity --field customerId --value-stdin
```

Each output line contains a page and its activity receipt. A find returns each original BSON document alongside canonical Extended JSON. A new invocation starts a fresh cursor. The read stops at an oversized or unrepresentable document, emits the preceding complete documents and exits with a failure status. [Browse verification and reproduction](docs/verification/mongo-collections.md)

## Engineering checks

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --exclude datastratum-desktop --all-targets --all-features -- -D warnings
cargo test --locked --workspace --exclude datastratum-desktop
cargo run --locked -p datastratum-core --example bindings -- --check
pnpm desktop:build
```

Omit `--check` from the bindings command to regenerate the TypeScript contracts after a Rust schema change. CI builds and launches desktop packages and runs database checks against disposable project-owned fixtures. Database changes on a user-selected target belong to the desktop or CLI workflow. Keep database-driver debug/trace logging disabled in diagnostics so SQL and bound values stay private.

Build the renderer once with `pnpm desktop:build`. Use `pnpm desktop:test --list` to see the browser test groups. For example, `pnpm desktop:test query-builder sqlserver` runs those two flows against the existing build in one browser. Running `pnpm desktop:test` without group names exercises the whole workbench. Set `CHROME_BIN` to use a local Chromium executable.

## Project references

- [Product and architecture foundation](docs/foundation.md)
- [Engineering directive](docs/engineering-directive.md)
- [Architecture overview](docs/architecture.md) and [driver development guide](docs/driver-development.md)
- [Implementation plan, milestones and how the proof of concept was organised](docs/implementation-plan.md)
- [Development status, implemented features and remaining release work](docs/development-handoff.md)
- [Tested engine versions and capabilities](docs/verification/engine-compatibility.md)
- [Installer qualification, benchmarks and ten reproducible POC scenarios](docs/verification/release-candidate.md)
- [Portable scheduled job example](docs/design/workspace-schedules-v1/example/datastratum.yaml) and [native formatter SDK](docs/plugin-development/README.md)
- [Architecture decisions](docs/adr/README.md) and [initial threat model](docs/security/threat-model.md)
- [DataStratum brand assets and usage](docs/design/brand.md)
- [Current workbench shell palette review](docs/design/workbench-shell-v2/review.md)
- [Approved PostgreSQL connection profile](docs/design/connection-setup-v1/review.md)
- [Contributing](CONTRIBUTING.md), [code of conduct](CODE_OF_CONDUCT.md), [security reporting](SECURITY.md), [governance](GOVERNANCE.md) and [changelog](CHANGELOG.md)

## License

DataStratum is licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE) for attributions. Database and product names used in this repository are trademarks of their respective owners; DataStratum is an independent project and is not affiliated with or endorsed by them.
