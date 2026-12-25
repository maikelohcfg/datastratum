# Roadmap

DataStratum 0.1.0 is a technical preview. It is not production-ready. It is published as a pre-release on the [Releases page](https://github.com/maikelohcfg/datastratum/releases), with a checksum for each file, and its installers, like those you build yourself, are unsigned. This page says what works today, what comes next and what the project does not plan to do. Dates and versions of what was actually tested are in the [verification guide](docs/verification/README.md).

## Principles that do not change

- Core features work without an account, a hosted service or AI. DataStratum connects directly from your machine to the databases you choose.
- No telemetry beyond the [usage statistics](docs/usage-statistics.md) that release builds send after the person chooses: engines, features and operation ranges under a random, resettable installation ID, with the country PostHog works out from the connection. They can be turned off at any time, carry no hardware or personal identifier and are never sent by builds from source. Update checks, if added, will be optional.
- Credentials are entered in a native window and stay in Rust and the operating system's credential store, or in memory for one session. They are not passed to the interface, AI providers, MCP clients or shared workspace files, and the app has no logging that could record them.
- The person running DataStratum decides about credentials, trust, database changes and anything disclosed to an AI provider or external client. Nothing writes to a database, resolves a credential or shares data without that explicit decision. A single decision covers later actions only where the operator set it up that way: an enabled scheduled job, whose steps only read, or an MCP grant set to release results automatically.
- No silent destructive operations, no automatic retries of writes, no hidden truncation and no reported success that did not happen. Native types and error codes are preserved.
- All first-party features are free under the Apache License 2.0.

## What works today

| Area | In the technical preview |
| --- | --- |
| Connections | Saved profiles, several open connections in one window, native password entry, OS credential store or session-only credentials, verified TLS, SSH routes through a bastion with a pinned host key and an SSH agent key. |
| SQL editing | PostgreSQL, MySQL, MariaDB, SQL Server, SQLite and DuckDB editors with run current statement, selection or all, local formatting, metadata completion, typed results and cancellation. PostgreSQL adds parameters, estimated plans, opt-in history, private drafts and a visual query builder. |
| Data browsing and edits | Typed grid with filters, sorting and foreign-key navigation. Reviewed edits with conflict checks and a fresh read when a commit reply is lost. MongoDB collections with BSON values and bounded aggregation. Redis and Valkey key scans, hashes, TTL and reviewed string edits. |
| Schema work (PostgreSQL) | Schema snapshots, comparison, ordered migration plans with review, apply and verification, a physical ER diagram, basic administration views and a table designer for new tables and added columns. |
| Data exchange | CSV, JSON and Parquet export. Bounded append import into PostgreSQL. PostgreSQL backup and restore with the installed `pg_dump` and `pg_restore`. Table transfers between engines with a review step, and a keyed comparison between PostgreSQL and MySQL that works only for one fixed `customers` table shape. |
| Local analytics | DuckDB databases and Parquet files opened read-only by default, explicit copies, joins and basic charts. |
| Workspaces and automation | Portable workspace folders for Git with device-local trust, saved queries and job definitions. Jobs run while the desktop is open. The `datastratum` CLI runs saved queries, snapshots, exports and jobs on request. |
| Extensions | Formatter plugins that run as separate processes, with an independently built example. |
| AI and MCP | An optional built-in assistant (local Ollama, an OpenAI-compatible or Anthropic endpoint with your own key, or the Codex CLI) and a local MCP companion for external clients. Both see only what the operator grants, and every write or disclosure needs the operator's review. |

Depth differs by engine. The [engine compatibility matrix](docs/verification/engine-compatibility.md) lists versions and workflows per engine, and [known limits](docs/verification/limits.md) lists what is missing.

## Next: first public preview (0.2)

- Sign and notarize the installers once the project has code-signing certificates. The 0.1.0 technical preview was published unsigned, built by the release workflow from one tagged revision, with a checksum and an SPDX inventory for each installer.
- Run the installers on clean Windows 11 x64, macOS (Apple Silicon and Intel), Ubuntu and Fedora, and record the results.
- Qualify SQL Server 2022 and 2025 on supported x64 hosts, including the desktop.
- Stream PostgreSQL imports instead of holding the reviewed file in memory.
- Measure startup time, idle memory and installer size on reference hardware and reduce the gaps against the targets (about 2 s cold start, 150 MB idle memory, 50 MB installer).
- Test accessibility with people who use assistive technology, and with VoiceOver and a Windows screen reader.
- Exercise closing stalled connections on every engine, not only PostgreSQL.
- Accept MySQL and MariaDB transfer destinations whose write rights come from a role.
- Show current and proposed values when a SQL Server **Save cell** conflicts, as the other engines do.
- Run the SQL Server transfer checks on a real server.
- Recognise a promoted copy during restore verification while the old primary still runs.
- Hardening found before publication ([known limits](docs/verification/limits.md#connections-and-sessions)):
  - remove or replace a pinned bastion host key;
  - offer the bastion only the key chosen for that profile;
  - start `ssh` and `ssh-keyscan` from fixed locations instead of PATH;
  - treat a private certificate authority the same way on every engine;
  - clear launch passwords from the environment after reading them, and wipe driver copies where the driver allows;
  - refuse Codex versions newer than the tested one until they are checked.
  - give workspace windows a smaller set of app permissions than the main window; today one capability covers both.

## Later (0.3 to 1.0)

- Engine-specific table designers, comparison, administration and roles beyond PostgreSQL.
- Certified transfer and comparison pairs between more engines, more backup and restore utilities, and multi-step jobs.
- More import and export formats (TSV, NDJSON, SQL scripts, XLSX, Arrow, MongoDB Extended JSON).
- Broader AI provider coverage tested against real services, finer MCP grants and a stable plugin SDK with a conformance kit.
- A documented, frozen per-engine feature matrix, clean upgrades between versions and full security, performance and recovery validation for 1.0.

## Out of scope

These are not planned. Some may be reconsidered after 1.0 if there is demand and a maintainer to own them.

- A hosted service, account system, cloud sync or collaboration server.
- Telemetry beyond the documented [usage statistics](docs/usage-statistics.md): no crash reports, session recordings, person profiles, hardware or personal identifiers, location finer than country, or data about databases' contents.
- A central plugin marketplace.
- Running scheduled jobs when the desktop app is closed (the CLI runs jobs only when you start it).
- A full BI dashboard designer, stored-procedure debugging, conceptual or logical data modeling, and transparent federation across databases.
- Support for every historical database version. Maintained server versions come first.
- Mobile apps before the desktop reaches 1.0.

Propose changes to this roadmap in an issue. See [CONTRIBUTING.md](CONTRIBUTING.md).
