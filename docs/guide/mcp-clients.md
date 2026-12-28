# External MCP clients

A paired MCP client such as Codex or Claude Code can see only what you grant it. What you share goes to the assistant and from there to its model provider. A SQL grant reads with the saved login's own rights, which can reach other schemas or databases on that server, so [use a login with few rights](#let-a-paired-client-run-its-own-read-only-sql). [AI integrations](../ai-integrations.md) covers setup by client.

[Control what an MCP client can read and change](https://www.youtube.com/watch?v=_yjPXvEHmyg) (YouTube, 7:00)

## Pair an external MCP client

Open **Tools → AI integrations → Connect assistant**. Choose your app and follow its setup instructions. You set this up once per app. After that, each conversation that needs DataStratum asks you for approval separately, with two exceptions: an app you [trust after it signs in](#trust-an-assistant-that-signs-in), and an assistant that proves its own signing key and has [remembered access](#remembered-access). Codex and Claude Code hold no such key.

### When the assistant starts

Starting Codex, or a new conversation in another assistant, does nothing in DataStratum. No window opens and no request appears. The DataStratum companion links to the desktop only when the assistant first calls one of its tools. A client that holds its own signing key links at start to prove that key, but it still creates no request.

### The request

The first call that needs access creates one request in DataStratum. Calling `request_access`, or any DataStratum tool except `get_session_context`, does this. The request appears quietly in **AI integrations**, with no code and no window. The assistant's call does not wait for you: it returns `authorization_required` at once, and the assistant is told to ask you to approve it in DataStratum. One conversation has at most one request waiting at a time.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/ai-request-dark.png">
  <img src="../images/ai-request-light.png" width="1280" alt="The sample shop's orders table with a notice at the bottom of the window: Codex is requesting access to DataStratum, with Review request and Dismiss buttons.">
</picture>

*A waiting request from Codex, rendered from the built frontend in a browser with sample data.*

### Review request and the code window

Choose **Review request** on the request you expect. DataStratum then creates a six-digit code and sends it to the companion for that conversation. Read the code in the **DataStratum pairing** window. Check that DataStratum’s code input has focus before typing. On macOS, if the code window takes focus, click the code input in DataStratum again. Never send the code to the assistant or paste it into chat.

The code reaches only the window of the conversation that asked. If you started several conversations, each one has its own request and its own window.

### What the limits mean

| Limit | What happens |
| --- | --- |
| 90 seconds per code | The code and its window expire. Choose **Review request** again to get a new code. |
| Three wrong codes per request | Wrong entries count across every code the request has shown. A new code does not reset them. After the third wrong entry the request ends. |
| Five codes per request | After the fifth code, the request ends. |
| 10 minutes per request | A request you do not review ends after 10 minutes. |
| Three requests per conversation | A conversation can ask three times in total. After that DataStratum refuses it. |
| 16 waiting requests | DataStratum refuses new requests from any assistant while 16 are waiting. |
| One minute after a rejection | Other conversations with the same assistant name cannot ask for one minute. |

When a request ends without a rejection, the assistant can ask again until it reaches the limit of three requests. A refused assistant receives the same neutral answer whatever the reason. The reason appears only in DataStratum's recent activity.

### Dismiss, close or reject

Dismissing the notice hides it, and the request keeps waiting. Closing the code window has the same effect: you can review the request again for a new code. Only **Reject request** ends a request on purpose. A rejected conversation cannot ask again.

The code window also closes by itself when you confirm or reject, when the code or request expires, when a limit ends the request, or when DataStratum or the assistant quits.

### Pairing is not database access

A paired conversation starts with no database permissions. It can call `get_session_context`, which returns an empty list until you grant access. You choose databases separately, as described below. Each paired conversation is a separate client with its own access.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/ai-integrations-dark.png">
  <img src="../images/ai-integrations-light.png" width="1280" alt="AI integrations with Codex connected: one active session, Sample shop / main shared with Schema permission for this session, and the pairing and access events under Recent activity.">
</picture>

*Codex paired with the sample shop's schema shared for this session, rendered from the built frontend in a browser with sample data.*

### Remembered access

An assistant can return without asking only if it proves its own signing key. It also needs an approval you chose to keep **Until revoked** on a saved server connection. Then the next conversation with that key resumes without a new request or code. Its access returns when you open the matching saved connection with the same login and privileges. Only one conversation with that key can be connected at a time.

Stock clients such as Codex hold no signing key. Through the companion, each new conversation pairs again, and its access lasts at most for that conversation. A copied configuration or a matching assistant name carries no access.

### Trust an assistant that signs in

An app that supports MCP sign-in over HTTP can connect without a code after you trust it once. Only the Codex CLI was tested. This is separate from the companion: an app that starts the `datastratum-mcp` companion always pairs with a code, even when it uses the name of an app you trust. Assistant sign-in is not available on Windows yet.

Trust only recognizes the app. It shares no database. Every session of a trusted assistant starts without database access, and you choose access for each session under **Manage**.

1. Open **Tools → AI integrations**. Under **Trusted assistants**, choose **Turn on assistant sign-in**. It is off until you do this. DataStratum then listens on an address on this computer, `http://127.0.0.1:` and a port it keeps. It refuses connections from other user accounts. Keep sign-in off on a computer that other people use at the same time: while DataStratum is closed, another account could take that port and answer the assistant in its place.
2. Choose **Set up an assistant**. In `config.toml` in your Codex home folder, put the shown entry in place of any existing `datastratum` section. The entry holds only the address, not a secret. Do not commit it to a project.
3. Run `codex mcp login datastratum` in a terminal. Your browser shows a page with a six-digit code.
4. In DataStratum, choose **Review sign-in** on the sign-in you just started. Type the code from the browser page, choose how long to trust the app, and choose **Trust app**. Nothing is chosen for you. Never send the code to the assistant. If the page did not open or you closed it, choose **Deny sign-in** and run the login command again: DataStratum cannot show the code itself.

| Choice | The app connects without a code | It ends when |
| --- | --- | --- |
| **This session only** | For one conversation | That conversation ends, stays unused for 30 minutes, or DataStratum closes |
| **For 24 hours** | For every conversation in that time, also after a restart | 24 hours pass, or you revoke it |
| **Until I revoke it** | For every conversation, also after a restart | You revoke it |

A sign-in waits five minutes and allows three wrong codes. At most four wait at once. The name on a sign-in is chosen by the app, so approve only one you just started. Signing in again creates a separate trust that needs its own approval, whatever its name.

**Trusted assistants** lists each trust with its open sessions:

- **End session** stops one conversation, its database access and its running work. The other conversations continue. The app can open a new session without a code, and that session starts without database access.
- **Revoke trust…** ends all sessions of that trust and their database access. The app must sign in again. If DataStratum cannot save the revocation, it says so and keeps trying: leave it open until the trust leaves the list.
- **Turn off assistant sign-in…** ends every trusted session and closes the address. Trust for 24 hours or until revoked stays saved and works again when you turn sign-in on.

When database access expires, the assistant loses that database and stays trusted. Ending trust cannot recall information the assistant already received. A session with no requests for 30 minutes ends on its own.

Restoring DataStratum's data from a backup can restore trust that you revoked after the backup was taken. Review the list after a restore. On macOS the trust store is excluded from Time Machine. On Linux, leave the `assistant-trust` folder in DataStratum's data folder out of your backups.

### Pause, Forget and Revoke

**Pause** stops new work for an assistant that is already paired. It also clears its approvals for the session and withdraws its pending results. Paused remembered access stays paused when that assistant reconnects. Pause does not cover new pairings: another conversation can still ask, and once you approve it, it starts unpaused.

**Revoke client access…** ends one paired conversation's grants and any remembered access stored for it. **Forget assistant…** does this for every conversation of that assistant, connected or not, so all its remembered access is removed too. If one of these revokes fails, Forget still carries out the others and says how many failed. A conversation whose revoke failed may still have its grants: the list then shows what is left, and you choose **Forget assistant…** or **Revoke client access…** again until nothing is. After either one, the assistant must ask again, and you confirm a new code. **Revoke remembered access…** removes one stored approval that is not in use, so the assistant can no longer resume it. None of these can recall information the assistant has already received.

### If it does not work

- **Claude Desktop does not see DataStratum after setup on Windows.** The Store package can write a new configuration into a private copy of AppData. In **Tools → AI integrations → Connect assistant**, select **Claude Desktop** and use **Copy configuration**. In Claude Desktop, open **Settings → Developer → Edit Config**. In `claude_desktop_config.json`, merge the `datastratum` entry under `mcpServers`. Keep existing servers and other settings. Quit and reopen Claude Desktop and ask it to call `request_access`.

- **No request appears.** Keep DataStratum open, check that the assistant enabled the DataStratum server, and ask it to call `request_access`. Starting a conversation never creates a request.
- **No code window appears.** Choose **Review request** first. The window opens on the computer and in the desktop session where the assistant runs. On Linux it needs a graphical display.
- **The code did not match.** Check that you are reading the window of the request you reviewed. A new code keeps the remaining wrong attempts.
- **The assistant says DataStratum is not accepting a request.** Check recent activity in DataStratum for the reason: a rejection, three requests from that conversation, a recent rejection of that name, or 16 waiting requests. Start a new conversation if this one was rejected or used its requests.
- **`authorization_required` after you confirmed.** Ask the assistant to call `get_session_context` again in the same conversation. A different conversation needs its own approval.
- **The sign-in does not appear.** Check that **Trusted assistants** shows **Sign-in on**. A sign-in ends after five minutes: run the login command again.
- **Sign-in stopped, the port is in use.** Another program holds the address. Stop the assistants that use it before you go on, because they may be talking to that program. Close the other program and choose **Try again**.
- **A trusted assistant asks to sign in again.** Its trust ended, or it was for one session only. Run the login command again.
- **Preview install or Preview removal says a different entry already uses the name datastratum.** The assistant already has a `datastratum` entry that names another companion, for example after you moved between the installer from the Releases page and the Microsoft Store version. DataStratum neither replaces nor removes it, so the preview offers no **Install configuration** or **Remove configuration** button. Edit or delete that entry in the assistant's settings or configuration file, then choose **Preview install** again.
- **Remembered access does not return.** Open the original saved connection with the same login, check that access is not paused, and close other conversations of that assistant.

### After pairing

Setup continues with **Choose database access**: select a saved connection. Use **One database** for object-level choices, including SQLite. With **Multiple databases**, check specific names, share all current user databases or explicitly include future user databases. Check the default permissions, exceptions and expiry before confirming. **Add another connection** shares another server with the same paired assistant. Then choose **Verify it works** and send the test prompt to your assistant.

Review requests in the workbench. In **Manage**, inspect a database set to refresh future access, revoke one grant or end the set. Ordinary MySQL and MariaDB readers can read across databases where their privileges allow it. Privileged SQL stays within the reviewed database. See [AI integrations](../ai-integrations.md) for setup, supported engines, prompt examples and revocation. The following specialized grants remain available under **Manage**.

Pairing starts with zero database permissions. To share PostgreSQL metadata, connect a saved profile, select a base table in Explorer, then choose the paired client and **Review metadata grant**. Review the database, profile revision and role. Choose one to three columns, set the duration to 15 minutes or one hour and confirm disclosure. The client can request the approved column names, native types and nullability through `describe_object`. It can keep or forward definitions it receives. Each grant is limited to a single table, zero data rows and 4 KiB per response. The database login needs access to the dedicated `ds_ai_meta` role described in [the assistant guide](assistant.md#review-an-ai-request-about-a-postgresql-table).

The installed desktop and companion communicate locally. The desktop holds the database credentials.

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

The reader must have only explicit column read privileges on the table, must be separate from the table owner, and must have no elevated privileges, role memberships or schema creation rights. The desktop checks the ordinary heap table, its primary key and the effective privileges in a dedicated read-only transaction. Inherited and partitioned tables, row policies and generated columns are not supported.

### Share an estimate or open its SQL in a desktop tab

Select an eligible PostgreSQL table in Explorer. Under **AI integrations**, choose a paired client and **Review query plan**. Choose the primary key and up to two other supported columns, enter a bigint starting key and choose **Preview estimate locally**. DataStratum estimates the generated five-row query through the same dedicated `ds_mcp_reader` role used for row-page reviews.

Review the complete plan the client would receive. It contains node types, planner costs, estimated row counts and widths. Estimated counts can reveal table size or selectivity. The SQL text and bound value are displayed locally. To allow an editor handoff as well, check **Also allow opening this SQL as an unsent desktop draft**. Confirm the disclosure and choose **Grant access**.

For 15 minutes, the paired session can discover the opaque handle with `list_query_grants` and call `explain_query` once. With editor permission it can then call `open_in_editor` once. The desktop opens and focuses a fresh SQL tab containing the reviewed statement and an empty parameter. Supply a value and use the ordinary **Run** actions if you want to execute it. Revocation, expiry, source changes and unconfirmed replies retire the affected permission. Check existing tabs after an uncertain handoff.

### Review a staging row change from a paired client

1. Connect to a saved PostgreSQL profile classified as **Staging**. Pair the MCP client in **AI integrations**. In **Table Data**, select a text cell and choose **Allow a row change proposal…**. Check the client, original value and row key before allowing one proposal. The scope lasts up to 15 minutes on that paired session.
2. The client calls `list_change_grants`, submits one typed replacement with `propose_data_changes` and queues its proposal with `request_execution`. You can continue working while the proposal waits. The desktop shows the expected and proposed values, saved connection, restricted writer, exact statement and six typed parameters.
3. Choose **Review approval…**. **Approve and apply once** admits one transaction on the reviewed staging connection. If the proposed text already matches the current value, the desktop offers **Decline** and keeps the request pending until you decide or it expires. **Decline** ends the request. The decision expires after five minutes or when its parent scope expires, whichever comes first. The client can read its own approval and job status while its pairing and grant are valid.
4. If someone changed the row, inspect the conflict and use **Keep database value**. If the commit acknowledgement was lost, choose **Verify on fresh session**. Verification records what another connection sees once the original writer has ended. The original commit receipt remains uncertain. Quitting after **Approve and apply once** and before the outcome is recorded asks first, but does not wait: the next start shows the change as **Request denied** if it was not yet sent, or as **Commit outcome unknown**, to verify on a fresh session. [Limits](../verification/limits.md)

A row change proposal supports one non-null PostgreSQL `text` field of up to 256 UTF-8 bytes on an ordinary table with a single `bigint` primary key. Empty text is valid. The native writer requires a restricted `ds_mcp_row_writer` role and checks the table for additional effects, including triggers, rules and dependent constraints. The client receives opaque handles and status. The current database value, row identity, SQL and credentials stay local.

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
