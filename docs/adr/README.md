# Architecture decisions

An architecture decision record (ADR) explains a decision about shared contracts, authorization, data semantics, process boundaries or platform support: its context, the alternatives and trade-offs, and how it was verified. A provisional decision needs recorded evidence before it becomes a public SDK commitment. Several related identifiers can share one record. ADR-001 to ADR-020 were reserved together at the start of the project; later records are numbered in order. To propose a new decision, follow the format of the existing records, add a row below, and submit it with the change it describes. [How to contribute](../../CONTRIBUTING.md#record-architecture-decisions)

| Decision | Status and evidence |
|---|---|
| ADR-001, ADR-002, ADR-003 | Local-first architecture, Tauri/React/Rust and shared-core dependency direction are adopted. [Desktop architecture](0001-local-desktop.md) |
| ADR-004, ADR-005, ADR-006, ADR-007 | Implemented initial contracts for three native data shapes, bounded result storage and PostgreSQL execution. Revision 2 of PostgreSQL file imports, which streams the source file, was accepted on 2026-12-19. Additional drivers and native IPC measurements will inform the SDK surface. [Native results and execution](0004-native-results.md) |
| ADR-008 | Implemented native password entry, OS and session-only storage, revision-bound profiles and verified PostgreSQL TLS with optional pinned SSH forwarding. [Credentials and transport](0008-credentials-and-transport.md) |
| ADR-009, ADR-013, ADR-014 | Portable file format, device-local trust and mappings, scheduled occurrences and out-of-process formatter protocol. [Workspaces, jobs and plugins](0009-workspaces-jobs-plugins.md) |
| ADR-010, ADR-012 | Provider context, disclosure and one-time native approval. [AI disclosure](0010-provider-disclosure.md) |
| ADR-011 | Local authenticated STDIO companion, per-session pairing, optional client-key reconnect and native PostgreSQL metadata grants. [External pairing and grants](0011-external-mcp-pairing.md) |
| ADR-015 | Implemented PostgreSQL schema snapshot format 1, scoped read-only collection, deterministic fingerprints and immutable local receipts. Migration planning and one-time application use a staging-bound writer and fresh-session verification. [Schema verification](0015-schema-verification.md) |
| ADR-016 | Adopted installed PostgreSQL tools for portable custom archives and an application-owned restore transaction. Revision 2, which streams the archive, was accepted on 2026-12-19. [Native utilities](0016-postgres-native-utilities.md) |
| ADR-017, ADR-019, ADR-020 | Platform packaging, measured certification and reusable core boundaries. [Desktop distribution](0017-local-release.md) |
| ADR-018 | Adopted Apache-2.0, maintainer-led governance and DCO contributor sign-off. [Repository governance](../../GOVERNANCE.md) |
| ADR-021 | Adopted one restricted read service for client-submitted SQL: a dedicated session per statement, native read-only enforcement per engine, statement digests with one audit event per call, and expiring per-client, per-connection MCP query grants with operator release. [Restricted read service](0021-restricted-read-service.md) |
| ADR-022 | Implemented several open connections in one window, each in its own native workspace. Every command names one workspace, and background grants resolve only their own session. [Sessions, transactions and open connections](0022-sessions-and-transactions.md) |
| ADR-023 | Saved server profiles and database-scoped work in a shared Explorer. [Server profiles and Explorer](0023-server-explorer.md) |
| ADR-024 | Local assistant setup, scoped database sharing, session discovery and human review of navigation and draft requests. [AI integrations](0024-ai-integrations.md) |
| ADR-025 | Operator-selected duration, verified reconnection, explicit administrator consent and restricted SELECT for elevated accounts. [Assistant grant lifetime](0025-assistant-grant-lifetime.md) |
| ADR-026 | A temporary sample shop uses the standard SQLite workbench, with a private file the desktop creates and removes. [Sample shop](0026-sample-shop.md) |
| ADR-027 | Optional assistant sign-in over loopback HTTP with OAuth, operator-chosen trust, and separate database access for each session. Built for macOS and Linux. Remembered database access for trusted assistants is not built. [Trusted assistants](0027-trusted-assistants.md) |
| ADR-028 | Proposed: relational transfers read one consistent source snapshot twice, checking first and writing by verified key range, instead of saving the source to disk. Only the review-time refusal from source statistics is built. [Transfers without a source copy](0028-transfer-without-a-source-copy.md) |
| ADR-029 | Local instructions and explicit, topic-restricted browser navigation to the public [user guide](0029-user-guide.md). |
