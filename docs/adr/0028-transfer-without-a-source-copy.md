# ADR-028 · Transfers without a local copy of the source

Status: proposed. Only the review-time warning described under "Until then" is built. The design below is not implemented.

## Context

A relational transfer (copy, batch copy or migration) runs in two stages today ([worker](../../apps/desktop/src-tauri/src/data_movement/worker.rs)).

1. **Snapshot.** Every selected source table is read in full and saved to a private spool file as JSON lines. While it is read, the worker:
   - for a batch copy, applies the reviewed mapping to every row. A single-table copy, a migration and a batch's created tables apply it later, page by page as they write;
   - checks that match keys are unique, using a temporary index of key hashes;
   - hashes every row into a SHA-256 manifest.

   All tables share one budget of 2 GiB (`SNAPSHOT_LIMIT`). The batch review accepts at most 64 tables (`MOVEMENT_MAX_TABLES`).
2. **Write.** Rows are read back from the spool and written in batches of at most 256 rows (`PAGE_ROWS`). Every batch is read back from the destination by key and compared, and the per-row outcome is recorded in the transfer journal.

This gives four guarantees, and any replacement must keep each of them at least as strong:

- **G1.** Every source row is read before the first destination write. The mapping checks are also complete before the first write only for batch copies. A single-table copy, a migration and a batch's created tables apply the mapping page by page while writing. A value that the mapping refuses on a later page, such as a NULL for a non-null destination field or a number outside the destination type's range, stops the transfer after the earlier pages were committed and verified.
- **G2.** The manifest identifies exactly which source rows were transferred. Only a batch copy that has not started creating a destination table can resume; a single-table copy, a migration and a batch that began creating a table cannot. A resume continues only when the source still hashes to the saved manifest.
- **G3.** Every written row is verified at the destination. A resume of such a batch first re-verifies the rows the journal says were written.
- **G4.** Duplicate match keys stop the transfer before it writes.

The cost is local disk. The spool holds every source row, encoded as JSON, which is several times the size of the table on the server. A transfer fails only after it has read the source up to the 2 GiB budget, and a resume reads and spools the whole source again. Tables of a few million rows already reach the budget.

## Decision

1. **One consistent source snapshot for the whole transfer.**
   - The source adapter opens one read-only transaction whose snapshot covers every selected table:
     - PostgreSQL: `REPEATABLE READ`.
     - MySQL and MariaDB: `START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY`.
     - SQLite: a read transaction on the pinned file.
     - SQL Server: `SNAPSHOT` isolation where the database allows it.
     - DuckDB: its transaction.
   - An engine or account that cannot open such a snapshot keeps today's design for that transfer, and the review says so.
2. **Two passes over the snapshot instead of a copy.**
   - **Check pass.** Streams each table in key order. It applies the same checks as today: mapping, representability, match-key uniqueness through the key-hash index, and row and byte limits. It applies the reviewed mapping to every row on every path: single-table copies, batch copies, migrations, created tables, and the spool of tables without a key (decision 4). It computes the manifest, and also a hash for every range of at most 256 consecutive keys. Only the range hashes, the last key of each range and the key-hash index are stored locally. Nothing is written to the destination during this pass, so G1 holds, and with the mapping checks included on every path, which is stronger than today.
   - **Write pass.** Streams the table again in the same snapshot, from the start of the first unfinished range. It hashes each range again before writing it, and writes the range only when the hash matches the check pass. The transfer stops at the first mismatch, so a range is written only when its rows are exactly the rows that were checked. Each written batch is verified as today (G3).
   - The journal records the last finished key and its range hash. It no longer needs a row-by-row copy of the source.
3. **Resume from the last finished key range.** A resume opens a new snapshot and runs the check pass again. If the manifest differs, it stops as today (G2). Otherwise it re-verifies every finished range at the destination by key (G3), then continues the write pass after the last finished key. Pages are already bounded by `PAGE_ROWS`, so ranges map onto today's journal pages.
4. **Tables without a key** have no order that both passes can reproduce on every engine. Such a table, a view, or a table whose engine cannot read in key order inside the snapshot keeps today's spool for that table only. Its rows still go through the check pass, mapping included, before the first write of the transfer.
5. **A budget tied to free disk space.**
   - The local need is now the key-hash index, the range hashes and the spools of tables without a key. Review estimates it from the source's statistics and compares it with the free space of the application data volume, minus a fixed reserve.
   - The worker reserves space as it goes and stops cleanly when the reservation fails, as the spool does today.
   - The table cap becomes a bound on the size of the review and the journal, not a fixed count.

## Alternatives and consequences

- **Single pass, writing as rows arrive.** This gives up G1 on every path. A source or mapping error part-way through would leave a partial destination without a checked manifest.
- **Keeping the spool and raising its budget.** This keeps every guarantee but still needs a full local copy, and a resume still reads the whole source twice over.
- **Server-side checksums only**, such as `CHECKSUM TABLE` or `pg_checksums`. They differ by engine and do not cover the mapped values that are written.

Consequences:

- The source is read twice. A long transfer holds one snapshot open: MySQL keeps undo history and PostgreSQL holds back vacuum for that time. The review must say both.
- A source that changes between the two passes cannot affect a write, because both passes read the same snapshot.
- A resume reads the source once more for its check pass. It no longer re-spools it.

## Until then

The review estimates the snapshot from the source's own statistics, without reading the source. Every row of the spool takes at least `{"values":[` and `]}`, and every value at least `{"kind":"null"}` and a comma, which is 12 + 16 × values bytes. When the estimated rows need more than the 2 GiB budget even at that minimum, the review shows a warning that names each table and its estimate. The warning says that the transfer will probably stop at the budget before it writes anything (on a resumed batch, before it writes anything more), and that statistics can be out of date.

The estimate only warns, and the transfer can still be started. Statistics can be wrong in either direction. InnoDB's `TABLE_ROWS` was 15% high on a 50-million-row table, and after a large `DELETE` it can stay far too high until the table is analysed again, which an account with only `SELECT` cannot do. The exact refusal is the snapshot's own stop at the budget, before any write in that run.

- MySQL and MariaDB report `information_schema.TABLES.TABLE_ROWS` for base tables. The warning says that `ANALYZE TABLE` refreshes them where the account may run it.
- A table without an estimate is named in the review. This covers a table without statistics, a read stopped by the server's own 3 second limit, and a read that does not finish in 5 seconds.
- A failure within 5 seconds fails the review; a read that does not finish in 5 seconds gives no estimate. The reads run one table after another, so a batch of 64 tables on a slow catalog can spend up to about 5 minutes in review.
- A single-table copy keeps every source column in its snapshot, so its bound counts every source column, not only the mapped ones.
- The other engines report no estimate yet. Their reviews say nothing about the snapshot, and their transfers can still stop at the budget after reading the source.

## Verification

For the review-time warning:
- Host tests run the single-table review and the table-batch review against a fake source that fails if any row is read. They use estimates on both sides of the warning point, a source without statistics, a statistics read that never answers, and one that fails. A warned review still gives a plan that can start.
- The MySQL and MariaDB estimate is the same `information_schema` read that Table Data shows as its approximate total. It was measured on 50- and 10-million-row tables ([measurements](../verification/large-data/big-mysql.md)).
- The transfer review itself was not run against a live server.

The redesign has no verification yet. Before it is adopted, each engine needs:
- a fixture test that a source change between resume attempts stops the transfer;
- a test that an interrupted write resumes from the last finished range without rewriting earlier ranges;
- a measurement that local disk use stays within the key-hash index on tables of at least 10 million rows.
