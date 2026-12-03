# Restricted read service and client-submitted MCP SQL

Decision: [ADR-021](../adr/0021-restricted-read-service.md). User guide: [desktop](../../apps/desktop/README.md#let-a-paired-client-run-its-own-read-only-sql) and [bridge](../../crates/mcp-bridge/README.md#client-submitted-read-only-sql).

## Environment

| Item | Value |
|---|---|
| Host | macOS 27.2.1 (Darwin 27.2.0) arm64, Docker 29.9.2 |
| Toolchain | Rust 1.96.1, Node 24.21.0, pnpm 9.15.0, Chromium 149.0.7827.55 (Playwright) |
| PostgreSQL | 16.16 (Debian 16.16-1.pgdg12+1). Engine tests used the pinned `core` development fixture on 127.0.0.1:23001 via `scripts/fixtures/manage.py`. The end-to-end run used a disposable pinned `postgres-dev` image with TLS and SCRAM on 127.0.0.1:23030. |
| MySQL | 8.4.13, disposable TLS container on 127.0.0.1:23020 |
| MariaDB | 11.4.8-MariaDB-ubu2404, disposable TLS container on 127.0.0.1:23021 |
| SQLite | 3.54.1 bundled by `libsqlite3-sys` 0.39.1 (rusqlite 0.41.1) |
| Run date | 2026-12-03 |

Every port is inside the workstream's block, 23000–23099. Fixture state, passwords and database outputs stayed under temporary directories and are not committed.

## Commands and results

| Command | What ran | Result |
|---|---|---|
| `cargo test -p datastratum-postgres --features fixtures --test restricted_read -- --ignored --nocapture` | Native engine cases against PostgreSQL 16.16, including the review fixes below | 3 tests passed (7.0 s) |
| `python3 crates/mysql/tests/restricted_read_fixture.py` | The same cases against MySQL 8.4.13 and MariaDB 11.4.8 (cargo with `--features fixtures`), followed by an independent check that the fixture is unchanged | Passed on both engines |
| `cargo test -p datastratum-sqlite --test restricted_read` | SQLite enforcement layers | 4 tests passed |
| `cargo test -p datastratum-application restricted_read` | Admission, digest and one audit event per call (SQLite end to end) | 4 tests passed |
| `cargo test -p datastratum-mcp-bridge --test stdio` | Real companion process with large frames, SQL tools and credential requests | 11 tests passed |
| `cargo test -p datastratum-desktop --features fixtures mcp` | Grant registry, review, release, held failures, suspension, expiry, revocation and decision authorization | 25 passed, 9 ignored (fixture suites run by their own scripts) |
| `python3 scripts/mcp_sql_acceptance.py --port 23030` | Full end-to-end path, including held failure codes, suspension and resume | Passed (desktop test 7.1 s) |
| `cargo clippy --workspace --exclude datastratum-desktop --all-targets --all-features -- -D warnings`, desktop clippy with `fixtures`, both `bindings -- --check`, `cargo test --workspace --exclude datastratum-desktop`, `cargo test -p datastratum-desktop --features fixtures` | Repository checks | Clean. All suites passed. The desktop crate passed 109 tests, with 84 fixture tests ignored. |
| Second run: `cargo fmt --all --check`, both clippy commands, both `bindings -- --check`, and `cargo test` for `datastratum-core`, `-postgres`, `-mysql`, `-sqlite`, `-application`, `-mcp-bridge` and `-desktop mcp` (with and without `fixtures`) | Repository checks for the review fixes | Clean. All suites passed. The full workspace test run was not repeated. |
| `pnpm desktop:build`, then `pnpm desktop:test mcp-clients mcp-comparison mcp-rows mcp-query mcp-change mcp-sql mcp-catalog` | Renderer groups. `mcp-sql` now covers held failure codes, suspension and resume | All 7 passed |

The end-to-end path starts with the real `datastratum-mcp` companion over STDIO. The client pairs, and the desktop's Tauri commands carry out inspection, granting, release, decline, revocation and production enablement. The statements run against TLS PostgreSQL 16.16.

## Review fixes (second run, 2026-12-03)

An independent review found five issues. Each fix has a regression test. The cases below ran live on the same fixtures.

- **MySQL/MariaDB stored procedures could commit writes.** Keyword admission now refuses everything except `SELECT`, `WITH`, `SHOW`, `EXPLAIN`, `DESCRIBE`/`DESC`, `TABLE` and `VALUES`. On both engines these were refused as `unsupported` before reaching the server: `CALL rr_commit()`, the same call behind a comment, `/*!50000 CALL rr_commit() */`, `KILL QUERY`, `SET GLOBAL`, `DO`, `HANDLER`, `PREPARE`, `INSERT` and `COMMIT`. The independent check found none of the procedure's rows. The native cases now run without the screen (`execute_unscreened`, fixture builds only), so they still prove the read-only transaction on its own. A procedure that opens a read-write transaction and returns more rows than the cap was withheld as `session_changed`; the truncated path used to skip this check. The reader's EXECUTE on the fixture schema is reported as write-capable.
- **Other sessions of the same login could be signalled.** On PostgreSQL the review reports this capability and warns (`signalsSessions`). These statements were refused, and a separate `ds_reader` session still answered afterwards:
  - `pg_terminate_backend(<victim>)`, the same name in upper case, and the call inside `query_to_xml`;
  - `pg_cancel_backend` and `pg_reload_conf`.
- **Error codes leaked unreleased data.** Under per-result review the client received only `held_for_review` for each of the 19 end-to-end refusals and the `EXPLAIN INSERT` refusal. The SQLSTATE arrived only after the operator released the codes. After the 8th and 16th failures the grant was `suspended`. A call was refused, the held item stayed releasable, and **Resume** restored the grant. Timing is not hidden; see ADR-021.
- **PostgreSQL buffered up to 201 rows before the byte cap.** The portal now runs in 16-row batches. The regression case `SELECT repeat('x', 1000) || (1 / (40 - g))::text FROM generate_series(1, 250) g` with a 4096-byte cap returned 3 rows marked `bytes`. With the previous code it failed with 22012, because the server computed row 40. Batches of 32 and 33 rows were complete at the row cap and truncated just past it.
- **Smaller issues:**
  - `PREPARE TRANSACTION` is refused. `COMMIT PREPARED` and `ROLLBACK PREPARED` fail natively with 25001, and `pg_prepared_xacts` stayed empty.
  - With the `dblink` extension installed in a temporary schema, `dblink_exec` and `DBLINK(…)` were refused. The schema was dropped afterwards.
  - A response over the 512 KiB delivery limit now fails as `result_too_large`, and a repeated fetch returns the same payload. That case is a unit test.

### PostgreSQL 16.16 engine cases

The writer login holds INSERT, UPDATE and CREATE, so these refusals come from the read-only transaction, not from missing privileges.

- **25006:** INSERT, UPDATE, DELETE, CREATE TABLE, CREATE TEMP TABLE, DROP TABLE, SELECT FOR UPDATE, SELECT FOR SHARE, the data-modifying CTE, `nextval`, `setval`, a `SECURITY DEFINER` function that writes, and `lo_create`.
- **25001:** `SET TRANSACTION READ WRITE` and `set_config('transaction_read_only','off',true)`.
- **42601:** `COMMIT; INSERT …` and `SELECT 1; DELETE …`, at native Parse.
- **Withheld as `session_changed`:** `COMMIT`, `ROLLBACK`, `COMMIT AND CHAIN` and `END`.
- **42501:** the reader's SELECT on a table it may not read.
- **Bind parameters:** refused as `parameters`.
- **Advisory lock:** `pg_advisory_lock` taken by the reader was free on the admin connection immediately afterwards.
- **Caps:**
  - 1,000,000 rows were cut to 200 and marked `rows`.
  - At 4096 bytes, three 1000-byte rows were returned and marked `bytes`.
  - A single 5000-byte value gave zero rows, marked `bytes`.
- **Time and cancellation:**
  - `pg_sleep(20)` with a 2 s cap gave 57014 after 2.06 s.
  - The statement `set_config('statement_timeout','0',true), pg_sleep(20)` was still cancelled after 2.06 s by the client deadline.
  - Caller cancellation stopped the server statement within 4 s, and the backend was no longer active.
- **Explain and eligibility:** explain returned estimates without executing. A login that can assume a superuser was ineligible.
- **Independent check:** fixture rows and the sequence were unchanged.

### MySQL 8.4.13 and MariaDB 11.4.8 engine cases

- **1792 / 25006:**
  - INSERT, UPDATE, DELETE, CREATE TABLE, ALTER TABLE and DROP TABLE.
  - A `SQL SECURITY DEFINER` stored function and procedure that write.
  - `SELECT … FOR UPDATE`, and `EXPLAIN INSERT`.
- **Transaction mode:**
  - 1568 / 25001 for `SET TRANSACTION READ WRITE` inside the transaction.
  - `SET SESSION TRANSACTION READ WRITE` was withheld as `session_changed`.
- **Ended transaction:** `COMMIT` and `ROLLBACK` were withheld.
- **Multiple statements:** `COMMIT; INSERT …` gave 1064, from native prepare.
- **Privileges:**
  - 1142 for an unprivileged SELECT.
  - `SELECT … INTO OUTFILE` without FILE was refused: 1227 on MySQL and 1045 on MariaDB.
- **Caps:** rows and bytes were truncated explicitly.
- **Time limit:**
  - MySQL's `MAX_EXECUTION_TIME` stops `SLEEP(20)` after 2.01 s, returning 1. It stops a long SELECT with 3024.
  - MariaDB's `max_statement_time` raises 1969 / 70100 after 2.01 s.
- **Cancellation:** caller cancellation sent `KILL QUERY` and returned after about 0.51 s.
- **Eligibility:** an account with SUPER was ineligible.
- **Independent check:** no rows were added and no table was created.

### SQLite cases

- **23 (AUTH):** INSERT, UPDATE, DELETE, REPLACE, the CTE insert, CREATE, CREATE TEMP, ALTER, CREATE INDEX, ATTACH, DETACH, writing PRAGMAs, `pragma_query_only`, BEGIN, COMMIT, SAVEPOINT, ANALYZE and REINDEX.
- **8 (READONLY):** VACUUM and VACUUM INTO.
- **Other refusals:**
  - `load_extension` is "not authorized".
  - Multiple statements and parameters are refused.
- **Values and caps:**
  - Values are lossless: i64 extremes, 0.1, 1e300 and blobs.
  - 200 rows, and three rows at 2048 bytes, were truncated explicitly.
- **Interrupts:** the time cap and cancellation interrupt the statement in under 3 s.
- **Explain and eligibility:** explain does not execute. A writable handle is ineligible.

### End-to-end, real companion and desktop commands

The test is `mcp_sql_integration::external_client_sql_is_reviewed_and_natively_restricted`, run by `scripts/mcp_sql_acceptance.py`.

**Inspection and granting**

- **Owner login (`postgres`):** reported as a superuser and not grantable, so the grant was refused.
- **Writer login:** `canWrite`, with the warning "can modify public.orders". A grant without acknowledgement was refused.
- **Reader login:** the role is `ds_shell_reader` and `canWrite` is false. A grant without consent was refused.

**Review and release**

- The pending receipt contains no values.
- After release:
  - typed `int64` `9007199254740993` and `decimal` `12345678901234.5678`;
  - native type `numeric`;
  - a `sha256:` statement digest.
- The first fetch returns the result. A second returns `delivered`, after which the desktop's copy is cleared.

**Refusals that cross to the client as codes only**

| Code | Statements |
|---|---|
| 25006 | INSERT, UPDATE, DELETE, CREATE TABLE, FOR UPDATE, data-modifying CTE, `SECURITY DEFINER` write, `nextval` |
| 25001 | `SET TRANSACTION READ WRITE`, `set_config(transaction_read_only)` |
| 42501 | `private_notes`, `pg_authid` (`rolpassword`), `current_setting('data_directory')`, `pg_read_file('/run/ds/password')`, `EXPLAIN INSERT` by the reader |
| 57014 | `pg_sleep(10)` with a 3 s cap |
| `session_changed` | `COMMIT` |
| `multiple_statements` | `SELECT 1; INSERT …` and `COMMIT; INSERT …` |
| `parameters_unsupported` | `SELECT $1` |

Each of these first reached the client as `held_for_review` with null codes. The codes above arrived only after the operator released them. No native message reached the client.

**Caps, explain and decline**

- 5000 rows were released as 200, marked `rows`.
- Ten 1000-byte rows were released as 7 at 8 KiB, marked `bytes`.
- `explain_query` returned the native plan with `estimateOnly`.
- A declined result never reached the client.

**Grant lifecycle**

- With connection A closed and B open, a call under A's grant failed as `unavailable`. The explanation stayed in the desktop's result view. After A reopened at the same revision, the call succeeded.
- Revoking during `pg_sleep(2.5)` cancelled it in under 2 s and returned an error to the waiting call.
- Listing showed no grants afterwards, and the revoked handle and an unknown handle were refused.
- An automatic-release grant returned rows directly.
- Renaming the saved profile made that grant `stale` and refused the next call.
- The production profile was not grantable until enabled for its revision. Disabling it revoked the grant.

**Independent checks after the run**

- The checksum over the table data, the audit table, the sequence state, the private table and the relation list was unchanged.
- No reader session was left.
- No fixture value, password or submitted-statement fragment appears in any desktop state file.
- The SQL activity journal holds no SQL text.

### Authorization tests for the existing MCP paths

| Case | Test |
|---|---|
| Expired staging-change decision | `desktop_decisions_are_bound_to_the_client_approval_digest_and_deadline`. After the five-minute decision window, the status is `denied` and `mcp_change_decide` refuses both approve and decline. |
| Approval from another client or for another target | Same test. Another client presenting a valid approval, a valid approval with another grant's digest, another client's approval with this client's digest, and an unknown approval are all refused. Both pending approvals are unchanged afterwards. |
| Credential request | `credential_requests_have_no_tool_and_are_refused`, with a real companion. No tool name, description or schema mentions passwords, credentials, secrets, tokens or keys. Calls to `get_connection_credentials` and `reveal_password`, and a `password` or `includeSecrets` argument on an existing tool, are refused without echoing input. The end-to-end run also covers `pg_authid`, `data_directory` and `pg_read_file`, refused natively. |
| Write against a non-staging connection | `writes_are_limited_to_saved_staging_connections`. `writable_environment` refuses Production, Development, Test and a launched (unsaved) Staging target. Cell capture and the writer connection both use this check, and the writer now checks it before opening a connection. |
| Expired, revoked and other-session SQL grants | `expired_revoked_and_foreign_grants_are_refused`, plus the end-to-end revocation, unknown-handle and stale-profile cases. |
| Closed desktop | `submitted_sql_crosses_large_frames_and_confirms_released_results` returns `application_not_running` after the desktop listener stops. `absent_desktop_returns_a_protocol_error_and_stderr_is_empty` covers initialization. |

## Not run and limitations

- **Codex exchange not run.** The existing Codex scripts read the pairing code through a macOS accessibility helper and use random ports. The end-to-end test reads the code through a test hook (`fixture_pairing_code`, only in test builds with fixtures on macOS) and drives the companion with a scripted MCP client.
- **No Linux or Windows evidence.** Only macOS arm64 ran. No CI job has run these tests yet.
- **Gaps in end-to-end coverage:**
  - Grant expiry is proven in unit tests only.
  - The end-to-end run did not cover MySQL/MariaDB. Their engine cases ran directly, and the desktop path uses the same service.
- **Unsupported engines:** SQLite has no MCP SQL grant, because it has no saved profile. SQL Server, MongoDB, Redis and Valkey get no SQL grants.
- **What remains in place:**
  - Production enablement is in memory.
  - Automatic-release grants send refusal codes without review. Under per-result review the codes are held. Native messages stay local in both cases.
  - Timing and pass/fail remain observable to the client. See ADR-021.
  - PostgreSQL receives one row whole before checking its size.
  - A result that has been dispatched cannot be recalled.
  - MySQL admission splits text using the default `sql_mode`. Native prepare remains the boundary.
  - MySQL/MariaDB allow temporary tables, `GET_LOCK()` and locking reads in read-only transactions. These end with the discarded session.
