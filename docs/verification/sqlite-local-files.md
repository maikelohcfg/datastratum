# SQLite local files

**Explorer → New connection → SQLite** opens an existing database read-only by default. The user can explicitly request read/write access or create a database at an unused local path. A new connection receipt identifies the selected file, effective SQLite access, runtime version, byte size at admission and session ID. File selections and sessions live in the native process. Reopening after disconnect or restart requires the system picker. [Desktop instructions](../../apps/desktop/README.md#open-or-create-a-sqlite-file) · [Approved design](../design/sqlite-file-v1/review.md)

## Selection, creation and identity

The command that opens a file accepts an opaque selection ID, requested access and a request ID. The host serializes admission with saved network connections. If the WebView loses the reply, it can recover the receipt that matches that request and selection. A superseded session ID cannot close a newer connection. Unrepresentable Unix filename bytes use a quoted, escaped display while the native selection retains the original path. [Picker and workbench commands](../../apps/desktop/src-tauri/src/workbench/sqlite_files.rs) · [Generated contracts](../../crates/core/src/sqlite_file.rs)

Existing-file opens use SQLite's existing-only open flags. The driver checks effective access and reads the schema before issuing a receipt. A file with multiple hard-linked names is ineligible because those names can have independent journal paths. The driver also checks private application files, aliases, linked sidecars and changes to the selected directory or file. The workbench revalidates its identity on foregrounding and during its visible-session poll. [File identity](../../crates/sqlite/src/platform.rs) · [Protected locations](../../crates/sqlite/src/location.rs)

Create prepares a header-bearing SQLite image in memory, reserves the proposed destination exclusively, writes and synchronizes the image through that handle, then verifies and opens the same database. If initialization fails after reservation, the user sees an uncertain outcome and can inspect the destination with **Open existing**. A partial file may remain. An existing or intervening replacement file keeps its contents. [Native file driver](../../crates/sqlite/src/lib.rs)

## Verification

The native driver passed 13 tests on macOS 27.2.1 arm64 with bundled SQLite 3.54.1. A separate process confirmed that discarding a picker selection preserved an active writer's lock with both WAL and rollback journals. The reader saw committed rows. Cases included refused access, malformed schema with native SQLite code 26, movement, replacement, aliases, destination collision and interrupted initialization. [Native cases](../../crates/sqlite/src/tests.rs)

Five macOS desktop IPC tests exercised the production admission, context, forget and disconnect handlers. They checked WebView permissions, selection and stale session ownership, recovery of the original create receipt, simultaneous admissions for the same filename, saved-profile exclusion, changed-file retirement, raw filename display and database byte preservation. [IPC cases](../../apps/desktop/src-tauri/src/sqlite_file_ipc_tests.rs)

The SQLite browser scenarios exercised the approved workflow at seven viewport sizes, including picker cancellation, read-only retry after denied write access, changed files, and recovering an admission or disconnect whose reply was lost. [Browser cases](../../apps/desktop/tests/sqlite-file-browser.mjs)

The full Rust workspace run passed 194 tests, with 91 opt-in tests excluded from the default run. Formatting, all-targets/all-features Clippy, generated TypeScript contracts, the production frontend build and the full Chromium 149.0.7827.55 desktop suite passed. Debian 12.14 amd64 also passed all 13 SQLite driver tests and all five file IPC cases under an unprivileged account. The Linux IPC run created and reopened two filenames containing distinct non-Unicode bytes, and verified the corresponding receipt paths.

## Packaged desktop

On macOS 27.2.1 arm64, the read-only mounted DMG exercised six sessions in WebKit 22625.2.8.11.9 using SQLite 3.54.1. The independent harness compared receipt paths and sizes with the real files, checked OS descriptor access, observed handle release after disconnect and replacement, and restarted the application with a live session. The app started disconnected. The native open and save panels exercised cancellation, denied write access followed by explicit read-only admission, malformed and protected files, a name collision, and exclusive creation of an empty 4,096-byte database. The new file had mode 0600. The 18,148,665-byte DMG had SHA-256 `6919a5a23460e478992eace559c748b579f39acbde7744ca6f7cea6ad47231cc`. [macOS receipt](sqlite-file-macos.png)

The Windows x64 NSIS installer passed archive and PE32+ GUI checks. The payload matched the linked Windows binary after the Tauri installer marker was applied and contained all 38 frozen frontend assets. The installer was 11,372,969 bytes with SHA-256 `a42c7852f129a0b5bd4d093b813ab661f503af13dde766225e6dab889b656cdf`. Native Windows installation and picker behavior remain unverified.

On Debian 12.14 amd64, the executable extracted from the DEB passed the same six-session workflow in WebKitGTK 2.50.6 with SQLite 3.54.1. In a separate offline guest, dpkg installed the identical DEB and the installed executable launched as an unprivileged user and completed the WebView readiness handshake. The native GTK pickers, actual descriptor access, fresh session after restart, 0600 creation and release of the replaced file were verified in a network-disabled guest. All 370 build inputs matched the release source and all 38 encoded frontend assets matched the ELF payload. The 21,080,782-byte DEB had SHA-256 `e5711235cc3b12fd3834bcdca2b6d77a23d00bab06a7168a40b665106ec8ac03`. [Debian receipt](sqlite-file-linux.png)

From the checkout root, run the package harness with the path to a freshly built installer. It creates disposable SQLite files and an isolated application state directory. [Acceptance harness](../../scripts/sqlite_file_acceptance.py)

```sh
cargo test --locked -p datastratum-sqlite
cargo test --locked -p datastratum-desktop sqlite_file_ipc_tests
python3 scripts/sqlite_file_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/sqlite_file_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```
