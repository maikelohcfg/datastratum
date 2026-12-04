# Several open connections

One desktop window holds several connections, each in its own native workspace. Every command names exactly one workspace, and background grants resolve only the session they were issued for. [Decision](../adr/0022-sessions-and-transactions.md) · [Desktop guide](../../apps/desktop/README.md#work-with-several-connections)

## Saved server Explorer

The shared Explorer was exercised on Linux x86_64. The Chromium 156 browser checks opened documents on different databases, switched between them with a transaction active, and disconnected and reopened one database. They also exercised restricted discovery, manual database entry, and opening a separate window. The desktop command tests checked that a window cannot take another window's workspace or setup draft. [Explorer decision](../adr/0023-server-explorer.md)

![Chromium screenshot of the Explorer showing two synthetic PostgreSQL servers and one open query document](server-explorer-linux.png)

Run `python3 scripts/check-server-explorer.py` for the disposable PostgreSQL, MySQL, MariaDB, MongoDB, Redis and Valkey desktop-command fixtures. They put different values in identically named objects so a query sent to the wrong database fails the check. Each can be selected with `--engine`.

On PostgreSQL 16.16, a profile saved without a credential-scope field connected with one password. The test removed the password from the session vault while the connection was open. The same login opened an editor and a dedicated metadata connection on another permitted database. PostgreSQL returned SQLSTATE `42501` for a database where the role lacked CONNECT. A transaction retained its backend and transaction ID while a second database was in use. Query history consent and private drafts stayed with their database. In a separate smoke check, the built Linux WebView displayed a real PostgreSQL object over verified TLS and the local activity journal recorded the metadata read. MySQL 8.4.13 and MariaDB 11.4.8 each ran with two restricted accounts, one password-authenticated and one passwordless. Both accounts connected without an initial database, read the expected rows on two permitted databases and were refused access to a third.

MongoDB 8.0.20 opened on localhost with plain text, no credentials and an empty initial database. The Explorer returned the correct BSON document for each of two databases with the same collection name and ObjectId. Closing one database left the other usable. The edit review captured the exact Int64 value `9007199254740993`. The same fixture also ran with authentication enabled. An account defined in `admin` opened both databases with a single password entry.

Driver checks exercised MongoDB 8.0.20 with a restricted login across more than 40 databases, and Redis 7.4.12 and Valkey 8.1.3 with 64 configured logical databases. When Redis or Valkey denied access to its database count, discovery reported the limit and included the active database and indexes visible through keyspace metadata. A plaintext, unauthenticated session reopened DB 3 and read its distinct value. The desktop-command fixtures for both engines also opened DB 3 from a password-authenticated connection to DB 0, rejected an out-of-range index, and scanned the expected keys on both databases.

On Linux, the native credential tests also exercised storage, reconciliation and session overrides against an isolated GNOME Keyring. A separate test removed the saved password and checked that only the window holding the established login could continue using it.

## Earlier multi-connection proof

The proof ran on December 3, 2026, on macOS 27.2.1 arm64 with Docker 29.9.2 (arm64), Rust 1.96.1 and Node 24.21.0. One process drove the real Tauri command handlers through the IPC ACL, naming each workspace in the invoke header. It held four connections open together:

| Workspace | Engine and fixture | Port |
|---|---|---|
| Development | PostgreSQL 16.16 (`postgres:16.16-bookworm`), `small` seed, launcher connection as `ds_reader` | 21000 |
| Staging | PostgreSQL 16.16, `small` seed, a second launcher connection of the same engine | 21001 |
| MySQL | MySQL 8.4.13 (`mysql:8.4` pinned digest), saved profile over verified TLS as `ds_profile_reader` | 21020 |
| SQLite | Bundled SQLite (libsqlite3-sys 0.39.1), a read-only file admitted through its workspace's own choice | — |

The Compose MySQL fixture on 21002 does not offer TLS, and saved MySQL profiles require verified TLS. The proof therefore started the project's disposable TLS MySQL server and pinned it to port 21020.

An observer queried the database side at each checkpoint, using `pg_stat_activity` filtered to the reader role on both PostgreSQL fixtures and the MySQL processlist filtered to the profile reader:

| Checkpoint | Development | Staging | MySQL |
|---|---|---|---|
| Before launch | none | none | none |
| All four open, `BEGIN; SELECT pg_backend_pid()` in a development editor | catalog `idle`, editor `idle in transaction` | catalog `idle` | 1 session |
| Queries in a staging editor while the development transaction stays open | unchanged, still `idle in transaction` | catalog and editor `idle` | 1 session |
| MySQL disconnected | unchanged, still `idle in transaction` | unchanged | none |
| Quit (`close_all`) | none | none | none |

The native assertions held at the same points:

- Each PostgreSQL connection had its own connection id and environment label (Development, Staging). The staging editor's backend pid differed from the development editor's.
- `count(*)` on staging `public.orders` returned rows while the development editor reported an active transaction, both before and after MySQL disconnected.
- A development session or editor used through the staging or MySQL workspace was refused. So was a staging session through development, and a MySQL disconnect sent through the staging workspace.
- Opening the already-open MySQL profile in a fifth workspace was refused.
- Background resolution by session returned each session's own workspace. After the MySQL disconnect, it returned a detached workspace for the MySQL session.

## Native and browser checks

- Seven registry tests pass, through the packaged IPC ACL where they issue commands. They cover header parsing (only the canonical key), the workspace bound and its empty replacement, job slots and editor sessions shared across workspaces, and two SQLite files in two workspaces. With those files they check cross-workspace refusal, disconnect isolation and `workspace_close`. They also cover the MCP and AI confusion case: a session's grant resolves only to that session's workspace. Once that session closes, the grant resolves to a detached workspace even while another connection stays open.
- The `multi-connection` browser group checks the connection strip on a synthetic host that requires the header on every command and refuses a session presented through another workspace's key. It covers accessible tab names, opening a new connection from a connected Explorer and admitting a file into the new workspace, and a production label in text. It also covers switching back without any native re-read, with the open object document intact, arrow-key navigation, a confirmation before closing a live connection or one still being checked, and closing only that workspace. Commands issued from a hidden pane are checked directly: a connection whose first status read answers late loads its Explorer while another connection is on screen, and every one of its calls carries its own workspace key, not the key on screen. A status read prompted by window focus names each pane's own workspace. The group also covers a close that is still running and one whose failure leaves the workspace listed (the tab stays, with the notice), a limit taken from `workspaces_list` (the open button is disabled at it), and overflow buttons that report how many connections are out of view while the selected tab stays in view. The window-level `sqlserver_launcher` query is the only unscoped command besides the registry's.
- The MCP SQL acceptance test (`scripts/mcp_sql_acceptance.py --port 21090`, its own disposable TLS PostgreSQL 16.16) holds four saved profiles open in four workspaces. Inspection is refused before the profile is open. With the reader's connection closed and the writer's still open, a reader grant fails closed with `unavailable` and returns no rows. After the reader reopens the same revision, the grant runs as `ds_shell_reader` again. Afterwards the database checksum was unchanged, and no reader session and no fixture value, SQL text or password remained.
## Review fixes

An independent review found three major issues, each with a failing test, and several minor ones. The fixes were checked on December 3, 2026, on macOS 27.2.1 arm64 with Docker 29.9.2, Rust 1.96.1, Node 24.21.0 and Chromium 149.0.7827.55, against the `core` fixture (PostgreSQL 16.16, `small` seed, seeded and verified).

- **A stalled connection no longer delays the others.** Registry lookups read what each workspace's state machines published when they last released their lock, and never take the lock. The review test `stalled::a_stalled_connection_does_not_delay_another_workspace` routes workspace A's PostgreSQL connection through a relay, opens a transaction, stalls the relay during a catalog read, and requires that resolving workspace B's session and checking B's profile stay prompt. It passes. A further test, `stalled::a_stalled_catalog_read_ends_at_its_deadline`, stalled a catalog read and required that it fail between 14 and 30 seconds. At that point the deadline ended the whole connection, including open transactions; the re-review below changed that, and the test with it. The Redis or Valkey key browser and the MongoDB browser publish the same records. The registry test `key_value_and_document_sessions_resolve_to_their_own_workspace` checks that their sessions and profiles resolve to their own workspace and stop resolving once released; neither was run against a live stalled server.
- **An unconfirmed close is reported.** `stalled::closing_a_stalled_connection_is_not_reported_as_closed` closes A while its catalog read is stalled. `workspace_close` returned the unconfirmed-close error after 2.00 seconds while PostgreSQL still showed A's backend `idle in transaction`. A stayed in the registry and its profile stayed reserved. After the route recovered, the backend ended.
- **Shortcuts act only on screen.** The reviewer's `multi-connection-review` browser group opens the command palette shortcut with a third connection on screen and requires that only that pane's palette opens. It also requires that a file pane whose disconnect fails after a switch reads only its own workspace. Both pass.

The three stalled tests ran with `python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-desktop --features fixtures workspaces::tests::review::stalled -- --ignored --test-threads=1`: 3 passed.

One integration run on the final tree passed: Rust formatting, both generated contract checks, `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` and desktop Clippy without features. Tests: `cargo test --locked --workspace --exclude datastratum-desktop` (348 passed, 115 opt-in ignored), `cargo test --locked -p datastratum-desktop` (134 passed, 37 ignored) and the same with `--features fixtures` (134 passed, 90 ignored). The Redis, Valkey and MongoDB registry test was added afterwards and passes with the other `workspaces::` tests. It also ran `pnpm desktop:build` and all 60 desktop browser groups. The machine's disk filled during the first attempt and Docker Desktop stopped; the steps that failed for lack of space were rerun after space was freed and the fixture was brought up, seeded and verified again.

## 32 open connections

After the review fixes, the limit was raised from 16 to 32 ([ADR-022](../adr/0022-sessions-and-transactions.md#why-32-open-connections)). `a_window_opens_32_connections_and_refuses_the_33rd` opens 31 workspaces beside the first through `workspace_open` in the packaged IPC ACL. `workspaces_list` then reports 32 keys and a limit of 32, the 33rd open is refused with "32 connections are open, the most one window holds. Close a connection before opening another.", and each of the 32 answers a status read through its own key. The registry bound test uses the same constant.

The `multi-connection` browser group now opens 32 connected PostgreSQL connections in one window at 1440 × 900, with the limit taken from the host's `workspaces_list`. The open button disables at 32. The newest connection is selected and in view, and the overflow button reports more than 20 connections to the left. Repeated presses reach the first connection, which then shows its own Explorer when selected. Twelve arrow-key presses select the 13th connection and keep it in view. Closing one re-enables the open button. This check found that any pane's status report scrolled the strip back to the selection, so the overflow buttons appeared to do nothing; the strip now follows only a change of selection, of the open connections or of the selected tab's own text.

One integration run on the final tree, at 32, passed on the same machine: Rust formatting, both generated contract checks, the workspace Clippy command with all features and desktop Clippy without features, `cargo test --locked -p datastratum-desktop` (135 passed, 37 ignored) and the same with `--features fixtures` (135 passed, 90 ignored), as the test summary lines count them (this record first said 136), the three stalled tests against PostgreSQL 16.16 (the deadline at 15.00 seconds, the unconfirmed close at 2.00 seconds), `pnpm desktop:build` and all 60 desktop browser groups. `cargo test --locked --workspace --exclude datastratum-desktop` was not rerun: nothing outside the desktop crate changed after its run above.

## Re-review

A second review of the fixes found that a close could still be reported as confirmed when no server confirmed it, and that the catalog deadline ended open transactions. It added six tests, five of which failed. The fixes were checked on the same machine and fixture as above.

- **R1. A close is confirmed only by the server.** Ending a PostgreSQL session that may hold a transaction now sends `ROLLBACK` and waits up to two seconds for the acknowledgement; without one, the session reports that the rollback was unconfirmed. A close that finishes after `workspace_close` returned keeps its outcome, and a session the workbench ended earlier without confirmation is reported by the next close. `stalled::reopened::a_retried_close_of_an_idle_stalled_connection_is_never_confirmed` and `stalled::reopened::a_retried_close_during_a_stalled_read_is_never_confirmed` stall the route and then retry the close; Both now return the unconfirmed close on retry, after 3.0 and 18.2 seconds. The workspace has left the registry, PostgreSQL still shows the backend `idle in transaction` at that moment, and the backend ends once the route recovers.
- **R2. The deadline ends only the catalog session.** A catalog read with no answer within 15 seconds fails and retires only the Explorer's native catalog connection. SQL and Data tabs keep their sessions and transactions. `stalled::reopened::a_transient_stall_does_not_end_an_open_transaction` passes: after the stall, the backend is still `idle in transaction` and the editor still answers. The rewritten `stalled::a_stalled_catalog_read_ends_at_its_deadline` opens a transaction in an editor, stalls a column lookup and requires the "keep their sessions" error between 14 and 30 seconds. It came after 15.01 seconds. The session still resolves to its workspace; after the route recovers, listing Explorer objects reopens the catalog under the same session id, the column lookup succeeds, and the editor reports the same backend pid inside its open transaction. Closing the workspace then ends that backend.
- **R3. Profile actions do not wait on another workspace.** Connect, disconnect and the SQLite and DuckDB file paths wait for their own workspace's state before taking the desktop-wide profile action lock. `stalled::reopened::the_profile_lock_is_not_held_while_waiting_on_a_stalled_connection` opens a file in another workspace while A is stalled. The bound is 4 seconds, and the open took 8 milliseconds.
- **R4. A close that finishes late leaves on its own.** `stalled::reopened::a_finished_close_leaves_the_registry_without_a_second_request` passes: 22 seconds after the first close, the workspace has left the registry without a second request. In the renderer, a tab whose close is still running is shown as Closing, is never reused for a new connection, and follows the close until it reports how it ended. The `multi-connection` browser group checks this with a close that stays running for three requests and ends unconfirmed.
- **R5.** Saving private drafts before a close waits at most three seconds; otherwise the close stops at once and says why.
- **R6.** The index-proposal and migration-apply documents poll while hidden only while their build or transaction runs; waiting for review they poll only on screen.
- **R7.** The six key-browser edit paths take the key browser's lock through its guard, so its published record stays current.
- **R8.** The shared-pool refusal takes the editor count from its constant.

All eight stalled tests ran with `python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-desktop --features fixtures workspaces::tests::review::stalled -- --ignored --test-threads=1`: 8 passed. The two R1 tests ran again after the final wording change and passed.

One integration run on the final tree passed:
- Rust formatting and both generated contract checks.
- `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` and desktop Clippy without features. The first run found one redundant pattern match; it was fixed and both Clippy commands were run again.
- `cargo test --locked --workspace --exclude datastratum-desktop`: 348 passed, 115 ignored.
- `cargo test --locked -p datastratum-desktop`: 135 passed, 37 ignored.
- The same with `--features fixtures`: 135 passed, 95 ignored, which includes the five new opt-in tests.
- `pnpm desktop:build` and all 60 desktop browser groups.

After the final change to the editor's disconnect message, `cargo test --locked -p datastratum-application` and the workspace Clippy command were run again.

## Third pass

A third review found that Disconnect held the desktop-wide profile lock while it waited, without a bound, for a SQL tab whose statement was in flight on a route that stopped delivering (R9). It added two tests, one of which failed. It also found four minor issues. The fixes were checked on the same machine and fixture as above.

- **R9.** Disconnect releases the profile lock once it has taken the session out of the workspace, before it waits for tabs to end. A SQL tab whose statement has not ended two seconds after its close requested the cancel stops waiting and drops the statement. That retires its connection without an answer, and such a session never reports a confirmed end. `stalled::third::a_disconnect_waiting_on_a_stalled_statement_does_not_hold_the_profile_lock` passes: a file open in another workspace took 3 milliseconds while the Disconnect waited. When the route recovered after 1.1 seconds, the cancel arrived and the Disconnect was confirmed. `stalled::third::a_close_with_a_statement_in_flight_is_never_confirmed_while_the_server_runs_it` still passes.
- **R10.** With `BEGIN` and `SELECT pg_sleep(60)` in flight on a stalled route, the first `workspace_close` answered "within 2 seconds" after 2.0 seconds. The close then finished, and the second call, at 5.1 seconds, reported it unconfirmed while the server still showed the backend `active`. The workspace had left the registry. In the renderer, a tab asks again only while native answers that the close is still running. The `multi-connection` browser group now also checks a close that finishes between its answer and the registry read: the tab reads the kept outcome once and makes no further call.
- **R11.** Every PostgreSQL session now makes one round trip before it ends: `ROLLBACK` when a transaction may be open, otherwise a protocol Sync, which runs no SQL. Only that answer confirms the end. A session dropped right after the server answered a cancelled statement counts as confirmed only when no transaction was open, and a session that the server ended itself counts as confirmed.
- **R12.** A connect, SQLite file open or DuckDB source open that waited while its workspace was closing is refused. If the workspace's final close ran while the request was opening, the request closes what it opened and reports that instead.
- **R13.**
  - The failed-reopen message has its full stop.
  - An outcome kept for a later `workspace_close` expires after ten minutes, and at most 32 are kept.
  - The renderer reads the real outcome when a close ends between its two calls.
  - A launcher session that ends without confirmation says so at once. For a saved profile, Disconnect now reports it too.
  - The gap between the profile lock's state check and the command's own use of the state lock is left open. The code explains why; on a stalled route it lasts at most the 15-second catalog deadline.

One integration run on the final tree passed:
- Rust formatting, `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` and desktop Clippy without features. The first Clippy run found an unused method outside tests and a complex type. Both were fixed and both Clippy commands were run again.
- `cargo test --locked -p datastratum-postgres -p datastratum-application`: 40 passed.
- With the development fixture owner, the application crate's fixture tests: 27 passed. The postgres crate's `fixture` test target: 14 passed. On the first run, three SQL-tab tests failed because a session dropped after a confirmed cancel reported an unconfirmed end. That led to the confirmed-cancel rule in R11. The PostgreSQL administration test was not run, because it needs its own TLS server.
- `cargo test --locked -p datastratum-desktop`: 135 passed, 37 ignored.
- The same with `--features fixtures`: 135 passed, 97 ignored.
- The ten stalled tests through `manage.py exec --target development --role reader … --ignored --test-threads=1`: 10 passed.
- `pnpm desktop:build` and the `multi-connection` and `multi-connection-review` browser groups.

## Fourth pass

A fourth review found that an unconfirmed close said a transaction "is never committed" when a write already sent had committed (R14), and that ordinary closes on a working route were reported unconfirmed (R15). It added six tests, five of which failed. It also found two minor issues. The fixes were checked on macOS arm64 against PostgreSQL 16.16 on loopback.

- **R14.** The unconfirmed-close message, the README, ADR-022 and `Session::close` now say that nothing more is sent on such a session, so a transaction that was open and idle will not be committed, and that a statement already sent, `COMMIT` included, may have completed; its own record says outcome unknown. `stalled::third::fourth::a_close_that_abandons_a_write_in_flight_does_not_say_it_was_never_committed` passes with the writer role: the row version changed during the stall, the journal says `outcome_unknown`, and the close was unconfirmed after 9.3 seconds.
- **R15.** On a working route the server's answer now confirms the close. Each case is measured from the test's own `workspace_close` call:
  - `BEGIN` and a running statement, then Close: the cancel is answered, the session sends `ROLLBACK` and waits for it, then Terminate. Confirmed in 4.2 ms.
  - Stop inside a transaction, then Close, tab close or Disconnect: the same `ROLLBACK` is sent right after the Stop is answered; each close is confirmed within 0.1 seconds.
  - A Data tab page read waiting on a lock, then Close or tab close: the close cancels the read on the server and waits up to two seconds for its answer; the read transaction ends with `ROLLBACK` and the close's own round trip confirms the session. Confirmed in 18.2 ms.
  - A result refused here (over 8 MiB), then Close: the transport reads the rest of the reply without keeping it, sends Terminate at ReadyForQuery (after `ROLLBACK` if a transaction is open), and the close is confirmed from that answer in 1.6 ms.
  - `COMMIT` is never sent. A statement abandoned at the bound on a stalled route still leaves its session unconfirmed.
- **R16.** Only a FATAL or PANIC 57P01, 57P02 or 57P04 reported to a running statement counts as the server's own end. `only_a_fatal_server_end_confirms_a_retired_session` in the postgres `fixture` target checks both sides: a user's `RAISE` of 57P01 in a transaction leaves an unconfirmed end, and `pg_terminate_backend` during `pg_sleep` in a transaction gives a confirmed one.
- **R17.**
  - Both close errors end with a full stop.
  - An outcome kept past ten minutes is no longer reported, even before a later close prunes it.
  - The comment on `profile_action` names the unbounded wait for a Data tab Apply at close.

One integration run on the final tree passed:
- Rust formatting, the workspace Clippy command with all features and desktop Clippy without features. The first workspace Clippy run found a `let` returned from a block; it was fixed and both commands were run again.
- `cargo test --locked -p datastratum-postgres -p datastratum-application`: 40 passed.
- With the development fixture owner, the postgres crate's `fixture` target: 15 passed; the application crate's fixture tests: 27 passed; the desktop Data tab lifecycle tests: 5 passed.
- The sixteen stalled and fourth-pass tests with `--ignored --test-threads=1`: 14 passed with the reader role and the two writer tests passed with the writer role.
- `cargo test --locked -p datastratum-desktop`: 135 passed, 37 ignored. The same with `--features fixtures`: 135 passed, 103 ignored.
- Both bindings checks, `pnpm desktop:build` and the `multi-connection` and `multi-connection-review` browser groups.

## Fifth pass

A fifth review found that two `table_browse` tests in the repository's own CI step had failed since the third-pass fixes (R18). It also found that three ordinary closes on a working route were still reported unconfirmed (R19): Stop on a streaming result, a row over the SQL tab's 1 MiB page budget, and the query builder's metadata read. And it found that the README claimed a rollback for a refused autocommit write (R20). It added nine tests, three of which failed. The fixes were checked on macOS arm64 against PostgreSQL 16.16 on loopback.

- **One mechanism.** `Session::retire` is now the one place a session is retired. When a close follows, the session is settled: within two seconds the rest of every reply is read to ReadyForQuery, `ROLLBACK` is sent if a transaction is open, never `COMMIT`, and then Terminate. The close reports from that outcome. A retired session that is dropped without a close is disconnected instead (see the sixth pass). A Data tab read in a read-only transaction that is abandoned also gets a cancel request. A Stop, a deadline and a close send their own cancel. A result refused here and every writer get no cancel.
- **R18.** `byte_bounded_continuation_and_dropped_read_retires_its_session` and `read_only_connection_preserves_role_search_path_and_reports_oversized_values` pass unchanged.
- **R19.** Each close on a working route was confirmed:
  - Stop while rows stream, then Close: in 1.7 ms, in autocommit and inside `BEGIN`.
  - A row over the page budget, then Close: in 1.5 ms.
  - Close while the query builder loads metadata: in 1.9 to 4.7 ms, at six delays.
  - A reply that keeps coming past the bound still ends unconfirmed after 1.99 seconds.
- **R20.** A reply refused here used to close the socket mid-reply, so a write in autocommit might have been aborted by the disconnect. It is now read to the end, so such a write completes. `fifth::a_refused_write_in_autocommit_commits_and_is_recorded_as_outcome_unknown` pins the commit, the `outcome_unknown` record and the confirmed close. A transaction that was open is rolled back.

One integration run on the final tree passed:
- Rust formatting and both Clippy commands.
- `cargo test --locked --workspace --exclude datastratum-desktop`: 348 passed, 116 ignored.
- Every command of the "Run real engine checks" step in `.github/workflows/checks.yml`, with the role each names, including the engine probes for MongoDB, Redis and Valkey.
- The postgres crate's `migration_apply`, `table_import`, `restricted_read`, `schema_snapshot` and `import_capacity` targets, and the designer fixture script.
- The application crate's fixture tests: 27 passed.
- The 25 `review::stalled` tests, each under the role it names: 19 with the reader role, 5 with the writer role and 1 with the owner role. All passed.
- The desktop `table_lifecycle` tests: 5 passed.
- `cargo test --locked -p datastratum-desktop`: 135 passed, 37 ignored. With `--features fixtures`: 135 passed, 112 ignored. Two earlier runs each failed one `mcp_clients` test at `Registry::open`, which matches the store-lock flake fixed on `main`, and passed when run again.
- Both bindings checks, `pnpm desktop:build` and the `multi-connection` and `multi-connection-review` browser groups.

## Sixth pass and follow-up

A sixth review checked the settle by listing every place a PostgreSQL session is retired or a client dropped, and compared that list with the author's. It judged the branch mergeable, with no blocker or major finding, and added four passing tests.

- **Call sites.** `settle` is called from two places, `Session::retire` and the drop of an `Operation`. A client leaves a session only in `settle` and in `close`.
- **No cancel reaches a write nobody asked to stop.** The settle sends a cancel only while a Data tab read-only transaction holds the session, and that guard borrows the session exclusively. `an_abandoned_apply_gets_no_cancel_and_an_abandoned_page_read_gets_one` holds it: an abandoned Apply went on waiting on its lock for 0.9 seconds, and an abandoned page read was cancelled.
- **Writers.** The settle's Sync is answered after everything the writer sent, so its `ROLLBACK` cannot follow a `COMMIT` that was sent. Nothing reads the settle's result as committed or rolled back. The lost-acknowledgement tests of staged edits, the designer, migration apply and import pass unchanged, and each still verifies from a fresh session.
- **Memory.** A reply of about 8 GB abandoned at its second row was discarded with resident memory flat at 61 to 63 MiB, and ended unconfirmed at the two-second bound.
- **A late cancel (N6).** The settle's own cancel could land on the settle's own `ROLLBACK` when the abandoned read had just finished. 4 of 240 closes during a query-builder metadata read then said "could not confirm" on a working route. The settle now sends `ROLLBACK` once more when the first is answered with SQLSTATE 57014. After the change the author measured 0 of 240 closes unconfirmed and 200 of 200 runs of the builder close test. The reviewer then measured 0 of 720 closes unconfirmed, with the repeat taken in 23 of them, and 120 of 120 runs of the test.
- **A retired session that is dropped (N4).** It is not settled. It is cancelled if it was a Data tab read, then disconnected, and the server rolls back at the disconnect. The settle runs on the wire only when a close follows. `a_data_tab_read_stopped_outside_a_close_is_cancelled_and_dropped` pins this.

The integrated tree was then checked once on macOS 27.2.1 arm64 against PostgreSQL 16.16 from a build folder that held nothing from another checkout. Rust formatting, both generated contract checks, both Clippy commands, the workspace tests, the desktop suite with and without `--features fixtures`, `pnpm desktop:build` and every browser group passed. So did every command of the "Run real engine checks" step with the engine probes, all 28 `review::stalled` tests under the owner role, the 5 `table_lifecycle` tests, and the postgres crate's `migration_apply`, `table_import`, `restricted_read` and `schema_snapshot` targets.

## Earlier integration run

- After rebasing onto `integration`, one integration run on the final tree passed. It covered Rust formatting, both generated contract checks, the CI Clippy command, and desktop Clippy with and without `--features fixtures --tests`. It ran `cargo test --locked --workspace --exclude datastratum-desktop`, then `cargo test --locked -p datastratum-desktop` (120 passed, 36 opt-in skipped) and the same suite with `--features fixtures` (120 passed, 86 opt-in skipped). It also ran `pnpm desktop:build` and all 59 desktop browser groups on Chromium 149.0.7827.55. In an earlier run before the rebase, two existing timing-sensitive tests failed once under parallel load. They passed in three isolated reruns and in both integration runs.

## Reproduction

```sh
python3 scripts/fixtures/manage.py up --profile relational
python3 scripts/fixtures/manage.py seed --profile relational --size small
python3 scripts/check-multi-connection-desktop.py
cargo test --locked -p datastratum-desktop workspaces::
python3 scripts/fixtures/manage.py exec --target development --role reader -- \
  cargo test --locked -p datastratum-desktop --features fixtures workspaces::tests::review::stalled -- --ignored --test-threads=1
pnpm desktop:build && pnpm desktop:test multi-connection multi-connection-review
python3 scripts/fixtures/manage.py down
```

[Observer](../../scripts/check-multi-connection-desktop.py) · [Live proof](../../apps/desktop/src-tauri/src/workspaces/live_proof.rs) · [Registry tests](../../apps/desktop/src-tauri/src/workspaces/tests.rs) · [Browser checks](../../apps/desktop/tests/multi-connection-browser.mjs)

## Limitations

- MongoDB, Redis or Valkey, MariaDB and DuckDB were not held open in the live run. Each workspace has its own MongoDB browser and key browser through the same registry and header. Their IPC tests that run without fixtures pass through a one-workspace registry. Their fixture-gated suites were not rerun.
- The live proof drove the IPC handlers in a test process. It did not use a packaged app or a WebView. The browser group exercised the React shell against a synthetic host.
- SQL Server keeps its separate launch mode and is not yet a workspace.
- MySQL and MariaDB editors keep eight sessions per connection outside the shared pool of 20 PostgreSQL editor sessions.
- Commands that open a session go to the connection on screen. An MCP "open in editor" hand-off is taken by the pane on screen. If it belongs to a connection that is not on screen, that pane refuses the editor and the grant ends as uncertain after 20 seconds. No SQL runs under another connection's identity. This was established by reading, not by a test.
- An MCP SQL grant checks for an open workspace holding its revision when each call starts. A call already running when that workspace closes finishes on its own restricted connection, within its statement timeout and limits.
- A Data tab Apply in flight on a stalled route is still waited for by Disconnect and Close, because abandoning it would lose its receipt. This was established by reading.
- A stalled MySQL, MariaDB, Redis, Valkey or MongoDB server was not exercised. Their disconnects still hold the profile lock while they end their sessions. The 15-second deadline covers only PostgreSQL catalog reads. MySQL and MariaDB status reads rely on their driver's 10-second I/O timeout.
- The settle was not exercised on an SSH route. The verified-TLS route was exercised for a refused frame only.
- When a run deadline's cancel and the settle's own cancel both arrive late, one repeated `ROLLBACK` may not be enough. The close is then reported as unconfirmed on a read-only session. This was not produced.
- A restricted (MCP) read that stops at its cap can have several requests outstanding when a frame is refused. That it then ends confirmed or unconfirmed, never wrongly, was established by reading.
- `backup_restore` did not run in the review: the reviewing machine has no PostgreSQL 16 client tools. `ai_context` reads were not exercised against the settle.
- Memory with 32 connections that are all running statements was not measured.
- Closing a Data tab whose rollback the server did not confirm still reports the generic "Could not confirm shutdown" message, not the open-transaction wording SQL tabs use.
- The bounded draft save before a close was checked by reading and type checking, not by a browser test. Disconnecting a saved profile while its workspace waits on the database was checked by reading; the file-open path has a test.
