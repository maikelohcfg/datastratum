# PostgreSQL Table Data

The maintainer approved Table Data revision 1 on 25 November 2026. From Explorer, selecting a PostgreSQL table or view opens a Data tab on its own native session. The grid exposes typed values, structured filters, sorting, foreign-key navigation and reviewed inserts, updates and deletes. [Approved concept](../design/table-data-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#use-table-data)

## Local verification

| Surface | What ran |
|---|---|
| PostgreSQL catalog and pages | The macOS arm64 client ran against local PostgreSQL 16.16. The fixtures exercised composite keys, quoted identifiers, duplicate and null sort values, exact bigint, numeric and bytea values, foreign keys, column-level grants, views, read-only connections, table replacement, cancellation and large rows. Matching cursor requests can reuse their native continuations. |
| One million rows | A disposable indexed table contained 1,000,000 rows. A filter starting at key 999950 and two keyed pages reached the final row. Catalog discovery and both tail reads took 56 ms in one local run. This measurement covers a selective page read. Grid scrolling during a concurrent export has a separate M2 acceptance check. |
| PostgreSQL mutations | Nine driver fixtures covered native parameter types, SQL NULL, empty input, omitted defaults, role and schema changes, RLS, deferred failures at commit, atomic rollback and cancellation. A local transport fixture withheld the COMMIT response. The writer reported an unknown outcome and a separate database session observed one committed row. A schema change between statements stopped the batch before the substituted table's defaults ran. |
| Application sessions | Six live tests covered stale draft versions, foreign tab handles, concurrent Apply requests, a dropped caller, profile revision changes before commit, row conflict and explicit rebase. Verification checked old and new keys after a key change and indicated when a generated insert key was unavailable. Dropping the verification caller left the read worker to finish its local journal record. |
| Desktop and renderer | The restricted PostgreSQL fixture reader selected orders in the Workbench, followed a real customer foreign key into a separate session and continued reading it after the source tab closed. Production React in Chrome 158 exercised exact values, lost replies, conflicts, a second review and verification on a fresh session. |
| Desktop recovery | Five PostgreSQL lifecycle tests exercised concurrent open and foreign-key requests, a lost close reply, SQLite write failure, lease-lock contention, an externally terminated backend and a cancelled read with a pending insert review. Retrying an open request after the missing table was created returned one session and the expected row. Changing the target under that request ID was rejected. A retry completed the original audit record, and the fenced insert left its fixture table empty. |
| Wide grid and receipt recovery | The browser exercised a 100-row, 85-column page with bounded DOM rendering, preserving the full values of mounted cells. Read interruption kept local staged work accessible for review or discard. A fresh tab resumed browsing. Terminal audit refresh used the original review ID. |
| Packaged macOS | The Apple Silicon app opened orders, paged forward and back, and staged deletion of order 1041 over verified TLS. A second SQL tab changed the status from `open` to `paid`. The first Apply rolled back with zero matching rows. The conflict dialog showed both statuses and the proposed deletion. After explicit rebase and a second review, the deletion committed. A PostgreSQL trigger observed exactly one update and one delete. All 199 other orders remained open. SQLite recorded the failed and successful Apply attempts in one Data session and the update in a separate SQL session. [Packaged window](table-data-macos.png) |
| Packaged Debian | WebKitGTK 2.50.6 on Debian 12 amd64 displayed fixture value 74041 on a read-only Data session. The accessibility test filtered for 74042, detected the empty grid and its zero-row count, and cleared the filter to recover the original row. SQLite confirmed three successful reads on one Data session. The device-credential case reopened the table after restart and recorded reads on two distinct Data sessions. PostgreSQL observed four TLS 1.3 connections in the session-only workflow and five in the device-credential workflow. |

## Local packages

| Development package | Bytes | SHA-256 |
|---|---:|---|
| macOS 27.2.1 · Apple Silicon DMG | 9,013,066 | `579d8c3df07d771933a525843c044bfcdb21cb19be1856dabcca7c75b47e7836` |
| Debian 12 · amd64 DEB under Docker emulation on Apple Silicon | 11,072,674 | `687beec4147e35bf1fadbf2f190931318020be541a74c96cdb270879674fa069` |
| Windows x64 · NSIS installer cross-built on macOS | 5,726,277 | `6bca191647d832da1cb10ae702638d0fbdb48b0f55e7370805781b49f6d23230` |

The macOS window test ran directly from the read-only disk image. The Debian source manifest and build log are under `target/linux-x86_64/runs/d8495d4b2b/`. The Windows payload is a PE32+ x86-64 GUI executable. Native installation and WebView2 verification require a Windows host. These local development packages are unsigned for distribution.

## Reproduce

The driver and application mutation tests use only their own temporary relations or randomly named schemas in the project development fixture. The macOS window test creates a separate short-lived TLS database and restricted test role.

```sh
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-postgres --features fixtures --test table_browse --test table_changes -- --ignored --test-threads=1
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-postgres --features fixtures --lib table:: -- --ignored
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-application --features fixtures --lib table::tests -- --ignored --test-threads=1
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-desktop --features fixtures --bin datastratum-desktop workbench::table_tests -- --ignored
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-desktop --features fixtures --bin datastratum-desktop workbench::table_lifecycle_tests -- --ignored --test-threads=1
pnpm desktop:build
pnpm desktop:test
pnpm tauri build --ci --bundles app -- --locked
python3 scripts/check-postgres-tls.py --desktop target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop --mac-table-ui
python3 infrastructure/linux-smoke/check.py --arch amd64
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --linux-profile-ui both
```

The grid requests up to 500 rows and the native page budget is 1 MiB. The desktop defaults to 100 rows per page. An individual row above that budget ends the read with an error. Streaming oversized cell contents is still open. Structured filtering and sorting cover supported PostgreSQL types. A table with ambiguous row identity and a view offer read-only browsing. Unknown writes cannot be replayed through their reviewed ID. A fresh lookup reports current state under the same role and leaves the original receipt unknown.
