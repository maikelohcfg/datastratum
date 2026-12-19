# Large PostgreSQL tables: browsing

This records how PostgreSQL Table Data behaves on tables of 10 and 50 million rows. It was run on 18 December 2026.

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


## What the results show

- **Keyed tables in their default order.** Every step takes 15–150 ms at any depth, including the last page of a 50-million-row table. **Last** and **Previous** read backwards along the key index without a count.
- **Unindexed sort.** Every page sorts the whole matching set on the server, and PostgreSQL keeps only the top rows. That is 2–5 s on 10 million rows. **Next** from a deep page is faster (0.8–1.5 s) because the keyset condition removes most rows before the sort. An index on the sort column would make these pages as fast as the default order.
- **Filter that matches few rows.** In key order, the time depends on how far apart the matching rows are. The first page of `uuid_key` (6.8 s) scans in random key order until it has found 100 matches.
- **Go to key.** In key order, the page starts at the first row at or after the value. With another sort, the key value must exist exactly. On `uuid_key` sorted by `label`, the value `f0000000-…` matches no row, so the page is empty and the window says so. On `composite_key`, the value is for the first key column (`west`), and the page starts at the first such row in the chosen order.
- **Estimate.** The estimate comes from `pg_class.reltuples` scaled to the current table size, or, with a filter, from the planner's row estimate. It is within 0.1 % on every unfiltered table. With the filter, it is 49,024 against 49,500 actual on `numeric_key`, but 9,406–10,635 against 9,900 on the others. No estimate is shown for a table that has never been analyzed.
- **Exact count.** It takes 0.3–4.5 s. The window counts automatically only when the estimate is at most 100,000 rows. The filtered tables here qualify; the unfiltered ones need **Count matching rows**.
- **Cancel.** On each table, a full sort was cancelled one second after it started. The call returned 16–82 ms after **Cancel**, with "The read was cancelled on the server". The Data session stayed open and usable.
- **Tables without a key.** They page by `ctid` through bounded block ranges. **Last**, **Previous** and **Next** take 18–45 ms anywhere in the table. With an unindexed sort, `ctid` is the final tie-breaker.

## Not covered

- PostgreSQL 13 and earlier, where tables without a key page by offset. The offset fallback was tested only on views and on PostgreSQL 16.
- The release build, and other operating systems and architectures.
- The desktop window on these tables. Its controls were tested only in the browser groups against a fake bridge.
- Tables larger than 50 million rows, or larger than the server's memory. The 4.6 GB table fits in the container's page cache after the first read, so later reads may be faster than a cold read.
