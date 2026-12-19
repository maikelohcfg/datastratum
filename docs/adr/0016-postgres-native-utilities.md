# ADR-016 · PostgreSQL native utilities

**Status** Adopted for desktop PostgreSQL backup and restore revision 1. Revision 2, which streams the archive, is proposed and needs review by someone other than its author. The PostgreSQL adapter owns archive handling. The desktop host owns credential access, target approval and recovery receipts.

Use an installed pair of matching-major PostgreSQL tools. The Rust adapter invokes the resolved executables directly with fixed options. A user can restore the resulting custom archive with compatible stock PostgreSQL tools. The backup captures a verification manifest and passes the same exported source snapshot to `pg_dump`. Private process resources supply authentication to the child. [Utility adapter](../../crates/postgres/src/backup/utility.rs)

During restore, `pg_restore` decodes the checked bytes. The authenticated Rust writer applies the admitted SQL to the reviewed empty database in one transaction. Giving the decoder its own writable connection would place its COMMIT outside the desktop's journaled decision. Here, the app records when it may send COMMIT and can identify a writer still active after an interruption. It retains missing acknowledgements through later readback. [Transaction handling](../../crates/postgres/src/backup.rs) · [Desktop journal](../../apps/desktop/src-tauri/src/backup_commands/store.rs)

The guarded decoder bounds archive size, admitted SQL and supported utility output. The app checks these constraints before publishing an archive. Verification separately reports covered definitions, row counts, sampled keys, differing values and unchecked categories. The native and installed fixtures exercise archive portability and recovery after an interrupted commit.

## Revision 2: a streamed archive

Revision 1 holds the whole decoded SQL in memory, so it limits archives to 1 GiB and decoded SQL to 64 MiB, and it stops `pg_dump` and `pg_restore` after 15 minutes and the restore transaction after 5 minutes. A database of a few hundred thousand rows reaches these limits. Revision 2 removes them without changing what may be applied.

**Table data as COPY blocks.** `pg_dump` writes table data in its default COPY format instead of `INSERT` statements of 100 rows. The decoded output then holds `COPY table (columns) FROM stdin;` followed by data lines and a `\.` line.

**Checked one statement at a time.** The decoded output is read as a stream. The `\restrict` line with the per-run key must come first, after comments and blank lines only. Then the reader collects one statement up to its terminating semicolon outside quotes, comments and dollar quotes. Each statement is lexed on its own with the same lexer as before, and admitted only when:

- it has no lexer error
- it has exactly one semicolon, at its end
- it contains no client command (no token starting with a backslash)
- its first word is one of `SET`, `SELECT`, `CREATE`, `ALTER`, `INSERT`, `COMMENT` or `SECURITY`, or it has exactly the form `COPY name [(columns)] FROM stdin;`

The last form is new. It admits only a COPY from the client, into a named table with optional plain column names, with no options. That makes it equivalent to an `INSERT` into the same columns. COPY to or from a file or a program, and every COPY option, are refused. A COPY statement is followed by its data, which is passed to PostgreSQL as data through the COPY protocol and never parsed as SQL. The data ends at the first line that is exactly `\.`. A data line that holds `\.` or a backslash before its newline is refused: PostgreSQL would end the data there or join two lines, and `pg_dump` never writes either. After the `\unrestrict` line with the same key, only comments and blank lines may follow. The same check runs on the archive after `pg_dump` and before it is published.

**One statement is one command for PostgreSQL too.** Revision 1 sent the whole decoded SQL in one query, so no statement in it could change how PostgreSQL read the rest. Applied one at a time, a statement could: `standard_conforming_strings` decides whether a backslash escapes a quote, and `client_encoding` decides which bytes belong to one character. Two rules keep the check and the server in agreement:

- Every admitted statement is sent through the extended query protocol, as one unnamed prepared statement without parameters. PostgreSQL refuses a statement that it parses as more than one command, whatever the session's settings are. COPY statements already go this way.
- Admission refuses a statement that sets `standard_conforming_strings` to anything but `on`, or `client_encoding` (or `NAMES`) to anything but `UTF8`, by `SET` or through `set_config`, and any `set_config` call whose setting name is not a literal. DataStratum runs `pg_dump` with `standard_conforming_strings=on` and the UTF8 client encoding, so its own archives always carry exactly these values. `pg_dump` writes `SET standard_conforming_strings = off` when the source session has it off, so an archive made by an earlier DataStratum from such a server cannot be restored.

**Memory.** One statement is held at a time, up to 64 MiB and 1,000,000 tokens, counted before it is lexed. A quoted string or a dollar-quoted body counts as one token. COPY data is never held: it is passed on in pieces of at most 64 KiB. Memory therefore does not grow with the archive. A single statement over 64 MiB, such as a function body, is refused.

**Restore in two passes.** The restore first copies the archive into an unlinked private file and checks its fingerprint, as before. It then decodes that copy and checks every statement and the end marker without applying anything. Only when the whole archive passes does it decode the copy a second time and apply it, statement by statement, inside the same single transaction, checking each statement again. A statement that fails the second check rolls the transaction back. So nothing reaches the database from an archive that fails the check, as in revision 1. The transaction, the advisory lock, the empty-target admission, the manifest comparison, the journaled COMMIT decision and the handling of a lost acknowledgement are unchanged.

**No fixed size or time.** Revision 2 has no limit on archive size, decoded size or duration. Instead:

- The operator can stop a backup or restore at any time. Stop sends PostgreSQL a cancel request for the running statement, such as an index build, and then closes the session, so the statement does not keep its locks. A stopped restore rolls back.
- Progress reports the bytes read from the archive or written by `pg_dump`, and the statements applied. While PostgreSQL runs one statement for more than a few seconds, progress says which statement and for how long.
- The verification manifest is read without a statement time limit, before `pg_dump` and again at the end of a restore, because it counts whole tables. Only **Verify restored database**, a separate read afterwards, keeps its limit of 60 seconds per statement.
- When the utility sends no data for 2 minutes, progress says so. The work continues until it finishes or the operator stops it.
- A scheduled backup or a backup from the command line has nobody to choose Stop. It fails when `pg_dump` sends no data for 30 minutes. This is a rule about data that has stopped flowing, not a limit on how long a backup may take.
- Before a backup and while `pg_dump` writes, the folder of the archive must keep 1 GiB free, or the backup stops and removes its partial file. Before a restore copies the archive, the private temporary folder must have room for the archive and 1 GiB more.
- `pg_dump` runs without a statement time limit, because one table's COPY is one statement.

**Alternatives considered.** Applying while decoding in a single pass would halve the decoding work. It would also run the first statements of an archive whose later part fails the check, inside the transaction that is then rolled back. Two passes keep revision 1's rule that nothing runs before the whole archive is checked. Giving `pg_restore` its own connection would apply data fastest. It was rejected in revision 1 because its COMMIT would sit outside the journaled decision, and that reason still holds.

**Verification limits.** The verification manifest keeps its bounds (256 tables, 16,000 entries, 4 MiB) in revision 2, because it is stored in the private receipt. Before a backup starts, exact catalog counts show whether the manifest would exceed a limit, and the backup is refused with the reason. The planner's statistics only warn about sampled values, because they can be stale. The exact manifest is read before `pg_dump` starts.
