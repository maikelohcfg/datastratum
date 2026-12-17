# External MCP clients

A paired MCP client such as Codex or Claude Code can see only what you grant it. [AI integrations](../ai-integrations.md) covers setup by client.

## Pair an external MCP client

Open **Tools → AI integrations → Connect assistant**. Choose your app and follow its setup instructions. When the client starts, its bridge opens a separate local window. Select the pending request in DataStratum and enter the six-digit code within 90 seconds. Three incorrect entries retire the request.

Choose **Verify it works** and send the test prompt to your assistant. Then use **Choose database access** to select a saved connection. Use **One database** for object-level choices, including SQLite. With **Multiple databases**, check specific names, share all current user databases or explicitly include future user databases. Check the default permissions, exceptions and expiry before confirming. **Add another connection** shares another server with the same paired assistant.

Review requests in the workbench. In **Manage**, inspect a database set to refresh future access, revoke one grant or end the set. Ordinary MySQL and MariaDB readers can read across databases where their privileges allow it. Privileged SQL stays within the reviewed database. See [AI integrations](../ai-integrations.md) for setup, supported engines, prompt examples and revocation. The following specialized grants remain available under **Manage**.

Pairing starts with zero database permissions. To share PostgreSQL metadata, connect a saved profile, select a base table in Explorer, then choose the paired client and **Review metadata grant**. Review the database, profile revision and role. Choose one to three columns, set the duration to 15 minutes or one hour and confirm disclosure. The client can request the approved column names, native types and nullability through `describe_object`. It can keep or forward definitions it receives. Each grant is limited to a single table, zero data rows and 4 KiB per response. The database login needs access to the dedicated `ds_ai_meta` role described in [the assistant guide](assistant.md#review-an-ai-request-about-a-postgresql-table).

**Revoke client access…** ends the grant and its reconnect authority. Standard clients pair each new bridge process. A cooperating client can prove a separately held signing key to request reconnection within the original grant period. A copied configuration or matching display name carries no grant. The installed desktop and companion communicate locally. The desktop holds the database credentials.

### Share a PostgreSQL schema comparison with a paired MCP client

Capture the same schema from two saved PostgreSQL connections using **Browse schemas → Capture snapshot**. In **AI integrations**, choose the paired session and **Review comparison grant**. Select the reference capture first and the target second. DataStratum uses their saved credentials to check both current schemas against the captures. The selector can also use two compatible captures from the same saved profile.

Expand **Exact comparison result** to inspect what the client will receive. The disclosure includes the capture IDs, schema, confirmed object names and classifications, and a count of uncertain observations. A limited capture can leave a difference uncertain. Names seen only in those uncertain observations stay local. The complete result must fit within 32 observations and 4 KiB. Choose 15 minutes or one hour, accept the disclosure and grant access.

The paired client uses `list_comparison_grants` to find its grant and `compare_schemas` to receive the reviewed result. To let the client bring the plan to you, also select **Allow the client to open a migration proposal in DataStratum** when granting access. This option requires a complete compatible pair and a plan with at least one step. After receiving the comparison, the client can use `propose_migration` to open or focus the matching **Migration plan** tab. Keep the PostgreSQL or disconnected workbench open for this handoff. Applying the plan is a separate desktop action.

**Revoke comparison grant…** withdraws comparison access for this session. Pairing and other grants have their own controls. The external client can retain results it already received. [Tool arguments and receipts](../../crates/mcp-bridge/README.md)

### Share one PostgreSQL row page with a paired MCP client

Select a table in Explorer, open **AI integrations**, choose the paired session and select **Review row-read grant**. The table needs a single bigint primary key. The key is always included. Choose up to two other eligible bigint, boolean or text columns, an optional exclusive starting key, and a limit of one, three or five rows. Select **Preview rows locally** to see the actual cells and exact UTF-8 JSON. An oversized page must be narrowed and previewed again.

Choose a 15-minute or one-hour expiry and confirm disclosure. The paired client can use `list_row_read_grants` to discover the handle and `execute_read_query` to receive that page once. **Revoke row grant…** withdraws unused access. A changed page or a change in the selected connection or database privileges requires a fresh review. An unconfirmed delivery can have reached the client and consumes the grant. The client may retain the delivered page.

A database administrator can provision the reader for a specific table. This example uses PostgreSQL 16, an existing table with a bigint primary key named `id`, and the saved login `workbench_login`.

```sql
CREATE ROLE ds_mcp_reader NOLOGIN;
GRANT USAGE ON SCHEMA public TO ds_mcp_reader;
GRANT SELECT (id, status, is_gift) ON public.orders TO ds_mcp_reader;
GRANT ds_mcp_reader TO workbench_login WITH INHERIT FALSE, SET TRUE;
```

The reader must have only explicit column read privileges on the table, must be separate from the table owner, and must have no elevated privileges, role memberships or schema creation rights. The desktop checks the ordinary heap table, its primary key and the effective privileges in a dedicated read-only transaction. Inherited and partitioned tables, row policies and generated columns fall outside this revision.

### Share an estimate or open its SQL in a desktop tab

Select an eligible PostgreSQL table in Explorer. Under **AI integrations**, choose a paired client and **Review query plan**. Choose the primary key and up to two other supported columns, enter a bigint starting key and choose **Preview estimate locally**. DataStratum estimates the generated five-row query through the same dedicated `ds_mcp_reader` role used for row-page reviews.

Review the complete plan the client would receive. It contains node types, planner costs, estimated row counts and widths. Estimated counts can reveal table size or selectivity. The SQL text and bound value are displayed locally. To allow an editor handoff as well, check **Also allow opening this SQL as an unsent desktop draft**. Confirm the disclosure and choose **Grant access**.

For 15 minutes, the paired session can discover the opaque handle with `list_query_grants` and call `explain_query` once. With editor permission it can then call `open_in_editor` once. The desktop opens and focuses a fresh SQL tab containing the reviewed statement and an empty parameter. Supply a value and use the ordinary **Run** actions if you want to execute it. Revocation, expiry, source changes and unconfirmed replies retire the affected permission. Check existing tabs after an uncertain handoff.

### Review a staging row change from a paired client

1. Connect to a saved PostgreSQL profile classified as **Staging**. Pair the MCP client in **AI integrations**. In **Table Data**, select a text cell and choose **Allow a row change proposal…**. Check the client, original value and row key before allowing one proposal. The scope lasts up to 15 minutes on that paired session.
2. The client calls `list_change_grants`, submits one typed replacement with `propose_data_changes` and queues its proposal with `request_execution`. You can continue working while the proposal waits. The desktop shows the expected and proposed values, saved connection, restricted writer, exact statement and six typed parameters.
3. Choose **Review approval…**. **Approve and apply once** admits one transaction on the reviewed staging connection. If the proposed text already matches the current value, the desktop offers **Decline** and keeps the request pending until you decide or it expires. **Decline** ends the request. The decision expires after five minutes or when its parent scope expires, whichever comes first. The client can read its own approval and job status while its pairing and grant are valid.
4. If someone changed the row, inspect the conflict and use **Keep database value**. If the commit acknowledgement was lost, choose **Verify on fresh session**. Verification records what another connection sees once the original writer has ended. The original commit receipt remains uncertain.

This revision supports one non-null PostgreSQL `text` field of up to 256 UTF-8 bytes on an ordinary table with a single `bigint` primary key. Empty text is valid. The native writer requires a restricted `ds_mcp_row_writer` role and checks the table for additional effects, including triggers, rules and dependent constraints. The client receives opaque handles and status. The current database value, row identity, SQL and credentials stay local.

### Let a paired client run its own read-only SQL

Save a PostgreSQL, MySQL or MariaDB connection whose login holds only the reads you intend to share, for example a role with `SELECT` on specific tables. Under **AI integrations**, choose the paired client and **Review SQL query grants**. Choose **Inspect role** next to the connection. DataStratum connects natively and shows the login and effective role. It also reports whether the role is a superuser, any privileges that could change data or schema, and the roles the login can assume.

- Inspection, the grant and every query require the same open database session. Disconnecting ends the grant and withdraws undelivered results. After reconnecting, review the login and grant access again, even if the saved profile is unchanged.
- The role review distinguishes ordinary readers from privileged logins. PostgreSQL readers may read across schemas in the selected database. For ordinary MySQL and MariaDB readers, the reviewed database is the default and native privileges can permit reads in other databases.
- Write privileges, superuser authority, visibility into other sessions or assumable roles trigger restricted SQL. MySQL and MariaDB classify applicable granted roles as administrative. For an explicitly approved privileged login, DataStratum permits SELECT on ordinary application tables in the reviewed database, including simple joins, grouping and `COUNT(*)`. System objects, views, arbitrary functions and switching roles are excluded. A changed identity or privilege snapshot invalidates the reviewed authority. PostgreSQL also requires the login to match the effective role.
- Ordinary application tables can contain sensitive data. Prefer a dedicated read-only login with privileges on just the tables you intend to share. MySQL and MariaDB also screen statements for executable comments, optimizer hints and access to session or binary log information. Review the native eligibility and warnings before granting access.
- Production connections are excluded until you select **Allow SQL grants on** that connection. The setting is not saved. It covers this revision of the profile until DataStratum restarts, so allow it again after each restart, and again after you edit the profile. Clearing it revokes that connection's grants.

Choose **15 minutes**, **1 hour**, **8 hours** or **No time limit for this session**. Set limits on rows (up to 200), result size (8–256 KiB in this form) and time (1–30 seconds). **Review each result before release** holds the response locally. **Release results automatically within the limits** sends it to the assistant without a desktop review. **Grant access as** followed by the inspected role name confirms the grant, including the displayed restrictions for an administrator login.

For independent SQL execution and explain permissions, choose **Manage → Choose database access**. **Ask first** applies before execution. The result sharing setting applies after execution. Guided server grants also offer **Until revoked** to clients with a verified signing key. Restoring that approval requires the original verified registration and an already open, matching connection and login. Use **Restore access** in its window when needed. [Manage access, duration and revocation](../ai-integrations.md#review-revoke-and-recover)

The client calls `list_sql_grants` to find its grant handle. It then sends one statement at a time with `execute_read_query` or `explain_query`, each taking `{"grant", "sql"}`. Each statement runs alone on a fresh connection in a read-only transaction. A write, DDL statement, data-modifying function, second statement or transaction change is refused by the database. The client never receives the server's message. `explain_query` returns the planner's estimate without executing the statement.

Results awaiting review appear at the top of the workspace. Each one shows the submitted SQL, a preview of the typed rows, any truncation and the exact JSON the client will receive. **Release to client** sends it once, and the client collects it with `get_query_result`. **Decline** withholds it.

A failed statement is held for review in the same way, because an error code can reveal data the statement read. Until you choose **Release codes to client**, the client sees only that the statement failed. After that it receives the error kind and the native SQLSTATE or error number. Held failures take one of the four review slots per grant. After eight failures the grant is **Suspended after repeated failures**. What counts depends on when the failure happens. A failure before the statement reaches the database does not count: the connection could not open or is closed in the desktop, a connection limit, or the login is no longer eligible. Every failure after that counts, because a statement can choose which error it causes, including a timeout, a row over 1 MiB, or a connection lost during the statement. Only your own cancellation is exempt. The client cannot run SQL until you choose **Resume**, which starts a fresh count. An automatic-release grant returns error codes directly.

**Revoke…** ends the grant, cancels a running statement and withdraws results that have not been sent. The grant also ends when the bridge session closes, when it expires or when the saved connection changes. The client may keep results it already received. The SQL activity log records statement digests, row counts and outcomes, never SQL text or values. [Decision](../adr/0021-restricted-read-service.md)
