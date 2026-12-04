# SQL Server driver

Each session uses one TCP connection and authenticates with SQL Server over hostname-verified TLS. The system trust store verifies the peer, optionally augmented with a native CA bundle. The caller supplies the password in memory. The driver records the observed database, login, database user, SPID, engine version and edition. It checks the identity and reads `@@TRANCOUNT` and `XACT_STATE()` between batches and after each run, including a server error or acknowledged cancellation.

A query tab sends T-SQL directly. `GO` on its own line delimits batches. `GO 1` through `GO 16` explicitly repeat the preceding batch. A script may contain up to 32 batches and 512 KiB of SQL. A run collects up to 16 ordered result sets with 256 columns each. Compact callers set a retained budget across all sets, up to 1,000 rows and 2 MiB for serialized columns and rows, with a 16 MiB wire limit. Desktop runs retain a shared budget of 50,000 rows and 8 MiB of serialized rows per run, with an additional 1,000 rows and 256 KiB reserved per result set, plus bounded column descriptors. The tab reads retained rows in byte-bounded pages of at most 1,000 rows. The driver drains excess rows and marks affected sets truncated. Queries have a 30-second deadline. An explicit streaming export has a 120-second deadline. The driver sends native TDS ATTENTION on cancellation or expiry, then waits up to two seconds for the acknowledgement. It retires the session if synchronization or identity cannot be established. The error carries native number, state, severity and line when available, the number of completed batches, and whether prior work may have taken effect.

The desktop can export a complete retained result set or its current page without sending SQL. **Run batch and export first result set** shows the exact current or selected batch, then runs it once on the same editor session after destination confirmation. The first result set streams independently of retention. Later sets remain available to browse after a successful run. Both desktop paths cap the incoming wire at 2 GiB and bound the wire bytes read between decoded result items at 16 MiB. The export file is published only after the database run and writer finish successfully.

Exact decimal scale, large integers, binary values, Unicode and temporal scale/offset cross the API as DataStratum native values. The current Tiberius money decoder uses floating point. Queries can project `money` and `smallmoney` with `CONVERT(decimal(19,4), amount)` to preserve all four decimal places. Raw money, UDT and SQL variant result descriptors return an explicit error.

## Disposable x64 conformance

On the licensed, supported x64 host, start this checkout’s optional SQL Server service using the instructions in [fixtures/README.md](../../fixtures/README.md). Then run this command from the checkout:

```sh
python3 crates/sqlserver/tests/fixture.py
```

The runner verifies the checkout-specific Compose labels and loopback port. It creates a two-day private CA and localhost leaf certificate, temporarily configures and restarts that fixture service, provisions a disposable database and limited login, runs conformance, then restores the original server TLS configuration and removes the generated database and login. It refuses to reuse an existing database or interrupted qualification directory. Pass `--desktop` to also exercise the native file export worker against the same fixture. The stock Compose image is SQL Server 2022. Use `--major 17` on a separately provisioned 2025 service. Requirements are Docker Compose, OpenSSL 1.1.1 or newer, Python 3 and the project Rust toolchain.

For a manually provisioned server, the ignored integration test requires a project-owned local SQL Server Developer 2022 or 2025 running on a supported x64 host. The operator provisions the server and handles licensing. Provide a private TLS CA outside system trust and a server certificate with the single DNS SAN `localhost`. Forward the instance to localhost TCP port 11433. In this disposable instance create an empty database named `datastratum_driver_fixture`. Its fixture login needs connect, select and transactional CREATE TABLE in dbo. Store its password and the CA PEM in local private files. The repository supplies a pinned optional SQL Server 2022 fixture under the `sqlserver-x64` compose profile.

Set the variables below on the fixture host. Use major version 16 for SQL Server 2022 and 17 for 2025. The test prints only the observed version, edition and client platform.

```sh
export DS_SQLSERVER_FIXTURE=1
export DS_SQLSERVER_FIXTURE_MAJOR=16
export DS_SQLSERVER_FIXTURE_PORT=11433
export DS_SQLSERVER_FIXTURE_USER=sa
export DS_SQLSERVER_FIXTURE_PASSWORD_FILE="$PWD/fixtures/.local/mssql-owner"
export DS_SQLSERVER_FIXTURE_CA_FILE="$PWD/fixtures/.local/mssql-ca.pem"
cargo test -p datastratum-sqlserver --locked --test conformance -- --ignored --nocapture
```

The test checks unknown CA and hostname mismatch, real login, multiple results, exact native values, T-SQL batch delimiters, capped pages, metadata visibility, transactional DDL and rollback, native error 208, acknowledged WAITFOR cancellation and reuse of the same SPID. The export test covers paging beyond the compact preview, DML OUTPUT above retention, later result sets, transaction rollback and a native error after output begins. Its only table is created inside a transaction that is rolled back. `cargo test -p datastratum-sqlserver --locked` runs the local codec, paging and batch tests separately.
