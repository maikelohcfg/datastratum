# SQLite Table Data

From an open SQLite file, select **Browse objects**, inspect a table or view and choose **Browse data**. A Data tab has its own connection to the same file with the access chosen in the native picker. The host resolves the object from the current catalog page. Only row and review handles issued for that tab can be used for an edit. [Desktop guide](../../apps/desktop/README.md#browse-and-edit-sqlite-table-data) · [Approved concept](../design/sqlite-table-data-v1/review.md)

## Browsing and editing

The grid preserves each value’s SQLite storage class. Its capture limits are 25 rows per page, 128 columns, 64 KiB per cell and a 512 KiB estimated encoded value budget per page. The driver marks uncaptured cells as unavailable and withholds editing for an incomplete row. A supported declared primary key enables keyset paging. Views and tables with an unsupported key offer a single bounded sample. Virtual tables stay in the catalog. [Native page capture](../../crates/sqlite/src/table/rows.rs) · [Key and column eligibility](../../crates/sqlite/src/table/schema.rs)

A Data tab can stage one existing non-key INTEGER in a complete row. The host issues a review with the target, bound SQL and captured values. Apply takes a write lock with `BEGIN IMMEDIATE`, rechecks the file and schema, reads the complete row by its key and compares native types and values. An eligible update uses `UPDATE OR ABORT`, must affect one row and must produce the exact expected post-image. A conflict retains the proposal for discard or an explicit rebase. A busy COMMIT with a confirmed rollback requires a new review before a retry. [Native transaction](../../crates/sqlite/src/table/mod.rs)

If the commit acknowledgement is lost, the host retires the Data tab’s connection and retains the unknown receipt. **Verify on fresh session** opens a separate read-only connection and compares the complete row with both images. The observation can match the original or proposed row, differ from both, be missing or be unavailable. An observation describes current file contents. Another writer could have produced the same values. [Desktop receipts and verification](../../apps/desktop/src-tauri/src/workbench/sqlite_tables/edit.rs)

## Verification

The frozen product revision is `50065a1`. Its Rust workspace suite passed 243 tests with 94 opt-in cases skipped. Formatting, strict workspace Clippy, generated contracts and the production frontend build passed. In separate runs, all 48 SQLite driver tests passed on macOS arm64 and Debian amd64, including the three opt-in fixture cases. Ten cover Table Data, including byte-sensitive TEXT keys, composite keys, malformed text, foreign-key actions, UNIQUE conflicts, blocked COMMIT and an acknowledgement lost after a real commit.

Seven Tauri IPC scenarios passed on macOS. A pair of concurrent Apply calls produced one committed change. After an intentionally lost commit reply, the original connection was retired and a fresh read observed the proposed row. Other cases observed the original value, a different row, a missing row and a schema change. The tests also checked file replacement and journal privacy. The desktop browser suite passed in Chromium 149 on macOS arm64. The focused SQLite and shared MySQL/MariaDB grid tests passed in Chrome 158 across seven viewport sizes.

The macOS 27.2.1 arm64 walkthrough ran from a read-only mounted DMG using WebKit 22625.2.8.11.9 and bundled SQLite 3.54.1. A second connection changed an untouched field from NULL to empty TEXT after review. The COMMIT following rebase hit SQLITE_BUSY while a reader held a lock. An independent read confirmed the original integer, then observed the exact change from `9007199254740993` to `9007199254740994` after a new review and commit. Disconnect released every observed file descriptor. This walkthrough also caught an unnecessary disconnect prompt after a confirmed commit. The fix passed the same walkthrough and a dedicated browser regression.

The DMG measured 18,633,965 bytes with SHA-256 `faa59833c0b21686565b7459f4fd651e22e52fdc1758138ce4e74d484cd33162`. The arm64 executable contained all nine Table Data commands and permissions and all 46 complete frontend payloads. [macOS review sheet](sqlite-table-macos.png)

On Debian 12.14 amd64, the walkthrough installed the DEB with `dpkg` and ran its normal desktop entry point as the unprivileged test account with networking disabled. WebKitGTK 2.50.6 and SQLite 3.54.1 exercised the picker, typed grid, inspector, paging, conflict, rebase, locked COMMIT and explicit retry. Independent reads confirmed the unchanged file digest during read-only browsing, the exact final integer, preserved BLOB and empty TEXT, and file descriptor release after disconnect. [Installed Debian review sheet](sqlite-table-linux.png)

The Debian build used 413 source files checked against the frozen revision. The installed ELF had SHA-256 `ab74524406a55b062f3d1dd6a22e4120abbfbbd3e24dca50a5657457db09ec04`. Its nine Table Data commands and permissions and all 46 complete frontend payloads were verified. The DEB measured 21,619,178 bytes with SHA-256 `0550c26a15167a498437f841b96408aeaee76fba29cd9586abb3e4d9d116a2e8`. The shared package launcher also passed the previous SQLite SQL walkthrough against its original frozen DEB.

The Windows x64 NSIS installer measured 11,687,339 bytes with SHA-256 `07054bb91dc2e490b13fa9d8736bc2b8ca0d5d4fd536d53ce15fa7dcdc18895b`. The archive passed integrity checks. The extracted AMD64 PE32+ GUI executable matched the linked binary with the expected Tauri bundle marker and contained all nine Table Data commands and permissions and 42 frontend asset names. Native Windows installation and interaction remain unverified.

## Reproduction

The package walkthrough creates a disposable file, opens it through the real system picker and checks the file from a separate SQLite connection. It exercises capture, paging, a concurrent row change, explicit rebase, a locked COMMIT, review and an exact committed integer. Native driver and Tauri IPC tests additionally exercise an intentionally lost commit acknowledgement. [Package harness](../../scripts/sqlite_table_acceptance.py) · [Driver cases](../../crates/sqlite/src/table/tests.rs) · [IPC cases](../../apps/desktop/src-tauri/src/sqlite_table_ipc_tests.rs)

```sh
python3 scripts/fixtures/manage.py files --engine sqlite
cargo test --locked -p datastratum-sqlite -- --include-ignored
pnpm desktop:test
python3 scripts/sqlite_table_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/sqlite_table_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```
