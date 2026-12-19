# Large tables in MySQL, MariaDB and SQLite Table Data

These timings show how Table Data behaves on tables of 10 and 50 million rows after the changes on the `big-mysql` branch: paging in both directions without a count, Go to key, an estimate from statistics, and reads that run until they finish or are cancelled. They were measured on 19 December 2026.

## What ran

| | |
| --- | --- |
| Host | macOS 27.3 (26C62), arm64, Apple M2 Max, 12 CPUs, 32 GiB |
| Containers | Docker 29.9.2, 12 CPUs and about 11.7 GiB for the VM |
| MySQL | 8.4.13 (aarch64) from the project fixture, `innodb_buffer_pool_size` 128 MiB |
| MariaDB | 11.4.8 from the project fixture, `innodb_buffer_pool_size` 128 MiB |
| SQLite | 3.53 bundled with `rusqlite` 0.41.1 (`libsqlite3-sys` 0.39.1), file on the internal SSD |
| Build | Rust 1.96.1, debug profile without debug info (`CARGO_PROFILE_TEST_DEBUG=0`) |

**Entry point.** The ignored host tests `workbench::mysql_tables::big::big_tables` and `workbench::sqlite_tables::big::big_tables` call the desktop's own Table Data layer (`Data::read_page`, `Data::read`, `Data::read_query`, `count` and the cancel handle). These are the methods the `mysql_table_*` and `sqlite_table_*` commands call once a saved profile or file grant is resolved. The desktop window was not driven against these tables. The window's behavior (Last, Previous, Go to key, the estimate, Keep waiting and Cancel) was exercised with the browser tests `mysql-table`, `sqlite-table` and `table-pager` against the test bridge.

**Data.** `scripts/fixtures/big/mysql.py` and `scripts/fixtures/big/sqlite.py` create four tables of the same shape: a key, a `label` with 1,000 repeated values, an `amount` (decimal on MySQL and MariaDB, integer cents on SQLite), a timestamp and a `note` that is NULL on every seventh row.

| Table | Key | MySQL | MariaDB | SQLite |
| --- | --- | ---: | ---: | ---: |
| `numeric_key` | BIGINT (SQLite `INTEGER PRIMARY KEY`) | 50,000,000 rows, 7.6 GiB | 10,000,000 rows, 574 MiB | 10,000,000 rows |
| `uuid_key` | 36-character UUID text | 10,000,000, 994 MiB | 10,000,000, 874 MiB | 10,000,000 |
| `composite_key` | (region, account, seq); SQLite `WITHOUT ROWID` | 10,000,000, 604 MiB | 10,000,000, 533 MiB | 10,000,000 |
| `no_key` | none; repeated `id` values | 10,000,000, 631 MiB | 10,000,000, 631 MiB | 10,000,000 |

Loading took 5 min 34 s on MySQL, 3 min 20 s on MariaDB and 59 s for the 2.7 GiB SQLite file. One engine's tables were loaded at a time and removed after measuring.

**Steps.** Each table was opened, then read with 100 rows per page in three orders: the table's key order, `label` descending (no index) and the key order with a filter (`amount > 999` on MySQL and MariaDB, `amount > 99900` on SQLite, about one row in 1,000). In each order the test read the first page, Next, Last, Previous from the end, a page in the middle by offset (the page number field), Go to key with the first row of that page, Next after it, and an exact count. Go to key returned the same first row as the offset read in every case. Then a read sorted by `amount` was cancelled after one second, and the table was read again on the same session. The MySQL 50-million-row table was not read in the unindexed order.

Times are in milliseconds, measured around the Table Data call.

## MySQL 8.4.13

| Table | Order | First | Next | Last | Previous | Page in the middle | Go to key | Next after it | Exact count |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `numeric_key` | key | 46 | 49 | 32 | 36 | 46,258 | 115 | 41 | 30,743 |
| `numeric_key` | filter amount > 999 | 260 | 119 | 68 | 63 | 32,584 | 56 | 105 | 89,856 |
| `uuid_key` | key | 22 | 25 | 23 | 18 | 5,519 | 48 | 29 | 9,963 |
| `uuid_key` | unindexed desc | 12,899 | 18,008 | 10,666 | 10,844 | 53,154 | 30,737 | 15,403 | 9,533 |
| `uuid_key` | filter amount > 999 | 641 | 591 | 101 | 173 | 11,388 | 131 | 397 | 15,253 |
| `composite_key` | key | 57 | 130 | 48 | 58 | 8,612 | 73 | 41 | 7,786 |
| `composite_key` | unindexed desc | 17,820 | 16,447 | 25,255 | 25,985 | 32,431 | 24,254 | 8,604 | 2,242 |
| `composite_key` | filter amount > 999 | 932 | 48 | 72 | 87 | 3,066 | 31 | 19 | 4,238 |
| `no_key` | key | 4,921 | 5,081 | 4,947 | 6,375 | 16,512 | — | — | 1,222 |
| `no_key` | unindexed desc | 5,611 | 4,300 | 3,938 | 4,108 | 11,022 | — | — | 1,371 |
| `no_key` | filter amount > 999 | 2,707 | 2,697 | 3,062 | 2,688 | 2,667 | — | — | 2,188 |

| Table | Open (first page and estimate) | Estimate | Cancel returned after | Next read on the same session |
|---|---:|---:|---:|---:|
| `numeric_key` | 138 | 57,643,076 | 21 ms | 39 |
| `uuid_key` | 34 | 9,949,146 | 230 ms | 138 |
| `composite_key` | 164 | 9,943,980 | 25 ms | 20 |
| `no_key` | 5,051 | 9,955,590 | 11 ms | 3,910 |

This run used a build from before the estimate fix in `d5e91f60`, so the filtered reads still showed the table's estimate. The MariaDB and SQLite runs below show no estimate for a filtered read.

Peak memory of the test process: 33 MB resident, 9.5 MB footprint. The run took 11 min 24 s.

## MariaDB 11.4.8

| Table | Order | First | Next | Last | Previous | Page in the middle | Go to key | Next after it | Exact count |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `numeric_key` | key | 19 | 21 | 15 | 16 | 801 | 23 | 18 | 1,465 |
| `numeric_key` | unindexed desc | 2,784 | 3,314 | 2,452 | 3,399 | 23,272 | 4,227 | 2,599 | 1,101 |
| `numeric_key` | filter amount > 999 | 52 | 38 | 33 | 33 | 798 | 31 | 32 | 1,383 |
| `uuid_key` | key | 19 | 22 | 17 | 20 | 714 | 19 | 16 | 964 |
| `uuid_key` | unindexed desc | 3,791 | 4,491 | 4,559 | 5,736 | 242,121 | 6,655 | 3,261 | 940 |
| `uuid_key` | filter amount > 999 | 38 | 32 | 33 | 32 | 736 | 34 | 32 | 1,154 |
| `composite_key` | key | 17 | 22 | 17 | 18 | 644 | 24 | 18 | 890 |
| `composite_key` | unindexed desc | 1,966 | 2,022 | 1,790 | 2,093 | 11,931 | 4,435 | 2,238 | 1,272 |
| `composite_key` | filter amount > 999 | 336 | 35 | 18 | 24 | 924 | 21 | 16 | 955 |
| `no_key` | key | 2,834 | 2,870 | 3,028 | 3,105 | 10,280 | — | — | 2,189 |
| `no_key` | unindexed desc | 2,866 | 2,518 | 2,609 | 2,742 | 10,243 | — | — | 1,488 |
| `no_key` | filter amount > 999 | 1,797 | 2,235 | 2,191 | 1,552 | 1,556 | — | — | 1,444 |

| Table | Open (first page and estimate) | Estimate | Cancel returned after | Next read on the same session |
|---|---:|---:|---:|---:|
| `numeric_key` | 86 | 9,998,312 | 7 ms | 16 |
| `uuid_key` | 28 | 9,934,214 | 12 ms | 16 |
| `composite_key` | 22 | 9,944,488 | 6 ms | 19 |
| `no_key` | 2,665 | 9,699,045 | 12 ms | 2,778 |

Peak memory: 34 MB resident, 9.5 MB footprint. The run took 7 min 2 s.

## SQLite

| Table | Order | First | Next | Last | Previous | Page in the middle | Go to key | Next after it | Exact count |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `numeric_key` | key | 1 | 1 | 1 | 1 | 184 | 1 | 1 | 181 |
| `numeric_key` | unindexed desc | 1,237 | 1,599 | 1,268 | 1,624 | 18,641 | 1,776 | 1,474 | 98 |
| `numeric_key` | filter amount > 99900 | 15 | 8 | 8 | 8 | 360 | 17 | 9 | 716 |
| `uuid_key` | key | 1 | 24 | 28 | 22 | 5,746 | 2 | 9 | 3,051 |
| `uuid_key` | unindexed desc | 2,756 | 1,922 | 1,476 | 1,754 | 8,149 | 1,905 | 1,449 | 157 |
| `uuid_key` | filter amount > 99900 | 284 | 273 | 266 | 261 | 12,810 | 251 | 268 | 816 |
| `composite_key` | key | 1 | 1 | 2 | 1 | 3,083 | 2 | 2 | 325 |
| `composite_key` | unindexed desc | 3,838 | 3,892 | 1,504 | 1,613 | 17,349 | 2,826 | 2,663 | 184 |
| `composite_key` | filter amount > 99900 | 177 | 2 | 1 | 1 | 475 | 249 | 2 | 1,247 |
| `no_key` | key | 1 | 3 | 1 | 1 | 231 | — | — | 331 |
| `no_key` | unindexed desc | 1,288 | 1,613 | 1,529 | 1,558 | 17,888 | — | — | 118 |
| `no_key` | filter amount > 99900 | 18 | 8 | 8 | 8 | 443 | — | — | 883 |

| Table | Open (first page and estimate) | Estimate | Cancel returned after | Next read on the same session |
|---|---:|---:|---:|---:|
| `numeric_key` | 5 | 10,000,000 | 1 ms | 2 |
| `uuid_key` | 29 | 10,000,000 | 1 ms | 2 |
| `composite_key` | 2 | 10,000,000 | 1 ms | 2 |
| `no_key` | 2 | 10,000,000 | 2 ms | 2 |

The page in the middle of `uuid_key` in `label` descending order stopped after 8.1 s at the 512 MiB memory bound (SQLite memory in the whole desktop process). SQLite sorts in memory here, and a page five million rows deep keeps every row before it. A first run without that bound used 1.0 GB at this step. With it, the peak was 576 MB resident, 562 MB footprint; the other deep unindexed pages finished under the bound. The run took 2 min 22 s.

## What the results show

- **Key order is fast at any depth.** First, Next, Last, Previous from the end, Go to key and Next after it each took at most 130 ms on MySQL, including the 50-million-row table, under 25 ms on MariaDB and under 30 ms on SQLite. None of them counts the table or remembers earlier pages.
- **A page number far into the table is slow; Go to key is not.** Opening page 250,001 of the 50-million-row MySQL table took 46 s, because the server skips every row before it. Go to key on the same row took 115 ms. Five million rows deep took under 1 s on MariaDB, 0.2 s on SQLite by `rowid` and 3–6 s on SQLite text and composite keys.
- **An order without an index sorts the table for every page.** Each page took 2–6 s on MariaDB, 1–4 s on SQLite and 10–26 s on MySQL. After 5 s the pager offers Keep waiting and Cancel. (These runs used a 3 s prompt; the prompt now appears after 5 s on every engine.) A deep page in such an order took up to 4 min on MariaDB; SQLite stops it at 512 MiB.
- **Tables without a key page by offset in a full sort.** Every MySQL and MariaDB page sorted all columns: 1.6–6.4 s per page. SQLite reads them by `rowid` in under 5 ms.
- **The estimate comes from statistics.** It was within 1% of the real count on most MySQL and MariaDB tables, 3% low on MariaDB `no_key`, 15% high on the MySQL 50-million-row table, and exact on SQLite after `ANALYZE`. Every estimate here is above 100,000, so the window did not count automatically. An exact count took 0.1–3 s on SQLite, 0.9–2.2 s on MariaDB and 1.2–90 s on MySQL.
- **Cancel reaches the server.** MySQL and MariaDB reported "The read was cancelled on the server." 6–230 ms after Cancel, and SQLite reported "The read was cancelled." within 2 ms. The next read on the same session succeeded each time.
- **The desktop process stays small** on MySQL and MariaDB (33 MB), because pages hold 100 rows. On SQLite the database engine works in the desktop process, so its sort memory counts there; the 512 MiB bound now limits it.
- **MySQL was slower than MariaDB** on the same shapes and the same buffer pool, by 3–10× in unindexed orders and in counts. This was not investigated. The MySQL `numeric_key` table did not fit in the buffer pool.

## Not covered

- The desktop window was not driven against these tables, and no Windows or Linux host was measured.
- Server versions other than MySQL 8.4.13 and MariaDB 11.4.8 were not measured.
- Views, tables with a descending or binary (`BINARY(16)`) key, and tables with `CHAR` columns were not measured at this size. MySQL and MariaDB Table Data does not show `CHAR` columns; a `CHAR` key makes the table keyless.
- Sort order with NULL values, mixed sort directions and composite boundaries is checked by the host tests and the `grid_reads` fixture tests on small tables, not on these.
- MySQL and MariaDB have no estimate for a filtered read.
- The window offers Go to key value only for a single-column key. The `composite_key` timings for Go to key call the Table Data layer directly.

## Repeat the measurement

Start the fixture with `python3 scripts/fixtures/manage.py up`, then, for MySQL (use `mariadb` and its port for MariaDB):

```bash
python3 scripts/fixtures/big/mysql.py mysql create
DS_BIG_FAMILY=mysql DS_BIG_PORT=<mysql port> DS_BIG_SECRET="$PWD/fixtures/.local/mysql-owner" cargo test --locked -p datastratum-desktop --bin datastratum-desktop workbench::mysql_tables::big::big_tables -- --ignored --nocapture
python3 scripts/fixtures/big/mysql.py mysql drop
```

For SQLite, write the file outside the repository:

```bash
python3 scripts/fixtures/big/sqlite.py create /path/to/big.sqlite
DS_BIG_SQLITE=/path/to/big.sqlite cargo test --locked -p datastratum-desktop --bin datastratum-desktop workbench::sqlite_tables::big::big_tables -- --ignored --nocapture
```

Both generators stop when less than 15 GiB of disk is free. `--scale 0.01` loads 1% of the rows; pass the same value as `DS_BIG_SCALE` to the test.
