# ADR-022 · Sessions, transactions and open connections

**Status** Implemented in the desktop. Extends the session ownership in [ADR-004–007](0004-native-results.md) to several open connections. **Owner** Coordinating engineer.

The desktop window can hold several database connections at once, in any mix of engines and including two profiles of the same engine. Each open connection lives in its own native workspace. A workspace owns one connection's state machine (PostgreSQL from a saved profile or the launcher, MySQL or MariaDB, Redis or Valkey, SQLite, DuckDB or local analytics) and its own MongoDB browser. Rust keeps an ordered registry of up to 32 workspaces and always keeps one, so the window has a place to connect. Rust issues each workspace key as a random UUID. The key is not derived from a profile or a session. [Registry](../../apps/desktop/src-tauri/src/workspaces.rs)

## One explicit target per command

Every WebView command names exactly one workspace in the `datastratum-workspace` invoke header. The command payloads are unchanged. Before the command runs, Rust refuses a missing or non-canonical key and a key that is no longer open. Inside the workspace the existing checks still apply: the session, connection id and revision, editor, data tab and review ids. A session id from another workspace therefore finds nothing and fails. The WebView maps each session id to the workspace that confirmed it. Commands that open a session (connect, choose a file, open analytics, start a backup, transfer or plugin) go to the workspace on screen.

Work that outlives its command carries the native session it was issued for. This covers MCP and AI grants, index proposals, comparisons, private fixtures, portable drafts and change jobs. That work resolves the workspace that currently owns the session. When no open workspace owns it, the work receives a detached workspace that never connects. Its binding checks then fail instead of reaching another connection. A restored MCP registration attaches only to the workspace that holds its saved profile. An MCP SQL grant ([ADR-021](0021-restricted-read-service.md)) names a saved connection and revision instead of a session. It is reviewed, granted and run only while a workspace holds exactly that revision. Each call opens its own dedicated restricted connection. The check for a workspace holding the revision runs when a call starts: once the workspace closes, the next call is refused, while a call already running finishes on its own restricted connection within its statement timeout and row and byte limits. Focus, recency and order never select a target for background work.

A saved profile is open in at most one workspace. The check runs under the global profile action lock. A connection id and revision therefore identify one workspace, and profile edits stay blocked while any workspace holds that profile, including one that is still closing.

## Registry lookups never wait on a connection

A workspace's state lock can be held across network I/O: a catalog read, or the ping behind a MySQL or MariaDB status read. Registry-wide lookups therefore never take it. Each state machine (the workbench, the Redis and Valkey key browser and the MongoDB browser) publishes what it holds whenever its lock is released: whether work is active, its session, and its saved profile and revision. Resolving a session for background work, checking whether a profile is open elsewhere or editable, and deciding whether any work is active read only those records. A connection whose server stops answering cannot delay another workspace, a profile action or a background call.

Catalog reads and the MySQL status ping also run under a 15-second client deadline. When it expires, the workspace ends that connection and reports that the database stopped answering. The server may keep the connection's sessions, and an open transaction, until it notices the connection ended, so the message asks the person to verify outstanding work before retrying it.

## Sessions and transactions

A transaction belongs to one editor or data session. That session belongs to one catalog session in one workspace. Switching connections changes only which pane is visible. Every pane stays mounted, hidden and inert, so its documents, results, staged edits and open transactions remain as they were. No native call runs on a switch. Disconnecting a connection ends only that workspace's sessions. Quitting closes every workspace concurrently. Each PostgreSQL workbench shutdown is bounded at two seconds.

The three background job slots and 20 PostgreSQL editor sessions are shared by every workspace. The refusal to open a 21st SQL or Data tab says that the pool is shared and that a tab can be closed in any connection. MySQL and MariaDB keep their limit of eight editor sessions per connection outside that pool. SQLite and DuckDB tabs keep their existing per-source limits.

A hidden pane is inert. Window keyboard shortcuts (the command palette, layout toggles, Table Data review) act only in the pane on screen. Hidden panes stop their one-to-three-second polling timers and resume them when they return to the screen. A status read that has no session to route by names its own pane's workspace, never the one on screen.

Global native events for MCP query, migration-plan and row-change hand-offs are taken by the pane on screen. Taking a request consumes it. An MCP "open in editor" request is taken before the pane knows which connection it is for. Native opens the editor on the grant's own connection, so no SQL runs under another connection's identity, but a pane on screen for a different connection refuses the editor, and after 20 seconds the grant ends as uncertain.

## Closing a connection

Closing a workspace closes its sessions and file handles: PostgreSQL rolls back an open transaction, and a write whose acknowledgement is lost is still reported as unknown. `workspace_close` reports a close as confirmed only when every engine reported its sessions ended:

- If the sessions have not ended within two seconds, the command fails with an unconfirmed close. The workspace stays in the registry, marked as closing, and the close keeps running. A closing workspace accepts only another close and status reads. It still counts as active and still holds its saved profile, so that profile cannot be opened in another workspace, edited or deleted. Background work no longer resolves to it. When the close finishes, the workspace leaves the registry.
- If an engine reports a close failure, the workspace leaves the registry and the command fails with that error, so the person verifies outstanding work.

The WebView keeps a connection's pane after a failed close only while `workspaces_list` still lists its workspace. It never remounts a pane for a workspace the registry has removed. Closing a tab whose state is Checking asks first, as for a live connection, because native may still hold its sessions. Closing a connection flushes that pane's private drafts before the workspace closes.

## Why 32 open connections

The registry holds at most 32 workspaces. The bound is not a measured ceiling: an independent review measured registry lookups, routing, shutdown and idle memory as flat or linear and small up to 64 open connections, with nothing breaking at 128 panes or 1,024 registry entries. The bound exists for what it limits:

- **Shared editor sessions.** The 20 PostgreSQL SQL and Data sessions are one pool for the window. With more than 20 PostgreSQL connections open, some cannot open a tab until a tab closes in another connection; the refusal says so.
- **Server connections.** One catalog session per PostgreSQL workspace plus the 20 editors gives at most 52 backends on one server, about half of a default `max_connections = 100`. At 64 connections that would be 84, most of the server.
- **Per-pane costs.** Every open connection keeps a mounted pane, a 30-second status poll and its window listeners, and each engine has its own ceilings that multiply with the count: DuckDB's 64 MB memory limit per engine and eight MySQL editors per connection. An idle connection measured about 0.15 to 0.2 MB of renderer heap and 256 DOM nodes; at 32 that is about 8 MB of heap and 8,000 DOM nodes. Open tabs, results and engine sessions were not measured and will dominate.

The first release held 16. The review that measured the costs above named the conditions for 32, and the limit was raised once all of them held: a stalled connection no longer delays the others, hidden panes are inert and stop their short polling, the strip shows overflow and keeps the selection in view, and the shared-pool refusal names the pool. Nothing measured supports 64, which would use most of a default PostgreSQL server for one window. The renderer takes the bound from `workspaces_list` instead of repeating it. Removing the bound is not an option: the other guards are per pool, and none limits mounted panes or server connections. A later replacement could suspend panes that are not on screen, or count connected sessions instead of open tabs.

## Consequences

- SQL Server keeps its separate launch mode for now. The registry and header are engine-agnostic, so a saved SQL Server profile can later join as another workspace part.
- An MCP "open in editor" hand-off for a connection that is not on screen ends its grant after 20 seconds. The client must request again with that connection on screen.
- The same profile cannot be open in two workspaces at once.
- Credentials stored for the session are desktop-wide per saved profile and revision. Closing the workspace that entered one does not drop it; only the same profile and revision can use it.
- The same SQLite file can be open read-write in two workspaces. Each has its own session, and SQLite arbitrates the file lock. Nothing tells the person that both tabs hold one file.
- One workspace can take all 20 shared PostgreSQL editor sessions and all three job slots. There is no per-workspace share.
- Each open connection keeps its React tree and native state. That memory is bounded by the 32-workspace limit and the shared session limits.

[Registry and isolation tests](../../apps/desktop/src-tauri/src/workspaces/tests.rs) · [Review tests](../../apps/desktop/src-tauri/src/workspaces/tests/review.rs) · [Live proof](../../apps/desktop/src-tauri/src/workspaces/live_proof.rs) · [Switching browser checks](../../apps/desktop/tests/multi-connection-browser.mjs) · [Verification](../verification/multi-connection.md)
