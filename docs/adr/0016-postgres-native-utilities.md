# ADR-016 · PostgreSQL native utilities

**Status** Adopted for desktop PostgreSQL backup and restore revision 1. The PostgreSQL adapter owns archive handling. The desktop host owns credential access, target approval and recovery receipts.

Use an installed pair of matching-major PostgreSQL tools. The Rust adapter invokes the resolved executables directly with fixed options. A user can restore the resulting custom archive with compatible stock PostgreSQL tools. The backup captures a verification manifest and passes the same exported source snapshot to `pg_dump`. Private process resources supply authentication to the child. [Utility adapter](../../crates/postgres/src/backup/utility.rs)

During restore, `pg_restore` decodes the checked bytes. The authenticated Rust writer applies the admitted SQL to the reviewed empty database in one transaction. Giving the decoder its own writable connection would place its COMMIT outside the desktop's journaled decision. Here, the app records when it may send COMMIT and can identify a writer still active after an interruption. It retains missing acknowledgements through later readback. [Transaction handling](../../crates/postgres/src/backup.rs) · [Desktop journal](../../apps/desktop/src-tauri/src/backup_commands/store.rs)

The guarded decoder bounds archive size, admitted SQL and supported utility output. The app checks these constraints before publishing an archive. Verification separately reports covered definitions, row counts, sampled keys, differing values and unchecked categories. The native and installed fixtures exercise archive portability and recovery after an interrupted commit. [Scope and verification](../verification/postgres-backup-restore.md)
