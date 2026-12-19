# Driver development

This guide explains how database engines are implemented in DataStratum today, and how to extend an existing engine or add a new one. It describes the code as it is in the technical preview. A shared, capability-based driver SDK is planned but does not exist yet; the [architecture overview](architecture.md#structure-notes) explains how engines are organized instead.

## How engines are structured today

There is **no shared driver trait**. Each engine family has its own crate with an API shaped by that engine's protocol and semantics. The desktop host, the CLI and the shared application services call these APIs directly.

| Crate | Engines | Native client | Typical entry points |
|---|---|---|---|
| `crates/postgres` | PostgreSQL | tokio-postgres | `Session::connect`, `Session::connect_ssh`, `Session::operation()`, `Operation::run`, `cancellation()` |
| `crates/mysql` | MySQL and MariaDB | MySQL protocol client | `MysqlConnection::connect`, `connect_for_editor`, `into_editor()`, `MysqlEditor::execute`, `cancel_handle()` |
| `crates/sqlite` | SQLite | Native SQLite library | File-bound sessions, catalog, editor and table modules |
| `crates/sqlserver` | SQL Server | Tiberius (TDS) | `Connect`, `Session::connect`, `Session::execute(sql, Limits, cancel)` |
| `crates/mongodb` | MongoDB | MongoDB Rust driver | Collection and document cursors, `edit::GuardedDatabase`, `aggregation`, `inspector` |
| `crates/keyvalue` | Redis and Valkey | Own RESP implementation | `KeyConnection::from_profile`, `scan`, `inspect`, `fresh_for_verification` |
| `crates/duckdb` with `crates/duckdb-native-sys` | DuckDB | DuckDB C API through a pinned native library | File-scoped previews, read-only SQL, analytics |

The shared pieces are the wire contracts in `crates/core` (values, columns, pages, operation states, profile and request types), the use-case layer in `crates/application` (currently built around PostgreSQL, with MongoDB behind a feature), bounded result storage in `crates/results`, saved profiles in `crates/profiles`, and credentials in `crates/credentials`.

The SQL Server crate is the most self-contained example of the pattern and a good model for a new engine. Its parts are:

- `crates/sqlserver/src/lib.rs`: connection settings (`Connect`, which zeroizes the password on drop), the `Session`, the native `Error` and its `Kind`, and the observed `Identity` and `Transaction` state.
- `src/read.rs`: bounded result collection (`Limits`, `ResultSet`, `Batch`).
- `src/types.rs`: mapping native column types and values to core `Column` and `Value`.
- `src/catalog.rs`: metadata pages.
- `src/script.rs` and `src/format.rs`: batch splitting and formatting.
- `examples/bindings.rs`: generates `packages/contracts/src/sqlserver.ts`.
- `tests/conformance.rs` and `tests/fixture.py`: live conformance against a disposable server.
- `README.md`: what the driver guarantees, its limits, and how to run its fixture.
- Desktop wiring in `apps/desktop/src-tauri/src/sqlserver.rs`, a frontend adapter in `apps/desktop/src/sqlserver-native.ts`, and CLI commands in `apps/cli/src/sqlserver.rs`.

## Wiring an engine into the desktop and CLI

The desktop host holds engine state in Tauri-managed structures and exposes narrow commands. For SQL Server, `SqlServer` in `apps/desktop/src-tauri/src/sqlserver.rs` holds a map of editors keyed by session ID, each owning one `Session` behind an async mutex, the cancellation sender of its running request, the last request sequence, and a permit from a semaphore that caps concurrent sessions. It is registered with `app.manage(...)` in `main.rs`, and its commands (`sqlserver_open`, `sqlserver_execute`, `sqlserver_cancel`, `sqlserver_close` and others) are listed in the `generate_handler!` call there.

The frontend calls these commands through a thin typed module such as `apps/desktop/src/sqlserver-native.ts`, which uses the generated contract types. Do not hand-write TypeScript types for data that comes from Rust.

Engines that use launcher-supplied settings are selected with `--connect-env --engine <name>` (`LauncherEngine` in `main.rs`). Engines with saved profiles go through `crates/profiles` and the native credential prompt instead. The CLI uses the engine crate directly, with its own commands in `apps/cli/src`.

## Requirements for every engine

### Detect the engine and report what it supports

Identify the server from what it reports, not from what the user configured, and refuse a mismatch:

- `crates/mysql` runs `SELECT VERSION(), @@version_comment, DATABASE()`. `classify()` requires the version shape and the version comment to agree on MySQL or MariaDB, and `validate()` compares the result with the configured family. Mismatched, unknown or conflicting signals are explicit errors.
- `crates/keyvalue` reads `server_name`, `redis_version`, `valkey_version` and `run_id` from `INFO` to tell Redis from Valkey, and returns `Error::EngineMismatch` when the server is not the expected engine.

Report unsupported features and missing privileges explicitly, never as an empty success. Today this is done per engine: `KeyErrorKind::Denied` for Redis `NOPERM`, `MongoErrorKind::PermissionDenied` for MongoDB codes 13 and 18, `Failure::AccessDenied` and `MysqlCatalogErrorKind::Denied` for MySQL, `UpdatePermission { Allowed, Denied, Unknown }` for MongoDB edits, and `Kind::UnsupportedType` and `Kind::MoneyProjectionRequired` for SQL Server columns it cannot decode losslessly. `crates/core/src/execution.rs` defines a generic `CapabilityStatus` (`Supported`, `Unsupported`, `PermissionDenied`, `ConfigurationRequired`), which is exported to TypeScript but not yet used by any engine; a new shared capability model should be proposed through an ADR.

### Preserve values losslessly

Results cross into the WebView as core `Column { name, native_type }` and `Value` (`crates/core/src/result.rs`). `Value` is a tagged enum: `Null`, `Bool`, `Int64`, `UInt64`, `Decimal`, `Float`, `Text`, `Bytes`, `Temporal`, `Uuid`, `Json`, `NativeText` and `NativeBinary`. Integers, decimals, floats and temporal values are carried as **strings** so that JavaScript never rounds them; a unit test rejects a numeric `int64`.

- Keep the engine's own type name in `native_type`, including precision and scale (`decimal(19,4)`, `datetime(6)`).
- Map each native type to the most specific `Value` variant without changing its meaning: no timezone normalization, no float conversion of decimals, no re-encoding of text.
- If there is no lossless codec, return `NativeText` or `NativeBinary` with the original representation, or an explicit error. PostgreSQL returns `NativeBinary` for types without a codec. SQL Server refuses raw `money`, UDT and `sql_variant` columns because its decoder would lose precision.
- Document-shaped data keeps its own representation: MongoDB results carry the original BSON bytes alongside canonical Extended JSON (`Document`), and Redis/Valkey keys carry exact bytes with an explicit expiry state (`KeyExpiry`).

See `crates/postgres/src/value.rs`, `crates/sqlserver/src/types.rs` and `crates/mysql/src/editor/values.rs` for complete mappings, and [ADR-004](adr/0004-native-results.md) for the reasoning.

### Keep native errors

Each engine defines its own error type that keeps the server's code and context, for example:

- PostgreSQL `Error::Database { sqlstate, severity, message, position }`, where `Debug` and `Display` omit the message so it does not leak into logs.
- SQL Server `Error` with `kind`, `number`, `state`, `severity`, `line`, transaction state, `connection_retired`, `may_have_effects` and `completed_batches`.
- MySQL `Error { kind, code, sqlstate }`, MongoDB `Error::Server(code)`, and Redis/Valkey `Error::Server { command, code }`.

Do not collapse native codes into generic strings, and do not include SQL, bound values or credentials in error text. Map errors to the core `OperationState` where the outcome matters. PostgreSQL's `operation_state()` maps SQLSTATE 57014 to `Cancelled`, and connection-class failures that may have hidden a commit to `OutcomeUnknown`.

### Own sessions explicitly

Bind every operation to a specific connection, revision and session. `OperationContext` in `crates/core/src/execution.rs` carries `operation_id`, `connection_id`, `connection_revision` and `session_id`. Before using a session, hosts check the saved profile's revision through `Profiles::check_revision`, so a profile changed elsewhere closes the session instead of silently retargeting it.

- One editor tab owns one native connection, its transaction and its cancellation handle. Do not share an interactive session between tabs, and never pool a session that is mid-stream or inside a transaction.
- Cap concurrent sessions. PostgreSQL editors are limited to 20 per workbench and SQL Server tabs to 8.
- Re-observe server state after each run. SQL Server reads SPID, database, login, `@@TRANCOUNT` and `XACT_STATE()` and returns `TargetChanged` if the identity moved.
- Refuse duplicate delivery. SQL Server tracks a per-tab request sequence so a re-sent request never runs twice.
- Refuse to close a session with an open transaction unless the caller explicitly discards it.
- Never reconnect and replay. A lost connection ends the session.

### Cancel truthfully

Cancellation must reach the server through the engine's out-of-band mechanism, and the result must say what actually happened. Dropping a future does not stop a server query.

| Engine | Mechanism |
|---|---|
| PostgreSQL | `CancelToken` over an independent connection; `CancelDispatch` records whether the request was prevented, sent, already sent, inactive or raced completion. A race retires the session, also after a stop at the display limit (`Cancellation::request_stop`) and on SSH routes: the client cannot know when a pooler or proxy delivers the interrupt, which could cancel the next statement. A 57014 that answers the request proves the interrupt was consumed, and the session is kept. |
| SQL Server | TDS ATTENTION on request or at the operator's time limit, then a two-second wait for acknowledgement; otherwise `OutcomeUnknown` and the connection is retired. |
| MySQL and MariaDB | `KILL QUERY <thread>` on a control connection; an unconfirmed kill reports `StateUnavailable` and retires the socket. |
| SQLite | `sqlite3_interrupt` through the interrupt handle. |
| DuckDB | `duckdb_interrupt`. |
| MongoDB | Server-side `maxTimeMS` and client read deadlines; aggregation cancellation; dropped cursors are closed. |

The core `OperationState` moves to `Cancelling` on request and stays there until the driver reports `Cancelled`, `Completed`, `Failed` or `OutcomeUnknown`.

### Report uncertain writes and verify before retrying

If a write was sent and the acknowledgement was lost, the outcome is unknown. Say so, and never retry automatically. Provide a way to check the outcome on a **fresh** connection:

- Redis/Valkey string edits return `StringEditOutcome { Applied, Conflict, Rejected, Unconfirmed }`; `fresh_for_verification(run_id)` opens a new socket and requires the same server `run_id`.
- MongoDB edits return `EditOutcome::Unknown { code }`, verified with a fresh read of the field. MongoDB clients disable driver-level `retry_reads` and `retry_writes`.
- PostgreSQL migrations, transfers and staged edits verify the result through a separate session.

### Bound everything

Every read must stop at a row limit and a byte limit, and mark the result as truncated or partial when it stops early. Existing limits include:

| Area | Limits |
|---|---|
| PostgreSQL pages (`PageLimits`) | 500 rows and 1 MiB by default; at most 4,096 rows and 8 MiB |
| Result store (`crates/results` `Limits`) | 4,096 rows and 8 MiB per page; 128 MiB memory per result, 512 MiB in total; 2 GB of private spill files |
| SQL Server compact results (`Limits`) | 100 rows and 512 KiB by default, at most 1,000 rows and 2 MiB; 16 MiB response budget; 32 batches, 16 result sets, 256 columns |
| SQLite, DuckDB and SQL Server editor capture | Up to 2 million rows and 256 MiB of capture storage per result; 1 GiB shared; up to 1,000 rows and 2 MiB per displayed page |
| MySQL and MariaDB editor capture | Up to 2 million rows and 128 MiB per batch; 512 MiB shared; up to 1,000 rows and 512 KiB per displayed page; up to 256 KiB per cell subject to the page budget |
| MongoDB | 100 documents and 1 MiB per page, 256 KiB per document, 8 KiB filters |
| Redis/Valkey | 4 KiB keys and values shown, 256 entries and 128 KiB per scan batch, 8-second I/O deadline |

Bound cell sizes as well as totals, drain or discard excess rows on the wire rather than buffering them, and put a deadline on network I/O.

### Handle credentials and transport safely

Accept the password in memory from the host and zeroize it when done; never read secrets from command-line arguments or log them. Verify TLS certificates and hostnames by default, and accept an additional private CA only as an explicit option. A saved network profile can explicitly select plain text. Test, Connect, cancellation and additional sessions must use the selected transport. A TLS failure ends the connection attempt. When the profile selects passwordless access, skip credential resolution and use the authentication supported by that engine. SSH tunnels are owned by the desktop host (`apps/desktop/src-tauri/src/tunnel`) and verify pinned host keys.

## Tests and fixtures

Database behavior is tested against real, disposable servers, never only mocks.

- **Fixtures.** `compose.yaml` defines version-pinned services bound to loopback, managed by `scripts/fixtures/manage.py` (`init`, `up --profile ...`, `seed`, `verify`, `exec`, `files`, `down`, `reset`). `exec` runs a command with the generated credentials for a target and role in its environment. Generated state lives in the ignored `fixtures/.local/`. See the [fixture guide](../fixtures/README.md).
- **Ignored live tests.** Live tests are marked `#[ignore = "requires ..."]` so `cargo test` stays offline, and run with `-- --ignored`. A crate can gate them behind a `fixtures` feature with `required-features`, as `crates/postgres` does for its `fixture` test.
- **Conformance.** There is no shared cross-engine conformance harness yet. Each engine has its own: `crates/sqlserver/tests/conformance.rs` with `tests/fixture.py`, the `crates/engine-probes` binary for MongoDB, Redis and Valkey (`cargo run --locked -p datastratum-engine-probes -- mongo redis valkey`), and the `scripts/check-*` runners for desktop and native checks.
- **What to cover.** Engine identity, catalog visibility, every mapped type at its edge values (precision, scale, wide integers, NaN and infinities, binary, Unicode, temporal precision and offsets, nulls), multiple result sets, transactions and rollback, native errors, cancellation of a running statement, limits and truncation, permission denial with a restricted role, and the uncertain-outcome path where it applies.
- **Versions.** Test each supported major version, and record the exact versions in [engine compatibility](verification/engine-compatibility.md).

## Adding a new engine

1. **Open an issue first.** Describe the engine, the versions you plan to support, the native client library and its license, and the first workflow (usually connect, browse metadata and run a read).
2. **Add a fixture.** Add a version-pinned service to `compose.yaml` under a profile, with loopback-only ports, and extend `scripts/fixtures/manage.py` to initialize, seed and verify it with generated credentials and restricted roles.
3. **Create `crates/<engine>`.** Use the workspace package settings and depend on `datastratum-core`. Implement connection with verified TLS, identity detection, a session type, bounded reads, value mapping, native errors and cancellation as described above. Keep it free of Tauri and UI dependencies.
4. **Export contracts.** Derive `serde::Serialize` and `ts_rs::TS` on types that cross into the WebView. Either add them to `crates/core/examples/bindings.rs`, or give the crate its own `examples/bindings.rs` writing `packages/contracts/src/<engine>.ts`, as SQL Server does, and re-export it from `index.ts`. Add the new `--check` command to `.github/workflows/checks.yml` in the same pull request.
5. **Wire the host.** Add managed state and narrow commands in `apps/desktop/src-tauri/src`, validate ownership and limits in Rust, register the commands in `main.rs`, and add a typed frontend adapter in `apps/desktop/src`. Add CLI commands if the workflow belongs in the CLI.
6. **Test it live.** Add ignored fixture tests and a CI step that runs them, plus browser tests for new workbench flows.
7. **Document it.** Add `crates/<engine>/README.md` describing guarantees, limits and how to run the fixture, a row in `docs/verification/engine-compatibility.md`, user instructions in `docs/guide/` or `apps/cli/README.md`, and an ADR if the engine needs a new shared contract.

Extending an existing engine follows the same steps, starting at the crate: add the behavior, its limits and errors, its fixture tests and its documentation together.

## Contribution checklist

- [ ] The engine is identified from server-reported facts, and a mismatch is an error.
- [ ] Unsupported features and missing privileges return explicit errors, not empty results.
- [ ] Every value keeps its native type name and maps losslessly; wide numbers and decimals cross as strings.
- [ ] Native error codes, SQLSTATEs and positions are preserved, without SQL, values or secrets in messages.
- [ ] Each session belongs to one owner, is bound to a connection ID and revision, and is never reconnected or replayed.
- [ ] Cancellation uses the engine's out-of-band mechanism and reports the real outcome, including `OutcomeUnknown`.
- [ ] Writes with a lost acknowledgement report an uncertain outcome and can be verified on a fresh connection; nothing retries them automatically.
- [ ] Reads are bounded by rows, bytes and cell size, with truncation marked.
- [ ] TLS verifies certificates and hostnames by default. An explicit profile selection enables plain text. Passwords are zeroized.
- [ ] Generated TypeScript contracts are regenerated and their `--check` runs in CI.
- [ ] Live fixture tests cover types, errors, transactions, cancellation, limits and permissions on each supported version.
- [ ] `cargo fmt`, `cargo clippy` with `-D warnings`, `cargo test`, the bindings checks and `pnpm desktop:build` pass, as listed in [CONTRIBUTING.md](../CONTRIBUTING.md#run-the-checks).
- [ ] The crate README, engine compatibility table, user guide and changelog are updated.
