# <img src="apps/desktop/src/brand/datastratum-icon.svg" alt="" width="40" height="40" /> DataStratum

DataStratum is a desktop app for exploring databases. Find a record, follow its relationships, write a query or review a change, all in one window. Start with a temporary shop on your own machine. You can try the whole walkthrough without SQL, a database server or a login.

> **Technical preview · 0.1.0**
>
> Build from source and use disposable data. There is no published installer. Interfaces, files and stored state can change. Read the [known limitations](#known-limitations) before using your own data.

[First steps](docs/getting-started.md) · [Supported engines](docs/verification/engine-compatibility.md) · [Desktop](apps/desktop/README.md) · [CLI](apps/cli/README.md) · [Contribute](CONTRIBUTING.md) · [Security](SECURITY.md)

## Run the desktop from source

Install [Rust with rustup](https://rustup.rs/), Node 24.21.0, pnpm 9.15.0, Python 3 and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your operating system. In the repository root, run

```sh
pnpm install --frozen-lockfile
pnpm tauri dev
```

Allow time for the first Rust build. Once the window opens, choose **Try a sample database → View orders**. Select **Filter rows → Add filter**, choose **status**, leave the comparison at equals, enter `Shipped` and choose **Apply filter**. You should see orders **101** and **103**. Disconnecting **Sample shop** discards the sample and its changes.

![The sample shop with a visible status filter and two matching orders](docs/images/sample-orders.png)

[Follow the sample walkthrough](docs/getting-started.md) to try an edit, undo it and explore the diagram. Docker is only needed for the server fixtures below.

## Choose your next task

| Goal | Where to start |
| --- | --- |
| Explore a local file | Choose **Open a file** for SQLite, DuckDB or Parquet. Start with [read-only access](docs/getting-started.md#use-your-own-data). |
| Connect to a server | Choose **Create a connection**, then select PostgreSQL, MySQL, MariaDB, SQL Server, MongoDB, Redis or Valkey. [Test, save and connect](apps/desktop/README.md#work-with-several-connections). |
| Check how tables fit together | Open [Database diagram](apps/desktop/README.md#explore-the-live-database-diagram) in Explorer. |
| Query and export | Check the target next to Run. [Export the captured results or run a new export](apps/desktop/README.md#export-sql-results). |
| Move data | [Review a transfer](apps/desktop/README.md#transfer-data-or-migrate-schema-and-data) and choose what to do with matching rows. |
| Check a feature before relying on it | Look up [engine coverage](docs/verification/engine-compatibility.md), [how to reproduce the checks](docs/verification/README.md) and [recent changes](CHANGELOG.md). |

DataStratum runs locally with a Rust core, Tauri 2 and React/TypeScript. There is no DataStratum account, hosted service or telemetry. Database connections go to the targets you choose. AI providers, external clients and formatter plugins are optional. Read the [architecture](docs/architecture.md) and [trust boundaries](docs/security/threat-model.md) before enabling integrations.

## Known limitations

- **No published release.** Nothing is available to download yet. The SHA-256 checksums in the [candidate record](docs/verification/desktop-candidate.md) identify the maintainer's own local builds of an earlier revision, which predate later security fixes. They document past tests.
- **Unsigned installers.** Packages you build are not code-signed or notarized. Expect macOS Gatekeeper and Windows SmartScreen warnings.
- **Windows is not yet qualified.** The Windows x64 installer has been cross-built and inspected, but not yet run on Windows 11. Native Windows file-permission, cleanup and file-sharing behavior is unverified.
- **SQL Server.** Linux x64 fixture checks cover SQL Server 2022 CU20, including verified TLS, plain TCP, grid operations and relationship changes. SQL Server 2025 qualification remains open. [Workbench verification](docs/verification/workbench-data-workflows.md) · [SQL Server driver](crates/sqlserver/README.md)
- **Manual upgrades.** There is no automatic update. Install a newer package over the old one yourself.
- **Feature depth varies by engine.** PostgreSQL has the fullest workflow. MongoDB edits are limited to an existing top-level Int64 field. Redis and Valkey support standalone servers, and string edits up to 4 KiB. The PostgreSQL table designer creates a table from typed columns, keys and defaults, and adds a nullable column with an optional UNIQUE constraint to an existing one; it does not alter or drop. [Engine compatibility](docs/verification/engine-compatibility.md)
- **Bounded import.** PostgreSQL import holds the reviewed input in memory, limited to 32 MiB and 100,000 rows. [Import limits](docs/verification/postgres-import.md)
- **AI integrations.** Pair a local MCP client and choose which database, metadata and actions to share. Read-only SQL is available for eligible PostgreSQL, MySQL, MariaDB and SQLite connections. The operator reviews each result by default. A proposed SQL draft opens only after review and stays unsent. [Client setup and permissions](docs/ai-integrations.md)
- **Built-in assistant.** Select a local Ollama model, an OpenAI-compatible or Anthropic endpoint with your own API key, or your installed Codex CLI (experimental). Only Ollama and Codex have been exercised against the real service. The OpenAI-compatible and Anthropic adapters have run against scripted local servers. [AI providers](docs/verification/ai-providers.md)
- **SSH routes are agent-only.** PostgreSQL, MySQL, MariaDB, SQL Server, MongoDB, Redis and Valkey profiles can connect through a bastion with a pinned ED25519 host key and a key held by your SSH agent. Routed MongoDB connections use a single saved server. [SSH routes](docs/verification/ssh-all-engines.md)
- **Platform coverage varies by workflow.** Earlier multi-connection, AI, client SQL and SSH route checks ran on Apple Silicon. Transfer benchmarks ran on Linux x64. The December desktop QA also exercised database writes across all nine engines on Apple Silicon. [Workbench verification](docs/verification/workbench-data-workflows.md)
- **Jobs run only while the desktop is open.** The CLI can run a saved job once on request.
- **Performance targets are open.** Measured idle memory exceeded the 150 MB target, and the Intel macOS and Linux installers exceeded the 50 MB size target.
- **Accessibility checks are preliminary.** [Keyboard and screen reader checks](docs/verification/desktop-usability.md#keyboard-and-screen-reader-checks) covered a limited Linux workflow. Testing with people who use assistive technology is still needed.

The [engine matrix](docs/verification/engine-compatibility.md) lists measured versions. The [verification guide](docs/verification/README.md) links each engine and workflow to its checks, including the [December desktop QA](docs/verification/workbench-qa-2026-12-09.md). The [December 2 handoff](docs/development-handoff.md) describes an earlier baseline.

## Build the technical preview locally

There are no downloadable packages. To evaluate DataStratum, either [run it from source](#run-the-desktop-from-source) or build an installer for your own machine. Install Rust with rustup (the repository pins the toolchain), Node 24.21.0, pnpm 9.15.0, Python 3 and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your operating system, then run the build for your host from the repository root.

| Host | Build command | Package location |
| --- | --- | --- |
| macOS (Apple Silicon or Intel) | `pnpm tauri build --ci --bundles app,dmg -- --locked` | `target/release/bundle/dmg/*.dmg` |
| Ubuntu or Debian x64 | `pnpm tauri build --ci --bundles deb -- --locked` | `target/release/bundle/deb/*.deb` |
| Fedora x64 | `pnpm tauri build --ci --bundles rpm -- --locked` | `target/release/bundle/rpm/*.rpm` |
| Windows x64 | `pnpm tauri build --ci --bundles nsis -- --locked` | `target/release/bundle/nsis/*.exe` |

Linux installers need `readelf` from `binutils` at build time. If your package manager says glibc is too old, build from source on your distribution or use a compatible package. Keep your system's C library in place. [Linux compatibility checks](RELEASING.md#check-the-linux-runtime)

Run `pnpm install --frozen-lockfile` first. On macOS open the DMG and copy DataStratum into Applications; because the app is unsigned, Gatekeeper asks you to confirm the first launch. On Ubuntu or Debian install the package with `sudo apt install ./DataStratum_0.1.0_amd64.deb`, and on Fedora with `sudo dnf install ./DataStratum-0.1.0-1.x86_64.rpm`, using the filename from your build. On Windows run the NSIS installer and expect a SmartScreen warning. Each package includes the desktop app, CLI, MCP companion and DuckDB runtime. PostgreSQL backups require compatible local `pg_dump` and `pg_restore` utilities. [Packaging details](apps/desktop/README.md#package-and-launch) · [Backup setup](docs/verification/postgres-backup-restore.md)

<details>
<summary>PostgreSQL desktop shortcuts and advanced workflows</summary>

After connecting to PostgreSQL, expand your database in Explorer and choose **New SQL editor**. Check **Run on** before executing a statement. **Run statement** executes the query under the cursor, **Run selection** executes highlighted complete statements, and **Run all** executes the current tab in source order. Select a statement in the output pane to inspect its results. **Format SQL** formats pasted SQL locally and supports one-step Undo. [Using the SQL workspace](apps/desktop/README.md#use-the-sql-workspace) · [SQL workspace verification](docs/verification/sql-workspace.md)

Use `:name` or `$1` in a PostgreSQL query to supply values separately from the SQL. **Parameters** shows where each value is used. Review the values for the selected statements and choose **Run** in the inspector. [Using SQL parameters](apps/desktop/README.md#use-sql-parameters)

To keep unfinished work, choose **Keep draft on this device…** in the SQL tab. After reconnecting to the saved profile, open **SQL → Private drafts** to resume the text in a fresh editor. [Keeping and recovering SQL drafts](apps/desktop/README.md#keep-and-recover-private-sql-drafts)

Choose **Estimate** to see how PostgreSQL would process the statement under the cursor or one complete selected statement. In **Plan**, expand a scan or join to inspect its cost, estimated rows and row width. Your last query result stays available in **Results**. [Using estimated plans](apps/desktop/README.md#inspect-a-postgresql-estimated-plan)

Select a table in **Explorer** to open its Data tab. You can filter, sort, follow foreign keys and inspect exact values. Double-click an editable cell and choose **Save cell** to update just that value. Row operations have a separate review before you apply them. [Using Table Data](apps/desktop/README.md#use-table-data) · [Table Data verification](docs/verification/table-data.md)

Choose **Query builder** in a PostgreSQL Data tab to compose a SELECT from the fields and relationships your login can see. **Open in SQL editor** makes an editable copy. Choose **Run statement** or **Run all** when you are ready to execute it. [Using the query builder](apps/desktop/README.md#build-a-postgresql-query)

Choose **Data → Export…** to write PostgreSQL rows to **CSV**, **JSON**, or **Parquet**. Select the entire table or its current filters, choose a local file in Save As, and continue browsing while the job runs. **Activity** shows progress, cancellations and interrupted exports. [Exporting a table](apps/desktop/README.md#export-a-table) · [Export verification](docs/verification/export-jobs.md)

**Open native entry** opens a protected password field for the displayed database target. The saved-profile workflow has been exercised in the Debian package with a session-only credential through connection, disconnect and restart. The native launcher also accepts PostgreSQL authentication settings through its process environment with `--connect-env`. [Desktop instructions](apps/desktop/README.md) · [Platform verification](docs/verification/m0.md)

</details>

## Run the first database workflow

For the optional CLI and integration checks, install Python 3 and Docker with Compose. These commands create development and staging PostgreSQL databases on loopback, seed them, then use a restricted reader to list five objects in the development database. Generated credentials and the private SQLite activity journal live under the ignored fixture directory.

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

Read [Contributing](CONTRIBUTING.md#run-the-checks) for setup, desktop host tests, license checks and how to sign your commits.

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --exclude datastratum-desktop --all-targets --all-features -- -D warnings
cargo test --locked --workspace --exclude datastratum-desktop
cargo run --locked -p datastratum-core --example bindings -- --check
cargo run --locked -p datastratum-sqlserver --example bindings -- --check
pnpm desktop:build
```

Omit `--check` from both bindings commands to regenerate the TypeScript contracts after a Rust schema change. CI builds and launches desktop packages and runs database checks against disposable project-owned fixtures. Database changes on a user-selected target belong to the desktop or CLI workflow. Keep database-driver debug/trace logging disabled in diagnostics so SQL and bound values stay private.

Build the renderer once with `pnpm desktop:build`. Use `pnpm desktop:test --list` to see the browser test groups. For example, `pnpm desktop:test query-builder sqlserver` runs those two flows against the existing build in one browser. Running `pnpm desktop:test` without group names exercises the whole workbench. Set `CHROME_BIN` to use a local Chromium executable.

## Project references

- [Product and architecture foundation](docs/foundation.md)
- [Engineering directive](docs/engineering-directive.md)
- [Architecture overview](docs/architecture.md) and [driver development guide](docs/driver-development.md)
- [Implementation plan, milestones and how the proof of concept was organised](docs/implementation-plan.md)
- [Historical development handoff (December 2)](docs/development-handoff.md)
- [Verification guide by engine and workflow](docs/verification/README.md)
- [Installer qualification, benchmarks and ten reproducible POC scenarios](docs/verification/release-candidate.md)
- [Portable scheduled job example](docs/design/workspace-schedules-v1/example/datastratum.yaml) and [native formatter SDK](docs/plugin-development/README.md)
- [Architecture decisions](docs/adr/README.md) and [initial threat model](docs/security/threat-model.md)
- [DataStratum brand assets and usage](docs/design/brand.md)
- [Current workbench shell palette review](docs/design/workbench-shell-v2/review.md)
- [Approved PostgreSQL connection profile](docs/design/connection-setup-v1/review.md)
- [Contributing](CONTRIBUTING.md), [code of conduct](CODE_OF_CONDUCT.md), [security reporting](SECURITY.md), [governance](GOVERNANCE.md) and [changelog](CHANGELOG.md)

## License

DataStratum is licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE) for attributions. Database and product names used in this repository are trademarks of their respective owners; DataStratum is an independent project and is not affiliated with or endorsed by them.
