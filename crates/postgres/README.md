# PostgreSQL adapter

The Rust application opens a dedicated `Session` for each editor or job. `Session::connect` requires a verified TLS connection to a named TCP target and supports augmenting the native trust store with a PEM CA certificate. `Session::connect_plain` serves profiles that the operator saved with **Plain text**. The credential vault and application authorization layer supply the connection settings. Keep credentials and the native driver API on the Rust side of IPC.

`Session::relations` lists tables and views visible to the connected role in one schema, using keyset pagination. For interactive execution, take an `Operation`, obtain its cancellation handle, and call `run` with one prepared PostgreSQL statement and bound parameters. The async sink receives column metadata and successive result pages. Awaiting the sink provides backpressure. Completion includes the native command tag, affected rows, number of returned rows and transaction state from PostgreSQL's ReadyForQuery message. PostgreSQL can answer COMMIT or END with ROLLBACK when a transaction has failed. That result raises `TransactionRolledBack`. Transactions and temporary objects belong to the same physical session until closure.

The default page holds at most 500 rows and 1 MiB of compact JSON row data. An operation may choose lower or higher limits up to 4,096 rows and 8 MiB. The adapter checks the complete serialized row array, including string escaping, tags, brackets and delimiters. It also checks PostgreSQL frame lengths on decrypted network input before the native driver can buffer an oversized message. The maximum native frame is 8 MiB. An oversized row or frame surfaces an error and retires the session. Private result persistence, multi-statement script orchestration and large-value handles belong to the consuming workbench services.

Column descriptors retain native PostgreSQL types. Integers and exact decimals cross IPC as tagged strings. JSON preserves the text supplied by the server, including large numbers. Timestamps retain microseconds, local timestamp semantics and the UTC instant for `timestamptz`. The adapter also preserves end-of-day times and PostgreSQL infinities. Types without a display codec, including arrays and extension types, retain the complete native binary value for read-only handling.

The default execution deadline is 120 seconds. `run_with_deadline` accepts a caller-specified duration. A cancellation request wakes a blocked prepare or pre-dispatch consumer. During server execution it opens an independent connection to PostgreSQL. A native SQLSTATE 57014 confirms that PostgreSQL cancelled the statement. A racing completion can still succeed. Dispatched server cancellation retires its physical session because PostgreSQL's cancellation key identifies the backend, and a delayed packet could affect its next statement. An interrupted write or abandoned stream can have an unknown server outcome. Reconnection and verification are explicit caller decisions.

Once PostgreSQL confirms the command, a failure to deliver the final page produces `Error::Delivery`. It carries the confirmed database completion and count of previously acknowledged rows. A late cancellation during that final delivery acts locally, and the application retains the session and its transaction state.

Native database errors carry SQLSTATE, severity, message and an available external statement position. The adapter's error and debug output omits the server message, which may contain data. The I/O task consumes asynchronous NOTICE and NOTIFY messages without logging their payloads. The current result stream emits column descriptions and pages. Configure the host application's logging filter to keep upstream `tokio_postgres` debug and trace targets disabled. The upstream driver's debug messages can contain query text and bound values.

## Approved AI reads

The approved read and estimated plan entry points consume a dedicated session. They compare the observed PostgreSQL identity and privilege summary with the approval inside the native read-only transaction. Elevated accounts use a limited SELECT grammar, including comparisons, arithmetic, COUNT(*), joins, grouping, sorting and LIMIT. Unqualified table names use the connection's native search path. Explicitly qualified names identify an application schema directly.

PostgreSQL resolves expressions with a pg_catalog search path. Each application heap table is verified under an access-share lock and selected with ONLY. The driver refuses inheritance parents because selecting ONLY would omit descendant rows. Tables with row-security policies, generated columns, custom types, custom or expression indexes, or expression statistics are outside this path. Use a dedicated restricted native login for queries that need inheritance, views or a wider SQL vocabulary.

## Fixture checks

After starting and seeding the repository's development PostgreSQL fixture, run these checks from the workspace root.

```sh
cargo test --locked -p datastratum-postgres --features fixtures
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-postgres --features fixtures --test fixture -- --ignored --test-threads=1 --nocapture
cargo test --locked -p datastratum-postgres --features fixtures --test restricted_read -- --ignored
python3 scripts/check-postgres-tls.py
```

The development-only `fixtures` feature provides a plaintext constructor restricted to one literal loopback IP. The TLS check uses the production constructor with an ephemeral server and CA. The scale check validates one million generated rows, bounded output pages and exact sequence values in the Rust adapter. Desktop UI responsiveness is measured in its own workflow.
