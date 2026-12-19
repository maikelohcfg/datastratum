# Large PostgreSQL tables

This records how PostgreSQL Table Data behaves on tables of 10 and 50 million rows, run on 18 December 2026, and how a PostgreSQL backup and restore behave on 30 million rows, run on 19 December 2026 ([below](#backup-and-restore)).

## What ran

- **Machine.** macOS 27.3 (26C62) on an Apple M2 Max (arm64) with 12 CPUs and 32 GiB of memory.
- **Server.** PostgreSQL 16.16 (aarch64) in the `postgres-dev` fixture container. Docker 29.9.2 had 12 CPUs and about 11.7 GiB of memory. The server used the fixture's default settings.
- **Client.** A debug build (`CARGO_PROFILE_TEST_DEBUG=0`, no optimization) made with Rust 1.96.1. A release build is faster on the client side. The timings below are dominated by the server.
- **Entry point.** The ignored test `table::big::big_tables` in `crates/application/src/table/big.rs` calls `TableTab::browse`, `TableTab::count` and `TableTab::cancel`. These are the application-service calls that the desktop's `table_page` command (with and without `count`) and `table_cancel` command make. The desktop window itself was not driven on these tables. The window's paging, estimate, **Go to** and slow-read controls were tested against a fake bridge in the `table-pager` and `table-data` browser groups.
- **Data.** The tables come from `scripts/fixtures/big/postgres.py create`, in schema `big`:

| Table | Rows | Size on disk | Key |
|---|---:|---:|---|
| `numeric_key` | 50,000,000 | 4,618 MB | `bigint` primary key |
| `uuid_key` | 10,000,000 | 1,090 MB | `uuid` primary key (random order) |
| `composite_key` | 10,000,000 | 941 MB | primary key `(region, account, seq)` |
| `no_key` | 10,000,000 | 709 MB | none, so paged by `ctid` |

Besides the key, every table has `amount numeric(12,2)`, `created_at` and a `note` that is NULL on every seventh row; all but `composite_key` also have `label`. No column other than the key is indexed.

Each table was read in three ways:

- in its default order
- sorted descending on an unindexed column (`label`, or `amount` on `composite_key`), except on the 50-million-row table
- filtered to `amount > 999`, which matches about one row in a thousand

Pages hold 100 rows. Each step runs on the table's own Data session, in its own read-only transaction.

Repeat it with:

```sh
python3 scripts/fixtures/manage.py up core
python3 scripts/fixtures/manage.py exec -- python3 scripts/fixtures/big/postgres.py create
CARGO_PROFILE_TEST_DEBUG=0 cargo test -p datastratum-application --features fixtures --no-run
python3 scripts/fixtures/manage.py exec -- /usr/bin/time -l target/debug/deps/datastratum_application-<hash> \
  table::big::big_tables --ignored --nocapture --test-threads=1
python3 scripts/fixtures/manage.py exec -- python3 scripts/fixtures/big/postgres.py drop
```

## Memory

The whole run over all four tables took 112 s. Its maximum resident set size was 16.7 MB, and its peak memory footprint was 6.5 MB, both from `/usr/bin/time -l`. Memory does not grow with the size of the table or with how deep a page is.

## Results

The times are wall-clock milliseconds measured in the client. "First" is the first value of the first column on the page.

| Table | Order and filter | Step | ms | Result |
|---|---|---|---:|---|
| numeric_key | default order | first page | 48 | 100 rows, first 1, estimate 50004500, paging Key |
| numeric_key | default order | Last | 43 | 100 rows, first 49999901, paging Key |
| numeric_key | default order | Previous from the end | 41 | 100 rows, first 49999801, paging Key |
| numeric_key | default order | Previous again | 63 | 100 rows, first 49999701, paging Key |
| numeric_key | default order | Next deep in the table | 48 | 100 rows, first 49999801, paging Key |
| numeric_key | default order | Next from the first page | 52 | 100 rows, first 101, paging Key |
| numeric_key | default order | go to key deep in the table | 52 | 100 rows, first 49990000, paging Key |
| numeric_key | default order | Next after go to key | 64 | 100 rows, first 49990100, paging Key |
| numeric_key | default order | exact count | 4526 | 50000000 |
| numeric_key | filter amount > 999 | first page | 555 | 100 rows, first 99901, estimate 49024, paging Key |
| numeric_key | filter amount > 999 | Last | 263 | 100 rows, first 49899999, paging Key |
| numeric_key | filter amount > 999 | Previous from the end | 275 | 100 rows, first 49799998, paging Key |
| numeric_key | filter amount > 999 | Previous again | 233 | 100 rows, first 49699997, paging Key |
| numeric_key | filter amount > 999 | Next deep in the table | 47 | 100 rows, first 49799998, paging Key |
| numeric_key | filter amount > 999 | Next from the first page | 96 | 100 rows, first 199902, paging Key |
| numeric_key | filter amount > 999 | go to key deep in the table | 36 | 99 rows, first 49999901, paging Key |
| numeric_key | filter amount > 999 | exact count | 3158 | 49500 |
| numeric_key | sort descending, unindexed | cancel after 1 s | 1056 | returned 52 ms after Cancel: The read was cancelled on the server. The rows shown are unchanged. ; session kept |
| uuid_key | default order | first page | 241 | 100 rows, first 00000115-0ed8-de71-32b1-d196fb7043d8, estimate 9998739, paging Key |
| uuid_key | default order | Last | 148 | 100 rows, first ffff6df0-286d-71cb-80f5-2d8b59b6617b, paging Key |
| uuid_key | default order | Previous from the end | 71 | 100 rows, first fffed2c8-7f26-2704-f9a8-5d4753fda89f, paging Key |
| uuid_key | default order | Previous again | 65 | 100 rows, first fffe350e-1821-826b-3fea-70b614721caf, paging Key |
| uuid_key | default order | Next deep in the table | 31 | 100 rows, first fffed2c8-7f26-2704-f9a8-5d4753fda89f, paging Key |
| uuid_key | default order | Next from the first page | 87 | 100 rows, first 000096d1-e4d8-679e-9add-b4762210ea33, paging Key |
| uuid_key | default order | go to key deep in the table | 90 | 100 rows, first f000001e-625a-9e4a-c2c6-2bbfc7288065, paging Key |
| uuid_key | default order | Next after go to key | 76 | 100 rows, first f000a073-08e0-18f4-5a90-29fab1eadd6c, paging Key |
| uuid_key | default order | exact count | 964 | 10000000 |
| uuid_key | sort descending, unindexed | first page | 4861 | 100 rows, first 0004ae66-32ee-00e6-81be-046c34ffa79c, estimate 9998739, paging Key |
| uuid_key | sort descending, unindexed | Last | 4787 | 100 rows, first fd2cb858-4d84-7da1-ce4b-6b2fb8f09ef8, paging Key |
| uuid_key | sort descending, unindexed | Previous from the end | 4280 | 100 rows, first fab9a001-b350-53cc-cfc9-d52082ec345a, paging Key |
| uuid_key | sort descending, unindexed | Previous again | 4112 | 100 rows, first f8523940-7e7d-427c-1aed-ff2a2a5425be, paging Key |
| uuid_key | sort descending, unindexed | Next deep in the table | 1077 | 100 rows, first fab9a001-b350-53cc-cfc9-d52082ec345a, paging Key |
| uuid_key | sort descending, unindexed | Next from the first page | 3633 | 100 rows, first 0251575e-b8e0-0152-2092-b5549231e8e2, paging Key |
| uuid_key | sort descending, unindexed | go to key deep in the table | 37 | 0 rows, first (none), paging Key |
| uuid_key | sort descending, unindexed | exact count | 1026 | 10000000 |
| uuid_key | filter amount > 999 | first page | 6818 | 100 rows, first 00104848-f79f-30dd-0666-52353748e4ac, estimate 10635, paging Key |
| uuid_key | filter amount > 999 | Last | 2241 | 100 rows, first fd2fce72-d47e-e5d5-3e4c-345614c3ebbc, paging Key |
| uuid_key | filter amount > 999 | Previous from the end | 1905 | 100 rows, first faca1734-7ebd-087e-f15f-bc6f713c2f53, paging Key |
| uuid_key | filter amount > 999 | Previous again | 2097 | 100 rows, first f8934165-680e-f145-ff30-56856fb3a5e0, paging Key |
| uuid_key | filter amount > 999 | Next deep in the table | 500 | 100 rows, first faca1734-7ebd-087e-f15f-bc6f713c2f53, paging Key |
| uuid_key | filter amount > 999 | Next from the first page | 2815 | 100 rows, first 02d8195d-bf13-549d-c9d2-6f18d81f5576, paging Key |
| uuid_key | filter amount > 999 | go to key deep in the table | 7458 | 100 rows, first f001014d-ca1a-c4f2-c0ef-e32804801e6a, paging Key |
| uuid_key | filter amount > 999 | Next after go to key | 2669 | 100 rows, first f2973caa-f450-be5a-d2c9-ed44b385dae7, paging Key |
| uuid_key | filter amount > 999 | exact count | 475 | 9900 |
| uuid_key | sort descending, unindexed | cancel after 1 s | 1039 | returned 37 ms after Cancel: The read was cancelled on the server. The rows shown are unchanged. ; session kept |
| composite_key | default order | first page | 44 | 100 rows, first central, estimate 9999834, paging Key |
| composite_key | default order | Last | 21 | 100 rows, first west, paging Key |
| composite_key | default order | Previous from the end | 20 | 100 rows, first west, paging Key |
| composite_key | default order | Previous again | 17 | 100 rows, first west, paging Key |
| composite_key | default order | Next deep in the table | 15 | 100 rows, first west, paging Key |
| composite_key | default order | Next from the first page | 16 | 100 rows, first central, paging Key |
| composite_key | default order | go to key deep in the table | 16 | 100 rows, first west, paging Key |
| composite_key | default order | Next after go to key | 16 | 100 rows, first west, paging Key |
| composite_key | default order | exact count | 440 | 10000000 |
| composite_key | sort descending, unindexed | first page | 2269 | 100 rows, first central, estimate 9999834, paging Key |
| composite_key | sort descending, unindexed | Last | 2425 | 100 rows, first north, paging Key |
| composite_key | sort descending, unindexed | Previous from the end | 2533 | 100 rows, first south, paging Key |
| composite_key | sort descending, unindexed | Previous again | 2180 | 100 rows, first east, paging Key |
| composite_key | sort descending, unindexed | Next deep in the table | 758 | 100 rows, first south, paging Key |
| composite_key | sort descending, unindexed | Next from the first page | 2413 | 100 rows, first west, paging Key |
| composite_key | sort descending, unindexed | go to key deep in the table | 4189 | 100 rows, first west, paging Key |
| composite_key | sort descending, unindexed | Next after go to key | 2421 | 100 rows, first east, paging Key |
| composite_key | sort descending, unindexed | exact count | 328 | 10000000 |
| composite_key | filter amount > 999 | first page | 2317 | 100 rows, first central, estimate 9406, paging Key |
| composite_key | filter amount > 999 | Last | 54 | 100 rows, first west, paging Key |
| composite_key | filter amount > 999 | Previous from the end | 31 | 100 rows, first west, paging Key |
| composite_key | filter amount > 999 | Previous again | 34 | 100 rows, first west, paging Key |
| composite_key | filter amount > 999 | Next deep in the table | 72 | 100 rows, first west, paging Key |
| composite_key | filter amount > 999 | Next from the first page | 73 | 100 rows, first central, paging Key |
| composite_key | filter amount > 999 | go to key deep in the table | 2307 | 100 rows, first west, paging Key |
| composite_key | filter amount > 999 | Next after go to key | 36 | 100 rows, first west, paging Key |
| composite_key | filter amount > 999 | exact count | 449 | 9900 |
| composite_key | sort descending, unindexed | cancel after 1 s | 1019 | returned 16 ms after Cancel: The read was cancelled on the server. The rows shown are unchanged. ; session kept |
| no_key | default order | first page | 51 | 100 rows, first 1, estimate 9997604, paging RowId |
| no_key | default order | Last | 45 | 100 rows, first 2499901, paging RowId |
| no_key | default order | Previous from the end | 29 | 100 rows, first 2499801, paging RowId |
| no_key | default order | Previous again | 27 | 100 rows, first 2499701, paging RowId |
| no_key | default order | Next deep in the table | 18 | 100 rows, first 2499801, paging RowId |
| no_key | default order | Next from the first page | 26 | 100 rows, first 101, paging RowId |
| no_key | default order | exact count | 705 | 10000000 |
| no_key | sort descending, unindexed | first page | 1854 | 100 rows, first 999, estimate 9997604, paging RowId |
| no_key | sort descending, unindexed | Last | 1723 | 100 rows, first 2401000, paging RowId |
| no_key | sort descending, unindexed | Previous from the end | 3040 | 100 rows, first 2301000, paging RowId |
| no_key | sort descending, unindexed | Previous again | 3499 | 100 rows, first 2201000, paging RowId |
| no_key | sort descending, unindexed | Next deep in the table | 1447 | 100 rows, first 2301000, paging RowId |
| no_key | sort descending, unindexed | Next from the first page | 2684 | 100 rows, first 100999, paging RowId |
| no_key | sort descending, unindexed | exact count | 743 | 10000000 |
| no_key | filter amount > 999 | first page | 248 | 100 rows, first 99901, estimate 9498, paging RowId |
| no_key | filter amount > 999 | Last | 226 | 100 rows, first 2399999, paging RowId |
| no_key | filter amount > 999 | Previous from the end | 283 | 100 rows, first 2299998, paging RowId |
| no_key | filter amount > 999 | Previous again | 385 | 100 rows, first 2199997, paging RowId |
| no_key | filter amount > 999 | Next deep in the table | 198 | 100 rows, first 2299998, paging RowId |
| no_key | filter amount > 999 | Next from the first page | 382 | 100 rows, first 199902, paging RowId |
| no_key | filter amount > 999 | exact count | 1123 | 9900 |
| no_key | sort descending, unindexed | cancel after 1 s | 1085 | returned 82 ms after Cancel: The read was cancelled on the server. The rows shown are unchanged. ; session kept |


## What the results show

- **Keyed tables in their default order.** Every step takes 15–150 ms at any depth, including the last page of a 50-million-row table. The one exception is the first page of `uuid_key`, at 241 ms. **Last** and **Previous** read backwards along the key index without a count.
- **Unindexed sort.** Every page sorts the whole matching set on the server, and PostgreSQL keeps only the top rows. That is 1.7–5 s on 10 million rows. **Next** from a deep page is faster (0.8–1.5 s) because the keyset condition removes most rows before the sort. An index on the sort column would make these pages as fast as the default order.
- **Filter that matches few rows.** In key order, the time depends on how far apart the matching rows are. The first page of `uuid_key` (6.8 s) scans in random key order until it has found 100 matches.
- **Go to key.** In key order, the page starts at the first row at or after the value. With another sort, the key value must exist exactly. On `uuid_key` sorted by `label`, the value `f0000000-…` matches no row, so the page is empty and the window says so. On `composite_key`, the value is for the first key column (`west`), and the page starts at the first such row in the chosen order.
- **Estimate.** The estimate comes from `pg_class.reltuples` scaled to the current table size, or, with a filter, from the planner's row estimate. It is within 0.1 % on every unfiltered table. With the filter, it is 49,024 against 49,500 actual on `numeric_key`, but 9,406–10,635 against 9,900 on the others. No estimate is shown for a table that has never been analyzed.
- **Exact count.** It takes 0.3–4.5 s. The window counts automatically only when the estimate is at most 100,000 rows. The filtered tables here qualify; the unfiltered ones need **Count matching rows**.
- **Cancel.** On each table, a full sort was cancelled one second after it started. The call returned 16–82 ms after **Cancel**, with "The read was cancelled on the server". The Data session stayed open and usable.
- **Tables without a key.** They page by `ctid` through bounded block ranges. **Last**, **Previous** and **Next** take 18–45 ms anywhere in the table. With an unindexed sort, `ctid` is the final tie-breaker.

## A deep page number

A typed page number has no row stop. On 2026-12-19, at commit `e7e8890f` and on the same machine and server, the ignored test `table::big::deep_page_number` timed one jump at each offset on a freshly recreated `numeric_key`. It calls `TableTab::browse` with `PageMove::Seek` and `TableTab::cancel` (the desktop's `table_page` with `seek`, and `table_cancel`). This run used a release build, 100 rows per page, in the default order:

| Step | ms | Result |
|---|---:|---|
| page 5,001 (offset 500,000) | 194 | first id 500,001 |
| page 250,001 (offset 25,000,000) | 6,953 | first id 25,000,001 |
| last page by number (offset 49,999,900) | 13,459 | first id 49,999,901 |
| the same again, now cached | 13,796 | first id 49,999,901 |
| Cancel the last page by number after 0.5 s | 508 | returned 4 ms after **Cancel**, cancelled on the server, session kept |

The server skips every earlier row in key order, about 3.6 million rows a second here, so the time grows with depth. **Last** reaches the same page in 43 ms, and **Go to** a key value took 52 ms deep in the table (results above). The slow-read prompt appears after 5 seconds.

## Not covered

- PostgreSQL 13 and earlier, where tables without a key page by offset. The offset fallback was tested only on views and on PostgreSQL 16.
- The release build, and other operating systems and architectures.
- The desktop window on these tables. Its controls were tested only in the browser groups against a fake bridge.
- Tables larger than 50 million rows, or larger than the server's memory. The 4.6 GB table fits in the container's page cache after the first read, so later reads may be faster than a cold read.

## Backup and restore

This measures the streamed backup and restore of [ADR-016 revision 2](../../adr/0016-postgres-native-utilities.md#revision-2-a-streamed-archive) on the same machine, server and debug client as above.

- **Entry point.** The ignored test `big_database_round_trip` in `crates/postgres/tests/backup_stream.rs`. It calls `dump_with`, `prepare`, `restore_with` and `verify`, which are the driver calls that the desktop's backup worker makes. The desktop window was not driven on this database.
- **Data.** The fixture database `datastratum_fixture` with the three 10-million-row tables `uuid_key`, `composite_key` and `no_key` (2.7 GB on disk). `numeric_key` was dropped first to save disk space.
- **Utilities.** `pg_dump` and `pg_restore` 16.16 from Homebrew, over loopback TCP.
- **Target.** A new, empty database on the same server. The restore runs in one transaction, and `verify` then compares definitions, row counts and sampled rows from a fresh session.

| | Run 1 | Run 2 |
|---|---:|---:|
| Custom archive | 515 MiB | 515 MiB |
| Decoded SQL, checked twice and applied once | 1,812 MiB in 24 statements | 1,812 MiB in 24 statements |
| Backup: `pg_dump`, then a check of every statement | 63.7 s | 62.2 s |
| Restore: copy and fingerprint, check every statement, apply in one transaction, compare | 177.1 s | 191.6 s |
| Verification from a fresh session | match | match |
| Largest resident set of any client process | 10.8 MB | 10.9 MB |

Both runs restored all 30,000,000 rows. The resident set is the `/usr/bin/time -l` maximum over the test process, `pg_dump` and both `pg_restore` runs. The server's memory is not included.

What the results show:

- **No size limit.** Revision 1 refused archives over 1 GiB and decoded SQL over 64 MiB. This database decodes to 28 times that SQL limit. Memory stays at about 11 MB because table data passes through in pieces of at most 64 KiB, and the longest statement is the largest thing held.
- **Two checks before any change.** The backup checks its archive before giving it a name. The restore checks the whole archive again before it applies anything, and then checks every statement a second time as it applies it. Each pass decodes all 1,812 MiB.
- **Progress.** Each step reports its bytes and statements about once a second while data flows, every 5 seconds while it waits, and its total when it ends. The table above was printed from those reports.

Repeat it with:

```sh
python3 scripts/fixtures/manage.py exec -- python3 scripts/fixtures/big/postgres.py create --table uuid_key --table composite_key --table no_key
CARGO_PROFILE_TEST_DEBUG=0 cargo test -p datastratum-postgres --features fixtures --test backup_stream --no-run
PATH=/opt/homebrew/opt/postgresql@16/bin:$PATH python3 scripts/fixtures/manage.py exec -- \
  /usr/bin/time -l target/debug/deps/backup_stream-<hash> big_database_round_trip --ignored --nocapture
python3 scripts/fixtures/manage.py exec -- python3 scripts/fixtures/big/postgres.py drop
```

Set `DS_BACKUP_BIG_DIR` to write the archive somewhere other than the temporary folder.

Not covered:

- The 50-million-row table, and archives larger than 515 MiB.
- A utility that goes quiet for 2 minutes. Only the wording of that report is tested.
- A disk that fills up during a backup. Only the refusal before and between writes is tested.
- TLS or SSH connections on this database, restore to another server, and any PostgreSQL version other than 16.
- The release build, and other operating systems and architectures.

