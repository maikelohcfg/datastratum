# Changelog

> **DataStratum 0.1.x is a technical preview.** Download the [0.1.4 technical preview](https://github.com/maikelohcfg/datastratum/releases/tag/v0.1.4) or [build from source](README.md#build-the-technical-preview-locally). GitHub installers lack publisher signatures, macOS notarization and automatic updates. See the [test record](docs/verification/release-0.1.4.md) and [known limitations](README.md#known-limitations).

This file records user-visible changes, newest first.

## Unreleased

Fixed a Windows Store permission check that could prevent saved profiles from loading and **Try a sample database** from opening. DataStratum now explains common storage errors and how to create a table in an empty SQLite file.

## 0.1.4 — 2026-12-28

The Microsoft Store package now requests the Visual C++ desktop runtime so DataStratum can start on Windows PCs that lack `VCRUNTIME140_1.dll`. See the [Windows repair steps](docs/guide/install.md#windows-reports-a-missing-visual-c-dll) for earlier installations.

Microsoft Store packages now use standard Windows file virtualization. New settings and history can be private to the package and may be removed on uninstall.

The guide links to [DataStratum on YouTube](https://www.youtube.com/@DataStratum-desktop). Open an engine page for a walkthrough or follow a short demo next to the task you are working on.

In PostgreSQL Table Data, the relationship arrow stays clear of the cell menu, even after fitting a column. Selecting a row by checkbox keeps your place in the grid.

On macOS, pressing **Tab** on an invalid MongoDB cell or Redis or Valkey hash value now focuses **Stage** and keeps the value available for correction. Closing the hash **Source** dialog returns focus to its button.

## 0.1.3 — 2026-12-27

Use **Help** or **F1** for steps about the current view, even offline. **Open guide in browser** opens the matching page in the [illustrated user guide](https://maikelohcfg.github.io/datastratum/). The guide covers setup, every engine, editing, troubleshooting and recovery. Search runs in your browser.

On Linux, DataStratum now uses the patched D-Bus library for Secret Service. Existing saved connections keep their credential references.

## 0.1.2 — 2026-12-27

Returning to a SQLite catalog now checks its tables before showing them. If a table was renamed elsewhere, Explorer updates too. Opening a table and switching files no longer lets a slow reply interrupt your next search.

Activity and Background jobs now share one export history per window. Switching connections during an export keeps the status current. If a refresh fails after a file check or cancellation, the last confirmed result stays visible.

On macOS, showing the pairing code no longer takes keyboard focus from the app that requested access.

In MongoDB, click a dash to check a field outside the grid preview. **Previous document** and **Next document** keep the field search so you can compare values. Exact lookups distinguish missing fields from similarly named ones.

Selecting a different SQLite or DuckDB file resets access to **Read only**. If DuckDB denies write access, you can switch to **Read only** and try opening the same file. Keyboard focus stays on the transfer status when you stop a copy.

Screen readers can identify the transfer review and result by name. If you stay on the running status or stop button, focus follows the result. Moving elsewhere keeps your place.

After a successful Redis or Valkey string edit, **Inspect again** returns to the refreshed key with its usual actions. In MongoDB, **Reload document** takes you back to the edited Int64 field when the fresh read confirms the same ObjectId.

Moving through the MongoDB grid skips full document reads while details are closed. Typing in large key lists and SQL grids does less work per keystroke. A layout change in another window now waits for your open cell editor to close. DuckDB announces staged values and deletions to screen readers.

The Microsoft Store packager now exposes only the workbench in Start. Its execution alias targets the MCP companion. The [CLI](apps/cli/README.md#using-the-microsoft-store-package) stays in the installation folder. The first Store submission uses this manifest with the unchanged 0.1.1 Windows binaries.

## 0.1.1 — 2026-12-26

Choose an engine and use **Save and connect** to start browsing. Open a table, collection or keyspace in Explorer to see the first bounded page. You can search loaded objects, switch between open tabs and find saved queries without running them.

Redis and Valkey give long keys more room. Start a string edit from its row and review the exact key before applying. A filtered scan can continue through empty batches within a time and batch limit. You can stop it at any time.

MongoDB opens a wider grid with a field finder and on-demand details. Edit supported fields with their BSON types intact. Review stays separate from Apply. If the reply to a write is lost, **Verify** checks the data without repeating the write.

The SQL editor uses the space above an empty results area until output arrives. More tools and review dialogs now fit smaller windows.

On Windows, the Microsoft Store package writes the execution alias `datastratum-mcp.exe` into an assistant's configuration, not the versioned install folder, so the entry is expected to keep working after Store updates. This has not been tried on Windows. Other installs are unchanged.

An assistant that sends `"arguments": null` in a tool call now gets a protocol error, and DataStratum shows nothing: no request, no pairing and no activity entry. A tool call that leaves `arguments` out works as before. This was tested with the companion's own tests, not with a real assistant.

## 0.1.0 — 2026-12-24

Technical preview, built from commit `8c4c48d4` and published as a pre-release on the [Releases page](https://github.com/maikelohcfg/datastratum/releases).

Quitting now also asks while a transfer, data movement, migration apply, table designer change, index creation or approved assistant change is running. The question says that quitting does not stop it and what the next start shows for it. Its button reads **Quit** when nothing running would be stopped, and **Stop and quit** otherwise. Quitting now cancels a running **Run and export** as **Cancel export** does: it asks the database to cancel the statement, and a write the statement completed keeps its effect if it was committed, while one in a transaction that is still open is rolled back. A backup, restore, import or export that starts just as you quit is either stopped with the rest or refused before it writes anything; a refused import or export is recorded as not started, and a refused import's receipt says "Nothing was sent to PostgreSQL." These questions were tested through stand-ins for the running jobs, not with the jobs running against a database. [Limits](docs/verification/limits.md)

Release builds now share usage statistics with PostHog in the United States, after you choose. A dialog at the first launch shows what is and is never sent, and nothing is sent until you choose **Continue**; its switch starts on. Turn it off then, or at any time under **Privacy** on the activity rail, which also lists what this launch sent and shows the random installation ID the events carry, with **Reset ID** to replace it. Turning sharing off deletes the ID. Events name engines, features, operation outcomes in ranges and PostgreSQL SQLSTATE classes; PostHog keeps the country it works out from the connection. They never carry SQL, names, hosts, data, error messages, or any hardware or personal identifier. Builds from source send nothing. [Usage statistics](docs/usage-statistics.md)

DuckDB analytics copies are no longer limited to 100,000 rows. The workspace is now a temporary DuckDB file in DataStratum's private state folder with a 64 GiB disk budget. Copies stream every row, show their progress and can be cancelled. The copy review says in advance when a source may not fit. A copy keeps in hand only what DuckDB can still write for it, so a small copy goes through with little free disk, and a stopped copy says whether the disk budget or free disk stopped it. A join reports every matched row and shows the first 1,000. Closing the workspace deletes its file, and files left by a crash are deleted at the next start.

Large DuckDB and SQL Server tables and MongoDB collections can be browsed to the end. **Last** and **Previous** read backwards by key without counting rows, **Go to** jumps to a key value, and the pager shows the approximate row count from the database's statistics. Small tables are counted exactly when they open. A read that takes more than five seconds offers **Keep waiting** and **Cancel**, and Cancel stops it on the server; this includes opening a table or collection and changing its columns, filter or sort. Reads that cannot be cancelled keep their time limits, such as the refresh after a DuckDB save. Closing a tab or disconnecting stops a read that is still running. The 500,000-row stop on DuckDB and SQL Server tables and the 4,096-page stop on SQL Server are gone. SQL Server paging ran against SQL Server 2022 CU20 only as the x64 image under Rosetta emulation on macOS arm64, not on native x64. DuckDB tables without a key page by their row number, and DuckDB sources get a memory limit and a temporary folder sized from this computer. MongoDB collections now use the same pager as tables, with up to 100 documents per page. A MongoDB sort field that holds arrays cannot be used for paging, because its pages would skip or repeat documents. The check reads every matching document once per order, unless the sort field has an index that MongoDB reports as holding no arrays; through a sharded cluster's `mongos` it always reads them. Documents with the same sort value now follow `_id` in the sort's direction, so one index on the field and `_id` serves both directions. With such an index, holding exactly the field and `_id` in one direction, a sorted page anywhere in the collection reads about a page of index entries, so **Go to _id** in the middle of a large collection no longer reads everything before it. Each such page first checks, in one round trip, that the index is unchanged and holds no arrays, and otherwise reads as before. A sort field holding `undefined` in some documents no longer makes the pager skip or repeat documents. [Known limits](docs/verification/limits.md#query-editors-and-results)

PostgreSQL file import reads CSV and JSON as streams: there is no file size, row or time limit, and a record can hold 1,600 fields. The review checks every row and reports the first rejected one with the total. The append reads the file again into one COPY transaction, which commits only if the file is unchanged and every row was accepted; a failure or **Cancel** leaves the table unchanged. See [Import a local file into PostgreSQL](docs/guide/data-movement.md#import-a-local-file-into-postgresql) and [ADR 0004](docs/adr/0004-native-results.md).

SQL statements no longer stop after a fixed time. Choose **Time limit** next to **Cancel** for each connection: there is no limit unless you set one, and a Production connection starts at 2 minutes. The elapsed time is shown while a statement runs. When a plain query outside a transaction fills the result the editor keeps, DataStratum now stops it on the server instead of reading the rest, marks it Cancelled and does not run the statements after it, and still offers **Run again and export all rows…**, which has no time limit and does not stop on its own when rows stop arriving: after 30 seconds without a written row, its progress says how long and that the statement may still be working, next to **Cancel export**. On MySQL and MariaDB, **Cancel** now also ends a statement waiting for a table lock before it starts. Parquet exports of large tables no longer stop at a row ceiling. [Time limit and long results](docs/guide/sql-editor.md#time-limit-and-long-results) · [Known limits](docs/verification/limits.md#query-editors-and-results)

You can now trust an assistant so that it connects without a code. Turn on **Tools → AI integrations → Trusted assistants → Turn on assistant sign-in**, sign in from the assistant, type the six-digit code from your browser and choose **This session only**, **For 24 hours** or **Until I revoke it**. Trust shares no database: every session starts without access and you choose it as before. End one session, or revoke trust to end them all. A name alone never earns trust. This works for apps that support MCP sign-in over HTTP; only the Codex CLI was tested. Assistants that start the `datastratum-mcp` companion still pair with a code. Not available on Windows yet. [Trust an assistant that signs in](docs/guide/mcp-clients.md#trust-an-assistant-that-signs-in) · [Known limits](docs/verification/limits.md#ai-and-mcp)

Assistants now pair only when they need DataStratum. Starting a conversation in Codex or another MCP client asks you nothing. The assistant's first DataStratum call leaves a request in **AI integrations**. Choose **Review request**, and type the six-digit code that the assistant's own window shows. A request allows three wrong codes in total and at most five codes. After 10 wrong codes in 10 minutes, across all requests, pairing pauses until the oldest of them is 10 minutes old. Choosing **Review request** again shows the same code while it is still valid. A refused assistant gets one neutral answer, and the reason appears only in your recent activity. Pairing alone shares no database. [External MCP clients](docs/guide/mcp-clients.md#pair-an-external-mcp-client)

Read-only SQL from an assistant through an elevated PostgreSQL login now locks every table of a statement before checking them, and refuses qualified names that are not columns. Under an administrator login, or one with server file rights, it reads only tables that no ordinary role controls. [Threat model](docs/security/threat-model.md#restricted-select)

MySQL and MariaDB connections now always use utf8mb4, even when the server forces another client character set at login. Before, a multibyte character set could make a quoted name read as SQL.

PostgreSQL 18: columns whose NOT NULL constraint is not yet validated are treated as nullable, so Table Data no longer skips rows that still hold NULL. CSV and JSON exports of PostgreSQL query results refuse interval, inet, array and similar columns before writing, instead of writing them as values that look like bytea. Exports to FAT and exFAT volumes on macOS are refused before anything is written. A cancelled **Run and export** says when the database had already completed the statement. In a STRICT SQLite table, editing a REAL value in an ANY column to a whole number is no longer rolled back.

PostgreSQL 18 schema snapshots now record an unvalidated (NOT VALID) NOT NULL constraint as its own key and its column as nullable; earlier DataStratum builds cannot read snapshots that contain such a key.

On macOS, quitting with Command-Q, the application menu, the Dock or logout now asks first when work is unfinished. Table designs, running imports and the open sample shop count as unfinished work. If the window does not answer, a system dialog asks after about three seconds.

A restore whose target is still held can be verified through another saved profile that signs in with the same role: choose **Verify with another saved profile…** on its receipt. A standby server is refused.

**Local providers only** now accepts only an Ollama server on this computer, added with the Ollama type. An OpenAI-compatible server on this computer, such as LM Studio or llama.cpp, is labelled **Local endpoint** and refused under that setting, because DataStratum cannot see where it forwards requests. [Built-in assistant](docs/guide/assistant.md#configure-ai-providers)

Transfers now refuse writes that would silently change other tables or miss rows:
- Upsert and Update only stop when a foreign key with ON UPDATE CASCADE, SET NULL or SET DEFAULT references an assigned column. This applies to PostgreSQL, MySQL, MariaDB, SQLite and SQL Server. When the referenced column is one the database updates itself, such as a generated or computed column or a MySQL ON UPDATE CURRENT_TIMESTAMP column, any assigned column stops them.
- PostgreSQL and SQL Server refuse source tables that row-level security filters.
- MySQL, MariaDB and SQL Server block writes when the account cannot see whether the table has triggers.
- On MySQL and MariaDB, privileges through active roles count, and a MySQL partial revoke stops a global privilege from proving that triggers or foreign keys are visible. An account with PROCESS can prove foreign keys from the InnoDB dictionary, so database-level grants are enough for Upsert and Update only.
- SQL Server, like the other engines, no longer writes transfers into tables with triggers.
- PostgreSQL table identity survives server restarts. Large PostgreSQL tables are read in bounded fetches.
- Receipts with an unknown outcome are never pruned.

On SQL Server, only a sysadmin or the database owner counts as seeing every foreign key and security policy, because a DENY on a schema hides them from other logins. **The SQL Server checks have not yet run on a real server.** [SQL Server transfer guards](crates/sqlserver/README.md#transfer-guards)

One paired assistant can now use several saved server connections. In **AI integrations → Choose database access → Multiple databases**, select databases by name, share all current user databases, or explicitly include future ones. Review per-database permissions, search shared databases, and revoke one grant or a whole set. A server SQL login can still reach other databases allowed by its privileges. [Database access guide](docs/ai-integrations.md#choose-database-access)

**Tools → AI integrations** helps you connect Codex, Claude Code, Claude Desktop, Cursor, VS Code or another local MCP client. Verify the connection, choose a database and grant temporary access. The assistant can discover available tools, explain schema and index metadata, and request that you open a table, diagram or unsent SQL draft. Review incoming requests and query results in the workbench. SQLite joins PostgreSQL, MySQL and MariaDB for restricted read-only SQL. Pairing alone shares no database. [Getting started](docs/ai-integrations.md) · [Verification](docs/verification/ai-integrations.md)

Home and Explorer now open a saved connection in one action. The connection menu offers Edit, Rename and Remove. In Transfer data, choose a saved connection and then a database on each side. You can copy between databases on the same server without opening either in Explorer. SQL lists editors and Activity brings together export jobs and transfer receipts. File, Connection, View, Data and Tools menus expose workbench commands.

Table Data shows row positions and offers **Count matching rows** when you need a total. Counting is optional and cancellable. On tables with a stable key, you can jump to a page without counting or go to the last page after counting, within the direct navigation limit. [Desktop guide](docs/guide/table-data.md)

MySQL and MariaDB now sort wide InnoDB pages once per read when the table has a single integer primary key. Failed reads no longer appear as empty tables.

Table Data opens wider tables with readable headers and a pinned row key where available. Jump to a column by name, hide columns without changing the query, and choose up to 1,000 rows per page. On keyed InnoDB tables, MySQL and MariaDB can now fill a page across several reads. A short page with more data explains the limit.

Search columns by name or type in **Filter** and **Sort**. Filters offer comparisons and inputs for the selected field. Reorder numbered sort rules and choose how to handle SQL NULLs. **Insert row** puts required fields first and lets you type directly, find a field or check the values you set before review. Editable cells have their own **Save cell** action. [Using Table Data](docs/guide/table-data.md#use-table-data)

Try a temporary SQLite sample shop from Home or **Find a command**. Browse orders, edit the sample and explore relationships without credentials. Disconnecting discards the sample and its edits. Home also opens local SQLite, DuckDB and Parquet files. Press Tab to reveal **Skip to workspace**. [Sample shop](docs/adr/0026-sample-shop.md)

Query tabs show the execution target and scope. Export controls distinguish rows already loaded from a new query execution.

Closing a workbench with unfinished queries, edits or plans asks before discarding them. **Keep editing** returns to the current field. Running scheduled jobs have their own close review.

Review dialogs show proposed values before saving, and grid labels include staged changes. If a number or a range in a filter is invalid, focus moves to the field that needs attention.

Transfers keep deliberately skipped tables and write modes when the destination changes. Review stays visible during setup. Jump past long lists to the write mode, an incomplete mapping or the review. The summary shows where data will go and how many tables use each write mode. Production connections are grouped and marked, and files with matching names show more of their paths. Switching sources or opening an earlier receipt asks before discarding a plan. Transfer receipts show both connections when available. You can request a stop while a progress check is running.

Diagram search covers the accessible catalog where supported. Fit and return actions are separate, and structure edits are grouped in the inspector.

Fixed a connection failure with Debian's MariaDB 11.8 package. Unknown server versions now point to the details needed to check the server identity. MySQL and MariaDB show errors and cancellations immediately when the server sends column names without rows. Common errors include a short explanation. Editing SQL clears feedback about earlier formatting.

Explorer checks the affected session after a failed lookup. Retry returns to the search or branch. If the server connection drops, existing database sessions remain visible and can be closed individually. SQL Server memory errors preserve the server number.

Connection setup starts in **Profile name** for a new connection and on **Profile** for a saved one. Inspecting a PostgreSQL session no longer takes keyboard focus back after you move to another tab. Explorer and the document strip have named navigation areas. Choosing a different certificate with the same filename updates the fingerprint available to assistive technology.

Reopening a transfer preserves its mappings and review. Explorer remembers its width, ties **New SQL** to the selected database session and indicates when a SQLite search has more objects to check. The disconnected workbench offers a visible connection action, and the MySQL and MariaDB catalog controls wrap in narrow windows. [Desktop guide](docs/guide/connections.md#work-with-several-connections)

SQL editors and the SQLite catalog preserve keyboard focus when a background read finishes. Running a SQL Server batch while autocomplete is reading the catalog now keeps the editor and transaction available. [SQL Server workbench](docs/guide/connections.md#connect-to-sql-server)

PostgreSQL Table Designer now explains when table creation or alteration is unavailable on the current connection, including for a table owner using a read-only session.

Portable workspaces provide a direct **Jobs and schedules** action. Opening a reviewed MCP estimate as a SQL draft now acknowledges delivery when the intended shared-workbench editor has focus. [Desktop guide](docs/guide/workspaces.md#run-and-inspect-a-workspace-schedule)

Keyboard navigation from shared SQL editors returns to their own document tabs. PostgreSQL migration verification now shows one copy of each identical final observation, including when reopening an existing receipt. The reviewed SQL retains every step.

Transfer larger text and binary values between supported databases. A failed multi-table transfer receipt can reopen one eligible mapping for correction or an explicit skip. The other table settings carry forward into a fresh review. [Transfer guide](docs/guide/data-movement.md#transfer-data-or-migrate-schema-and-data)

SQL Server query cancellation now recognizes an acknowledgement delivered in a later message. When the cancel lands between results, for example while the server is still working before it sends rows, the editor checks the session and transaction and keeps the same connection. Cancelling while rows are streaming usually closes that session instead: SQL Server rolls back its open transaction and the editor reports the outcome as unknown. [Driver verification](crates/sqlserver/README.md)

Multi-table transfers to MySQL and MariaDB now group eligible inserts and destination checks. Transfer receipts identify the affected source table and the applicable size limit when a source read is too large. [Transfer guide](docs/guide/data-movement.md#transfer-data-or-migrate-schema-and-data)

Save named multi-table transfer setups, repair changed mappings before running them again, and use supported text or UUID match keys. Eligible uncertain write receipts can compare current destination rows with the expected values. [Transfer guide](docs/guide/data-movement.md#transfer-data-or-migrate-schema-and-data)

Transfer data across multiple tables in one reviewed job, with per-table mappings and write policies. The workbench can resume eligible transfers, export an entire captured query result, open databases under a saved SQL Server connection, browse keyless tables and review relationship changes in the database diagram. [Desktop guide](docs/guide/data-movement.md#transfer-data-or-migrate-schema-and-data)

The desktop Explorer groups databases under their saved server. Connect once to open any database your account can access, including with an existing profile. Open a query, table, or collection from the tree to work on it alongside documents from other databases. Saved server profiles have independent encryption and authentication settings, including plain text and engine-supported passwordless access. [Desktop guide](docs/guide/connections.md#work-with-several-connections)

Applying a PostgreSQL migration now reports each of its two transactions separately. Progress counts a statement as committed only once PostgreSQL acknowledges its COMMIT. If a reply is lost or the desktop stops while waiting for the validation COMMIT, the run says the main transaction committed and the validation outcome is unknown, and a fresh-connection check reports what it observed. Validation runs only if each constraint still has the reviewed expression. The planner never drops or replaces an index that is a table's replica identity, and the live check refuses such a plan. In **Review and apply…**, you can choose a statement time limit of 15 seconds, 1, 5 or 15 minutes. The run uses exactly the limit you approved and records it in the receipt. Plans and runs recorded by earlier builds still open, with the 15-second limit. [Desktop guide](docs/guide/postgresql-schema.md#apply-and-verify-a-reviewed-postgresql-migration)

The assistant has a fourth task, **Explore related tables**. Approve up to eight tables of one PostgreSQL schema, and the provider can ask to list that schema's tables, describe an approved table or list the foreign keys between approved tables. Every read waits for **Allow one metadata read**, and every following request is shown in full before it is sent. A turn is limited to six requests, four reads and 12,288 bytes of tool results, and a request outside the approved tables ends it. After the answer you can ask one follow-up question. It ran through the desktop commands against a scripted provider and a local Ollama model; the OpenAI-compatible and Anthropic formats were checked against scripted servers, and it is not offered with Codex. [Desktop guide](docs/guide/assistant.md#explore-related-tables-with-the-assistant)

The assistant shows a reply as it arrives, under **Received so far · not yet checked**, and replaces it with the checked reply when the turn settles. It also reports what the provider stated about the turn: token counts, rate limits where the provider reports them, and the HTTP status and requested wait of a failed request. Ollama requests now ask for a streamed reply, so their reviewed body contains `"stream":true`. [Desktop guide](docs/guide/assistant.md#review-an-ai-request-about-a-postgresql-table)

The assistant has a third task, **Draft a query**. Describe the query you want for up to three columns of a PostgreSQL table; after the same reviewed requests and single metadata read as before, a reply that is exactly one `SELECT` statement can be opened as unsent text in a new SQL editor tab with **Open in SQL editor**. The assistant runs nothing, and any other reply stays plain text. It uses the same provider layer as the other tasks. It ran through the desktop commands against a scripted provider and a local Ollama model; the OpenAI-compatible and Anthropic formats were checked against scripted servers, and Codex was not exercised for this task. [Desktop guide](docs/guide/assistant.md#draft-a-query-with-the-assistant)

A PostgreSQL migration plan can now resolve more of the difference between two captures. Besides adding columns and indexes, it can drop a target-only column or index, replace a changed B-tree index, change or drop a constant default, and add, replace or drop a CHECK constraint. Every step states which access it blocks, whether it reads existing rows and whether it removes something. Removals need their own confirmation before **Apply**. A new CHECK constraint is added `NOT VALID` and validated in a second transaction, so a failed validation leaves the first transaction in place and is reported as such. Captures now record CHECK, UNIQUE and EXCLUDE constraints, so recapture a target saved earlier before planning against it. [Desktop guide](docs/guide/postgresql-schema.md#review-a-postgresql-migration-plan)

The assistant can use a provider you configure: an OpenAI-compatible endpoint or the Anthropic Messages API with your own API key, your installed Codex CLI through its app-server protocol (experimental), or a local Ollama model. Keys are entered in the native credential window and stay out of the interface. **Local providers only** removes every route that leaves the device. Only Ollama and Codex have run against the real service. [Configure AI providers](docs/guide/assistant.md#configure-ai-providers) · [Verification](docs/verification/ai-providers.md)

The Codex provider now refuses an executable that another account could replace, names the folder at fault, and offers **Choose Codex executable…** to pick one in the native file dialog. On Windows, npm's `codex.cmd` is detected and resolved to the `codex.exe` it runs, which DataStratum starts directly with its own argument quoting, never through `cmd.exe`. Codex starts suspended and joins its kill-on-close job before it runs. On macOS this was built and tested. On Linux (x86_64, in a Debian 12 container), AI provider keys were stored, read and deleted in GNOME Keyring through the Secret Service and the GTK key sheet was compiled but not opened. On Windows all of this was compiled only. [Verification](docs/verification/ai-providers.md#platforms)

A paired MCP client can now submit its own read-only SQL to a saved PostgreSQL, MySQL or MariaDB connection. Under **External clients → Review SQL query grants**, inspect the login and role the statements will run as. Superuser logins are refused, write-capable roles need an acknowledgement, and production connections stay excluded until enabled. Each statement runs alone on a fresh connection inside a read-only transaction the database enforces, with 200-row, byte and 30-second limits. By default you review and release every result. Revocation cancels a running statement. The activity log records statement digests, row counts and outcomes, never SQL text. MySQL and MariaDB statements that carry optimizer hints or executable comments, or that report another session's running statement (`EXPLAIN FOR CONNECTION`, `SHOW EXPLAIN FOR`, `SHOW ANALYZE FOR`), are refused before they reach the server, and so are reads of other sessions' statements: the process list, `performance_schema`, `SHOW ENGINE`, binary and relay log events, and PostgreSQL's `pg_stat_activity`. Logins that can read other accounts' statements or password hashes cannot receive a grant: PROCESS, replication privileges, or SELECT on all databases or on `mysql`, `sys` or `performance_schema` on MySQL and MariaDB; `pg_read_all_stats`, `pg_monitor`, `pg_read_all_data` or access to `pg_authid` on PostgreSQL. PostgreSQL also refuses the `…_to_xml` functions, which read a relation named at run time. MySQL and MariaDB rows over 16 KiB are now returned or truncated by the grant's byte limit instead of failing. On PostgreSQL the time limit now covers the whole statement rather than each batch of rows, without an extra round trip per batch. A failure before the statement reaches the server does not count toward a grant's failure budget; every failure after that does, except your own cancellation. Allowing SQL grants on a production connection is not saved and lasts until DataStratum restarts. [Desktop guide](docs/guide/mcp-clients.md#let-a-paired-client-run-its-own-read-only-sql)

Saved MySQL, MariaDB, MongoDB, Redis and Valkey profiles can connect through an SSH bastion, with the same agent login and pinned host key as PostgreSQL. [Desktop guide](docs/guide/connections.md#route-a-mysql-mariadb-mongodb-redis-or-valkey-profile-through-ssh)

Hold up to 32 database connections open in one window, each with its own tabs, results, staged edits and transactions. A strip lists every open connection with its engine, environment and state. MCP and AI grants stay bound to the connection they were issued for. A PostgreSQL connection whose database stops answering does not delay the others; MySQL, MariaDB, Redis, Valkey and MongoDB were not tested against a server that stops answering. A PostgreSQL catalog read that gets no answer within 15 seconds fails and closes only the Explorer's catalog session; SQL and Data tabs keep their sessions and open transactions. **Close connection** and **Disconnect** report an end as confirmed only once the database answered each session just before it ended, rolling back any open transaction. A statement still running two seconds after they ask to cancel it is abandoned. Otherwise they say that a transaction or session state may stay open on the server until the server notices the disconnect, that an idle transaction will not be committed, and that a statement already sent, COMMIT included, may have completed. Keyboard shortcuts act only in the connection on screen. [Work with several connections](docs/guide/connections.md#work-with-several-connections)

The 0.1.0 technical preview now packages the desktop, CLI and MCP companion together. Portable Git workspaces can carry saved queries, connection references, jobs and analysis definitions. The desktop can schedule a reviewed PostgreSQL backup while it is open, or the CLI can run the job once. A separately built Go formatter demonstrates plugin installation, review, result export and removal.

The workbench includes MySQL and MariaDB SQL and table workflows, local SQLite and DuckDB, and a SQL Server TDS adapter awaiting live x64 qualification. PostgreSQL workflows include schema comparison and migration, transfer to MySQL, backup and restore, physical ER diagrams and administration. A local model can propose an index for an explicit staging review. Paired MCP clients can request scoped reads, query estimates and staging proposals. [Engine compatibility](docs/verification/engine-compatibility.md) · [Scenarios and reproduction](docs/verification/release-candidate.md)

Installer qualification corrected a TLS initialization failure that could leave MySQL and MariaDB connection tests waiting indefinitely. It also corrected Linux CLI backup publication so a completed file can be synchronized and recorded in the local job receipt.

The Redis and Valkey key inspector can stage, review and apply changes to existing strings up to 4 KiB. A guarded replacement preserves the key’s expiry and reports concurrent changes. An unconfirmed write can be checked with an independent read. [Desktop guide](docs/guide/documents-and-keys.md#edit-a-redis-or-valkey-string)

Explorer now saves standalone Redis and Valkey connection profiles. Choose a logical database, attach a credential through the native prompt, and verify TLS with public or imported private certificate authorities. [Desktop guide](docs/guide/connections.md#use-a-saved-redis-or-valkey-profile)

The desktop can open Redis and Valkey over verified TLS. The read-only key browser uses cursor-based discovery and lets you inspect binary keys, string bytes, native types, and expiry with per-command permission feedback. [Browse Redis and Valkey keys](docs/guide/documents-and-keys.md#browse-redis-and-valkey-keys)

MongoDB collections now have an **Aggregation…** workspace. Preview a typed match, group documents and sort their counts. **Run pipeline** reads the collection and opens the results for BSON inspection. Each run keeps its own pipeline and session identity. [Run a MongoDB aggregation](docs/guide/documents-and-keys.md#run-a-mongodb-aggregation)

The MongoDB collection browser can edit an existing top-level Int64 field. It stages exact decimal values locally, reviews the target before Apply, and shows the original, current and proposed values when another writer changes the field. An uncertain acknowledgement opens a fresh read for verification. [Edit a MongoDB document](docs/guide/documents-and-keys.md#edit-a-mongodb-document)

The desktop can save MongoDB connections with a separate authentication database, a verified TLS endpoint, and an optional private CA selected from disk. A saved profile can use the device credential store or a session-only password. Test, Save and Connect are independent actions. [Desktop guide](docs/guide/connections.md#use-a-saved-mongodb-profile)

The desktop can browse authorized MongoDB collections and inspect documents in ascending `_id` order. The BSON inspector shows native types and canonical Extended JSON. The desktop and CLI share typed equality filters and bounded reads. [Desktop instructions](docs/guide/documents-and-keys.md#browse-a-mongodb-collection) · [CLI usage](apps/cli/README.md#browse-mongodb-collections)

Cancelling a PostgreSQL export now stops its dedicated database read, including while it waits for a lock. The workbench keeps the last written row and byte counts. It reports **Interrupted** if PostgreSQL cannot confirm the stop, and checking the local file preserves that detail. [Desktop guide](docs/guide/table-data.md#export-a-table)

A saved PostgreSQL profile can keep an unfinished SQL tab privately on this device. Reconnect to resume the exact SQL in an unsent editor, compare conflicting edits or recover the text kept on an earlier connection revision. [Desktop guide](docs/guide/sql-editor.md#keep-and-recover-private-sql-drafts)

PostgreSQL Query history can retain statement outcomes for 1, 7 or 30 days on this device. Recording is opt-in per connection revision. A saved template opens in a new SQL tab with all values unset. [Desktop guide](docs/guide/sql-editor.md#reopen-a-query-from-history)

PostgreSQL Data tabs can export whole tables and active filters to CSV, JSON and Parquet. Exports run in separate read-only sessions. The desktop records progress and supports cancellation, confirmed local file replacement and restart recovery. [Desktop guide](docs/guide/table-data.md#export-a-table)

The Cobalt desktop workbench can save PostgreSQL profiles locally, test and open verified TLS connections directly or through a pinned SSH bastion, and browse live schema objects. The native credential prompt supports device storage and session-only credentials. The CLI can test a connection and list schema objects. Rust provides bounded result pages, private spill files, and redacted local activity history. Contributors can reproduce the database and package checks with the supplied fixtures.
