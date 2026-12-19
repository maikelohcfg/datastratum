# Known limits

These are the limits of DataStratum 0.1.0 as built from the current source. Most are deliberate bounds that keep memory and disclosure finite; DataStratum reports when it reaches one instead of truncating silently. Values are from the code and the checks recorded in this folder.

## Release and platforms

- No published release. Installers you build are unsigned and not notarized; expect Gatekeeper and SmartScreen warnings. There is no automatic update.
- Windows 11 x64 has not been run natively. The installer was cross-built and its contents inspected; installing, the credential dialog, file permissions and named pipes on Windows are unverified.
- Intel macOS ran only under Rosetta 2. Linux checks ran mostly in amd64 containers emulated on Apple Silicon.
- Performance targets are not met where measured. Idle memory was measured only on Apple Silicon and on Debian under emulation. On Apple Silicon the process group's resident memory was 244 MB, above the 150 MB target, although its physical footprint was 117 MB. On Debian it was about 500 MB, which emulation inflates. Windows and Intel macOS memory were not measured. The macOS, Debian and Fedora installers are above 50 MB. See [platforms and performance](release-candidate.md).
- Accessibility checks are preliminary. Keyboard routes were checked in Chromium in light, dark and forced colors, and Orca 48.1 was used on Linux for the sample shop keyboard route, the close prompt and a transfer review. macOS VoiceOver and Windows screen readers were not tried, and nobody who relies on assistive technology has tested the app. See [keyboard and screen reader checks](desktop-usability.md#keyboard-and-screen-reader-checks).

## Connections and sessions

- At most 32 open connections in one window.
- SSH routes use only a key held by your SSH agent and a pinned ED25519 host key, MySQL, MariaDB and MongoDB reach the server through a local forward that holds at most 32 concurrent channels per database session; the other engines open one channel per session. SQL Server routes have only been tested at the driver level, not through the desktop. MongoDB replica sets and Redis Cluster do not work through a route.
- Saved network profiles use verified TLS by default, but every engine also offers **Plain text**, which sends database traffic unencrypted. Redis and Valkey support standalone servers only.
- Closing a connection whose server has stopped answering was exercised on PostgreSQL only.
- A bastion host key is pinned when you first confirm it. If the bastion's key changes, that profile can no longer connect, and the app cannot yet remove or replace the pin.
- The bastion is offered every key in your SSH agent, not only one meant for it. It sees their public keys, which can link you across services, and many keys can use up its login attempts (`MaxAuthTries`).
- DataStratum finds `ssh` and `ssh-keyscan` through your PATH. On Windows, another account that can write to a folder early in PATH could supply its own `ssh.exe`, which would see the bastion connection and your SSH agent.
- A private certificate authority you select is added to the operating system's trusted roots on SQL Server, so a public certificate for the same hostname is also accepted. On MySQL, MariaDB, Redis, Valkey and MongoDB it replaces them. Hostname verification stays on in both cases.
- Database drivers keep their own copy of the password in memory for the session, and it is not wiped afterwards. It is never printed or logged.
- A desktop launched with `--connect-env` keeps `PGPASSWORD` or `MSSQL_PASSWORD` in its environment, and programs it starts, such as `ssh`, inherit it. `pg_dump`, plugins and Codex start with a cleared environment.
- Jobs run only while the desktop is open. The CLI runs a job only when you start it.

## Query editors and results

- PostgreSQL editor: 512 KiB of SQL and 128 statements per run. Estimated plans with more than 256 nodes or 32 levels are refused.
- MySQL and MariaDB editor: 1 MiB per statement, 256 columns and 16 result sets per run.
- SQLite editor: 512 KiB of SQL and 128 statements, 256 columns per statement, 64 KiB per displayed value.
- DuckDB editor: 128 KiB of SQL per run.
- SQL editors keep up to about 2 million rows of each result (PostgreSQL: 128 MiB per result, 512 MiB in total; MySQL and MariaDB: 128 MiB per run; SQLite, DuckDB and SQL Server: 256 MiB per result). A plain query outside a transaction that reaches this limit is stopped on the server and marked Cancelled, and the rest of the run is not run; other statements are read to their end. Effects the server cannot roll back stay, such as sequence values, advisory locks, `dblink` work and MyISAM changes. On PostgreSQL a stop that coincides with the end of the statement closes the editor's session. Statements have no time limit unless you set one, and a Production connection starts at 2 minutes. On SQL Server, when a statement sends nothing for five minutes the connection is closed and the outcome is unknown, so longer limits and No limit cannot be reached for such a statement.
- **Run again and export all rows** has no time limit, also on Production connections, and does not stop on its own when rows stop arriving: an export waiting for a lock, or for a slow statement between rows, holds its snapshot and locks until it ends or you cancel it. After 30 seconds without a written row, its progress says so. On SQL Server the driver closes a connection that sends nothing for five minutes, also before the first row. On SQLite and DuckDB a lone row is written with the next row or at the end of the result. Parquet is not offered for query results.
- The editor's time-limit default follows the connection's classification when the editor opens. A saved connection cannot be edited, and so not reclassified, while it is connected; a new classification and its default apply after you reconnect.
- On MySQL and MariaDB, **Cancel** ends a statement that waits for a table lock before it starts with `KILL QUERY`. A time limit reached during that wait instead closes the editor's connection, and the server may keep waiting for the lock until it notices the closed connection.
- A Parquet table export holds up to 262,144 column chunks, so up to 262,144 ÷ columns row groups. A group is full at 1,048,576 rows or 64 MiB of row data, whichever comes first: with 64 columns a file holds 4,096 groups, about 4.3 billion rows or 256 GiB, whichever is reached first; with 1,024 columns, 256 groups. No row count or size estimate is known before an export starts, so the limit is found while writing, and the job then fails with the number of rows written. Use CSV or JSON for larger tables.
- Whole-table export with progress and Cancel is available for PostgreSQL only. On MySQL, MariaDB, SQLite, DuckDB and SQL Server, run `SELECT * FROM` the table and use **Run and export…**. On SQL Server under the default READ COMMITTED isolation that read is not a consistent snapshot: rows changed during the export can be missed or read twice. Use SNAPSHOT isolation where the database allows it.
- MySQL and MariaDB stop a statement with `KILL QUERY`. If the statement ends just before the kill arrives, the kill reaches an idle session; on MySQL 8.4 and MariaDB 11.4 it did not interrupt the next statement.
- Table Data pages hold up to 1,000 rows; MySQL and MariaDB show up to 384 fields per row. A PostgreSQL cell edit is limited to 256 KiB.
- **Save cell** saves one value at a time; several cell edits cannot be collected and applied together. On SQL Server, a save is rolled back if the row changed since it was displayed, but the desktop does not show the current values next to yours as it does on PostgreSQL, MySQL, MariaDB and SQLite; refresh the page and edit again.
- Paging is exact on tables with a primary key or unique key, except that a row whose sort value changes between pages can appear twice or be skipped. Tables without such a key, and MongoDB collections sorted by a field you choose, page on a best-effort basis: concurrent changes can repeat or skip rows.
- Query history keeps templates of up to 16 KiB with literal values removed, for 1, 7 or 30 days. A private SQL draft holds up to 512 KiB; anyone using your device account can read it.

## Engine-specific editing

- PostgreSQL table designer: new tables of up to 64 columns of common native types, constant defaults or `now()`, `CURRENT_DATE` and `gen_random_uuid()` where the type fits, a primary key and single-column UNIQUE constraints; on existing tables, one nullable column with an optional UNIQUE constraint. It does not alter or drop columns, and does not create foreign keys, CHECK constraints, secondary indexes, partitions or generated columns.
- PostgreSQL migration planner: columns, indexes, constant defaults and CHECK constraints. It does not plan primary or foreign keys, UNIQUE or EXCLUDE constraints, expression, partial or INCLUDE indexes, type changes or `CONCURRENTLY`. Removals need a separate confirmation.
- PostgreSQL schema snapshots cover ordinary, non-partitioned tables: up to 500 tables and 8 MiB per capture.
- MongoDB: documents over 256 KiB are not shown in the browser, and a page holds up to 100 documents. Aggregation builds a match, group and sort pipeline.
- Redis and Valkey: string edits replace an existing key's value up to 4,096 bytes. Scans read 256 keys per page; key names over 4 KiB are refused.

## Data exchange

- PostgreSQL import reads CSV and JSON as streams, with no size, row or time limit. A record can hold up to 1,600 fields and 1 MiB of text, with up to 64 KiB in one field. Parquet sources are held in memory: at most 32 MiB and 100,000 rows. A review lists only the first rejected row and the total, not every rejected row. Its row counts are 32-bit, so a file of more than 4,294,967,295 rows is refused. Import progress counts rows sent to PostgreSQL, not rows it has checked: after the last row, checks such as foreign keys can still run while progress shows every row. Verification after a lost commit acknowledgement reads the whole file again and compares it within one snapshot, which holds back vacuum on the database for that time; this was not measured on a large file. If a file read blocks in the operating system, Cancel ends the import, but the read itself ends only when the operating system returns it.
- PostgreSQL backups and restores need `pg_dump` and `pg_restore` with the same major version as the server, from a release that supports `--restrict-key`: 15.14, 16.10, 17.6, any 18, or later. Archives are limited to 1 GiB.
- Backups leave out ownership, grants, tablespace placement, publications and subscriptions. A restore creates the objects as the restoring login.
- A backup and a restore each decode the archive to SQL for checking, limited to 64 MiB of SQL. Most databases reach this before the 1 GiB archive limit. `pg_dump` and `pg_restore` must each finish within 15 minutes.
- Verification after a backup or restore compares definitions, row counts and a sample of up to 128 rows per table. A changed value in a row outside the sample is not detected.
- After `pg_dump` finishes, a backup records this verification manifest. The backup fails if the database has more than 256 ordinary tables, the manifest has more than 16,000 entries or 4 MiB (each sampled column value is one entry), or a sampled row exceeds 8 KiB. For example, 13 tables of 10 columns with 128 or more rows each already exceed the entry limit.
- Restore accepts only ordinary schema and data statements. Archives that refresh populated materialized views or contain large objects cannot be restored.
- Exported files are private to your user account: mode 0600 on macOS and Linux, a private access list on Windows. Replacing an existing file gives it these permissions too, and drops the old file's extended attributes and tags.
- Spreadsheet CSV has no byte order mark, so Excel may misread non-ASCII text unless you import the file as UTF-8. Excel also shows at most 15 significant digits; the file itself keeps the exact values.
- The PostgreSQL–MySQL comparison works only for a PostgreSQL `public.customers` table and a MySQL `customers` table with one fixed seven-field mapping.
- A transfer copies at most 64 tables, and a source snapshot is limited to 2 GiB.
- DuckDB analytics joins one Parquet file with one DuckDB table; copies into DuckDB are limited to 100,000 rows.
- MySQL and MariaDB: an account whose write rights come only from a role is refused as a transfer destination, although its rights would be enough. An account without the TRIGGER right cannot be a transfer destination in any write mode. With `ANSI_QUOTES` in the session's `sql_mode`, DataStratum cannot read the account's grants and refuses as if the rights were missing.
- SQL Server: the transfer checks for foreign keys, triggers and row-level security have not run on a real server. Logins other than `sysadmin` or the database owner cannot use Upsert or Update only on a column of a unique key, because they might not see every foreign key. On an x64 host with SQL Server 2022 or 2025, set up the [disposable conformance fixture](../../crates/sqlserver/README.md#disposable-x64-conformance) and run `cargo test -p datastratum-sqlserver --locked --test conformance -- --ignored --nocapture` as `sa`.
- Restore verification cannot recognise a promoted copy of the server while the old primary is still running.

## AI and MCP

- Only local Ollama and the Codex CLI ran against real services. OpenAI-compatible and Anthropic endpoints ran against scripted local servers.
- Read-only SQL for external clients is available on PostgreSQL, MySQL, MariaDB and SQLite files. Each statement returns at most 200 rows and 64 KiB by default (up to 256 KiB if the grant allows) and runs for at most 30 seconds; the statement text is limited to 16 KiB.
- The client's statements run as the saved login. On PostgreSQL that login can cancel or terminate its own other sessions, including your editor sessions on the same connection; a read-only transaction does not prevent this. The grant review warns about it. Save a separate low-privilege login for each grant to avoid it.
- On PostgreSQL, statements that name functions such as `pg_terminate_backend` or `dblink` are refused, but the check matches names in the statement text only. A function the login can already call that runs dynamic SQL, or an extension, can still reach them.
- On MySQL and MariaDB, a read-only transaction still allows `GET_LOCK()`, temporary tables and locking reads such as `SELECT … FOR UPDATE`. They end when the session is discarded or the time limit is reached.
- A client can still learn something from how long a statement takes and whether it fails, even when you hold its result for review.
- A drafted query over 4,096 bytes is withheld. A drafted SELECT can still call a function that changes data; nothing runs until you run it.
- On Windows, restarting the app ends saved MCP grants.
- Trusting an assistant works only for apps that sign in to DataStratum's local HTTP address. Only the Codex CLI 0.159.2 was tested, on macOS. An assistant that starts the `datastratum-mcp` companion pairs with a code in each conversation.
- Assistant sign-in is not available on Windows. On Linux its tests ran in a container, not in the desktop app.
- Database access of a trusted assistant always ends with its session. DataStratum cannot remember it for the next one.
- If DataStratum cannot read its saved sign-in port, it needs a new one. Assistants that signed in before must be set up and trusted again.
- DataStratum shows the address and the login command for assistant sign-in. It does not edit the assistant's configuration for it.
- Sign-ins, revoked trust and reused tokens are not in the saved recent activity. **Trusted assistants** lists recent ends until DataStratum closes. The start of each trusted session is in recent activity.
- While DataStratum is closed, another account on the same computer can take the sign-in port, receive the assistant's requests and tokens, and answer in DataStratum's place. The tokens do not open DataStratum from that account. Keep assistant sign-in off on shared computers.
- The Codex adapter was tested with Codex 0.159.2 and switches off a fixed list of Codex abilities. Newer versions are accepted. An ability that a newer Codex adds is not on that list and could be used within a turn before DataStratum sees it.

The [verification guide](README.md) explains how these limits were checked and how to repeat the checks.
