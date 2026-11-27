# DuckDB local sources

**Explorer → New connection → DuckDB** admits an existing database or a single local Parquet file through the system picker. The database opens read-only. Parquet uses a separate in-memory database whose external access is confined to the selected file. The receipt exposes the database context, effective source access, session lifetime and runtime. Preview requires an explicit action. [Desktop guide](../../apps/desktop/README.md#preview-duckdb-databases-and-parquet-files) · [Approved design](../design/duckdb-local-sources-v1/review.md)

## Native scope

The host resolves opaque file and table grants and keeps the DuckDB connection off the UI thread. A read-only catalog lists up to 256 main-schema base tables. A preview verifies the current source identity and the granted table’s native catalog identity. The reader checks file identity again before publishing rows. Removing or replacing the selected file retires its session and withdraws the preview. POSIX builds read through the held descriptor. Windows pins the file and its resolved directories. A database with an outstanding WAL requires its owner to checkpoint it before DataStratum can open it. [File identity](../../crates/duckdb/src/source.rs) · [Desktop admission](../../apps/desktop/src-tauri/src/workbench/duckdb_sources.rs)

The preview retains up to 25 rows, 64 physical scalar fields and 128 KiB of encoded row values, with a separate 64 KiB metadata budget. It skips generated fields, retains ordinary columns with defaults and reports a limit for unsupported nested types. Wide integers and decimals cross the WebView as exact strings. The DuckDB configuration uses one execution thread, a 64 MB engine memory setting and disabled disk spill. A five-second cooperative interrupt covers catalog and preview queries. Native file opening and OS I/O can extend elapsed time. [Native runtime](../../crates/duckdb/src/engine.rs) · [Typed preview](../../crates/duckdb/src/preview.rs)

The build verifies the SHA-256 of DuckDB’s official release archive before extracting the target library. macOS packages carry the library as an application framework, Debian packages install it in the application’s private library directory, and Windows installs the DLL alongside the executable. Python and curl are build tools. The installed application calls the packaged native C API. [Build preparation](../../scripts/prepare_duckdb.py) · [Upstream DuckDB release](https://github.com/duckdb/duckdb/releases/tag/v1.4.2) · [Redistribution notices](../../crates/duckdb-native-sys/THIRD-PARTY-NOTICES.txt)

## Verification

The desktop packages use product revision `f334036` and the pinned DuckDB 1.4.2 runtime. The Rust workspace passed 254 tests with 97 opt-in tests skipped. All nine DuckDB driver cases ran separately on both macOS arm64 and Debian amd64. They exercised real database and Parquet files, native deadlines, exact values, preview limits, file replacement and interprocess locking. All five DuckDB IPC cases and all five SQLite file IPC regression cases passed on macOS, including a late picker returning for the same file while another session holds it open. Strict workspace Clippy, Rust formatting and the generated frontend contract check passed. The full workbench suite passed on macOS arm64 with Chromium 149.0.7827.55. The focused DuckDB UI checks covered seven viewport sizes.

The macOS 27.2.1 arm64 walkthrough ran from the read-only mounted DMG with WebKit 22625.2.8.11.9. A separate DuckDB 1.4.2 writer held the database lock. The desktop reported the lock, kept the selection and opened the same file after the writer closed. Both source types preserved `9007199254740993`, `-9007199254740993`, the full DECIMAL(30,8) values, NULL and empty text. Replacing the selected Parquet file retired the session and released its descriptor. Independent checks found the original file contents unchanged. [Packaged macOS preview](duckdb-source-macos.png)

The DMG measured 52,657,344 bytes (50.2 MiB) with SHA-256 `b2d5ee3cb5d1e71f63809eea2b442fbbe530b13142aca0aab3913ea8eacc9536`. Its arm64 executable contained all five DuckDB commands and permissions and 47 complete production frontend payloads. The package includes DuckDB’s original universal macOS library and its notices.

On Debian 12.14 amd64 the walkthrough installed the DEB, disabled networking and launched the normal desktop entry point as an unprivileged user. WebKitGTK 2.50.6 exposed the read-only access label for both sources after an accessibility fix to the receipt. Both native picker flows, lock retry, exact values, malformed Parquet recovery, original file hashes and release of descriptors after disconnect or replacement passed. [Installed Debian preview](duckdb-source-linux.png)

The Debian build verified 435 source inputs against the frozen revision. The DEB measured 43,309,342 bytes with SHA-256 `e56781a882d6974a7d3c03fdb303ed22dfe25cc61878b52232893ff70b41152b`. The package passed ELF, native library, loader path, redistribution notice and embedded asset checks, including all 47 complete production frontend payloads. The shared acceptance launcher also passed the prior SQLite Table Data walkthrough against its original Debian installer.

The Windows build stages the verified runtime before Tauri copies the DLL. The cross-target Cargo dependency graph confirms that order on a clean build. The NSIS installer measured 19,976,173 bytes with SHA-256 `5e6915a37312786df97b927a804ac4de77cb9d025f5e511c994285b2911d0bbe`. Archive integrity, the extracted AMD64 PE32+ GUI executable, the DuckDB import and matching DLL, redistribution notices, five commands and permissions, and 43 frontend asset names passed inspection. Native Windows installation and interaction remain unverified.

## Reproduction

Generate the disposable project fixtures once. The native tests and package script use copies. The package harness holds a real competing DuckDB writer in a separate process, verifies read-only access and checks the original source hashes before and after previews and replacement. [Native tests](../../crates/duckdb/src/tests.rs) · [Desktop IPC tests](../../apps/desktop/src-tauri/src/duckdb_source_ipc_tests.rs) · [Package walkthrough](../../scripts/duckdb_source_acceptance.py)

```sh
uv run --no-project --python 3.13 --with duckdb==1.4.2 python scripts/fixtures/manage.py files --engine duckdb
cargo test --locked -p datastratum-duckdb -- --include-ignored
cargo test --locked -p datastratum-desktop --bin datastratum-desktop duckdb_source_ipc_tests -- --include-ignored
pnpm desktop:test
python3 scripts/duckdb_source_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/duckdb_source_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```
