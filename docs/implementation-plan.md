# DataStratum implementation plan

**Accepted for implementation · 25 November 2026**

Deliver a working, Apache-2.0 desktop database workbench for developers and DBAs on Windows, macOS and Linux. The first usable workflow is to connect securely to PostgreSQL, explore a schema, execute SQL and inspect exact values. The POC finishes when another contributor can install DataStratum and reproduce the ten integrated scenarios, with evidence for the additional capabilities promised in the foundation.

Navicat is a reference for eventual feature coverage. DataStratum gets its own interaction design. The Tauri 2 desktop app hosts a React/TypeScript interface that issues typed commands. The platform-independent Rust core owns database sessions and connects directly to the databases the user selects. Core workflows work with AI disabled and without a DataStratum account or hosted service. Initial builds ship without telemetry, and update checks are optional. All first-party functionality is free. Project CI builds, tests with synthetic fixtures and produces packages. Users review and execute schema changes in the desktop workbench.

The scope comes from the foundation’s feature matrix, engine contracts, POC scenarios and release gates, plus the supplied *Engineering Implementation Directive*, especially §§4, 7, 17, 20 and 24. The maintainer’s requirement for explicit approval of every visual concept applies from the first product screen. [DataStratum foundation v0.1](https://docs.google.com/document/d/1-e8S4xI8-BBef-Pf2hOWBlb6Zb9ETK44QR1mEIEnOH8/edit)

## How the work fits together

| Milestone | Work can start when | Exit evidence |
|---|---|---|
| M0 · Engineering foundation | The plan is accepted | The native shell builds, packages and launches on all three OS families. A contributor can start and seed the development databases. |
| M1 · First database workflow | The repository, core fixtures and provisional contracts exist | An approved desktop flow connects to PostgreSQL, explores metadata, runs real SQL and displays typed pages. Session, credential, cancellation and failure checks pass. |
| M2 · Query and data workbench | M1 can stream results and the relevant concepts have approval | A user browses and edits a million-row fixture while an export runs. Conflicts, transaction state and exact values are observable. |
| M3 · Eight database families | Early relational, document and key-value experiments can exercise the driver contract | Every engine passes its declared POC workflows. MariaDB is identified independently and both Redis and Valkey are exercised. |
| M4 · Database engineering | PostgreSQL metadata, editing, results and job progress are usable | The desktop verifies a schema migration, transfer, restore and analytical workflow against real data. |
| M5 · Embedded AI and external MCP | The M1 session and authorization services are usable | A real provider and a real external client use the same tools and policies. An exact approved staging write succeeds once. Unauthorized operations are denied. |
| M6 · Portability and extensibility | Stable connection IDs, execution services and local storage exist | A Git workspace travels across platforms, an explicit CLI command works, scheduling follows the desktop lifecycle and a separately built plugin installs and runs. |
| M7 · Validation and hardening | Individual workflows have integration evidence | Clean-machine, conformance, security, performance and recovery results are tied to a signed, checksum-identified release candidate and its support matrix. |
| M8 · Reproducible POC release | M7 evidence has been reviewed | A second contributor reproduces all ten scenarios from the packaged release and published instructions. |

M0–M1 and the early M3 experiments determine the shared contracts. M2 and the remaining drivers can then overlap. M4 transfer needs the MySQL destination driver, and M5’s external schema-comparison demo needs M4’s comparison service. M6’s export plugin needs an actual exporter. These dependencies determine when a workflow can finish. An agent can start a bounded experiment or service earlier if its inputs are available.

## Sub-agent assignments

The coordinating agent owns integration, shared Rust contracts and generated TypeScript bindings, architectural decisions, and the acceptance record. It reconciles cross-cutting changes in the root manifests, lockfiles and CI configuration with the assigned platform engineer. The maintainer owns product scope, visual approvals and release exceptions. Use **up to three concurrent sub-agents plus the coordinator**. An assignment can span multiple sessions. The dedicated design agent retains the concept history when it returns for another review.

| Work interval | Sub-agent 1 | Sub-agent 2 | Sub-agent 3 |
|---|---|---|---|
| M0 bring-up | Platform engineer builds the native shell and OS build matrix | Fixture engineer supplies Compose, seed profiles and conformance harness | Driver engineer begins PostgreSQL type, stream and cancellation probes as fixtures become available |
| M0–M1 contracts | PostgreSQL engineer develops sessions and execution | Database engineer exercises MongoDB, Redis/Valkey and the SQL Server x64 spike | Platform/security engineer proves native secret entry, vaults, TLS and SSH |
| First visible workflow and subsequent UI intervals | Dedicated design agent iterates concepts with the maintainer | Frontend engineer integrates already approved concepts with real services | Core or QA engineer exercises data, failure and performance cases for the same workflow |
| M3 driver expansion | Relational specialist owns MySQL, MariaDB and SQLite | Document/key-value specialist owns MongoDB, Redis and Valkey | Native-driver specialist owns SQL Server and DuckDB integration |
| M4 professional workflows | Schema engineer owns models, diff, migration and PostgreSQL restore | Data engineer owns formats, transfer, comparison, masking and analytics | QA engineer checks round trips, drift, restore and partial failure |
| M5 AI integration | Security engineer owns grants, restricted sessions and the approval broker | Provider engineer owns the embedded agent and disclosure controls | MCP engineer owns pairing, local IPC and the external-client demonstration |
| M6 extensions | Workspace/CLI engineer owns file formats, overlays and explicit commands | Jobs engineer owns saved jobs, execution history and scheduler lifecycle | Plugin engineer owns the protocol, host and independently built example |
| M7–M8 release | Independent reviewer checks execution, security and data integrity | Performance/QA engineer runs scale and OS conformance checks | Release engineer signs and packages builds, then hands them to an independent reproducer |

Use the UI interval whenever a new surface becomes ready, including during M3–M6. The designer and frontend engineer then occupy two of the three slots. A free slot can also go to a reviewer who did not author the change. This lets the coordinator keep driver or core work moving while a design is under discussion.

**Each assignment is an independently reviewable change.** The coordinator supplies the use case, prerequisites, owned modules, approved concept revision if applicable, fixture, pass condition and expected evidence. An agent owns its implementation, focused tests and developer notes. Agents propose changes to shared contracts to the coordinator before updating dependent modules. Generated bindings are regenerated from the accepted Rust schema. Where concurrent edits would touch the same files, sequence those changes or use isolated branches with a named integration owner.

In the proposed repository, the platform engineer owns the Tauri host and native packaging, the frontend engineer owns the React app and UI packages, and driver engineers own their individual adapter modules. QA owns shared fixtures and the conformance harness. The CLI, MCP bridge and plugin demonstrator each get a separate executable or example directory. Keep Tauri, windowing and operating-system APIs behind adapters so the same use cases can run from tests and the CLI.

**Each handoff records what actually ran.** Include the change or commit, tests and fixture versions, supported behavior, failure results, limitations and the next dependency this unlocks. A different engineer or agent reviews execution, credential, migration and authorization changes before integration. Integrate in dependency order and run the affected cross-module workflow on the combined revision.

## Visual design and approval

1. **Brief one concept.** The coordinator gives the dedicated design sub-agent a real task, representative fixture data, relevant database capabilities and the states a user must distinguish. The first two concepts are the workbench shell and the connection flow.
2. **Review a visible artifact together.** The designer produces a desktop-scale, versioned mockup or clickable prototype. The maintainer reviews it in the chat and iterates with the designer through the coordinator. Show focus order, keyboard actions and meaningful operating states. Identify the database and environment in text wherever a user can execute a change. For example, a grid needs to show which session owns an edit, how to apply it and what a concurrent-edit conflict looks like.
3. **Record explicit approval.** Keep the reviewed artifact, revision, included screens/states and the maintainer’s decision together. Each concept requires its own approval. Shared styling can carry forward. A materially changed interaction or layout returns for review.
4. **Implement and compare.** A frontend engineer builds the approved revision with actual Rust commands and fixture data. QA compares native screenshots with the approved concept and checks keyboard behavior, light/dark appearance, resizing and the relevant failure states. During concept review, core services, fixtures, native builds and nonvisual IPC measurements can proceed.

| Review window | Concepts to bring to the maintainer |
|---|---|
| M1 | Workbench shell and navigation. Connection manager and transition into native credential entry. First schema-tree and query-result flow. |
| M2 | SQL editor, completion and execution. Result grid and staged editing. Transaction, conflict, cancellation and uncertain-outcome states. Basic visual query builder. |
| M3 | Document browser/editor and aggregation. Key browser, native-type editor and TTL. Capability and privilege feedback. |
| M4 | Table designer and ER view. Schema comparison, migration review and verification. Transfer, import/export and restore. DBA metadata, analytics and chart views. |
| M5 | AI context and disclosure. MCP pairing and grants. Desktop review of a proposed database write. |
| M6 | Workspace trust and local connection resolution. Job schedule, progress and history. Plugin installation, trust and errors. |

The empty M0 native shell proves packaging. The first visible product layout follows the approval process above. Product runtime approvals for AI database writes are a separate feature with a different actor and lifetime.

## Milestone work packages

### M0 · Repository, fixtures and technical experiments

- **Repository and governance (DS-001).** Establish the Cargo/pnpm monorepo, Apache-2.0 license and notices, README, AGENTS, contribution/DCO and governance guidance, conduct, security disclosure, changelog and documentation entry points. Include contributor-accessible project requirements. Create modules as executable workflows need them. Designate the shared-contract owner.
- **Platform (DS-002, DS-003).** Bootstrap the platform-neutral Rust library, native Tauri shell and React/TypeScript entry point. Pin toolchains, lockfiles and CI actions, and automate dependency and license audits. Exercise native build, package and launch on Windows, macOS and Linux. Record architecture and WebView versions. Check installer naming, signing ownership and native dependencies early.
- **Development infrastructure (DS-004, DS-005).** Provide pinned Compose profiles for core PostgreSQL dev/staging, relational, NoSQL, full, optional AI, and SSH/network-failure testing. Use loopback binds, generated fixture-only credentials, health checks, explicit cleanup and deterministic local SQLite/DuckDB files. Document a short path from clone to running a seeded query.
- **Test data.** Supply small, medium and large synthetic e-commerce profiles. Large includes 100k customers, 10k products, 1M orders, 3M order items, 1M payments, 50k inventory records, 250k MongoDB events and 10k Redis/Valkey keys. Seed known schema drift, a slow query, restricted roles, composite and missing keys, quoted names, exact types and concurrent-edit cases.
- **Initial contracts (DS-006, DS-007, DS-008).** Define versioned requests, capabilities, tagged values, native errors, operation/session/connection IDs, progress and terminal outcomes. Distinguish supported, unsupported, permission-denied and configuration-unavailable capabilities. Write an initial threat model and establish driver conformance and benchmark harnesses (DS-024, DS-025).

Start these experiments at M0 and finish each before the dependent design is settled. Each produces a small executable proof, fixture and platform details, observed failure behavior, and an architectural decision record (ADR) where a choice is needed.

| Experiment | Evidence and decision |
|---|---|
| Driver model and lossless values | Send PostgreSQL rows, native BSON documents, and Redis/Valkey structures with TTL through the proposed interfaces (DS-018). Round-trip large integers, exact decimals, nulls, binary and timezone-sensitive values. Use the results to settle the first driver contract. |
| SQL Server transport | On a supported x64 host exercise authentication, TLS, precision, multiple results, transactions, native errors and actual cancellation (DS-019). Compare the native TDS candidate with ODBC where necessary. Record capability and packaging consequences. |
| Tauri IPC and DuckDB | Compare bounded typed pages with a binary/Arrow path using wide and narrow rows across native WebViews. Measure time to first page, process memory, spill and cancellation. Exercise DuckDB packaging, blocking calls and isolated Parquet queries. Select transport and worker boundaries from the results. |
| Vault and transport | Prove native secret entry and retrieval on each OS, Linux keyring-unavailable behavior, SSH host-key checks and TLS identity through a tunnel. Verify the WebView receives a reference and status. |
| AI, MCP and plugins | Exercise one genuine provider tool call and check official subscription eligibility. Prove authenticated local IPC, per-client pairing, single-use approval state and a versioned external process handshake. Use official API access or a local model for the POC if subscription access is unavailable. |
| SQL editor and distribution | Exercise dialect-aware statement boundaries, metadata completion and the editor in native WebViews. Launch packaged binaries on clean machines and identify platform, sidecar, signing and utility-distribution dependencies. |

### M1 · Secure PostgreSQL vertical slice

- **Connection and session services (DS-009, DS-010, DS-011).** Implement native credential entry for secrets and credential-bearing URIs, OS vault references, and session-only storage when a Linux keyring is unavailable. Keep local metadata in versioned SQLite. Verify TLS peer/hostname and SSH host key, including through a tunnel. Track connection revisions, pool limits and session ownership. Give metadata, editor, data browser, jobs and AI independent session contexts as needed.
- **Execution and results (DS-012, DS-013).** Pin an editor’s transaction and session state. Return an execution handle, fetch bounded batches into a Rust-owned result store, page through typed IPC and fetch large cells on demand. Cap rows and bytes, apply backpressure, bound private disk spill, and clean up on close or crash. Expose result-set boundaries, native error codes, progress and affected rows. Use independent driver cancellation.
- **Audit.** The core engineer persists redacted operation events in local application storage, correlated by operation, actor, target and session. Record the authorization decision, timestamps, native outcome and affected rows. Define retention and deletion, and check that credentials and sensitive parameters stay out of events and diagnostics.
- **First desktop workflow.** Using approved concepts, test/save a profile, connect, expand schema objects, execute SQL, inspect exact values and commit or roll back in the same editor session. Enforce authorization and redaction in Rust from the first call. Keep the interactive core usable with AI disabled.
- **SQL editor scope from the 25 November maintainer review.** Offer the current statement, a selection of complete statements, and an explicit **Run all** for the active tab. Capture the source at Run so later edits and formatting affect future runs. Keep semicolons in quoted text, comments and SQL function bodies inside their owning statement. Check the full tab’s syntax before dispatching Run all, and allow an unambiguously complete statement beside an unfinished draft to run on its own. Run the captured statements in source order on the editor’s session and keep each result and status accessible.
- **Script execution outcomes.** Follow the session’s transaction state. In autocommit, earlier successful statements retain their changes if a later one fails. Stop on a database error, a cancellation request or an uncertain outcome. Report the in-flight statement’s actual outcome and show which statements did not start. [PostgreSQL transaction behavior](https://www.postgresql.org/docs/16/sql-begin.html)
- **SQL formatting.** Give long pasted queries a visible **Format SQL** action. Format the selection when present or the whole tab otherwise. Work locally, preserve SQL meaning, literals and comments, and make one edit that Undo reverses. Leave the original text intact if safe formatting is unavailable. [Revised SQL workspace concept](design/sql-workspace-v2/index.html)
- **Failure proof.** Exercise invalid credentials, invalid TLS/SSH identity, disconnects, slow consumers and cancellation. If a write loses its acknowledgement, mark the outcome unknown and offer verification. Reconnect gets a new session generation. A fault test must show the original write was issued only once.

### M2 · Daily query and data workbench

- **Explorer and editor (DS-014, DS-015).** Implement lazy metadata, capability-aware actions, the approved dockable layout, independent tabs, persisted layout and private drafts, shortcuts, command palette, themes and accessibility. Add Monaco metadata completion, parameters, selection/statement/script execution, messages, estimated plans and history controls. Exercise PostgreSQL dollar quotes, MySQL delimiters and T-SQL batches as the respective drivers land.
- **Grid and changes (DS-016, DS-017).** Virtualize rows/columns, use stable keyed paging where available, support filter, sort, relationship navigation and safe large-value viewers. Preview staged inserts, updates and deletes. Apply parameterized mutations by reliable identity, detect original-value/version conflicts and show affected counts. Rows with ambiguous identity open read-only. Add a basic visual query builder whose editable SQL executes against the fixture.
- **Long-running jobs.** The core engineer extends M1 execution handles with an owned job-run ID, bounded progress events, cancellation, checkpoint/terminal state and durable run status. The first streaming export exercises the service. Transfer and backup use it in M4, AI queries authorized job status in M5, and M6 adds schedules and multi-step definitions.
- **Acceptance.** On the 1M-order fixture, browse and scroll during a streaming export, preserve exact values, reproduce a conflicting edit from a second session, then demonstrate both commit and rollback. Capture UI latency, process memory and cancellation outcome. M2 can use a first streaming exporter. M4 completes the exchange-format and transfer suite.

The PostgreSQL Data tab supports browsing, staged edits, conflict review, fresh-session verification and background export to CSV, JSON and Parquet. The export uses a dedicated read-only snapshot with backpressure. The M4 file importer accepts the same three formats. The same tab opens a reviewed customer transfer to a saved MySQL destination. [Table Data verification](verification/table-data.md) · [Export verification](verification/export-jobs.md) · [Import verification](verification/postgres-import.md) · [Transfer verification](verification/postgres-mysql-transfer.md)

POC-02 passed in the packaged PostgreSQL workbench on Debian amd64 under emulation. Users can page and scroll while the CSV grows, resolve a concurrent edit by reviewing the changed values, and cancel a replacement without losing the original export. The run reconciled all one million orders and checked the final cancellation counters against the actual temporary file. [Million-order measurements and reproduction](verification/m2-scale.md)

The approved PostgreSQL query builder opens from Table Data. It supports a declared relationship, typed filters, grouped aggregates, output-based sorting and a row limit. Each handoff opens an independent, editable SQL tab. The user controls execution through the ordinary SQL workspace. [Approved revision 1](design/query-builder-v1/review.md) · [Desktop guide](../apps/desktop/README.md#build-a-postgresql-query) · [Verification](verification/query-builder.md)

The approved PostgreSQL Parameters inspector reviews the current statement, selection or whole tab. It keeps exact text and NULL values in the editor session. The final Run sends only the reviewed scope’s bindings through the native prepared-statement protocol. [Approved revision 1](design/sql-parameters-v1/review.md) · [Desktop guide](../apps/desktop/README.md#use-sql-parameters) · [Verification](verification/sql-parameters.md)

The approved PostgreSQL **Estimate** action takes one current or selected statement on the owning SQL editor. The **Plan** tab shows costs, estimated rows, width and index choice while earlier query results stay accessible. Parameterized estimates get their own explicit confirmation. The native service retains the original PostgreSQL JSON for explicit expert inspection on the same editor. [Approved revision 1](design/sql-estimate-v1/review.md) · [Desktop guide](../apps/desktop/README.md#inspect-a-postgresql-estimated-plan) · [Fixture and verification](verification/sql-estimate.md)

PostgreSQL **Query history** is opt-in for each saved connection revision. Each admitted editor statement gets an outcome. Eligible templates reopen in a fresh, unsent SQL tab with all values unset. Retention, entry deletion and clearing apply to the private local history store. [Approved revision 1](design/sql-history-v1/review.md) · [Desktop guide](../apps/desktop/README.md#reopen-a-query-from-history) · [Verification](verification/sql-history.md)

**Private SQL drafts** are opt-in for each PostgreSQL editor tab. A saved profile can reopen unfinished SQL in an idle editor after a restart. A conflicting edit can be kept as a separate draft. Earlier revisions of the same profile allow reading, copying and removing the original text. [Approved revision 1](design/sql-drafts-v1/review.md) · [Desktop guide](../apps/desktop/README.md#keep-and-recover-private-sql-drafts) · [Verification](verification/sql-drafts.md)

### M3 · Database families and conformance

Exercise a real relational row, BSON document and key-value operation before stabilizing the driver SDK. Build the remaining adapters against the accepted version. Resolve capabilities against engine version, configuration and actual database privileges. Maintain a report for each engine/version/OS combination exercised.

| Family | Candidate versions from the foundation | Minimum working proof |
|---|---|---|
| PostgreSQL | 15–18 | Reference driver for metadata, SQL, exact types, editing, pinned transactions and plans. M4 adds ER, schema comparison, verified migration and backup/restore. |
| MySQL | 8.0, 8.4 LTS | Metadata, queries, typed edits, transactions and verified bulk destination for the PostgreSQL transfer. |
| MariaDB | 10.11, 11.4 LTS | Independently detect the engine, expose its dialect/capabilities, browse metadata, execute native queries and verify a typed edit. |
| SQL Server | 2022, 2025 | Authenticate on real TDS/ODBC infrastructure, browse metadata, run T-SQL and inspect precise types and multiple results. Report observed transaction and cancellation behavior. |
| SQLite | 3.x | Create/open an authorized local file, browse schema, execute SQL, edit and verify transaction commit/rollback. Keep application metadata in a separate database. |
| MongoDB | 7.0, 8.0 | Browse/filter collections, edit documents and run a basic aggregation. Preserve ObjectId, Decimal128, dates and binary values in the editor and wire contract. |
| Redis/Valkey | Redis 7/8 and Valkey 8/9 | Run independent Redis and Valkey suites for cursor-based key discovery, native structure inspection/editing, TTL and ACL-aware capability feedback. |
| DuckDB | Stable 1.x | Open a user-selected local database, query Parquet and exercise bounded analytical work. Isolate DataStratum-managed analytics from the user’s own database. |

Use the foundation’s engine versions as certification candidates. Pin exact fixture images or files and record tested driver versions and OS architecture. A matrix entry identifies the operations exercised and any unavailable capabilities.

MongoDB collection discovery, typed equality filters and bounded document browsing passed the native CLI conformance suite on 7.0.48 and 8.0.20. The Cobalt collection browser opens from a saved profile or an explicit native launcher connection. [Approved collection browser](design/mongodb-collections-v1/review.md) · [Desktop instructions](../apps/desktop/README.md#browse-a-mongodb-collection) · [MongoDB verification](verification/mongo-collections.md)

The desktop implements MongoDB saved connection profiles, approved on November 26, 2026. Revision 1 includes engine selection, an independent authentication database, verified TLS with an optional private CA, native credential entry, and separate Test, Save and Connect actions. [Approved connection profile](design/mongodb-connection-v1/review.md) · [Profile verification](verification/mongodb-profiles.md)

The desktop implements MongoDB document editing revision 1, approved on November 26, 2026. It stages exact top-level Int64 changes, reviews the conditional write, handles a competing change and opens a fresh read when acknowledgement is uncertain. Native command checks passed on MongoDB 7.0.48 and 8.0.20, including concurrent Apply requests and recovering an uncertain receipt after reconnecting to the same saved revision. [Approved document editor](design/mongodb-document-edit-v1/review.md) · [Verification](verification/mongodb-document-edit.md)

The desktop implements read-only aggregation revision 1, approved on November 26, 2026. An open collection can run a typed equality match, group count, sort and limit. The workspace keeps the editable pipeline and the pipeline that produced the results separately. Each explicit run has a fresh native session and bounded, typed output. [Approved aggregation workspace](design/mongodb-aggregation-v1/review.md) · [Verification](verification/mongodb-aggregation.md)

The desktop implements Redis/Valkey key browser revision 1, approved on November 26, 2026. From a standalone connection in database 0, users can scan one batch at a time, inspect the exact key bytes, read native type and TTL, and preview up to 4 KiB of a string. The account's permissions determine which observations succeed. The native driver passed on Redis 7.4.12 and 8.2.11 and Valkey 8.1.3 and 9.2.1. [Approved key browser](design/redis-key-browser-v1/review.md) · [Verification](verification/redis-valkey-keys.md)

The desktop implements saved standalone Redis and Valkey profiles revision 1, approved on November 26, 2026. Users can connect from Explorer, select a logical database, import a private CA and use device or session credentials. Test closes its temporary connection. Connect opens the selected database and waits for an explicit scan. [Approved design](design/redis-key-connection-v1/review.md) · [Verification](verification/redis-valkey-profiles.md)

The desktop implements Redis and Valkey string editing revision 1, approved on November 26, 2026. Users can stage exact bytes, compare the captured and proposed values, and apply a guarded replacement that preserves expiry. A lost acknowledgement retains an unknown outcome, with independent verification on a fresh connection. The native matrix passed 34 cases per version on Redis 7.4.12 and 8.2.11 and Valkey 8.1.3 and 9.2.1. [Approved string editor](design/redis-string-edit-v1/review.md) · [Desktop verification](verification/redis-valkey-string-edit.md)

The desktop implements Redis and Valkey hash field browser revision 1, approved on November 26, 2026. A tab stays pinned to one binary hash key while the user scans field names and independently reads selected values. The driver passed 88 cases on four server versions. [Desktop verification](verification/redis-valkey-hash-browser.md) [Interactive review](design/redis-hash-browser-v1/index.html) · [Review notes and fixture evidence](design/redis-hash-browser-v1/review.md)

The desktop implements MySQL and MariaDB saved connection profiles revision 1, approved on November 26, 2026. Test verifies the configured family and database over TLS and closes the temporary socket. Connect repeats the checks on a fresh session bound to the saved revision. The native profiles passed on MySQL 8.0 and 8.4 and MariaDB 10.11 and 11.4. [Verification](verification/mysql-mariadb-profiles.md) [Interactive design](design/mysql-mariadb-connection-v1/index.html) · [Review notes](design/mysql-mariadb-connection-v1/review.md)

The desktop implements the read-only MySQL and MariaDB database catalog revision 1, approved on November 26, 2026. **Browse objects** opens the first page of tables and views on the connected session. Selecting an object reads its visible columns, native types, nullability and ordered primary-key membership. The native driver passed on MySQL 8.0 and 8.4 and MariaDB 10.11 and 11.4. [Verification](verification/mysql-mariadb-catalog.md) · [Approved concept](design/mysql-mariadb-catalog-v1/review.md)

The desktop implements MySQL and MariaDB SQL workspace revision 1, approved on November 26, 2026. Each query tab opens a separate verified connection. Users can run the current statement, a complete selection or the whole tab, format and undo a draft, inspect exact typed results, cancel an execution and manage that tab’s transaction. The native driver passed on MySQL 8.0 and 8.4 and MariaDB 10.11 and 11.4. [Verification](verification/mysql-mariadb-sql.md) · [Approved concept](design/mysql-mariadb-sql-v1/review.md)

The desktop implements MySQL and MariaDB Table Data revision 1, approved on November 26, 2026. A dedicated Data tab browses typed rows, stages one existing decimal edit and checks the complete captured row before committing. A fresh read-only session verifies an uncertain commit. The native driver passed on MySQL 8.0 and 8.4 and MariaDB 10.11 and 11.4. [Verification](verification/mysql-mariadb-table-data.md) · [Approved design](design/mysql-mariadb-table-data-v1/review.md)

The desktop implements SQLite local file revision 1, approved on November 26, 2026. Explorer opens a selected local database read-only by default, supports explicit read/write access and exclusive creation, and shows the opened file and effective access in its connection receipt. A changed identity retires the session. [File handling and verification](verification/sqlite-local-files.md) · [Approved design](design/sqlite-file-v1/review.md)

The desktop implements SQLite database catalog revision 1, approved on November 26, 2026. The open file receipt leads to paged tables, views and virtual tables in the main schema, with native column definitions, schema-change detection and session retirement. [Catalog verification](verification/sqlite-catalog.md) · [Approved design](design/sqlite-catalog-v1/review.md)

The desktop implements SQLite SQL workspace revision 1, approved on November 26, 2026. Each query tab opens its own connection to the selected file. Users can run the current statement, a complete selection or the whole tab, format and undo supported SELECT text, inspect per-cell storage classes and control that tab’s transaction. An uncertain write can be checked from a fresh editor. [Verification](verification/sqlite-sql.md) · [Approved design](design/sqlite-sql-v1/review.md)

The desktop implements SQLite Table Data revision 1, approved on November 26, 2026. From the database catalog, a Data tab browses typed rows, stages an exact INTEGER edit, compares the complete captured row before committing and verifies an uncertain commit through a fresh read-only connection. [Verification](verification/sqlite-table-data.md) · [Approved design](design/sqlite-table-data-v1/review.md)

The desktop implements DuckDB local sources revision 1. Explorer opens a selected DuckDB database read-only or a single Parquet file in an isolated in-memory database. The connection receipt offers a bounded typed preview, preserves exact integers and decimals, and withdraws rows when the selected file changes. [Desktop verification](verification/duckdb-local-sources.md) · [Approved design](design/duckdb-local-sources-v1/review.md)

The desktop implements DuckDB SQL workspace revision 1. **New query** opens a read-only tab bound to the selected table or Parquet file. Users can run the current statement, a complete selection or the whole tab, format with undo, cancel one tab and inspect exact typed results. Replacing a source withdraws the results and preserves the unsent draft. [Verification](verification/duckdb-sql.md) · [Approved design](design/duckdb-sql-v1/review.md)

SQL Server conformance remains open in M3 and requires supported x64 infrastructure.

### M4 · Database engineering, transfer and analytics

The desktop implements **DuckDB local analytics revision 1**, approved on November 27, 2026. From Explorer, users can copy a Parquet file and a DuckDB base table, join the copies, chart an exact grouped total and save the definition. Reopening a definition requires fresh selections and an explicit run. [Approved concept](design/duckdb-analytics-v1/review.md) · [Desktop verification](verification/duckdb-analytics.md)

The desktop implements **PostgreSQL file import revision 1**, approved on November 27, 2026. Table Data opens a CSV, JSON or Parquet file, validates the full mapping and previews the typed values. Users explicitly append to an existing table in one transaction and can verify an uncertain commit against the reviewed keys and values. [Approved import design](design/postgres-import-v1/review.md) · [Desktop verification](verification/postgres-import.md)

The desktop implements **PostgreSQL schema snapshots revision 1**, approved on November 27, 2026. Explorer lists accessible schemas and captures visible columns, primary and foreign keys, and indexes in one selected schema. Saved observations have stable content fingerprints and remain readable after restart. [Approved design](design/postgres-schema-snapshot-v1/review.md) · [Desktop verification](verification/postgres-schema-snapshots.md)

The desktop implements **PostgreSQL schema comparison revision 1**, approved on November 27, 2026. From a saved capture, compare reference and target observations of the same schema across databases, connections or roles. Inspect native definitions side by side and distinguish observed differences from uncertain results under limited visibility. [Approved design](design/postgres-schema-comparison-v1/review.md) · [Desktop verification](verification/postgres-schema-comparison.md)

The desktop implements **PostgreSQL migration plan revision 1**, approved on December 1, 2026. From a reviewed schema comparison, inspect the proposed transaction, dependencies, lock impact and individual reasons for omitted changes. The planner binds each step to the saved reference and target and detects a newer target observation with different content. [Approved design](design/postgres-migration-plan-v1/review.md) · [Desktop verification](verification/postgres-migration-plan.md)

The desktop implements **PostgreSQL migration application and verification revision 1**, approved on December 1, 2026. The user checks the live target, approves the exact transaction and can reopen the saved receipt after restart. Independent verification compares the planned changes, omitted definitions and unexpected differences. A lost commit acknowledgement stays unknown even when a subsequent read observes every planned change. [Approved design](design/postgres-migration-apply-v1/review.md) · [Desktop verification](verification/postgres-migration-apply.md)

The desktop implements **PostgreSQL to MySQL customer transfer revision 1**, approved on December 1, 2026. From a saved PostgreSQL profile, open Table Data, review the seven customer fields and choose how to store UTC timestamps in the existing MySQL table. The app records each transaction, retains committed chunks after a stop or conflict, and checks uncertain outcomes through a fresh connection before offering continuation. POC-04 compared all seven values for 100,000 customer keys and checked the original destination-only row. [Approved design](design/postgres-mysql-transfer-v1/review.md) · [Desktop verification](verification/postgres-mysql-transfer.md)

**PostgreSQL backup and restore revision 1** was approved for desktop implementation on December 1, 2026. It covers a local custom-format archive, restoration into a separate empty database, and independent comparison with the archived baseline. [Interactive restore preflight](design/postgres-backup-restore-v1/index.html#ready) · [Design and fixture results](design/postgres-backup-restore-v1/review.md)

- **Schema and DBA tools.** Build deterministic, versioned PostgreSQL snapshots with native definitions and stable object identity. Reverse-engineer physical ER relationships, expose basic server/session/privilege metadata, and support basic table DDL with a SQL preview. Preserve properties the designer cannot edit. Distinguish estimated plans from execution with analysis.
- **Desktop schema synchronization.** Compare development and staging. Plan in dependency order, show exact SQL, target, locks, transaction/rollback limits and ambiguous renames. Bind the reviewed plan to the target and its preconditions. Reject a stale plan, execute a current one in the selected desktop session and re-introspect to verify that the intended differences are resolved.
- **Movement and exchange.** Implement streaming import **and** export for CSV, JSON and Parquet, with explicit mappings for type or format ambiguities. Bulk-transfer 100k PostgreSQL customers into MySQL. Verify key coverage, canonical values and row counts. Track committed chunks and errors, and resume only from demonstrably safe checkpoints. Add keyed comparison for added, changed and target-only rows, deterministic masking and seeded generation with relationship-aware keys.
- **Backup and restore.** Discover compatible PostgreSQL utilities, check versions and run them in bounded native workers with allowlisted arguments and redacted diagnostics. Show the selected destination and outcome. Restore to a separate fixture database, then compare schema and representative data. Select any bundled utility only after redistribution review.
- **Local analytics.** Export Parquet, explicitly materialize a second dataset into an isolated DuckDB analytics context, join and chart the result. Restrict file and extension access to the approved scope. Save the query and chart definition in the example workspace. Exercise cancellation and cleanup through the shared job machinery.

### M5 · Real AI tools and external MCP

- **Shared catalog and policy (DS-020).** Implement the directive’s §13 tool set for discovery, metadata, scoped reads, estimated plans, schema comparison, change proposals, approval/job status and opening work in the editor. Route each call through existing application services. Authorize against native privileges, connection rules, environment and per-client/provider grants. Use dedicated AI sessions with least-privilege database roles and native read-only controls where available. Bind an approved write to its explicitly scoped write identity. Offer bounded structured operations where unrestricted reads cannot be safely enforced. Give metadata and data separate grants with row, byte, time and disclosure limits.
- **Approval broker (DS-023).** Use an immutable proposal bound to client, database/connection, session or role revision, policy revision, exact command and typed parameters, preconditions and expiry. The trusted desktop shows the target and effect and accepts the human decision. Revalidate and atomically consume the approval before issuing the operation. The security engineer extends the M1 audit trail with client, policy revision, proposal, approval and final execution correlation. Concurrent requests, restarts and lost acknowledgements must preserve single use and truthful outcomes. Production AI writes default to disabled. Credential access, privilege grants and dropping databases or schemas remain outside AI authority.
- **Embedded provider (DS-021).** Connect one real tool-capable provider to a bounded, cancellable agent loop. Show the selected provider, context, tool results and proposed changes. Allow explicit data disclosure and local-only operation. Treat database content and workspace text as untrusted input. Prove slow-query inspection, estimated plan retrieval, proposed index, exact desktop approval and verified staging outcome. Keep official subscription eligibility as an experiment with API/local alternatives.
- **External MCP (DS-022).** Package a separate STDIO executable and connect it to the running desktop over authenticated Unix sockets or Windows named pipes. Pair and revoke each client independently. Keep credentials, scoped sessions, audit and approvals in the desktop. Use an actual Codex or Claude Desktop client to compare schemas and open a proposal. A closed desktop returns `application_not_running`. The CLI cannot approve an AI proposal.

### M6 · Workspace, CLI, jobs and plugin SDK

- **Workspace and CLI.** Version deterministic Git-friendly queries, connection references, models, snapshots, migrations, jobs and charts. Resolve endpoints and vault references with local overlays. Test atomic writes, concurrent desktop/CLI access, format migration, imported workspace trust and sensitive history retention. Demonstrate explicit CLI commands for connection testing, a saved query, snapshot/diff, export and a fixture job. Use the shared core, explicit credential sources, machine-readable results and meaningful exit codes.
- **Desktop scheduling.** Extend the M2 job service with persisted schedules, timezones, dependencies between steps and failure policies. Jobs can run while the app is open or minimized. Skip missed runs by default, avoid overlapping runs and handle sleep, DST and shutdown explicitly. Check both a completed scheduled run and a trigger due after app exit. A deliberately invoked CLI job has its own lifecycle.
- **Plugin host.** Version the manifest, handshake, capabilities, request/response, progress, cancellation and errors. Install a trusted, independently built export formatter from a local package, run it on real results and remove it. Run native executables out of process, validate archive paths and compatibility, verify integrity, and make publisher/trust decisions visible. Test incompatible versions, cancellation and worker crashes while the desktop remains usable. Document the SDK and how to build the example independently.

### M7 · Validate a release candidate

- **Correctness and security.** Run Rust unit/property tests, real-engine conformance, frontend component and browser tests, native smoke tests and end-to-end scenarios. Exercise invalid credentials, permission changes, stale/replayed approvals, malicious content rendered as inert data, untrusted workspace imports, plugin failure, credential redaction and verified SSH/TLS. Inject network interruptions, cancellation and process restarts at known execution/checkpoint boundaries. Reopen the workspace and verify transaction, job and audit outcomes.
- **Scale and responsiveness.** Use documented reference hardware (8 cores, 16 GB RAM, SSD), data shape, native driver baseline and network conditions. Record cold/warm launch, full process-group memory, peak memory and spill, first-page latency, scroll/input latency during export, export throughput and cancellation latency. Prove bounded 1M-row browsing and export with row counts and exact values. Begin with 1,000 rows/batch, 500/page, 128 MiB/result, 512 MiB aggregate and three concurrent background jobs. Set byte limits per batch/cell and disk quotas as well. The starting AI ceilings are 200 rows and 30 seconds, with byte and disclosure limits.
- **Release targets.** Approximately 2-second cold start, 150 MB idle memory including WebViews, 50 MB core installer, 50+ lazy tabs and 20+ bounded connections are targets to measure. Record actuals per platform and use the results to revise a target through its ADR. Lossless data, finite resource use, truthful results and a responsive million-row workflow are required POC behavior.
- **Candidate identity.** The release engineer creates signed, checksum-identified native installers for the candidate before final native validation. Record the build revision, checksum and SBOM alongside each platform’s evidence. Check initial network behavior with AI disabled and update checks off.
- **Platform coverage.** Run real installers on clean Windows, macOS and Linux hosts. Track the foundation’s Windows 11 x64, macOS Apple Silicon/Intel and Ubuntu/Fedora x64 targets individually. Record exact OS/architecture, WebView, package format, tested sidecars, engine version, fixture and build ID. Native SQL Server coverage uses supported x64 infrastructure. Record an unavailable combination as unverified and assign an owner.
- **Integration cadence.** Each change runs the relevant unit, contract and fixture checks. Shared-contract changes also run affected driver, CLI/MCP and desktop consumers. Run broader real-engine, cross-platform, fault and performance suites at integration milestones and on the release candidate. Publish evidence against the revision being assessed.

### M8 · Package and reproduce

- Promote the exact Windows installers, macOS disk images and Linux packages validated in M7. Verify published checksums against that candidate. Check installed CLI and MCP paths, the optional update path, signing/notarization where applicable, licensing/notices and recovery from a local metadata upgrade. Any change to a binary or package produces a new checksum and repeats the affected release checks. Keep development toolchains and Docker in the contributor setup.
- Deliver source, development and installation instructions, architecture/ADRs, synthetic datasets and seed scripts, test suites, engine capability report, security and performance results, example Git workspace, CLI examples, plugin SDK and independently buildable example, and embedded/external AI setup. Document supported versions, limitations and the next V1 work. Label the release a technical POC.
- Give a contributor or fresh QA agent the installer and documented prerequisites. Have them reproduce the ten scenarios from a clean setup, record their evidence, and fix any undocumented dependency. Release requires resolution of high-risk authorization and data-loss defects. Other proposed exceptions identify the failed check, user impact, owner and maintainer decision.

## Acceptance record

The coordinator maintains one record per check with the milestone owner, fixture/seed, expected observation, actual result, tested revision and OS/engine, evidence location and any accepted exception. A short recording can establish the desktop interaction. Driver output, counts, comparisons and state transitions establish the database outcome.

| Scenario | Owner and milestone | Required observation |
|---|---|---|
| POC-01 · Unified workbench | Driver leads · M3 | Explore native objects on all eight families. Verify MariaDB identity, SQL Server typed results and real key operations on both Redis and Valkey. |
| POC-02 · Large dataset | Workbench and QA · M2/M4 | Filter/sort 1M PostgreSQL orders, navigate to related records, demonstrate conflict/commit/rollback, export 1M rows and record resource/latency measurements. |
| POC-03 · Schema sync | Schema engineer · M4 | A drifted target rejects its stale plan. The user reviews a fresh plan in the desktop, applies it and sees the intended differences disappear on reinspection. |
| POC-04 · Cross-engine transfer | Data engineer · M4 | Transfer 100k customers PostgreSQL → MySQL. Reconcile counts, keys, decimals, nulls and timestamp semantics and report any unsupported mappings. |
| POC-05 · Embedded AI | Provider and security engineers · M5 | A real model retrieves metadata and a plan, proposes an index, waits for human approval, and verifies the resulting index in staging. |
| POC-06 · External AI | MCP engineer · M5 | A paired Codex or Claude Desktop client discovers granted objects, compares schemas and opens a proposal in DataStratum. Test revocation and the closed-desktop error. |
| POC-07 · Authorization | Independent reviewer · M5/M7 | Deny ungranted reads/writes, requests for credentials, expired, altered, replayed and wrong-target approvals, and self-approval. Prove native read restrictions and exactly one execution of a valid staging proposal. |
| POC-08 · Local analytics | Analytics engineer · M4 | Join an explicitly imported dataset and exported Parquet in local DuckDB, verify the result and generate a chart. |
| POC-09 · External plugin | Plugin engineer · M6 | Build and install the example separately, observe trust and protocol negotiation, use its exported output and recover from a worker failure. |
| POC-10 · Portability | Workspace and release engineers · M6–M8 | Open the same Git workspace on all three OS families, resolve secrets locally and run the same saved query. Verify native installs, an app-open scheduled run and a skipped trigger after exit. |

Also attach the following checks to the relevant milestones so that completing the ten walkthroughs covers the full POC scope.

| Capability | Additional pass condition |
|---|---|
| Connection security and query editing · M1/M2 | Connect through verified SSH/TLS, reject a changed identity and retrieve stored secrets natively. Run one query and all queries in a tab against a fixture, inspect each result in order and verify that an error stops the remaining statements. Format and undo a long query containing quoted values. Complete SQL from real metadata. |
| Basic visual query builder and table designer · M2/M4 | Generate editable SQL from a simple fixture query and compare its results. Preview basic table DDL, apply it deliberately and re-introspect its columns and constraints. |
| Keyed comparison and transformations · M4 | Seed known source-only, changed and target-only records. Verify classification, repeatable masking and generated values, constraints and referential integrity. |
| Import/export and backup · M4 | Round-trip CSV, JSON and Parquet with documented type mappings. Restore a PostgreSQL backup into a separate database and verify schema and values. |
| DBA metadata and ER · M3/M4 | Show real server/session/privilege metadata with a restricted-role case. Reverse-engineer a known relationship and distinguish enforced keys from annotations. |
| Workspace, CLI and scheduling · M6 | Run a saved fixture query/job from the installed CLI, verify a portable workspace contains only shareable definitions, and show an imported job requires trust before it can run. |

## Decision records, risk and estimates

Use the foundation’s twenty ADR identifiers. Each accepted decision records alternatives, evidence, consequences, owner and tests. Record the decisions at the point they affect dependent work.

| Timing | Decisions |
|---|---|
| M0–M1 | ADR-001 local-first, ADR-002 platform stack, ADR-003 process model, ADR-004 driver SDK, ADR-005 typed values, ADR-006 streaming, ADR-007 sessions/cancellation, ADR-008 vault/transport, ADR-018 licensing/governance and ADR-020 portability boundaries. |
| M0 probes, then M4–M6 integration | ADR-009 workspace trust, ADR-010 AI tool/provider contracts, ADR-011 MCP pairing, ADR-012 approval/disclosure, ADR-013 plugin trust, ADR-014 scheduling, ADR-015 schema verification and ADR-016 native utilities. |
| M0 feasibility, then M7–M8 certification | ADR-017 signing/updater/distribution and ADR-019 compatibility certification. |

Resolve routine library and format choices with focused experiments. Escalate evidence that would change an agreed engine, platform, security boundary, data-correctness guarantee, licensing requirement or POC acceptance criterion. From M0, the release owner tracks public name and package identifiers, signing resources, native runner access and redistributable dependencies through to verification.

The foundation budgets **29 engineer-weeks** provisionally. It allocates four to foundation/core, five to drivers, four to the workbench, four to schema/migration, five to AI/MCP/security, three to workspace/plugins/CLI and four to validation/packaging. Re-estimate after the first native packages, driver/IPC experiments and PostgreSQL vertical slice, and again after the full driver conformance pass. Use measured implementation/review effort, available native runners, outstanding visual approvals and integration dependencies. Calendar dates require actual contributor availability.

## From the POC to stable releases

| Release horizon | How POC evidence becomes a product release |
|---|---|
| v0.1 technical preview → v0.2 | Publish the measured compatibility matrix, installer feedback and known limits. Harden connectivity, native typing, query editing and the grid on each advertised platform/engine. |
| v0.3 → v0.4 | Expand engine-appropriate schema designers, comparison, administration, roles and plans. Certify supported migration/transfer pairs, native backups, restoration checks and multi-step jobs. |
| v0.5 | Expand official provider coverage, MCP grants, disclosure controls, plugin SDK compatibility and the contributor conformance kit. Retain real-provider and real-client tests. |
| v0.9 → v1.0 desktop | Freeze documented interfaces and the per-engine supported feature matrix. Complete clean upgrade, accessibility, security, performance and recovery validation. Release the supported desktop workflows with public evidence. |
| v1.x and V2 | Schedule advanced modeling, BI, federation and further engines against actual demand and driver readiness. V2 brings separate touch-first Android and iOS/iPadOS interfaces over the portable core after desktop V1. |
