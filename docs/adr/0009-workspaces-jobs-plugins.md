# ADR-009, ADR-013 and ADR-014 · Portable workspaces and device-local execution

Portable workspaces contain versioned definitions in ordinary files. The desktop inspects the listed files from an open directory handle and hashes their paths and bytes. A device-local SQLite overlay records trust, maps references to saved profile revisions and invalidates the approval when reviewed inputs change. The CLI can independently execute a one-shot job using an explicit environment mapping and a reviewed workspace fingerprint.

A schedule runs inside the desktop process. One durable occurrence belongs to one activation, job and local time slot. The scheduler skips missed or overlapping occurrences, retains step outcomes across restart and binds each output to the reviewed private destination. Recovery inspects artifacts before reporting whether a run completed. PostgreSQL backup verification uses the installed pg_restore to read the archive table of contents.

A reviewed formatter package runs as a separate native executable. The host verifies the package fingerprint and optional signer, records the device's trust decision, negotiates the bounded protocol and passes the reviewed page. Native executables have the operating-system privileges of the user. Process separation contains a formatter crash and limits the host protocol. The host retains control of atomic publication to the selected output path.

[Workspace parser](../../crates/workspace/src/lib.rs) · [Scheduler](../../apps/desktop/src-tauri/src/schedules.rs) · [Plugin SDK](../plugin-development/README.md)
