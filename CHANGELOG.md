# Changelog

## Unreleased

PostgreSQL Data tabs can export whole tables and active filters to CSV, JSON and Parquet. Exports run in separate read-only sessions. The desktop records progress and supports cancellation, confirmed local file replacement and restart recovery. [Desktop guide](apps/desktop/README.md#export-a-table)

The Cobalt desktop workbench can save PostgreSQL profiles locally, test and open verified TLS connections directly or through a pinned SSH bastion, and browse live schema objects. The native credential prompt supports device storage and session-only credentials. The CLI can test a connection and list schema objects. Rust provides bounded result pages, private spill files, and redacted local activity history. Contributors can reproduce the database and package checks with the supplied fixtures. [Verification record](docs/verification/m0.md) · [Implementation plan](docs/implementation-plan.md)
