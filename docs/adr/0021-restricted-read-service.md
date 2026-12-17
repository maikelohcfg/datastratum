# ADR-021 · Restricted read service and client-submitted SQL

[ADR-025](0025-assistant-grant-lifetime.md) updates grant duration, result handling and account eligibility for explicitly approved external MCP grants.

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
| PostgreSQL | `BEGIN … READ ONLY` with a snapshot taken first, so writes, DDL, `nextval`/`setval`, locking clauses, data-modifying CTEs and `SECURITY DEFINER` writers fail with 25006, and `SET TRANSACTION READ WRITE` or `set_config('transaction_read_only', …)` fail with 25001. The extended protocol prepares one statement (42601 for more). `statement_timeout`, `lock_timeout`, `idle_in_transaction_session_timeout` and `client_connection_check_interval` are set locally. `statement_timeout` restarts with each protocol Execute, so before each 16-row batch it is set to what remains of one deadline for the whole statement. A client deadline sends a native cancel when a statement resets its own timeout. After the statement, the transaction start time, the read-only flag and both identities must be unchanged, so `COMMIT`, `ROLLBACK`, `COMMIT AND CHAIN`, `END` and role switches withhold the result. `COMMIT PREPARED` and `ROLLBACK PREPARED` fail natively with 25001 inside the transaction. The login must run as itself (`current_user = session_user`) and must not be a superuser or able to become one. A login that can use the server file and program roles is ineligible too, and so is a member of `pg_read_all_stats` or `pg_monitor`, which can read every session's statement text in `pg_stat_activity`. A login that can read the account table's password hashes is ineligible as well: SELECT on any column of `pg_authid`, `pg_shadow` or `pg_user_mapping`, which `pg_read_all_data` grants, held by the login or any role it can assume. |
| MySQL 8.4 / MariaDB 11.4 | `SET SESSION TRANSACTION READ ONLY` plus `START TRANSACTION READ ONLY` (1792/25006 for writes, DDL and modifying routines). Server-side prepare accepts one statement. `MAX_EXECUTION_TIME` on MySQL and `max_statement_time` on MariaDB bound execution. Cancellation uses `KILL QUERY` on a separate verified connection. `sql_select_limit` stops the server one row past the cap. On every path, including a result truncated by a cap, the session is checked after the statement: the server status flags and `@@session.transaction_read_only` must still report a read-only transaction on the same thread. Otherwise the result is withheld. EXECUTE on a routine counts as a write-capable privilege in the review, because a stored procedure can end the read-only transaction and commit its own. An account with PROCESS, REPLICATION CLIENT, REPLICATION SLAVE, or MariaDB's BINLOG MONITOR, SLAVE MONITOR or REPLICA MONITOR is ineligible, because those privileges read other accounts' statement text or the binary log. So is an account with SELECT on all databases, or on any part of `mysql`, `sys` or `performance_schema`, including through a wildcard schema grant: the `sys` views run with the caller's privileges over `performance_schema` and show other accounts' running statements, and `mysql.user` holds password hashes. This is decided by privilege, so no view name needs to be screened. Restricted-read connections accept packets up to 1 MiB, four times the largest byte cap, so the byte cap decides whether a row is returned or the result truncated. A row above 1 MiB fails as `too_large`. |
| SQLite | A read-only file handle and `PRAGMA query_only`. An authorizer allows only SELECT, READ, FUNCTION and RECURSIVE and denies `load_extension`. The prepared statement must be `readonly()`. A progress handler interrupts at the deadline or on cancellation. No ATTACH. |
| MongoDB, Redis, Valkey | No SQL. Structured reads only, through their existing typed tools. |
| SQL Server | Not supported by this service. |

### Restricted SELECT for elevated identities

An explicitly approved elevated identity runs `restrictedSelect` ([ADR-025](0025-assistant-grant-lifetime.md)): a positive SELECT grammar whose relation names are bound and checked natively before the statement is prepared. The server must read the submitted text exactly as the grammar did.

- **Client character set (MySQL/MariaDB).** Every restricted read, ordinary or elevated, runs `SET NAMES utf8mb4` and confirms `character_set_client`, `character_set_connection` and `character_set_results` before any submitted or generated text is sent. Otherwise the result is withheld. A server can force a multibyte client character set such as GBK, Big5 or SJIS on every login without SUPER or CONNECTION_ADMIN with `init_connect='SET NAMES gbk'`, or ignore the driver's choice with `skip-character-set-client-handshake`. In those character sets the last byte of a UTF-8 character and the following backtick or quote form one character. Before this check, MySQL 8.4.13 and MariaDB 11.4.8 ran ``SELECT 1 AS `中`, ` , LOAD_FILE('/etc/passwd') AS f #` `` under a forced GBK client character set: the grammar saw two names, and the server called `LOAD_FILE`. `sql_mode` is not checked: the grammar refuses double quotes and backslashes, so `ANSI_QUOTES` and `NO_BACKSLASH_ESCAPES` cannot change how its text is read.

### Defence in depth, not the boundary

These checks refuse statements before they reach the engine. They narrow what a client can try, but the guarantee is still the engine's.

- **MySQL/MariaDB keyword admission.** Only statements whose first keyword, after comments, whitespace and opening parentheses, is `SELECT`, `WITH`, `SHOW`, `EXPLAIN`, `DESCRIBE`/`DESC`, `TABLE` or `VALUES` are admitted. Optimizer hints (`/*+ … */`) and executable comments (`/*!`, `/*M!`) are refused anywhere in the statement, even inside a string literal, because a hint such as `MAX_EXECUTION_TIME(…)` or `SET_VAR(…)` replaces the session's execution limits for that statement. The application's admission step already refuses them outside string literals; the engine screen refuses them for any caller of the engine API. MariaDB's `SET STATEMENT … FOR` begins with `SET` and is refused like any other `SET`. Unterminated comments are refused. `EXPLAIN FOR CONNECTION` (also with `FORMAT`, `DESCRIBE` or `DESC`), `SHOW EXPLAIN FOR` and `SHOW ANALYZE FOR` are refused because they report another session's running statement. MySQL 8.4 already refuses `EXPLAIN FOR CONNECTION` at prepare (1295); MariaDB 11.4 prepares all three. For the same reason any statement containing `processlist` or `performance_schema` (case-insensitive, anywhere in the text), `SHOW ENGINE`, `SHOW BINLOG EVENTS` and `SHOW RELAYLOG EVENTS` are refused: without PROCESS an account still sees the statement text of its own other sessions. The keyword screen also stops `CALL`. A stored procedure may end the read-only transaction and commit its own read-write transaction, and the post-statement check detects that only after the commit. Stored functions reachable from `SELECT` cannot commit, so the read-only transaction still decides for admitted statements. For `CALL`, the screen and the review are the controls: a login with EXECUTE is reported as write-capable, and a login without EXECUTE removes the path.
- **PostgreSQL refused names.** These statements are refused:
  - statements naming `pg_terminate_backend`, `pg_cancel_backend`, `pg_reload_conf`, `pg_rotate_logfile` or `pg_promote`;
  - statements naming a built-in that runs a query passed as text or reads a relation named at run time: `ts_stat`, `ts_rewrite` and any name containing `_to_xml` (`query_`, `cursor_`, `table_`, `schema_` and `database_to_xml`, with their `…schema` variants), plus `xpath_table` from the xml2 extension. Casts to `regclass` and `to_regclass` are not refused: they are common in ordinary catalog reads, and with these functions refused no built-in reads a relation's rows through them;
  - statements naming `dblink…`, which opens another connection that is not read-only;
  - statements naming `pg_stat_activity`, `pg_stat_get_activity`, `pg_stat_get_backend_activity` or `pg_stat_statements`, which show other sessions' statement text (every login sees its own other sessions there);
  - statements containing a Unicode-escape identifier or string (`U&"…"`, `U&'…'`), which can spell any name without containing it;
  - `PREPARE`, including `PREPARE TRANSACTION`.

  The match is a case-insensitive substring of the statement text. On both engines, a refusal by these screens counts toward a grant's failure budget like any other refusal, even when the name appears only in a string literal or an alias. `E'…'` strings are not refused. Their escapes only produce values, and a value runs as SQL only through a function that runs query text. Such a function would accept a name built by concatenation anyway.

  **This screen is a safeguard that a determined caller can still get around.** An extension, or a function the login can already call that runs dynamic SQL (a PL/pgSQL `EXECUTE`, for example), reaches the same functions. Before the Unicode-escape and query-text checks were added, a reviewer ended another session of the same login with `U&"pg_terminate_backen\0064"(pid)` and with `ts_stat('SELECT … pg_terminate_' || 'backend(pid) …')`. The real control is the review warning together with revoking EXECUTE on `pg_terminate_backend` and `pg_cancel_backend`. See Consequences.

### Limits

Each statement is capped at 200 rows (lower if the grant asks), a byte cap between 1 KiB and 256 KiB (64 KiB by default) and 1–30 seconds. Truncation is reported explicitly as `rows` or `bytes`. Every engine decodes rows as they arrive and stops at either cap. PostgreSQL executes the portal in 16-row batches, so the server stops within one batch of the byte cap. MySQL/MariaDB kill the statement once a cap is reached. SQLite stops stepping. One row is still received whole before its size is checked; on MySQL/MariaDB that row is at most 1 MiB, the connection's packet limit. Values use the shared typed, lossless `Value` encoding: 64-bit integers and decimals travel as strings. An estimated plan is limited to 64 KiB and never executes the statement.

### MCP grants

- **Scope and lifetime.** A grant covers one paired client, its single live bridge session, and one saved connection id, revision and authority. It lasts 15 or 60 minutes and ends with the session.
- **Review before granting.** The operator inspects the connection natively first: login, effective role, superuser status, write-capable privileges and assumable roles.
  - Superusers, and logins that can become one, are refused.
  - Logins that can read other accounts' statement text or the binary log are refused, and the review says so.
  - Logins with write privileges need a separate acknowledgement.
  - Production connections are excluded until the operator enables that exact revision. Disabling revokes its grants. Enablement is not saved: it lasts until the desktop restarts, and the workspace says so next to the setting.
- **Tools.** `execute_read_query` and `explain_query` accept `{grant, sql}`. `list_sql_grants` and `get_query_result` complete the flow.
  - By default each result waits for the operator to release or decline it. The client receives only a pending receipt with the statement digest.
  - A grant may opt in to automatic release within its caps.
  - Refusals cross to the client as error kind, SQLSTATE and native code, never the native message.
  - **Held failure codes.** Error codes can carry data: a statement can choose to fail, or which error to raise, from a value the operator has not released. Under per-result review, a failed statement therefore returns only `held_for_review`. Its codes wait with the pending item, and the operator releases or declines them like a result. Held failures count toward the four undecided results per grant.
  - **Failure budget.** After eight failures a review-mode grant is suspended. Calls are refused, the client no longer lists it, and its pending items stay reviewable. Only the operator can resume it, with a fresh budget, or revoke it. What counts is decided by phase, not by error code, because a statement can choose which error it raises. A failure before the client's statement reaches the server does not count: opening the dedicated connection, a closed desktop connection, beginning the read-only transaction, the eligibility check, and a failed audit write. Every failure from prepare onwards counts, whatever its kind or native code, including a row over the packet limit, a lost connection or a server shutdown during the statement. Only cancellation by the operator is exempt. Such failures are held like any other. Automatic-release grants return codes directly, because their rows already leave without review.
  - **Too-large results.** A result whose response would exceed the 512 KiB delivery limit fails with a stable `result_too_large` payload, never an empty one.
- **Delivery.** A released result is marked delivered only after the companion flushes it to STDOUT. Revocation, expiry, disabling production access or a closed session cancels a running statement and withdraws pending and released-but-unsent results. A changed connection profile makes the grant stale at its next call. A dispatched result whose flush receipt is lost becomes `uncertain`.
- **Writes are unchanged.** They remain limited to the reviewed staging-cell proposal flow.

## Consequences

- **Only a dedicated login per grant removes the same-login case.** A login always sees and signals its own other sessions, including the operator's editor sessions on the same saved connection. The refusals and the review warnings narrow this for statements a client submits; they do not remove it. Saving a separate low-privilege login for each grant does. Logins that can read other accounts' statements (PROCESS or replication privileges, `pg_read_all_stats`, `pg_monitor`) are refused outright.
- **Other sessions of the same login can be signalled.** PostgreSQL lets every login cancel or terminate its own other sessions. Read-only transactions do not prevent this. Those sessions include the operator's editor sessions on the same saved connection. The review detects the capability natively (`has_function_privilege` on `pg_terminate_backend` and `pg_cancel_backend`) and warns. Revoking EXECUTE on those functions prevents it, and the review warning then disappears. A separate low-privilege login also keeps the operator's editor sessions out of reach. The refused names above are a safeguard that determined callers can still get around, not a control to rely on.
- **Timing remains a residual channel.** A held failure hides its code, not how long the statement took or whether it failed. A client can still encode a bit or two per statement in elapsed time or in pass/fail. The pending limit, the failure budget, the time cap and the operator's review bound the rate. They do not close the channel.
- **Grants survive role changes on purpose.** PostgreSQL submitted SQL runs as the saved login, not under `SET ROLE`, because a statement could reset the role. The operator therefore saves a least-privilege login for SQL grants.
- **The operator decides on exposure.** A non-superuser login with broad `SELECT` can read everything it is granted. Review shows the role so the operator can decide before granting.
- **Some side effects are bounded rather than refused.**
  - MySQL/MariaDB allow `CREATE TEMPORARY TABLE`, `GET_LOCK()` and locking reads inside read-only transactions. These end with the discarded session and the time limit.
  - PostgreSQL advisory locks end with the session.
- **Production enablement is held in memory.** It resets when the desktop restarts. This is the safer default; the operator allows it again after each restart. The workspace and the desktop guide state this where it is enabled.
- **SQLite has no MCP SQL grants.** SQLite files are not saved profiles, so the service supports them but no MCP grant targets them.
- **Released data cannot be recalled.** Once released, the client may keep a result. Revocation stops later deliveries only.
