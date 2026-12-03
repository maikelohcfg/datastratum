# Changelog

> **DataStratum 0.1.x is a technical preview and is not production-ready.** No release has been published; build from source as described in the [README](README.md#build-the-technical-preview-locally). Installers are unsigned and not notarized, the Windows installer has not yet been run on Windows 11, SQL Server awaits live qualification on a supported x64 host, and upgrades are manual. See [known limitations](README.md#known-limitations).

This file records user-visible changes, newest first.

## Unreleased

A PostgreSQL migration plan can now resolve more of the difference between two captures. Besides adding columns and indexes, it can drop a target-only column or index, replace a changed B-tree index, change or drop a constant default, and add, replace or drop a CHECK constraint. Every step states which access it blocks, whether it reads existing rows and whether it removes something. Removals need their own confirmation before **Apply**. A new CHECK constraint is added `NOT VALID` and validated in a second transaction, so a failed validation leaves the first transaction in place and is reported as such. Captures now record CHECK, UNIQUE and EXCLUDE constraints, so recapture a target saved earlier before planning against it. [Desktop guide](apps/desktop/README.md#review-a-postgresql-migration-plan) · [Verification](docs/verification/postgres-migration-drift.md)

The assistant can use a provider you configure: an OpenAI-compatible endpoint or the Anthropic Messages API with your own API key, your installed Codex CLI through its app-server protocol (experimental), or a local Ollama model. Keys are entered in the native credential window and stay out of the interface. **Local providers only** removes every route that leaves the device. Only Ollama and Codex have run against the real service. [Configure AI providers](apps/desktop/README.md#configure-ai-providers) · [Verification](docs/verification/ai-providers.md)

A paired MCP client can now submit its own read-only SQL to a saved PostgreSQL, MySQL or MariaDB connection. Under **External clients → Review SQL query grants**, inspect the login and role the statements will run as. Superuser logins are refused, write-capable roles need an acknowledgement, and production connections stay excluded until enabled. Each statement runs alone on a fresh connection inside a read-only transaction the database enforces, with 200-row, byte and 30-second limits. By default you review and release every result. Revocation cancels a running statement. The activity log records statement digests, row counts and outcomes, never SQL text. [Desktop guide](apps/desktop/README.md#let-a-paired-client-run-its-own-read-only-sql) · [Verification](docs/verification/mcp-restricted-sql.md)

Saved MySQL, MariaDB, MongoDB, Redis and Valkey profiles can connect through an SSH bastion, with the same agent login and pinned host key as PostgreSQL. [Desktop guide](apps/desktop/README.md#route-a-mysql-mariadb-mongodb-redis-or-valkey-profile-through-ssh) · [Verification](docs/verification/ssh-all-engines.md)

Hold several database connections open in one window, each with its own tabs, results, staged edits and transactions. A strip lists every open connection with its engine, environment and state. MCP and AI grants stay bound to the connection they were issued for. [Work with several connections](apps/desktop/README.md#work-with-several-connections)

The 0.1.0 technical preview now packages the desktop, CLI and MCP companion together. Portable Git workspaces can carry saved queries, connection references, jobs and analysis definitions. The desktop can schedule a reviewed PostgreSQL backup while it is open, or the CLI can run the job once. A separately built Go formatter demonstrates plugin installation, review, result export and removal. [Candidate packages and platform evidence](docs/verification/desktop-candidate.md) · [Workspace and extension workflows](docs/verification/workspace-jobs-plugins-cli.md)

The workbench includes MySQL and MariaDB SQL and table workflows, local SQLite and DuckDB, and a SQL Server TDS adapter awaiting live x64 qualification. PostgreSQL workflows include schema comparison and migration, transfer to MySQL, backup and restore, physical ER diagrams and administration. A local model can propose an index for an explicit staging review. Paired MCP clients can request scoped reads, query estimates and staging proposals. [Engine compatibility](docs/verification/engine-compatibility.md) · [Scenarios and reproduction](docs/verification/release-candidate.md)

Installer qualification corrected a TLS initialization failure that could leave MySQL and MariaDB connection tests waiting indefinitely. It also corrected Linux CLI backup publication so a completed file can be synchronized and recorded in the local job receipt. [Candidate verification](docs/verification/desktop-candidate.md)

The Redis and Valkey key inspector can stage, review and apply changes to existing strings up to 4 KiB. A guarded replacement preserves the key’s expiry and reports concurrent changes. An unconfirmed write can be checked with an independent read. [Desktop guide](apps/desktop/README.md#edit-a-redis-or-valkey-string)

Explorer now saves standalone Redis and Valkey connection profiles. Choose a logical database, attach a credential through the native prompt, and verify TLS with public or imported private certificate authorities. [Desktop guide](apps/desktop/README.md#use-a-saved-redis-or-valkey-profile)

The desktop can open Redis and Valkey over verified TLS. The read-only key browser uses cursor-based discovery and lets you inspect binary keys, string bytes, native types, and expiry with per-command permission feedback. [Browse Redis and Valkey keys](apps/desktop/README.md#browse-redis-and-valkey-keys)

MongoDB collections now have an **Aggregation…** workspace. Preview a typed match, group documents and sort their counts. **Run pipeline** reads the collection and opens the results for BSON inspection. Each run keeps its own pipeline and session identity. [Run a MongoDB aggregation](apps/desktop/README.md#run-a-mongodb-aggregation)

The MongoDB collection browser can edit an existing top-level Int64 field. It stages exact decimal values locally, reviews the target before Apply, and shows the original, current and proposed values when another writer changes the field. An uncertain acknowledgement opens a fresh read for verification. [Edit a MongoDB document](apps/desktop/README.md#edit-a-mongodb-document)

The desktop can save MongoDB connections with a separate authentication database, a verified TLS endpoint, and an optional private CA selected from disk. A saved profile can use the device credential store or a session-only password. Test, Save and Connect are independent actions. [Desktop guide](apps/desktop/README.md#use-a-saved-mongodb-profile)

The desktop can browse authorized MongoDB collections and inspect documents in ascending `_id` order. The BSON inspector shows native types and canonical Extended JSON. The desktop and CLI share typed equality filters and bounded reads. [Desktop instructions](apps/desktop/README.md#browse-a-mongodb-collection) · [CLI usage](README.md#browse-mongodb-collections)

Cancelling a PostgreSQL export now stops its dedicated database read, including while it waits for a lock. The workbench keeps the last written row and byte counts. It reports **Interrupted** if PostgreSQL cannot confirm the stop, and checking the local file preserves that detail. [Desktop guide](apps/desktop/README.md#export-a-table)

A saved PostgreSQL profile can keep an unfinished SQL tab privately on this device. Reconnect to resume the exact SQL in an unsent editor, compare conflicting edits or recover the text kept on an earlier connection revision. [Desktop guide](apps/desktop/README.md#keep-and-recover-private-sql-drafts)

PostgreSQL Query history can retain statement outcomes for 1, 7 or 30 days on this device. Recording is opt-in per connection revision. A saved template opens in a new SQL tab with all values unset. [Desktop guide](apps/desktop/README.md#reopen-a-query-from-history)

PostgreSQL Data tabs can export whole tables and active filters to CSV, JSON and Parquet. Exports run in separate read-only sessions. The desktop records progress and supports cancellation, confirmed local file replacement and restart recovery. [Desktop guide](apps/desktop/README.md#export-a-table)

The Cobalt desktop workbench can save PostgreSQL profiles locally, test and open verified TLS connections directly or through a pinned SSH bastion, and browse live schema objects. The native credential prompt supports device storage and session-only credentials. The CLI can test a connection and list schema objects. Rust provides bounded result pages, private spill files, and redacted local activity history. Contributors can reproduce the database and package checks with the supplied fixtures. [Verification record](docs/verification/m0.md) · [Implementation plan](docs/implementation-plan.md)
