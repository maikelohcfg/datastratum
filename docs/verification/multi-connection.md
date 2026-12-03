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

- Six registry tests pass through the packaged IPC ACL. They cover header parsing (only the canonical key), the 16-workspace bound and its empty replacement, job slots and editor sessions shared across workspaces, and two SQLite files in two workspaces. With those files they check cross-workspace refusal, disconnect isolation and `workspace_close`. They also cover the MCP and AI confusion case: a session's grant resolves only to that session's workspace. Once that session closes, the grant resolves to a detached workspace even while another connection stays open.
- The `multi-connection` browser group checks the connection strip on a synthetic host that requires the header on every command. It covers accessible tab names, opening a new connection from a connected Explorer and admitting a file into the new workspace, and a production label in text. It also covers switching back without any native re-read, with the open object document intact, arrow-key navigation, a confirmation before closing a live connection, and closing only that workspace. Every connection command carried a workspace key, and session commands carried the key of the workspace that owned the session. The window-level `sqlserver_launcher` query is the only unscoped command besides the registry's.
- The MCP SQL acceptance test (`scripts/mcp_sql_acceptance.py --port 21090`, its own disposable TLS PostgreSQL 16.16) holds four saved profiles open in four workspaces. Inspection is refused before the profile is open. With the reader's connection closed and the writer's still open, a reader grant fails closed with `unavailable` and returns no rows. After the reader reopens the same revision, the grant runs as `ds_shell_reader` again. Afterwards the database checksum was unchanged, and no reader session and no fixture value, SQL text or password remained.
- After rebasing onto `integration`, one integration run on the final tree passed. It covered Rust formatting, both generated contract checks, the CI Clippy command, and desktop Clippy with and without `--features fixtures --tests`. It ran `cargo test --locked --workspace --exclude datastratum-desktop`, then `cargo test --locked -p datastratum-desktop` (120 passed, 36 opt-in skipped) and the same suite with `--features fixtures` (120 passed, 86 opt-in skipped). It also ran `pnpm desktop:build` and all 59 desktop browser groups on Chromium 149.0.7827.55. In an earlier run before the rebase, two existing timing-sensitive tests failed once under parallel load. They passed in three isolated reruns and in both integration runs.

## Reproduction

```sh
python3 scripts/fixtures/manage.py up --profile relational
python3 scripts/fixtures/manage.py seed --profile relational --size small
python3 scripts/check-multi-connection-desktop.py
cargo test --locked -p datastratum-desktop workspaces::
pnpm desktop:build && pnpm desktop:test multi-connection
python3 scripts/fixtures/manage.py down
```

[Observer](../../scripts/check-multi-connection-desktop.py) · [Live proof](../../apps/desktop/src-tauri/src/workspaces/live_proof.rs) · [Registry tests](../../apps/desktop/src-tauri/src/workspaces/tests.rs) · [Browser checks](../../apps/desktop/tests/multi-connection-browser.mjs)

## Limitations

- MongoDB, Redis or Valkey, MariaDB and DuckDB were not held open in the live run. Each workspace has its own MongoDB browser and key browser through the same registry and header. Their IPC tests that run without fixtures pass through a one-workspace registry. Their fixture-gated suites were not rerun.
- The live proof drove the IPC handlers in a test process. It did not use a packaged app or a WebView. The browser group exercised the React shell against a synthetic host.
- SQL Server keeps its separate launch mode and is not yet a workspace.
- MySQL and MariaDB editors keep eight sessions per connection outside the shared pool of 20 PostgreSQL editor sessions.
- Commands that open a session go to the connection on screen. An MCP hand-off for a connection that is not on screen is not taken.
