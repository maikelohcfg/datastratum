# Large tables on DuckDB and MongoDB, and DuckDB analytics (big-duck)

This records how Table Data in DuckDB files and Parquet, and the MongoDB document browser behave on tables of 10 million rows after key paging in both directions was added. Branch `claude/big-duck-bb89ae`, 19 December 2026.

## Machine and versions

- macOS on Apple M2 Max (arm64), Darwin 27.3.0, 12 cores, 32 GiB memory.
- DuckDB 1.4.2 (the pinned native runtime). Release build of `datastratum-duckdb`.
- MongoDB 8.0.20 in the project fixture container (`mongo:8.0`), reached at 127.0.0.1 through the fixture owner account. Release build of `datastratum-mongodb`, Rust driver as pinned in `Cargo.lock`.

## Data

The generators in `scripts/fixtures/big/` build four shapes of 10,000,000 rows each:

| Shape | DuckDB key | MongoDB `_id` |
|---|---|---|
| `numeric_key` | `id BIGINT PRIMARY KEY` | Int64 |
| `uuid_key` | `id UUID PRIMARY KEY` | UUID in a scattered order |
| `composite_key` | `PRIMARY KEY(tenant INTEGER, seq BIGINT)` | embedded `{tenant, seq}` |
| `no_key` | none, so Table Data pages by `rowid` | server `ObjectId` |

Every row also has `label` (`row-` and a 12-digit number), `amount` (decimal), `created` (timestamp), `flag` (true in one row of three) and `note` (empty in one row of seven; in MongoDB also missing in one of eleven).

DuckDB also has a 10-million-row Parquet file. DuckDB: `python3 scripts/fixtures/big/duckdb.py create` (3 min 24 s, 1.07 GiB database plus 0.19 GiB Parquet). MongoDB: `python3 scripts/fixtures/big/mongodb.py create` (about 9 min for the four collections, 2.5 GiB volume). Both were removed after measuring.

## Method

The timings come from release-build harnesses that call the same native page reads the desktop host calls, one step after another in one process:

- DuckDB: `python3 scripts/fixtures/big/duckdb.py measure`, which runs `tests::big_fixture::big_browsing_measure` with the resources the desktop configures (memory = machine/16 clamped to 256 MiB–2 GiB, threads = cores/4 clamped to 1–4, spill folder with an 8 GiB budget). Page size 100.
- MongoDB: `cargo test --release -p datastratum-mongodb --test big -- --ignored --nocapture` with `DS_BIG_MONGO_URI` set from the fixture owner password file. Page size 25.

The desktop entry points were exercised separately with the small fixtures: the DuckDB and MongoDB desktop browser tests (`pnpm desktop:test`) and the MongoDB desktop IPC tests against the live fixture (`python3 scripts/check-mongo-browse.py --desktop-ipc`). Those do not time anything.

"Peak memory" in the DuckDB table is the process's maximum resident size so far, so it only grows down the table: it shows the largest footprint reached by any earlier step, not the cost of that step.

## DuckDB (10,000,000 rows per table, page of 100)

| Step | Time | Peak memory so far | Result |
|---|---:|---:|---|
| numeric_key · key order · first page | 14 ms | 32 MiB | 100 rows |
| numeric_key · key order · Last | 209 ms | 117 MiB | 100 rows |
| numeric_key · key order · Previous from the end | 139 ms | 123 MiB | 100 rows |
| numeric_key · key order · offset 5,000,000 | 1997 ms | 902 MiB | 100 rows |
| numeric_key · key order · Next at 5,000,000 | 7 ms | 902 MiB | 100 rows |
| numeric_key · key order · go to key | 9 ms | 902 MiB | 100 rows |
| numeric_key · key order · exact count | 1 ms | 902 MiB | 10000000 |
| numeric_key · sort label desc · first page | 150 ms | 902 MiB | 100 rows |
| numeric_key · sort label desc · Last | 97 ms | 902 MiB | 100 rows |
| numeric_key · sort label desc · Previous from the end | 99 ms | 902 MiB | 100 rows |
| numeric_key · sort label desc · offset 5,000,000 | 2304 ms | 1757 MiB | 100 rows |
| numeric_key · sort label desc · Next at 5,000,000 | 137 ms | 1757 MiB | 100 rows |
| numeric_key · sort label desc · exact count | 1 ms | 1757 MiB | 10000000 |
| numeric_key · filter flag · first page | 6 ms | 1757 MiB | 100 rows |
| numeric_key · filter flag · Last | 79 ms | 1757 MiB | 100 rows |
| numeric_key · filter flag · Previous from the end | 80 ms | 1757 MiB | 100 rows |
| numeric_key · filter flag · offset 5,000,000 | 726 ms | 1757 MiB | 100 rows |
| numeric_key · filter flag · Next at 5,000,000 | 6 ms | 1757 MiB | 100 rows |
| numeric_key · filter flag · exact count | 7 ms | 1757 MiB | 3333333 |
| numeric_key · estimate | 1 ms | 1757 MiB | Some(10000000) |
| numeric_key · cancel deep sorted read after 200 ms | 2767 ms | 2342 MiB | Some("DUCKDB_ERROR_INTERRUPT") |
| uuid_key · key order · first page | 172 ms | 2480 MiB | 100 rows |
| uuid_key · key order · Last | 85 ms | 2480 MiB | 100 rows |
| uuid_key · key order · Previous from the end | 486 ms | 2654 MiB | 100 rows |
| uuid_key · key order · offset 5,000,000 | 1275 ms | 2686 MiB | 100 rows |
| uuid_key · key order · Next at 5,000,000 | 86 ms | 2686 MiB | 100 rows |
| uuid_key · key order · go to key | 80 ms | 2686 MiB | 100 rows |
| uuid_key · key order · exact count | 2 ms | 2686 MiB | 10000000 |
| uuid_key · sort label desc · first page | 145 ms | 2686 MiB | 100 rows |
| uuid_key · sort label desc · Last | 96 ms | 2686 MiB | 100 rows |
| uuid_key · sort label desc · Previous from the end | 105 ms | 2686 MiB | 100 rows |
| uuid_key · sort label desc · offset 5,000,000 | 2007 ms | 3001 MiB | 100 rows |
| uuid_key · sort label desc · Next at 5,000,000 | 123 ms | 3001 MiB | 100 rows |
| uuid_key · sort label desc · exact count | 1 ms | 3001 MiB | 10000000 |
| uuid_key · filter flag · first page | 45 ms | 3001 MiB | 100 rows |
| uuid_key · filter flag · Last | 48 ms | 3001 MiB | 100 rows |
| uuid_key · filter flag · Previous from the end | 51 ms | 3001 MiB | 100 rows |
| uuid_key · filter flag · offset 5,000,000 | 496 ms | 3001 MiB | 100 rows |
| uuid_key · filter flag · Next at 5,000,000 | 47 ms | 3001 MiB | 100 rows |
| uuid_key · filter flag · exact count | 5 ms | 3001 MiB | 3333333 |
| uuid_key · estimate | 0 ms | 3001 MiB | Some(10000000) |
| uuid_key · cancel deep sorted read after 200 ms | 2574 ms | 3091 MiB | Some("DUCKDB_ERROR_INTERRUPT") |
| composite_key · key order · first page | 129 ms | 3091 MiB | 100 rows |
| composite_key · key order · Last | 91 ms | 3091 MiB | 100 rows |
| composite_key · key order · Previous from the end | 110 ms | 3091 MiB | 100 rows |
| composite_key · key order · offset 5,000,000 | 2242 ms | 3091 MiB | 100 rows |
| composite_key · key order · Next at 5,000,000 | 80 ms | 3091 MiB | 100 rows |
| composite_key · key order · go to key | 79 ms | 3091 MiB | 100 rows |
| composite_key · key order · exact count | 1 ms | 3091 MiB | 10000000 |
| composite_key · sort label desc · first page | 153 ms | 3091 MiB | 100 rows |
| composite_key · sort label desc · Last | 95 ms | 3091 MiB | 100 rows |
| composite_key · sort label desc · Previous from the end | 113 ms | 3091 MiB | 100 rows |
| composite_key · sort label desc · offset 5,000,000 | 1929 ms | 3091 MiB | 100 rows |
| composite_key · sort label desc · Next at 5,000,000 | 140 ms | 3091 MiB | 100 rows |
| composite_key · sort label desc · exact count | 1 ms | 3091 MiB | 10000000 |
| composite_key · filter flag · first page | 61 ms | 3091 MiB | 100 rows |
| composite_key · filter flag · Last | 63 ms | 3091 MiB | 100 rows |
| composite_key · filter flag · Previous from the end | 73 ms | 3091 MiB | 100 rows |
| composite_key · filter flag · offset 5,000,000 | 766 ms | 3091 MiB | 100 rows |
| composite_key · filter flag · Next at 5,000,000 | 59 ms | 3091 MiB | 100 rows |
| composite_key · filter flag · exact count | 5 ms | 3091 MiB | 3333333 |
| composite_key · estimate | 0 ms | 3091 MiB | Some(10000000) |
| composite_key · cancel deep sorted read after 200 ms | 2674 ms | 3091 MiB | Some("DUCKDB_ERROR_INTERRUPT") |
| no_key · key order · first page | 7 ms | 3091 MiB | 100 rows |
| no_key · key order · Last | 167 ms | 3091 MiB | 100 rows |
| no_key · key order · Previous from the end | 120 ms | 3091 MiB | 100 rows |
| no_key · key order · offset 5,000,000 | 1866 ms | 3091 MiB | 100 rows |
| no_key · key order · Next at 5,000,000 | 6 ms | 3091 MiB | 100 rows |
| no_key · key order · exact count | 1 ms | 3091 MiB | 10000000 |
| no_key · sort label desc · first page | 150 ms | 3091 MiB | 100 rows |
| no_key · sort label desc · Last | 96 ms | 3091 MiB | 100 rows |
| no_key · sort label desc · Previous from the end | 113 ms | 3091 MiB | 100 rows |
| no_key · sort label desc · offset 5,000,000 | 1895 ms | 3091 MiB | 100 rows |
| no_key · sort label desc · Next at 5,000,000 | 130 ms | 3091 MiB | 100 rows |
| no_key · sort label desc · exact count | 1 ms | 3091 MiB | 10000000 |
| no_key · filter flag · first page | 10 ms | 3091 MiB | 100 rows |
| no_key · filter flag · Last | 76 ms | 3091 MiB | 100 rows |
| no_key · filter flag · Previous from the end | 74 ms | 3091 MiB | 100 rows |
| no_key · filter flag · offset 5,000,000 | 667 ms | 3091 MiB | 100 rows |
| no_key · filter flag · Next at 5,000,000 | 9 ms | 3091 MiB | 100 rows |
| no_key · filter flag · exact count | 5 ms | 3091 MiB | 3333333 |
| no_key · estimate | 0 ms | 3091 MiB | Some(10000000) |
| no_key · cancel deep sorted read after 200 ms | 3374 ms | 3091 MiB | Some("DUCKDB_ERROR_INTERRUPT") |
| parquet · first page | 15 ms | 3091 MiB | 100 rows |
| parquet · exact rows from footer | 3 ms | 3091 MiB | Some(10000000) |
| parquet · last page by offset 9,999,900 | 29 ms | 3091 MiB | 100 rows |
| parquet · offset 5,000,000 | 19 ms | 3091 MiB | 100 rows |
| parquet · sort label desc, offset 5,000,000 | 3067 ms | 3091 MiB | 100 rows |
| parquet · filter flag, count | 12 ms | 3091 MiB | 3333333 |

Notes:

- First page, Next, Last, Previous from the end and go to key read by key: each is one ordered read with a `LIMIT`, so they stay under about 0.5 s at any depth.
- "offset 5,000,000" is the jump to a row number (the pager's page field). It has to sort or scan up to that row and takes about 2 s; Next after it is again a key read.
- The exact count of a whole table comes from DuckDB's own row count and takes a few milliseconds; with a filter it is a scan (5–7 ms here because `flag` is a simple column).
- The estimate is `duckdb_tables().estimated_size` for tables and the Parquet footer for Parquet; both are instant.
- Cancelling a deep sorted read after 200 ms: the read ends with `DUCKDB_ERROR_INTERRUPT`. The measured time includes the 200 ms wait and DuckDB's own time to notice the interrupt inside a large sort, 2.4–3.2 s on these tables. Spill folders left after the run: 0.
- Parquet has no key, so it pages by offset. The footer gives the exact row count in 3 ms, and the last page is a 29 ms offset read.

## MongoDB (10,000,000 documents per collection, page of 25)

| Step | Time (ms) | Result |
|---|---:|---|
| numeric_key estimate | 30 | 10000000 |
| numeric_key server skip to 5,000,000 (for comparison) | 4784 |  |
| numeric_key first page | 4 | 25 documents |
| numeric_key go to key at 5,000,000 | 7 | 25 documents |
| numeric_key Next after it | 1 | 25 documents |
| numeric_key Last | 5 | 25 documents, has_next false |
| numeric_key Previous from the end | 2 | 25 documents |
| numeric_key exact count | 17083 | 10000000 |
| numeric_key filtered flag = true first page | 8 | 25 documents |
| numeric_key filtered flag = true Last | 1 | 25 documents, has_next false |
| numeric_key filtered flag = true Previous from the end | 1 | 25 documents |
| numeric_key filtered flag = true exact count | 8891 | 3333333 |
| uuid_key estimate | 3 | 10000000 |
| uuid_key server skip to 5,000,000 (for comparison) | 5947 |  |
| uuid_key first page | 27 | 25 documents |
| uuid_key go to key at 5,000,000 | 49 | 25 documents |
| uuid_key Next after it | 34 | 25 documents |
| uuid_key Last | 49 | 25 documents, has_next false |
| uuid_key Previous from the end | 51 | 25 documents |
| uuid_key exact count | 21232 | 10000000 |
| uuid_key filtered flag = true first page | 9 | 25 documents |
| uuid_key filtered flag = true Last | 5 | 25 documents, has_next false |
| uuid_key filtered flag = true Previous from the end | 4 | 25 documents |
| composite_key estimate | 0 | 10000000 |
| composite_key server skip to 5,000,000 (for comparison) | 2435 |  |
| composite_key first page | 30 | 25 documents |
| composite_key go to key at 5,000,000 | 7 | 25 documents |
| composite_key Next after it | 28 | 25 documents |
| composite_key Last | 39 | 25 documents, has_next false |
| composite_key Previous from the end | 41 | 25 documents |
| composite_key exact count | 7363 | 10000000 |
| composite_key filtered flag = true first page | 25 | 25 documents |
| composite_key filtered flag = true Last | 2 | 25 documents, has_next false |
| composite_key filtered flag = true Previous from the end | 2 | 25 documents |
| no_key estimate | 0 | 10000000 |
| no_key server skip to 5,000,000 (for comparison) | 1529 |  |
| no_key first page | 1 | 25 documents |
| no_key go to key at 5,000,000 | 1 | 25 documents |
| no_key Next after it | 0 | 25 documents |
| no_key Last | 1 | 25 documents, has_next false |
| no_key Previous from the end | 0 | 25 documents |
| no_key exact count | 4489 | 10000000 |
| no_key filtered flag = true first page | 5 | 25 documents |
| no_key filtered flag = true Last | 1 | 25 documents, has_next false |
| no_key filtered flag = true Previous from the end | 1 | 25 documents |
| numeric_key sorted label descending first page | 7623 | 25 documents |
| numeric_key sorted label descending Last | 5040 | 25 documents, has_next false |
| numeric_key sorted label descending Previous from the end | 9847 | 25 documents |
| cancel a sorted Last on uuid_key after 500 ms | 535 | 1 operation stopped, read ended with an error: true |

Notes:

- Every key-ordered step (first page, go to `_id`, Next, Last, Previous from the end) uses the `_id` index and takes under 60 ms at any depth. The server-side `skip` to the 5,000,000th document is shown only for comparison: 1.5–6 s.
- The estimate is `estimatedDocumentCount` (collection metadata, 0–30 ms). The exact count is `countDocuments`, 4.5–21 s on these collections. The browser asks for it automatically only when the estimate is at most 100,000 documents; otherwise the user starts it and can keep waiting or cancel it.
- A sort on an unindexed field (`label` descending) is a full collection scan and sort on the server: 5–10 s per page. The browser shows Keep waiting and Cancel after 5 s.
- Cancel finds the read by its `comment` tag through `$currentOp` with `$ownOps` and stops it with `killOp`. A sorted Last on `uuid_key` cancelled after 500 ms ended 35 ms later with one operation stopped.
- The filtered walks use `flag = true` (3,333,333 matches). The filtered exact count ran only on `numeric_key` (8.9 s).

### Sorted reads and the array check

Measured on 19 Dec 2026 with `big_mongo_sort_probe` in `crates/mongodb/tests/big.rs`, on `numeric_key` sorted by `label` (MongoDB 8.0.20, same machine, release build). Each first page uses a new grid, so the array check runs before it. "Tip" is main at `39dbec0b`. "Index check" skips the probe when an index whose first key is the sort field covers every document and the server reports it as not multikey for that field.

The probe looks for a document whose sort field is an array (`{label: {$type: "array"}}`, limit 1). When there is none, it examines every document the filter matches. It took 2.9–3.3 s unindexed (10,000,000 documents examined) and 5.8–7.3 s with either index (10,000,000 keys and 10,000,000 documents), because an index cannot answer `$type: "array"` and the scan also fetches each document.

| Index on `numeric_key` | Order | First page, tip | First page, index check | Next | Last |
|---|---|---:|---:|---:|---:|
| none | ascending | 8,476 ms | 7,873 ms | 6.3–7.6 s | 6.4–7.0 s |
| none | descending | 9,320 ms | 10,321 ms | 8.4–10.1 s | 4.4–5.2 s |
| `{label: 1}` | ascending | 10,124 ms | 5,772 ms | 6.1–6.5 s | 6.1–6.2 s |
| `{label: 1}` | descending | 11,380 ms | 6,100 ms | 7.8–8.3 s | 4.0–4.2 s |
| `{label: 1, _id: 1}` | ascending | 7,246 ms | 5 ms | 1 ms | 0 ms |
| `{label: 1, _id: 1}` | descending | 13,400 ms | 6,846 ms | 8.7–8.9 s | 4.1–4.6 s |

- Without an index the probe is about a third of a first page that sorts the whole collection anyway. The index check does not apply, and the timings vary by ±1 s between runs.
- **`{label: 1}` alone.** The index check removes the 6 s probe. The page still sorts on the server, because the grid orders by `label` and then `_id` and this index has no `_id`.
- **`{label: 1, _id: 1}`, ascending.** The index serves the order and the page boundaries, so the first page drops from 7.2 s to 5 ms and Next and Last take 0–1 ms.
- **Descending.** In these runs the grid ordered `label` descending and `_id` ascending, which neither index serves, so the page still sorted on the server. Ties now follow the sort's direction (`label` descending, then `_id` descending); see below.
- The index check reads `listIndexes`, then the explain of a query hinted to the index, which plans it without running it. It found no multikey path on MongoDB 8.0.20 and 7.0.48 in `crates/mongodb/tests/keyset.rs`. The cases there are a plain index, a compound index that is multikey only for another field, an index made multikey by an array that was later removed (the probe runs), and a partial index that leaves out the document with the array (the probe runs and refuses the order). The server's profiler confirms in each case whether the probe ran.

#### Ties in the sort's direction, and deep pages

Measured on 19 Dec 2026 on branch `claude/big-duck-probe-fixes`, where `_id` follows the sort field's direction, with the same fixture, server and machine. `big_mongo_sort_probe` again, one run:

| Index on `numeric_key` | Order | First page | Next | Last |
|---|---|---:|---:|---:|
| none | ascending | 7,125 ms | 8,790 ms | 6,899 ms |
| none | descending | 9,431 ms | 9,330 ms | 5,040 ms |
| `{label: 1}` | ascending | 5,131 ms | 8,002 ms | 7,878 ms |
| `{label: 1}` | descending | 8,201 ms | 10,710 ms | 6,310 ms |
| `{label: 1, _id: 1}` | ascending | 4 ms | 0 ms | 0 ms |
| `{label: 1, _id: 1}` | descending | 1 ms | 0 ms | 0 ms |

With `{label: 1, _id: 1}` the descending order now reads backwards along the same index, so its first page drops from 6.8 s to 1 ms. The probe alone took 3.5 s unindexed and 7.6–9.7 s with an index, as before; the index check skipped it on both indexes.

`big_mongo_sort_deep` asks whether every page reads from that index. It goes to the 5,000,000th `_id` in `label` order, reads Next, then Last and Previous from the end. The keys and documents examined come from the server's profiler, emptied at the start of the run. Three runs; the counts are from the run with an empty profile, the times the range over all three:

| Step, `{label: 1, _id: 1}` | Ascending | Descending | Keys and documents examined |
|---|---:|---:|---|
| First page | 5–36 ms | 2–3 ms | 26 |
| Go to `_id` at 5,000,000 | 4.9–6.8 s | 5.2–6.8 s | 5,000,026–5,000,027, in 2 finds |
| Next after it | 4.0–4.7 s | 4.1–5.3 s | 5,000,050–5,000,051 |
| Last | 1–3 ms | 1–4 ms | 26 |
| Previous from the end | 1–2 ms | 1–3 ms | 51 |

- **These deep pages did not use index bounds.** The page boundary was only an `$expr` comparison of the sort field, which MongoDB cannot turn into bounds on the index. The server walked the index in order from the start (or, for Last and Previous near the end, from the end) and tested each entry, so a page in the middle of 10 million documents examined about 5 million of them. The next section bounds the scan.
- By `_id` alone the boundary is a plain range on `_id`, and every step takes under 60 ms at any depth (above).

### Deep sorted pages with index bounds

Branch `claude/big-duck-mongo-deep`. When the array check finds an index of exactly the sort field and `_id`, both ascending or both descending, with the simple collation and no multikey path, a page with a boundary hints that index and starts its scan at the boundary with `min` or `max`. These are compared in the index's own key order: `min` is inclusive and `max` exclusive. The `$expr` keyset stays the filter, so the bounds only shorten the scan and never decide which documents a page holds. With any other index, or through `mongos` (where the check never accepts an index), the read is unchanged. A server that refuses the hint, because the index was dropped after the check, answers BadValue (2) on MongoDB 8.0.20. The page is then read again without bounds, and so is the rest of that order.

The scan runs up the index when the reading order and the index agree, and down it otherwise. The four cases, for a boundary with sort value `v` and `_id` `id`:

| Scan | Strict page (**Next**, **Previous**) | Inclusive page (**Refresh**, **Go to _id**) |
|---|---|---|
| Up the index | `min {f: v, _id: id}`; the boundary itself is read and left out by the keyset | `min {f: v, _id: id}` |
| Down the index | `max {f: v, _id: id}`, which leaves the boundary out | `max {f: v, _id: MaxKey}` on `{f: 1, _id: 1}`, `{f: v, _id: MinKey}` on `{f: -1, _id: -1}`: the rest of `v`'s documents are read and left out by the keyset |

A missing sort value is null in the bound, as in the index.

**Proofs** (`crates/mongodb/tests/keyset_bounds.rs`, MongoDB 8.0.20, macOS arm64, `--features test-hooks`). The same grid reads with and without bounds. Each order is walked with Next from First and with Previous from Last. Next, Previous, Refresh and Go to `_id` are read from every document as the boundary, Last once, all with pages of 7. The two reads must agree exactly, and the walks must agree with the server's own `sort` with the simple collation. Each case runs on `{v: 1, _id: 1}` and on `{v: -1, _id: -1}`, in both sort directions:

- **Every BSON type:** 177 documents. The sort field holds null, missing, `undefined`, MinKey and MaxKey, NaN and infinities, -0.0 and 0.0, and equal Int32, Int64, Double and Decimal128 values, with ties among them. Among the numbers are 2^53 and 2^53+1, which a Double cannot tell apart. It also holds strings with a NUL or an accent, symbols, booleans, dates, ObjectIds, embedded documents, binary of two subtypes, regex, JavaScript with and without scope, and timestamps. The `_id`s are of several types. 708 boundary pages per direction and index, with no difference.
- **Seeded random data:** 600 documents, half from that list and half small random numbers of three types and strings. 2,400 boundary pages per direction and index, with no difference.
- **Explain**, 20,000 documents with ties of two. A page at the middle reads the hinted index from the boundary in both directions and on both indexes, for Next, Previous, Refresh and Go to `_id`. It examines 8–9 keys for 8 documents (the page and the one that shows there is more). The same Next without bounds examines 10,008–10,009.

**Finding in main's read, fixed on the branch.** The keyset read the sort field through `$ifNull`, which turns a stored `undefined` into null. MongoDB's sort and its indexes order `undefined` below null instead. On main, a boundary on an `undefined` document therefore made Next return to the same document, and walks skipped or repeated documents. The keyset now reads only a missing field as null. The every-type proof failed on main's read and passes with the fix.

`big_mongo_sort_deep` on the 10,000,000-document `numeric_key`, sorted by `label`, with `{label: 1, _id: 1}` (MongoDB 8.0.20, release build, same machine). Built with `test-hooks`, each order is also read without bounds on the same data. Three runs; the keys and documents examined are from the first run with an emptied profile, the times the range over all three.

| Step | Bounded | Keys and documents | Without bounds | Keys and documents |
|---|---:|---|---:|---|
| Ascending: first page | 5–17 ms | 26 | 2–8 ms | 26 |
| Ascending: Go to `_id` at 5,000,000 | 3–6 ms | 27, in 2 finds | 7.2–7.3 s | 5,000,027, in 2 finds |
| Ascending: Next after it | 1–3 ms | 27 | 5.4–5.9 s | 5,000,051 |
| Ascending: Previous before it | 1–3 ms | 26 | 5.8–6.5 s | 5,000,026 |
| Ascending: Last | 1–4 ms | 26 | 1–2 ms | 26 |
| Ascending: Previous from the end | 1–5 ms | 26 | 1–4 ms | 51 |
| Descending: first page | 2–4 ms | 26 | 1–2 ms | 26 |
| Descending: Go to `_id` at 5,000,000 | 1–3 ms | 27, in 2 finds | 5.4–6.9 s | 5,000,026, in 2 finds |
| Descending: Next after it | 1–2 ms | 26 | 5.0–6.2 s | 5,000,050 |
| Descending: Previous before it | 1–2 ms | 27 | 5.7–6.3 s | 5,000,027 |
| Descending: Last | 1 ms | 26 | 1–3 ms | 26 |
| Descending: Previous from the end | 1 ms | 27 | 1–4 ms | 51 |

- **Not shown:**
  - MongoDB 7.0 or any other version: no 7.0 image is on this machine.
  - A sharded cluster: through `mongos` no index qualifies, so the read is unchanged, but that was not run.
  - Time-series, clustered and capped collections.
  - An array written into the sort field after the check. As before, that is caught only on a page boundary, and the bounded read was not compared with today's read there.

## DuckDB analytics on disk (stage 2)

The analytics workspace is a DuckDB file in a private folder under the state folder. Run with `python3 scripts/fixtures/big/duckdb.py analytics`, which runs `tests::big_fixture::big_analytics_measure` in a release build with the values the desktop sets at startup: memory limit an eighth of the machine (4 GiB here, the ceiling), threads half the cores (6), disk budget 64 GiB. Same machine and DuckDB 1.4.2 as above. The sources are the fixture's `numeric_key` table and its Parquet file, 10,000,000 rows each.

| Step | Time | Peak memory so far | Result |
|---|---:|---:|---|
| Estimate · DuckDB table | 6 ms | 31 MiB | 10,000,000 rows, about 287 MB |
| Estimate · Parquet file | 4 ms | 32 MiB | 10,000,000 rows, about 454 MB |
| Copy · DuckDB table `numeric_key` | 4,407 ms | 214 MiB | 10,000,000 rows, 84 MB stored |
| Copy · Parquet file | 4,831 ms | 325 MiB | 10,000,000 rows, 105 MB stored |
| Join `id = id`, sum `id` by `note` | 278 ms | 772 MiB | 10,000,000 matched, first 1,000 shown, 998 groups |
| Cancel a Parquet copy after 1 s | stopped 21 ms after the request | 779 MiB | 2,211,840 rows appended, then `DUCKDB_ERROR_INTERRUPT`; folder 12 MiB after the rollback |

- The workspace folder held 180 MiB after both copies and the same after the join, which did not spill.
- These figures are from the run after the stage 2 review fixes (`9dd89337`, 19 Dec 2026). The copy measures the folder before every 2,048-row chunk and hands each chunk to the table at once: both copies took about 16% longer than the first run before those fixes (3,792 and 4,113 ms), with the same stored sizes.
- A trial that wrote row groups of one chunk, so that the file grew a chunk at a time, made the copies 11.0 and 11.1 s and their stored sizes 292 and 330 MB, so it was dropped; the copy holds back DuckDB's spilled bytes instead.
- After both workspaces were dropped, no workspace folder was left (`workspace folders left: 0`).
- The estimates are upper bounds: the Parquet estimate is the uncompressed column size, and the table estimate is its share of its database file's used blocks, which include the primary-key index. Both copies took less than a third of their estimate.
- The first run asked to sum the Parquet file's `amount`, which is a DOUBLE in that file. The join refused it as not an exact measure, as designed, so the run used `id`.

Folder removal after a crash is covered by `on_disk_workspace_stays_in_its_budget_and_leaves_nothing_behind` and `configured_sources_spill_within_their_budget_and_remove_the_folder`: a folder whose `owner.lock` is free is removed at the next start, also one with this process's id; a folder in use is kept; a folder without a lock file is removed only on Unix when its process has ended. These ran on macOS only; the crate was type-checked for `x86_64-pc-windows-msvc`. The disk budget is covered by the same test with a 24 MiB budget, by `wide_rows_stop_within_the_budget` (rows of 2 KiB and 8 KiB against 160 MiB, folder sampled every 2 ms), by `a_join_that_spills_keeps_to_the_space_left` and by `a_failed_checkpoint_keeps_the_committed_copy`. The desktop entry point was exercised with the small fixtures through `exported_parquet_and_base_table_join_exactly_then_reopen_without_grants` (on-disk workspace, rows, stored bytes and storage in the snapshot) and the `analytics` browser suite.
