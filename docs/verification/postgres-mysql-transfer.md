# PostgreSQL to MySQL customer transfer

From a saved PostgreSQL profile, open the customers table in **Table Data** and choose **Transfer to MySQL…**. Select a saved MySQL profile and an existing destination table. Check all seven column mappings and choose how to store the UTC timestamp before reviewing the transfer. The confirmation identifies both endpoints, the source manifest and the limits on each transaction. [Approved workflow](../design/postgres-mysql-transfer-v1/review.md)

## Data and recovery

The desktop appends signed customer keys, UTF-8 names and emails, exact `numeric(24,8)` credit limits, UTC instants at microsecond precision, and nullable notes and phone numbers. MySQL `DATETIME(6)` stores calendar values, so this mapping requires the user's UTC choice. NULL and an empty string have separate encodings. Source and destination data travel through Rust in bounded pages. The webview receives a mapping, bounded examples, progress and evidence. [Native records and receipts](../../crates/core/src/transfer.rs)

The application pins a read-only PostgreSQL snapshot, reads signed keys in order and fingerprints complete mapped values. Each append uses bound parameters on the reviewed InnoDB table. The first revision supports the checked seven-column layout, a signed primary key, a unique email using the supported binary collation, and precise decimal and timestamp types. Other layouts need their own conversion rules. [PostgreSQL reader](../../crates/postgres/src/transfer.rs) · [MySQL transactions](../../crates/mysql/src/transfer.rs)

**Stop after current chunk** retains earlier commits. After a native duplicate-key error, inspect the conflicting row and the rollback outcome. After an unread commit reply, verify using a fresh MySQL connection once the writer has ended. The receipt distinguishes rows acknowledged by MySQL from rows independently observed. A retry or continuation requires a new explicit decision. Reconciliation compares all source keys and mapped values and checks whether the original destination-only rows changed. [Desktop worker](../../apps/desktop/src-tauri/src/transfer_commands/worker.rs) · [Comparison](../../apps/desktop/src-tauri/src/transfer_commands/scan.rs)

The destination login uses native privileges. A restricted MySQL login can see only the triggers and metadata available to that role. The adapter rechecks the visible table definition and reads back the staged values before commit. The final comparison covers the selected destination table. [Destination checks](../../crates/mysql/src/transfer/metadata.rs)

Revision 1 uses at most 1,000 rows and 1 MiB of canonical data per chunk. It checks that the source and the projected destination fit within one million rows and that the approved transfer fits within 4,096 chunks. Development and staging destinations require a saved MySQL login with the relevant SELECT and INSERT privileges. Production destinations remain protected.

## Native verification

On macOS arm64 the native adapters transferred 100,000 customers in 100 transactions from PostgreSQL 16.16 to MySQL 8.4.13. A fixture relay forwarded a real COMMIT and dropped the server's acknowledgement. After the writer exited, another authenticated connection found all 1,000 keys and mapped values for that chunk. The run then completed the remaining 99 transactions. An independent comparison matched every mapped value and the pre-existing destination row. The test also checked a native duplicate-key rollback, a negative precision-limit decimal, UTF-8, UTC microseconds, NULL and empty text. [Driver regression](../../crates/mysql/tests/customer_transfer.rs) · [Reproduction](../../crates/mysql/tests/customer_transfer_fixture.py)

The desktop journal records when a chunk was staged and when its COMMIT could be dispatched. If the application exits before dispatch, a fresh read cannot turn identical pre-existing rows into credit for a commit. Once COMMIT may have reached MySQL, the original acknowledgement stays unknown, including when all keys were absent and an explicitly authorized retry later succeeded. The UI shows readback of an uncertain chunk separately from the final comparison of the whole source. [Journal](../../apps/desktop/src-tauri/src/transfer_commands/store.rs) · [Browser regression](../../apps/desktop/tests/customer-transfer-browser.mjs)

The live macOS Tauri command test covered stop and resume, loss of the local terminal receipt after a real commit, a terminated MySQL writer, confirmed duplicate rollback and explicit retry. It also interrupted staging before COMMIT when matching destination rows were already present, changed an earlier completed range, and read back a changed range larger than 2 MiB after source drift. Independent native clients verified the seven mapped values for all 2,007 test customers and the original destination-only customer. [Desktop recovery fixture](../../apps/desktop/src-tauri/tests/customer_transfer_recovery.py)

## Desktop builds

The qualification packages use product source `73973b1`. The locked Rust workspace run passed 295 tests and skipped 125 opt-in tests. The driver and host scenarios above ran separately. Formatting, strict Clippy and generated TypeScript contract checks passed. The full workbench browser suite passed on Chromium 158.0.8127.89, including the transfer screens at seven viewport sizes. Those browser scenarios use a fixture bridge for the native responses. [Transfer renderer scenarios](../../apps/desktop/tests/customer-transfer-browser.mjs)

On macOS 27.2.1 arm64 the read-only DMG measured 55,020,369 bytes with SHA-256 `435e64d9b8ecf38b27602cfcc92448e4a84d150591275cc9263837476bc7c8c7`. Inspection matched the bundled framework, all nine transfer commands and permissions, and 69 embedded production assets. The mounted app opened the fixture customer table over an authenticated temporary PostgreSQL connection. **Transfer to MySQL…** explained that a saved source profile is required for recovery. An independent PostgreSQL read confirmed that the original row remained intact. The native command tests above exercised the writes and recovery paths on this platform. [Mounted macOS transfer entry](customer-transfer-macos.png)

The locally cross-built Windows x64 NSIS installer measured 21,702,888 bytes with SHA-256 `a60829610223561a07dd50d00ff0ce6172ff5fe198605fc65221b7ccca962c0b`. Inspection covered the AMD64 executable, DuckDB runtime and notices, transfer commands and permissions, and all 69 production WebView payloads. Native Windows installation and interaction remain unverified.

The Debian 12.14 amd64 package was built on the local emulated runner with WebKitGTK 2.50.6. Inspection matched all 558 staged build inputs to the signed-off source and all 69 production WebView payloads to the packaged ELF. The DEB measured 46,008,896 bytes with SHA-256 `15a9e4f45ab51645e4f2687900a8757df69c9730ff0bd471984e0e25cfd44182`.

Three isolated installations used PostgreSQL 16.16 and MySQL 8.4.13 over TLS. Each entered the reader and writer through the operating system's credential prompts.

- **Complete transfer.** The installed desktop inserted 100,000 customers in 100 transactions. Independent clients matched every key and all seven values. They also checked the extra destination row, bringing its final count to 100,001. The ordered value digest was `9add91cc45416184fdecff58f1dbbaa39f4a0ab187cfe2858990b30d363c7cfa`. [Installed reconciliation](customer-transfer-accepted-linux.png)
- **Duplicate key.** Customer 40,500 conflicted in chunk 41. MySQL returned error 1062, SQLSTATE 23000. The fixture independently found all 40,000 earlier customers and only the original conflicting row in the failed range. After the fixture owner removed that row, the user checked the checkpoint and approved a new attempt. The final comparison reproduced the complete transfer's digest. [Conflict inspection](customer-transfer-duplicate-linux.png)
- **Exit during COMMIT.** MySQL held the first chunk's COMMIT reply while waiting for a semisynchronous replica acknowledgement. The test closed the desktop and confirmed the same server thread still held the reply. After that writer ended, the restarted app verified all 1,000 keys from a fresh connection. An independent check found no further inserts while the resume dialog was open. Two explicitly resumed transactions acknowledged the remaining 1,007 customers. The journal contained exactly three attempts and retained the first outcome as unknown. Independent clients matched every value for all 2,007 customers and the extra original row. [Recovered receipt](customer-transfer-recovery-linux.png) · [Interruption fixture](../../scripts/customer_transfer_interruption.py)

## Reproduction

The installed Debian walkthrough creates two disposable TLS servers, enters separate saved profiles through the native credential prompts and runs from the actual PostgreSQL Data tab. Independent native clients compare all seven values in primary-key order and check the pre-existing destination-only customer. [Installed application fixture](../../scripts/customer_transfer_acceptance.py) · [Independent data comparison](../../scripts/fixtures/customer_transfer.py)

```sh
python3 scripts/customer_transfer_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
python3 scripts/customer_transfer_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --duplicate
python3 scripts/customer_transfer_interruption.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
python3 crates/mysql/tests/customer_transfer_fixture.py
python3 apps/desktop/src-tauri/tests/customer_transfer_recovery.py
python3 scripts/macos_customer_transfer_entry.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
```
