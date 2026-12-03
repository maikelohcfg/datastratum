# ADR-022 · Sessions, transactions and open connections

**Status** Implemented in the desktop. Extends the session ownership in [ADR-004–007](0004-native-results.md) to several open connections. **Owner** Coordinating engineer.

The desktop window can hold several database connections at once, in any mix of engines and including two profiles of the same engine. Each open connection lives in its own native workspace. A workspace owns one connection's state machine (PostgreSQL from a saved profile or the launcher, MySQL or MariaDB, Redis or Valkey, SQLite, DuckDB or local analytics) and its own MongoDB browser. Rust keeps an ordered registry of up to 16 workspaces and always keeps one, so the window has a place to connect. Rust issues each workspace key as a random UUID. The key is not derived from a profile or a session. [Registry](../../apps/desktop/src-tauri/src/workspaces.rs)

## One explicit target per command

Every WebView command names exactly one workspace in the `datastratum-workspace` invoke header. The command payloads are unchanged. Before the command runs, Rust refuses a missing or non-canonical key and a key that is no longer open. Inside the workspace the existing checks still apply: the session, connection id and revision, editor, data tab and review ids. A session id from another workspace therefore finds nothing and fails. The WebView maps each session id to the workspace that confirmed it. Commands that open a session (connect, choose a file, open analytics, start a backup, transfer or plugin) go to the workspace on screen.

Work that outlives its command carries the native session it was issued for. This covers MCP and AI grants, index proposals, comparisons, private fixtures, portable drafts and change jobs. That work resolves the workspace that currently owns the session. When no open workspace owns it, the work receives a detached workspace that never connects. Its binding checks then fail instead of reaching another connection. A restored MCP registration attaches only to the workspace that holds its saved profile. An MCP SQL grant ([ADR-021](0021-restricted-read-service.md)) names a saved connection and revision instead of a session. It is reviewed, granted and run only while a workspace holds exactly that revision. Each call still opens its own dedicated restricted connection, and the call is refused once that connection closes. Focus, recency and order never select a target for background work.

A saved profile is open in at most one workspace. The check runs under the global profile action lock. A connection id and revision therefore identify one workspace, and profile edits stay blocked while any workspace holds that profile.

## Sessions and transactions

A transaction belongs to one editor or data session. That session belongs to one catalog session in one workspace. Switching connections changes only which pane is visible. Every pane stays mounted, hidden and inert, so its documents, results, staged edits and open transactions remain as they were. No native call runs on a switch. Disconnecting a connection ends only that workspace's sessions. Closing a workspace closes its sessions and file handles: PostgreSQL rolls back an open transaction, and a write whose acknowledgement is lost is still reported as unknown. Quitting closes every workspace concurrently. Each PostgreSQL workbench shutdown is bounded at two seconds.

The three background job slots and 20 PostgreSQL editor sessions are shared by every workspace. MySQL and MariaDB keep their limit of eight editor sessions per connection outside that pool. SQLite and DuckDB tabs keep their existing per-source limits.

Global native events for MCP query, migration-plan and row-change hand-offs are taken only by the connection on screen. Taking a request consumes it.

## Consequences

- SQL Server keeps its separate launch mode for now. The registry and header are engine-agnostic, so a saved SQL Server profile can later join as another workspace part.
- An MCP hand-off addressed to a connection that is not on screen is not taken. The client receives the existing timeout or refusal.
- The same profile cannot be open in two workspaces at once.
- Each open connection keeps its React tree and native state. That memory is bounded by the 16-workspace limit and the shared session limits.

[Registry and isolation tests](../../apps/desktop/src-tauri/src/workspaces/tests.rs) · [Live proof](../../apps/desktop/src-tauri/src/workspaces/live_proof.rs) · [Switching browser checks](../../apps/desktop/tests/multi-connection-browser.mjs) · [Verification](../verification/multi-connection.md)
