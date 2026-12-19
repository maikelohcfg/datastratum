# Large results in the SQL editors and exports

Measured on 18 December 2026 for the statement time limit, the stop at the
display limit, whole-table export and the Parquet writer without a row ceiling.

## Environment

- macOS 27.3 (Darwin 27.3.0), arm64, Apple M2 Max, 12 cores, 32 GiB.
- Docker Engine 29.9.2 with this checkout's fixture containers.
- PostgreSQL 16.16, MySQL 8.4.13 and MariaDB 11.4.8 fixture images.
- Rust 1.96.1. Measurements use `--release` test binaries built with
  `CARGO_PROFILE_RELEASE_DEBUG=0`. Peak memory is the maximum resident set
  size from `/usr/bin/time -l` for the whole test process.
- Data: `scripts/fixtures/big/editor.py`. The table has a `bigint` key and
  four narrow columns (about 60 bytes a row): 50 million rows on PostgreSQL
  (4.3 GB with its key) and 10 million on MySQL. The tables were dropped
  after the measurements.

## Editor SELECT

PostgreSQL runs through the application editor
(`editor::tests::measure_large_select`) with the desktop's default result
limits and no time limit. MySQL runs through the driver's editor
(`measure_large_select_and_stop_at_cap` in `crates/mysql/tests/editor.rs`).

| Engine | Statement | First page | Display limit reached | Statement ended | Rows kept | Peak memory |
| --- | --- | --- | --- | --- | --- | --- |
| PostgreSQL | `SELECT * … WHERE id <= 10000000 ORDER BY id` | 0.20 s | not reached | 33.7 s | all 10,000,000 | 105 MB |
| PostgreSQL | `SELECT * … ORDER BY id` (50M rows) | 0.12 s | 23.26 s | 23.56 s | 10,686,500 | 171 MB |
| MySQL 8.4 | `SELECT * … ORDER BY id` (10M rows) | not recorded | yes | 6.9 s | 697,375 | 17 MB |
| MariaDB 11.4 | `SELECT seq FROM seq_1_to_200000000` (debug build) | not recorded | yes | 7.05 s | 1,253,043 | not recorded |

- On PostgreSQL, 10 million narrow rows fit within the result store, so the
  editor keeps them all. The memory figure stays low because the result
  store spills to its private file.
- On the 50-million-row read, the server returned SQLSTATE 57014 0.3 s after
  the limit was reached, and the statement shows the stop message and is
  marked Cancelled. Before this change the editor read the remaining rows.
  Integration tests check this without a big table:
  `a_plain_read_stops_on_the_server_at_the_display_cap`,
  `a_stop_that_races_completion_retires_the_session`, and the tests that keep
  reads inside a transaction, and writes with RETURNING, running to their end.
  The race test runs 40 result sizes around a small cap and requires both
  outcomes: in one run 15 sizes were stopped by 57014 and kept the session,
  24 finished as the stop was sent and retired the session, and 1 finished
  before the cap. With the real limits a race needs the result to end within
  one cancel round trip of reaching the cap.
- On MySQL and MariaDB, `KILL QUERY` ended the statement on the server, and
  the editor reported `stopped_at_cap`. Fixture tests on both servers check
  that a read inside a transaction is not stopped, that Cancel ends a
  statement waiting for a metadata lock during prepare, that a `KILL QUERY`
  on an idle session does not reach its next statement, and that a time
  limit ends a statement. `scripts/check-mysql-editor-native.py
  mysql mariadb` passed on both servers.
- The PostgreSQL stop also passed over verified TLS. This used a separate
  disposable container with a test certificate, with and without a host
  address. It was not run over SSH; there, as on every route, a stop that
  races completion retires the session.

## A statement longer than two minutes

`SELECT pg_sleep(150), 'done'` with no time limit set finished normally after
150.3 s (peak memory 18 MB). This was run on PostgreSQL only. Before this
change, the MySQL and MariaDB editors ended every statement at 2 minutes. `the_time_limit_is_a_setting_and_no_limit_waits` checks that a
chosen limit ends the statement and that "No limit" waits.

## Whole-table export from PostgreSQL

`export_worker::measure::measure_whole_table_export` streams
`public.big_editor_numeric` through the desktop export writer from a
repeatable-read snapshot. It is the same path as the Table Data export.

| Format | Rows | File size | Time | Peak memory |
| --- | --- | --- | --- | --- |
| CSV | 50,000,000 | 3,066,777,826 bytes | 48.5 s | 17 MB |
| Parquet | 50,000,000 | 2,189,701,785 bytes | 67.5 s | 116 MB |

The Parquet footer, read with pyarrow, lists 50,000,000 rows in 179 row groups
and 5 columns. Before this change, Parquet refused files over its row ceiling.
`parquet_has_no_ceiling_near_seven_million_narrow_rows` in
`crates/export/tests/writers.rs` keeps a smaller check in the regular tests.

## Not measured

- Whole-table export for MySQL, MariaDB, SQLite, DuckDB and SQL Server is not
  implemented here. Use the editor's Run and export.
- No SQL Server server was available. SQL Server changes ran under unit tests
  only.
- Run and export on PostgreSQL and MySQL did not get a big-table measurement.
  The job reuses the export writer measured above, without a total deadline.
  It never stops on its own for lack of rows; after 30 s without a written
  row its progress says so
  (`a_long_silence_is_reported_and_does_not_stop_the_export`).
- Linux and Windows were not measured.

## Streaming PostgreSQL file import

Measured on 19 December 2026 with the same machine and PostgreSQL 16.16
fixture. The file comes from `scripts/fixtures/big/import_file.py`: 20,000,000
rows of `id,amount,note` (535,571,209 bytes). It goes into
`items(id bigint PRIMARY KEY, amount numeric(20,2), note text)`, which holds
one row of its own beforehand.
`import_commands::tests::fixture::measure_large_file_import` runs the desktop
commands: selection, review, start, status and cancel. It uses a release test
binary.

Before the review fixes (before `3d792294` and `db826a23`):

| Run | Selection scan | Review (every row) | Load | Result | Table afterwards | Peak memory |
| --- | --- | --- | --- | --- | --- | --- |
| Append | 6.6 s | 9.4 s | 21.8 s | committed, 20,000,000 rows | 20,000,001 rows | 27 MB |
| Last row repeats the first key (`--fail-last`) | 6.3 s | 9.4 s | 27.6 s | rolled back, row 20,000,000, SQLSTATE 23505 | only its own row | 29 MB |
| Cancel 10 s into the load | 6.2 s | 9.3 s | 10.2 s | cancelled at 8,740,683 rows sent | only its own row | 27 MB |

After the review fixes, at `7c3f03ec`. Other work kept this machine's load
average between 12 and 18 during these runs, so the load times vary with it
and do not isolate the cost of the fixes:

| Run | Load average (1 min) | Selection scan | Review (every row) | Load | Result | Table afterwards | Peak memory |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Append | 12.8 | 6.5 s | 9.6 s | 25.6 s | committed, 20,000,000 rows | 20,000,001 rows | 28 MB |
| Append | 18.8 | 7.9 s | 10.4 s | 40.3 s | committed, 20,000,000 rows | 20,000,001 rows | 28 MB |
| Append | 17.4 | 6.6 s | 10.3 s | 27.6 s | committed, 20,000,000 rows | 20,000,001 rows | 28 MB |
| Cancel 10 s into the load | 14.0 | 6.6 s | 11.6 s | 10.2 s | cancelled at 5,132,030 rows sent | only its own row | 28 MB |

The duplicate-key run was not repeated after the fixes.

Memory stays flat with the file size. The reader holds at most 16 MiB of
mapped rows ahead of PostgreSQL, counted as text plus 16 bytes per field and
never more than 256 rows, plus 8 rows handed on to the COPY. It sends COPY data
in 256 KiB chunks.

The ignored PostgreSQL driver tests (`table_import`, `import_capacity`) and
the desktop import fixture test also passed on the streaming path. They cover
a rejected row and the total in the review, a changed file, a cancel during a
lock wait, a duplicate key and verification in a fresh session.

Not measured at this size: verification after a lost commit acknowledgement.
It reads the file again and compares 2,000 rows per query; only the fixture
tests ran it.
