# Desktop workbench QA

The tester completed independently verified writes on all nine database engines from the macOS app and read-only queries on Parquet. The review identified 17 user-facing issues. The highest-impact fixes preserve transfer reviews, bind new SQL tabs to their intended session, keep search keystrokes out of SQL drafts, deliver approved MCP drafts to the correct editor and prevent a SQL Server autocomplete lookup from falsely retiring a healthy connection. The findings table records each issue and how its fix was checked.

The run started from `f7338e1` on macOS 27.2.1 (arm64). The Sol-6.2 High tester used an isolated Docker Compose project with new credentials, volumes and loopback ports. SQLite, DuckDB and Parquet used generated local files. A separate Sol-6.2 High implementer fixed the findings, Astra Medium reviewed the UI, and the orchestrator reviewed the changes and ran integration checks. The browser checks exercised the production renderer with a synthetic desktop bridge.

## Fixture inventory

| Engine | Test fixture |
| --- | --- |
| PostgreSQL | 16.16, separate development and staging containers |
| MySQL | 8.4.13 |
| MariaDB | 11.4.8 |
| MongoDB | 8.0.20 |
| Redis | 7.4.12 |
| Valkey | 8.1.3 |
| SQLite | SQLite 3.54.1, generated local database files |
| DuckDB | 1.4.2, database and Parquet file |
| SQL Server | Developer 2022 CU20 (16.0.4205.1), pinned x64 container under emulation on the arm64 Docker host |

The fixture manager seeded and verified the six network engines. Its network profile also verified strict SSH host-key checking and database protocol handshakes. The platform-specific UI results are recorded separately below.

SQLite and DuckDB run inside the desktop process. Two separate, network-isolated Docker containers also generated disposable files and independently checked the files exercised by the macOS app. The container readers were SQLite 3.40.1 and DuckDB 1.4.2. DuckDB checked both its database and the Parquet file.

## Native macOS desktop walkthrough

The tester used the packaged app, macOS accessibility actions, the native file picker, and keyboard input to Monaco in WebKit 22625.2.8.11.9. Network profiles went through **Test**, **Save**, and **Connect** with session-only credentials generated for this run. The primary GUI walkthrough used loopback connections. The separate command-level runs below also exercised verified TLS.

| Engine | Observed user workflow |
| --- | --- |
| PostgreSQL | Expanded the database in Explorer, opened a SQL editor and ran a count with Command–Enter. The order count matched the 1,000 seeded rows. Staged an insert in Table Data, reviewed it, applied it and verified the exact integer `9007199254740993` with a separate `psql` read. Opened the live diagram, administration, sessions, effective privileges, query history, private drafts and backup preflight. |
| MySQL and MariaDB | Opened each engine's database and ran SQL in its editor. Both rendered the exact unsigned BIGINT `18446744073709551615`. Updated a disposable row on each engine. Independent reads confirmed the stored note and preservation of the original `DECIMAL(30,8)`. |
| MongoDB | Listed collections, opened `activity`, inspected its diagram and ran a pipeline that returned the expected 250-document count. Staged, reviewed and applied an Int64 field edit. A separate `mongosh` read confirmed `9007199254740995` and the unchanged sibling field. |
| Redis and Valkey | Opened logical database 0, scanned seeded keys and opened the keyspace diagram. Edited a string on each engine through stage, review and apply. Independent reads checked the new bytes and that each absolute expiration time stayed the same. |
| SQLite | Opened a file, inspected a six-column STRICT WITHOUT ROWID table, and navigated a 162-object catalog to its final view with End and Return. A second connection reopened an edited file read-only and verified the stored change and exact integer `9007199254740993`. The final packaged catalog test also passed paging, concurrent DDL, a busy lock, file replacement, the empty catalog, disconnect and independent file-handle checks. |
| DuckDB and Parquet | Opened a database and a Parquet source using the native picker. Checked typed previews, SQL results and column receipts, including an integer above JavaScript's safe integer range. The analytics view copied both sources and rendered chart totals. A reviewed insert in writable DuckDB preserved BIGINT, DECIMAL(30,8) and NULL on independent readback. |
| SQL Server | On the original build an immediate Run could retire the tab. The same read succeeded in `sqlcmd`, and a verified update with `OUTPUT` preserved the large integer key and decimal. The final candidate passed six immediate Command–Enter runs across two real editors, including five consecutive runs on the same session, with exact results and idle transaction status. |

In the generic **Transfer data** workflow, the tester opened PostgreSQL and MySQL in the same window. Review correctly rejected the first destination because two columns were too narrow. With an eligible disposable destination, the transfer reached its **Verified** receipt. A separate MySQL read confirmed all three rows, exact decimal scale and binary content, and the distinction between empty values and `NULL`.

On the macOS build containing the transfer and execution fixes, reopening the configured transfer retained its table, destination and enabled approval. The tester backed out before starting a second copy. That executable's SHA-256 was `1a92a4b27ffa9cf811b4dbd9ddf4da2a09f7ceb6586cdf7eeeedc91914815f4b`. A subsequent debug app incorporated the Table Designer wording found during this walkthrough. A separate native test on that package confirmed the corrected message for a read-only owner and unchanged catalog columns. Its executable's SHA-256 is `746272817dc5a94fde47b7b4933caab32fabe9974e770f924ed821f5bc5a4c51`.

PostgreSQL **Backup** correctly identified the missing version-16 tools on the Mac. With a temporary pair of genuine `pg_dump` and `pg_restore` 16.16 utilities, the tester created a custom archive and restored it into an empty staging database. Independent reads confirmed the archive catalog, 1,000 restored orders, 100 customers, an exact large integer, and the original order count in the source. The desktop reported **Restore verification is partial** and **Covered checks match**. It identified rewrite objects, nonordinary relations, row-security policies, rules and user-defined routines as outside its verification coverage. The receipt covered 11 tables, 50 columns, 24 constraints, 14 indexes, 5,229 rows and 613 sample rows.

Other native walkthroughs used the following entry points.

- **PostgreSQL import and schema tools.** Mapped CSV columns, reviewed two rows and committed the import. A separate `psql` read confirmed the wide integer and empty text. Captured development and staging schemas, inspected both physical diagrams, selected the captures for comparison and inspected the generated migration SQL. The preview walkthrough stopped before applying the migration.
- **Local workbench tools.** Opened the activity log, saved snapshot library, export plugin list and external MCP client configuration. The portable workspace flow used the folder picker, reviewed trust, restarted the app and removed trust. Original files were compared byte for byte.
- **Engine-specific browsing.** Opened MySQL and MariaDB catalogs, Table Data and diagrams. The Redis and Valkey hash inspectors displayed the expected field value. DuckDB analytics showed joined rows and generated SQL for the same data used in its chart.
- **Query Builder and parameters.** In a fresh TLS PostgreSQL fixture the tester built and ran a grouped query that returned the two expected totals. Opening a second unsent draft preserved the first editor's independent edit. The activity journal recorded one execution. Parameter review preserved exact numeric precision, distinguished empty text from SQL NULL, required review after editing and left a new editor's bindings unset.
- **Disk export and DDL review.** Published a 213-byte CSV with the native save sheet. Separate PostgreSQL and CSV reads checked every row, including decimal scale, a wide integer, empty text and NULL. In Table Designer, the preview showed the exact quoted `ADD COLUMN`. Cancelling at the final confirmation left the native catalog unchanged.
- **AI disclosure.** Selected a local provider and an eligible column using a metadata-only fixture role. The desktop displayed the proposed tool and payload, and the tester cancelled before dispatch. A separate host-level test used a scripted loopback provider to exercise actual request delivery and reply streaming.

## Findings from the workbench review

| Impact | Reproduction and symptom | Resolution and evidence |
| --- | --- | --- |
| High | **SQL Server falsely reports an uncertain result.** Run immediately after typing while autocomplete holds the connection. A healthy session could retire before a batch had been sent. | The editor waits for its own lookup and keeps the SQL captured at Run. Leaving the tab or cancelling before dispatch prevents execution. A native pre-dispatch refusal preserves the session, transaction and previous result. Live host checks proved that a refusal consumed no sequence and that an accepted request could not be replayed. Keyboard and accessibility-tree checks covered both waiting and dispatched states. |
| High | **Reopening a transfer loses configured work.** Set a destination and mappings, then choose **Transfer data…** again or change tabs in the standalone SQL Server launcher. | Opening the same transfer reactivates its document. Changing its source or mode prompts before replacing configured work. Shared and standalone browser tests checked that cancelling preserves the setup and that switching sends no write. |
| High | **New SQL can target a replaced session.** Select a database, disconnect it and reuse its workspace before the requested editor opens. | Selection, dispatch and delayed delivery now check the session as well as its workspace. Regression coverage includes PostgreSQL, MySQL, MariaDB, SQL Server, SQLite and DuckDB. |
| High | **Search text can enter a SQL draft.** Close a SQL Server Table Data tab, focus catalog search and start typing while the editor is becoming visible. | The editor lays itself out without taking focus away from a field the operator selected. The designer verified the SQL draft and search value separately. The same activation rule now covers all SQL editors. |
| Medium | **A SQLite catalog response can steal focus.** Inspect columns and start a search before the response arrives. Focus could jump to the object heading. | The catalog checks where focus was at the time of the request and before moving it. A regression holds the response until search has focus. |
| Medium | **SQLite reports no matches too early.** Search for an object present only on a later page in shared Explorer. | Incomplete searches offer **Search more objects**. An empty result is conclusive once the last page has been checked. The regression exercises both states. |
| Medium | **Long Explorer names are hard to read.** A fixed-width pane cut off nested identifiers. | A pointer- and keyboard-operable separator now adjusts the width and saves the preference. The designer checked narrow and wide windows and verified that the document still fits. |
| Medium | **MySQL and MariaDB catalog controls overflow.** At 820 × 640 the catalog document was 832 pixels wide. | Header controls wrap. Both engines were checked across narrow and desktop viewport sizes. |
| Low | **New users can miss connection setup.** The disconnected canvas referred to a session, but its only setup action was a plus icon in Explorer. | **Create connection** on the canvas opens the existing setup sheet and leaves the connection decision to the operator. |
| Medium | **A reviewed external SQL draft can lose focus.** During fix verification, a refused or hidden review could move focus to the next draft's tab header before acknowledgement. | Focus restoration now checks the intended workspace and document. Five consecutive independent browser runs checked authorized, stale and duplicate handoffs and preservation of the existing draft. |
| Medium | **SQL Server migration review omits the permission needed for schema inspection.** Reviewing a table with incomplete metadata produced a refusal without the permission name. | The refusal now identifies `VIEW DEFINITION`. Live SQL Server conformance checked the migration account and a second account limited to `SELECT`. |
| Low | **The SQLite guide directed users to an absent tab.** In the shared workbench, the file receipt is reached from Explorer. The packaged acceptance harness also looked for the old tab. | The guide now gives the **Connection details** and **Database catalog** routes. The macOS and GTK catalog recipes use the visible file controls. |
| Medium | **Table Designer tells a PostgreSQL owner that ownership is required.** Open an owned table with `default_transaction_read_only` enabled. A similar CREATE heading could misidentify the missing condition. | Both flows now describe the unavailable operation. They preserve the native diagnostic and SQLSTATE when supplied. The eligibility flag combines role privileges, read-only defaults and recovery state. Editing stays disabled whenever that check fails. |
| High | **An approved MCP estimate times out when opened as a SQL draft.** From the shared workbench, approve an estimate and ask the companion to open the delivered SQL. The request timed out after 20 seconds despite Monaco holding focus. | The acknowledgement now checks the selected tab ID for the owning workspace. The original checks for visibility, focus, exact SQL and review still apply. The designer independently reproduced the mismatch and confirmed one acknowledgement for the focused draft with the operator's earlier draft intact. |
| Medium | **Scheduling is hard to discover.** Open a portable workspace and map its connection. The shared Explorer leads to background activity and offers no visible route from the workspace to its schedules. | A **Jobs and schedules** button on the workspace overview opens its schedule list. Inspecting the list also works before trusting or activating a job. |
| Medium | **Keyboard navigation can lose the selected document.** F6 in a shared MySQL, MariaDB, SQLite or DuckDB editor could leave focus behind. Opening or closing a PostgreSQL table or designer could miss its intended tab. Accessible names on inner panels also referenced standalone tab IDs across engines. | Tab lookup and panel labels now use the owning workspace's tab ID. The schedule button also transfers keyboard focus to its selected tab. Standalone views retain their own tab IDs. |
| Medium | **Migration verification repeats an index observation.** A replacement index takes three DDL steps. Fresh verification and the reopened receipt showed the same final definition three times under the same combined label. | Reading a stored receipt now groups byte-identical evidence within its run and section before paging. Different observations of the same object remain visible. Each reviewed SQL step, its original position and the durable records are preserved. |

Two additional browser checks sampled focus or glyph geometry before the next paint. In Chrome, the transfer repair button regained focus after cancellation, and the MariaDB editor drew both lines and its caret at the correct positions. The checks wait for those observable states and retain their original focus, geometry and write-count assertions.

Two native export tests also assumed the spelling of the macOS temporary directory. They now compare against the destination returned by the file-selection path, so `/var` and `/private/var` aliases do not produce a false failure. One transient PostgreSQL connection failure coincided with server recovery under Docker memory pressure. After recovery, the same Table Data action succeeded and an independent database read verified the write.

## Native command checks

- The desktop Explorer command tests opened sibling databases on PostgreSQL, MySQL, MariaDB, MongoDB, Redis and Valkey. They distinguished same-named objects or keys in different databases. MongoDB ran with and without authentication.
- Separate saved-profile checks connected MySQL, MariaDB, MongoDB, Redis and Valkey through a pinned bastion to TLS-only disposable servers. They confirmed the connections came from the bastion, reported a dropped route and changed host key, and verified that closing or quitting released the server sessions and SSH processes.
- Reviewed PostgreSQL transfers to MySQL and MariaDB passed against separate disposable TLS destinations. The host checks and independent database reads verified exact numbers, 1 MiB text and binary values, preservation of an edited destination on a repeat, and the migrated foreign key.
- SQLite, DuckDB and Parquet transfers used generated files. One DuckDB test initially depended on the caller's file creation mask. Its fixture now creates private test files explicitly. The production permission check still applies.
- All 13 SQL Server driver conformance scenarios passed, including verified TLS, cancellation, transaction retention, table edits, typed large values, native comparison semantics, schema metadata and movement verification.
- The SQL Server host also passed the separate native saved-profile and disk-export scenarios. The saved-profile test held the session lock, checked the structured refusal and absence of a receipt, then submitted the same sequence successfully and rejected replay after it had run.
- The PostgreSQL private-fixture and portable-workspace host tests passed. The AI review tests used PostgreSQL and a scripted loopback provider. They verified the reviewed request contents, streamed reply, unsent SQL handoff and a staging index proposal through approval and independent observation. The index fixture now supplies the same Tauri reply channel that the desktop uses.
- The real MCP companion connected to disposable PostgreSQL, MySQL and MariaDB servers via the desktop's command layer. It exercised scoped SQL access, review and revocation. Independent database checks verified that the source contents remained intact, and the MySQL and MariaDB checks found zero test sessions left connected.

The SQL Server run used a separate loopback-only instance for TLS configuration and conformance. Emulated results describe this machine. Microsoft's supported Linux container hosts use Intel or AMD x86-64 CPUs. [Microsoft SQL Server container guidance](https://learn.microsoft.com/en-us/sql/linux/sql-server-linux-docker-container-deployment?view=sql-server-ver17)

## Renderer coverage

All 73 registered browser groups passed on macOS arm64 with Chromium 158.0.8127.108. The suites selected controls, entered values and inspected outcomes in the production renderer. A synthetic bridge supplied native replies for these groups. The native walkthroughs above give separate evidence for actual database responses.

| Area | Views and actions exercised in the renderer |
| --- | --- |
| Workbench | Disconnected shell, profiles, appearance, keyboard shortcuts, SSH routes, shared Explorer, multiple connections, close review and deferred editors |
| SQL | Scope and selections, caret, completion, parameters, estimates, stored result paging, export, history, private drafts and query builder |
| Engine browsers | PostgreSQL, MySQL, MariaDB, SQLite and SQL Server catalogs and data views, MongoDB collections, editing and aggregation, Redis and Valkey keys and hashes, DuckDB, Parquet and local analytics |
| Schema and operations | Table design and creation, snapshots, physical and live diagrams, schema comparison, migration planning and approval, administration, import, export, backup, transfer and receipt recovery |
| Local and external tooling | Portable workspaces, private fixtures, extension workflows, AI context, providers, streaming, drafts, exploration, index proposals, MCP clients and reviews for catalog, rows, SQL, estimates, changes and comparisons |

The full 73-group matrix passed again after the final shared-tab, scheduling and migration changes. Focused SQL Server checks held a completion response while an operator ran, edited, cancelled, switched or closed a query, and distinguished a refusal before dispatch from a lost acknowledgement after dispatch. The independent designer review included seven viewport widths, read-only owners and permission-denied accounts. On the final production renderer the designer also checked keyboard entry to schedules, shared and standalone panel names, and the display of conflicting migration observations.

## Packaged Linux walkthroughs

The first Debian amd64 release package was built from the working tree and exercised under emulation on the ARM Mac. The guests ran Debian 12.14 and WebKitGTK 2.50.6. Its package SHA-256 was `0b36912598597a8ef978f1e9fa5aaa8d3f54695197af5947536d3caf61037b97`.

- **Export plugins.** Installed the synthetic plugin through the native file picker, disabled and re-enabled it, exported a real four-column SQL result, checked the 116 output bytes by digest and removed the plugin.
- **SQLite catalog.** The installed app browsed 30 tables and a 53-column table. It handled concurrent schema changes, file locking and replacement, empty results and disconnect. The acceptance reader now resamples the accessible tree when GTK retires a node during enumeration.
- **PostgreSQL Table Designer.** After explicit approval, the displayed column and named unique constraint were verified in PostgreSQL. The acceptance recipe also checked the serialized receipt against its current optional fields.
- **MCP rows, changes and comparisons.** The companion received five reviewed rows once. A replay was denied. A staging edit changed one synthetic cell after approval of the statement and its six bound parameters. A comparison delivered exactly the eight reviewed observations, then opened a local migration proposal. Revocation and independent database reads checked the scope of each action.
- **PostgreSQL migration.** The tester checked both approval dialogs against the exact seven-statement transaction. Removing objects required an extra explicit acknowledgement. An independent change after review prevented all DDL on the first attempt. After fresh review, PostgreSQL confirmed five intended differences resolved, three omissions preserved, and the expected defaults on original and newly inserted rows. The tester reopened the exact SQL and both durable run receipts offline. The index evidence appeared three times for one three-step replacement.
- **Scheduled backup and packaged CLI.** On the first build, the tester could reach scheduling through the command palette shortcut. With both jobs explicitly enabled, the app ran the scheduled backup, retained its receipt across restart and recorded the occurrence missed while closed. Restoring the archive to another database recovered both expected rows. The installed CLI independently ran the saved query and job, and its snapshot fingerprint matched the desktop.

On the rebuilt package (`41edfa4e5c331430cad1f0b967bde551ce3e45c7aefbe5b3091076922acb80c0`), the same real MCP request delivered all 203 reviewed bytes and opened the second SQL editor with focus. The bigint parameter was unbound, the earlier draft retained its text, the execution receipt count stayed unchanged and replay was denied.

The final Debian release build has SHA-256 `e0de854e5691864090f302e5fbea67eb996c00f62fca5316da86dcaf9877a4d5`. The final macOS debug app executable has SHA-256 `b0cc565482054506a373cfa778fd899193f35bf3a3a0d22cfa2689a2390327f7`. It passed the read-only owner walkthrough using the native Table Designer, with independent confirmation of unchanged catalog columns.

### Final package retests

- **Scheduling.** The tester reached **Jobs and schedules** directly from the portable workspace. A real due run produced a 2,399-byte backup that restored both expected rows into a second database. Restarting retained the completed and skipped receipts. The packaged CLI produced the same snapshot fingerprint as the desktop.
- **MCP draft delivery.** The real companion opened the approved draft in the second editor, which received focus before the tester interacted with it. The earlier draft, unbound parameter and unchanged execution count all passed the same checks as the previous build.
- **Verified migration.** The 66-action walkthrough showed exactly five final observations covering seven SQL statements, including one row for the rebuilt index. The observations appeared once both immediately after fresh verification and after reopening the receipt offline. Independent PostgreSQL and SQLite reads confirmed the catalog, row contents, original SQL and retained raw evidence. The unmodified repository acceptance script reproduced the result.
- **Interrupted COMMIT.** In a separate 50-action walkthrough, PostgreSQL reached the commit barrier and the original acknowledgement was lost. The app preserved the unknown outcome and recorded zero statements as acknowledged. A fresh connection subsequently observed the planned effects, and the receipt retained both facts after reopening.

## Build and regression checks

| Check | Result |
| --- | --- |
| Desktop production renderer | TypeScript and Vite build passed. |
| Rust workspace, excluding the desktop host | 398 passed, 0 failed, 151 ignored by the standard command. |
| Standard desktop host | 182 passed, 0 failed, 48 ignored. |
| Desktop host built with `fixtures` | 185 passed, 0 failed, 129 ignored by the standard invocation. The selected live fixture runs above were invoked separately. A receipt regression crosses a page boundary, retains conflicting observations and confirms the stored row count stays unchanged. |
| Repository checks | `cargo fmt --all --check`, workspace Clippy with warnings denied, both Rust-to-TypeScript binding checks, and `git diff --check` passed. |
| Independent design review | Verified search and editor focus, transfer re-entry, responsive catalogs, the resizable Explorer and corrected read-only DDL states. The SQL Server queued-run status was also checked through keyboard navigation and Chrome's accessibility tree. |

The repository retains the [browser test groups](../../apps/desktop/scripts/workbench-browser.mjs), [packaged SQLite catalog walkthrough](../../scripts/sqlite_catalog_acceptance.py), [live Explorer checks](../../scripts/check-server-explorer.py), [network transfer checks](../../scripts/check-network-data-movement.py) and [SQL Server fixture and conformance instructions](../../crates/sqlserver/README.md#disposable-x64-conformance).

## Coverage limits and cleanup

- SQL Server evidence covers 2022 CU20 under amd64 emulation on the local ARM host. A supported native x64 server, SQL Server 2025 and a Windows desktop remain unqualified by this run.
- AI provider delivery used a scripted loopback endpoint and synthetic fixture data. Live model inference, third-party provider accounts and their billing were outside the run. Accessibility checks used keyboard input and platform accessibility APIs. Physical screen-reader behavior remains unverified.
- Restore verification has documented limits for views, rules and routines. The fixture's supported checks matched, and independent reads also exercised a restored view and function. A different database requires verification against its own objects and data.
- PostgreSQL's environment launcher exposes its admitted schema. To browse and capture other schemas in the same database, connect through a saved profile. The packaged migration walkthrough used a saved reader to capture the reference schema and a separate saved staging writer for rehearsal and apply.
- The tester removed the main Compose project's 10 containers, 10 volumes and network, then checked that project-filtered inventories were empty. The subsequent macOS PostgreSQL walkthroughs removed their separate TLS fixtures and temporary application state. Credentials, database contents and export files are excluded from this report.
- The final Docker inventories contained no test-owned containers, networks or named fixture volumes. The integrated Debian package and both synthetic receipts used for the Mac retest are under the ignored local `target/qa-workbench-2026-12-10` directory. The receipt directory has mode `0700` and the files have mode `0600`.

### macOS offline migration receipts

Both Debian-generated receipts reopened offline in the final packaged macOS app. The committed receipt showed **7 changes verified**. The receipt for the interrupted COMMIT showed both **Planned changes observed** and **The original commit outcome remains unknown**. The app could display the later verification without implying that the original acknowledgement had arrived. Both runs used the stock repository harness, exited successfully and preserved the SHA-256 hashes of the source receipts.

```sh
python3 scripts/macos_postgres_migration_recovery.py target/debug/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop target/qa-workbench-2026-12-10/receipts/final-migration-receipt.sqlite
python3 scripts/macos_postgres_migration_recovery.py target/debug/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop target/qa-workbench-2026-12-10/receipts/final-unknown-receipt.sqlite
```
