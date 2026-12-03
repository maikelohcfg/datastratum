# ADR-021 · Restricted read service and client-submitted SQL

Status: Accepted · 2026-12-03 · Workstream S3

## Context

Foundation §16.2 allows an AI client to run read SQL only when the engine itself enforces read-only access. Parsing the SQL is not enough. Before this decision, external MCP clients reached data only through desktop-generated statements: a metadata grant, one reviewed row window, or a plan estimate of a generated query. Clients asked to submit their own `SELECT`s. That needs one reusable service that the desktop, the embedded assistant and later engines can share. It must bound every result and leave the operator in control of what leaves the device.

## Decision

### One service, native enforcement

`datastratum_application::restricted_read` is the only entry point for caller-supplied SQL.

- **Dedicated session.** The caller opens a fresh, authenticated session for each call, and the service consumes it. It is never an editor session and is never reused. Session settings, advisory locks, temporary objects and prepared statements end with it.
- **Admission is not the boundary.** The service bounds the text to 16 KiB and rejects scripts with the dialect's `sql-text` segmenter. It also rejects bind parameters. Admission exists for clear errors. Every engine still prepares exactly one statement natively.
- **Statement digest.** The exact submitted bytes are hashed as `sha256:<hex>`. The audit journal and the client refer to the statement only by this digest.
- **Audit.** Each call writes exactly one event: client, connection id and revision, operation, digest, row count, truncation and outcome, with the native code. If the event cannot be written, the result is withheld.

### Per-engine enforcement

| Engine | Enforcement |
|---|---|
| PostgreSQL | `BEGIN … READ ONLY` with a snapshot taken first, so writes, DDL, `nextval`/`setval`, locking clauses, data-modifying CTEs and `SECURITY DEFINER` writers fail with 25006, and `SET TRANSACTION READ WRITE` or `set_config('transaction_read_only', …)` fail with 25001. The extended protocol prepares one statement (42601 for more). `statement_timeout`, `lock_timeout`, `idle_in_transaction_session_timeout` and `client_connection_check_interval` are set locally. A client deadline sends a native cancel when a statement resets its own timeout. After the statement, the transaction start time, the read-only flag and both identities must be unchanged, so `COMMIT`, `ROLLBACK`, `COMMIT AND CHAIN`, `END` and role switches withhold the result. The login must run as itself (`current_user = session_user`) and must not be a superuser or able to become one. |
| MySQL 8.4 / MariaDB 11.4 | `SET SESSION TRANSACTION READ ONLY` plus `START TRANSACTION READ ONLY` (1792/25006 for writes, DDL and modifying routines). Server-side prepare accepts one statement. `MAX_EXECUTION_TIME` on MySQL and `max_statement_time` on MariaDB bound execution. Cancellation uses `KILL QUERY` on a separate verified connection. `sql_select_limit` stops the server one row past the cap. The server status flags after the statement must still report a read-only transaction. |
| SQLite | A read-only file handle and `PRAGMA query_only`. An authorizer allows only SELECT, READ, FUNCTION and RECURSIVE and denies `load_extension`. The prepared statement must be `readonly()`. A progress handler interrupts at the deadline or on cancellation. No ATTACH. |
| MongoDB, Redis, Valkey | No SQL. Structured reads only, through their existing typed tools. |
| SQL Server | Not supported by this service. |

### Limits

Each statement is capped at 200 rows (lower if the grant asks), a byte cap between 1 KiB and 256 KiB (64 KiB by default) and 1–30 seconds. Truncation is reported explicitly as `rows` or `bytes`. Values use the shared typed, lossless `Value` encoding: 64-bit integers and decimals travel as strings. An estimated plan is limited to 64 KiB and never executes the statement.

### MCP grants

- **Scope and lifetime.** A grant covers one paired client, its single live bridge session, and one saved connection id, revision and authority. It lasts 15 or 60 minutes and ends with the session.
- **Review before granting.** The operator inspects the connection natively first: login, effective role, superuser status, write-capable privileges and assumable roles.
  - Superusers, and logins that can become one, are refused.
  - Logins with write privileges need a separate acknowledgement.
  - Production connections are excluded until the operator enables that exact revision. Disabling revokes its grants.
- **Tools.** `execute_read_query` and `explain_query` accept `{grant, sql}`. `list_sql_grants` and `get_query_result` complete the flow.
  - By default each result waits for the operator to release or decline it. The client receives only a pending receipt with the statement digest.
  - A grant may opt in to automatic release within its caps.
  - Refusals cross to the client as error kind, SQLSTATE and native code, never the native message.
- **Delivery.** A released result is marked delivered only after the companion flushes it to STDOUT. Revocation, expiry, disabling production access or a closed session cancels a running statement and withdraws pending and released-but-unsent results. A changed connection profile makes the grant stale at its next call. A dispatched result whose flush receipt is lost becomes `uncertain`.
- **Writes are unchanged.** They remain limited to the reviewed staging-cell proposal flow.

## Consequences

- **Grants survive role changes on purpose.** PostgreSQL submitted SQL runs as the saved login, not under `SET ROLE`, because a statement could reset the role. The operator therefore saves a least-privilege login for SQL grants.
- **The operator decides on exposure.** A non-superuser login with broad `SELECT` can read everything it is granted. Review shows the role so the operator can decide before granting.
- **Some side effects are bounded rather than refused.**
  - MySQL/MariaDB allow `CREATE TEMPORARY TABLE`, `GET_LOCK()` and locking reads inside read-only transactions. These end with the discarded session and the time limit.
  - PostgreSQL advisory locks end with the session.
- **Production enablement is held in memory.** It resets when the desktop restarts.
- **SQLite has no MCP SQL grants.** SQLite files are not saved profiles, so the service supports them but no MCP grant targets them.
- **Released data cannot be recalled.** Once released, the client may keep a result. Revocation stops later deliveries only.
