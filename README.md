# <img src="apps/desktop/src/brand/datastratum-icon.svg" alt="" width="40" height="40" /> DataStratum

DataStratum is a desktop app for working with databases: browse tables, run queries, edit rows and move data between engines. It runs on your own computer and connects directly to the databases you choose. Inserts, deletes, imports, migrations and transfers are shown for review before anything is written.

[User guide](https://maikelohcfg.github.io/datastratum/) · [YouTube tutorials](https://www.youtube.com/@DataStratum-desktop) · [Choose an engine](docs/guide/README.md) · [Troubleshooting](docs/guide/troubleshooting.md)

> **Technical preview · 0.1.4**
> [Download the preview](https://github.com/maikelohcfg/datastratum/releases/tag/v0.1.4) or [try the sample shop](#five-minute-start). Use sample or disposable data. Interfaces, workspace files and stored settings can still change. Read the [known limitations](#known-limitations) before connecting. GitHub downloads have no publisher signature.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/sample-shop-orders-dark.png">
  <img src="docs/images/sample-shop-orders-light.png" width="1280" alt="DataStratum with the sample shop open: Explorer lists four tables, and the orders table is filtered to status = Shipped, showing orders 101 and 103.">
</picture>

*The interface with the fictional sample shop, rendered from the built frontend in a browser.*

[Getting started](docs/getting-started.md) · [Engine support](docs/verification/engine-compatibility.md) · [Documentation](docs/README.md) · [Roadmap](ROADMAP.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

## Who it is for

DataStratum is for developers, database administrators and data engineers who work with more than one kind of database and want to see exactly what will run before it runs. It is not ready for production systems yet.

## What it does

- **One window for nine engines.** Connect to PostgreSQL, MySQL, MariaDB, SQL Server, SQLite, DuckDB, MongoDB, Redis and Valkey, with several connections open at once.
- **Query.** Write SQL in tabs, run a statement, a selection or the whole tab, and read results with their native types. PostgreSQL adds parameters, estimated plans, history and a query builder.
- **Browse and edit.** Filter, sort and follow foreign keys in a table. **Save cell** writes one edited value at once. Inserts, deletes and whole-row edits are shown as SQL with their parameters and written only when you apply them.
- **Move data.** Export to CSV, JSON or Parquet. Transfer tables between engines after reviewing what will be written and how matching rows are handled.
- **Schema work for PostgreSQL.** Capture snapshots, compare schemas, review an ordered migration plan, apply it and verify the result. Back up and restore with `pg_dump` and `pg_restore`. Draw a diagram of the tables.
- **Local analytics.** Query DuckDB files and Parquet files, join them and draw basic charts.
- **Optional AI.** Ask a model you configure about a table you select, or let an MCP client (an assistant app such as Codex or Claude Code) query a database you choose, with limits you set.
- **Portable workspaces.** Keep saved queries, connection references and jobs in a folder you can put in Git. A command-line tool runs queries and jobs from a terminal.

## Supported engines

This table covers versions tried across previews. See the [0.1.4 test record](docs/verification/release-0.1.4.md) for the exact downloads, environments and remaining gaps.

| Engine | Versions tried across previews | Main workflows |
| --- | --- | --- |
| PostgreSQL | 15, 16, 17, 18 | Everything listed above on 16. On 15, 17 and 18 only the SQL editor and the CLI were tested. |
| MySQL | 8.0, 8.4 | SQL editor and table browsing. Table editing, transfers, SSH and MCP clients were tested on 8.4 only. |
| MariaDB | 10.11, 11.4, 11.6, 11.8 | As MySQL. 11.6 for tables, navigation and transfers; Debian's 11.8 package on Linux. |
| SQL Server | 2022 | SQL editor with `GO` batches, table editing, transfers. 2025 is not tested yet. |
| SQLite | 3.54 (bundled) | Open or create a file, SQL editor, table editing, transfers |
| DuckDB and Parquet | DuckDB 1.4 | SQL editor, copies, joins, charts. Parquet is read-only. |
| MongoDB | 7.0, 8.0 | Collections, typed filters, aggregation, reviewed edits |
| Redis | 7.4, 8.0, 8.2 | Key browsing, hash fields, string edits. 8.0 on Linux. |
| Valkey | 8.1, 9.2 | As Redis |

The [engine compatibility matrix](docs/verification/engine-compatibility.md) gives exact versions and capabilities from the earlier 0.1.0 tests.

## How it protects your data and credentials

- **No account or server.** Connections go straight from your computer to your databases.
- **Usage statistics, on by default, only after you choose.** Release builds ask at the first launch and send nothing until you choose **Continue**; turn it off then, or later under **Privacy**. Events say which engines and features are used and carry a random installation ID, which you can reset and which is deleted when you turn sharing off; PostHog keeps the country it works out from the connection. They never carry SQL, names, hosts, data, error messages, or any hardware or personal identifier. Builds from source send nothing. [Everything that can be sent](docs/usage-statistics.md) · [Privacy policy](PRIVACY.md)
- **Passwords stay out of the interface.** You type them into a separate native window. They are kept in your operating system's credential store, or in memory for one session if you choose.
- **Connections are verified by default.** Every saved profile starts with TLS that checks the server certificate and hostname. You can choose **Plain text** for a server without TLS; the connection is then labelled **Unencrypted TCP**, or **No database TLS** when it goes through an SSH bastion. SSH routes use your SSH agent and a bastion host key you confirm.
- **Changes outside the SQL editor are reviewed first.** Row inserts and deletes, imports, migrations and transfers show what will run and where, and nothing is written until you confirm. SQL you type in an editor runs when you run it, also on a connection marked **Production**. A single cell edit is written when you choose **Save cell**. On a server connection marked **Production**, the cell edit is shown for review first. SQLite and DuckDB files have no such label, so a cell edit in a file opened for writing is always written at once. MongoDB and Redis or Valkey edits are always staged and reviewed.
- **Unclear outcomes are reported.** If a connection drops during a commit, DataStratum says the result is unknown and lets you check with a fresh read. It never retries a write on its own.
- **Files open read-only.** SQLite and DuckDB files need an explicit choice before anything is written. Parquet files are never written.
- **AI gets only what you share.** You review each request the built-in assistant sends to a model. With Codex, you review what DataStratum sends to Codex; Codex adds its own instructions before contacting its provider. An MCP client gets a database only after you approve it, for as long as you choose, and you can revoke its access at any time. Its SQL can read what the saved login can read on that server, which can include other schemas or databases. Results go to the assistant and from there to its model provider, so share through a login with few rights.

Connecting an MCP client such as Codex or Claude Code is set up once, and each conversation is approved separately, unless you trust the app after it signs in or remember an assistant that proves its own signing key. Codex and Claude Code hold no such key. Starting a conversation asks you nothing. When the assistant first needs DataStratum, a request waits quietly in **AI integrations**. If you choose **Review request**, the assistant's own process shows a six-digit code in a small window, and you type it into DataStratum. Pairing alone shares no database; you then choose what it may see. An app that supports MCP sign-in over HTTP, such as the Codex CLI, can instead sign in once and connect without a code for as long as you trust it. Trust shares no database either, and this is off until you turn it on. [External MCP clients](docs/guide/mcp-clients.md#pair-an-external-mcp-client) explains the limits, rejecting a request and revoking access.

The [architecture](docs/architecture.md) and [threat model](docs/security/threat-model.md) explain these boundaries in detail.

## Install and first launch

The [0.1.4 technical preview](https://github.com/maikelohcfg/datastratum/releases/tag/v0.1.4) includes the desktop app, CLI, MCP companion and DuckDB runtime. Download the installer for your system, its `.sha256` checksum and, if needed, the `.spdx.json` software inventory. Check the file [before opening it](docs/release-setup.md#what-users-see). See [tests on the published files](docs/verification/release-0.1.4.md) for coverage and [the walkthroughs](docs/verification/workbench-journeys.md) for examples. You can also [build a package](#build-the-technical-preview-locally) or [run from source](#run-the-desktop-from-source).

| System | Install | First launch |
| --- | --- | --- |
| macOS | Use `aarch64.dmg` for Apple silicon or `x64.dmg` for Intel. Drag DataStratum to Applications. | The app is signed ad hoc and lacks notarization. Gatekeeper may block it. Only after verifying the file and deciding to trust it, use **System Settings → Privacy & Security → Open Anyway** if offered. |
| Ubuntu 24.04 x64 | `sudo apt install ./DataStratum_0.1.4_amd64.deb` | Tested in an emulated Ubuntu 24.04.5 guest. Verify the checksum before installing. |
| Fedora 44 x64 | `sudo dnf install ./DataStratum-0.1.4-1.x86_64.rpm` | Tested in an emulated Fedora 44 guest. Verify the checksum before installing. |
| Windows x64 | Run `DataStratum_0.1.4_x64-setup.exe`. If a runtime DLL is missing, [install or repair Visual C++](docs/guide/install.md#windows-reports-a-missing-visual-c-dll). | SmartScreen may flag the unsigned download. Verify the file and its build attestation before deciding whether to trust it. See [Windows coverage](docs/verification/release-0.1.4.md). |

For PostgreSQL backups, install `pg_dump` and `pg_restore` with the same major version as the server. To upgrade a GitHub download, install the new package over the old one.

Press **F1** or choose **Help** for steps about the current view, including while you set up a connection. The steps work offline. Choose **Open guide in browser** for screenshots and the complete walkthrough.

## Five-minute start

The sample shop is a small temporary SQLite database with fictional customers and orders. You need no server and no SQL. [Follow along on YouTube](https://www.youtube.com/watch?v=itJjZT7QG1U) (5:00).

1. Start DataStratum and choose **Try a sample database → View orders**.
2. Choose **Filter rows**. In the first filter, pick **status**, leave the comparison at equals, enter `Shipped` and choose **Apply filter**. Orders 101 and 103 remain.
3. Double-click **Shipped** on order 101, or focus it and press **F2**, and enter `Pending`. **Escape** cancels without writing. Check the field and row shown in the editor, then choose **Save cell**. The sample saves the value at once, so order 101 leaves the filtered list. Remove the filter to see it with its new status.
4. In Explorer, open **Database diagram** under **Sample shop** to see how customers, orders, order items and products are linked.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/sample-shop-diagram-dark.png">
  <img src="docs/images/sample-shop-diagram-light.png" width="1280" alt="Database diagram of the sample shop: order_items refers to orders and products, and orders refers to customers.">
</picture>

*The sample shop diagram, rendered from the built frontend in a browser.*

Disconnecting the sample shop discards it. [Getting started](docs/getting-started.md) continues with a query and your own data.

### Start with your own data

- **[Connect to a server](docs/guide/connections.md)**. Pick an engine on Home, enter the connection details and choose **Save and connect**. Choose a database if needed, then open the table, collection or keyspace to load its first page.
- **[Redis and Valkey](docs/guide/documents-and-keys.md#browse-redis-and-valkey-keys)**. Use **Group prefixes** to shorten repeated names. Choose **Edit** beside a string or press **F2**. **Add string key…** creates a string. To remove a key, open it and choose **Delete key…**. Check the full key and database in the review.
- **[MongoDB](docs/guide/documents-and-keys.md#browse-a-mongodb-collection)**. Use **Jump to column** in the grid. If the field is outside the preview, inspect the document to see its fields and types. Choose the pencil beside the ID to edit supported fields.

## Run the desktop from source

Install [Rust with rustup](https://rustup.rs/) (the repository pins the version), Node 24.21.0, pnpm 9.15.0, Python 3 and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your system. From the repository root:

```sh
pnpm install --frozen-lockfile
pnpm tauri dev
```

The first Rust build takes a while. Docker is needed only for the test databases described in [CONTRIBUTING.md](CONTRIBUTING.md#use-the-database-fixtures).

## Build the technical preview locally

After `pnpm install --frozen-lockfile`, run the command for your system from the repository root.

| System | Command | Output |
| --- | --- | --- |
| macOS | `pnpm tauri build --ci --bundles app,dmg -- --locked` | `target/release/bundle/dmg/*.dmg` |
| Ubuntu or Debian x64 | `pnpm tauri build --ci --bundles deb -- --locked` | `target/release/bundle/deb/*.deb` |
| Fedora x64 | `pnpm tauri build --ci --bundles rpm -- --locked` | `target/release/bundle/rpm/*.rpm` |
| Windows x64 | `pnpm tauri build --ci --bundles nsis -- --locked` | `target/release/bundle/nsis/*.exe` |

Linux installers also need GNU `readelf` from `binutils`. The build reads the oldest glibc the binaries need and declares it as a package dependency. If your package manager reports that glibc is too old, build on that distribution instead; do not replace the system C library.

[RELEASING.md](RELEASING.md) describes how release installers are built and checked.

## Known limitations

- **GitHub downloads.** There is no publisher certificate or automatic update. Expect possible Gatekeeper and SmartScreen warnings. Verify your installer against its checksum and GitHub build attestation.
- **Linux packages.** The DEB and RPM require glibc 2.39 or newer. Debian 12’s standard libraries are too old for these downloads.
- **Platform checks.** Both Mac disk images ran on Apple silicon, with Rosetta 2 for the Intel build. Linux tests used emulated x64 guests. Windows Server 2025 x64 ran the published Windows installer and a test-signed copy of the Store package. A physical Intel Mac and a clean Windows 11 Store installation remain untested. See [release verification](docs/verification/release-0.1.4.md).
- **Depth varies by engine.** PostgreSQL has the most complete workflows. Schema comparison, migration, backup and the table designer are PostgreSQL only. Redis and Valkey work with standalone servers only.
- **SQL Server.** We checked connection setup and contextual help with no live server. Live 2022 and 2025 sessions on x64 and the desktop SSH route still need testing.
- **Bounded imports and results.** A PostgreSQL import is limited to 32 MiB and 100,000 rows. Results are paged and limited by rows and bytes.
- **AI providers.** Only Ollama and the Codex CLI were tested against the real services. OpenAI-compatible and Anthropic endpoints were tested against local test servers.
- **Jobs run only while the desktop is open.** The command-line tool runs a job only when you start it.
- **Performance.** Both DMGs and Linux packages exceed the 50 MB goal. [Earlier measurements](docs/verification/release-0.1.1.md#measurements) put idle resident memory on Apple silicon above the 150 MB goal.
- **Accessibility checks are preliminary.** Keyboard routes were checked in Chromium, and Orca was used on Linux for the sample shop and a transfer review. Nobody who relies on assistive technology has tested it yet, and macOS VoiceOver and Windows screen readers were not tried. [Keyboard and screen reader checks](docs/verification/desktop-usability.md#keyboard-and-screen-reader-checks)

[Known limits](docs/verification/limits.md) lists every measured bound. The [roadmap](ROADMAP.md) says what comes next.

## Contribute

Read [CONTRIBUTING.md](CONTRIBUTING.md) to set up a checkout, run the checks and sign off your commits. Bug reports and ideas go to the issue tracker. The [documentation index](docs/README.md) lists the architecture, decisions and guides.

## Report a vulnerability

Do not open a public issue. Use GitHub's private vulnerability reporting on the **Security** tab, as described in [SECURITY.md](SECURITY.md).

## Licence

DataStratum is licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE) for attributions. Database and product names are trademarks of their owners. DataStratum is an independent project and is not affiliated with or endorsed by them.
