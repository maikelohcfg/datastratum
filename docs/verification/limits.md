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
- MySQL and MariaDB editor: 1 MiB per statement, 256 columns and 16 result sets per run, a two-minute bound per run.
- SQLite editor: 512 KiB of SQL and 128 statements, 10,000 rows and 256 columns per statement, 64 KiB per displayed value.
- DuckDB editor: 128 KiB of SQL and 10,000 rows per result.
- Each open DuckDB source has its own memory limit (a sixteenth of this computer's memory, 256 MiB to 2 GiB) and its own spill folder of at most 8 GiB, further limited to a quarter of the disk space free when it opens; several open sources can together use several times that. Spill folders left by a DataStratum that ended without closing its sources are removed at the next start on macOS and Linux. Windows cannot tell whether the process that made a folder still runs, so they are left in the state folder's `duckdb-spill` folder there.
- Table Data pages hold up to 1,000 rows; MySQL and MariaDB show up to 384 fields per row. A PostgreSQL cell edit is limited to 256 KiB.
- **Save cell** saves one value at a time; several cell edits cannot be collected and applied together. On SQL Server, a save is rolled back if the row changed since it was displayed, but the desktop does not show the current values next to yours as it does on PostgreSQL, MySQL, MariaDB and SQLite; refresh the page and edit again.
- PostgreSQL Table Data has no limit on how far **Next**, **Previous** and **Last** go, and reads and counts have no time limit; **Cancel** stops them on the server. When the server does not confirm the cancel, Table Data closes the session. If the cancel request cannot reach the server, for example through a proxy or pooler that does not pass it on, the statement can keep running there until it next writes to the closed connection. Typing a page number skips at most 500,000 rows. Tables without a key page by `ctid` on PostgreSQL 14 and later. Views, partitioned and inherited tables, roles with only column privileges and older servers page by offset, which gets slower with depth, and need a count for **Last**. The row estimate is PostgreSQL's planner estimate.
- Paging is exact on tables with a primary key or unique key, except that a row whose sort value changes between pages can appear twice or be skipped. Tables without such a key page on a best-effort basis: concurrent changes can repeat or skip rows.
- DuckDB Table Data and MongoDB collections read Previous and Last by key, so no page count or position limit applies. DuckDB tables without a key page by `rowid`; Parquet files page by offset, and deep pages read and discard every earlier row. MongoDB pages by `_id`, or by the sort field and `_id`. A sort field that holds an array in any matching document is refused before the first page, because MongoDB sorts an array by one element and the page boundaries would skip or repeat documents; the check reads the matching documents once per order, so an array written after it is caught only when it falls on a page boundary. Keyed paging was run on MongoDB 8.0.20 only; it compares a sort field by its field path, and a field name containing `$` uses `$getField`, which needs MongoDB 5.0. Filters use `$getField` as before. Go to key on a DuckDB key of several columns takes comma-separated values, so a text key that contains a comma cannot be entered. Text parts are used exactly as typed, spaces included; spaces around other parts are dropped. A read or count that takes more than five seconds offers **Keep waiting** and **Cancel**; there is no other time limit. Counts start by themselves only below 100,000 estimated rows.
- Query history keeps templates of up to 16 KiB with literal values removed, for 1, 7 or 30 days. A private SQL draft holds up to 512 KiB; anyone using your device account can read it.

## Engine-specific editing

- PostgreSQL table designer: new tables of up to 64 columns of common native types, constant defaults or `now()`, `CURRENT_DATE` and `gen_random_uuid()` where the type fits, a primary key and single-column UNIQUE constraints; on existing tables, one nullable column with an optional UNIQUE constraint. It does not alter or drop columns, and does not create foreign keys, CHECK constraints, secondary indexes, partitions or generated columns.
- PostgreSQL migration planner: columns, indexes, constant defaults and CHECK constraints. It does not plan primary or foreign keys, UNIQUE or EXCLUDE constraints, expression, partial or INCLUDE indexes, type changes or `CONCURRENTLY`. Removals need a separate confirmation.
- PostgreSQL schema snapshots cover ordinary, non-partitioned tables: up to 500 tables and 8 MiB per capture.
- MongoDB: documents over 256 KiB are not shown in the browser, and a page holds up to 100 documents. Aggregation builds a match, group and sort pipeline.
- Redis and Valkey: string edits replace an existing key's value up to 4,096 bytes. Scans read 256 keys per page; key names over 4 KiB are refused.

## Data exchange

- PostgreSQL import holds the reviewed file in memory: at most 32 MiB, 100,000 rows and 64 columns.
- PostgreSQL backups and restores need `pg_dump` and `pg_restore` with the same major version as the server, from a release that supports `--restrict-key`: 15.14, 16.10, 17.6, any 18, or later.
- Backups leave out ownership, grants, tablespace placement, publications and subscriptions. A restore creates the objects as the restoring login.
- Archives and table data have no size limit, and backups and restores have no time limit. Both check the decoded archive one statement at a time; a single statement, such as a function body, can be at most 64 MiB and 1,000,000 tokens (a quoted string or function body counts as one). Progress shows the bytes and statements done, says when PostgreSQL has been running one statement for more than a few seconds, and says when a utility has sent nothing for 2 minutes; **Stop backup** or **Stop restore** ends the work, cancels the statement running on the server, and rolls back a restore. **Verify restored database** still limits each of its statements to 60 seconds. The archive folder must keep 1 GiB free while `pg_dump` writes, and a restore needs room in the temporary folder for a copy of the archive and 1 GiB more. The free-space check runs on macOS and Linux; on Windows a full disk stops the work when a write fails.
- A scheduled backup or a backup from the command line fails when `pg_dump` sends no data for 30 minutes, because nobody is there to choose Stop. This is a stall rule, not a limit on how long a backup may take. A backup started from the desktop keeps waiting and says how long the utility has been quiet.
- Verification after a backup or restore compares definitions, row counts and a sample of up to 128 rows per table. A changed value in a row outside the sample is not detected.
- Before `pg_dump` starts, a backup records this verification manifest. The backup fails if the database has more than 256 ordinary tables, the manifest has more than 16,000 entries or 4 MiB (each sampled column value is one entry), or a sampled row exceeds 8 KiB. For example, 13 tables of 10 columns with 128 or more rows each already exceed the entry limit.
- When you select a database for backup, DataStratum counts its schemas, tables, views, sequences, columns and definitions in the catalog and refuses the backup, with the reason, when an exact count exceeds a limit above. It also estimates the sampled values from the planner's statistics and warns when they may exceed the entry limit. Statistics can be stale or missing, so the warning never refuses. The exact manifest is read before `pg_dump` starts, so a database that exceeds it fails before anything is dumped.
- When PostgreSQL rejects a row of a table's data during a restore, DataStratum still sends the rest of that table's data before the error is reported and the restore rolls back. This is bounded by the table's size in the archive.
- Checking a chosen archive before a restore allows 2 minutes plus 1 second for every 64 MiB of archive, because it reads the whole file to check its fingerprint. On storage slower than about 64 MiB/s, such as a network share or a USB 2 drive, copy the archive to a local disk first.
- Restore accepts only ordinary schema and data statements. An archive must set `standard_conforming_strings` to `on` and `client_encoding` to `UTF8`, as DataStratum's own backups do; an archive made by an earlier DataStratum from a server whose session had `standard_conforming_strings` off cannot be restored. Archives that refresh populated materialized views or contain large objects cannot be restored.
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
