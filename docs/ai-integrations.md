# Connect an assistant to DataStratum

Use **Tools → AI integrations** to let an assistant work with a database you choose. The assistant starts a local MCP companion. DataStratum holds the database connection and asks you what to share. You can verify the connection before giving the assistant any database access.

[Connect Codex to PostgreSQL through MCP](https://www.youtube.com/watch?v=hw2KWuGAV00) (YouTube, 7:00)

**Start with Explore and one table.** The assistant can explain the visible structure without reading rows. Shared information may be retained by the assistant or sent to its provider. Use the [built-in assistant](guide/assistant.md#configure-ai-providers) separately if you want to choose a provider inside DataStratum.

## Connect once, then approve each conversation when it needs access

1. Keep DataStratum open. Choose **Connect assistant** and select your app.
2. Choose one setup method. If **Preview install** is available, check the target file and DataStratum entry, then confirm the edit. Otherwise use the command or file instructions. Keep existing servers and settings. The paths shown in DataStratum belong to this installation.
3. Start a conversation in the assistant. Starting it asks nothing: no window opens and nothing appears in DataStratum. When the assistant first needs DataStratum, or calls `request_access`, one request appears in DataStratum without a code. The assistant's call returns at once with `authorization_required`; it never waits for you.
4. In DataStratum, choose **Review request** on the request you expect. Only then does that assistant's own process show a small DataStratum pairing window with a six-digit code. It stays above other windows but does not take the keyboard from DataStratum. Type the code into DataStratum within 90 seconds. Keep the code out of chat. A request allows three wrong codes in total, whichever code they were typed against, and shows at most five codes; after either limit it ends and the assistant must ask again. If the code expires, choose **Review request** again for a new one.
5. Choose **Verify it works**. Copy the test prompt into the paired assistant and let it call `get_session_context`. A fresh response on that session confirms communication. An empty database list is expected before you grant access.

Closing the code window, dismissing the notice and rejecting the request are different. Closing the window or dismissing the notice keeps the request: review it later from **Manage**. Only **Reject** ends it. The window also closes by itself when you confirm or reject, when the code or request expires, after three wrong codes or five codes, or when DataStratum or the assistant quits. An unreviewed request ends after 10 minutes.

An app that supports MCP sign-in over HTTP, such as the Codex CLI, can also sign in once. You type a code from its browser page and trust it for one session, for 24 hours or until you revoke it. It then connects without a code, and each session still starts without database access. Assistant sign-in is off until you turn it on under **Trusted assistants**, and it is not available on Windows yet. [Trust an assistant that signs in](guide/mcp-clients.md#trust-an-assistant-that-signs-in)

Several requests from the same kind of assistant are shown together. Approve or reject each one: every conversation is a separate process with its own access. A rejected conversation cannot ask again, and another conversation with the same assistant name cannot ask for one minute. At most 16 requests wait at once, and each conversation can start at most three requests.

| App | Manual setup if needed |
| --- | --- |
| [Codex](https://developers.openai.com/codex/mcp/) | Run the displayed CLI command or merge the TOML section into your Codex home configuration. Start a new session and check `/mcp`. |
| [Claude Code](https://code.claude.com/docs/en/mcp) | Run the displayed user-scope command in a terminal. Start Claude Code and check `/mcp`. |
| [Claude Desktop](https://modelcontextprotocol.io/docs/develop/connect-local-servers) | Open **Settings → Developer → Edit Config**, merge the entry under `mcpServers`, fully quit and reopen Claude Desktop. |
| [Cursor](https://cursor.com/docs/context/mcp) | Merge the entry into `.cursor/mcp.json` under your home directory. Restart Cursor and enable the server. |
| [VS Code](https://code.visualstudio.com/docs/copilot/reference/mcp-configuration) | Choose the format for your setup. Copilot Global uses `mcp-config.json` with `mcpServers`. The legacy local configuration uses `mcp.json` with `servers`. |
| Other MCP client | Choose a local STDIO server. Use the exact executable and separate arguments shown in setup. A client that accepts only remote URLs needs a different transport. |

Save your edits and close configuration editors before applying a change. Codex, Claude Desktop and Cursor offer an installation preview where supported. Updating an existing file requires macOS or Linux and a filesystem that can exchange files atomically. On Windows, edit existing files manually. A program writing through an already-open file handle can lose a late change even when the path has been replaced safely.

When setup refuses an edit, check for an existing `datastratum` entry or an unexpected config location. Preview again or use manual setup for a custom location or unsupported file format. If a recovery filename appears, keep both files and compare their contents privately before restoring your intended settings. If you moved the app, check both absolute paths before replacing a stale entry. Never add a database password to an assistant configuration.

## Choose database access

Select **Manage → Choose database access**. Pair the assistant once for this session. You can share databases from several saved connections without adding another MCP configuration. Choose a connection here to load its databases. You can leave the Explorer tree closed.

Use **One database** to share a single database or restrict schema access to individual objects. For SQLite, open the file in DataStratum first and select its `main` database.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/assistant-access-dark.png">
  <img src="images/assistant-access-light.png" width="1280" alt="The access form for one MariaDB database showing the connection, database and access presets.">
</picture>

Use **Multiple databases** for a server. Choose how the set should behave when the server changes.

| Choice | Databases shared now | Databases added later |
| --- | --- | --- |
| **Selected** | Check exact names. Use search for long lists. System databases require an explicit selection. | Stay private. |
| **All current user databases** | The full list of eligible user databases shown at review. | Stay private. |
| **All current and future user databases** | Current user databases plus a separate confirmation for future access. | Newly visible user databases can receive the default permissions while the set is active, including databases the login only recently gained permission to see. |

Choose **Default access** and change individual databases as needed. For example, give the assistant schema access to `orders` and read-only analysis on `orders_staging`. Review the environment, login, exceptions and permitted operations. Each set has one access duration. Confirm with the grant button naming the reviewed role when SQL is included, then **Add another connection** to share from a different server.

Both **All** choices exclude system databases, including PostgreSQL templates and SQL Server replication distributors. To share one explicitly, choose **Selected → Show system databases**. Metadata permissions in a set cover all eligible objects in each member, including objects that become visible later.

New databases in a future set inherit the default permissions. Overrides stay with the databases you picked. The first page of `get_session_context` or unfiltered `list_databases` asks DataStratum to refresh future access. You can also use **Refresh database set…** in the original window. Refreshing never extends the expiry.

On MySQL, MariaDB and MongoDB the name identifies a database within the server. Redis and Valkey use the logical database number. If you plan to reuse a name or number for different data, revoke the old access first. A replacement between refreshes can look like the original database.

Future SQL access requires a current database where DataStratum can verify the proposed SQL login. Review the default permissions and result sharing before confirming future access. If you enable automatic sharing, results from newly visible user databases can reach the assistant without another desktop review. A separate SQL grant using an ordinary MySQL or MariaDB reader can still reach an excluded database if the login has permission.

If two targets have the same name, ask the assistant to list their connection handles from `get_session_context`. Match the intended entry under **Manage → Scope and operations** before continuing. A handle identifies a grant on the current session. The SQL grant has its own handle.

For example, ask “List every database shared with you in DataStratum, including each connection handle and its permissions. Follow all pages. If two databases have the same name, ask which handle to use before reading either one.”

## Choose when the assistant needs you

Start with a preset and review each permission before granting access. The choices depend on the engine, database and login.

| Preset | Starting permissions |
| --- | --- |
| **Explore** | Allow schema and statistics. Keep queries, plans, monitoring, navigation and drafts blocked. |
| **Analyze** | Add read-only SQL, estimated query plans and available monitoring checks. |
| **Develop** | Add permission to open workbench documents and unsent SQL drafts. Running a draft is a separate decision. |
| **Custom** | Adjust individual permissions. For example, allow plans and require approval for queries that return data. |

**Block** excludes the operation. **Ask first** waits for you before proceeding. **Allow** lets the assistant work within the reviewed scope until access ends. The result setting is independent. With **Review each result before release**, the database runs the approved query and holds its response for you. With **Release within the selected limits automatically**, the assistant can receive bounded results immediately. Review the selected option carefully. Analyze and Develop start with automatic sharing on fixed, nonproduction targets. Production starts with review. Including future databases starts with result review. Automatic sharing that you choose for such a policy applies to the databases reviewed at that time. A database that joins later always starts with review of each result; review the policy again to release its results automatically.

For example, to let an assistant analyze development data uninterrupted, choose **Analyze**, check the database login and limits, and choose automatic release. To check each statement yourself, choose **Ask first** for read-only SQL. You can still let the assistant explore the schema without prompting.

The separate PostgreSQL staging workflow requires one approval for an exact cell change. These preferences never authorize general database writes.

The selected object list limits metadata, relationships, navigation and object-specific proposals. It excludes free-form SQL drafts, SQL execution and monitoring. Sharing all eligible objects can include newly visible objects and, on PostgreSQL or SQL Server, schemas beyond the initial picker. The live schema comparison reports differences in the first bounded pages of two shares. Check for truncation and use the reviewed PostgreSQL snapshot workflow when that evidence is needed.

**Check the database role before granting SQL.** An ordinary MySQL or MariaDB reader can query other databases allowed by its privileges. PostgreSQL reads stay in the selected database and can span schemas. For a privileged login, DataStratum restricts SQL to SELECT on ordinary application tables in the reviewed database. Those tables can still contain sensitive data. Views, system objects and arbitrary functions are excluded. Use a dedicated read-only login whose table privileges match what you intend to share.

In **Review database access**, check **Read-only SQL**, **SQL results** and **Access duration**. **Permission details** lists individual operations. If the inspected administrator login is appropriate, **Grant access as** followed by its role name approves that scope. **Use schema only** prepares a narrower review. Production SQL requires a separate opt-in. SQLite uses a read-only handle to the selected file. The initial SQL limits are 50 rows, 16 KiB and 10 seconds per statement. [SQL limits and role guidance](guide/mcp-clients.md#let-a-paired-client-run-its-own-read-only-sql)

### Choose an access duration

Choose **15 minutes**, **1 hour**, **8 hours** or **No time limit for this session**. The last choice lasts until you revoke access or the assistant or database disconnects. Use it to work through the day with a client such as Codex. Statement limits still apply. The assistant can run queries without prompts when you choose **Allow** for read-only SQL and **Share automatically** for results.

For a saved server database or set, **Until revoked** appears when the paired client proves its identity with a signing key. An assistant you trust after sign-in has no such key, so its database access always ends with its session. SQLite file shares and standalone SQL grants offer session-scoped durations only. The separate PostgreSQL table, comparison and one-use workflows keep their own expiry choices.

Remembered access can resume after restart only for the original verified assistant registration and matching open database connection, login and privileges. Open the original saved connection yourself. DataStratum never reopens it or retrieves credentials automatically for restoration. In a new window, use **Manage → Remembered access → Restore access** if needed. A new pairing, key or changed target needs a fresh review.

## Try a task

Choose an example under **Manage** or paste a prompt into the paired assistant. Use only prompts that fit your grant.

- “List every database I shared and its allowed actions. Check all pages and tell me if discovery was incomplete. Don’t read any rows.”
- “Find the orders table, explain its foreign keys and show the columns covered by each index. Flag anything you could not inspect.”
- “Compare the visible columns of orders in my two shared databases. Identify incomplete pages and distinguish engine type names from confirmed differences.”
- “Estimate a weekly order count query. Explain the planned scan. Send the query to my editor for review and leave it unsent.”

### Available capabilities

| Engine | Schema and statistics | Reviewed handoffs | Read-only SQL | Monitoring |
| --- | --- | --- | --- | --- |
| PostgreSQL | Tables, columns, indexes, relationships and structural definitions under both roles | Table, diagram and SQL drafts | Yes, subject to inspection | Same login and database |
| MySQL, MariaDB | Tables, views, columns, indexes, relationships and structural definitions | Table, diagram and SQL drafts | Yes, subject to inspection | Selected catalog session and database counters |
| SQL Server | Relational catalog | Table, diagram and SQL drafts | No | Engine-dependent |
| SQLite | Main database in the selected file | Table, diagram and SQL drafts | Read-only file session | No |
| MongoDB | Collection metadata, indexes and statistics | Collection and diagram | No | No |
| Redis, Valkey | Logical database and keyspace statistics | Diagram | No | No |

PostgreSQL catalog access requires the dedicated `ds_ai_meta` role and visibility under the saved login. Both roles must see all key and included columns for an index to appear. Expression and partial indexes require visibility of every column on the table. This also applies to index counters. Structural definitions omit private expressions and view bodies.

Redis and Valkey metadata do not include key values. A denied or unavailable metric does not establish zero activity. Check the [engine and client coverage](verification/ai-integrations.md) and the [tests for duration changes, administrator access and reconnection](verification/mcp-grant-lifecycle.md).

### What monitoring can answer

Use **Inspect server activity** to investigate a slow table or a possible lock wait. Ask the assistant to report what it could observe and the limits of that observation. Monitoring uses fixed checks and discloses no statement text. It can include activity outside the tables you are working on.

- On PostgreSQL the activity and lock checks cover other sessions with the same login in this database. They require statistics access under the metadata role. Leave monitoring off when that access is inappropriate.
- On MySQL and MariaDB the activity check observes the desktop catalog connection. Separate SQL editors have their own sessions. The lock check counts InnoDB waits in the selected database.
- On SQL Server the activity check targets other sessions for the same login and database when the server allows that inspection.

For example, ask “Check whether my database sessions are waiting on locks. Tell me what you could inspect and whether the result covers my SQL editor.”

## Review, revoke and recover

When **Database grants** lists more than five grants, type an assistant, connection or database name to filter that list. The heading still shows the full count. **Escape** clears the search. This only changes what you see on the dashboard. Review the full scope in **Manage** before changing access.

The AI button shows activity and the number of waiting decisions. For an **Ask first** request, check the assistant, database, environment and exact action. **Allow once** covers that request. **Allow for session** also permits later calls to the same tool on the same grant, including different arguments or SQL. Comparing schemas uses the exact pair of grants. Denying a request keeps the rest of the grant intact.

Under **Manage**, **Allowed for this session** shows temporary tool approvals and the databases they cover. **Pause assistant access** clears those approvals, stops new work and withdraws pending results. Resume restores access that is still valid. Expiry keeps running while paused. Check **Recent activity** for decisions. You can pause an assistant with access remembered until revoked even while it is disconnected. Pausing cannot retract results already delivered or undo a query already run.

Use **Trusted assistants** to end one session of an assistant that signed in, or to revoke its trust and end all its sessions.

After restoring DataStratum's data from a backup, review **Trusted assistants**, and AI integrations under **Manage**. A backup can hold assistant approvals and grants that you revoked after it was taken, and the assistant still has its own key. On macOS the approval store, which also holds Recent activity, is excluded from Time Machine, so a Time Machine restore makes assistants pair again; other backup tools may still copy it.

Recent activity keeps each journal entry for 30 days, within 4 MiB for the activity journal and 4 MiB for the SQL journal. A burst of requests, or repeated session context and discovery, cannot remove an assistant's earlier disclosures sooner: those keep small windows of their own and are still counted in each grant's summary. When older entries leave, the list says how many. Each grant keeps a summary of its disclosures, rows and bytes, with the first and last time, for as long as the grant or its remembered approval exists.

Use **Change duration…** to shorten or extend one independent grant or a whole set, then **Save duration**. A set owns the duration of its members. For linked SQL, edit the owning database grant or set. **Change permissions…** opens a replacement review. Select the original target and check the permissions, exclusions, future access and result sharing. The current grant stays active while you edit or cancel. Confirming the replacement applies the newly reviewed scope.

To reuse settings, name the current selection in **Saved access preferences**. Save up to four individual database grants and four database sets per profile. A set with exclusions saves its remaining named members as **Selected**. Open SQLite files manually each time. Profiles store choices locally without credentials, session handles or temporary approvals.

After pairing, choose **Review saved preferences** and check the connection list. **Connect and review** inspects the current targets. Confirm the full list using the final grant button, which identifies the reviewed SQL role or roles when applicable. A missing or changed connection needs a new review. DataStratum grants each entry in order. If confirmation is interrupted, check which entries are active before trying again. Removing a saved profile leaves existing grants unchanged.

Open **AI integrations** from the workbench or Activity to find incoming requests. For a query, inspect the submitted SQL and exact response before releasing it. For a draft, check the target, reason and complete SQL. Accepting the handoff opens a fresh, unsent editor. Review the text yourself before deciding whether to run it. A proposal can affect many rows if you later execute it.

When opening a database in a set, DataStratum checks the destination and your grant again. If verification fails, the database connection may be open, but the requested document stays closed. Check the active grant and server, then ask the assistant to submit a fresh request.

In **Manage**, open **Databases and exclusions** to search the members of a set. **Revoke from set…** ends one database grant and prevents the set from adding it back. A database that disappears during refresh also stays excluded. Revoking only SQL can leave metadata access in place. Review any separate grants that could still reach the same data. **Revoke database set…** stops the entire set, including future access even when it has no current members.

Removing the last member ends a **Selected** or **All current user databases** set. A future set can stay active with zero members until you revoke it, the connection closes or the grant expires.

Use **Revoke database access…** for an independent share or **Revoke client access…** for the entire client. Closing the owning connection or bridge ends live access. Session-scoped approvals need a fresh grant. A verified client’s **Until revoked** approval may remain under **Remembered access**. Use **Revoke remembered access…** there to end its ability to resume. Information already delivered cannot be recalled. Removing the configuration only stops future launches. Revoke active permissions separately. Standard clients need a new approval for each new conversation, and only once that conversation needs access.

| What you see | What to check |
| --- | --- |
| No request in DataStratum | Ask the assistant to call `request_access`. Starting a conversation never creates one. Keep DataStratum open and check that the client enabled the local server. |
| No code window | Choose **Review request** in DataStratum. The code appears only after that, in the assistant's own window. |
| `authorization_required` | The conversation is not approved yet. Review its request in DataStratum, then ask the assistant to call `get_session_context`. |
| Verification still waiting | Run the test prompt after opening verification, in the same paired session. With multiple sessions on a registration, keep only the intended session connected for the check. |
| No databases or an old handle | Check the grant, session and expiry. Ask the assistant to refresh its session context after access changes. |
| A trusted assistant asks to sign in again | Its trust ended or covered one session. Check **Trusted assistants**, then run its login command again. |
| Remembered access stays offline | Reconnect the original signing client, open the matching saved database with the original login, and check whether access is paused. Use **Restore access** from the window holding the connection. |
| A database is already shared | Check existing grants on this connection. Choose **Change permissions** to review a replacement. For a whole-server policy, resolve overlapping user database grants first. |
| A new database is missing | Check the set mode and exclusions. Refresh a future set and read any notice. Ask the assistant to follow every `nextAfter` page. |
| Check future access | Read the notice on the set. Check the connection, permissions and remaining capacity, then choose **Refresh database set…**. Confirm that the new database appears in **Databases and exclusions**. |
| Inventory or review incomplete | Check the login's visibility. A server inventory is limited to 1,024 names and 256 KiB. A client session can have eight sets and 256 active database shares in total. Choose a smaller selection, or use **One database** if the full inventory cannot be verified. |
| Result pending | Review the exact response in DataStratum. Ask the assistant to retrieve the same result by its handle, without running the statement again. |
| A review is stale | Check the original window and database. Reopen the current request or ask for a fresh proposal. For an uncertain staging write, verify its receipt and database state before any retry. |
| Schema active, SQL suspended | Open **Review SQL status**, check the held failures and the reviewed login, then choose whether to resume or revoke. Schema access continues separately. |

See the [tool reference](../crates/mcp-bridge/README.md), [access design](adr/0024-ai-integrations.md) and [permission checks](verification/mcp-permissions.md) for the protocol, limits and tested workflows.
