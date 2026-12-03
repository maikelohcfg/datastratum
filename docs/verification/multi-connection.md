# Several open connections

One desktop window holds several connections, each in its own native workspace. Every command names exactly one workspace, and background grants resolve only the session they were issued for. [Decision](../adr/0022-sessions-and-transactions.md) · [Desktop guide](../../apps/desktop/README.md#work-with-several-connections)

## Live proof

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

- **A stalled connection no longer delays the others.** Registry lookups read what each workspace's state machines published when they last released their lock, and never take the lock. The review test `stalled::a_stalled_connection_does_not_delay_another_workspace` routes workspace A's PostgreSQL connection through a relay, opens a transaction, stalls the relay during a catalog read, and requires that resolving workspace B's session and checking B's profile stay prompt. It passes. A further test, `stalled::a_stalled_catalog_read_ends_at_its_deadline`, stalls a catalog read and requires that it fail with "stopped answering" between 14 and 30 seconds, after which A's session no longer resolves and A closes. The read ended with that error after 15.02 seconds. The Redis or Valkey key browser and the MongoDB browser publish the same records. The registry test `key_value_and_document_sessions_resolve_to_their_own_workspace` checks that their sessions and profiles resolve to their own workspace and stop resolving once released; neither was run against a live stalled server.
- **An unconfirmed close is reported.** `stalled::closing_a_stalled_connection_is_not_reported_as_closed` closes A while its catalog read is stalled. `workspace_close` returned the unconfirmed-close error after 2.00 seconds while PostgreSQL still showed A's backend `idle in transaction`. A stayed in the registry and its profile stayed reserved. After the route recovered, the backend ended.
- **Shortcuts act only on screen.** The reviewer's `multi-connection-review` browser group opens the command palette shortcut with a third connection on screen and requires that only that pane's palette opens. It also requires that a file pane whose disconnect fails after a switch reads only its own workspace. Both pass.

The three stalled tests ran with `python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-desktop --features fixtures workspaces::tests::review::stalled -- --ignored --test-threads=1`: 3 passed.

One integration run on the final tree passed: Rust formatting, both generated contract checks, `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` and desktop Clippy without features. Tests: `cargo test --locked --workspace --exclude datastratum-desktop` (348 passed, 115 opt-in ignored), `cargo test --locked -p datastratum-desktop` (134 passed, 37 ignored) and the same with `--features fixtures` (134 passed, 90 ignored). The Redis, Valkey and MongoDB registry test was added afterwards and passes with the other `workspaces::` tests. It also ran `pnpm desktop:build` and all 60 desktop browser groups. The machine's disk filled during the first attempt and Docker Desktop stopped; the steps that failed for lack of space were rerun after space was freed and the fixture was brought up, seeded and verified again.

## 32 open connections

After the review fixes, the limit was raised from 16 to 32 ([ADR-022](../adr/0022-sessions-and-transactions.md#why-32-open-connections)). `a_window_opens_32_connections_and_refuses_the_33rd` opens 31 workspaces beside the first through `workspace_open` in the packaged IPC ACL. `workspaces_list` then reports 32 keys and a limit of 32, the 33rd open is refused with "32 connections are open, the most one window holds. Close a connection before opening another.", and each of the 32 answers a status read through its own key. The registry bound test uses the same constant.

The `multi-connection` browser group now opens 32 connected PostgreSQL connections in one window at 1440 × 900, with the limit taken from the host's `workspaces_list`. The open button disables at 32. The newest connection is selected and in view, and the overflow button reports more than 20 connections to the left. Repeated presses reach the first connection, which then shows its own Explorer when selected. Twelve arrow-key presses select the 13th connection and keep it in view. Closing one re-enables the open button. This check found that any pane's status report scrolled the strip back to the selection, so the overflow buttons appeared to do nothing; the strip now follows only a change of selection, of the open connections or of the selected tab's own text.

One integration run on the final tree, at 32, passed on the same machine: Rust formatting, both generated contract checks, the workspace Clippy command with all features and desktop Clippy without features, `cargo test --locked -p datastratum-desktop` (136 passed, 37 ignored) and the same with `--features fixtures` (136 passed, 90 ignored), the three stalled tests against PostgreSQL 16.16 (the deadline at 15.00 seconds, the unconfirmed close at 2.00 seconds), `pnpm desktop:build` and all 60 desktop browser groups. `cargo test --locked --workspace --exclude datastratum-desktop` was not rerun: nothing outside the desktop crate changed after its run above.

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
- A stalled MySQL, MariaDB, Redis, Valkey or MongoDB server was not exercised. The 15-second deadline covers PostgreSQL catalog reads and the MySQL and MariaDB status ping.
