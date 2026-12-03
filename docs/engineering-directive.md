# DataStratum — Engineering Implementation Directive

**Project:** DataStratum  
**License:** Apache License 2.0  
**Initial objective:** Ambitious, functional desktop proof of concept  
**Target platforms:** Windows, macOS and Linux  
**Intended audience:** Software architects, implementation engineers, QA engineers, maintainers and AI coding agents

**Foundational specification:** [DataStratum foundation](foundation.md)

---

## 1. Mission and expectations

The engineering team is responsible for establishing the technical foundation of DataStratum, an entirely free, open-source, local-first database management platform whose long-term feature benchmark is established professional tools such as Navicat Premium, DataGrip and DBeaver.

The objective is not to build another basic SQL client.

DataStratum should eventually become a complete database engineering workbench where developers and database administrators can perform their daily responsibilities without depending on multiple commercial applications.

We intend to combine:

- Professional database administration.
- High-performance database exploration and editing.
- Intelligent SQL and NoSQL development.
- Database modeling and architecture.
- Schema comparison and synchronization.
- Cross-database migration and transformation.
- Backup, restoration and automation.
- Local analytical processing.
- AI-assisted database engineering.
- External AI interoperability through MCP.
- Community-driven extensibility.

The foundational specification is the primary product and architectural reference. This implementation directive complements it with engineering priorities, execution expectations and acceptance criteria.

The POC must contain real implementations, real database connections, real database operations and real AI integrations.

A visually impressive application containing mocked functionality will not satisfy the project's objectives.

## 2. Confirmed decisions and engineering autonomy

The following decisions are established and should not be reconsidered without a compelling technical justification and an approved architectural decision record.

| Area | Established decision |
|---|---|
| Project name | DataStratum |
| License | Apache 2.0 |
| Monetization | Free functionality, donations and sponsorships |
| Desktop framework | Tauri 2 |
| Frontend | React and TypeScript |
| Application core | Rust |
| Architecture | Local-first |
| Mandatory cloud backend | None |
| Application account | Not required |
| Desktop platforms | Windows, macOS, Linux |
| Mobile platforms | Android and iOS/iPadOS in V2 |
| AI | Embedded assistant and external MCP server |
| AI writes | Explicit human approval |
| Plugins | Public SDK, no centralized registry |
| Collaboration | Git-compatible portable workspaces |
| Automation | Scheduled execution only while application is open |
| Analytics | Basic charts in V1 |
| Repository | Open-source monorepo |

The engineering team has autonomy to choose implementation details, refine internal interfaces, evaluate alternative libraries and improve the proposed architecture where justified.

However, changes must preserve the established product principles.

For example, replacing a proposed Rust database driver with a more reliable alternative is acceptable. Introducing a mandatory hosted API for database connectivity is not.

When an architectural decision is uncertain:

1. Document the problem.
2. Evaluate the practical alternatives.
3. Implement a focused technical experiment if necessary.
4. Record evidence supporting the decision.
5. Update the relevant ADR.
6. Continue implementation using the selected approach.

Do not block the entire project while waiting to resolve minor implementation preferences.

## 3. Definition of a successful POC

The proof of concept must establish that DataStratum can become a sustainable professional database management platform without requiring a fundamental architectural rewrite.

It must demonstrate the following:

| Architectural hypothesis | Evidence required |
|---|---|
| Cross-platform desktop architecture | Native builds running on Windows, macOS and Linux |
| Multi-engine architecture | All eight database families connected through common contracts |
| Professional data exploration | Real large datasets browsed and edited |
| Performance | Bounded memory and responsive UI during large operations |
| Database correctness | Lossless values, transactions and native error handling |
| Schema engineering | Real schema comparison and verified migrations |
| Data portability | Cross-engine data transfer |
| AI interoperability | Real embedded AI tool calls and external MCP |
| Security | Unauthorized operations denied and approved operations executed |
| Extensibility | External plugin installed without rebuilding the application |
| Local-first architecture | Core workflows operate without a DataStratum backend |
| Reproducibility | Development infrastructure and demo scenarios available to contributors |

The POC should look and behave like an early version of an actual product.

It does not need to contain every feature required for V1, but the features that are implemented must be sufficiently complete to demonstrate the underlying architecture.

## 4. Initial engineering priorities

The order of implementation matters.

Do not begin by implementing every screen described in the product specification.

First establish the shared contracts and prove that the architecture can support real database operations securely and efficiently.

| Priority | Engineering area |
|---|---|
| P0 | Database driver architecture |
| P0 | Connection and session management |
| P0 | Query execution and result streaming |
| P0 | Credential management |
| P0 | Security and authorization |
| P0 | Cross-platform build infrastructure |
| P1 | Workbench interface |
| P1 | Database explorer |
| P1 | Editable data grid |
| P1 | SQL intelligence |
| P1 | Schema comparison and migration |
| P1 | AI orchestration and MCP |
| P2 | Import/export and transfer |
| P2 | ER diagrams |
| P2 | Backup and restore |
| P2 | Workspace portability |
| P2 | Plugin SDK |
| P2 | CLI |
| P2 | Basic analytics and automation |

P0 functionality establishes the foundations required by everything else.

P1 and P2 work can proceed in parallel once the relevant contracts are stable.

These priorities do not remove any feature from the agreed POC scope.

## 5. Architectural rules

### 5.1 Shared Rust core

The Rust application core must be independent of Tauri and React.

The desktop application is one consumer of the core, not the core itself.

The architecture should support:

- Desktop application.
- Future mobile application.
- Headless CLI.
- External MCP server.
- Automated integration tests.
- Community-developed extensions.

The application services should expose use cases rather than leaking database driver implementations into presentation code.

```text
Desktop UI / CLI / MCP
          |
          v
Application use cases
          |
          v
Authorization and execution policies
          |
          v
Domain services and contracts
          |
          v
Database drivers / Storage / Native adapters
```

The frontend must not directly establish database connections, store database credentials or invoke arbitrary system commands.

### 5.2 Avoid premature abstraction

The foundational specification contains a proposed modular repository structure.

Do not interpret this as a requirement to create dozens of empty Rust crates or frontend packages on the first day.

Start with meaningful domain boundaries and extract components as their responsibilities become clear.

Avoid:

- Microservices.
- Mandatory local HTTP servers.
- Unnecessary service discovery.
- Custom database protocols when mature libraries exist.
- Custom cryptography.
- A universal ORM.
- A universal SQL abstraction that cannot represent NoSQL engines.
- Complex abstractions without at least two real use cases.

The architecture should be modular but operationally simple.

### 5.3 Platform independence

All platform-specific functionality should be implemented through adapters.

This includes secure credential storage, filesystem paths, subprocess management, local IPC, application updates, window management and operating-system integrations.

Where a feature cannot be supported on mobile, its absence should not require changes to unrelated core functionality.

## 6. Initial technical spikes

Before investing heavily in the frontend, the team should investigate the highest-risk technical areas.

| Spike | Required investigation |
|---|---|
| SQL Server | TDS driver support, authentication, types, TLS, cancellation and ODBC fallback |
| Tauri IPC | Large result throughput, serialization overhead and memory usage |
| Data representation | Exact decimals, 64-bit integers, BSON, binary and temporal values |
| Query cancellation | Real server-side behavior across engines |
| SSH tunneling | Authentication, host verification, lifecycle and TLS through tunnels |
| Credential storage | macOS, Windows and Linux behavior |
| AI subscriptions | Officially supported authorization, eligibility and tool calling |
| MCP | STDIO integration, secure local IPC, client grants and approvals |
| Plugins | External process protocol, version negotiation and trust boundaries |
| Desktop distribution | Native builds, bundled dependencies and WebView compatibility |
| DuckDB | Packaging, blocking operations, local analytics and memory usage |
| SQL intelligence | Dialect-aware statement boundaries and schema autocomplete |

Each spike should produce a small executable demonstration, automated tests where practical, documented findings and a recommendation.

Do not consider a library validated merely because it compiles or successfully connects to a database.

For example, the SQL Server spike should demonstrate real queries, native types, errors, multiple results and cancellation where supported.

## 7. Database driver implementation strategy

PostgreSQL will be the reference relational implementation.

However, MongoDB and Redis must be introduced early enough to ensure the shared contracts do not become fundamentally SQL-centric.

### POC driver expectations

| Database | Minimum POC functionality |
|---|---|
| PostgreSQL | Full reference vertical slice: metadata, queries, transactions, editing, plans, ER diagrams, schema diff and backup |
| MySQL | Queries, metadata, transactions, editing and destination for data transfer |
| MariaDB | Independent engine detection, metadata, queries, typed results and basic editing |
| SQL Server | Authentication, metadata, T-SQL execution, typed results and documented transaction/cancellation behavior |
| SQLite | Open/create local database, metadata, queries, editing and transactions |
| MongoDB | Collections, document browsing, filtering, document editing and basic aggregation |
| Redis / Valkey | Key discovery, value inspection/editing, TTL and native data structures; test both products |
| DuckDB | Local database, analytical queries and Parquet processing |

V1 will expand these implementations to professional management capabilities appropriate to each engine.

Do not advertise complete engine support solely because a connection can be established.

### Driver capability model

Each driver must communicate:

- Supported query languages.
- Available object types.
- Transaction support.
- Query cancellation support.
- Streaming capabilities.
- Supported native data types.
- Metadata availability.
- Administration capabilities.
- Backup and restore capabilities.
- Available authentication mechanisms.
- Engine version and relevant configuration.
- Features unavailable because of missing permissions.

The frontend should adapt to these capabilities.

Unsupported operations must return structured errors rather than silently succeeding.

The driver SDK must include a reusable conformance test suite so future contributors can implement additional database engines with predictable behavior.

## 8. Query execution and data correctness

Data correctness is more important than convenience or apparent performance.

The application must preserve:

- Exact decimal values.
- Signed and unsigned 64-bit integers.
- Database-specific timestamps and timezone semantics.
- Null values.
- Binary data.
- JSON and BSON values.
- Arrays and specialized native types.

JavaScript numbers must not be used as the universal representation of database numeric values.

The team must establish a lossless typed wire format between Rust and TypeScript.

### Query execution contract

Every execution should have an identifiable lifecycle.

```text
Created
  -> Queued
  -> Running
  -> Streaming results
  -> Completed / Failed / Cancelled / Outcome unknown
```

A cancellation request does not prove that the database server cancelled the operation.

Similarly, losing a network connection during a write operation does not establish whether the database committed or rejected it.

The UI and audit system must report uncertain outcomes honestly.

Never automatically replay an interrupted write without establishing that doing so is safe.

### Result processing

The Rust core should own result streams and result storage.

The frontend should consume bounded result pages and render only visible rows and columns.

```text
Database cursor
    -> Bounded Rust batches
    -> Result store
    -> Paged IPC
    -> Virtualized data grid
```

The team should benchmark Arrow-based result storage and IPC alternatives before selecting the final implementation.

Large result sets must not be loaded into a single JavaScript object or transferred through a single unrestricted IPC response.

Enforce limits by both row count and byte size.

## 9. Session management

Database connections and database sessions are related but distinct concepts.

A connection profile describes how to access a database.

A session represents an active database interaction with its own transaction and engine-specific state.

Different features should use independent sessions when appropriate:

| Session | Purpose |
|---|---|
| Metadata | Schema and database exploration |
| Query editor | Interactive statements and transactions |
| Data browser | Table or document exploration |
| Background job | Backup, export and migration |
| Monitoring | Server activity and statistics |
| AI read | Restricted AI operations |
| Approved AI write | Explicitly authorized mutation |

The system must preserve transaction state, temporary tables and session variables for the appropriate editor or operation.

Connection pooling must not silently replace a session with an active transaction.

The team should establish early ownership rules for sessions, cancellation handles, result streams, connection generations and cleanup.

## 10. Security requirements from the first implementation

Security must not be postponed until the end of the POC.

The initial PostgreSQL vertical slice should already use the same security principles required by the final product.

### Mandatory requirements

- Store secrets using native credential storage.
- Never expose credentials to the frontend.
- Never disclose credentials to AI providers or MCP clients.
- Verify TLS certificates and SSH host keys by default.
- Use parameterized queries for application-generated data mutations.
- Escape identifiers using the selected database dialect.
- Treat imported workspace files and database content as untrusted.
- Restrict Tauri permissions and IPC commands.
- Validate inputs in Rust even when they have already been validated in React.
- Maintain explicit authorization boundaries.
- Redact sensitive values from logs and diagnostic reports.
- Avoid automatic execution of imported jobs, scripts or plugins.

Production connections should have visible environment indicators and more restrictive defaults.

Manual DBA operations must remain possible where the database user has permission, while AI operations are subject to additional policies.

### AI authorization

AI security must not depend exclusively on classifying SQL statements.

Even a SELECT statement can invoke functions or produce external side effects.

Where possible, use restricted database identities and database-enforced read-only sessions.

For engines where sufficiently reliable read-only enforcement is unavailable, expose safe structured operations instead of unrestricted AI query execution.

AI must not reuse privileged interactive DBA sessions.

### Human approval

Every AI write must be associated with an immutable operation proposal.

Approval must bind:

- Requesting AI client.
- Target connection and database.
- Relevant connection and policy revisions.
- Exact SQL or structured command.
- Bound parameter values.
- Operation constraints.
- Expiration time.
- Single-use authorization.

If any relevant property changes, the approval becomes invalid.

The AI agent must not be able to approve its own operation.

Production AI writes are disabled by default and require explicit enablement before individual approvals can be issued.

## 11. Expected desktop experience

The workbench should feel like a modern professional development application.

It should have its own interaction design rather than reproduce the conventions of existing database tools.

The primary workspace should contain:

- Left-side database explorer.
- Central dockable editor area.
- Multiple independent tabs.
- Query results and execution messages.
- Transaction and connection indicators.
- Background operation activity.
- Optional contextual AI panel.
- Global command palette.
- Application and connection settings.

The POC should support a cohesive dark and light theme, keyboard shortcuts, resizable panels and persistent workspace layout.

Use existing, mature UI components where practical.

Do not spend significant engineering time building custom component libraries before validating the product.

### UX quality requirements

The user must always understand:

- Which database they are connected to.
- Which environment they are operating against.
- Which statement will execute.
- Whether a transaction is active.
- Whether pending edits have been committed.
- Whether an operation is running, completed or failed.
- Whether an AI action requires approval.
- Whether a database change may be destructive.

Professional functionality should be discoverable without making ordinary query execution unnecessarily complicated.

## 12. AI implementation strategy

The AI subsystem is an important product differentiator, not merely an additional chat interface.

The team must implement a shared tool catalog that can be consumed by both embedded AI and external MCP clients.

```text
Embedded AI assistant
         |
         +------> Shared application tools
         |                 |
External MCP client        v
         |         Authorization engine
         +-----------------+
                           |
                           v
                  Database services
```

The embedded agent should support progressive context discovery, streaming responses, tool calls, bounded execution, cancellation and human approval.

The user should be able to inspect:

- Selected provider and model.
- Database context provided to the model.
- Tools invoked by the agent.
- Relevant tool results.
- Proposed SQL and database changes.
- Pending approval requests.

### Provider implementation order

| Priority | Integration |
|---|---|
| POC | At least one real embedded provider supporting tool calls |
| POC | External Claude Desktop or Codex through MCP |
| POC spike | Official eligible ChatGPT subscription integration |
| V1 | OpenAI API |
| V1 | Anthropic API |
| V1 | Ollama |
| V1 | LM Studio |
| V1 | Additional compatible providers |

Provider integrations must remain independent of the core agent runtime.

Existing subscriptions should only be supported through documented and officially permitted mechanisms.

The engineering team must verify actual provider eligibility before committing to authentication implementation.

Do not extract authentication tokens from other applications or rely on undocumented consumer endpoints.

If a subscription integration is unavailable, continue implementing the AI architecture through officially supported API access or local models.

### Minimum intelligent workflows

The POC must demonstrate that an agent can:

1. Discover an authorized database connection.
2. Inspect relevant database metadata.
3. Understand an existing query.
4. Retrieve an execution plan or relevant statistics.
5. Propose an improvement.
6. Open the proposal in the application.
7. Wait for human approval.
8. Execute the approved operation.
9. Verify and explain its result.

The agent must perform real operations using application tools rather than merely simulate the workflow through generated text.

## 13. MCP implementation expectations

The MCP server should be distributed as an independent executable:

```text
datastratum-mcp
```

It should implement STDIO transport and communicate with the running desktop application through authenticated local IPC.

The desktop application retains ownership of credentials, database sessions, connection grants and approval requests.

External AI clients should not establish independent privileged database connections through the MCP executable.

### Minimum POC tools

| Tool | Responsibility |
|---|---|
| list_connections | Discover authorized connections |
| get_connection_capabilities | Determine supported operations |
| list_objects | Discover database objects |
| describe_object | Retrieve structure |
| get_relationships | Explore relationships |
| execute_read_query | Execute restricted reads |
| explain_query | Analyze query plans |
| compare_schemas | Identify structural differences |
| propose_migration | Prepare a migration |
| propose_data_changes | Prepare mutations |
| request_execution | Request human approval |
| get_approval_status | Inspect approval state |
| get_job_status | Inspect long-running operations |
| open_in_editor | Open generated SQL or proposals |

Every tool must enforce authorization independently.

Hiding an unauthorized tool from the available tool list is not sufficient protection.

The MCP bridge must return an appropriate error when the desktop application is not running.

External clients must receive individually revocable grants.

## 14. Plugin implementation expectations

The POC should prove that DataStratum can be extended by developers who are not part of the core project.

Implement a small but functioning external plugin protocol with:

- Version negotiation.
- Manifest validation.
- Capability discovery.
- Structured requests and responses.
- Progress reporting.
- Error handling.
- Cancellation where applicable.
- Explicit installation and trust decisions.

The demonstrator plugin should be independently buildable and installable without recompiling the desktop application.

A custom export formatter or small database-driver integration would be a suitable demonstrator.

Do not implement a centralized plugin marketplace.

Native executable plugins must be explicitly trusted unless genuine operating-system sandboxing is implemented.

A manifest declaring filesystem or network restrictions does not establish that those restrictions are enforced.

## 15. Development infrastructure

Contributors should be able to reproduce the project locally without relying on private infrastructure.

Docker Compose should provide database fixtures and development services.

### Proposed profiles

| Profile | Purpose |
|---|---|
| core | PostgreSQL development and staging |
| relational | PostgreSQL, MySQL, MariaDB and SQL Server |
| nosql | MongoDB, Redis and Valkey |
| full | All compatible database services |
| ai | Optional local AI provider |
| network | SSH bastion and network failure simulation |

SQLite and DuckDB should use deterministic local fixture files.

The desktop application itself should run natively on the host operating system.

Development infrastructure should include pinned image versions, configurable ports, loopback-only exposure, health checks, seed scripts and cleanup scripts.

SQL Server testing on Apple Silicon should use a supported external x64 environment or CI runner where necessary.

### Expected developer commands

The repository should eventually provide documented equivalents of:

```bash
pnpm install
docker compose --profile core up -d
pnpm fixtures:seed
pnpm tauri dev

cargo test --workspace
pnpm test
pnpm test:drivers
pnpm lint

pnpm tauri build
```

These are proposed developer interfaces. Implement and document their actual behavior.

A new contributor should be able to clone the repository, start the development databases, seed data and launch the application without extensive manual configuration.

## 16. Demonstration dataset

Use a realistic, deterministic synthetic e-commerce dataset.

The large fixture profile should include:

| Entity | Records |
|---|---:|
| Customers | 100,000 |
| Products | 10,000 |
| Orders | 1,000,000 |
| Order items | 3,000,000 |
| Payments | 1,000,000 |
| Inventory | 50,000 |
| MongoDB activity events | 250,000 |
| Redis/Valkey keys | 10,000 |

Smaller profiles should support rapid development and CI.

The dataset must deliberately exercise difficult database behaviors:

- High-precision decimals and large integers.
- Nullable columns.
- Composite primary keys.
- Tables without primary keys.
- Foreign keys and unique constraints.
- Views and stored functions.
- Large text and binary values.
- JSON and BSON documents.
- Different timestamp types.
- Quoted and case-sensitive identifiers.
- Concurrent record updates.
- Different database privileges.

The PostgreSQL staging fixture must intentionally differ from the development fixture.

For example, staging could lack a column, contain an outdated index and have a different constraint.

This provides a reproducible demonstration of schema comparison, migration planning and verification.

## 17. Implementation milestones

### M0 — Repository and engineering foundation

Establish the monorepo, Apache 2.0 licensing, CI, initial ADRs, development infrastructure and native Tauri shell.

Deliverables:

- Public repository structure.
- Development documentation.
- Working desktop shell.
- Docker Compose profiles.
- Deterministic fixture generation.
- Cross-platform build pipeline.
- Initial security threat model.

Exit condition: the application builds on all three target desktop operating systems.

### M1 — First complete database vertical slice

Implement PostgreSQL connectivity, credential storage, sessions, metadata discovery, execution, result streaming, transactions and cancellation.

Build the minimum frontend needed to exercise these capabilities.

Exit condition: a user can securely connect to PostgreSQL, explore its schema, execute real SQL and inspect typed results.

### M2 — Professional query and data workbench

Implement Monaco integration, SQL completion, virtualized grid, pagination, filtering, staged editing, transactions, query history and operation activity.

Exit condition: a user can explore and edit a large database without freezing the application or losing data precision.

### M3 — Multi-engine architecture

Expand the driver SDK and implement all remaining V1 database families.

Introduce MongoDB and Redis prototypes before finalizing the driver abstraction.

Exit condition: every agreed database family is represented by a working driver, with capability discovery and documented conformance results.

### M4 — Professional database engineering tools

Implement ER reverse engineering, PostgreSQL schema snapshots and comparison, migration planning and verification, cross-engine transfer, import/export, native PostgreSQL backup and basic charts.

Exit condition: the application performs real professional database administration and migration workflows.

### M5 — AI, MCP and security

Implement the provider abstraction, shared tool catalog, embedded AI agent, external MCP server, context management, authorization and interactive approvals.

Exit condition: an embedded AI provider and an external MCP client perform real authorized operations, and unauthorized operations are rejected.

### M6 — Extensibility and portability

Implement portable workspaces, CLI, local scheduling and an external plugin demonstrator.

Exit condition: the same workspace can be reused across platforms, a saved job can execute while the application runs, and an external plugin can be installed independently.

### M7 — Validation and hardening

Execute conformance, security, performance and cross-platform tests.

Resolve critical defects and document known limitations.

Exit condition: acceptance criteria pass or any remaining exception is explicitly documented and accepted by the maintainers.

### M8 — Integrated POC release

Produce native installers, a complete demonstration environment, architecture documentation, benchmark evidence and a reproducible demonstration guide.

Exit condition: another engineer can independently reproduce all required POC scenarios.

## 18. Parallel implementation workstreams

Once the shared contracts are stable, work should proceed across the following streams.

| Workstream | Ownership |
|---|---|
| Core architecture | Domain, application services, contracts, sessions and result storage |
| Database integrations | Drivers, metadata, native types and conformance |
| Frontend | Workbench, explorer, editor, grid and visual tools |
| Database engineering | Schema modeling, diff, migration, transfer and backup |
| AI and MCP | Provider adapters, tools, context, local bridge and approvals |
| Extensibility | CLI, workspaces, jobs and plugins |
| Quality | Integration infrastructure, security tests, performance and packaging |

These streams do not necessarily represent separate full-time developers.

A small team or AI-assisted implementation process may work across multiple streams.

There must be clear ownership of shared contracts so parallel contributors do not invent incompatible abstractions.

## 19. Testing and performance expectations

Testing should be implemented alongside features.

Do not postpone integration tests until the end of development.

### Proposed performance targets

| Metric | Initial target |
|---|---|
| Cold startup | Approximately 2 seconds |
| Idle memory | Approximately 150 MB, including WebView processes |
| Core installer | Approximately 50 MB |
| Open workspace tabs | 50 or more |
| Active connections | 20 or more, with bounded resources |
| Dataset browsing | At least 1 million rows |
| Large exports | Streaming and bounded memory |
| UI responsiveness | Maintained during long-running operations |

These targets are engineering objectives, not existing benchmarks or unconditional release requirements.

The team should measure them on documented reference hardware and report results independently for each supported platform.

Any revised target must be justified by measured evidence.

### Mandatory test categories

- Rust unit and property-based tests.
- Real database integration tests.
- Database driver conformance tests.
- Frontend component tests.
- End-to-end workflow tests.
- Native desktop smoke tests.
- Security regression tests.
- Performance benchmarks.
- Network failure and cancellation tests.
- Application crash and recovery tests.

Mocks are useful for isolated unit tests.

They are not sufficient evidence of database interoperability or POC completion.

## 20. Mandatory POC demonstrations

The final POC must demonstrate the following scenarios.

### Scenario 1 — Unified database workbench

Connect to all eight database families and explore their native object types.

### Scenario 2 — Large dataset management

Browse a million-row PostgreSQL table, filter and sort data, navigate relationships, stage changes, commit edits and export results.

### Scenario 3 — Schema synchronization

Compare PostgreSQL development and staging environments, generate a migration, review it, execute it and verify the resulting schema.

### Scenario 4 — Cross-database transfer

Transfer 100,000 customer records from PostgreSQL to MySQL and verify counts and supported value equivalence.

### Scenario 5 — Embedded AI database engineer

Ask the embedded AI assistant to investigate a slow query, inspect the schema and execution plan, propose an index and execute it only after approval.

### Scenario 6 — External AI interoperability

Connect Claude Desktop or Codex through MCP, discover authorized database objects, compare schemas and open a migration proposal in DataStratum.

### Scenario 7 — Security and authorization

Demonstrate that unauthorized queries, attempts to retrieve credentials, modified approvals, expired approvals, replayed approvals and AI self-approval are rejected.

Demonstrate that a valid approved staging operation succeeds.

### Scenario 8 — Local analytics

Export a dataset to Parquet, query it using DuckDB, combine it with another explicitly imported dataset and generate a chart.

### Scenario 9 — Community extensibility

Install and execute an independently developed plugin without recompiling the application.

### Scenario 10 — Cross-platform portability

Open the same Git-compatible workspace on Windows, Linux and macOS, resolve credentials locally and execute the same saved query.

Every scenario must have documented prerequisites, reproducible steps and evidence of successful execution.

## 21. Definition of done

A feature is not complete merely because its implementation compiles.

A feature is complete when:

- It implements its intended real behavior.
- It respects the application architecture.
- It enforces relevant security policies.
- It handles expected failure scenarios.
- It reports errors accurately.
- It does not leak resources.
- It has appropriate automated tests.
- It has been exercised against real databases where applicable.
- Its documentation is updated.
- Its limitations are explicit.
- It has been reviewed.

A feature displayed in the UI but not implemented must be clearly identified as unavailable or experimental.

Do not leave nonfunctional buttons, silent placeholder implementations or simulated success responses in a release without clearly identifying them.

## 22. Open-source engineering practices

DataStratum must be designed for external contributors from its first public release.

Use clear module boundaries, public interfaces, documented extension mechanisms and reproducible development infrastructure.

The repository should contain:

```text
README.md
LICENSE
NOTICE
CONTRIBUTING.md
CODE_OF_CONDUCT.md
SECURITY.md
GOVERNANCE.md
CHANGELOG.md
AGENTS.md

docs/
  architecture/
  adr/
  rfc/
  development/
  driver-development/
  plugin-development/
  security/
  user-guide/
```

Use architectural decision records for important design choices.

Use public issues and RFCs to evaluate significant changes.

Implement automated dependency auditing, license compatibility checks, reproducible lockfiles, release checksums, an SBOM and signed distributions.

Never introduce a mandatory dependency on private project infrastructure.

Third-party integrations must comply with their respective licensing and redistribution requirements.

## 23. Instructions for AI-assisted implementation

When using Codex or another coding agent, provide both the foundational specification and this implementation directive as project context.

Maintain an AGENTS.md file containing repository-specific rules and references to the relevant architectural documentation.

AI implementation agents should:

1. Inspect the existing repository and architectural decisions.
2. Understand the requested milestone and acceptance criteria.
3. Identify affected contracts and dependencies.
4. Propose an implementation approach.
5. Implement a coherent vertical slice.
6. Add or update tests.
7. Execute relevant tests and builds.
8. Review security and error-handling implications.
9. Document decisions, limitations and remaining work.
10. Report actual results rather than assumptions.

Agents must not claim that a feature works unless it has been verified.

They must not silently weaken security controls to make an integration work.

When documentation conflicts with implementation, investigate the difference and update the relevant specification or ADR through review.

Avoid allowing several agents to independently modify the same foundational interfaces without coordination.

### Recommended agent roles

| Role | Responsibility |
|---|---|
| Architect | Establish contracts, ADRs and implementation plans |
| Implementer | Develop features and tests |
| Reviewer | Review correctness, security and architectural consistency |
| QA agent | Execute integration tests and demonstration scenarios |
| Mechanical agent | Formatting, documentation, repetitive migrations and maintenance |

Architecture and review should remain distinct responsibilities for high-risk changes, particularly database execution, credential management, permissions and AI authorization.

## 24. Initial implementation backlog

The following work should be considered the starting backlog.

| ID | Task |
|---|---|
| DS-001 | Initialize Apache 2.0 repository and governance |
| DS-002 | Bootstrap Tauri, React, TypeScript and Rust |
| DS-003 | Establish cross-platform CI |
| DS-004 | Create Docker Compose development profiles |
| DS-005 | Implement deterministic fixture generation |
| DS-006 | Define domain and application contracts |
| DS-007 | Define driver SDK and capability model |
| DS-008 | Define lossless database value representation |
| DS-009 | Implement credential vault abstraction |
| DS-010 | Implement PostgreSQL driver |
| DS-011 | Implement connection and session management |
| DS-012 | Implement streaming query execution |
| DS-013 | Implement result paging and cancellation |
| DS-014 | Build database explorer |
| DS-015 | Integrate Monaco SQL editor |
| DS-016 | Build virtualized result grid |
| DS-017 | Implement staged data editing |
| DS-018 | Validate MongoDB and Redis abstractions |
| DS-019 | Complete SQL Server feasibility spike |
| DS-020 | Define AI tool catalog and authorization policies |
| DS-021 | Implement initial AI provider |
| DS-022 | Implement local MCP bridge |
| DS-023 | Implement immutable approval mechanism |
| DS-024 | Expand driver conformance suite |
| DS-025 | Establish performance benchmark suite |

This backlog is not exhaustive. It establishes the critical path.

Subsequent milestones should be decomposed into independently reviewable implementation tasks once foundational contracts are stable.

## 25. Required POC deliverables

At the conclusion of the POC, the implementation team should deliver:

- Complete source code in the open-source repository.
- Native desktop installers.
- Reproducible development infrastructure.
- Database driver compatibility and conformance reports.
- Synthetic datasets and seed scripts.
- Documentation of the implemented architecture.
- Updated architectural decision records.
- Working embedded AI integration.
- Working external MCP integration.
- External plugin example and SDK documentation.
- Portable example workspace.
- CLI examples.
- Automated test suites.
- Security testing results.
- Performance benchmark results.
- Demonstration instructions.
- Documented limitations and outstanding risks.
- Recommended next steps for V1.

The maintainers should be able to evaluate the POC independently without relying on the original implementation team to explain undocumented behavior.

## 26. Scope boundaries

The following are intentionally outside the initial POC unless they become necessary to validate a fundamental architectural decision:

- Production-ready mobile applications.
- Centralized collaboration infrastructure.
- Proprietary cloud services.
- Centralized plugin marketplace.
- Full visual BI dashboard designer.
- Comprehensive stored procedure debugging.
- Advanced conceptual and logical data modeling.
- Transparent federation across arbitrary databases.
- Every historical database version.
- Complete Navicat Enterprise feature parity.

These exclusions are not necessarily permanent product limitations.

They exist to ensure that the POC concentrates on validating the architecture and the most valuable professional workflows.

## 27. Escalation criteria

The engineering team should escalate decisions that materially affect:

- Confirmed product principles.
- Database correctness or risk of data loss.
- Security and credential handling.
- AI subscription compliance.
- Open-source licensing.
- Mandatory infrastructure requirements.
- Support for an agreed database family.
- Cross-platform compatibility.
- Long-term architectural maintainability.
- POC acceptance criteria.

Ordinary implementation choices should be resolved by the responsible engineers and documented when necessary.

If an architectural hypothesis proves invalid, provide evidence and propose alternatives rather than concealing the limitation or building an unreliable workaround.

## 28. Final engineering directive

DataStratum should be approached as the foundation of a long-term open-source software product, not a disposable prototype.

The POC should be ambitious enough to demonstrate that we can compete with established database management platforms, while ensuring that the underlying architecture is technically sound.

Prioritize correctness, security, maintainability, performance and extensibility.

Use mature libraries wherever appropriate.

Validate difficult technical assumptions early.

Develop real end-to-end workflows instead of disconnected demonstrations.

Keep all first-party functionality free.

Preserve the local-first architecture.

Make AI an optional but powerful extension of the database workbench.

Build something that developers and database administrators would genuinely want to use every day.

**The central measure of success is whether the POC establishes an architecture that can evolve into DataStratum V1 and beyond without requiring a fundamental rewrite.**

Proceed with M0 and the initial technical spikes. Use the results to refine the implementation plan while preserving the established product direction.

---

*Navicat, DataGrip, DBeaver and other product names mentioned in this document are trademarks of their respective owners. DataStratum is an independent project and is not affiliated with or endorsed by them. The names are used only to describe feature benchmarks.*
