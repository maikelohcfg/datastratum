# Restricted read service and client-submitted MCP SQL

This report records the initial role policy. [ADR-025](../adr/0025-assistant-grant-lifetime.md) and the [grant lifecycle checks](mcp-grant-lifecycle.md) cover the subsequent administrator approval flow.

Decision: [ADR-021](../adr/0021-restricted-read-service.md). User guide: [desktop](../../apps/desktop/README.md#let-a-paired-client-run-its-own-read-only-sql) and [bridge](../../crates/mcp-bridge/README.md#client-submitted-read-only-sql).

## Environment

| Item | Value |
|---|---|
| Host | macOS 27.2.1 (Darwin 27.2.0) arm64, Docker 29.9.2 |
| Toolchain | Rust 1.96.1, Node 24.21.0, pnpm 9.15.0, Chromium 149.0.7827.55 (Playwright) |
| PostgreSQL | 16.16 (Debian 16.16-1.pgdg12+1). Engine tests used the pinned `core` development fixture on 127.0.0.1:23001 via `scripts/fixtures/manage.py`. The end-to-end run used a disposable pinned `postgres-dev` image with TLS and SCRAM on 127.0.0.1:23030. |
| MySQL | 8.4.13, disposable TLS container on 127.0.0.1:23020 (engine cases) and 127.0.0.1:23031 (end to end) |
| MariaDB | 11.4.8-MariaDB-ubu2404, disposable TLS container on 127.0.0.1:23021 (engine cases) and 127.0.0.1:23032 (end to end) |
| SQLite | 3.54.1 bundled by `libsqlite3-sys` 0.39.1 (rusqlite 0.41.1) |
| Run date | 2026-12-03 |

The MySQL and MariaDB containers are `datastratum-sql-profile-*` instances of the digest-pinned images the project fixtures use, started by `scripts/fixtures/mysql_profile.py` with the project's test CA. The Compose services have no project CA, and the desktop requires verified TLS. Every port is inside the workstream's block, 23000–23099. Fixture state, passwords and database outputs stayed under temporary directories and are not committed.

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

### Third run: residual gaps (2026-12-03)

These ran on branch `gaps/mcp-sql`, cut from `main` at `c78164c`, all with `CARGO_PROFILE_DEV_DEBUG=0`.

| Command | What ran | Result |
|---|---|---|
| `cargo test -p datastratum-postgres --features fixtures --test restricted_read -- --ignored --nocapture` | PostgreSQL 16.16 engine cases, including one deadline across fetch batches | 3 passed |
| `python3 crates/mysql/tests/restricted_read_fixture.py` | MySQL 8.4.13 and MariaDB 11.4.8 engine cases, including hints and reports on other sessions, then the independent check | 2 passed on each engine. The fixture was unchanged. |
| `python3 scripts/mcp_sql_acceptance.py --port 23030` | PostgreSQL end to end | Passed. The checksum was unchanged and no reader session was left. |
| `python3 scripts/mcp_sql_acceptance_mysql.py` | MySQL and MariaDB end to end (new) | Passed on both engines. The checksum was unchanged and no fixture session was left. |
| `cargo test -p datastratum-mysql --lib restricted_read`, `cargo test -p datastratum-desktop mcp_clients::sql` | Screen and failure-budget unit tests | Passed. With the previous code, both new tests failed: the keyword-screen test and `infrastructure_failures_are_held_but_do_not_spend_the_budget`. |
| `cargo fmt --all --check`, both `bindings -- --check`, `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`, `cargo test --locked --workspace --exclude datastratum-desktop`, `cargo test --locked -p datastratum-desktop` with and without `--features fixtures` | Repository checks | All clean or passed. Clippy first flagged one lint in the new end-to-end test, which was fixed and rerun. The workspace passed 348 tests with 115 ignored. The desktop passed 131 tests, with 37 ignored without `fixtures` and 88 ignored with it. |
| `pnpm desktop:build`, then `pnpm desktop:test mcp-sql mcp-clients` | Renderer groups. `mcp-sql` now also checks the production note. | Both passed. Chromium 149.0.7827.55. |

**Optimizer hints and executable comments (MySQL/MariaDB).** The engine screen now refuses `/*+ … */`, `/*!…*/` and `/*M!…*/` anywhere in the statement, even inside a string literal. Before, the screen checked only the text in front of the first keyword.
- **Before:** without the screen, `SELECT /*+ MAX_EXECUTION_TIME(60000) */ SLEEP(6)` with a 2 s cap ran past MySQL's native limit. Only the client deadline stopped it, after 5.05 s.
- **After:** the screen refuses it, and `SET_VAR(…)`, `/*!80000 …*/` and `/*M!100000 …*/` forms, in under a second on both engines.
- **Already blocked on the MCP path:** the application's admission step, the MySQL segmenter in `datastratum-sql-text`, refuses these comments outside string literals. MCP clients therefore receive `invalid_request`, and did before this change. The gap was in the engine API, which the application reaches only after admission.
- **`SET STATEMENT`:** MariaDB's `SET STATEMENT … FOR` parses only at the start of a statement. Neither engine accepted it inside `EXPLAIN` or a subquery. It was already refused by the first-keyword screen and remains `unsupported`. It now has regression cases.

**Reports on another session.** `EXPLAIN [FORMAT=…] FOR CONNECTION n`, the same with `DESCRIBE` or `DESC`, `SHOW EXPLAIN [FORMAT=…] FOR n` and `SHOW ANALYZE [FORMAT=…] FOR n` are refused as `unsupported`. A second session of the same login ran `SELECT SLEEP(4), id FROM rr_probe`.
- **MariaDB 11.4.8, without the screen:** `SHOW EXPLAIN FOR <id>` returned that session's plan.
- **MySQL 8.4.13:** `EXPLAIN FOR CONNECTION` already fails at native prepare (1295).
- **After:** all five forms were refused before reaching the server, and the end-to-end run returns `unsupported` for them on both engines.

**Failure budget.** Only refusals and errors the client's statement causes now count. (Superseded in the fourth run by a rule based on phase.)
- **Not counted:**
  - connection could not open, was lost, or the desktop connection is closed (`unavailable`);
  - operator cancellation;
  - a login that became ineligible;
  - PostgreSQL class 08, 53300, 57P01–57P03, 57P05 and 25P03;
  - MySQL/MariaDB 1040, 1053, 1203, 1927 and 4031.
- **Counted:** statement timeouts, because an uncounted timeout would be an unbounded pass/fail probe. Lock and serialization failures count too, because the client's own concurrent calls can provoke them.
- **Unit test:** 16 infrastructure failures left the grant active with zero failures. Eight client-caused failures suspended it.
- **End to end, MySQL and MariaDB:** with the reader's desktop connection closed, 10 calls were held as `unavailable` and the grant's failure count stayed at 6.

**One PostgreSQL deadline per statement.** `statement_timeout` restarts with every protocol Execute, so the portal's 16-row batches each had the full limit. Before each batch the service now sets `statement_timeout` to what remains of one deadline for the whole statement. This also restores a limit that the statement turned off with `set_config`.
- **Test:** `SELECT g, pg_sleep(0.05) FROM generate_series(1, 150) g` with a 1 s cap. Each batch takes 0.8 s.
- **After:** 57014 after 1.04 s.
- **Before:** the same test failed; only the client deadline stopped it, without a SQLSTATE, after about 4 s.
- **Existing cases:** `pg_sleep(20)` gives 57014 after 2.03 s, and the `set_config('statement_timeout','0',true)` case gives 57014 after 2.04 s.

**Production enablement is still held in memory.** This is deliberate.
- **Workspace:** the checkbox now carries the description "Not saved. Lasts until DataStratum restarts or the connection changes." The review's refusal says the setting is not saved and lasts until DataStratum restarts.
- **Docs:** the desktop guide and ADR-021 say the same.

**MySQL/MariaDB end to end.** The new run, through the real companion and the desktop commands, covered:
- **Review:** an account with SUPER was not grantable, the writer needed an acknowledgement, and the reader was not write-capable.
- **Results:** a reviewed result with `uint64` `18446744073709551615` and `decimal` `12345678901234567890.0123456789`, then `delivered`.
- **Native refusals:**
  - 1792/25006 for `FOR UPDATE` and a writing stored function under the writer grant;
  - 1142 for an unprivileged table;
  - `INTO OUTFILE`: 1227 on MySQL, 1045 on MariaDB;
  - a time limit: 3024 on MySQL, 1969 on MariaDB.
- **Screened refusals:** INSERT, UPDATE, DELETE, CREATE, `CALL`, `COMMIT`, `SET STATEMENT` and other-session reports as `unsupported`; hints as `invalid_request`; two statements as `multiple_statements`; `?` as `parameters_unsupported`.
- **Grant lifecycle:**
  - suspension and resume after 8 failures;
  - 200 rows marked `rows` and 7 rows at 8 KiB marked `bytes`;
  - an estimated JSON plan, and a declined result;
  - revocation cancelling `SLEEP(2.5)` in under 2 s;
  - automatic release, a stale grant after a profile rename, and production enablement and disablement;
  - a journal without SQL text.

The end-to-end path starts with the real `datastratum-mcp` companion over STDIO. The client pairs, and the desktop's Tauri commands carry out inspection, granting, release, decline, revocation and production enablement. The statements run against TLS PostgreSQL 16.16.

### Fourth run: review follow-ups (2026-12-03)

An independent review of `gaps/mcp-sql` at `6a2cf3b` found three issues, all confirmed live. These ran on the same branch after the fixes, with `CARGO_PROFILE_DEV_DEBUG=0`, on macOS 27.2.1 arm64. Docker Desktop had been restarted, so every fixture was brought up fresh: the `core` fixture on 127.0.0.1:23001 (`manage.py up --profile core`, `seed --size small`), and the same disposable `datastratum-sql-profile-*` containers on 23020/23021 (engine cases), 23030 (PostgreSQL end to end) and 23031/23032 (MySQL/MariaDB end to end).

| Command | What ran | Result |
|---|---|---|
| `cargo test -p datastratum-postgres --features fixtures --test restricted_read -- --ignored --nocapture` | PostgreSQL 16.16 engine cases, including the new `other_sessions_statements_are_not_readable` | 4 passed. The deadline across fetch batches gave 57014 after 1.04 s with the pipelined timeout. |
| `python3 crates/mysql/tests/restricted_read_fixture.py` | MySQL 8.4.13 and MariaDB 11.4.8 engine cases, then the independent check | 2 passed on each engine. The fixture was unchanged. |
| `python3 scripts/mcp_sql_acceptance.py --port 23030` | PostgreSQL end to end | Passed. Checksum unchanged, no reader session left, nothing private in local state. |
| `python3 scripts/mcp_sql_acceptance_mysql.py` | MySQL and MariaDB end to end | Passed on both engines. Checksum unchanged, no fixture session left, nothing private in local state. The first attempt failed in the new test code, which opened a second grant on a connection that already had one; the test now revokes the first grant and was rerun. |
| `cargo test -p datastratum-desktop failures_before_the_statement` with the previous rule swapped back in | Proof that the new budget test detects the old rule | Failed as expected: the old rule counted a changed profile found while connecting. The current rule was restored. |
| `cargo fmt --all --check`, both `bindings -- --check`, `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`, `cargo test --locked --workspace`, `cargo test --locked -p datastratum-desktop --features fixtures` | Repository checks | All clean or passed. The workspace passed 481 tests with 153 ignored. The desktop with `fixtures` passed 132, with 88 ignored. |
| `pnpm desktop:build`, then `pnpm desktop:test mcp-sql mcp-clients` | Renderer groups, after the contract gained `readsOtherSessions` | Both passed. Chromium 149.0.7827.55. |

**Failure budget by phase (M1).** On both MySQL-family engines, `SELECT IF(<predicate>, REPEAT('x', 20000), 'small')` failed with the driver's PacketTooLarge. The failure mapped to `unavailable`, which did not count, so a client had an uncounted pass/fail signal. The rule no longer looks at error codes, because a statement can choose its error.
- **Not counted:** failures before the statement reaches the server. These are opening the dedicated connection (including a closed desktop connection or a changed profile), beginning the read-only transaction, the eligibility check, and a failed audit write. The engine or desktop marks these errors internally; the flag is never serialized.
- **Counted:** every failure from prepare onwards, whatever its kind or code. This includes a row over the packet limit (`too_large`), a lost connection and a server shutdown during the statement. Only operator cancellation is exempt.
- **PostgreSQL:** the probe surfaced as `session_changed`, which counts, and still does. The code-list exemptions, such as 57P01, 25P03 and class 08 during a statement, are gone.
- **Unit test:** `failures_before_the_statement_are_held_but_do_not_spend_the_budget`. Sixteen failures before the statement, or cancelled by the operator, left the grant active at zero. Eight statement-phase failures suspended it: `unavailable`, `too_large`, 57P01, 25P03, 1927, `session_changed`, a timeout and a refusal.
- **Engine cases:** a 2 MB row is `too_large` and not flagged. SUPER, PROCESS, REPLICATION SLAVE, REPLICATION CLIENT, `pg_read_all_stats` and `pg_monitor` logins are ineligible, and flagged.
- **End to end:** `SELECT IF(1 = 1, REPEAT('x', 2000000), 'small')` is held and spends the budget on MySQL and MariaDB. With the reader's desktop connection closed, 10 calls were still held as `unavailable`, and the failure count stayed at 4.

**Packet limit (pre-existing).** Restricted-read MySQL/MariaDB connections used the 16 KiB packet limit of catalog connections, so any row over 16 KiB failed as `unavailable` whatever the byte cap.
- **Fix:** they now open with a dedicated 1 MiB limit (`Packets::RestrictedRead`), four times the largest byte cap, checked at compile time. The byte cap decides.
- **Engine:** `SELECT REPEAT('x', 20000)` returned the whole row under a 64 KiB cap, and 0 rows marked `bytes` under an 8 KiB cap.
- **End to end:** the same statement was marked `bytes` with 0 rows under the 8 KiB review grant, and released whole (20,000 bytes) under a 64 KiB automatic-release grant.

**Other sessions' statement text (M2).**
- **MySQL/MariaDB screen:** any statement containing `processlist` or `performance_schema`, case-insensitively and anywhere in the text, is refused, and so are `SHOW ENGINE`, `SHOW BINLOG EVENTS` and `SHOW RELAYLOG EVENTS`. `SHOW ENGINES`, `SHOW BINARY LOGS` and `information_schema.TABLES` stay allowed. Without the screen, the reader found its other session's `SELECT SLEEP(4)…` in `information_schema.PROCESSLIST`. With it, `SHOW [FULL] PROCESSLIST`, `information_schema.processlist`, `sys.processlist`, `performance_schema.threads`, `SHOW ENGINE INNODB STATUS` and both log-event forms were `unsupported` on both engines, in the engine cases and end to end.
- **MySQL/MariaDB eligibility:** PROCESS, REPLICATION CLIENT, REPLICATION SLAVE, BINLOG MONITOR, SLAVE MONITOR and REPLICA MONITOR no longer count as ordinary read privileges. A login holding any of them globally reports `readsOtherSessions` and is ineligible. The review warns and refuses the grant: the end-to-end `ds_acc_monitor` account (PROCESS) was not grantable, and its grant was refused.
- **PostgreSQL:** `pg_stat_activity`, `pg_stat_get_activity`, `pg_stat_get_backend_activity` and `pg_stat_statements` are refused names. Members of `pg_read_all_stats` or `pg_monitor` are ineligible in the same way. Without the screen, `ds_reader` read its other session's statement text from `pg_stat_activity`. With it, five spellings were refused.
- **Docs:** ADR-021 and the desktop guide now say that only a dedicated login per grant removes the same-login case. The budget wording matches the phase rule.

**One round trip per batch (N1).** `SET LOCAL statement_timeout` and the portal's Execute are now sent together, so the remaining-deadline update no longer costs a round trip per 16-row batch. The deadline and byte-cap cases above passed with the change.

**Not covered.** As before, only macOS arm64 ran. No Linux or Windows evidence exists, and no CI job has run these fixture tests. The PostgreSQL refused-name screen remains a safeguard that a determined client can get around, for example through a function that runs dynamic SQL.

### Fifth run: delta-check follow-ups (2026-12-03)

The delta check of `ad488d7` and `aae94e4` found one major issue, D1, plus D2 and D3. These ran afterwards on the same branch with `CARGO_PROFILE_DEV_DEBUG=0`, on macOS 27.2.1 arm64, on the same fixtures and ports as the fourth run.

| Command | What ran | Result |
|---|---|---|
| `cargo test -p datastratum-postgres --features fixtures --test restricted_read -- --ignored --nocapture` | PostgreSQL 16.16 engine cases | 4 passed |
| `python3 crates/mysql/tests/restricted_read_fixture.py` | MySQL 8.4.13 and MariaDB 11.4.8 engine cases, then the independent check | 2 passed on each engine. The fixture was unchanged. |
| `python3 scripts/mcp_sql_acceptance.py --port 23030` | PostgreSQL end to end | Passed. Checksum unchanged, no reader session left. |
| `python3 scripts/mcp_sql_acceptance_mysql.py` | MySQL and MariaDB end to end | Passed on both engines. Checksum unchanged, no fixture session left. |
| `cargo test -p datastratum-mysql --lib restricted_read`, `cargo test -p datastratum-postgres --lib restricted_read` | Privilege rule and name-screen unit tests | Passed |
| `cargo fmt --all --check`, both `bindings -- --check`, `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`, `cargo test --locked --workspace`, `cargo test --locked -p datastratum-desktop --features fixtures` | Repository checks | All clean or passed. The workspace passed 481 tests with 153 ignored. The desktop with `fixtures` passed 132, with 88 ignored. |
| `pnpm desktop:build`, then `pnpm desktop:test mcp-sql mcp-clients` | Renderer groups | Both passed. Chromium 149.0.7827.55. |

**D1, global SELECT on MySQL/MariaDB.** A login with only `GRANT SELECT ON *.*` was eligible. Through `sys.x$session` it read other accounts' running statements, and it could read the `mysql.user` password hashes. The rule is now based on privilege, not on names.
- **Rule:** an account is `readsOtherSessions`, and therefore ineligible, if it holds SELECT on all databases or SELECT anywhere in `mysql`, `sys` or `performance_schema`. "Anywhere" covers a whole-schema grant, a table grant and a column grant. Schema grants are matched as MySQL wildcard patterns, so `%`, `m%` and `s_s` count, while an escaped `s\_s` does not.
- **Wording:** the review warning and the grant refusal name the account table.
- **Routines:** before settling the rule, a live query of `information_schema` on both engines found no `DEFINER` routine and no `DEFINER` view in these schemas, apart from MariaDB's `mysql.user` view, which needs SELECT on `mysql`. EXECUTE without SELECT therefore reaches nothing.
- **Engine cases, both engines:** `ds_rr_global` (`SELECT ON *.*`), `ds_rr_sys` (`SELECT ON sys.*`) and `ds_rr_accounts` (`SELECT ON mysql.user`) report `readsOtherSessions` and are refused as ineligible, marked infrastructure, before `SELECT … FROM sys.x$session` reaches the server.
- **Unit test:** the privilege rule, including the wildcard and escaped forms.
- **End to end:** `ds_acc_global` (`SELECT ON *.*`) was not grantable on MySQL or MariaDB, and its grant was refused with the account-table reason.
- **Not run here:** MariaDB with `performance_schema` enabled. It is off by default, so its `sys` views were empty for the reviewer too.

**The corresponding PostgreSQL case, verified live.**
- **Rule:** a login is ineligible if it, or any role it can assume through membership (even NOINHERIT with SET), can SELECT any column of `pg_authid`, `pg_shadow` or `pg_user_mapping`. This sits beside the existing `pg_read_all_stats`/`pg_monitor` rule.
- **Ineligible, each one:**
  - `pg_read_all_data`, which grants SELECT on the catalogs;
  - a direct `GRANT SELECT ON pg_catalog.pg_authid`;
  - a column grant on `pg_authid (rolname, rolpassword)`;
  - a login that reaches `pg_read_all_data` only through a NOINHERIT, SET TRUE intermediate role;
  - `pg_read_all_stats` and `pg_monitor`, as before.
- **Already ineligible:** superusers, logins that can assume one, and the server file and program roles.
- **Still eligible:** `ds_reader`, the fixture's table-SELECT login.

**D2, `_to_xml`.** Unscreened, the reviewer's reproduction, `SELECT x::text FROM unnest(xpath('//query/text()', table_to_xml(('pg_stat_' || 'activity')::regclass, true, false, ''))) x`, returned the marker statement of the login's other session.
- **Fix:** the refused name `query_to_xml`/`cursor_to_xml` is now the substring `_to_xml`.
- **Refused:** that statement, `table_to_xml_and_xmlschema(to_regclass(…))` and `schema_to_xml('pg_catalog', …)` are all `unsupported`. Unit cases cover `table_to_xmlschema` and `database_to_xml_and_xmlschema`.
- **Not refused:** `::regclass` and `to_regclass`, because casts such as `relid::regclass` are ordinary catalog reads, which a unit case keeps allowed. With the `…_to_xml` family, query-text functions and `dblink` refused, no built-in reads a relation's rows from a `regclass`. ADR-021 records this. The name screen is still not a boundary.

**D3.** ADR-021 and the desktop guide now say that a refusal by the name screens counts toward the failure budget, even when the name appears only in a string literal or a column alias.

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
- **Gap in end-to-end coverage:** grant expiry is proven in unit tests only.
- **Unsupported engines:** SQLite has no MCP SQL grant, because it has no saved profile. SQL Server, MongoDB, Redis and Valkey get no SQL grants.
- **What remains in place:**
  - Production enablement is in memory and resets when DataStratum restarts, by design. The workspace and the desktop guide say so where it is enabled.
  - **Documented limitation:** the PostgreSQL function-name screen is a safeguard that a determined client can get around. The review warning and a revoked EXECUTE on `pg_terminate_backend` and `pg_cancel_backend` are the control. See ADR-021.
  - Automatic-release grants send refusal codes without review. Under per-result review the codes are held. Native messages stay local in both cases.
  - **Documented limitation:** timing and pass/fail remain observable to the client, through elapsed time and through `held_for_review` versus `pending_review`. The pending limit, the failure budget and the time cap bound the rate; they do not close the channel. See ADR-021.
  - Addressed in the fourth run: process-list and statement-activity reads are refused, and logins that read other accounts' statements are ineligible. A login still shares server state with its own other sessions; only a dedicated login per grant removes that.
  - PostgreSQL receives one row whole before checking its size.
  - A result that has been dispatched cannot be recalled.
  - MySQL admission splits text using the default `sql_mode`. Native prepare remains the boundary.
  - MySQL/MariaDB allow temporary tables, `GET_LOCK()` and locking reads in read-only transactions. These end with the discarded session.
