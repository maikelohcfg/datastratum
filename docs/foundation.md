# DataStratum

## Foundational product and engineering specification

Architecture baseline v0.1 \| 25 November 2026 \| English \| Intended audience: maintainers, developers, DBAs, QA and implementation agents

Status: Product direction confirmed; technical design is the implementation baseline, subject to ADRs, engineering spikes and POC verification. No features or benchmarks are represented as already implemented.

# Executive summary

DataStratum is a free, Apache-2.0-licensed, local-first database workbench for professional developers and database administrators. It will unify database exploration, query development, data editing, administration, schema design, migration, synchronization, backup, automation and AI-assisted engineering across relational, document, key-value and analytical databases.

The commercial benchmark is [Navicat Premium Enterprise](https://www.navicat.com/en/products/navicat-premium-feature-matrix). The aim is comparable professional functionality over successive desktop releases, not a pixel-for-pixel clone or a promise of complete parity at V1. DataStratum aims to combine broad multi-engine coverage, the SQL intelligence of IDEs, the approachable experience of modern database clients and a first-class, provider-neutral AI and MCP integration.

Tagline: Every database. One workspace. Your machine. Your AI.

## Confirmed product decisions

* Name: DataStratum. License: Apache License, Version 2.0. All first-party functionality is free; donations and sponsorships fund the project. No commercial feature paywalls.  
* V1: native desktop application on Windows, macOS and Linux. V2: Android, iOS and iPadOS, with a shared Rust core and platform-specific interfaces.  
* Stack: Tauri 2, React, TypeScript and Rust; modular monorepo. No mandatory cloud backend, application login, hosted database proxy or proprietary service.  
* V1 database families: PostgreSQL, MySQL, MariaDB, Microsoft SQL Server, SQLite, MongoDB, Redis/Valkey and DuckDB. Redis and Valkey are one family but both must be tested.  
* Developers and DBAs are equal target audiences. Support SQL and NoSQL natively, rather than forcing every database into a relational abstraction.  
* AI: embedded assistant plus external local MCP server. Support existing subscriptions only through officially supported mechanisms. AI reads within explicit scopes; writes require operation-specific human approval.  
* Plugins: public SDK, independently distributed extensions, no central registry. Git-compatible portable workspaces; no mandatory collaboration server.  
* Automation: in-process scheduler only; scheduled jobs do not run when the desktop app is closed. Explicitly invoked CLI jobs may run independently. Basic charts in V1; advanced BI later.

## Non-negotiable invariants

* Core database features work with AI disabled and without a DataStratum account. Users connect directly to their chosen databases, including remote/cloud-hosted databases.  
* Secrets never enter the WebView, AI prompts, normal logs, exported workspace definitions or MCP tool results. Database permissions remain the ultimate authority.  
* No silent destructive operations, unsafe automatic retries, concealed truncation or invented success. Every operation targets an explicit connection and session.  
* All long-running operations are asynchronous, bounded, observable and cancellable where the engine supports cancellation. Preserve native data types and errors.  
* No mandatory telemetry. Initially ship without telemetry; update checks are optional. All components required for development and testing must be publicly reproducible.  
* Mobile readiness means separating platform concerns, not implementing mobile during the desktop POC.

# 1\. Product scope and experience

## 1.1 Personas and primary workflows

Developer: connect to local/dev/staging databases; explore relationships; run and debug SQL; edit records; generate migrations and application models; store queries and schema snapshots in Git; use AI to explain errors and propose changes.

DBA: inspect server activity, users, grants, locks, storage, replication and execution plans; compare environments; transfer data; configure backups and scheduled jobs; perform controlled production changes with reliable reporting.

Data engineer/analyst (secondary): join exported data locally; query Parquet; inspect types; perform safe transformation, masking and synthetic data generation; create charts and share reproducible queries.

A user can open several workspaces, organize connections by environment, pin common objects, open independent sessions, compare objects side by side and switch between editors without losing transaction state. The workbench is an IDE-like tool, not merely a collection of modal administration screens.

## 1.2 Feature parity and release boundaries

The following matrix establishes the minimum ambition. POC is a vertical-slice demonstration, not production certification. V1 includes meaningful engine-specific features, while more advanced parity is delivered through V1.x. Every feature is gated by engine capability and privilege.

## Feature delivery matrix

| Capability | POC | V1 | V1.x |
| :---- | :---- | :---- | :---- |
| Connections, SSH/TLS | Real connections | Full core | Enterprise auth |
| SQL / NoSQL editors | Core editors | Native dialects | Advanced intelligence |
| Data explorer / editing | Typed grid | Full core | Spatial profiling |
| Object designers | Basic table DDL | Engine-specific | Advanced objects |
| SQL autocomplete | Metadata basics | Dialect-aware | Refactoring |
| Visual query builder | Basic | Joins/filters | Nested queries |
| Execution plans | PostgreSQL | Supported engines | Advanced analysis |
| ER modeling | Reverse engineer | Physical models | Logical/conceptual |
| Schema comparison | PostgreSQL | Supported engines | Advanced cross-engine |
| Structure sync | Basic PG migration | Plan \+ verification | Complex migrations |
| Data transfer | PG to MySQL | Supported pairs | More mappings |
| Data comparison | Basic keyed | Chunked sync | Advanced options |
| Import / export | CSV/JSON/Parquet | Core formats | More formats |
| Backup / restore | PostgreSQL | Native utilities | Advanced management |
| Monitoring / users | Basic metadata | DBA tools | Advanced monitoring |
| Masking / generation | Basic examples | Common strategies | Custom pipelines |
| Automation | Open-app job | Saved multi-step | Visual workflows |
| Git workspace / CLI | Working sample | Portable \+ CLI | Advanced Git tools |
| Embedded AI / MCP | Real tool calls | Full core \+ grants | Advanced agents |
| Plugin SDK | Demonstrator | Versioned SDK | More extension types |
| Charts / BI | Basic charts | Result charts | Dashboard designer |
| Local analytics | DuckDB \+ Parquet | Materialized sources | Federated queries |
| Database sandbox / debugging | Deferred | Optional sandbox | Advanced sandbox / debugging |

The POC validates the highest-risk integrations; V1 completes professional workflows. Full Navicat Enterprise parity is a long-term benchmark, excluding proprietary cloud functionality.

## 1.3 Additional differentiating capabilities

* Git-native SQL, physical models, migrations, schema snapshots, chart definitions and job definitions; readable deterministic diffs and portable project files.  
* Production protection, connection color and text labels, distinct AI grants, previewable changes and native read-only enforcement; schema drift detection.  
* Relationship navigation (master-detail), foreign-key drilldown, staged multi-row editing, typed values and lossless exports.  
* Local DuckDB analytics, explicitly materialized cross-source datasets and later true federation; no implicit remote transfers.  
* Local database sandbox via Docker or Podman in a later release to test migrations and reproduce incidents; development fixtures use Docker from POC.  
* CLI for CI/CD, SDK for independent database drivers and tools, code generators for TypeScript/Pydantic/SQLAlchemy/Prisma/Rust models (V1.x), visual multi-step automation workflows (V1.x).

## 1.4 Platform boundaries and engine support

V1 targets Windows 11 x64, macOS Apple Silicon and Intel, and Linux x64 (initially Ubuntu and Fedora). Windows 10 compatibility is best-effort, not support for unpatched operating systems. Linux ARM64 is experimental/community; Windows ARM64 can follow. Set exact minimum OS/WebView versions via ADR and certify on clean machines.

## Driver and certification matrix

| Family | Driver candidate | Baseline versions | V1 focus / fallback |
| :---- | :---- | :---- | :---- |
| PostgreSQL | tokio-postgres / SQLx | 15–18 | Reference SQL/DDL, plans, backups |
| MySQL | mysql\_async / SQLx | 8.0, 8.4 LTS | Native admin, bulk transfer |
| MariaDB | MySQL transport \+ own adapter | 10.11, 11.4 LTS | Dedicated dialect/capabilities |
| SQL Server | tiberius / ODBC | 2022, 2025 | TDS auth, types, cancellation spike |
| SQLite | rusqlite / SQLx | 3.x | Embedded files, online backup |
| MongoDB | Official mongodb crate | 7.0, 8.0 | BSON, documents, aggregation |
| Redis / Valkey | redis / fred | Redis 7/8; Valkey 8/9 | ACLs, TTL, native structures; test both |
| DuckDB | duckdb Rust bindings | Stable 1.x | Embedded analytics; native worker if needed |

Versions and driver libraries are initial engineering candidates, not certified compatibility claims. Each driver must have real conformance tests; maintain a public feature matrix by engine, version, platform and capability. Prioritize maintained server versions.

PostgreSQL is the relational reference driver. Introduce MongoDB and Redis early to validate heterogeneous abstractions. Future desktop adapters include Oracle, Snowflake, ClickHouse, CockroachDB, Redshift, BigQuery and generic ODBC/JDBC; later Cassandra, DynamoDB and Elasticsearch/OpenSearch. Cloud-managed services initially use their normal native protocols, with dedicated enterprise/IAM authentication added where justified.

# 2\. Architecture and technology

## 2.1 Architectural style

Use a modular Rust core and a thin Tauri presentation layer. Do not build microservices, a FastAPI backend, a mandatory local HTTP server or a runtime dependency on Node.js. The shared core must not import Tauri, React, windowing APIs or platform-specific implementations. Dependencies point from desktop, CLI and MCP adapters to application use cases, domain contracts and capability-based infrastructure.

React / TypeScript WebView             CLI  
          \|                             \|  
          \| typed Tauri IPC              \| shared core / headless policy  
          v                             v  
      Application services \+ authorization / approval  
          ^             \|              \|  
          \|             v              v  
 MCP STDIO bridge   Driver SDK      Workspace / jobs / AI  
 (local IPC)        \+ sessions      schema / analytics / audit  
          \|             \|              \|  
   External AI      Native DBs      SQLite / OS vault / files  
   clients          \+ SSH/TLS       optional AI endpoints  
The desktop owns the interactive approval broker and live workspace sessions. The MCP process is a bridge to the running desktop; CLI shares core code but has separate headless lifecycle and policy. Database and AI connections originate on the user's machine. Optional provider calls may leave the device; this is not a DataStratum backend.

## 2.2 Process and trust boundaries

* Desktop main process: Rust lifecycle, permissions, credentials, database connections, jobs, IPC and native integrations. WebView: rendering, editing, state and typed application commands; no direct DB sockets, secrets or arbitrary shell.  
* First-party drivers may initially run in-process; isolate drivers with blocking calls, crash-prone FFI or external/native runtime requirements. Use bounded workers for native utilities and CPU/blocking tasks.  
* Third-party executable plugins run out-of-process and communicate through a versioned protocol. Process isolation improves stability but does not constrain OS access; treat un-sandboxed binaries as trusted code.  
* MCP client sessions receive independently revocable grants. Use authenticated local IPC, endpoint ACLs, per-client pairing and random short-lived or revocable credentials; do not rely on a claimed client name or same-user identity alone.  
* Close or reconnect sessions without replaying writes. Mark unresolved remote outcomes as unknown. On shutdown, stop scheduling, cancel or drain jobs and persist recoverable state.

See [Tauri architecture](https://v2.tauri.app/concept/architecture/), [Tauri capabilities](https://v2.tauri.app/security/capabilities/) and [Tauri IPC](https://v2.tauri.app/develop/calling-rust/).

## 2.3 Technology stack

Core: Rust stable, Tokio, Serde, tracing, Clap, reqwest, rustls where supported (native TLS only when needed), russh or equivalent SSH adapter. Use Cargo workspaces; pin toolchain and lockfiles. SQL parsing: sqlparser-rs plus dialect-specific parsing, statement segmentation and formatting.

Frontend: Tauri 2, React, TypeScript, Vite, pnpm workspaces, Tailwind CSS, shadcn/ui/Radix, Monaco Editor, TanStack Table \+ TanStack Virtual, Zustand for layout/preferences and TanStack Query for request/cache state. Evaluate Dockview for docking, React Flow for modeling, Apache ECharts for charts. Use Specta or ts-rs to generate Rust/TypeScript contracts. Treat versions, bundle performance and WebView compatibility as spike results.

Storage: SQLite (application metadata), filesystem for portable workspace and bounded result/cache files, OS keychain for credentials. DuckDB for isolated local analytics; Apache Arrow for compatible tabular results; native tagged representations for non-tabular data.

AI/MCP: provider adapters, bounded agent loop and shared typed tool catalog; official Rust MCP SDK (rmcp) subject to current API compatibility. No custom model hosting requirement. Testing: Rust unit/property tests, Vitest, Testing Library, Playwright for browser-level frontend, Testcontainers/Docker Compose for real engines, native desktop smoke tests on all platforms. CI: GitHub Actions and signed Tauri release artifacts.

## 2.4 Monorepo and ownership

datastratum/  
  apps/  
    desktop/                 React \+ src-tauri  
    cli/                     datastratum executable  
    mcp-server/              datastratum-mcp executable  
    mobile/                  reserved for V2  
  crates/  
    domain/ contracts/ application/  
    driver-sdk/ drivers/{postgres,mysql,mariadb,mssql,  
                        sqlite,mongodb,redis,duckdb}/  
    connection-manager/ session-manager/ query-engine/  
    metadata-engine/ schema-engine/ migration-engine/  
    data-sync/ import-export/ backup-engine/ job-engine/  
    workspace/ storage/ analytics/ security/ audit/ ssh/  
    ai-core/ mcp-core/ plugin-host/ test-support/  
  packages/  
    ui/ sql-editor/ document-editor/ data-grid/  
    diagrams/ charts/ contracts/ plugin-sdk/  
  examples/workspaces/ examples/plugins/  
  tests/{integration,driver-conformance,performance,security,e2e}/  
  infrastructure/docker/ fixtures/ scripts/  
  docs/{architecture,adr,rfc,driver-development,  
        plugin-development,user-guide}/  
  .github/ Cargo.toml Cargo.lock pnpm-workspace.yaml pnpm-lock.yaml  
  LICENSE NOTICE CONTRIBUTING.md SECURITY.md GOVERNANCE.md README.md  
This is the target structure, not a requirement to create dozens of empty crates immediately. Establish stable domain and application contracts first, extracting independent crates when responsibilities are clear. Enforce dependency direction with architecture tests or CI checks. Each feature must have an owner and tests at its natural boundary.

## 2.5 Core API and typed IPC

Define use-case requests (connection.test, session.open, query.start, query.cancel, results.page, row.stage, row.commit, metadata.list, schema.diff, migration.plan, jobs.start, approvals.review) with typed inputs, explicit IDs, revision and error schemas. The names are illustrative, not implemented APIs.

Commands return small typed acknowledgments or result handles; use channels/events for progress and bounded result notifications. Never return giant result JSON blobs. Define versioned contracts for QueryRequest, ExecutionHandle, ResultSetDescriptor, ResultPage, SchemaSnapshot, MigrationPlan, JobRun and ApprovalRequest. Include operation ID, requester identity, session/connection identity and correlation ID on events. Frontend receives no secret payloads. Validate all input again in Rust, including filesystem paths, object identifiers, selected targets and permission scope.

# 3\. Database driver SDK and data contracts

## 3.1 Capability-based drivers

Drivers are the extensibility foundation. No universal interface should assume SQL, tables, schemas, foreign keys, transactional DDL or server processes. Separate transport, engine semantics and capabilities. MySQL/MariaDB can share a transport but must detect and advertise their own features. Redis/Valkey require independent compatibility tests. Avoid using an ORM or SQLx's generic query interface as the universal administration abstraction.

DriverDescriptor identifies driver, version, engine family, protocol, supported query languages and capability status. Resolve capabilities from engine version, configuration and actual user privileges. Represent supported, unsupported, permission denied and unavailable/configuration required independently, with explanations. UI, CLI and MCP must use the same capability model.

Composable capability interfaces: MetadataProvider, TransactionProvider, CancellationProvider, SchemaProvider, ObjectDesigner, ExplainProvider, BackupProvider, AdministrationProvider, BulkTransferProvider, DocumentProvider, KeyValueProvider, MonitoringProvider. Unsupported methods must return an explicit error, never a no-op success.

// Illustrative Rust contract; refine in ADR and conformance tests.  
\#\[async\_trait\]  
pub trait DatabaseDriver: Send \+ Sync {  
    fn descriptor(\&self) \-\> DriverDescriptor;  
    async fn connect(\&self, config: ConnectionConfig,  
        credentials: SecretLease) \-\> Result\<Box\<dyn DatabaseSession\>, DriverError\>;  
    async fn test\_connection(\&self, config: ConnectionConfig,  
        credentials: SecretLease) \-\> Result\<ConnectionDiagnostics, DriverError\>;  
}  
\#\[async\_trait\]  
pub trait DatabaseSession: Send {  
    async fn capabilities(\&mut self) \-\> Result\<Capabilities, DriverError\>;  
    async fn execute(\&mut self, request: ExecutionRequest,  
        context: ExecutionContext) \-\> Result\<ExecutionStream, DriverError\>;  
    async fn close(\&mut self) \-\> Result\<(), DriverError\>;  
}  
// Cancellation handle is independent of the busy execution session.  
Implement actual cancellation out-of-band where required. Define explicit result-set boundaries, affected rows, notices, transaction state, result completion and error events. A streaming session cannot be returned to a pool until fully drained or safely closed. PostgreSQL driver candidates and TDS driver details: [tokio-postgres](https://docs.rs/tokio-postgres/latest/tokio_postgres/), [Tiberius](https://docs.rs/tiberius/latest/tiberius/). Test SQL Server authentication, multiple results, precision, cancellation, TLS and packaging early; retain ODBC fallback as an architecture option.

## 3.2 Lossless values and metadata

Do not serialize arbitrary database values as ordinary JSON numbers. Use a tagged wire representation preserving original native type, null, boolean, signed/unsigned integers, exact decimal strings, floats (including NaN/Infinity), text, binary, date/time/timestamp/timezone semantics, UUID, JSON, BSON types, arrays and engine-specific values. Encode 64-bit integers and decimals as strings across JS boundaries; avoid rounding, timezone normalization or encoding changes without explicit rules.

Column descriptors retain engine type, precision, scale, nullability, origin, display hints and safe editing support. Preserve BSON ObjectId, Decimal128, binary and dates via Extended JSON or native tagged values. Binary and large values may be referenced by handles rather than loaded eagerly. Arrow is an efficient tabular interchange, not a universal document/key-value format.

Define native error code, SQLSTATE where relevant, server message, position, category, retryability, outcome certainty and redacted diagnostics. Do not automatically retry mutating operations after disconnect.

## 3.3 Database metadata architecture

Lazy, paginated metadata queries; cache by connection, database, engine/version, privilege context and revision. Invalidate after DDL, reconnect, user refresh or TTL. Use engine-native introspection and keep native definitions. Object identities must distinguish quoted names, case, database/catalog/schema and overloaded signatures. Separate canonical relational model from MongoDB collections and Redis keyspaces. Handle huge catalogs without fetching every object or column at connect time.

# 4\. Connection management and sessions

## 4.1 Connection profile

Fields: name, folder, tags, description, environment, color, engine, host/port, database, default schema, URI or local file, credentials reference, TLS settings, SSH configuration, timeouts, pool/fetch limits, timezone, read-only and AI policies. Support test, duplicate, import/export (non-secret), diagnostic checks and migration from other clients where documented formats and licensing permit.

Transport: direct TCP, Unix sockets where applicable, local embedded files, TLS and SSH tunnels (password/key/agent as supported, bastion support). Honor VPN and user-configured network access. Verify SSH host keys and certificates/hostnames by default. A connection through a tunnel must validate TLS against the intended database identity, not blindly disable verification. Track tunnel ownership, reference counting and cleanup. Custom CA, client certificates and engine-specific auth are explicit options.

## 4.2 Lifecycle and sessions

State machine: disconnected → resolving credentials → connecting → authenticating → discovering capabilities → connected; failure, reconnect and disconnect branches are explicit. Keep transaction state and connection generation/revision. Reconnection must not restore temporary tables or replay previous transactions.

Separate metadata, interactive editor, data-browser, job, monitoring and AI sessions. Pin a session per editor when transactions, temp tables or session variables are in use. Bound connection pools and idle expiry; distinguish connection count from tabs. AI reads use a restricted separate session; approved writes use the exact intended restricted write identity/session context. Never share a privileged interactive DBA session with the AI agent.

## 4.3 Credential storage

Use macOS Keychain, Windows Credential Manager or equivalent, Linux Secret Service keyring. If Linux has no keyring, offer session-only secrets or an optional encrypted local vault (audited authenticated encryption and password KDF, no custom crypto). Local SQLite stores opaque references. Resolve secrets just in time, redact errors, avoid passing secrets via shell arguments, limit subprocess environment and file permissions. Preserve secrets outside portable files. Credential removal invalidates related grants and sessions. SQLite/DuckDB local database paths must also be explicitly authorized.

# 5\. Query execution and result handling

## 5.1 Execution engine

Execute current statement, selection or whole script; support named/positional parameters, transactions, savepoints, commit/rollback, multiple results, affected-row counts and messages. Generate parameterized statements for UI operations; quote identifiers using the actual engine. SQL editor can send valid native statements even when a parser cannot fully understand them, subject to connection protection. Automated/AI paths fail closed for unknown operation classifications.

Lifecycle: request → policy → session → native execution → bounded stream → result store → UI/CLI/export → terminal state and audit. Each operation has an ID, cancellation handle and progress events. State includes queued, running, cancelling, completed, failed, cancelled and outcome\_unknown. Never claim a server query stopped merely because the client dropped its future.

## 5.2 Streaming and virtualized results

Read batches from native cursors or appropriate engine protocol, apply backpressure and store results in Rust, optionally spilling to bounded private files. The WebView requests visible pages/columns and large values on demand. Use Arrow where lossless and useful. Benchmark IPC channels vs paged/binary transport; do not assume an unlimited JSON event bus is efficient.

Initial configurable defaults: 1,000 rows per stream batch; 500 rows per table page; AI results at most 200 rows and bounded bytes; AI query timeout 30 s; interactive query timeout 120 s; memory budget 128 MiB/result, 512 MiB aggregate; 3 concurrent background jobs. Also impose byte-size caps per batch, cell and result. These are provisional budgets, not measured results. Implement disk quotas, retention, private file permissions, crash cleanup and opt-in persistent sensitive caches. Explicitly indicate partial results.

## 5.3 Transaction, cancellation and uncertain outcomes

Transactions have explicit ownership; never substitute a pooled session mid-transaction. Support engine-specific transaction semantics and autocommit. For cancellation distinguish requested, confirmed, completed before cancellation, unsupported and unknown outcome. Native server operations and external utilities may outlive their client. If outcome is unknown, guide the user to inspect server state, verify changes or resume from confirmed checkpoints rather than retry blindly.

# 6\. Desktop workbench UX

## 6.1 Layout and navigation

Top menu and toolbar: File, Edit, View, Database, Tools, AI, Help; connect, execute, cancel, commit, rollback, explain. Left: activity rail, folders/connections, database tree, search, models, compare, jobs and settings. Center: dockable editor tabs, split panes, data/DDL/diagram editors. Lower: result grid, chart, execution plan, messages and activity. Right: optional contextual AI workspace with selected connection, provider, tool events, proposals and approval dialog. Status bar: environment, connection, current database, session/transaction state, timing and result count.

Support multi-window, detachable tabs, drag-and-drop panels, side-by-side comparisons, layout restoration, light/dark themes, command palette, configurable keyboard shortcuts, high-DPI and keyboard navigation, accessibility and screen-reader labels. Do not use color alone to identify production or errors. Prepare localization infrastructure; English initial language.

## 6.2 Modules

Connection manager, database explorer, query workspace, relational data workspace, document/key workspace, object designer, modeling, schema/data compare, transfer/import/export, administration, automation, analytics, AI workspace and settings/plugin management. The UI derives actions from capability states, with disabled reasons when unavailable. Persist unsaved drafts separately from portable committed files. Ensure clean handling of reconnects and application restart.

## 6.3 SQL intelligence

Monaco provides highlighting, formatting, alias/schema/table/column/function completion, hover types/descriptions, go to definition, snippets, search/replace, diagnostics, folding and multi-cursor editing. Completion and diagnostics must work without AI. Maintain dialect selection per session. Pipeline: lexical analysis, dialect parser, statement boundaries, scope/alias resolution, schema cache, completion and diagnostics. Handle PostgreSQL dollar quoting, MySQL delimiters, T-SQL GO batches, comments, literals and SQLite pragmas. Do not naively split on semicolons. Advanced semantic analysis and procedure debugging can follow.

Visual query builder: select tables, construct joins, filters, projection, sort, grouping and aggregations; generate editable SQL for the selected dialect and preview before execution. More complex nested queries/round-tripping unsupported queries are later extensions.

MongoDB: structured Extended JSON filters, projections, sort, aggregation, indexes, schema validation and document mutation. Do not embed an unrestricted JS runtime just to imitate mongosh. Redis/Valkey: native command console and structured editors for string/hash/list/set/zset/stream, TTL, scan-based navigation and ACL-aware operations. Avoid expensive blocking keyspace scans.

# 7\. Data exploration and editing

## 7.1 Browser and editing workflow

Virtualize rows and columns; filtering/sorting, column pin/hide, copy/paste, row insert/delete, form view, multi-row edits, foreign-key navigation and master-detail views. Use stable keyset pagination where a suitable unique ordering exists; offset fallback when required. Clearly distinguish estimated vs exact counts; avoid automatic costly full-table count. Support composite keys.

Stage pending changes locally; show old/new values and generated native operations. Require primary/unique key or reliable engine-supported identity; default to read-only if row identity is ambiguous. Use optimistic concurrency checks against original values or native row version, with null-safe comparisons; detect conflicts instead of blindly overwriting. Parameterize values and report affected-row mismatch. Review bulk edits and deletes, and support transactional commit/rollback when available.

\-- Illustrative PostgreSQL staged update; values are bound parameters.  
UPDATE orders SET status \= \$1  
WHERE id \= \$2 AND status IS NOT DISTINCT FROM \$3;

## 7.2 Specialized viewers

JSON/JSONB tree/source, BSON with preserved type, XML text/tree, hex/binary, large-text editor, safe image preview, date/time, arrays, limited spatial/geometry viewer and Redis streams. Never render database HTML/SVG as active privileged content; sanitize or isolate. BLOB exports and previews require explicit selection and byte limits. No implicit network retrieval from cell values.

# 8\. Schema management, modeling and comparison

## 8.1 Canonical model and designers

Relational model: catalogs/namespaces, tables, columns, PK/FK/unique/check constraints, indexes, triggers, views/materialized views, functions/procedures, sequences, custom types and engine-native properties. Keep opaque/native extensions so object editing never silently drops properties the UI does not understand. MongoDB collection/index/validator and Redis keyspace models are separate.

Visual object designer: edit structure with columns/indexes/constraints/triggers/comments and advanced settings; preview generated DDL and native consequences, including locking, rebuilds or implicit commits. DDL execution is explicit. Support views, routines and users according to capabilities; advanced designers evolve by engine.

ER modeling: reverse-engineer physical relationships, add manual annotations and inferred relationships with a clear distinction from enforced foreign keys, auto-layout, filter, export diagrams, generate DDL from supported models and store deterministic layout/model files. V1 emphasizes physical models and basic forward engineering; conceptual/logical/dimensional/Data Vault and deeper round-trip modeling are V1.x.

## 8.2 Schema snapshots and synchronization

Capture normalized, deterministic, versioned schema snapshots plus relevant native definitions; no data or credentials. Compare live-to-live, live-to-snapshot and snapshot-to-snapshot; detect added/removed/changed objects, types, defaults, nullability, constraints and indexes. Provide schema drift detection and meaningful Git diffs.

Workflow: choose source/target → capture metadata → normalize/diff → classify changes → build dependency-aware plan → review SQL and risk → approve → revalidate target preconditions → execute → verify resulting schema. Dependency graph orders creation/drop and handles cycles/deferred constraints; explicitly ask about renames rather than guessing. Cross-engine structure conversion is assistance, not guaranteed equivalence.

{  
  "version": 1,  
  "sourceSnapshotId": "snapshot-dev",  
  "targetSnapshotId": "snapshot-staging",  
  "targetConnectionId": "staging-pg",  
  "operations": \[{  
    "id": "op-001", "type": "add\_column",  
    "object": "public.customers", "risk": "review\_required",  
    "sql": "ALTER TABLE public.customers ADD COLUMN phone TEXT;",  
    "dependsOn": \[\], "rollbackAvailable": false  
  }\]  
}  
Real plans also bind connection revision, source/target fingerprint, parameter values, explicit preconditions, per-operation transaction constraints and postconditions. Replan when drift occurs. Never promise rollback for non-transactional DDL, implicit commits or destroyed data. A plan may be saved without executing; risk and lock impact must remain visible.

# 9\. Migration, synchronization and transformations

## 9.1 Transfer engine

Stream from source cursors → typed mappings → transforms/validation/masking → target bulk writers → verification. Select tables/collections, columns, filters, type mappings and destination strategy (create, append, upsert/conflict policy where supported). Preview samples and lossy conversions; require explicit approval for data loss or destination changes. Use bounded buffers, native bulk mechanisms, explicit transaction/checkpoint boundaries, progress, cancel and error handling. Avoid row-at-a-time transfers when bulk protocols exist.

Same-engine data sync: compare by stable key, detect source-only, target-only and changed records, choose comparison columns, use chunking/hashes and canonical values where appropriate. Default to no deletion of target-only records. State whether comparison is from a consistent snapshot or live potentially changing data. For cross-engine transfer, verify row counts, supported value equivalence and constraints; report unmapped types and discrepancies.

Resumability requires persisted job ID, source and target fingerprints, key ranges/partitions, committed transaction boundaries, counters/errors and strategy-specific idempotency. Do not claim exactly-once for arbitrary database pairs or safely resume jobs with uncertain commit outcomes.

## 9.2 Masking and synthetic data

Offer deterministic masking/redaction, replacement names/emails/telephone, numeric/date generators, seeded reproducible data, relationship-aware keys and referential integrity, nullable/unique constraints and preview. Build a sanitized dev dataset from production without accidentally exposing source records. Explicitly distinguish pseudonymization from anonymization. Advanced custom transformations/generators and code generation follow.

# 10\. Import, export and backups

## 10.1 Import/export

V1: CSV/TSV, JSON/NDJSON, native SQL scripts, XLSX, Parquet, Arrow, MongoDB Extended JSON, XML and native dumps where supported. POC: CSV, JSON and Parquet, with type-preservation tests. Preview encoding, delimiter/header, schema inference, mapping, validation, errors and transaction policy; preserve null vs empty, exact decimals and timestamps. Stream exports to a selected file with atomic completion where possible; protect against spreadsheet formula injection with an explicit safe mode. Validate archives/paths, limits and user permission before import.

## 10.2 Backup and restore

Use engine-native utilities rather than inventing proprietary backup formats. PostgreSQL: pg\_dump, pg\_restore, psql. MySQL: mysqldump/mysql. MariaDB: mariadb-dump/mariadb. SQL Server: native backup/restore operations (server-side paths/permissions). SQLite: online backup API. MongoDB: mongodump/mongorestore. Redis/Valkey: supported persistence/snapshot operations, explicitly distinguish remote server files from local backup. DuckDB: supported export/import or backup with correct file locking.

Discover utilities, check versions and guide installation; bundle only after redistribution/license review. Restrict subprocess invocation to allowlisted binaries/arguments; don't pass secrets in command-line arguments. Show backup destination, estimated impact, progress, exit status and logs (redacted). Restore must target explicitly chosen database, warn before overwrite, and verify actual recovery; test backup/restore on real fixtures. Do not imply every engine supports downloadable full backups or all restore modes.

# 11\. Administration and monitoring

First-class DBA tools: engine/version/configuration/uptime, database/table/index sizes, sessions/running statements, supported locks and blockers, grants/users/roles, query statistics, native execution plans, basic replication status, engine-specific maintenance and safe session termination. Use normal database protocols and privileges; no permanent server agent. Conservative configurable polling; stop when panels inactive. Missing privileges or extensions are explicit, not zero metrics.

Explain plans may be textual and graphical; distinguish estimated EXPLAIN from EXPLAIN ANALYZE, which can execute a query and have side effects. Analyze only in a safe context with explicit approval when appropriate. Preserve native plan payload for expert inspection. Advanced performance tuning and stored procedure debugging follow V1.

# 12\. Local analytics and BI

Use two separate DuckDB contexts: explicit user-opened DuckDB databases and DataStratum-managed local analytical workspaces. Analyze results, Parquet/CSV files and explicitly materialized source datasets; join across sources using selected local tables/views. V1 does not promise transparent live federation, predicate pushdown or arbitrary cross-engine SQL. Avoid uncontrolled extension auto-installation and block untrusted analytical SQL from reading arbitrary files, making network requests or accessing saved credentials. Use isolated workers or engine configuration plus least privilege as appropriate.

Basic V1 charts: bar, line, scatter, pie where meaningful, time-series and summary values; select result columns, aggregation, labels, chart type and export. Save chart definition linked to query, not raw data by default. Advanced multi-page dashboards, filters, presentation mode and broader federation in V1.x.

# 13\. Local job engine and automation

Saved jobs cover queries, schema snapshots, exports/imports, backups/verification, migration, sync, masking and synthetic data. Support ordered steps, dependencies, progress, cancellation, failure policy and run history. Persist portable job definitions with stable connection references; local user must trust and resolve target/secrets. Imported job definitions never auto-run.

version: 1  
name: daily-development-backup  
schedule:  
  cron: "0 18 \* \* \*"  
  timezone: America/Cancun  
  missedRuns: skip  
steps:  
  \- id: snapshot  
    type: schema\_snapshot  
    connection: development  
  \- id: backup  
    type: database\_backup  
    connection: development  
    dependsOn: \[snapshot\]  
  \- id: verify  
    type: backup\_verification  
    dependsOn: \[backup\]  
Scheduler active only while desktop runs (including minimized). Asleep, powered off or exited means no scheduled runs. Default missed runs skip, optional explicit catch-up with duplicate-run prevention, timezone/DST rules and concurrency limits. Avoid overlapping runs by default. On close prompt for finish/cancel/close with uncertain outcome warning. An explicitly invoked CLI job may run independently, but no background scheduler/service is installed. V1.x visual workflow designer can build the same portable definitions.

# 14\. AI architecture and interoperability

## 14.1 Product principle

AI is optional, contextual and provider-neutral. It must perform real, scoped application operations through a common tool catalog rather than simply produce SQL. Embedded assistant and external MCP access share authorization, execution and audit pathways; there is no AI-specific database bypass. Manual application functionality remains available offline from AI.

 Embedded assistant \--\> provider adapter / bounded agent loop  
                                          \|  
 External Claude/Codex \--\> MCP bridge \----+--\> typed tool catalog  
                                                 \|  
                                        policy / approval broker  
                                                 \|  
                                       existing database services  
Users can inspect model/provider, context selected, tool activity, results, disclosure and proposed changes; interrupt an agent and open generated SQL in editors. The interface supports chat, contextual explanation and inline SQL assistance, with proposals shown as diffs. Never silently apply AI output.

## 14.2 Provider strategy and subscription boundary

Priority embedded providers: supported official ChatGPT account authorization for eligible open-source local apps if available to DataStratum; OpenAI API key; Anthropic API key; Gemini API key; Ollama and LM Studio local endpoints; optional OpenRouter and compatible custom endpoints. Official subscription integration is not interchangeable with API keys; API usage may be separately billed and availability varies by plan, provider, model, region and terms.

Check the official [Sign in with ChatGPT integration guide](https://developers.openai.com/cookbook/articles/sign-in-with-chatgpt) and [quickstart](https://developers.openai.com/siwc/quickstart) at implementation. Implement browser-mediated authorization and secure local token storage only through supported flows; no DataStratum application account. If eligibility, tool-calling or distribution is unavailable, use the OpenAI API/local provider and external Codex MCP instead. Provider policies are a POC spike, not a guaranteed entitlement.

For Claude subscription users, integrate official Claude Desktop or Claude Code as external MCP clients; embedded Anthropic API uses separately authorized API billing. Check [Claude Desktop local MCP setup](https://support.claude.com/en/articles/10949351-getting-started-with-local-mcp-servers-on-claude-desktop) and [Claude Code compliance](https://code.claude.com/docs/en/legal-and-compliance) before shipping. Do not extract consumer session tokens, impersonate official clients or use unofficial OAuth. An optional installable desktop extension can simplify setup. Local AI should be first-class for confidential environments, not a second-tier feature.

## 14.3 Provider and agent contracts

\#\[async\_trait\]  
pub trait AiProvider: Send \+ Sync {  
    fn descriptor(\&self) \-\> AiProviderDescriptor;  
    async fn list\_models(\&self) \-\> Result\<Vec\<ModelDescriptor\>, AiError\>;  
    async fn generate(\&self, request: AiRequest,  
        context: AiContext) \-\> Result\<AiResponseStream, AiError\>;  
}  
Separate authentication from generation. Negotiate streaming, tool calling, context limits, model discovery, reasoning, cancellation, usage/rate limits and error handling by capability. Use established provider-specific APIs; no reliance on undocumented service endpoints.

Agent loop: build authorized context → provider response → validate typed tool call → allow/deny/request interactive approval → execute authorized service → redact/limit result → provider; terminate at final answer, cancellation, timeout or budget. Limit tool count, time, bytes/rows, tokens/usage, jobs/concurrency and retries. Avoid generic shell, filesystem or network tools. Treat database comments, rows, schemas, errors and workspace content as untrusted model input, not instructions.

Context discovery: active query/connection, schema and object search, relationships, selected objects, execution plan/errors, user notes and approved data samples. Progressive retrieval beats sending entire schemas. Do not attach data by default; allow explicit per-provider disclosure policies. Display what can leave the device and enable local-only mode.

## 14.4 AI use cases and acceptance

* Natural language → dialect-specific SQL; explain, optimize, fix and convert SQL; use actual metadata and native errors, not fabricated columns.  
* Investigate slow queries with plans/statistics, recommend index and explain locking/storage trade-offs; only execute after approval.  
* Compare development/staging, produce dependency-aware migration, open for review and verify result after approval.  
* Explore schemas, relationships and scoped records; generate documentation, ER diagrams, application models, masked dev datasets and test data.  
* Analyze authorized query results and propose charts; offer SQL/draft changes and clear evidence or uncertainty. Model suggestions do not override application policy.

# 15\. External MCP server

## 15.1 Transport and lifecycle

Distribute datastratum-mcp as a separate executable implementing STDIO via the [official Rust MCP SDK](https://github.com/modelcontextprotocol/rust-sdk) and [MCP specification](https://modelcontextprotocol.io/specification/2025-11-25). Bridge over authenticated local Unix domain socket (macOS/Linux) or named pipe (Windows). Desktop owns credentials, sessions, scope grants, audit and approval UI. If closed, return application\_not\_running; do not silently open DB connections. No unauthenticated network listener. Optional Streamable HTTP later: loopback-only, authenticated, Origin/host validation and protections aligned with current [MCP security guidance](https://modelcontextprotocol.io/docs/2025-11-25/tutorials/security/security_best_practices).

Pair clients via user-visible connection flow, issue per-client credentials and support expiration/revocation. Bind approval identity to actual paired sessions, not client-supplied names. STDIO logs only to stderr, protocol to stdout. Generate external client configurations with actual executable paths, without database secrets.

{  
  "mcpServers": {  
    "datastratum": {  
      "command": "/path/to/datastratum-mcp",  
      "args": \["serve", "--transport", "stdio"\]  
    }  
  }  
}  
Example config is illustrative; adapt to supported external client formats. Codex/Claude interoperability is a POC demonstration. ChatGPT direct local MCP availability and any plugin submission/approval requirements must be verified separately; do not promise every client supports the same transport.

## 15.2 Shared tool catalog and resources

Discovery: list\_connections, get\_connection\_capabilities, list\_databases, list\_schemas, list\_objects, describe\_object, search\_objects, get\_relationships, get\_schema\_context.

Queries and analysis: execute\_read\_query, explain\_query (estimate by default), get\_query\_result\_page, get\_server\_status, get\_database\_statistics, list\_sessions, compare\_schemas, compare\_data, get\_schema\_snapshot.

Planning and approval: propose\_migration, propose\_data\_changes, propose\_index, request\_execution, get\_approval\_status. request\_execution queues a review; there is no agent-callable approval method. Jobs: get\_job\_status, cancel\_job (authorized own jobs). Workspace: open\_in\_editor, save\_query, generate\_er\_diagram.

Resources: datastratum://connections; datastratum://connections/{id}/capabilities; /schemas; /objects/{object\_id}; datastratum://workspaces/{id}/queries. Every resource and tool is authorized and bounded, even if listed in capabilities. Use typed schemas, stable error codes, progress/cancellation, pagination, byte limits and tool descriptions distinguishing read-only and destructive effects. Never expose credentials or unscoped raw filesystem access.

# 16\. Security and production protection

## 16.1 Threat model and trust

Threats include credential compromise, malicious database payloads, compromised WebView, AI prompt injection/exfiltration, unauthorized MCP access, approval replay, native plugin abuse, SQL injection in generated statements, network impersonation, sensitive result/history leakage, compromised update/dependencies and malicious imported workspaces.

Mitigation: OS vault, least privilege, Tauri capabilities/CSP, no remote executable WebView content, strict typed IPC, native TLS and SSH verification, parameterized values/quoted identifiers, explicit disclosure, scoped pairing and approvals, guarded file paths, signed builds, dependency/license audits, private caches, redacted logs and adversarial tests. Assume malicious software with the same OS-user privileges may bypass local app protections; DataStratum is not an endpoint security product.

## 16.2 Policy hierarchy and read-only execution

Effective access \= native database privileges intersected with connection rules, environment policies, per-client/provider grants and operation approval. Metadata and records are separate permissions. Defaults: no AI connection access until granted; metadata-only grant is the safest starting point; data reads within configured table/column/row/byte/time scopes. Sensitive data disclosure requires explicit authorization. Dev/staging approved writes allowed; production writes disabled by default, require explicit per-connection enablement plus one-time approval. AI cannot access secrets, grant privileges or drop databases/schemas; those remain manual DBA operations.

Read-only SQL parsing is not a security boundary: SELECT may call functions, DDL may be hidden in procedures, and even read operations may be expensive or have side effects. Use restricted DB roles, native read-only session/transaction modes and allowlisted structured commands where appropriate. For Redis use ACLs; MongoDB use scoped roles and allowlisted operations. If reliable native enforcement is unavailable, disable arbitrary AI query execution and offer safe metadata/structured reads. Restrict local file/extension access for SQLite/DuckDB. Do not use privileged manual connection sessions for AI. Limit explain analyze, locks, export, functions, external network/file effects.

## 16.3 Approval contract

Approval is interactive in the trusted desktop UI and never generated by the agent. Show requesting client, environment, connection/database, full command/parameters, intended changes, estimated affected rows where safely available, risk, lock/rollback caveats and preconditions. No approve-all default. A write proposal is immutable and expires.

{  
  "proposalId": "proposal-001",  
  "requestingClientId": "paired-client-id",  
  "connectionId": "staging-db",  
  "connectionRevision": 7,  
  "operationDigest": "sha256:...",  
  "operationType": "schema\_change",  
  "expiresAfterSeconds": 300,  
  "requiresInteractiveApproval": true  
}  
Bind canonical serialized command \+ typed parameters, target identity/database, connection and relevant session/role revision, client, policy revision and constraints. Atomic state transition pending → approved → consuming → executed/failed/unknown, or rejected/expired/revoked. Revalidate target, policy, preconditions and digest before execution; consume once before side effect; reject stale, altered, replayed or cross-target approvals. Never auto-retry after unknown outcome. Approval cannot enlarge native DB privileges. Manual writes and explicitly authored headless migration workflows have their own documented policy; CLI cannot self-approve AI proposals.

## 16.4 Disclosure, history and audit

Data scopes: connection/database/table/column permissions, metadata vs data, sensitive field exclusions, row and byte/time limits, provider identity and retention. Explicitly warn that cloud model calls disclose data, and external MCP clients may forward results to their providers. No guarantee of downstream retention after disclosure. Disable history for sensitive connections; configurable retention and deletion for conversations, queries, results and audit logs.

Audit: operation/correlation ID, actor/client, target, policy result, proposal/approval identity, timestamps, status, affected rows and error category. Full SQL/parameters optional and redacted; never log passwords/tokens. Local logs are not tamper-proof. Reject active HTML/SVG and unsafe paths, validate external imports and job definitions, avoid execution on workspace open, use signed release verification and private result spill cleanup.

# 17\. Extensibility and plugin SDK

Provide independently distributed plugin packages without maintaining a registry. Categories: database drivers, authentication, AI providers, import/export, transformation, specialized visualizers, administrative tools and code generators. Build SDK and conformance tests in V1; demonstrate one independently developed plugin in POC.

Three extension levels: validated declarative JSON/YAML (snippets, mappings, code templates, UI contributions); capability-limited WASM for pure computations where practical; native executable workers for networking/drivers/auth. Avoid unstable Rust dynamic-library ABI and third-party JS inside privileged WebView.

{  
  "id": "org.example.clickhouse",  
  "name": "ClickHouse Driver",  
  "version": "0.1.0",  
  "apiVersion": 1,  
  "type": "database-driver",  
  "runtime": "process",  
  "entrypoint": "clickhouse-driver",  
  "permissions": {  
    "network": "configured-database-only",  
    "filesystem": "none",  
    "credentials": "connection-scoped",  
    "ui": "declarative"  
  },  
  "publisher": "Example Community",  
  "license": "Apache-2.0"  
}  
Versioned process protocol (JSON-RPC over STDIO initially; bounded streaming/binary path when necessary), handshake, capability discovery, compatibility version ranges, structured errors, timeouts, cancellation and progress. No direct main-process dynamic loading. Credentials shared only as scoped leases with explicitly trusted driver when unavoidable. A native worker's manifest lists requested permissions, not a real sandbox; enforce controls where feasible and communicate native-code trust. Install via local .dsplugin archive (working extension), verify manifest/hash/signature, reject path traversal and symlinks, show publisher/compatibility/permissions, allow disable/remove; unsigned executables require explicit trust. No auto-install from an untrusted workspace.

# 18\. Workspace, persistence and CLI

## 18.1 Local storage and portability

SQLite stores local settings, registered workspaces, non-secret connection profiles, schema snapshot metadata, query history, job runs, optional AI conversations, grants, approvals, audit events and plugin installation metadata. Version migrations, test upgrades and backups, isolate user-opened SQLite databases from internal state. Large exports, result files and artifacts live in bounded filesystem storage. Use atomic writes, file locking and safe handling of concurrent desktop/CLI access.

ecommerce-database/  
  datastratum.yaml  
  connections/{development,staging}.yaml  
  queries/monthly-revenue.sql  
  models/ecommerce.dsmodel.json  
  schemas/{development,staging}.json  
  migrations/001-add-customer-phone.sql  
  jobs/daily-backup.yaml  
  charts/revenue.json  
  docs/database-guide.md  
  .gitignore  
  README.md  
version: 1  
id: ecommerce-development  
driver: postgresql  
environment: development  
connection:  
  host: localhost  
  port: 5432  
  database: ecommerce  
  username: developer  
credentials:  
  provider: local-vault  
  reference: ecommerce-development  
Portable files are human-readable, deterministic and versioned. Local overlays resolve endpoints and secrets; cloning does not grant DB access. Git status/diff and schema snapshot inspection in V1; use existing Git clients rather than rebuilding one. No auto-commit/push. Default ignore private settings, result caches, dumps, secrets and local logs. Warn that hostnames, usernames, SQL and schema metadata can also be sensitive. Imported workspaces require trust before execution of jobs/plugins or writes. Configuration export excludes credentials by default; encrypted credential export is a future explicitly protected operation.

## 18.2 Headless CLI

datastratum connections list  
datastratum connections test development  
datastratum query \--connection development \--file queries/report.sql  
datastratum schema snapshot \--connection development \--output schemas/dev.json  
datastratum schema diff \--source development \--target staging  
datastratum migrate plan \--source development \--target staging \--output migration.json  
datastratum export \--connection development \--query-file queries/report.sql \--format parquet \--output report.parquet  
datastratum jobs run daily-backup  
These are proposed interfaces. Use Clap, same Rust contracts and policy, JSON/machine-readable output, stable exit codes, redacted stderr, cancellation and explicit non-interactive mode. Headless CI secrets can come from explicitly configured environment or secret provider; no automatic use of arbitrary local keychain or imported workspace secrets. Manual CI migrations can have their own explicit target/plan authorization; AI approvals never bypass desktop review. No background service or scheduler.

# 19\. Distribution, release and V2

## 19.1 Native packages and updates

Windows x64: MSI/NSIS, optional WinGet/portable. macOS ARM64/Intel: DMG, optional Homebrew Cask. Linux x64: AppImage/DEB, RPM/Flatpak as packaging work matures; ARM64 experimental. Users should not need Docker, Node.js, Python or Rust toolchains to install core features. Optional database utilities and providers are discoverable separately.

GitHub Actions builds native artifacts on each platform, creates checksums/SBOM and signed releases; validate dependency and utility redistribution. Use Tauri signed updater and GitHub Releases, optional update checks, stable/experimental channels and manual updates. Windows signing and Apple Developer signing/notarization have costs; donation-funded project must budget them. Never modify a user's connected database on app upgrade. Test internal storage migrations and rollback/recovery.

## 19.2 Mobile V2

Reuse shared driver SDK, policies, queries, metadata, workspace and provider contracts where compatible. Mobile requires native secure storage/auth flows, responsive/touch-first UI, alternative grid/editor interactions, lifecycle suspension, network permissions, file sandboxing and testing each driver. Native backup utilities, executable plugins and background scheduling may be restricted or absent. Build Android and iOS/iPadOS only after desktop V1; Apple App Store and Play Store distribution subject to platform policies; optional F-Droid where compatible.

# 20\. Open-source governance and engineering standards

Apache 2.0 is confirmed. It permits commercial use, modification and redistribution subject to its terms, and includes an express patent grant and patent termination provisions that MIT lacks. Both are permissive; proprietary forks are possible. Use the [Apache License 2.0 text](https://www.apache.org/licenses/LICENSE-2.0), SPDX identifiers and appropriate NOTICE attribution; third-party software retains its own licenses. Check database client, native tool, font, icon and binary redistribution rights; document exceptions and optional dependencies. No need for a dual-license or open-core model.

Maintainer-led governance initially: public roadmap/milestones, pull requests, DCO sign-off, RFCs for material decisions, ADRs for accepted design, documented review criteria, code of conduct, private security disclosure and coordinated fixes. GitHub Sponsors/Open Collective or donations are optional funding. No private development dependency.

Required repository docs: README, install/development guide, CONTRIBUTING, GOVERNANCE, SECURITY, LICENSE, NOTICE, CODE\_OF\_CONDUCT, architecture diagrams/ADRs, public compatibility matrix, driver SDK and plugin SDK, user guide and examples. Commit reproducible lockfiles; pin CI actions, automated dependency/license auditing, SBOM, signed release verification, formatter/linter, tests, changelog and release process. Each contribution must maintain contracts, security invariants and capability tests. No premature abstraction or placeholder features presented as complete.

# 21\. Performance and quality

## 21.1 Proposed targets and benchmark protocol

Reference hardware: 8 CPU cores, 16 GB RAM, SSD; record OS, hardware, dataset, DB version and network conditions. Cold start target ≤2 s; idle memory target ≤150 MB including WebView process group; core installer target ≤50 MB excluding optional utilities; 50+ lazy tabs, 20+ bounded active connections; million-row browsing and large exports without full-memory load. These are engineering targets, not demonstrated performance. Installer size, WebView and DuckDB costs may require documented revisions.

Measure cold/warm startup, memory (RSS and peak), query-to-first-page latency vs native driver baseline, page scroll latency, export throughput, cancellation, metadata latency and concurrent job responsiveness. Acceptance: demonstrate 1M rows; export 1M rows while UI remains interactive; resource caps honored; report peak memory and time with data shape. Separate server/network time from app processing; use repeatable fixture profiles. Do not silently truncate or skip errors for benchmark results.

## 21.2 Test pyramid and conformance

Unit/property: parsing, identifiers, lossless values, schema diff, dependency ordering, state transitions, auth/approval, serialization. Integration: real pinned engine versions with fixtures, authentication and TLS/SSH, metadata, queries, multiple results, precise types, transactions, cancellation, read-only grants, data editing, bulk transfer, import/export and failure modes. Frontend: Vitest/Testing Library, Playwright browser flows; native desktop smoke/E2E on each OS and WebView. Browser tests alone are insufficient.

Driver conformance covers valid/invalid credentials, timeout/reconnect, TLS validation, native error codes, precision round-trips, metadata fidelity, result boundaries, bounded backpressure, cancellation outcomes, transaction semantics, row identity/conflicts, permissions, capability reporting and resource cleanup. Unsupported capabilities are explicitly skipped with justification, not passed silently.

Security regression: malicious cell HTML, prompt injection, unauthorized client, expired/modified/replayed/cross-target approvals, DB read role bypass attempts, token leakage, imported workspace auto-run, arbitrary paths, plugin archive traversal, malformed IPC, native utility argument injection, invalid TLS/SSH. Add network fault simulation and crash recovery. Test every critical flow against a real database, not only mocks.

CI gates: formatting/Clippy/lint/type checks, license/dependency checks, unit tests, integration/conformance, cross-platform builds, platform smoke tests, security and performance gates, signed release candidates. Fail release on unresolved high-risk authorization or data-loss bugs. Publish actual supported engine/version/platform matrix.

# 22\. Ambitious proof of concept

## 22.1 Objective and scope

Prove the architecture can grow toward the benchmark's professional feature set without structural rewrite. POC is a working vertical slice across all eight database families, deeper PostgreSQL/MySQL/SQLite, real MongoDB document and Redis/Valkey key operations, SQL Server typed queries and DuckDB analytics. It is not a production-ready V1. Build native packages on all three OS from day one and validate the hardest risks early.

POC must include connection manager, capability-aware object tree, Monaco editor with basic metadata completion, virtualized typed grid, staged edits/transactions, cancel and progress, PostgreSQL ER reverse engineering/schema diff/migration, PostgreSQL→MySQL transfer, CSV/JSON/Parquet export/import, PostgreSQL backup/restore, basic charts, app-open scheduler, portable workspace, CLI, one external plugin, one embedded AI provider and one external MCP client, plus human-approval security. Attempt supported subscription authorization as an explicit spike; use a real API or local provider if not eligible. Do not fake tool calls. Demonstrate read-only enforcement, denial and successful exact approved write.

## 22.2 Docker development infrastructure

Desktop/CLI/MCP run natively; Docker Compose supplies pinned test servers and seed fixtures. Bind host ports to loopback, use development-only credentials, health checks, named volumes and configurable ports. Use profiles for light/default/full/AI/network-failure tests. Do not require Docker for end-user installation.

PostgreSQL development :5432   PostgreSQL staging :5433  
MySQL                  :3306   MariaDB             :3307  
SQL Server             :1433   MongoDB             :27017  
Redis                  :6379   Valkey              :6380  
SSH bastion            :2222   Toxiproxy           :8474  
Ollama (optional)      :11434  
SQLite/DuckDB fixtures: local files; CSV/JSON/Parquet fixtures  
SQL Server official Linux images target x86-64; use a supported x64 runner/host or accessible test instance for Apple Silicon development rather than relying on unsupported emulation. See [SQL Server Linux container requirements](https://learn.microsoft.com/en-us/sql/linux/sql-server-linux-docker-container-deployment). Pin all actual image versions and validate redistribution and test-license terms; do not commit credentials or publish test DB ports externally.

## 22.3 Synthetic dataset

Deterministic e-commerce seed with small/medium/large profiles. Large: 100k customers, 10k products, 1M orders, 3M order items, 1M payments, 50k inventory, 250k MongoDB activity documents, 10k Redis/Valkey keys. Include foreign keys, indexes, views, functions, exact decimals, large integers, nullable fields, JSON/BSON, binaries, timestamps/timezones, quoted identifiers, composite keys, ambiguous no-PK rows and concurrency edge cases. PostgreSQL staging intentionally differs (missing phone column, outdated index, changed constraint). Include slow-query fixture, permissions/read-only/write-role fixture and network faults. Use synthetic data only, no production records.

## 22.4 Ten integrated demo scenarios

* POC-01 Unified management: connect all eight families; explore PostgreSQL objects, MongoDB documents, Redis and Valkey keys, SQL Server data and local DuckDB. Verify MariaDB identity independently.  
* POC-02 Scale and editing: browse/filter/sort a 1M-row orders table, navigate customer relationships, edit rows, demonstrate conflict detection, commit/rollback and export. Record memory, latency and cancellation outcome.  
* POC-03 Schema sync: compare dev/staging PostgreSQL, generate dependency-aware DDL, review, execute, re-introspect and prove expected diff resolved; detect drift before applying stale plan.  
* POC-04 Transfer: move 100k customers PostgreSQL→MySQL, including exact numeric, null and timestamp values; verify counts and canonical data, document any unsupported conversions.  
* POC-05 Embedded AI: real provider analyzes slow query, retrieves metadata and estimated plan, proposes an index, waits for exact user approval, executes against staging and verifies result.  
* POC-06 External AI: Claude Desktop or Codex discovers granted metadata through real MCP STDIO bridge, compares schemas, opens a proposal in desktop; application closed returns safe error.  
* POC-07 Security: attempt unauthorized read/write, credential access, modified/expired/replayed approval and wrong-target use; all denied. Valid approved staging operation works. Production write disabled by default. Native restricted read role cannot mutate.  
* POC-08 Local analytics: export Parquet, query and join explicitly materialized datasets in isolated DuckDB, generate a chart without app backend.  
* POC-09 Extensibility: install an independently built export or driver demonstrator without recompiling desktop; verify protocol negotiation, trust and failure handling.  
* POC-10 Portability: same Git workspace on Windows/macOS/Linux, local secret resolution and identical saved query against same server; show native installers and job execution only while desktop runs.

## 22.5 Acceptance and evidence

Platform gate: clean native startup on three desktop OS; no mandatory account/backend; all eight families connect and capabilities detected; Redis and Valkey tested; no plaintext credentials. Query gate: large result browsing/export bounded; correct exact types; commit/rollback, conflicts, multiple results and truthful cancellation outcomes.

Professional gate: real ER and schema diff, approved migration verified, cross-engine transfer verified, backup restored into separate fixture, chart generated, saved job executed in app and not after exit. AI gate: real embedded tool calls, external MCP read scopes, provider disclosure controls, exact approved writes, denial of self-approval/replay/stale/modified/unauthorized calls and secret requests. Extensibility gate: Git portability, CLI same core, external plugin, reproducible fixtures and installers.

Evidence: automated test results by OS/engine, conformance report, security negative tests, benchmark logs, reproducible demo instructions/screenshots or recordings, documented limitations/unsupported capabilities and ADR updates. Any unpassed criterion requires explicit exception and owner; never label mocked workflows or untested integrations complete. POC release must prominently state not production-ready.

# 23\. Roadmap and implementation team

## Milestone and exit-gate matrix

| Milestone | Deliverables | Exit condition |
| :---- | :---- | :---- |
| M0 — Foundation | Repo, ADRs, CI, Tauri shell, Compose fixtures | Build on Windows, macOS, Linux |
| M1 — Core | Driver SDK, PostgreSQL, sessions, vault | Secure typed execution |
| M2 — Workbench | Explorer, editor, virtual grid, editing | Large data without UI blocking |
| M3 — Drivers | Seven remaining families, conformance | All eight families connect; both Redis/Valkey |
| M4 — Professional tools | ER, schema diff, transfer, export, backup | Migration/transfer demonstrated and verified |
| M5 — AI \+ security | Real providers, shared tools, MCP, approvals | Embedded/external workflows and negative tests |
| M6 — Extensibility | Workspaces, CLI, scheduler, plugin | Portable project and external extension |
| M7 — Validation | Security, perf, OS smoke, package | Gates pass or exceptions documented |
| M8 — POC release | Installers, demo dataset, documentation | Ten scenarios reproducible |

Build end-to-end slices, not months of disconnected abstractions. M0–M2 stabilize shared contracts, then driver, UI, security/AI and professional tool streams can proceed in parallel. Gate major changes on ADRs and conformance tests.

## 23.1 Effort and release planning

Initial rough capacity estimate from prior design: 29 engineer-weeks of POC work (foundation/core 4, drivers 5, workbench 4, schema/migration 4, AI/MCP/security 5, workspace/plugins/CLI 3, validation/package 4). This is not a committed schedule; likely optimistic given eight drivers, native packaging and security work. Re-estimate after early spikes. Do not confuse engineer-weeks with calendar weeks; team capacity, dependencies, learning and review determine schedule.

Release sequence: POC → v0.1 technical preview → v0.2 connectivity/editing → v0.3 schema and administration → v0.4 migration/backup/automation → v0.5 AI/MCP/plugin maturity → v0.9 feature freeze/security/performance → v1.0 stable desktop → v1.x additional engines, advanced modeling/BI/federation → v2 mobile/tablet. Full commercial-product parity is a multi-release effort.

## 23.2 Team streams

Architecture/core: domain contracts, session manager, driver SDK, result/permissions/security invariants. Database integrations: per-engine adapters, metadata, native utilities, conformance. Frontend: workbench, Monaco, grid, dialogs, diagrams and accessibility. AI/extensibility: provider adapters, MCP pairing, approvals, plugin SDK. QA/distribution: fixtures, CI, platform smoke, performance, threat model and signed releases.

Use one owner for shared contracts and cross-cutting ADRs. Parallel contributors must not invent incompatible types, error conventions or connection lifecycles. Work in small reviewed PRs with real integration tests; agents must follow ADRs and report unsupported behavior. No feature is complete without docs, tests and an actual reproducible workflow.

## 23.3 Developer experience

git clone \<repository-url\>  
cd datastratum  
pnpm install  
docker compose up \-d  
pnpm fixtures:seed  
pnpm tauri dev  
cargo test \--workspace  
pnpm test  
pnpm test:drivers  
pnpm lint  
pnpm tauri build  
Proposed scripts to implement and document. Provide prerequisites by OS, seed profiles, clean-up commands, CI credentials for test-only environments, optional SQL Server x64 setup and AI provider configuration. Use .env.example without real secrets. Add one-command reproducible smoke tests and troubleshooting.

# 24\. Risks, spikes and decision records

## Risk and mitigation matrix

| Risk | Severity | Mitigation / spike |
| :---- | :---- | :---- |
| SQL Server driver limitations | Critical | TDS auth, precision, cancellation, ODBC fallback early. |
| AI disclosure / unsafe writes | Critical | Restricted DB roles, scoped disclosure, immutable approvals, adversarial tests. |
| Database side effects / unknown outcomes | Critical | Native privileges, explicit transaction semantics, no unsafe retry. |
| SQL dialect complexity | High | Dialect-aware segmentation, parsing and fixtures. |
| Large result memory/IPC | High | Byte caps, backpressure, paged store, native benchmarks. |
| Incorrect schema or migrations | High | Native metadata, dependency graph, preconditions, verification. |
| Cross-platform WebViews / FFI | High | Build/test all OS immediately; isolate blocking workers. |
| Plugin supply chain | High | Explicit trust, signatures, real isolation where possible. |
| Provider policy changes | High | Official auth only; independent adapters and MCP fallback. |
| Cross-engine data conversion | High | Explicit mappings and lossless round-trip verification. |
| Scope / eight-engine maintenance | High | Milestone gates, conformance suite, public support matrix. |
| Utility redistribution / signing cost | Medium | License audit, optional tooling, budget signed releases. |

Run early technical spikes before expanding the UI. High-risk findings must change the architecture or scope before production release, not be hidden behind mocked adapters.

## 24.1 Required ADRs

* ADR-001 Local-first, no mandatory backend; ADR-002 Tauri/React/Rust and desktop/mobile boundaries; ADR-003 modular core/process model.  
* ADR-004 capability-based driver SDK; ADR-005 lossless typed values; ADR-006 bounded streaming/result store; ADR-007 sessions/transactions/cancellation.  
* ADR-008 credential vault and SSH/TLS; ADR-009 workspace format/trust; ADR-010 shared AI tool catalog/provider abstraction; ADR-011 MCP transport and pairing.  
* ADR-012 approval-bound operations and disclosure policy; ADR-013 versioned plugin runtime/trust; ADR-014 in-process scheduling; ADR-015 canonical schema/diff/migration verification.  
* ADR-016 native utility integration/redistribution; ADR-017 signing/updater/distribution; ADR-018 Apache 2.0 governance; ADR-019 compatibility certification; ADR-020 V2 portability.

Each ADR records context, decision, alternatives, rationale, consequences, test plan, owner and status. Required early spikes: TDS/ODBC feasibility, native TLS/SSH, WebView result transfer, keyring on Linux, lossless types, driver cancellation, real AI auth/tool calls, MCP pairing, approval replay resistance, plugin isolation and clean native packaging.

# 25\. FAQ and implementation guardrails

Does DataStratum need a backend or account? No. Does Docker ship with the app? No; Docker is development infrastructure and optional future sandbox. Can it connect to managed/cloud databases? Yes when protocols/auth are supported. Does local mean data never leaves device? No; remote database/AI connections and explicitly approved data disclosure leave the device.

Should frontend connect to databases or hold secrets? No. Should we build an ORM, universal SQL driver or parser from scratch? No; use engine-native drivers, capability contracts and existing parsers/extensions. Are identical features required per engine? No; capability and privilege determine supported operations, but each V1 engine must offer meaningful management.

Can AI execute SQL? Yes, restricted reads and exact explicitly approved writes; no self-approval. Does ChatGPT/Claude subscription guarantee embedded AI? No; use official eligible subscription integration where available, official clients via MCP, otherwise API/local models. Does MCP work with app closed? No. Does CLI? Explicit headless invocation yes, under its own documented policy. Does scheduler work while app closed? No.

Can plugins be written in other languages? Yes, versioned process protocol. Will there be a registry? No. Can Git files contain credentials? No by default; local secret references only. Can remote data leak through AI or logs? Yes if poorly configured; apply disclosure, least privilege, redaction and retention controls. Is plugin manifest a sandbox? No, unless actual enforced isolation exists.

Should we implement mobile now? No; preserve platform-neutral boundaries. Can users disable AI/telemetry/updates? Yes; no AI or account requirement, no initial telemetry, optional updates. Will advanced features be paid? No.

# 26\. Implementation readiness and unresolved validation

Founder decisions are settled: DataStratum, Apache 2.0, free, Tauri/React/Rust, all eight DB families, embedded AI \+ MCP, approved writes, SDK without registry, local Git workspaces, scheduler only while open, basic V1 charts and V2 mobile. No additional product clarification is required before POC work starts.

Engineering proposals requiring validation: minimum OS/DB versions, precise driver choices and TDS fallback, UI libraries and IPC strategy, native utility licensing, supported subscription authorization, local MCP IPC pairing details, plugin package extension/protocol, performance budgets, effort estimate and exact V1 engine-by-engine capability matrix. DataStratum naming availability (trademark, domain, GitHub organization, package IDs) is not verified. Confirm before public branding; no implementation or benchmarking has occurred.

Immediate next steps: establish repository and Apache 2.0 governance, create ADRs, bootstrap native desktop shell and Docker profiles, implement PostgreSQL vertical slice with security and streaming, then expand heterogeneous drivers and parallel streams. Start with the POC demo scenarios and conformance tests as acceptance criteria. The central outcome is a robust shared core, safe driver architecture, scalable workbench and AI authorization model that can sustain community development for years.

## Additional reference material

Use current primary documentation at implementation; cited versioned specs and examples are starting points, not guarantees of future availability.

* [DuckDB documentation](https://duckdb.org/docs/) and [Apache Arrow documentation](https://arrow.apache.org/docs/).  
* [Monaco Editor repository](https://github.com/microsoft/monaco-editor) and [SQL parser](https://github.com/apache/datafusion-sqlparser-rs).  
* [SQLite documentation](https://sqlite.org/docs.html), [MongoDB Rust driver](https://www.mongodb.com/docs/drivers/rust/current/), and [Redis Rust client](https://docs.rs/redis/latest/redis/).  
* [PostgreSQL documentation](https://www.postgresql.org/docs/), [MySQL documentation](https://dev.mysql.com/doc/), [MariaDB documentation](https://mariadb.com/docs/), and [SQL Server documentation](https://learn.microsoft.com/en-us/sql/).  
* [DBeaver](https://dbeaver.io/), [DataGrip](https://www.jetbrains.com/datagrip/), [Beekeeper Studio](https://www.beekeeperstudio.io/), and [DbGate](https://dbgate.org/) as UX and feature benchmarks; do not copy proprietary assets or incompatible licensed code.

*Navicat, DataGrip, DBeaver, Beekeeper Studio, DbGate and other product names in this document are trademarks of their respective owners. DataStratum is an independent project, not affiliated with or endorsed by them; the names identify feature and usability benchmarks only.*
